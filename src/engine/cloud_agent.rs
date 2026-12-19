//! The second process that talks to the network plugin of Bambu Studio (`bambu-access.exe
//! --bambu-cloud`). It reads `Setup` and then `Command`s from stdin, one JSON line each, and
//! answers with `Reply` lines on stdout. A crash of the plugin only ends this process.
//!
//! The plugin is called through `shim/shim.cpp`, the order of the calls follows
//! `GUI_App::on_init_network` of Bambu Studio and bambuprint (UI-Hater/bambuprint).

use super::cloud::{self, Action, Command, FLAG, Job, PLUGIN_LINE, Printer, Reply, Setup, Tray};
use super::i18n::{set_lang, tr};
use crate::trf;
use serde_json::{Map, Value};
use std::ffi::{CStr, CString, c_char};
use std::fs::File;
use std::io::{BufRead, Write};
use std::os::windows::io::AsHandle;
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

mod ffi {
    use std::ffi::c_char;

    pub const EV_SERVER_CONNECTED: i32 = 1;
    pub const EV_PRINTER_CONNECTED: i32 = 2;
    pub const EV_MESSAGE: i32 = 3;
    pub const EV_SUBSCRIBE_FAILURE: i32 = 7;
    pub const EV_PRINT_STATUS: i32 = 9;

    #[repr(C)]
    pub struct BpAgent {
        _private: [u8; 0],
    }

    #[repr(C)]
    pub struct BpEvent {
        pub kind: i32,
        pub a: i32,
        pub b: i32,
        pub s1: *mut c_char,
        pub s2: *mut c_char,
    }

    #[repr(C)]
    pub struct BpPrintParams {
        pub dev_id: *const c_char,
        pub task_name: *const c_char,
        pub project_name: *const c_char,
        pub preset_name: *const c_char,
        pub filename: *const c_char,
        pub config_filename: *const c_char,
        pub plate_index: i32,
        pub ams_mapping: *const c_char,
        pub ams_mapping2: *const c_char,
        pub ams_mapping_info: *const c_char,
        pub nozzles_info: *const c_char,
        pub connection_type: *const c_char,
        pub print_type: *const c_char,
        pub dev_name: *const c_char,
        pub task_bed_type: *const c_char,
        pub task_bed_leveling: bool,
        pub task_flow_cali: bool,
        pub task_vibration_cali: bool,
        pub task_layer_inspect: bool,
        pub task_record_timelapse: bool,
        pub task_use_ams: bool,
        pub auto_bed_leveling: i32,
        pub auto_flow_cali: i32,
        pub auto_offset_cali: i32,
    }

    unsafe extern "C" {
        pub fn bp_load(path: *const c_char) -> i32;
        pub fn bp_load_error() -> *mut c_char;
        pub fn bp_free(p: *mut std::ffi::c_void);
        pub fn bp_plugin_version() -> *mut c_char;
        pub fn bp_agent_create(log_dir: *const c_char) -> *mut BpAgent;
        pub fn bp_set_config_dir(h: *mut BpAgent, dir: *const c_char) -> i32;
        pub fn bp_init_log(h: *mut BpAgent) -> i32;
        pub fn bp_set_cert_file(h: *mut BpAgent, folder: *const c_char, name: *const c_char) -> i32;
        pub fn bp_start(h: *mut BpAgent) -> i32;
        pub fn bp_connect_server(h: *mut BpAgent) -> i32;
        pub fn bp_update_cert(h: *mut BpAgent) -> i32;
        pub fn bp_install_device_cert(h: *mut BpAgent, dev_id: *const c_char, lan_only: i32) -> i32;
        pub fn bp_set_user_selected_machine(h: *mut BpAgent, dev_id: *const c_char) -> i32;
        pub fn bp_send_message(h: *mut BpAgent, dev_id: *const c_char, json: *const c_char, qos: i32, flag: i32) -> i32;
        pub fn bp_set_country_code(h: *mut BpAgent, code: *const c_char) -> i32;
        pub fn bp_add_subscribe(h: *mut BpAgent, dev_id: *const c_char) -> i32;
        pub fn bp_set_extra_http_header(h: *mut BpAgent, keys: *const *const c_char, vals: *const *const c_char, n: usize) -> i32;
        pub fn bp_enable_multi_machine(h: *mut BpAgent, enable: bool);
        pub fn bp_is_server_connected(h: *mut BpAgent) -> bool;
        pub fn bp_is_user_login(h: *mut BpAgent) -> bool;
        pub fn bp_get_user_name(h: *mut BpAgent) -> *mut c_char;
        pub fn bp_get_user_print_info(h: *mut BpAgent, http_code: *mut u32, body: *mut *mut c_char) -> i32;
        pub fn bp_install_callbacks(h: *mut BpAgent) -> i32;
        pub fn bp_poll_event(h: *mut BpAgent, timeout_ms: i32, out: *mut BpEvent) -> i32;
        pub fn bp_request_cancel(h: *mut BpAgent, cancel: bool);
        pub fn bp_start_print(h: *mut BpAgent, p: *const BpPrintParams) -> i32;
    }
}

