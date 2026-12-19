//! "Print on printer" on the Result tab: sends the sliced file through Bambu Cloud, with the
//! network plugin and the sign-in of Bambu Studio (`engine::cloud`).

use super::widgets::*;
use super::{announce, app};
use crate::engine::cloud::{self, Client, Command, Job, Printer, Reply, Sliced, Tray};
use crate::engine::i18n::{lang, tr};
use crate::engine::studio::Problem;
use crate::trf;
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use wxdragon::prelude::*;

/// Choices that stay for the next print while the program runs.
#[derive(Clone, Copy)]
struct Options {
    use_ams: bool,
    bed_leveling: bool,
    flow_cali: bool,
}

thread_local! {
    static OPTIONS: Cell<Options> = const { Cell::new(Options { use_ams: true, bed_leveling: true, flow_cali: false }) };
    static LAST_PRINTER: RefCell<String> = const { RefCell::new(String::new()) };
}

#[derive(Default)]
struct State {
    client: Option<Arc<Mutex<Client>>>,
    cancel: Option<Box<dyn Fn()>>,
    printers: Vec<Printer>,
    /// Report of the chosen printer: id, state, loaded trays.
    status: Option<(String, String, Vec<Tray>)>,
    /// A command is on its way.
    busy: bool,
    /// Status to ask for once the current command is answered.
    pending: Option<String>,
    sending: bool,
    /// What to say once the dialog is closed.
    done: Option<String>,
    /// False once the dialog is closed: late answers must not touch its controls.
    open: bool,
}

#[derive(Clone)]
struct View {
    dialog: Dialog,
    form: Form,
    info: TextCtrl,
    printer_group: Form,
    printer: Choice,
    plate: Choice,
    use_ams: CheckBox,
    mapping: TextCtrl,
    file: PathBuf,
    sliced: Rc<Sliced>,
    timelapse: bool,
    state: Rc<RefCell<State>>,
}

pub fn print_on_printer() {
    if app().report.borrow().is_none() {
        return announce(tr("Noch nichts geslict. Mit F5 startest du das Slicen.", "Nothing sliced yet. Press F5 to start slicing."));
    }
    let Some(file) = super::slicing::result_file() else { return };
    let Some(studio) = app().need_studio() else { return };
    let setup = match cloud::setup(&studio, lang()) {
        Ok(s) => s,
        Err(p) => return error(&app().frame(), &p),
    };
    // files sliced before this was done lack the model code of the printer
    if let Err(e) = cloud::fill_model_id(&file, &studio.profiles) {
        let text = trf!("Die Druckdatei lässt sich nicht ergänzen: {}", "The print file cannot be completed: {}", e);
        return error(&app().frame(), &Problem::new(tr("Drucken geht nicht", "Cannot print"), text));
    }
    let Some(sliced) = cloud::read_sliced(&file) else {
        let text = tr("Die Druckdatei lässt sich nicht lesen. Slice noch einmal.", "The print file cannot be read. Slice again.");
        return error(&app().frame(), &Problem::new(tr("Drucken geht nicht", "Cannot print"), text));
    };
    let timelapse = app().project.borrow().timelapse;
    let state = Rc::new(RefCell::new(State { open: true, ..Default::default() }));
    let keep = state.clone();
    let title = tr("Auf dem Drucker drucken", "Print on printer");
    let buttons = (tr("Drucken", "Print"), Some(tr("Schließen", "Close")));
    let sliced = Rc::new(sliced);
    let printed = dialog_with(&app().frame(), title, (620, 560), buttons, move |form, dialog| {
        let info = form.reading(tr("Stand", "Status"), 60, false);
        info.change_value(tr("Verbinde mit Bambu Cloud über Bambu Studio…", "Connecting to Bambu Cloud through Bambu Studio…"));
        let printer_group = form.group(true);
        let printer = printer_group.choice(tr("Drucker", "Printer"), &[], None);
        let names: Vec<String> = sliced.plates.iter().map(|p| trf!("Platte {}", "Plate {}", p.index)).collect();
        let plate_group = printer_group.group(false);
        let plate = plate_group.choice(tr("Platte", "Plate"), &names, Some(0));
        plate_group.show(names.len() > 1);
        let o = OPTIONS.get();
        let use_ams = printer_group.check(tr("Filament aus dem AMS nehmen", "Take filament from the AMS"), o.use_ams);
        let row = printer_group.row();
        let leveling = row.check(tr("Druckbett vorher vermessen", "Level the bed first"), o.bed_leveling);
        let flow = row.check(tr("Fluss vorher kalibrieren", "Calibrate the flow first"), o.flow_cali);
        let mapping = printer_group.reading(tr("Zuordnung der Filamente", "Filament assignment"), 90, true);
        printer_group.show(false);
        info.set_focus();

        let v = View { dialog, form: *form, info, printer_group, printer, plate, use_ams, mapping, file: file.clone(), sliced: sliced.clone(), timelapse, state: state.clone() };
        let c = v.clone();
        printer.on_selection_changed(move |_| c.printer_changed());
        let c = v.clone();
        plate.on_selection_changed(move |_| c.show_mapping());
        let c = v.clone();
        use_ams.on_toggled(move |_| {
            OPTIONS.set(Options { use_ams: c.use_ams.get_value(), ..OPTIONS.get() });
            c.show_mapping();
        });
        leveling.on_toggled(move |_| OPTIONS.set(Options { bed_leveling: leveling.get_value(), ..OPTIONS.get() }));
        flow.on_toggled(move |_| OPTIONS.set(Options { flow_cali: flow.get_value(), ..OPTIONS.get() }));
        v.connect(setup.clone());
        let c = v.clone();
        Box::new(move || {
            c.send();
            // the dialog closes when the printer has the job
            false
        })
    });
    let mut s = keep.borrow_mut();
    s.open = false;
    if let Some(text) = s.done.take() {
        announce(&text);
    }
    // a command still on its way keeps the second process until it is answered
    s.client = None;
    if s.sending
        && !printed
        && let Some(cancel) = s.cancel.take()
    {
        cancel();
        announce(tr("Senden wird abgebrochen", "Cancelling sending"));
    }
}

