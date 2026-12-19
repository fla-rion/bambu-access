//! Tabs "Slice" and "Result", and the slicing job itself.

use super::widgets::*;
use super::{Page, Tab, announce, app};
use crate::engine::i18n::{duration, tr};
use crate::engine::job::{self, Goal, io_problem};
use crate::engine::presets::file_name;
use crate::engine::project::{EventKind, HeightEvent};
use crate::engine::studio::{self, Problem, RunError};
use crate::engine::report;
use crate::trf;
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};
#[cfg(windows)]
use winreg::RegKey;
#[cfg(windows)]
use winreg::enums::HKEY_CLASSES_ROOT;
use wxdragon::prelude::*;

const CONNECT_URL: &str = "https://wiki.bambulab.com/en/software/bambu-connect";

pub fn internal_problem() -> Problem {
    Problem::new(
        tr("Interner Fehler", "Internal error"),
        tr(
            "Im Programm ist ein unerwarteter Fehler aufgetreten. Das Projekt ist noch da. Speichere es und versuche es noch einmal.",
            "An unexpected error occurred in the program. The project is still there. Save it and try again.",
        ),
    )
}

thread_local! {
    /// The part of the Slice tab that belongs to the running job.
    static CONTROLS: Cell<Option<Controls>> = const { Cell::new(None) };
    static RESULT: Cell<Option<TextCtrl>> = const { Cell::new(None) };
}

/// Either the button to start or the one to cancel is there. The progress appears with the first job.
#[derive(Clone, Copy)]
struct Controls {
    page: Form,
    go: Button,
    stop: Button,
    progress: Form,
    line: TextCtrl,
}

#[derive(Clone)]
pub struct SlicePage {
    form: Form,
    /// For own models, and for a 3MF project that is printed as it was saved.
    own: [Form; 2],
    imported: Form,
    plate: Choice,
    keep: CheckBox,
    switches: Vec<CheckBox>,
    events: ListBox,
    add_pause: Button,
    add_change: Button,
    remove: Button,
    dir: TextCtrl,
    name: TextCtrl,
    /// The name this page suggested, to notice when the user typed another one.
    suggested: Rc<RefCell<String>>,
}