enum Event {
    ServerConnected { code: i32 },
    Message { dev_id: String, json: String },
    SubscribeFailure,
    PrintStatus { stage: i32, code: i32, info: String },
    Other,
}

fn cstr(s: &str) -> CString {
    CString::new(s.replace('\0', "")).unwrap_or_default()
}

/// Takes over a string the shim allocated.
fn take(p: *mut c_char) -> String {
    if p.is_null() {
        return String::new();
    }
    // SAFETY: the shim hands out zero-terminated strings from malloc, freed here once
    let s = unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned();
    unsafe { ffi::bp_free(p.cast()) };
    s
}

type Fail = (String, String);

fn fail(title: &str, text: impl Into<String>) -> Fail {
    (title.to_string(), text.into())
}

/// What is known about a printer from its reports.
#[derive(Clone)]
struct Known {
    report: Map<String, Value>,
    seen: Instant,
    /// Subscribed and answered with a full report.
    live: bool,
}

struct Agent {
    h: *mut ffi::BpAgent,
    known: std::sync::Mutex<std::collections::HashMap<String, Known>>,
    seq: std::sync::atomic::AtomicU64,
    /// The printer chosen last, for which the plugin may ask for its certificate again.
    selected: std::sync::Mutex<String>,
    /// Fetching the certificate print jobs are signed with, started after the sign-in.
    cert: std::sync::Mutex<Option<std::thread::JoinHandle<i32>>>,
}

// The shim guards its queue; Bambu Studio itself calls the plugin from several threads.
unsafe impl Send for Agent {}
unsafe impl Sync for Agent {}