impl View {
    fn say(&self, text: &str) {
        self.info.change_value(text);
        announce(text);
    }

    fn fail(&self, title: &str, text: &str) {
        self.info.change_value(&format!("{title}. {text}"));
        error(&self.dialog, &Problem::new(title, text));
    }

    fn connect(&self, setup: cloud::Setup) {
        let v = self.clone();
        app().spawn(
            move || Client::start(&setup),
            || {},
            move |r| {
                if !v.state.borrow().open {
                    return;
                }
                match r {
                    Some(Ok((client, user))) => {
                        {
                            let mut s = v.state.borrow_mut();
                            s.cancel = Some(Box::new(client.canceller()));
                            s.client = Some(Arc::new(Mutex::new(client)));
                        }
                        let who = if user.is_empty() { String::new() } else { trf!(" als {}", " as {}", user) };
                        v.say(&trf!("Angemeldet{}. Drucker werden abgefragt…", "Signed in{}. Asking for the printers…", who));
                        v.ask(Command::Printers);
                    }
                    Some(Err((title, text))) => v.fail(&title, &text),
                    None => v.fail(tr("Interner Fehler", "Internal error"), tr("Versuche es noch einmal.", "Try again.")),
                }
            },
        );
    }

    /// Sends a command to the second process and handles the answer.
    fn ask(&self, command: Command) {
        let client = {
            let mut s = self.state.borrow_mut();
            let Some(client) = s.client.clone() else { return };
            if s.busy {
                if let Command::Status { dev_id } = command {
                    s.pending = Some(dev_id);
                }
                return;
            }
            s.busy = true;
            client
        };
        let (tx, rx) = channel();
        let v = self.clone();
        let tick = move || {
            while let Ok(Reply::Stage { stage, percent }) = rx.try_recv() {
                if v.state.borrow().open {
                    v.say(&cloud::stage_text(stage, percent));
                }
            }
        };
        let v = self.clone();
        let work = move || {
            let c = client.lock().expect("only one request at a time");
            c.request(&command, |r| {
                let _ = tx.send(r.clone());
            })
        };
        app().spawn(work, tick, move |reply| {
            let pending = {
                let mut s = v.state.borrow_mut();
                s.busy = false;
                s.pending.take()
            };
            v.answer(reply);
            if let Some(dev_id) = pending
                && v.state.borrow().open
            {
                v.ask(Command::Status { dev_id });
            }
        });
    }

    fn answer(&self, reply: Option<Reply>) {
        let open = self.state.borrow().open;
        match reply {
            Some(Reply::Printers { list }) if open => self.fill_printers(list),
            Some(Reply::Status { dev_id, state, trays }) if open => {
                if self.selected().is_some_and(|p| p.dev_id == dev_id) {
                    self.state.borrow_mut().status = Some((dev_id, state, trays));
                    self.show_mapping();
                }
            }
            Some(Reply::Printed) => {
                self.state.borrow_mut().sending = false;
                let name = self.selected().map(|p| p.name).unwrap_or_default();
                let text = trf!(
                    "Der Druck auf {} ist gestartet. Den Fortschritt siehst du in Bambu Handy oder am Drucker.",
                    "The print on {} has started. Follow it in Bambu Handy or on the printer.",
                    name
                );
                if open {
                    self.state.borrow_mut().done = Some(text);
                    self.dialog.end_modal(ID_OK);
                } else {
                    announce(&text);
                }
            }
            Some(Reply::Failed { title, text }) => {
                let was_sending = std::mem::take(&mut self.state.borrow_mut().sending);
                if open {
                    self.fail(&title, &text);
                } else if was_sending {
                    announce(&format!("{title}. {text}"));
                }
            }
            None if open => self.fail(tr("Interner Fehler", "Internal error"), tr("Versuche es noch einmal.", "Try again.")),
            _ => {}
        }
    }

