//! "Printer status and control": the state of a printer, read again every few seconds, and
//! pause, resume, stop, speed and calibration, through Bambu Cloud (`engine::cloud`).

use super::widgets::*;
use super::{announce, app};
use crate::engine::cloud::{self, Action, Client, Command, Printer, PrinterStatus, Reply};
use crate::engine::i18n::{lang, tr};
use crate::engine::studio::Problem;
use crate::trf;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use wxdragon::prelude::*;

/// How often the state is read again while the dialog is open.
const EVERY: Duration = Duration::from_secs(5);
/// How long to wait after the printer did not answer.
const RETRY: Duration = Duration::from_secs(15);

type Answer = Box<dyn FnOnce(Reply)>;

/// The connection to the second process: one command at a time, in order.
#[derive(Default)]
struct Session {
    client: Option<Arc<Mutex<Client>>>,
    busy: bool,
    queue: VecDeque<(Command, Answer)>,
    /// False once the dialog is closed: late answers must not touch its controls.
    open: bool,
}

fn internal() -> Reply {
    Reply::Failed { title: tr("Interner Fehler", "Internal error").into(), text: tr("Versuche es noch einmal.", "Try again.").into() }
}

fn send(s: &Rc<RefCell<Session>>, command: Command, answer: impl FnOnce(Reply) + 'static) {
    s.borrow_mut().queue.push_back((command, Box::new(answer)));
    pump(s);
}

fn pump(s: &Rc<RefCell<Session>>) {
    let (client, command, answer) = {
        let mut b = s.borrow_mut();
        if b.busy || !b.open {
            return;
        }
        let Some(client) = b.client.clone() else { return };
        let Some((command, answer)) = b.queue.pop_front() else { return };
        b.busy = true;
        (client, command, answer)
    };
    let s = s.clone();
    let work = move || client.lock().map(|c| c.request(&command, |_| {})).unwrap_or_else(|_| internal());
    app().spawn(work, || {}, move |reply| {
        let open = {
            let mut b = s.borrow_mut();
            b.busy = false;
            b.open
        };
        if open {
            answer(reply.unwrap_or_else(internal));
        }
        pump(&s);
    });
}

#[derive(Default)]
struct Data {
    printers: Vec<Printer>,
    status: Option<PrinterStatus>,
    /// Last announced state, to speak only changes.
    headline: String,
    /// Counts printer changes, so that the refresh of a printer no longer shown stops.
    generation: u32,
    /// A command for the printer is on its way.
    acting: bool,
}

#[derive(Clone)]
struct View {
    dialog: Dialog,
    form: Form,
    info: TextCtrl,
    main: Form,
    printer: Choice,
    state: TextCtrl,
    pause: Button,
    resume: Button,
    stop: Button,
    speed_group: Form,
    speed: Choice,
    calibrate: Button,
    session: Rc<RefCell<Session>>,
    data: Rc<RefCell<Data>>,
}

pub fn printer_control() {
    let Some(studio) = app().need_studio() else { return };
    let setup = match cloud::setup(&studio, lang()) {
        Ok(s) => s,
        Err(p) => return error(&app().frame(), &p),
    };
    let session = Rc::new(RefCell::new(Session { open: true, ..Default::default() }));
    let keep = session.clone();
    let title = tr("Druckerstatus und Steuerung", "Printer status and control");
    dialog_with(&app().frame(), title, (640, 560), (tr("Schließen", "Close"), None), move |form, dialog| {
        let info = form.reading(tr("Verbindung", "Connection"), 44, false);
        info.change_value(tr("Verbinde mit Bambu Cloud über Bambu Studio…", "Connecting to Bambu Cloud through Bambu Studio…"));
        let main = form.group(true);
        let printer = main.choice(tr("Drucker", "Printer"), &[], None);
        let state = main.reading(tr("Zustand des Druckers", "State of the printer"), 150, true);
        main.heading(tr("Steuerung", "Control"));
        let row = main.row();
        let pause = row.button(tr("Druck pausieren", "Pause print"));
        let resume = row.button(tr("Druck fortsetzen", "Resume print"));
        let stop = row.button(tr("Druck abbrechen…", "Stop print…"));
        let speed_group = main.group(false);
        let speeds: Vec<String> = (1..=4).map(cloud::speed_name).collect();
        let speed = speed_group.choice(tr("Druckgeschwindigkeit", "Print speed"), &speeds, Some(1));
        let calibrate = main.button(tr("Kalibrieren…", "Calibrate…"));
        for b in [pause, resume, stop, calibrate] {
            b.show(false);
        }
        speed_group.show(false);
        main.show(false);
        info.set_focus();

        let v = View {
            dialog,
            form: *form,
            info,
            main,
            printer,
            state,
            pause,
            resume,
            stop,
            speed_group,
            speed,
            calibrate,
            session: session.clone(),
            data: Default::default(),
        };
        let c = v.clone();
        printer.on_selection_changed(move |_| c.select());
        let c = v.clone();
        pause.on_click(move |_| c.act(Action::Pause));
        let c = v.clone();
        resume.on_click(move |_| c.act(Action::Resume));
        let c = v.clone();
        stop.on_click(move |_| c.ask_stop());
        let c = v.clone();
        speed.on_selection_changed(move |_| {
            let level = c.speed.get_selection().map_or(2, |i| i as u8 + 1);
            let now = c.data.borrow().status.as_ref().and_then(|s| s.speed);
            if now != Some(level) {
                c.act(Action::Speed { level });
            }
        });
        let c = v.clone();
        calibrate.on_click(move |_| c.ask_calibration());
        v.connect(setup.clone());
        Box::new(|| true)
    });
    let mut s = keep.borrow_mut();
    s.open = false;
    s.client = None;
    s.queue.clear();
}