impl SlicePage {
    pub fn new(form: &Form) -> Rc<dyn Page> {
        form.heading(tr("Vorbereitung", "Preparation"));
        let own = form.group(false);
        let row = own.row();
        let arrange = row.check(tr("Modelle automatisch anordnen", "Arrange models automatically"), true);
        let rotate = row.check(tr("Beim Anordnen drehen erlauben", "Allow rotating when arranging"), true);
        let multi = row.check(tr("Mehrere Filamente je Platte erlauben", "Allow several filaments per plate"), true);
        arrange.on_toggled(move |_| {
            app().project.borrow_mut().arrange = arrange.get_value();
            rotate.enable(arrange.get_value());
            app().touch();
        });
        rotate.on_toggled(move |_| {
            app().project.borrow_mut().arrange_rotate = rotate.get_value();
            app().touch();
        });
        multi.on_toggled(move |_| {
            app().project.borrow_mut().multi_color_plate = multi.get_value();
            app().touch();
        });

        let imported = form.group(false);
        let row = imported.row();
        let plate = row.choice(tr("Platte des 3MF-Projekts", "Plate of the 3MF project"), &[], None);
        let keep = row.check(tr("Einstellungen aus der 3MF-Datei verwenden", "Use settings from the 3MF file"), true);
        plate.on_selection_changed(move |_| {
            if let Some(i) = &mut app().project.borrow_mut().imported {
                i.plate = plate.get_selection().unwrap_or(0);
            }
        });
        keep.on_toggled(move |_| {
            if let Some(i) = &mut app().project.borrow_mut().imported {
                i.keep_settings = keep.get_value();
            }
        });

        let timelapse = form.check(tr("Zeitraffer aufnehmen", "Record a timelapse"), false);
        timelapse.on_toggled(move |_| {
            app().project.borrow_mut().timelapse = timelapse.get_value();
            app().touch();
        });

        let by_height = form.group(true);
        by_height.heading(tr("Während des Drucks", "During the print"));
        let events = by_height.list(
            tr("Pausen und Filamentwechsel nach Höhe, auf Platte 1", "Pauses and filament changes by height, on plate 1"),
            90,
            true,
        );
        let row = by_height.row();
        let add_pause = row.button(tr("Pause hinzufügen…", "Add pause…"));
        let add_change = row.button(tr("Filamentwechsel hinzufügen…", "Add filament change…"));
        let remove = row.button(tr("Eintrag entfernen", "Remove entry"));

        form.heading(tr("Ausgabe", "Output"));
        let row = form.row();
        let name = row.text(tr("Name der Ausgabedatei", "Name of the output file"), "");
        let dir = row.text(tr("Ausgabeordner", "Output folder"), &app().config.borrow().output_dir.to_string_lossy());
        let browse = row.button(tr("Ausgabeordner wählen…", "Choose output folder…"));
        dir.on_text_updated(move |_| app().config.borrow_mut().output_dir = dir.get_value().trim().into());
        browse.on_click(move |_| {
            let now = app().config.borrow().output_dir.clone();
            if let Some(d) = choose_dir(&app().frame(), tr("Ausgabeordner wählen", "Choose output folder"), &now) {
                dir.set_value(&d.to_string_lossy());
                dir.set_focus();
            }
        });

        let row = form.row();
        let go = row.button(tr("Slicen starten", "Start slicing"));
        let stop = row.button(tr("Slicen abbrechen", "Cancel slicing"));
        let progress = form.group(false);
        let line = progress.reading(tr("Fortschritt", "Progress"), 44, false);
        go.on_click(|_| start());
        stop.on_click(|_| cancel());
        let running = app().job.borrow().is_some();
        go.show(!running);
        stop.show(running);
        progress.show(running);
        CONTROLS.set(Some(Controls { page: *form, go, stop, progress, line }));

        let v = Self {
            form: *form,
            own: [own, by_height],
            imported,
            plate,
            keep,
            switches: vec![arrange, rotate, multi, timelapse],
            events,
            add_pause,
            add_change,
            remove,
            dir,
            name,
            suggested: Default::default(),
        };
        let c = v.clone();
        add_pause.on_click(move |_| c.add_event(false));
        let c = v.clone();
        add_change.on_click(move |_| c.add_event(true));
        let c = v.clone();
        remove.on_click(move |_| c.remove_event());
        let c = v.clone();
        events.on_key_down(move |e| {
            if let WindowEventData::Keyboard(k) = &e
                && matches!(k.get_key_code(), Some(WXK_DELETE | WXK_NUMPAD_DELETE))
            {
                return c.remove_event();
            }
            e.skip(true);
        });
        NAME.set(Some(name));
        Rc::new(v)
    }

    fn fill_events(&self, selected: Option<usize>) {
        let p = app().project.borrow();
        let lines: Vec<String> = p.events.iter().map(HeightEvent::summary).collect();
        set_list(&self.events, &lines, selected);
        let usable = p.imported.is_none();
        self.events.enable(usable);
        self.add_pause.enable(usable);
        self.add_change.enable(usable && p.filaments.len() > 1);
        self.remove.enable(usable && !lines.is_empty());
    }

    fn add_event(&self, change: bool) {
        let slots = super::printer::slot_labels(&app().project.borrow());
        let result = Rc::new(Cell::new((5.0, 1usize)));
        let out = result.clone();
        let title =
            if change { tr("Filamentwechsel hinzufügen", "Add filament change") } else { tr("Pause hinzufügen", "Add pause") };
        let ok = dialog(&app().frame(), title, (460, 260), true, move |form, _| {
            let z = form.number(tr("Höhe in mm", "Height in mm"), 5.0, (0.05, 2000.0), 2);
            let o = out.clone();
            z.on_change(move |v| o.set((v, o.get().1)));
            if change {
                out.set((5.0, 2));
                let f = form.choice(tr("Weiter mit Filament", "Continue with filament"), &slots, Some(1));
                f.on_selection_changed(move |_| out.set((out.get().0, f.get_selection().unwrap_or(0) as usize + 1)));
            }
            z.ctrl.set_focus();
            z.ctrl.select_all();
            Box::new(move || z.check())
        });
        if !ok {
            return;
        }
        let (z, filament) = result.get();
        let event = HeightEvent { z, kind: if change { EventKind::Filament(filament) } else { EventKind::Pause } };
        let text = event.summary();
        let n = {
            let mut p = app().project.borrow_mut();
            // two events at one height would cancel each other out
            p.events.retain(|e| (e.z - z).abs() > 0.001);
            p.events.push(event);
            p.events.sort_by(|a, b| a.z.total_cmp(&b.z));
            p.events.iter().position(|e| e.z == z)
        };
        app().touch();
        self.fill_events(n);
        announce(&trf!("Hinzugefügt: {}", "Added: {}", text));
    }