impl Agent {
    fn open(s: &Setup) -> Result<Agent, Fail> {
        let title = tr("Die Verbindung zu Bambu Cloud fehlt", "There is no connection to Bambu Cloud");
        if !s.plugin.is_file() {
            return Err(fail(
                title,
                tr(
                    "Das Netzwerk-Plugin von Bambu Studio fehlt. Starte Bambu Studio einmal, melde dich an und lass es das Plugin installieren.",
                    "The network plugin of Bambu Studio is missing. Start Bambu Studio once, sign in and let it install the plugin.",
                ),
            ));
        }
        let path = cstr(&s.plugin.to_string_lossy());
        // SAFETY: a zero-terminated path; the shim keeps the library loaded until the process ends
        if unsafe { ffi::bp_load(path.as_ptr()) } != 0 {
            let why = take(unsafe { ffi::bp_load_error() });
            return Err(fail(title, trf!("Das Netzwerk-Plugin lässt sich nicht laden: {}", "The network plugin cannot be loaded: {}", why)));
        }
        let version = take(unsafe { ffi::bp_plugin_version() });
        if version.get(..PLUGIN_LINE.len()) != Some(PLUGIN_LINE) {
            return Err(fail(
                title,
                trf!(
                    "Das Netzwerk-Plugin hat die Version {}. Diese Ausgabe von Bambu Access kann nur mit Version {} drucken. Suche nach einem Update von Bambu Access.",
                    "The network plugin has version {}. This build of Bambu Access can only print with version {}. Look for an update of Bambu Access.",
                    version,
                    PLUGIN_LINE
                ),
            ));
        }
        let _ = std::fs::create_dir_all(&s.log_dir);
        let log = cstr(&s.log_dir.to_string_lossy());
        // SAFETY: all pointers are zero-terminated strings that live through the calls
        let h = unsafe { ffi::bp_agent_create(log.as_ptr()) };
        if h.is_null() {
            return Err(fail(title, tr("Das Netzwerk-Plugin startet nicht.", "The network plugin does not start.")));
        }
        let agent = Agent { h, known: Default::default(), seq: std::sync::atomic::AtomicU64::new(1), selected: Default::default(), cert: Default::default() };
        let config = cstr(&s.config_dir.to_string_lossy());
        let cert = cstr(&s.cert_dir.to_string_lossy());
        unsafe {
            ffi::bp_set_config_dir(h, config.as_ptr());
            ffi::bp_init_log(h);
            ffi::bp_set_cert_file(h, cert.as_ptr(), cstr("slicer_base64.cer").as_ptr());
        }
        agent.set_headers(s);
        unsafe {
            ffi::bp_install_callbacks(h);
            ffi::bp_enable_multi_machine(h, false);
            ffi::bp_set_country_code(h, cstr(&s.country_code).as_ptr());
        }
        let rc = unsafe { ffi::bp_start(h) };
        if rc != 0 {
            return Err(fail(title, trf!("Das Netzwerk-Plugin startet nicht (Code {}).", "The network plugin does not start (code {}).", rc)));
        }
        Ok(agent)
    }

    /// What Bambu Studio sends with every request (`GUI_App::get_extra_header`).
    fn set_headers(&self, s: &Setup) {
        let lang = match s.lang {
            super::i18n::Lang::De => "de-DE",
            super::i18n::Lang::En => "en-US",
        };
        let headers = [
            ("X-BBL-Client-Type", "slicer".to_string()),
            ("X-BBL-Client-Name", "BambuStudio".to_string()),
            ("X-BBL-Client-Version", s.studio_version.clone()),
            ("X-BBL-OS-Type", "windows".to_string()),
            ("X-BBL-OS-Version", "10.0.0".to_string()),
            ("X-BBL-Device-ID", s.device_id.clone()),
            ("X-BBL-Language", lang.to_string()),
        ];
        let keys: Vec<CString> = headers.iter().map(|(k, _)| cstr(k)).collect();
        let vals: Vec<CString> = headers.iter().map(|(_, v)| cstr(v)).collect();
        let kp: Vec<*const c_char> = keys.iter().map(|k| k.as_ptr()).collect();
        let vp: Vec<*const c_char> = vals.iter().map(|v| v.as_ptr()).collect();
        // SAFETY: both arrays hold `n` zero-terminated strings that live through the call
        unsafe { ffi::bp_set_extra_http_header(self.h, kp.as_ptr(), vp.as_ptr(), kp.len()) };
    }

    /// The sign-in of Bambu Studio is read in the background after the start.
    fn wait_for_login(&self) -> bool {
        let until = Instant::now() + Duration::from_secs(8);
        while Instant::now() < until {
            if unsafe { ffi::bp_is_user_login(self.h) } {
                return true;
            }
            self.poll(Duration::from_millis(200));
        }
        false
    }

    fn user_name(&self) -> String {
        take(unsafe { ffi::bp_get_user_name(self.h) })
    }

    fn printers(&self) -> Result<Vec<Printer>, Fail> {
        let mut code = 0u32;
        let mut body: *mut c_char = std::ptr::null_mut();
        // SAFETY: both pointers are valid for writing; the body is taken over by `take`
        let rc = unsafe { ffi::bp_get_user_print_info(self.h, &mut code, &mut body) };
        let body = take(body);
        let title = tr("Die Drucker lassen sich nicht abfragen", "The printers cannot be listed");
        if rc != 0 || !(200..300).contains(&code) {
            let hint = if matches!(code, 0 | 401 | 403) {
                tr(" Melde dich in Bambu Studio neu an, falls es so bleibt.", " Sign in to Bambu Studio again if it stays like this.")
            } else {
                ""
            };
            return Err(fail(title, trf!("Bambu Cloud antwortet nicht wie erwartet (HTTP {}).{}", "Bambu Cloud does not answer as expected (HTTP {}).{}", code, hint)));
        }
        cloud::parse_printers(&body).map_err(|e| fail(title, e))
    }

