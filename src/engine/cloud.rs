//! Printing on a Bambu Lab printer through Bambu Cloud, with the network plugin of Bambu Studio
//! and the sign-in saved there. The approach comes from bambuprint (UI-Hater/bambuprint).
//!
//! The plugin runs in a second process (`cloud_agent`, Windows only), so that a crash in it
//! cannot take the window along. This module holds what both processes share and what works
//! without the plugin: the messages between them, the plates and filaments of a sliced file,
//! and the assignment of filaments to the trays of the AMS.

use super::i18n::{Lang, tr};
use super::project::color_name;
use crate::trf;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

/// First argument of the second process.
pub const FLAG: &str = "--bambu-cloud";

/// The plugin versions this build can talk to: the first three parts must be the same.
pub const PLUGIN_LINE: &str = "02.09.02";

/// What the second process needs to start the plugin the way Bambu Studio does.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Setup {
    /// `bambu_networking.dll` in the data folder of Bambu Studio.
    pub plugin: PathBuf,
    /// The data folder of Bambu Studio: it holds the sign-in that is used.
    pub config_dir: PathBuf,
    /// Log files of the plugin, in the data folder of this program.
    pub log_dir: PathBuf,
    /// `resources/cert` of the installation.
    pub cert_dir: PathBuf,
    pub studio_version: String,
    pub country_code: String,
    pub device_id: String,
    pub lang: Lang,
}

/// From the window to the second process, one JSON line each.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Command {
    Printers,
    Status { dev_id: String },
    Print(Job),
    Cancel,
    Control { dev_id: String, action: Action },
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Job {
    pub file: PathBuf,
    pub plate: u32,
    pub dev_id: String,
    pub dev_name: String,
    pub task_name: String,
    pub use_ams: bool,
    pub bed_leveling: bool,
    pub flow_cali: bool,
    pub timelapse: bool,
}

/// From the second process to the window, one JSON line each.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Reply {
    /// The plugin runs and Bambu Studio is signed in.
    Ready { user: String },
    Printers { list: Vec<Printer> },
    Status { dev_id: String, state: String, trays: Vec<Tray>, status: Box<PrinterStatus> },
    /// A command for the printer was carried out; says what happened.
    Done { text: String },
    /// A step of sending a print job; `percent` of the upload, or -1.
    Stage { stage: i32, percent: i32 },
    Printed,
    /// In the language of the setup, with what to do.
    Failed { title: String, text: String },
}

/// A printer bound to the account, as the cloud lists it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Printer {
    pub dev_id: String,
    #[serde(default, alias = "dev_name")]
    pub name: String,
    #[serde(default, alias = "dev_online")]
    pub online: bool,
    #[serde(default)]
    pub print_status: String,
    #[serde(default)]
    pub dev_product_name: String,
}

impl Printer {
    /// "Werkstatt, P1S, bereit"
    pub fn describe(&self) -> String {
        let mut s = self.name.clone();
        if !self.dev_product_name.is_empty() {
            s.push_str(&format!(", {}", self.dev_product_name));
        }
        let state = if self.online { state_text(&self.print_status) } else { tr("ausgeschaltet oder offline", "switched off or offline").into() };
        format!("{s}, {state}")
    }
}

/// The printer list of the cloud.
pub fn parse_printers(body: &str) -> Result<Vec<Printer>, String> {
    #[derive(Deserialize)]
    struct List {
        #[serde(default)]
        devices: Vec<Printer>,
    }
    serde_json::from_str::<List>(body).map(|l| l.devices).map_err(|e| e.to_string())
}

/// The state a printer reports (`gcode_state`, `print_status`), in words.
pub fn state_text(state: &str) -> String {
    match state.to_ascii_uppercase().as_str() {
        "IDLE" | "" => tr("bereit", "ready").into(),
        "FINISH" => tr("bereit, letzter Druck fertig", "ready, last print finished").into(),
        "FAILED" => tr("bereit, letzter Druck abgebrochen", "ready, last print stopped").into(),
        "RUNNING" => tr("druckt gerade", "printing").into(),
        "PAUSE" => tr("Druck pausiert", "print paused").into(),
        "PREPARE" | "SLICING" => tr("bereitet einen Druck vor", "preparing a print").into(),
        other => other.to_lowercase(),
    }
}

/// True while the printer is busy with another job.
pub fn is_busy(state: &str) -> bool {
    matches!(state.to_ascii_uppercase().as_str(), "RUNNING" | "PAUSE" | "PREPARE" | "SLICING")
}

/// Tray id of the external spool holder.
const EXTERNAL_TRAY: i32 = 254;

/// Where a filament is loaded on the printer.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    /// AMS unit * 4 + tray; AMS HT units have ids from 128.
    Ams(i32),
    External,
}

impl Slot {
    pub fn describe(self) -> String {
        match self {
            Slot::External => tr("externe Spule", "external spool").into(),
            Slot::Ams(n) if n >= 128 => trf!("AMS HT {}", "AMS HT {}", n - 127),
            Slot::Ams(n) => trf!("AMS {}, Fach {}", "AMS {}, tray {}", n / 4 + 1, n % 4 + 1),
        }
    }

    fn tray_id(self) -> i32 {
        match self {
            Slot::Ams(n) => n,
            Slot::External => EXTERNAL_TRAY,
        }
    }

    fn ams_and_slot(self) -> (i32, i32) {
        match self {
            Slot::Ams(n) if n >= 128 => (n, 0),
            Slot::Ams(n) => (n / 4, n % 4),
            Slot::External => (EXTERNAL_TRAY, 0),
        }
    }
}

/// A loaded tray as the printer reports it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Tray {
    pub slot: Slot,
    /// PLA, PETG, ...
    pub kind: String,
    /// "RRGGBBAA"
    pub color: String,
}

impl Tray {
    /// "AMS 1, Fach 2: PLA, Rot"
    pub fn describe(&self) -> String {
        format!("{}: {}, {}", self.slot.describe(), self.kind, color_name(&hex(&self.color)))
    }
}

/// "RRGGBBAA" or "#RRGGBB" as "#RRGGBB".
fn hex(c: &str) -> String {
    let h = c.trim_start_matches('#');
    format!("#{}", h.get(..6).unwrap_or(h).to_uppercase())
}