    fn remove_event(&self) {
        let Some(i) = self.events.get_selection().map(|i| i as usize) else { return };
        if i >= app().project.borrow().events.len() {
            return;
        }
        let gone = app().project.borrow_mut().events.remove(i);
        app().touch();
        self.add_pause.set_focus();
        self.fill_events(Some(i));
        announce(&trf!("Entfernt: {}", "Removed: {}", gone.summary()));
    }
}

thread_local! {
    static NAME: Cell<Option<TextCtrl>> = const { Cell::new(None) };
}

impl Page for SlicePage {
    fn show(&self) {
        {
            let p = app().project.borrow();
            for (c, on) in self.switches.iter().zip([p.arrange, p.arrange_rotate, p.multi_color_plate, p.timelapse]) {
                c.set_value(on);
            }
            self.switches[1].enable(p.arrange);
            self.own.iter().for_each(|g| g.show(p.imported.is_none()));
            self.imported.show(p.imported.is_some());
            self.form.layout();
            let mut plates = vec![tr("Alle Platten", "All plates").to_string()];
            let i = p.imported.as_ref();
            plates.extend((1..=i.map_or(0, |i| i.plates)).map(|n| trf!("Platte {}", "Plate {}", n)));
            set_items(&self.plate, &plates, Some(i.map_or(0, |i| i.plate as usize)));
            self.keep.set_value(i.is_none_or(|i| i.keep_settings));
            let new = p.suggested_name();
            let typed = self.name.get_value();
            if typed.trim().is_empty() || typed == *self.suggested.borrow() {
                self.name.change_value(&new);
                *self.suggested.borrow_mut() = new;
            }
        }
        self.dir.change_value(&app().config.borrow().output_dir.to_string_lossy());
        self.fill_events(self.events.get_selection().map(|i| i as usize));
    }
}

// --- the job ---

fn temp_dir() -> PathBuf {
    std::env::temp_dir().join(format!("BambuAccess-{}", std::process::id()))
}