    fn selected(&self) -> Option<Printer> {
        let i = self.printer.get_selection()? as usize;
        self.state.borrow().printers.get(i).cloned()
    }

    fn fill_printers(&self, list: Vec<Printer>) {
        if list.is_empty() {
            return self.fail(
                tr("Kein Drucker gefunden", "No printer found"),
                tr(
                    "An dein Bambu-Lab-Konto ist kein Drucker gebunden. Binde ihn in Bambu Studio oder Bambu Handy an das Konto.",
                    "No printer is bound to your Bambu Lab account. Bind it to the account in Bambu Studio or Bambu Handy.",
                ),
            );
        }
        let last = LAST_PRINTER.with_borrow(Clone::clone);
        let pick = list.iter().position(|p| p.dev_id == last).or_else(|| list.iter().position(|p| p.online)).unwrap_or(0);
        let names: Vec<String> = list.iter().map(Printer::describe).collect();
        self.state.borrow_mut().printers = list;
        set_items(&self.printer, &names, Some(pick));
        self.printer_group.show(true);
        self.form.layout();
        self.printer.set_focus();
        let count = names.len();
        self.say(&if count == 1 { trf!("1 Drucker: {}", "1 printer: {}", names[0]) } else { trf!("{} Drucker gefunden.", "{} printers found.", count) });
        self.printer_changed();
    }

    fn printer_changed(&self) {
        let Some(p) = self.selected() else { return };
        LAST_PRINTER.with_borrow_mut(|l| l.clone_from(&p.dev_id));
        self.state.borrow_mut().status = None;
        if !p.online {
            self.mapping.change_value(tr("Der Drucker ist ausgeschaltet oder nicht verbunden.", "The printer is switched off or not connected."));
            return;
        }
        self.mapping.change_value(tr("Frage den Drucker nach dem eingelegten Filament…", "Asking the printer for the loaded filament…"));
        self.ask(Command::Status { dev_id: p.dev_id });
    }

    fn plate(&self) -> Option<&cloud::Plate> {
        self.sliced.plates.get(self.plate.get_selection().unwrap_or(0) as usize)
    }

    /// The assignment of filaments as it will be sent, or why it is not possible.
    fn assignment(&self) -> Result<Vec<(u32, cloud::Slot)>, String> {
        let s = self.state.borrow();
        let Some((_, state, trays)) = &s.status else {
            return Err(tr("Der Drucker hat noch nicht geantwortet.", "The printer has not answered yet.").into());
        };
        let plate = self.plate().ok_or_else(|| tr("Keine Platte gewählt.", "No plate chosen.").to_string())?;
        if cloud::is_busy(state) {
            return Err(trf!("Der Drucker ist beschäftigt: {}.", "The printer is busy: {}.", cloud::state_text(state)));
        }
        if self.use_ams.get_value() { cloud::auto_map(plate, trays) } else { Ok(cloud::external(plate)) }
    }

    fn show_mapping(&self) {
        let Some(plate) = self.plate() else { return };
        if self.state.borrow().status.is_none() {
            return;
        }
        let text = match self.assignment() {
            Ok(pairs) => cloud::describe_map(plate, &pairs),
            Err(e) => e,
        };
        self.mapping.change_value(&text);
    }

    fn send(&self) {
        {
            let s = self.state.borrow();
            if s.sending {
                return announce(tr("Wird schon gesendet.", "Already sending."));
            }
            if s.client.is_none() {
                return announce(tr("Noch nicht verbunden.", "Not connected yet."));
            }
            if s.busy {
                return announce(tr("Der Drucker wird noch abgefragt. Versuche es gleich noch einmal.", "Still asking the printer. Try again in a moment."));
            }
        }
        let Some(p) = self.selected() else { return announce(tr("Wähle zuerst einen Drucker.", "Choose a printer first.")) };
        if !p.online {
            return self.fail(tr("Der Drucker ist nicht erreichbar", "The printer cannot be reached"), tr("Schalte ihn ein und prüfe seine Verbindung.", "Switch it on and check its connection."));
        }
        if let Err(e) = self.assignment() {
            return self.fail(tr("Drucken geht so nicht", "Cannot print like this"), &e);
        }
        let Some(plate) = self.plate() else { return };
        let o = OPTIONS.get();
        let task_name = self.file.file_name().unwrap_or_default().to_string_lossy().replace(".gcode.3mf", "");
        let job = Job {
            file: self.file.clone(),
            plate: plate.index,
            dev_id: p.dev_id.clone(),
            dev_name: p.name.clone(),
            task_name,
            use_ams: o.use_ams,
            bed_leveling: o.bed_leveling,
            flow_cali: o.flow_cali,
            timelapse: self.timelapse,
        };
        self.state.borrow_mut().sending = true;
        self.say(&trf!("Sende an {}. Schließen bricht ab.", "Sending to {}. Close cancels.", p.name));
        self.ask(Command::Print(job));
    }
}