/// The loaded trays in the status report of a printer: AMS units first, then the external spool.
pub fn trays(report: &Map<String, Value>) -> Vec<Tray> {
    let num = |v: Option<&Value>| v.and_then(|v| v.as_str().and_then(|s| s.parse::<i32>().ok()).or(v.as_i64().map(|n| n as i32)));
    let text = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let mut out = Vec::new();
    for unit in report.get("ams").and_then(|a| a.get("ams")).and_then(Value::as_array).into_iter().flatten() {
        let ams = num(unit.get("id")).unwrap_or(0);
        for tray in unit.get("tray").and_then(Value::as_array).into_iter().flatten() {
            let kind = text(tray, "tray_type");
            if kind.is_empty() {
                continue;
            }
            let slot = if ams >= 128 { Slot::Ams(ams) } else { Slot::Ams(ams * 4 + num(tray.get("id")).unwrap_or(0)) };
            out.push(Tray { slot, kind, color: text(tray, "tray_color") });
        }
    }
    if let Some(vt) = report.get("vt_tray") {
        let kind = text(vt, "tray_type");
        if !kind.is_empty() {
            out.push(Tray { slot: Slot::External, kind, color: text(vt, "tray_color") });
        }
    }
    out
}

/// A filament used on a plate of a sliced file.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Filament {
    /// Number in the project, from 1.
    pub id: u32,
    pub kind: String,
    /// "#RRGGBB"
    pub color: String,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Plate {
    pub index: u32,
    pub filaments: Vec<Filament>,
    /// Code the printer expects, such as `textured_plate`.
    pub bed_type: Option<String>,
}

/// What printing needs to know about a sliced file (`.gcode.3mf`).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Sliced {
    /// Only plates with G-code.
    pub plates: Vec<Plate>,
    pub bed_type: Option<String>,
    /// Filaments of the project, the length of the AMS mapping.
    pub filament_count: usize,
}

impl Sliced {
    pub fn plate(&self, index: u32) -> Option<&Plate> {
        self.plates.iter().find(|p| p.index == index)
    }

    pub fn bed_type(&self, plate: &Plate) -> String {
        plate.bed_type.clone().or_else(|| self.bed_type.clone()).unwrap_or_else(|| "auto".into())
    }
}

/// Build plates: the name in Bambu Studio and the code the printer expects in a task.
const PLATES: &[(&str, &str)] = &[
    ("Textured PEI Plate", "textured_plate"),
    ("Cool Plate", "cool_plate"),
    ("Engineering Plate", "eng_plate"),
    ("High Temp Plate", "hot_plate"),
    ("Supertack Plate", "supertack_plate"),
];

fn bed_type_code(name: &str) -> String {
    match PLATES.iter().find(|(n, _)| *n == name) {
        Some((_, code)) => code,
        None if name.contains('_') => name,
        None => "auto",
    }
    .to_string()
}

/// Reads plates, filaments and build plate of a sliced file.
pub fn read_sliced(path: &Path) -> Option<Sliced> {
    const LIMIT: u64 = 16 << 20;
    let mut zip = zip::ZipArchive::new(File::open(path).ok()?).ok()?;
    let names: Vec<String> = zip.file_names().map(String::from).collect();
    let mut read = |name: &str| {
        let mut s = String::new();
        zip.by_name(name).ok()?.take(LIMIT).read_to_string(&mut s).ok()?;
        Some(s)
    };
    let mut plates: BTreeMap<u32, Plate> = BTreeMap::new();
    for n in names.iter().filter_map(|n| n.strip_prefix("Metadata/plate_")?.strip_suffix(".gcode")?.parse::<u32>().ok()) {
        plates.insert(n, Plate { index: n, ..Default::default() });
    }
    if let Some(xml) = read("Metadata/slice_info.config") {
        for block in blocks(&xml, "plate") {
            let meta: BTreeMap<String, String> =
                tags(block, "metadata").into_iter().filter_map(|a| Some((a.get("key")?.clone(), a.get("value")?.clone()))).collect();
            let Some(plate) = meta.get("index").and_then(|v| v.parse::<u32>().ok()).and_then(|i| plates.get_mut(&i)) else { continue };
            plate.filaments = tags(block, "filament")
                .into_iter()
                .filter_map(|a| {
                    Some(Filament { id: a.get("id")?.parse().ok()?, kind: a.get("type").cloned().unwrap_or_default(), color: a.get("color").cloned().unwrap_or_default() })
                })
                .collect();
        }
    }
    for (index, plate) in plates.iter_mut() {
        let json = read(&format!("Metadata/plate_{index}.json")).and_then(|s| serde_json::from_str::<Value>(&s).ok());
        plate.bed_type = json.and_then(|j| j.get("bed_type")?.as_str().filter(|s| !s.is_empty()).map(String::from));
    }
    let mut sliced = Sliced { plates: plates.into_values().collect(), ..Default::default() };
    if let Some(settings) = read("Metadata/project_settings.config").and_then(|s| serde_json::from_str::<Value>(&s).ok()) {
        sliced.bed_type = settings.get("curr_bed_type").and_then(Value::as_str).map(bed_type_code);
        sliced.filament_count =
            ["filament_colour", "filament_type"].iter().filter_map(|k| settings.get(*k).and_then(Value::as_array).map(Vec::len)).max().unwrap_or(0);
    }
    let highest = sliced.plates.iter().flat_map(|p| &p.filaments).map(|f| f.id as usize).max().unwrap_or(0);
    sliced.filament_count = sliced.filament_count.max(highest);
    (!sliced.plates.is_empty()).then_some(sliced)
}

/// Inner text of every `<tag>...</tag>`.
fn blocks<'a>(xml: &'a str, tag: &str) -> Vec<&'a str> {
    let (open, close) = (format!("<{tag}>"), format!("</{tag}>"));
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(start) = rest.find(&open) {
        let after = &rest[start + open.len()..];
        let Some(end) = after.find(&close) else { break };
        out.push(&after[..end]);
        rest = &after[end + close.len()..];
    }
    out
}

/// Attributes of every `<tag .../>`.
fn tags(xml: &str, tag: &str) -> Vec<BTreeMap<String, String>> {
    let open = format!("<{tag} ");
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(start) = rest.find(&open) {
        let after = &rest[start + open.len()..];
        let end = after.find('>').unwrap_or(after.len());
        let mut map = BTreeMap::new();
        let mut attrs = &after[..end];
        while let Some(eq) = attrs.find("=\"") {
            let key = attrs[..eq].trim().trim_start_matches('/').to_string();
            let value = &attrs[eq + 2..];
            let Some(close) = value.find('"') else { break };
            let text = value[..close].replace("&quot;", "\"").replace("&apos;", "'").replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&");
            map.insert(key, text);
            attrs = &value[close + 1..];
        }
        out.push(map);
        rest = &after[end..];
    }
    out
}