/// When the program ends: stops Bambu Studio, which would otherwise go on in the
/// background, and removes the temporary files.
pub fn clean_up() {
    if let Some(stop) = app().job.borrow().as_ref() {
        stop.store(true, Ordering::Relaxed);
        let begin = Instant::now();
        // the job gives its copy back once Bambu Studio has ended
        while Arc::strong_count(stop) > 1 && begin.elapsed() < Duration::from_secs(3) {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    let _ = std::fs::remove_dir_all(temp_dir());
}

/// Every job gets a folder of its own, removed when the next one starts. The folder of the
/// result on display stays: its G-code is still offered for saving after an export or a
/// failed attempt.
fn job_dir() -> PathBuf {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let base = temp_dir();
    let shown = app().report.borrow().as_ref().and_then(|r| r.plates.first()).and_then(|p| p.gcode.parent().map(Path::to_path_buf));
    for old in std::fs::read_dir(&base).into_iter().flatten().flatten() {
        if Some(old.path()) != shown {
            let _ = std::fs::remove_dir_all(old.path());
        }
    }
    base.join(COUNT.fetch_add(1, Ordering::Relaxed).to_string())
}

pub fn cancel() {
    match app().job.borrow().as_ref() {
        Some(c) => {
            c.store(true, Ordering::Relaxed);
            announce(tr("Slicen wird abgebrochen", "Cancelling"));
        }
        None => announce(tr("Es läuft gerade kein Slicen.", "Nothing is being sliced right now.")),
    }
}

pub fn start() {
    let typed = NAME.get().map(|n| n.get_value()).unwrap_or_default();
    // the tab may not have been visited yet
    let name = if typed.trim().is_empty() { app().project.borrow().suggested_name() } else { file_name(&typed) };
    if !ready() {
        return;
    }
    let dir = app().config.borrow().output_dir.clone();
    if let Err(e) = std::fs::create_dir_all(&dir) {
        return error(&app().frame(), &io_problem(&dir, e));
    }
    let mut target = dir.join(format!("{name}.gcode.3mf"));
    if target.exists() {
        let text = trf!("Die Datei {} gibt es schon.", "The file {} already exists.", target.display());
        let title = tr("Datei ersetzen?", "Replace file?");
        match ask(&app().frame(), title, &text, tr("Ersetzen", "Replace"), tr("Neuen Namen verwenden", "Use a new name")) {
            Some(true) => {}
            Some(false) => {
                let free = (2..).map(|n| dir.join(format!("{name} ({n}).gcode.3mf"))).find(|p| !p.exists());
                target = free.expect("numbers do not run out");
            }
            None => return,
        }
    }
    run(Goal::Slice, &name, target);
}

/// Writes a project file that Bambu Studio can open and edit.
pub fn export_project() {
    if !ready() {
        return;
    }
    let name = app().project.borrow().suggested_name();
    let dir = app().config.borrow().output_dir.clone();
    let title = tr("Für Bambu Studio exportieren", "Export for Bambu Studio");
    let filter = tr("Bambu-Studio-Projekt (*.3mf)|*.3mf", "Bambu Studio project (*.3mf)|*.3mf");
    if let Some(path) = save_file(&app().frame(), title, filter, &dir, &format!("{name}.3mf")) {
        run(Goal::Project3mf, &name, path);
    }
}

fn ready() -> bool {
    if app().job.borrow().is_some() {
        announce(tr("Es wird schon geslict.", "Slicing is already running."));
        return false;
    }
    if app().need_studio().is_none() {
        return false;
    }
    let check = app().project.borrow().check();
    if let Err(text) = check {
        error(&app().frame(), &Problem::new(tr("Es fehlt noch etwas", "Something is missing"), text));
        return false;
    }
    true
}

fn set_running(running: bool) {
    let Some(c) = CONTROLS.get() else { return };
    let (new, old) = if running { (c.stop, c.go) } else { (c.go, c.stop) };
    // show first, then move the focus, so it never gets lost on a hidden button
    new.show(true);
    if old.has_focus() {
        new.set_focus();
    }
    old.show(false);
    if running {
        c.progress.show(true);
    }
    c.page.layout();
}

fn progress(text: &str) {
    if let Some(c) = CONTROLS.get() {
        c.line.change_value(text);
    }
}

fn run(goal: Goal, name: &str, target: PathBuf) {
    let Some(studio) = app().need_studio() else { return };
    let project = app().project.borrow().clone();
    let settings = job::settings(&project, &app().store.borrow());
    let settings = match settings {
        Ok(s) => s,
        Err(p) => return error(&app().frame(), &p),
    };
    let stop = Arc::new(AtomicBool::new(false));
    *app().job.borrow_mut() = Some(stop.clone());
    set_running(true);
    let start_text = match goal {
        Goal::Slice => tr("Slicen läuft. Umschalt+F5 bricht ab.", "Slicing. Shift+F5 cancels."),
        Goal::Project3mf => tr("Export läuft.", "Exporting."),
    };
    progress(start_text);
    announce(start_text);

    let (dir, name, to) = (job_dir(), name.to_string(), target.clone());
    let work = move || -> Result<report::Report, RunError> {
        let args = job::prepare(&studio, &project, &settings, goal, &name, &dir, &stop)?;
        let result = studio::run(&studio, &args, &dir, &stop)?;
        let ext = if goal == Goal::Slice { "gcode.3mf" } else { "3mf" };
        let made = dir.join(format!("{name}.{ext}"));
        if goal == Goal::Slice {
            // without the model code Bambu Cloud refuses the file; a failure here only matters there
            let _ = crate::engine::cloud::fill_model_id(&made, &studio.profiles);
        }
        std::fs::copy(&made, &to).map_err(|e| RunError::Failed(io_problem(&to, e)))?;
        Ok(report::read(&result, &dir, to))
    };
    let begin = Instant::now();
    let mut last = 0;
    let tick = move || {
        let s = begin.elapsed().as_secs();
        if s != last {
            last = s;
            let text = trf!("Läuft seit {}", "Running for {}", duration(s as f64));
            progress(&text);
            if s.is_multiple_of(30) {
                announce(&text);
            }
        }
    };
    app().spawn(work, tick, move |result| {
        *app().job.borrow_mut() = None;
        set_running(false);
        match result {
            Some(Ok(r)) => {
                progress(tr("Fertig.", "Finished."));
                finished(goal, r, &target);
            }
            Some(Err(RunError::Cancelled)) => {
                progress(tr("Abgebrochen.", "Cancelled."));
                announce(tr("Slicen abgebrochen", "Slicing cancelled"));
            }
            failed => {
                progress(tr("Fehlgeschlagen.", "Failed."));
                let p = match failed {
                    Some(Err(RunError::Failed(p))) => p,
                    _ => internal_problem(),
                };
                error(&app().frame(), &p);
            }
        }
    });
}

fn finished(goal: Goal, r: report::Report, target: &Path) {
    if goal == Goal::Project3mf {
        announce(&trf!("Exportiert: {}", "Exported: {}", target.display()));
        return;
    }
    let mut headline = r.headline();
    let warnings = r.plates.iter().filter(|p| !p.warning.is_empty()).count();
    if warnings > 0 {
        headline.push_str(&trf!(" Platten mit Warnungen: {}.", " Plates with warnings: {}.", warnings));
    }
    *app().report.borrow_mut() = Some(r);
    // printing is likely next: the connection to the printer builds up meanwhile
    #[cfg(windows)]
    if !app().config.borrow().last_printer.is_empty() {
        super::session::prepare();
    }
    if app().file.borrow().is_none() {
        app().dirty.set(false);
    }
    // do not pull the user out of a dialog
    if !app().in_dialog() {
        app().go_to(Tab::Result);
        app().refresh();
        if let Some(t) = RESULT.get() {
            t.set_focus();
        }
    }
    announce(&headline);
}

// --- the result ---

#[derive(Clone)]
pub struct ResultPage {
    form: Form,
    text: TextCtrl,
    buttons: Form,
}

impl ResultPage {
    pub fn new(form: &Form) -> Rc<dyn Page> {
        let text = form.reading(tr("Ergebnis des Slicens", "Result of slicing"), 300, true);
        RESULT.set(Some(text));
        let buttons = form.group(false);
        buttons.heading(tr("Drucken", "Printing"));
        // printing first, then what to do with the file
        let row = buttons.row();
        #[cfg(windows)]
        {
            let direct = row.button(tr("Auf dem Drucker drucken…", "Print on printer…"));
            direct.on_click(|_| super::print::print_on_printer());
            let connect = row.button(tr("Mit Bambu Connect drucken", "Print with Bambu Connect"));
            connect.on_click(|_| print_with_connect());
        }
        let studio = row.button(tr("In Bambu Studio öffnen", "Open in Bambu Studio"));
        buttons.heading(tr("Datei", "File"));
        let row = buttons.row();
        let folder = row.button(tr("Ordner öffnen", "Open folder"));
        let copy = row.button(tr("Druckdatei kopieren nach…", "Copy print file to…"));
        let gcode = row.button(tr("Reinen G-Code speichern…", "Save plain G-code…"));
        studio.on_click(|_| {
            let Some(s) = app().need_studio() else { return };
            let Some(f) = result_file() else { return };
            if !crate::platform::open_with(&s.exe, &f) {
                error(&app().frame(), &not_opened(&s.exe));
            }
        });
        folder.on_click(|_| {
            let Some(f) = result_file() else { return };
            let dir = f.parent().unwrap_or(&f).to_path_buf();
            if !shell_open(&dir.to_string_lossy(), "") {
                error(&app().frame(), &not_opened(&dir));
            }
        });
        copy.on_click(|_| {
            let Some(f) = result_file() else { return };
            let filter = tr("Druckdatei (*.gcode.3mf)|*.gcode.3mf", "Print file (*.gcode.3mf)|*.gcode.3mf");
            copy_to(&f, tr("Druckdatei kopieren", "Copy print file"), filter);
        });
        gcode.on_click(|_| save_gcode());
        Rc::new(Self { form: *form, text, buttons })
    }
}

impl Page for ResultPage {
    fn show(&self) {
        let r = app().report.borrow();
        let text = r.as_ref().map(report::Report::text).unwrap_or_else(|| {
            tr(
                "Noch nichts geslict. Mit F5 startest du das Slicen.",
                "Nothing sliced yet. Press F5 to start slicing.",
            )
            .into()
        });
        if self.text.get_value().replace("\r\n", "\n") != text {
            self.text.change_value(&text);
            self.text.set_insertion_point(0);
        }
        self.buttons.show(r.is_some());
        self.form.layout();
    }
}

fn not_opened(path: &Path) -> Problem {
    Problem::new(
        tr("Das lässt sich nicht öffnen", "This cannot be opened"),
        trf!("Das System konnte nicht öffnen:\n{}", "The system could not open:\n{}", path.display()),
    )
}

/// The sliced file, if it is still where it was saved.
pub(super) fn result_file() -> Option<PathBuf> {
    let f = app().report.borrow().as_ref()?.file.clone();
    if f.is_file() {
        return Some(f);
    }
    let text = trf!(
        "Die Datei wurde verschoben oder gelöscht:\n{}\n\nSlice noch einmal.",
        "The file was moved or deleted:\n{}\n\nSlice again.",
        f.display()
    );
    error(&app().frame(), &Problem::new(tr("Die Datei ist nicht mehr da", "The file is gone"), text));
    None
}

fn copy_to(from: &Path, title: &str, filter: &str) {
    let dir = app().config.borrow().output_dir.clone();
    let name = from.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let Some(to) = save_file(&app().frame(), title, filter, &dir, &name) else { return };
    if to == from {
        return;
    }
    match std::fs::copy(from, &to) {
        Ok(_) => announce(&trf!("Gespeichert: {}", "Saved: {}", to.display())),
        Err(e) => error(&app().frame(), &io_problem(&to, e)),
    }
}

fn save_gcode() {
    let plates: Vec<(u32, PathBuf)> =
        app().report.borrow().iter().flat_map(|r| &r.plates).map(|p| (p.index, p.gcode.clone())).collect();
    let mut pick = 0;
    if plates.len() > 1 {
        let chosen = Rc::new(Cell::new(0));
        let out = chosen.clone();
        let names: Vec<String> = plates.iter().map(|(n, _)| trf!("Platte {}", "Plate {}", n)).collect();
        let title = tr("Reinen G-Code speichern", "Save plain G-code");
        let ok = dialog(&app().frame(), title, (420, 200), true, move |form, _| {
            let c = form.choice(tr("Platte", "Plate"), &names, Some(0));
            c.on_selection_changed(move |_| out.set(c.get_selection().unwrap_or(0) as usize));
            c.set_focus();
            Box::new(|| true)
        });
        if !ok {
            return;
        }
        pick = chosen.get();
    }
    if let Some((_, f)) = plates.get(pick) {
        copy_to(f, tr("Reinen G-Code speichern", "Save plain G-code"), "G-code (*.gcode)|*.gcode");
    }
}

/// Percent-encoding for the link that hands a file to Bambu Connect.
fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[cfg(windows)]
fn print_with_connect() {
    let Some(f) = result_file() else { return };
    if RegKey::predef(HKEY_CLASSES_ROOT).open_subkey("bambu-connect").is_err() {
        let text = tr(
            "Bambu Connect schickt Druckdateien an den Drucker. Es wurde auf diesem Computer nicht gefunden.\n\n\
             Soll die Seite mit dem Download geöffnet werden? Du kannst die Datei auch auf eine Speicherkarte kopieren oder in Bambu Studio öffnen.",
            "Bambu Connect sends print files to the printer. It was not found on this computer.\n\n\
             Open the download page? You can also copy the file to a memory card or open it in Bambu Studio.",
        );
        let title = tr("Bambu Connect ist nicht installiert", "Bambu Connect is not installed");
        if ask(&app().frame(), title, text, tr("Seite öffnen", "Open page"), tr("Schließen", "Close")) == Some(true) {
            shell_open(CONNECT_URL, "");
        }
        return;
    }
    let name = f.file_name().unwrap_or_default().to_string_lossy().replace(".gcode.3mf", "");
    let url = format!(
        "bambu-connect://import-file?path={}&name={}&version=1.0.0",
        encode(&f.to_string_lossy()),
        encode(&name)
    );
    if shell_open(&url, "") {
        announce(tr(
            "An Bambu Connect übergeben. Dort wählst du den Drucker und startest den Druck.",
            "Handed over to Bambu Connect. Choose the printer and start the print there.",
        ));
    } else {
        error(&app().frame(), &not_opened(Path::new("Bambu Connect")));
    }
}