impl View {
    fn open(&self) -> bool {
        self.session.borrow().open
    }

    fn connect(&self, setup: cloud::Setup) {
        let v = self.clone();
        app().spawn(
            move || Client::start(&setup),
            || {},
            move |r| {
                if !v.open() {
                    return;
                }
                match r {
                    Some(Ok((client, user))) => {
                        v.session.borrow_mut().client = Some(Arc::new(Mutex::new(client)));
                        let who = if user.is_empty() { String::new() } else { trf!(" als {}", " as {}", user) };
                        v.info.change_value(&trf!("Angemeldet{}.", "Signed in{}.", who));
                        let c = v.clone();
                        send(&v.session, Command::Printers, move |r| match r {
                            Reply::Printers { list } => c.fill(list),
                            Reply::Failed { title, text } => c.fail(&title, &text),
                            _ => {}
                        });
                    }
                    Some(Err((title, text))) => v.fail(&title, &text),
                    None => v.fail(tr("Interner Fehler", "Internal error"), tr("Versuche es noch einmal.", "Try again.")),
                }
            },
        );
    }

    fn fail(&self, title: &str, text: &str) {
        self.info.change_value(&format!("{title}. {text}"));
        error(&self.dialog, &Problem::new(title, text));
    }

    fn selected(&self) -> Option<Printer> {
        let i = self.printer.get_selection()? as usize;
        self.data.borrow().printers.get(i).cloned()
    }

    fn fill(&self, list: Vec<Printer>) {
        if list.is_empty() {
            return self.fail(
                tr("Kein Drucker gefunden", "No printer found"),
                tr(
                    "An dein Bambu-Lab-Konto ist kein Drucker gebunden. Binde ihn in Bambu Studio oder Bambu Handy an das Konto.",
                    "No printer is bound to your Bambu Lab account. Bind it to the account in Bambu Studio or Bambu Handy.",
                ),
            );
        }
        let last = super::print::LAST_PRINTER.with_borrow(Clone::clone);
        let pick = list.iter().position(|p| p.dev_id == last).or_else(|| list.iter().position(|p| p.online)).unwrap_or(0);
        let names: Vec<String> = list.iter().map(|p| p.name.clone()).collect();
        self.data.borrow_mut().printers = list;
        set_items(&self.printer, &names, Some(pick));
        self.main.show(true);
        self.form.layout();
        self.state.set_focus();
        self.select();
    }

    /// Shows the printer chosen in the list and starts reading its state.
    fn select(&self) {
        let Some(p) = self.selected() else { return };
        super::print::LAST_PRINTER.with_borrow_mut(|l| l.clone_from(&p.dev_id));
        let generation = {
            let mut d = self.data.borrow_mut();
            d.generation += 1;
            d.status = None;
            d.headline.clear();
            d.generation
        };
        self.show_controls(None);
        if !p.online {
            let text = trf!("{} ist ausgeschaltet oder nicht verbunden.", "{} is switched off or not connected.", p.name);
            self.state.change_value(&text);
            return announce(&text);
        }
        self.state.change_value(&trf!("Frage {} nach dem Zustand…", "Asking {} for its state…", p.name));
        self.watch(generation, p.dev_id);
    }

    /// Reads the state now and again every few seconds, as long as this printer is shown.
    fn watch(&self, generation: u32, dev_id: String) {
        let v = self.clone();
        let id = dev_id.clone();
        send(&self.session, Command::Status { dev_id }, move |r| {
            if v.data.borrow().generation != generation {
                return;
            }
            let wait = match r {
                Reply::Status { status, .. } => {
                    v.update(*status);
                    EVERY
                }
                Reply::Failed { title, text } => {
                    v.state.change_value(&format!("{title}. {text}"));
                    v.show_controls(None);
                    RETRY
                }
                _ => EVERY,
            };
            let c = v.clone();
            app().spawn(
                move || std::thread::sleep(wait),
                || {},
                move |_| {
                    if c.open() && c.data.borrow().generation == generation {
                        c.watch(generation, id);
                    }
                },
            );
        });
    }