fn distance(a: &str, b: &str) -> i32 {
    let rgb = |c: &str| {
        let h = hex(c);
        let p = |i: usize| i32::from_str_radix(h.get(i..i + 2)?, 16).ok();
        Some((p(1)?, p(3)?, p(5)?))
    };
    match (rgb(a), rgb(b)) {
        (Some((r1, g1, b1)), Some((r2, g2, b2))) => (r1 - r2).pow(2) + (g1 - g2).pow(2) + (b1 - b2).pow(2),
        _ => i32::MAX / 2,
    }
}

/// Gives every filament of the plate a loaded tray of the same material, the closest colour first.
pub fn auto_map(plate: &Plate, loaded: &[Tray]) -> Result<Vec<(u32, Slot)>, String> {
    let mut out: Vec<(u32, Slot)> = Vec::new();
    for f in &plate.filaments {
        let free = loaded.iter().filter(|t| t.kind.eq_ignore_ascii_case(&f.kind) && !out.iter().any(|(_, s)| *s == t.slot));
        match free.min_by_key(|t| distance(&f.color, &t.color)) {
            Some(t) => out.push((f.id, t.slot)),
            None => {
                let have: Vec<String> = loaded.iter().map(Tray::describe).collect();
                let have = if have.is_empty() { tr("nichts", "nothing").to_string() } else { have.join("; ") };
                return Err(trf!(
                    "Für Filament {} ({}, {}) ist kein passendes Filament eingelegt. Eingelegt: {}.\n\nLege es ein, oder drucke ohne AMS von der externen Spule.",
                    "No matching filament is loaded for filament {} ({}, {}). Loaded: {}.\n\nLoad it, or print without the AMS from the external spool.",
                    f.id,
                    f.kind,
                    color_name(&hex(&f.color)),
                    have
                ));
            }
        }
    }
    Ok(out)
}

/// Every filament from the external spool.
pub fn external(plate: &Plate) -> Vec<(u32, Slot)> {
    plate.filaments.iter().map(|f| (f.id, Slot::External)).collect()
}

/// "Filament 1 (PLA, Weiß): AMS 1, Fach 2" per line.
pub fn describe_map(plate: &Plate, pairs: &[(u32, Slot)]) -> String {
    let line = |(id, slot): &(u32, Slot)| {
        let f = plate.filaments.iter().find(|f| f.id == *id);
        let what = f.map(|f| format!(" ({}, {})", f.kind, color_name(&hex(&f.color)))).unwrap_or_default();
        trf!("Filament {}{}: {}", "Filament {}{}: {}", id, what, slot.describe())
    };
    pairs.iter().map(line).collect::<Vec<_>>().join("\n")
}

/// The filament mapping as Bambu Studio sends it (`SelectMachine.cpp`).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Mapping {
    pub ams_mapping: String,
    pub ams_mapping2: String,
    pub ams_mapping_info: String,
    pub use_ams: bool,
}

pub fn build_mapping(filament_count: usize, plate: &Plate, pairs: &[(u32, Slot)], loaded: &[Tray]) -> Mapping {
    let count = filament_count.max(pairs.iter().map(|(id, _)| *id as usize).max().unwrap_or(0));
    let (mut v0, mut v1, mut info) = (Vec::new(), Vec::new(), Vec::new());
    for id in 1..=count as u32 {
        match pairs.iter().find(|(f, _)| *f == id) {
            Some((_, slot)) => {
                let fil = plate.filaments.iter().find(|f| f.id == id);
                let target = loaded.iter().find(|t| t.slot == *slot).map(|t| t.color.clone()).unwrap_or_default();
                let (ams, s) = slot.ams_and_slot();
                v0.push(if *slot == Slot::External { -1 } else { slot.tray_id() });
                v1.push(json!({ "ams_id": ams, "slot_id": s }));
                info.push(json!({
                    "ams": slot.tray_id(),
                    "sourceColor": fil.map(|f| format!("{}FF", hex(&f.color).trim_start_matches('#'))).unwrap_or_default(),
                    "targetColor": target,
                    "filamentId": "",
                    "filamentType": fil.map(|f| f.kind.clone()).unwrap_or_default(),
                    "nozzleId": 0,
                }));
            }
            None => {
                v0.push(-1);
                v1.push(json!({ "ams_id": 255, "slot_id": 255 }));
                info.push(json!({ "ams": -1, "targetColor": "", "filamentId": "", "filamentType": "" }));
            }
        }
    }
    Mapping {
        ams_mapping: Value::from(v0).to_string(),
        ams_mapping2: Value::from(v1).to_string(),
        ams_mapping_info: Value::from(info).to_string(),
        use_ams: pairs.iter().any(|(_, s)| *s != Slot::External),
    }
}

/// A step of sending, as the plugin reports it.
pub fn stage_text(stage: i32, percent: i32) -> String {
    match stage {
        0 => tr("Druckauftrag wird angelegt", "Creating the print job").into(),
        1 if percent > 0 => trf!("Wird hochgeladen, {} Prozent", "Uploading, {} percent", percent),
        1 => tr("Wird hochgeladen", "Uploading").into(),
        2 => tr("Warte auf Bambu Cloud", "Waiting for Bambu Cloud").into(),
        3 => tr("Wird an den Drucker geschickt", "Sending to the printer").into(),
        4 | 5 => tr("Warte auf den Drucker", "Waiting for the printer").into(),
        _ => tr("Gesendet", "Sent").into(),
    }
}

/// What an error code of `start_print` means.
pub fn error_text(code: i32) -> String {
    match code {
        -17 => tr("Zeitüberschreitung. Versuche es noch einmal.", "Timed out. Try again."),
        -18 => tr("Abgebrochen.", "Cancelled."),
        -24 | -25 => tr("Bambu Cloud hat den Druckauftrag nicht angenommen: Die Druckdatei passt nicht zu einem Drucker, den die Cloud kennt. Slice noch einmal.", "Bambu Cloud did not accept the print job: the print file does not match a printer the cloud knows. Slice again."),
        -26 => tr(
            "Bambu Lab hat den Auftrag nicht angenommen, weil die Signatur fehlt oder abgelehnt wurde. Versuche es noch einmal; bleibt es dabei, drucke mit „Mit Bambu Connect drucken“ im Reiter Ergebnis.",
            "Bambu Lab did not accept the job because its signature is missing or was refused. Try again; if it stays like this, print with “Print with Bambu Connect” on the Result tab.",
        ),
        -3010 | -3110 => tr("Bambu Cloud konnte das Projekt nicht anlegen. Versuche es später noch einmal.", "Bambu Cloud could not create the project. Try again later."),
        -3020 | -3030 | -3100 | -3040 | -3050 | -3060 => {
            tr("Das Hochladen zu Bambu Cloud ist fehlgeschlagen. Prüfe die Internetverbindung.", "Uploading to Bambu Cloud failed. Check the internet connection.")
        }
        -3070 => tr("Die Druckdatei wurde nicht gefunden. Slice noch einmal.", "The print file was not found. Slice again."),
        -3080 => tr("Bambu Cloud erlaubt das Hochladen nicht. Melde dich in Bambu Studio neu an.", "Bambu Cloud does not allow the upload. Sign in to Bambu Studio again."),
        -3090 => tr("Die Datei ist größer als 1 GB.", "The file is larger than 1 GB."),
        -3120 => tr("Bambu Cloud hat den Druckauftrag abgelehnt.", "Bambu Cloud refused the print job."),
        -3130 => tr("Der Drucker hat den Auftrag nicht bestätigt. Ist er eingeschaltet und verbunden?", "The printer did not confirm the job. Is it switched on and connected?"),
        -3140 => tr("Der Drucker ist noch nicht bereit. Versuche es in einer Minute noch einmal.", "The printer is not ready yet. Try again in a minute."),
        _ => tr("Das Senden an den Drucker ist fehlgeschlagen.", "Sending to the printer failed."),
    }
    .to_string()
}

