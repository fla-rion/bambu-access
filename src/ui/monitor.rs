//! The tab "Printer status": the state of a printer, read again every few seconds while the tab
//! is open, and pause, resume, stop, speed and calibration, through Bambu Cloud on the shared
//! connection (`session`).

use super::session::session;
use super::widgets::*;
use super::{Page, Tab, announce, app};
use crate::engine::cloud::{self, Action, Command, Printer, PrinterStatus, Reply};
use crate::engine::i18n::tr;
use crate::engine::studio::Problem;
use crate::trf;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;
use wxdragon::prelude::*;

/// How often the state is read again while the tab is open.
const EVERY: Duration = Duration::from_secs(5);
/// How long to wait after the printer did not answer.
const RETRY: Duration = Duration::from_secs(15);

#[derive(Default)]
struct Data {
    printers: Vec<Printer>,
    status: Option<PrinterStatus>,
    /// Last state, to announce only changes.
    headline: String,
    /// Counts restarts of the refresh, so that an old one stops.
    generation: u32,
    connecting: bool,
    watching: bool,
    /// The first state after coming to the tab is not announced: changing tabs speaks only
    /// the name of the tab.
    quiet: bool,
    /// A command for the printer is on its way.
    acting: bool,
}

#[derive(Clone)]
pub struct StatusPage {
    form: Form,
    info: TextCtrl,
    retry: Button,
    main: Form,
    printer: Choice,
    state: TextCtrl,
    pause: Button,
    resume: Button,
    stop: Button,
    speed_group: Form,
    speed: Choice,
    calibrate: Button,
    data: Rc<RefCell<Data>>,
}

impl StatusPage {
    pub fn new(form: &Form) -> Rc<dyn Page> {
        let info = form.reading(tr("Verbindung", "Connection"), 44, false);
        let retry = form.button(tr("Noch einmal verbinden", "Connect again"));
        retry.show(false);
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

        let v = Self { form: *form, info, retry, main, printer, state, pause, resume, stop, speed_group, speed, calibrate, data: Default::default() };
        let c = v.clone();
        retry.on_click(move |_| {
            // the button goes away, so the focus moves first
            c.info.set_focus();
            c.retry.show(false);
            c.form.layout();
            c.enter();
        });
        let c = v.clone();
        printer.on_selection_changed(move |_| c.select(false));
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
        Rc::new(v)
    }
}

impl Page for StatusPage {
    fn show(&self) {
        self.enter();
    }
}

impl StatusPage {
    fn visible() -> bool {
        app().current_tab() == Some(Tab::Status)
    }

    /// Connects, or starts reading the state again, if neither is going on.
    fn enter(&self) {
        let (connecting, watching, has_printers) = {
            let d = self.data.borrow();
            (d.connecting, d.watching, !d.printers.is_empty())
        };
        if connecting || watching {
            return;
        }
        if has_printers {
            return self.select(true);
        }
        self.data.borrow_mut().connecting = true;
        self.info.change_value(tr("Verbinde mit Bambu Cloud über Bambu Studio…", "Connecting to Bambu Cloud through Bambu Studio…"));
        let v = self.clone();
        session().connect(move |r| match r {
            Ok(user) => {
                let who = if user.is_empty() { String::new() } else { trf!(" als {}", " as {}", user) };
                v.info.change_value(&trf!("Angemeldet{}.", "Signed in{}.", who));
                let known = session().printers.borrow().clone();
                if let Some(list) = known {
                    return v.fill(list);
                }
                let c = v.clone();
                session().list_printers(move |r| match r {
                    Reply::Printers { list } => c.fill(list),
                    Reply::Failed { title, text } => c.failed(&title, &text),
                    _ => {}
                });
            }
            Err((title, text)) => v.failed(&title, &text),
        });
    }