    fn connect(&self) -> Result<(), Fail> {
        let title = tr("Die Verbindung zu Bambu Cloud fehlt", "There is no connection to Bambu Cloud");
        if unsafe { ffi::bp_is_server_connected(self.h) } {
            return Ok(());
        }
        unsafe { ffi::bp_connect_server(self.h) };
        let until = Instant::now() + Duration::from_secs(30);
        while Instant::now() < until {
            if unsafe { ffi::bp_is_server_connected(self.h) } {
                return Ok(());
            }
            if let Some(Event::ServerConnected { code }) = self.poll(Duration::from_millis(250)) {
                if code == 5 {
                    return Err(fail(title, tr("Bambu Cloud hat die Anmeldung abgelehnt. Melde dich in Bambu Studio neu an.", "Bambu Cloud refused the sign-in. Sign in to Bambu Studio again.")));
                }
                if code < 0 {
                    return Err(fail(title, trf!("Keine Verbindung zum Server von Bambu Lab (Code {}).", "No connection to the server of Bambu Lab (code {}).", code)));
                }
            }
        }
        Err(fail(title, tr("Zeitüberschreitung beim Verbinden mit Bambu Cloud.", "Timed out connecting to Bambu Cloud.")))
    }

    /// Subscribes to a printer and returns its report. Once a printer is subscribed, `poll`
    /// keeps its report current, so later calls answer at once without asking it again.
    fn status(&self, dev_id: &str) -> Result<Map<String, Value>, Fail> {
        self.connect()?;
        // reports that came while nobody asked
        while self.poll(Duration::ZERO).is_some() {}
        if let Some(report) = self.live_report(dev_id) {
            return Ok(report);
        }
        let title = tr("Der Drucker antwortet nicht", "The printer does not answer");
        let until = Instant::now() + Duration::from_secs(20);
        let mut asked = Instant::now();
        self.subscribe(dev_id);
        while Instant::now() < until {
            // again every few seconds until the subscription is live
            if asked.elapsed() > Duration::from_secs(3) {
                self.ask_report(dev_id);
                asked = Instant::now();
            }
            match self.poll(Duration::from_millis(100)) {
                Some(Event::Message { dev_id: from, .. }) if from == dev_id => {
                    if let Some(report) = self.live_report(dev_id) {
                        return Ok(report);
                    }
                }
                Some(Event::SubscribeFailure) => {
                    return Err(fail(title, tr("Der Drucker lässt sich nicht abonnieren. Ist er an dieses Konto gebunden?", "The printer cannot be subscribed to. Is it bound to this account?")))
                }
                _ => {}
            }
        }
        if let Some(k) = self.known.lock().ok().and_then(|k| k.get(dev_id).cloned())
            && k.report.contains_key("gcode_state")
        {
            return Ok(k.report);
        }
        Err(fail(title, tr("Der Drucker hat in 20 Sekunden keinen Zustand gemeldet. Ist er eingeschaltet und verbunden?", "The printer reported no state within 20 seconds. Is it switched on and connected?")))
    }

    /// The report of a printer, if it is complete and current.
    fn live_report(&self, dev_id: &str) -> Option<Map<String, Value>> {
        let known = self.known.lock().ok()?;
        let k = known.get(dev_id)?;
        (k.live && k.seen.elapsed() < Duration::from_secs(30) && k.report.contains_key("gcode_state")).then(|| k.report.clone())
    }