    fn update(&self, status: PrinterStatus) {
        let text = status.describe();
        if self.state.get_value().replace("\r\n", "\n") != text {
            self.state.change_value(&text);
        }
        self.show_controls(Some(&status));
        if let Some(level) = status.speed {
            self.speed.set_selection(u32::from(level - 1));
        }
        let headline = status.headline();
        let changed = {
            let mut d = self.data.borrow_mut();
            d.status = Some(status);
            std::mem::replace(&mut d.headline, headline.clone()) != headline
        };
        if changed {
            let name = self.selected().map(|p| p.name).unwrap_or_default();
            announce(&format!("{name}: {headline}"));
        }
    }

    /// Only the controls that fit the state are there.
    fn show_controls(&self, status: Option<&PrinterStatus>) {
        let on = |f: fn(&PrinterStatus) -> bool| status.is_some_and(f);
        let wanted = [on(PrinterStatus::printing), on(PrinterStatus::paused), on(|s| !s.idle()), on(PrinterStatus::idle)];
        let buttons = [self.pause, self.resume, self.stop, self.calibrate];
        let speed_on = on(|s| !s.idle());
        // show first, then move the focus, so that it never stays on a hidden control
        for (b, show) in buttons.iter().zip(wanted.iter()) {
            if *show {
                b.show(true);
            }
        }
        if speed_on {
            self.speed_group.show(true);
        }
        let lost = buttons.iter().zip(wanted.iter()).any(|(b, show)| !show && b.has_focus()) || (!speed_on && self.speed.has_focus());
        if lost {
            self.state.set_focus();
        }
        for (b, show) in buttons.iter().zip(wanted.iter()) {
            if !*show {
                b.show(false);
            }
        }
        if !speed_on {
            self.speed_group.show(false);
        }
        self.form.layout();
    }

    fn act(&self, action: Action) {
        let Some(p) = self.selected() else { return };
        if std::mem::replace(&mut self.data.borrow_mut().acting, true) {
            return announce(tr("Ein Befehl ist noch unterwegs.", "A command is still on its way."));
        }
        self.info.change_value(&action.sent_text());
        let v = self.clone();
        send(&self.session, Command::Control { dev_id: p.dev_id, action }, move |r| {
            v.data.borrow_mut().acting = false;
            match r {
                Reply::Done { text } => {
                    v.info.change_value(&text);
                    announce(&text);
                }
                Reply::Failed { title, text } => v.fail(&title, &text),
                _ => {}
            }
        });
    }

    fn ask_stop(&self) {
        let name = self.selected().map(|p| p.name).unwrap_or_default();
        let text = trf!(
            "Den Druck auf {} abbrechen? Ein abgebrochener Druck lässt sich nicht fortsetzen.",
            "Stop the print on {}? A stopped print cannot be resumed.",
            name
        );
        let title = tr("Druck abbrechen?", "Stop print?");
        if ask(&self.dialog, title, &text, tr("Druck abbrechen", "Stop print"), tr("Weiterdrucken", "Keep printing")) == Some(true) {
            self.act(Action::Stop);
        }
    }

    fn ask_calibration(&self) {
        let product = self.selected().map(|p| p.dev_product_name).unwrap_or_default();
        let (has_lidar, has_motor_noise) = cloud::extra_calibrations(&product);
        let chosen = Rc::new(Cell::new((true, true, has_motor_noise, has_lidar)));
        let out = chosen.clone();
        let title = tr("Drucker kalibrieren", "Calibrate printer");
        let buttons = (tr("Kalibrierung starten", "Start calibration"), Some(tr("Abbrechen", "Cancel")));
        let ok = dialog_with(&self.dialog, title, (480, 340), buttons, move |form, _| {
            form.note(tr(
                "Das Druckbett muss leer sein. Je nach Auswahl dauert es einige Minuten bis eine halbe Stunde.",
                "The bed must be empty. Depending on the choice it takes a few minutes up to half an hour.",
            ));
            let (b, v, m, l) = out.get();
            let bed = form.check(tr("Druckbett vermessen", "Bed leveling"), b);
            let vib = form.check(tr("Vibrationsausgleich", "Vibration compensation"), v);
            let motor = form.group(false);
            let noise = motor.check(tr("Motorgeräusche ausgleichen", "Motor noise cancellation"), m);
            motor.show(has_motor_noise);
            let lidar_group = form.group(false);
            let lidar = lidar_group.check(tr("Micro Lidar kalibrieren", "Micro Lidar calibration"), l);
            lidar_group.show(has_lidar);
            bed.set_focus();
            let o = out.clone();
            Box::new(move || {
                let picked = (bed.get_value(), vib.get_value(), has_motor_noise && noise.get_value(), has_lidar && lidar.get_value());
                o.set(picked);
                if picked == (false, false, false, false) {
                    announce(tr("Wähle mindestens eine Kalibrierung.", "Choose at least one calibration."));
                    return false;
                }
                true
            })
        });
        if ok {
            let (bed_leveling, vibration, motor_noise, lidar) = chosen.get();
            self.act(Action::Calibrate { bed_leveling, vibration, motor_noise, lidar });
        }
    }
}