    /// A connection problem: said in the field and offered to try again, without a dialog
    /// that would pop up just because the tab was opened.
    fn failed(&self, title: &str, text: &str) {
        self.data.borrow_mut().connecting = false;
        self.info.change_value(&format!("{title}. {text}"));
        self.retry.show(true);
        self.form.layout();
        if Self::visible() {
            announce(title);
        }
    }

    fn selected(&self) -> Option<Printer> {
        let i = self.printer.get_selection()? as usize;
        self.data.borrow().printers.get(i).cloned()
    }

    fn fill(&self, list: Vec<Printer>) {
        self.data.borrow_mut().connecting = false;
        if list.is_empty() {
            return self.failed(
                tr("Kein Drucker gefunden", "No printer found"),
                tr(
                    "An dein Bambu-Lab-Konto ist kein Drucker gebunden. Binde ihn in Bambu Studio oder Bambu Handy an das Konto.",
                    "No printer is bound to your Bambu Lab account. Bind it to the account in Bambu Studio or Bambu Handy.",
                ),
            );
        }
        let last = app().config.borrow().last_printer.clone();
        let pick = list.iter().position(|p| p.dev_id == last).or_else(|| list.iter().position(|p| p.online)).unwrap_or(0);
        let names: Vec<String> = list.iter().map(|p| p.name.clone()).collect();
        self.data.borrow_mut().printers = list;
        set_items(&self.printer, &names, Some(pick));
        self.main.show(true);
        self.form.layout();
        self.select(true);
    }

    /// Starts reading the state of the printer chosen in the list. `quiet` keeps its first
    /// state from being announced.
    fn select(&self, quiet: bool) {
        let Some(p) = self.selected() else { return };
        app().config.borrow_mut().last_printer.clone_from(&p.dev_id);
        let generation = {
            let mut d = self.data.borrow_mut();
            d.generation += 1;
            d.quiet = quiet;
            d.watching = p.online;
            if !quiet {
                d.status = None;
                d.headline.clear();
            }
            d.generation
        };
        if !p.online {
            self.show_controls(None);
            self.state.change_value(&trf!("{} ist ausgeschaltet oder nicht verbunden.", "{} is switched off or not connected.", p.name));
            return;
        }
        if !quiet || self.state.get_value().trim().is_empty() {
            self.state.change_value(&trf!("Frage {} nach dem Zustand…", "Asking {} for its state…", p.name));
        }
        self.watch(generation, p.dev_id);
    }

    /// Reads the state now and again every few seconds, while the tab is open and this
    /// printer is chosen.
    fn watch(&self, generation: u32, dev_id: String) {
        let v = self.clone();
        let id = dev_id.clone();
        session().send(Command::Status { dev_id }, |_| {}, move |r| {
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
            if !Self::visible() {
                v.data.borrow_mut().watching = false;
                return;
            }
            let c = v.clone();
            app().spawn(
                move || std::thread::sleep(wait),
                || {},
                move |_| {
                    let current = c.data.borrow().generation == generation;
                    if current && Self::visible() {
                        c.watch(generation, id);
                    } else if current {
                        c.data.borrow_mut().watching = false;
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
        let (changed, quiet) = {
            let mut d = self.data.borrow_mut();
            d.status = Some(status);
            let changed = std::mem::replace(&mut d.headline, headline.clone()) != headline;
            (changed, std::mem::replace(&mut d.quiet, false))
        };
        if changed && !quiet && Self::visible() {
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
        session().send(Command::Control { dev_id: p.dev_id, action }, |_| {}, move |r| {
            v.data.borrow_mut().acting = false;
            match r {
                Reply::Done { text } => {
                    v.info.change_value(&text);
                    announce(&text);
                }
                Reply::Failed { title, text } => {
                    v.info.change_value(&format!("{title}. {text}"));
                    error(&app().frame(), &Problem::new(&title, text));
                }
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
        if ask(&app().frame(), title, &text, tr("Druck abbrechen", "Stop print"), tr("Weiterdrucken", "Keep printing")) == Some(true) {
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
        let ok = dialog_with(&app().frame(), title, (480, 340), buttons, move |form, _| {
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