    /// Subscribes to the reports of a printer and asks it for a complete one. Needs the
    /// connection to the server.
    fn subscribe(&self, dev_id: &str) {
        let id = cstr(dev_id);
        unsafe {
            ffi::bp_set_user_selected_machine(self.h, id.as_ptr());
            ffi::bp_add_subscribe(self.h, id.as_ptr());
        }
        if let Ok(mut s) = self.selected.lock() {
            dev_id.clone_into(&mut s);
        }
        self.ask_report(dev_id);
    }

    /// Asks a subscribed printer for a complete report.
    fn ask_report(&self, dev_id: &str) {
        let id = cstr(dev_id);
        let pushall = cstr(&format!(r#"{{"pushing":{{"sequence_id":"{}","command":"pushall","version":1,"push_target":1}}}}"#, self.next_seq()));
        unsafe { ffi::bp_send_message(self.h, id.as_ptr(), pushall.as_ptr(), 0, 0) };
    }

    /// Installs the certificate for a printer, as Bambu Studio does when it connects.
    fn install_cert(&self, dev_id: &str) {
        if dev_id.is_empty() {
            return;
        }
        let id = cstr(dev_id);
        unsafe { ffi::bp_install_device_cert(self.h, id.as_ptr(), 0) };
    }

    /// Starts fetching the certificate print jobs are signed with. Bambu Studio does this
    /// on a thread of its own after the sign-in, because it may take up to ten seconds.
    fn update_cert(&self) {
        let h = self.h as usize;
        // SAFETY: the agent lives until the process ends; Bambu Studio calls this from
        // another thread too
        let job = std::thread::spawn(move || unsafe { ffi::bp_update_cert(h as *mut ffi::BpAgent) });
        if let Ok(mut c) = self.cert.lock() {
            *c = Some(job);
        }
    }

    /// Waits until the certificate is there, before the first print job.
    fn wait_for_cert(&self) {
        let job = self.cert.lock().ok().and_then(|mut c| c.take());
        if let Some(job) = job {
            let _ = job.join();
        }
    }

    fn next_seq(&self) -> u64 {
        self.seq.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    }

    /// Pauses, resumes, stops, changes the speed or starts a calibration, if the state of the
    /// printer allows it, and waits for the printer to confirm.
    fn control(&self, dev_id: &str, action: Action) -> Result<String, Fail> {
        let title = tr("Der Drucker hat den Befehl nicht ausgeführt", "The printer did not carry out the command");
        let report = self.status(dev_id)?;
        let state = cloud::printer_status(&report);
        action.allowed(&state).map_err(|e| fail(title, e))?;
        let seq = self.next_seq();
        let (id, msg) = (cstr(dev_id), cstr(&action.message(seq)));
        // SAFETY: zero-terminated strings that live through the call
        let rc = unsafe { ffi::bp_send_message(self.h, id.as_ptr(), msg.as_ptr(), action.qos(), 0) };
        if rc != 0 {
            return Err(fail(title, trf!("Der Befehl ließ sich nicht senden (Code {}).", "The command could not be sent (code {}).", rc)));
        }
        let until = Instant::now() + Duration::from_secs(10);
        while Instant::now() < until {
            let Some(Event::Message { dev_id: from, json }) = self.poll(Duration::from_millis(250)) else { continue };
            if from != dev_id {
                continue;
            }
            let Ok(msg) = serde_json::from_str::<Value>(&json) else { continue };
            let Some(print) = msg.get("print") else { continue };
            let same = print.get("sequence_id").and_then(|s| s.as_str().map(String::from).or(s.as_u64().map(|n| n.to_string()))) == Some(seq.to_string());
            if !same {
                continue;
            }
            return match print.get("result").and_then(Value::as_str).unwrap_or("success").to_ascii_lowercase().as_str() {
                "fail" | "failed" => {
                    let reason = print.get("reason").and_then(Value::as_str).unwrap_or("").to_string();
                    let text = if reason.is_empty() { tr("Der Drucker hat den Befehl abgelehnt.", "The printer refused the command.").to_string() } else { trf!("Der Drucker hat den Befehl abgelehnt: {}", "The printer refused the command: {}", reason) };
                    Err(fail(title, text))
                }
                _ => Ok(action.done_text()),
            };
        }
        // older firmware does not answer every command
        Ok(trf!("{} Der Drucker hat es noch nicht bestätigt.", "{} The printer has not confirmed it yet.", action.sent_text()))
    }

    fn poll(&self, timeout: Duration) -> Option<Event> {
        let mut ev = ffi::BpEvent { kind: 0, a: 0, b: 0, s1: std::ptr::null_mut(), s2: std::ptr::null_mut() };
        let ms = timeout.as_millis().min(i32::MAX as u128) as i32;
        // SAFETY: `ev` is valid for writing; its strings are taken over by `take`
        if unsafe { ffi::bp_poll_event(self.h, ms, &mut ev) } == 0 {
            return None;
        }
        let (s1, s2) = (take(ev.s1), take(ev.s2));
        Some(match ev.kind {
            ffi::EV_SERVER_CONNECTED => Event::ServerConnected { code: ev.a },
            ffi::EV_PRINTER_CONNECTED => {
                // as Bambu Studio does: without it the printer refuses the signature of a job
                self.install_cert(s1.strip_prefix("tunnel/").unwrap_or(&s1));
                Event::Other
            }
            ffi::EV_MESSAGE if s1.is_empty() && s2 == "wait_info" => {
                let dev = self.selected.lock().map(|s| s.clone()).unwrap_or_default();
                self.install_cert(&dev);
                Event::Other
            }
            ffi::EV_MESSAGE => {
                self.remember(&s1, &s2);
                Event::Message { dev_id: s1, json: s2 }
            }
            ffi::EV_SUBSCRIBE_FAILURE => Event::SubscribeFailure,
            ffi::EV_PRINT_STATUS => Event::PrintStatus { stage: ev.a, code: ev.b, info: s1 },
            _ => Event::Other,
        })
    }

    /// Applies a report of a printer to what is known about it.
    fn remember(&self, dev_id: &str, json: &str) {
        let Ok(Value::Object(msg)) = serde_json::from_str::<Value>(json) else { return };
        let Some(Value::Object(print)) = msg.get("print") else { return };
        // answers to commands are not part of the state
        if print.contains_key("result") && print.get("command").and_then(Value::as_str) != Some("push_status") {
            return;
        }
        if let Ok(mut known) = self.known.lock() {
            let k = known.entry(dev_id.to_string()).or_insert_with(|| Known { report: Map::new(), seen: Instant::now(), live: false });
            merge(&mut k.report, print);
            k.seen = Instant::now();
            // the answer to "pushall" is complete; later reports only carry changes
            if print.get("command").and_then(Value::as_str) == Some("push_status") && k.report.contains_key("gcode_state") {
                k.live = true;
            }
        }
    }

    /// Sends a sliced file. `commands` is read for `Cancel` meanwhile.
    fn print(&self, job: &Job, commands: &Receiver<Command>, out: &mut File) -> Result<(), Fail> {
        let title = tr("Das Senden an den Drucker ist fehlgeschlagen", "Sending to the printer failed");
        let sliced = cloud::read_sliced(&job.file).ok_or_else(|| fail(title, tr("Die Druckdatei lässt sich nicht lesen. Slice noch einmal.", "The print file cannot be read. Slice again.")))?;
        let plate = sliced.plate(job.plate).ok_or_else(|| fail(title, trf!("Platte {} ist nicht geslict.", "Plate {} is not sliced.", job.plate)))?;
        let report = self.status(&job.dev_id)?;
        self.wait_for_cert();
        self.install_cert(&job.dev_id);
        let state = report.get("gcode_state").and_then(Value::as_str).unwrap_or("");
        if cloud::is_busy(state) {
            return Err(fail(title, trf!("{} ist beschäftigt: {}. Warte, bis der Druck fertig ist.", "{} is busy: {}. Wait until the print is finished.", job.dev_name, cloud::state_text(state))));
        }
        let loaded: Vec<Tray> = cloud::trays(&report);
        let pairs = if job.use_ams { cloud::auto_map(plate, &loaded).map_err(|e| fail(title, e))? } else { cloud::external(plate) };
        let mapping = cloud::build_mapping(sliced.filament_count, plate, &pairs, &loaded);

        let file = cstr(&std::path::absolute(&job.file).unwrap_or(job.file.clone()).to_string_lossy());
        let (dev_id, task, dev_name) = (cstr(&job.dev_id), cstr(&job.task_name), cstr(&job.dev_name));
        let preset = cstr(&format!("{}_plate_{}", job.task_name, job.plate));
        let (m0, m1, mi) = (cstr(&mapping.ams_mapping), cstr(&mapping.ams_mapping2), cstr(&mapping.ams_mapping_info));
        let (nozzles, conn, kind, bed) = (cstr("[]"), cstr("cloud"), cstr("from_normal"), cstr(&sliced.bed_type(plate)));
        let params = ffi::BpPrintParams {
            dev_id: dev_id.as_ptr(),
            task_name: task.as_ptr(),
            project_name: task.as_ptr(),
            preset_name: preset.as_ptr(),
            // a sliced file carries its settings, so it is both files, as in Bambu Studio
            filename: file.as_ptr(),
            config_filename: file.as_ptr(),
            plate_index: job.plate as i32,
            ams_mapping: m0.as_ptr(),
            ams_mapping2: m1.as_ptr(),
            ams_mapping_info: mi.as_ptr(),
            nozzles_info: nozzles.as_ptr(),
            connection_type: conn.as_ptr(),
            print_type: kind.as_ptr(),
            dev_name: dev_name.as_ptr(),
            task_bed_type: bed.as_ptr(),
            task_bed_leveling: job.bed_leveling,
            task_flow_cali: job.flow_cali,
            task_vibration_cali: false,
            task_layer_inspect: false,
            task_record_timelapse: job.timelapse,
            task_use_ams: mapping.use_ams,
            auto_bed_leveling: i32::from(job.bed_leveling),
            auto_flow_cali: i32::from(job.flow_cali),
            auto_offset_cali: 0,
        };
        struct Params(ffi::BpPrintParams);
        // the pointers inside refer to strings that outlive the scoped thread below
        unsafe impl Send for Params {}
        let params = Params(params);
        let h = self.h as usize;
        let (code, detail) = std::thread::scope(|scope| {
            let worker = scope.spawn(move || {
                let p = params;
                // SAFETY: the agent lives until the process ends; the parameters until the scope ends
                unsafe { ffi::bp_start_print(h as *mut ffi::BpAgent, &p.0) }
            });
            let mut last = (-1, -1);
            let mut detail = String::new();
            while !worker.is_finished() {
                if let Ok(Command::Cancel) = commands.try_recv() {
                    unsafe { ffi::bp_request_cancel(self.h, true) };
                }
                if let Some(Event::PrintStatus { stage, code, info }) = self.poll(Duration::from_millis(200)) {
                    if !(0..=100).contains(&code) || stage == 7 {
                        detail = info;
                        continue;
                    }
                    let percent = if stage == 1 { code } else { -1 };
                    // whole steps of 10 percent are enough to follow
                    let now = (stage, percent / 10);
                    if now != last {
                        last = now;
                        send(out, &Reply::Stage { stage, percent });
                    }
                }
            }
            (worker.join().unwrap_or(-1001), detail)
        });
        if code == 0 {
            return Ok(());
        }
        let mut text = cloud::error_text(code);
        if !detail.trim().is_empty() {
            text.push_str(&trf!("\n\nAngabe des Plugins: {}", "\n\nThe plugin says: {}", detail.trim()));
        }
        text.push_str(&trf!("\n\nFehlercode: {}", "\n\nError code: {}", code));
        Err(fail(title, text))
    }
}

/// Applies a partial report of the printer to the whole.
fn merge(dst: &mut Map<String, Value>, src: &Map<String, Value>) {
    for (k, v) in src {
        match (dst.get_mut(k), v) {
            (Some(Value::Object(d)), Value::Object(s)) => merge(d, s),
            _ => {
                dst.insert(k.clone(), v.clone());
            }
        }
    }
}

fn send(out: &mut File, reply: &Reply) {
    if let Ok(line) = serde_json::to_string(reply) {
        let _ = writeln!(out, "{line}");
        let _ = out.flush();
    }
}

/// Does the work if this is the second process. Returns the exit code then.
pub fn run_if_requested() -> Option<i32> {
    let mut args = std::env::args_os().skip(1);
    if args.next()? != FLAG {
        return None;
    }
    // The plugin writes notes to stdout, which would mix with the replies. The replies get a
    // copy of the stdout handle of their own; stdout itself then points to stderr, which the
    // window throws away, and the shim moves the C runtime there as well.
    let mut out = match std::io::stdout().as_handle().try_clone_to_owned() {
        Ok(h) => File::from(h),
        Err(_) => return Some(2),
    };
    unsafe {
        use windows_sys::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle};
        SetStdHandle(STD_OUTPUT_HANDLE, GetStdHandle(STD_ERROR_HANDLE));
    }
    let code = serve(&mut out);
    let _ = out.flush();
    // The plugin's own clean-up at the end of a process is known to crash; skip it.
    unsafe {
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
        TerminateProcess(GetCurrentProcess(), code as u32);
    }
    Some(code)
}

fn serve(out: &mut File) -> i32 {
    let (tx, rx) = channel();
    let (setup_tx, setup_rx) = channel();
    std::thread::spawn(move || {
        let mut lines = std::io::stdin().lock().lines();
        if let Some(Ok(first)) = lines.next() {
            let _ = setup_tx.send(serde_json::from_str::<Setup>(&first).ok());
        }
        for line in lines.map_while(Result::ok) {
            if let Ok(c) = serde_json::from_str::<Command>(&line) {
                let _ = tx.send(c);
            }
        }
        // the window closed stdin: it has ended or no longer needs this process
    });
    let Ok(Some(setup)) = setup_rx.recv() else { return 2 };
    set_lang(setup.lang);
    let agent = match Agent::open(&setup) {
        Ok(a) => a,
        Err((title, text)) => {
            send(out, &Reply::Failed { title, text });
            return 3;
        }
    };
    if !agent.wait_for_login() {
        send(
            out,
            &Reply::Failed {
                title: tr("Nicht bei Bambu Lab angemeldet", "Not signed in to Bambu Lab").into(),
                text: tr(
                    "Bambu Access druckt mit der Anmeldung von Bambu Studio. Öffne Bambu Studio, melde dich mit deinem Bambu-Lab-Konto an und versuche es dann noch einmal.",
                    "Bambu Access prints with the sign-in of Bambu Studio. Open Bambu Studio, sign in with your Bambu Lab account and then try again.",
                )
                .into(),
            },
        );
        return 4;
    }
    // the connection for printer reports takes a few seconds; it builds up while the window
    // asks for the printer list
    unsafe { ffi::bp_connect_server(agent.h) };
    agent.update_cert();
    send(out, &Reply::Ready { user: agent.user_name() });
    loop {
        let command = match rx.recv_timeout(Duration::from_millis(500)) {
            Ok(c) => c,
            Err(RecvTimeoutError::Timeout) => {
                // keeps the queue of the plugin short while nobody asks
                while agent.poll(Duration::ZERO).is_some() {}
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => return 0,
        };
        let reply = match command {
            Command::Printers => agent.printers().map(|list| Reply::Printers { list }),
            Command::Status { dev_id } => agent.status(&dev_id).map(|r| Reply::Status {
                state: r.get("gcode_state").and_then(Value::as_str).unwrap_or("").to_string(),
                trays: cloud::trays(&r),
                status: Box::new(cloud::printer_status(&r)),
                dev_id,
            }),
            Command::Control { dev_id, action } => agent.control(&dev_id, action).map(|text| Reply::Done { text }),
            Command::Print(job) => agent.print(&job, &rx, out).map(|()| Reply::Printed),
            Command::Cancel => continue,
        };
        send(out, &reply.unwrap_or_else(|(title, text)| Reply::Failed { title, text }));
    }
}