/// What the printer is doing, from its report.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct PrinterStatus {
    /// `gcode_state`: IDLE, PREPARE, RUNNING, PAUSE, FINISH, FAILED
    pub state: String,
    /// `stg_cur`: the step of the printer, see `stage_name`
    pub stage: Option<i64>,
    pub task: String,
    pub percent: Option<i64>,
    pub remaining_min: Option<i64>,
    pub layer: Option<i64>,
    pub layers: Option<i64>,
    pub nozzle: Option<f64>,
    pub nozzle_target: Option<f64>,
    pub bed: Option<f64>,
    pub bed_target: Option<f64>,
    /// 1 silent, 2 standard, 3 sport, 4 ludicrous
    pub speed: Option<u8>,
    /// `print_error`, 0 for none
    pub error: i64,
    /// Health messages of the printer as codes like 0300_0100_0001_0001.
    pub hms: Vec<String>,
}

pub fn printer_status(r: &Map<String, Value>) -> PrinterStatus {
    let int = |k: &str| r.get(k).and_then(|v| v.as_i64().or_else(|| v.as_str()?.trim().parse().ok()));
    let float = |k: &str| r.get(k).and_then(|v| v.as_f64().or_else(|| v.as_str()?.trim().parse().ok()));
    let text = |k: &str| r.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let hms = r.get("hms").and_then(Value::as_array).into_iter().flatten().filter_map(|h| {
        let (attr, code) = (h.get("attr")?.as_u64()?, h.get("code")?.as_u64()?);
        Some(format!("{:04X}_{:04X}_{:04X}_{:04X}", attr >> 16, attr & 0xFFFF, code >> 16, code & 0xFFFF))
    });
    PrinterStatus {
        state: text("gcode_state").to_ascii_uppercase(),
        stage: int("stg_cur"),
        task: text("subtask_name"),
        percent: int("mc_percent"),
        remaining_min: int("mc_remaining_time"),
        layer: int("layer_num"),
        layers: int("total_layer_num"),
        nozzle: float("nozzle_temper"),
        nozzle_target: float("nozzle_target_temper"),
        bed: float("bed_temper"),
        bed_target: float("bed_target_temper"),
        speed: int("spd_lvl").and_then(|n| u8::try_from(n).ok()).filter(|n| (1..=4).contains(n)),
        error: int("print_error").unwrap_or(0),
        hms: hms.collect(),
    }
}

impl PrinterStatus {
    pub fn printing(&self) -> bool {
        matches!(self.state.as_str(), "RUNNING" | "PREPARE" | "SLICING")
    }

    pub fn paused(&self) -> bool {
        self.state == "PAUSE"
    }

    /// Free for a new job or a calibration.
    pub fn idle(&self) -> bool {
        !self.printing() && !self.paused()
    }

    /// The state and the current step in a few words, to announce when it changes.
    pub fn headline(&self) -> String {
        let mut s = state_text(&self.state);
        if !self.idle()
            && let Some(step) = self.stage.and_then(stage_name)
        {
            s.push_str(&format!(", {step}"));
        }
        s
    }

    /// Everything worth knowing, one fact per line.
    pub fn describe(&self) -> String {
        let mut lines = vec![trf!("Zustand: {}", "State: {}", self.headline())];
        if !self.task.is_empty() && !self.idle() {
            lines.push(trf!("Druckauftrag: {}", "Print job: {}", self.task));
        }
        if !self.idle() {
            let mut p = Vec::new();
            if let Some(n) = self.percent {
                p.push(trf!("{} Prozent", "{} percent", n));
            }
            if let (Some(l), Some(t)) = (self.layer, self.layers)
                && t > 0
            {
                p.push(trf!("Schicht {} von {}", "layer {} of {}", l, t));
            }
            if let Some(m) = self.remaining_min.filter(|m| *m > 0) {
                p.push(trf!("noch {}", "{} left", super::i18n::duration(m as f64 * 60.0)));
            }
            if !p.is_empty() {
                lines.push(trf!("Fortschritt: {}", "Progress: {}", p.join(", ")));
            }
        }
        let temp = |now: Option<f64>, target: Option<f64>| match (now, target) {
            (Some(n), Some(t)) if t > 0.0 => Some(trf!("{} von {} °C", "{} of {} °C", n.round(), t.round())),
            (Some(n), _) => Some(format!("{} °C", n.round())),
            _ => None,
        };
        let mut t = Vec::new();
        if let Some(s) = temp(self.nozzle, self.nozzle_target) {
            t.push(trf!("Düse {}", "nozzle {}", s));
        }
        if let Some(s) = temp(self.bed, self.bed_target) {
            t.push(trf!("Druckbett {}", "bed {}", s));
        }
        if !t.is_empty() {
            lines.push(trf!("Temperatur: {}", "Temperature: {}", t.join(", ")));
        }
        if let Some(s) = self.speed.filter(|_| !self.idle()) {
            lines.push(trf!("Geschwindigkeit: {}", "Speed: {}", speed_name(s)));
        }
        if self.error != 0 {
            let code = format!("{:08X}", self.error);
            lines.push(trf!(
                "Fehler {}_{}. Die Erklärung steht im Bambu-Lab-Wiki unter diesem Code.",
                "Error {}_{}. The Bambu Lab wiki explains this code.",
                &code[..4],
                &code[4..]
            ));
        }
        for h in &self.hms {
            lines.push(trf!("Meldung des Druckers: HMS {}", "Message from the printer: HMS {}", h));
        }
        lines.join("\n")
    }
}

/// The step a printer reports in `stg_cur` (`get_stage_string` in Bambu Studio).
pub fn stage_name(stage: i64) -> Option<String> {
    let (de, en) = match stage {
        1 => ("Druckbett wird vermessen", "Auto bed leveling"),
        2 => ("Druckbett heizt vor", "Heatbed preheating"),
        3 => ("Vibrationsausgleich", "Vibration compensation"),
        4 => ("Filament wird gewechselt", "Changing filament"),
        5 => ("Pause (M400)", "M400 pause"),
        6 => ("Pause, Filament ist ausgegangen", "Paused, filament ran out"),
        7 => ("Düse heizt", "Heating nozzle"),
        8 => ("Dynamischer Fluss wird kalibriert", "Calibrating dynamic flow"),
        9 => ("Druckbett wird abgetastet", "Scanning bed surface"),
        10 => ("Erste Schicht wird geprüft", "Inspecting first layer"),
        11 => ("Druckplatte wird erkannt", "Identifying build plate type"),
        12 | 18 => ("Micro Lidar wird kalibriert", "Calibrating Micro Lidar"),
        13 => ("Druckkopf fährt in die Ausgangsposition", "Homing toolhead"),
        14 => ("Düsenspitze wird gereinigt", "Cleaning nozzle tip"),
        15 => ("Extrudertemperatur wird geprüft", "Checking extruder temperature"),
        16 => ("Von dir pausiert", "Paused by the user"),
        17 => ("Pause, vordere Abdeckung abgefallen", "Paused, front cover fell off"),
        19 => ("Flussrate wird kalibriert", "Calibrating flow ratio"),
        20 => ("Pause, Störung der Düsentemperatur", "Paused, nozzle temperature malfunction"),
        21 => ("Pause, Störung der Druckbetttemperatur", "Paused, heatbed temperature malfunction"),
        22 => ("Filament wird entladen", "Unloading filament"),
        23 => ("Pause, Schrittverlust", "Paused, step loss"),
        24 => ("Filament wird geladen", "Loading filament"),
        25 => ("Motorgeräusche werden ausgeglichen", "Motor noise cancellation"),
        26 => ("Pause, AMS nicht verbunden", "Paused, AMS offline"),
        27 => ("Pause, Hotend-Lüfter zu langsam", "Paused, heatbreak fan too slow"),
        28 => ("Pause, Problem mit der Kammertemperatur", "Paused, chamber temperature problem"),
        29 => ("Kammer kühlt ab", "Cooling chamber"),
        30 => ("Pause, vom G-Code eingefügt", "Paused by G-code"),
        32 => ("Pause, Düse verklumpt", "Paused, nozzle clumping"),
        33 => ("Pause, Fehler am Schneider", "Paused, cutter error"),
        34 => ("Pause, Fehler in der ersten Schicht", "Paused, first layer error"),
        35 => ("Pause, Düse verstopft", "Paused, nozzle clog"),
        36 | 38 => ("Bewegungsgenauigkeit wird gemessen", "Measuring motion precision"),
        37 => ("Bewegungsgenauigkeit wird verbessert", "Enhancing motion precision"),
        39 => ("Düsenversatz wird kalibriert", "Nozzle offset calibration"),
        40 | 47 | 48 => ("Druckbett wird vermessen", "Auto bed leveling"),
        49 => ("Kammer heizt", "Heating chamber"),
        50 | 54 => ("Druckbetttemperatur wird angepasst", "Adjusting heatbed temperature"),
        51 => ("Kalibrierlinien werden gedruckt", "Printing calibration lines"),
        _ => return None,
    };
    Some(tr(de, en).to_string())
}

pub fn speed_name(level: u8) -> String {
    match level {
        1 => tr("Leise", "Silent"),
        3 => tr("Sport", "Sport"),
        4 => tr("Wahnsinnig schnell", "Ludicrous"),
        _ => tr("Standard", "Standard"),
    }
    .to_string()
}

/// Commands for a printer, as Bambu Studio sends them (`DeviceManager.cpp`).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Action {
    Pause,
    Resume,
    Stop,
    Speed { level: u8 },
    Calibrate { bed_leveling: bool, vibration: bool, motor_noise: bool, lidar: bool },
}

/// Which calibrations a printer offers besides bed leveling and vibration compensation:
/// (Micro Lidar, motor noise cancellation).
pub fn extra_calibrations(product: &str) -> (bool, bool) {
    let p = product.trim().to_ascii_uppercase();
    (p.starts_with("X1"), p.starts_with("A1"))
}

impl Action {
    pub fn message(self, seq: u64) -> String {
        let seq = seq.to_string();
        let msg = match self {
            Action::Pause => json!({"print": {"command": "pause", "param": "", "sequence_id": seq}}),
            Action::Resume => json!({"print": {"command": "resume", "param": "", "sequence_id": seq}}),
            Action::Stop => json!({"print": {"command": "stop", "param": "", "sequence_id": seq}}),
            Action::Speed { level } => json!({"print": {"command": "print_speed", "param": level.clamp(1, 4).to_string(), "sequence_id": seq}}),
            Action::Calibrate { bed_leveling, vibration, motor_noise, lidar } => {
                let option = (u32::from(motor_noise) << 3) | (u32::from(vibration) << 2) | (u32::from(bed_leveling) << 1) | u32::from(lidar);
                json!({"print": {"command": "calibration", "option": option, "sequence_id": seq}})
            }
        };
        msg.to_string()
    }

    /// Quality of service of the message, as Bambu Studio uses it.
    pub fn qos(self) -> i32 {
        match self {
            Action::Pause | Action::Resume | Action::Stop => 1,
            _ => 0,
        }
    }

    /// Whether the printer is in a state where the command makes sense.
    pub fn allowed(self, s: &PrinterStatus) -> Result<(), String> {
        let now = || state_text(&s.state);
        match self {
            Action::Pause if !s.printing() => Err(trf!("Es läuft kein Druck, der sich pausieren lässt. Der Drucker ist {}.", "There is no print to pause. The printer is {}.", now())),
            Action::Resume if !s.paused() => Err(trf!("Es ist kein Druck pausiert. Der Drucker ist {}.", "No print is paused. The printer is {}.", now())),
            Action::Stop | Action::Speed { .. } if s.idle() => Err(trf!("Es läuft gerade kein Druck. Der Drucker ist {}.", "No print is running. The printer is {}.", now())),
            Action::Calibrate { bed_leveling, vibration, motor_noise, lidar } => {
                if !s.idle() {
                    return Err(trf!("Kalibrieren geht nur, wenn kein Druck läuft. Der Drucker ist {}.", "Calibrating works only while no print is running. The printer is {}.", now()));
                }
                if !(bed_leveling || vibration || motor_noise || lidar) {
                    return Err(tr("Wähle mindestens eine Kalibrierung.", "Choose at least one calibration.").into());
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    pub fn done_text(self) -> String {
        match self {
            Action::Pause => tr("Der Druck ist pausiert.", "The print is paused.").into(),
            Action::Resume => tr("Der Druck geht weiter.", "The print continues.").into(),
            Action::Stop => tr("Der Druck ist abgebrochen.", "The print is stopped.").into(),
            Action::Speed { level } => trf!("Geschwindigkeit ist jetzt {}.", "Speed is now {}.", speed_name(level)),
            Action::Calibrate { .. } => tr("Die Kalibrierung hat begonnen. Der Zustand zeigt, wie weit sie ist.", "The calibration has started. The state shows how far it is.").into(),
        }
    }

    pub fn sent_text(self) -> String {
        match self {
            Action::Pause => tr("Pause wurde gesendet.", "Pause was sent."),
            Action::Resume => tr("Fortsetzen wurde gesendet.", "Resume was sent."),
            Action::Stop => tr("Abbrechen wurde gesendet.", "Stop was sent."),
            Action::Speed { .. } => tr("Die Geschwindigkeit wurde gesendet.", "The speed was sent."),
            Action::Calibrate { .. } => tr("Die Kalibrierung wurde gesendet.", "The calibration was sent."),
        }
        .to_string()
    }
}

/// The region Bambu Studio is set to, as the cloud expects it (`AppConfig::get_country_code`).
pub fn country_code(region: &str) -> &'static str {
    match region {
        "CHN" | "China" => "CN",
        "USA" | "Europe" | "North America" => "US",
        _ => "Others",
    }
}

/// Gathers what the second process needs. Of `BambuStudio.conf` it reads only the region and
/// the id of the installation, never the rest: that file holds access codes.
pub fn setup(studio: &super::studio::Studio, lang: Lang) -> Result<Setup, super::studio::Problem> {
    use super::studio::Problem;
    let missing = |text: &str| Problem::new(tr("Drucken über Bambu Cloud geht nicht", "Printing through Bambu Cloud is not possible"), text);
    let not_signed_in = tr(
        "Bambu Access druckt mit der Anmeldung von Bambu Studio. Öffne Bambu Studio, melde dich mit deinem Bambu-Lab-Konto an und versuche es dann noch einmal.",
        "Bambu Access prints with the sign-in of Bambu Studio. Open Bambu Studio, sign in with your Bambu Lab account and then try again.",
    );
    let config_dir = super::studio::data_dir().ok_or_else(|| missing(not_signed_in))?;
    let text = std::fs::read_to_string(config_dir.join("BambuStudio.conf")).map_err(|_| missing(not_signed_in))?;
    // a checksum line follows the JSON
    let json = text.rfind('}').and_then(|end| serde_json::from_str::<Value>(&text[..=end]).ok()).ok_or_else(|| missing(not_signed_in))?;
    let app = &json["app"];
    let region = app["region"].as_str().unwrap_or("");
    let device_id = app["slicer_uuid"].as_str().unwrap_or("").to_string();
    let resources = studio.exe.parent().map(|d| d.join("resources")).unwrap_or_default();
    Ok(Setup {
        plugin: config_dir.join("plugins").join("bambu_networking.dll"),
        log_dir: super::config::dir().join("log"),
        cert_dir: resources.join("cert"),
        studio_version: studio.version.clone().unwrap_or_else(|| format!("{PLUGIN_LINE}.00")),
        country_code: country_code(region).to_string(),
        device_id,
        config_dir,
        lang,
    })
}

/// The second process, seen from the window.
#[cfg(windows)]
pub struct Client {
    child: std::process::Child,
    stdin: std::sync::Arc<std::sync::Mutex<std::process::ChildStdin>>,
    replies: std::sync::mpsc::Receiver<Reply>,
}

#[cfg(windows)]
impl Client {
    /// Starts the second process and waits until it is signed in. Returns the account name.
    pub fn start(setup: &Setup) -> Result<(Client, String), (String, String)> {
        use std::io::{BufRead, BufReader};
        use std::os::windows::process::CommandExt;
        use std::process::Stdio;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let title = tr("Die Verbindung zu Bambu Cloud fehlt", "There is no connection to Bambu Cloud");
        let failed = |e: std::io::Error| (title.to_string(), e.to_string());
        let exe = std::env::current_exe().map_err(failed)?;
        let mut child = std::process::Command::new(exe)
            .arg(FLAG)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(failed)?;
        let stdout = child.stdout.take().expect("piped");
        let stdin = std::sync::Arc::new(std::sync::Mutex::new(child.stdin.take().expect("piped")));
        let (tx, replies) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                // the plugin may still print a line of its own; only replies count
                if let Ok(r) = serde_json::from_str::<Reply>(&line)
                    && tx.send(r).is_err()
                {
                    break;
                }
            }
        });
        let client = Client { child, stdin, replies };
        client.write(&serde_json::to_string(setup).unwrap_or_default()).map_err(|e| (title.to_string(), e))?;
        match client.next(std::time::Duration::from_secs(60)) {
            Reply::Ready { user } => Ok((client, user)),
            Reply::Failed { title, text } => Err((title, text)),
            _ => Err(ended()),
        }
    }

    fn write(&self, line: &str) -> Result<(), String> {
        use std::io::Write;
        let mut s = self.stdin.lock().map_err(|e| e.to_string())?;
        writeln!(s, "{line}").and_then(|()| s.flush()).map_err(|e| e.to_string())
    }

    fn next(&self, wait: std::time::Duration) -> Reply {
        match self.replies.recv_timeout(wait) {
            Ok(r) => r,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Reply::Failed {
                title: tr("Bambu Cloud antwortet nicht", "Bambu Cloud does not answer").into(),
                text: tr("Zeitüberschreitung. Prüfe die Internetverbindung und versuche es noch einmal.", "Timed out. Check the internet connection and try again.").into(),
            },
            Err(_) => {
                let (title, text) = ended();
                Reply::Failed { title, text }
            }
        }
    }

    /// Sends a command and waits for its answer. Steps of a print go to `step` meanwhile.
    pub fn request(&self, command: &Command, mut step: impl FnMut(&Reply)) -> Reply {
        if let Err(text) = self.write(&serde_json::to_string(command).unwrap_or_default()) {
            return Reply::Failed { title: ended().0, text };
        }
        // an upload of a large file over a slow line takes long; each step restarts the wait
        let wait = std::time::Duration::from_secs(if matches!(command, Command::Print(_)) { 600 } else { 90 });
        loop {
            let r = self.next(wait);
            match r {
                Reply::Stage { .. } => step(&r),
                _ => return r,
            }
        }
    }

    /// False once the second process has ended, for example after a crash of the plugin.
    pub fn alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    /// Asks a running print to stop. Works while `request` waits.
    pub fn canceller(&self) -> impl Fn() + Send + 'static {
        let stdin = self.stdin.clone();
        move || {
            use std::io::Write;
            if let Ok(mut s) = stdin.lock() {
                let line = serde_json::to_string(&Command::Cancel).unwrap_or_default();
                let _ = writeln!(s, "{line}").and_then(|()| s.flush());
            }
        }
    }
}

#[cfg(windows)]
impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(windows)]
fn ended() -> (String, String) {
    (
        tr("Die Verbindung zu Bambu Cloud ist abgebrochen", "The connection to Bambu Cloud broke off").into(),
        tr(
            "Das Netzwerk-Plugin von Bambu Studio hat sich unerwartet beendet. Bambu Access läuft weiter. Versuche es noch einmal; falls es wieder passiert, drucke über Bambu Connect oder Bambu Studio.",
            "The network plugin of Bambu Studio ended unexpectedly. Bambu Access keeps running. Try again; if it happens again, print through Bambu Connect or Bambu Studio.",
        )
        .into(),
    )
}

/// The model code of a printer (`N2S` for the A1) from the profiles of Bambu Studio.
fn model_id(profiles: &Path, printer_model: &str) -> Option<String> {
    let name = format!("{printer_model}.json");
    std::fs::read_dir(profiles).ok()?.flatten().find_map(|vendor| {
        let text = std::fs::read_to_string(vendor.path().join("machine").join(&name)).ok()?;
        let v: Value = serde_json::from_str(&text).ok()?;
        v.get("model_id")?.as_str().filter(|s| !s.is_empty()).map(String::from)
    })
}

/// Writes the model code of the printer into a sliced file where it is missing.
///
/// The command line of Bambu Studio reads that code only from `profiles/BBL/machine_full`
/// inside its installation, which a normal installation does not have, so it leaves
/// `printer_model_id` empty. Bambu Cloud then refuses the print job (error -25). Returns
/// true if the file was changed.
pub fn fill_model_id(file: &Path, profiles: &Path) -> Result<bool, String> {
    const INFO: &str = "Metadata/slice_info.config";
    const EMPTY: &str = r#"<metadata key="printer_model_id" value=""/>"#;
    let mut zip = zip::ZipArchive::new(File::open(file).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    let mut read = |name: &str| {
        let mut s = String::new();
        zip.by_name(name).ok()?.take(16 << 20).read_to_string(&mut s).ok()?;
        Some(s)
    };
    let Some(info) = read(INFO) else { return Ok(false) };
    if !info.contains(EMPTY) {
        return Ok(false);
    }
    let settings = read("Metadata/project_settings.config").and_then(|s| serde_json::from_str::<Value>(&s).ok());
    let printer_model = settings.as_ref().and_then(|s| s.get("printer_model")?.as_str().map(String::from)).unwrap_or_default();
    let Some(id) = model_id(profiles, &printer_model) else { return Ok(false) };
    let info = info.replace(EMPTY, &format!(r#"<metadata key="printer_model_id" value="{id}"/>"#));

    let temp = file.with_extension("tmp");
    let result = (|| -> zip::result::ZipResult<()> {
        let mut out = zip::ZipWriter::new(File::create(&temp)?);
        for i in 0..zip.len() {
            let entry = zip.by_index_raw(i)?;
            if entry.name() == INFO {
                drop(entry);
                use std::io::Write;
                out.start_file(INFO, zip::write::SimpleFileOptions::default())?;
                out.write_all(info.as_bytes())?;
            } else {
                out.raw_copy_file(entry)?;
            }
        }
        out.finish()?.sync_all()?;
        Ok(())
    })();
    drop(zip);
    if let Err(e) = result.map_err(|e| e.to_string()).and_then(|()| std::fs::rename(&temp, file).map_err(|e| e.to_string())) {
        let _ = std::fs::remove_file(&temp);
        return Err(e);
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plate() -> Plate {
        let f = |id, kind: &str, color: &str| Filament { id, kind: kind.into(), color: color.into() };
        Plate { index: 1, filaments: vec![f(1, "PLA", "#FFFFFF"), f(3, "PETG", "#FF0000")], bed_type: None }
    }

    #[test]
    fn filaments_go_to_trays_of_the_same_material_and_closest_colour() {
        let report = json!({"ams": {"ams": [{"id": "0", "tray": [
            {"id": "0", "tray_type": "PLA", "tray_color": "000000FF"},
            {"id": "1", "tray_type": "PLA", "tray_color": "FEFEFEFF"},
            {"id": "2", "tray_type": "PETG", "tray_color": "EE1111FF"},
            {"id": "3"}
        ]}]}, "vt_tray": {"tray_type": "TPU", "tray_color": "00FF00FF"}});
        let loaded = trays(report.as_object().unwrap());
        assert_eq!(loaded.len(), 4);
        assert_eq!(loaded[3].slot, Slot::External);
        assert_eq!(auto_map(&plate(), &loaded).unwrap(), [(1, Slot::Ams(1)), (3, Slot::Ams(2))]);
        assert!(auto_map(&plate(), &loaded[..2]).unwrap_err().contains("PETG"));
    }

    #[test]
    fn mapping_is_written_like_bambu_studio() {
        let m = build_mapping(4, &plate(), &[(1, Slot::Ams(5)), (3, Slot::External)], &[]);
        assert_eq!(m.ams_mapping, "[5,-1,-1,-1]");
        let v1: Value = serde_json::from_str(&m.ams_mapping2).unwrap();
        assert_eq!(v1[0], json!({"ams_id": 1, "slot_id": 1}));
        assert_eq!(v1[1], json!({"ams_id": 255, "slot_id": 255}));
        assert_eq!(v1[2], json!({"ams_id": 254, "slot_id": 0}));
        assert!(m.use_ams);
        assert!(!build_mapping(1, &plate(), &external(&plate()), &[]).use_ams);
    }

    #[test]
    fn messages_survive_the_trip_between_the_processes() {
        let job = Command::Print(Job {
            file: "a.gcode.3mf".into(),
            plate: 1,
            dev_id: "01P".into(),
            dev_name: "X".into(),
            task_name: "a".into(),
            use_ams: true,
            bed_leveling: true,
            flow_cali: false,
            timelapse: false,
        });
        let line = serde_json::to_string(&job).unwrap();
        assert!(!line.contains('\n'));
        assert_eq!(serde_json::from_str::<Command>(&line).unwrap(), job);
        let reply = Reply::Status {
            dev_id: "01P".into(),
            state: "IDLE".into(),
            trays: vec![Tray { slot: Slot::Ams(2), kind: "PLA".into(), color: "FFFFFFFF".into() }],
            status: Box::new(PrinterStatus { state: "IDLE".into(), speed: Some(2), ..Default::default() }),
        };
        assert_eq!(serde_json::from_str::<Reply>(&serde_json::to_string(&reply).unwrap()).unwrap(), reply);
    }

    #[test]
    fn printers_are_read_from_the_cloud_list() {
        let list = parse_printers(r#"{"message":"success","devices":[{"dev_id":"01S","dev_name":"Werkstatt","dev_online":true,"print_status":"IDLE","dev_product_name":"P1S"}]}"#).unwrap();
        assert_eq!(list[0].name, "Werkstatt");
        assert!(list[0].online);
    }

    #[test]
    fn plates_of_a_sliced_file_are_read() {
        let path = std::env::temp_dir().join(format!("bambu-access-sliced-{}.gcode.3mf", std::process::id()));
        let mut zip = zip::ZipWriter::new(File::create(&path).unwrap());
        let mut add = |name: &str, text: &str| {
            use std::io::Write;
            zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        };
        add("Metadata/plate_2.gcode", ";");
        add(
            "Metadata/slice_info.config",
            r##"<config><plate><metadata key="index" value="2"/><filament id="3" type="PETG" color="#00FF00" used_g="1"/></plate></config>"##,
        );
        add("Metadata/plate_2.json", r#"{"bed_type":"cool_plate"}"#);
        add("Metadata/project_settings.config", r##"{"curr_bed_type":"Textured PEI Plate","filament_colour":["#FFFFFF","#000000","#00FF00","#FF0000"]}"##);
        zip.finish().unwrap();
        let s = read_sliced(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(s.filament_count, 4);
        assert_eq!(s.plates.len(), 1);
        let p = s.plate(2).unwrap();
        assert_eq!(p.filaments[0].kind, "PETG");
        assert_eq!(s.bed_type(p), "cool_plate");
        assert_eq!(s.bed_type.as_deref(), Some("textured_plate"));
    }

    #[test]
    fn missing_printer_model_is_filled_in() {
        let base = std::env::temp_dir().join(format!("bambu-access-model-{}", std::process::id()));
        let machine = base.join("profiles").join("BBL").join("machine");
        std::fs::create_dir_all(&machine).unwrap();
        std::fs::write(machine.join("Bambu Lab A1.json"), r#"{"name":"Bambu Lab A1","model_id":"N2S"}"#).unwrap();
        let path = base.join("a.gcode.3mf");
        let mut zip = zip::ZipWriter::new(File::create(&path).unwrap());
        let mut add = |name: &str, text: &str, opts: zip::write::SimpleFileOptions| {
            use std::io::Write;
            zip.start_file(name, opts).unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        };
        let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        add("Metadata/plate_1.gcode", ";G-code", stored);
        add("Metadata/slice_info.config", r#"<config><plate><metadata key="printer_model_id" value=""/></plate></config>"#, Default::default());
        add("Metadata/project_settings.config", r#"{"printer_model":"Bambu Lab A1"}"#, Default::default());
        zip.finish().unwrap();

        assert_eq!(fill_model_id(&path, &base.join("profiles")), Ok(true));
        assert_eq!(fill_model_id(&path, &base.join("profiles")), Ok(false));
        let mut zip = zip::ZipArchive::new(File::open(&path).unwrap()).unwrap();
        let mut info = String::new();
        zip.by_name("Metadata/slice_info.config").unwrap().read_to_string(&mut info).unwrap();
        assert!(info.contains(r#"key="printer_model_id" value="N2S""#));
        let mut gcode = String::new();
        zip.by_name("Metadata/plate_1.gcode").unwrap().read_to_string(&mut gcode).unwrap();
        assert_eq!(gcode, ";G-code");
        drop(zip);
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn printer_reports_are_read_and_described() {
        let r = json!({"gcode_state": "RUNNING", "stg_cur": 2, "subtask_name": "rack", "mc_percent": 42, "mc_remaining_time": 65,
            "layer_num": 120, "total_layer_num": 300, "nozzle_temper": 219.6, "nozzle_target_temper": 220, "bed_temper": "65.0",
            "bed_target_temper": 65, "spd_lvl": 2, "print_error": 0x0500_4038, "hms": [{"attr": 0x0300_0100, "code": 0x0001_0001}]});
        let s = printer_status(r.as_object().unwrap());
        assert!(s.printing() && !s.idle());
        assert_eq!((s.percent, s.layer, s.layers, s.speed, s.bed), (Some(42), Some(120), Some(300), Some(2), Some(65.0)));
        assert_eq!(s.hms, ["0300_0100_0001_0001"]);
        let text = s.describe();
        assert!(text.contains("42"), "{text}");
        assert!(text.contains("0500_4038"), "{text}");
        assert!(s.headline().contains(&stage_name(2).unwrap()));
        let idle = printer_status(json!({"gcode_state": "FINISH", "stg_cur": 255}).as_object().unwrap());
        assert!(idle.idle());
        assert_eq!(idle.headline(), state_text("FINISH"));
    }

    #[test]
    fn commands_are_written_like_bambu_studio_and_only_when_they_fit() {
        let msg = |a: Action| serde_json::from_str::<Value>(&a.message(7)).unwrap();
        assert_eq!(msg(Action::Pause), json!({"print": {"command": "pause", "param": "", "sequence_id": "7"}}));
        assert_eq!(msg(Action::Speed { level: 3 })["print"]["param"], "3");
        let cali = Action::Calibrate { bed_leveling: true, vibration: true, motor_noise: true, lidar: false };
        assert_eq!(msg(cali)["print"]["option"], 14);
        assert_eq!(Action::Stop.qos(), 1);
        let running = PrinterStatus { state: "RUNNING".into(), ..Default::default() };
        let paused = PrinterStatus { state: "PAUSE".into(), ..Default::default() };
        let idle = PrinterStatus { state: "IDLE".into(), ..Default::default() };
        assert!(Action::Pause.allowed(&running).is_ok() && Action::Pause.allowed(&paused).is_err());
        assert!(Action::Resume.allowed(&paused).is_ok() && Action::Resume.allowed(&running).is_err());
        assert!(Action::Stop.allowed(&idle).is_err() && Action::Stop.allowed(&paused).is_ok());
        assert!(cali.allowed(&idle).is_ok() && cali.allowed(&running).is_err());
        let none = Action::Calibrate { bed_leveling: false, vibration: false, motor_noise: false, lidar: false };
        assert!(none.allowed(&idle).is_err());
        assert_eq!(extra_calibrations("A1 mini"), (false, true));
        assert_eq!(extra_calibrations("X1C"), (true, false));
    }
}
