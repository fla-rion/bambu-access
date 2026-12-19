//! The window: tabs, menu, announcements and everything the tabs share.

mod downloads;
mod models;
mod printer;
mod profiles;
mod program;
mod settings;
#[cfg(windows)]
mod monitor;
#[cfg(windows)]
mod print;
#[cfg(windows)]
mod session;
mod slicing;
mod libraries;
mod update;
pub mod widgets;

use crate::engine::config::{self, Config};
use crate::engine::i18n::{Lang, set_lang, tr};
use crate::engine::job;
use crate::engine::presets::{Store, short_name};
use crate::engine::project::Project;
use crate::engine::report::Report;
use crate::engine::studio::{self, Missing, Problem, Studio};
use crate::platform;
use crate::trf;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{TryRecvError, channel};
use widgets::*;
use wxdragon::prelude::*;
use wxdragon::timer::Timer;

pub const PROJECT_TYPE: &str = "bambuaccess";

/// Called regularly; returns what is to be done once the task is finished.
type Task = Box<dyn FnMut() -> Option<Box<dyn FnOnce()>>>;

/// One tab. `show` fills it with the current state of the project.
trait Page {
    fn show(&self);

    /// Selects a setting and puts the focus on it. False if the tab has no such setting.
    fn find(&self, _key: &'static str) -> bool {
        false
    }
}

struct Main {
    frame: Frame,
    book: Notebook,
    pages: Vec<Rc<dyn Page>>,
    timer: Timer<Frame>,
}

pub struct App {
    pub config: RefCell<Config>,
    pub project: RefCell<Project>,
    pub store: RefCell<Store>,
    pub studio: RefCell<Result<Studio, Missing>>,
    /// Where the project was saved or opened.
    file: RefCell<Option<PathBuf>>,
    /// Changed since it was saved or sliced.
    dirty: Cell<bool>,
    /// The status bar has to be written again.
    stale: Cell<bool>,
    report: RefCell<Option<Report>>,
    /// Set while Bambu Studio is slicing.
    job: RefCell<Option<Arc<AtomicBool>>>,
    tasks: RefCell<Vec<Task>>,
    finished: RefCell<VecDeque<Box<dyn FnOnce()>>>,
    /// Text not yet spoken, and the lines that show it: one per open window, newest last.
    message: RefCell<Option<String>>,
    status: RefCell<Vec<StaticText>>,
    main: RefCell<Option<Main>>,
}

thread_local! {
    static APP: Cell<Option<&'static App>> = const { Cell::new(None) };
}

pub fn app() -> &'static App {
    APP.get().expect("the app runs on the main thread")
}

/// Shows a message in the status line and has it spoken. It waits for the next tick, so
/// that it comes after the focus change that often goes along with it.
pub fn announce(text: &str) {
    *app().message.borrow_mut() = Some(text.to_string());
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Tab {
    Thingiverse,
    Models,
    Printer,
    Process,
    Filament,
    Machine,
    Slice,
    Result,
    Program,
    /// Last, so that it can be left out where printing through Bambu Cloud does not work
    /// without moving the other tabs.
    #[cfg(windows)]
    Status,
}

impl Tab {
    #[cfg(windows)]
    const ALL: &[Self] = &[
        Self::Thingiverse,
        Self::Models,
        Self::Printer,
        Self::Process,
        Self::Filament,
        Self::Machine,
        Self::Slice,
        Self::Result,
        Self::Program,
        Self::Status,
    ];
    #[cfg(not(windows))]
    const ALL: &[Self] = &[
        Self::Thingiverse,
        Self::Models,
        Self::Printer,
        Self::Process,
        Self::Filament,
        Self::Machine,
        Self::Slice,
        Self::Result,
        Self::Program,
    ];

    fn title(self) -> &'static str {
        match self {
            Self::Thingiverse => tr("Bibliotheken", "Libraries"),
            Self::Models => tr("Modelle", "Models"),
            Self::Printer => tr("Drucker und Filament", "Printer and filament"),
            Self::Process => tr("Druckprofil", "Print profile"),
            Self::Filament => tr("Filamentprofil", "Filament profile"),
            Self::Machine => tr("Druckerprofil", "Printer profile"),
            Self::Slice => tr("Slicen", "Slice"),
            Self::Result => tr("Ergebnis", "Result"),
            Self::Program => tr("Optionen", "Options"),
            #[cfg(windows)]
            Self::Status => tr("Druckerstatus", "Printer status"),
        }
    }
}

impl App {
    pub fn touch(&self) {
        self.stale.set(true);
        self.dirty.set(true);
    }

    pub fn frame(&self) -> Frame {
        self.main.borrow().as_ref().expect("window is open").frame
    }

    /// Fills the visible tab again after the project was changed from elsewhere.
    pub fn refresh(&self) {
        let (page, book) = {
            let main = self.main.borrow();
            let Some(m) = main.as_ref() else { return };
            (m.pages.get(m.book.selection().max(0) as usize).cloned(), m.book)
        };
        if let Some(p) = page {
            p.show();
        }
        if platform::focus_is_lost() {
            book.set_focus();
        }
        self.stale.set(true);
        self.set_title();
    }

    /// The tab on display.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn current_tab(&self) -> Option<Tab> {
        let main = self.main.borrow();
        let m = main.as_ref()?;
        Tab::ALL.get(usize::try_from(m.book.selection()).ok()?).copied()
    }

    pub fn go_to(&self, tab: Tab) {
        let book = self.main.borrow().as_ref().map(|m| m.book);
        if let Some(b) = book {
            b.set_selection(tab as usize);
            b.set_focus();
        }
    }

    /// Goes to the tab of a setting and selects it there.
    pub fn show_setting(&self, tab: Tab, key: &'static str) {
        self.go_to(tab);
        let page = self.main.borrow().as_ref().and_then(|m| m.pages.get(tab as usize).cloned());
        if let Some(p) = page {
            // filled anew, in case the change of tab has not reached it yet
            p.show();
            p.find(key);
        }
    }

    /// True while a dialog covers the main window.
    fn in_dialog(&self) -> bool {
        self.status.borrow().len() > 1
    }

    fn set_title(&self) {
        let name = self.file.borrow().as_ref().and_then(|f| f.file_stem()).map(|s| s.to_string_lossy().into_owned());
        let title = match name {
            Some(n) => format!("{n} - Bambu Access"),
            None => "Bambu Access".into(),
        };
        self.frame().set_title(&title);
    }

    /// Runs `work` on another thread. `tick` is called meanwhile, `done` at the end, with
    /// `None` if the work crashed.
    pub fn spawn<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
        mut tick: impl FnMut() + 'static,
        done: impl FnOnce(Option<T>) + 'static,
    ) {
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let _ = tx.send(work());
        });
        let mut done = Some(done);
        self.tasks.borrow_mut().push(Box::new(move || {
            let r = match rx.try_recv() {
                Err(TryRecvError::Empty) => {
                    tick();
                    return None;
                }
                Ok(v) => Some(v),
                Err(TryRecvError::Disconnected) => None,
            };
            let done = done.take()?;
            Some(Box::new(move || done(r)))
        }));
    }

    /// Printer, profile and models at a glance. Screen readers have a key to read this bar.
    fn overview(&self) -> String {
        let p = self.project.borrow();
        let models = match &p.imported {
            Some(i) => i.path.file_name().unwrap_or_default().to_string_lossy().into_owned(),
            None if p.objects.len() == 1 => tr("1 Modell", "1 model").into(),
            None => trf!("{} Modelle", "{} models", p.objects.len()),
        };
        if p.printer.is_empty() {
            return models;
        }
        let changed = p.process_changes.len();
        let mut s = format!("{}, {}", p.printer, short_name(&p.process));
        if changed > 0 {
            s.push_str(&trf!(" ({} geändert)", " ({} changed)", changed));
        }
        format!("{s}, {models}")
    }

    fn finish(&self) {
        while let Some(f) = { self.finished.borrow_mut().pop_front() } {
            f();
        }
    }

    fn poll(&self) {
        if self.stale.take() {
            self.frame().set_status_text(&self.overview(), 0);
        }
        let mut tasks = std::mem::take(&mut *self.tasks.borrow_mut());
        let mut finished = Vec::new();
        tasks.retain_mut(|t| match t() {
            Some(f) => {
                finished.push(f);
                false
            }
            None => true,
        });
        {
            let mut now = self.tasks.borrow_mut();
            tasks.append(&mut now);
            *now = tasks;
        }
        if !finished.is_empty() {
            self.finished.borrow_mut().extend(finished);
            // they may open dialogs, which must not stop this timer
            call_after(Box::new(|| app().finish()));
        }

        let Some(text) = self.message.borrow_mut().take() else { return };
        let Some(line) = self.status.borrow().last().copied() else { return };
        line.set_label(&text.replace('&', "&&"));
        platform::announce_live_region(&line);
    }

    /// Looks for Bambu Studio again and reads the profiles.
    pub fn reload_studio(&self) {
        let path = self.config.borrow().studio_path.clone();
        let found = studio::detect(Some(Path::new(&path)));
        let store = load_store(&found);
        *self.studio.borrow_mut() = found;
        *self.store.borrow_mut() = store;
        job::repair_selection(&mut self.project.borrow_mut(), &self.store.borrow());
    }

    /// The installed Bambu Studio, or a dialog that helps to get it.
    pub fn need_studio(&self) -> Option<Studio> {
        if self.studio.borrow().is_err() {
            program::missing_dialog(&self.frame());
        }
        self.studio.borrow().clone().ok()
    }

    /// Keeps printer, profiles and filaments for the next start, but not the models.
    fn save_config(&self) {
        let last = Project { objects: Vec::new(), imported: None, events: Vec::new(), ..self.project.borrow().clone() };
        self.config.borrow_mut().last = Some(last);
        let saved = self.config.borrow().save();
        if let Err(e) = saved {
            error(&self.frame(), &job::io_problem(&config::dir(), e));
        }
    }

    /// Asks what to do with unsaved work. Returns false to stay.
    fn may_discard(&self) -> bool {
        let has_work = self.file.borrow().is_some() || !self.project.borrow().objects.is_empty();
        if !self.dirty.get() || !has_work {
            return true;
        }
        let answer = ask(
            &self.frame(),
            tr("Projekt speichern?", "Save project?"),
            tr("Das Projekt wurde geändert. Soll es gespeichert werden?", "The project was changed. Do you want to save it?"),
            tr("Speichern", "Save"),
            tr("Nicht speichern", "Don't save"),
        );
        match answer {
            Some(true) => self.save_project(false),
            Some(false) => true,
            None => false,
        }
    }

    fn project_filter() -> String {
        trf!("Bambu-Access-Projekt (*.{})|*.{}", "Bambu Access project (*.{})|*.{}", PROJECT_TYPE, PROJECT_TYPE)
    }

    fn save_project(&self, new_name: bool) -> bool {
        let known = self.file.borrow().clone().filter(|_| !new_name);
        let path = known.or_else(|| {
            let name = format!("{}.{PROJECT_TYPE}", self.project.borrow().suggested_name());
            let dir = self.config.borrow().output_dir.clone();
            save_file(&self.frame(), tr("Projekt speichern", "Save project"), &Self::project_filter(), &dir, &name)
        });
        let Some(path) = path else { return false };
        let text = serde_json::to_string_pretty(&*self.project.borrow()).unwrap_or_default();
        if let Err(e) = crate::engine::write_whole(&path, text) {
            error(&self.frame(), &job::io_problem(&path, e));
            return false;
        }
        announce(&trf!("Gespeichert: {}", "Saved: {}", path.display()));
        *self.file.borrow_mut() = Some(path);
        self.dirty.set(false);
        self.set_title();
        true
    }

    fn new_project(&self) {
        if !self.may_discard() {
            return;
        }
        {
            let mut p = self.project.borrow_mut();
            p.objects.clear();
            p.events.clear();
            p.imported = None;
        }
        *self.file.borrow_mut() = None;
        self.dirty.set(false);
        self.refresh();
        announce(tr("Neues Projekt. Drucker und Profile bleiben wie sie sind.", "New project. Printer and profiles stay as they are."));
    }

    pub fn open_project(&self, path: &Path) {
        if !self.may_discard() {
            return;
        }
        let read = std::fs::read_to_string(path).map_err(|e| e.to_string());
        let mut p: Project = match read.and_then(|t| serde_json::from_str(&t).map_err(|e| e.to_string())) {
            Ok(p) => p,
            Err(e) => {
                let text = trf!(
                    "Die Datei ist kein Projekt dieses Programms, oder sie ist beschädigt:\n{}\n\n{}",
                    "The file is not a project of this program, or it is damaged:\n{}\n\n{}",
                    path.display(),
                    e
                );
                let title = tr("Das Projekt kann nicht geöffnet werden", "The project cannot be opened");
                return error(&self.frame(), &Problem::new(title, text));
            }
        };
        p.repair_numbers();
        let mut notes = job::repair_selection(&mut p, &self.store.borrow());
        notes.insert(0, trf!("Projekt geöffnet. Modelle: {}.", "Project opened. Models: {}.", p.objects.len()));
        *self.project.borrow_mut() = p;
        *self.file.borrow_mut() = Some(path.into());
        self.dirty.set(false);
        self.refresh();
        announce(&notes.join(" "));
    }

    /// Builds the window anew, in the language that is set now.
    pub fn rebuild(&'static self, tab: Tab) {
        let old = self.main.borrow_mut().take();
        self.status.borrow_mut().clear();
        self.build(tab);
        if let Some(m) = old {
            m.timer.stop();
            m.frame.destroy();
        }
    }

    fn build(&'static self, tab: Tab) {
        let frame = Frame::builder().with_title("Bambu Access").with_size(Size::new(980, 780)).build();
        frame.set_menu_bar(menu_bar());
        frame.create_status_bar(1, 0, ID_ANY as Id, "status");
        let panel = Panel::builder(&frame).build();
        let sizer = BoxSizer::builder(Orientation::Vertical).build();
        let book = Notebook::builder(&panel).build();
        sizer.add(&book, 1, SizerFlag::Expand | SizerFlag::All, 4);
        let line = StaticText::builder(&panel).with_label(" ").build();
        sizer.add(&line, 0, SizerFlag::Expand | SizerFlag::All, 6);
        self.status.borrow_mut().push(line);

        let mut pages: Vec<Rc<dyn Page>> = Vec::new();
        for &t in Tab::ALL {
            let form = Form::new(&book);
            let page: Rc<dyn Page> = match t {
                Tab::Thingiverse => libraries::LibrariesPage::new(&form),
                Tab::Models => models::ModelsPage::new(&form),
                Tab::Printer => printer::PrinterPage::new(&form),
                Tab::Process | Tab::Filament | Tab::Machine => profiles::ProfilePage::new(&form, t),
                Tab::Slice => slicing::SlicePage::new(&form),
                Tab::Result => slicing::ResultPage::new(&form),
                Tab::Program => program::ProgramPage::new(&form),
                #[cfg(windows)]
                Tab::Status => monitor::StatusPage::new(&form),
            };
            book.add_page(&form.panel, t.title(), false, None);
            pages.push(page);
        }
        panel.set_sizer(sizer, true);
        book.set_accessibility_label(tr("Reiter", "Tabs"));

        let timer = Timer::new(&frame);
        timer.on_tick(move |_| self.poll());
        timer.start(100, false);

        focus_tabs_on_change(&book);
        book.on_page_changed(move |e| {
            // the event also comes from tabs inside a page
            if self.main.borrow().is_some() {
                self.refresh();
            }
            e.base.skip(true);
        });
        frame.on_menu(move |e| self.command(e.get_id()));
        frame.on_close(move |e| {
            if let WindowEventData::General(ev) = &e {
                if !self.may_discard() {
                    ev.veto();
                    return;
                }
                // a tick after this would reach a window that no longer exists
                if let Some(m) = self.main.borrow().as_ref() {
                    m.timer.stop();
                }
                slicing::clean_up();
                self.save_config();
            }
            e.skip(true);
        });
        let target = FileDropTarget::builder(&frame)
            .with_on_drop_files(move |files, _, _| {
                models::open(files.into_iter().map(Into::into).collect());
                true
            })
            .build();
        std::mem::forget(target); // belongs to the window from now on

        *self.main.borrow_mut() = Some(Main { frame, book, pages, timer });
        book.change_selection(tab as usize);
        self.refresh();
        frame.centre();
        frame.show(true);
        book.set_focus();
    }

    fn command(&'static self, id: i32) {
        if self.in_dialog() {
            return;
        }
        match id {
            NEW => self.new_project(),
            ADD => models::add_dialog(),
            OPEN => {
                let title = tr("Projekt öffnen", "Open project");
                if let Some(f) = open_files(&self.frame(), title, &Self::project_filter(), false).first() {
                    self.open_project(f);
                }
            }
            SAVE => {
                self.save_project(false);
            }
            SAVE_AS => {
                self.save_project(true);
            }
            EXPORT => slicing::export_project(),
            QUIT => self.frame().close(false),
            SLICE => slicing::start(),
            CANCEL => slicing::cancel(),
            KEYS => program::shortcuts(),
            ABOUT => program::about(),
            DOWNLOAD => program::download(),
            UPDATE => update::check(true),
            FIND => settings::find_dialog(),
            #[cfg(windows)]
            PRINT => print::print_on_printer(),
            _ => {
                if let Some(t) = id.checked_sub(TAB).and_then(|n| Tab::ALL.get(usize::try_from(n).ok()?)) {
                    self.go_to(*t);
                }
            }
        }
    }
}

const NEW: i32 = 6001;
const ADD: i32 = 6002;
const OPEN: i32 = 6003;
const SAVE: i32 = 6004;
const SAVE_AS: i32 = 6005;
const EXPORT: i32 = 6006;
const QUIT: i32 = 6007;
const SLICE: i32 = 6008;
const CANCEL: i32 = 6009;
const KEYS: i32 = 6010;
const ABOUT: i32 = 6011;
const DOWNLOAD: i32 = 6012;
const UPDATE: i32 = 6013;
const FIND: i32 = 6014;
#[cfg(windows)]
const PRINT: i32 = 6015;
const TAB: i32 = 6100;

fn menu_bar() -> MenuBar {
    // wxWidgets translates Ctrl+X to Cmd+X on macOS automatically.
    // Platform-specific accelerators only needed where the key itself differs.
    #[cfg(not(target_os = "macos"))]
    let quit_accel = tr("&Beenden\tAlt+F4", "E&xit\tAlt+F4");
    #[cfg(target_os = "macos")]
    let quit_accel = tr("&Beenden\tCtrl+Q", "E&xit\tCtrl+Q");

    // F5 requires Fn on many Mac keyboards; Ctrl+R (→ Cmd+R) is more ergonomic.
    #[cfg(not(target_os = "macos"))]
    let slice_accel = tr("&Slicen starten\tF5", "&Start slicing\tF5");
    #[cfg(target_os = "macos")]
    let slice_accel = tr("&Slicen starten\tCtrl+R", "&Start slicing\tCtrl+R");

    // F1 requires Fn on most Mac keyboards; Ctrl+? (→ Cmd+?) is the macOS convention.
    #[cfg(not(target_os = "macos"))]
    let keys_accel = tr("&Bedienung und Tastenkürzel\tF1", "&Usage and keyboard shortcuts\tF1");
    #[cfg(target_os = "macos")]
    let keys_accel = tr("&Bedienung und Tastenkürzel\tCtrl+/", "&Usage and keyboard shortcuts\tCtrl+/");

    let file = Menu::builder()
        .append_item(NEW, tr("&Neues Projekt\tCtrl+N", "&New project\tCtrl+N"), "")
        .append_item(ADD, tr("&Modelle hinzufügen…\tCtrl+O", "Add &models…\tCtrl+O"), "")
        .append_separator()
        .append_item(OPEN, tr("Projekt ö&ffnen…\tCtrl+Shift+O", "O&pen project…\tCtrl+Shift+O"), "")
        .append_item(SAVE, tr("Projekt &speichern\tCtrl+S", "&Save project\tCtrl+S"), "")
        .append_item(SAVE_AS, tr("Projekt speichern &unter…\tCtrl+Shift+S", "Save project &as…\tCtrl+Shift+S"), "")
        .append_item(EXPORT, tr("Für &Bambu Studio exportieren…\tCtrl+E", "&Export for Bambu Studio…\tCtrl+E"), "")
        .append_separator()
        .append_item(QUIT, quit_accel, "")
        .build();
    let mut tabs = Menu::builder();
    for (i, t) in Tab::ALL.iter().enumerate() {
        // On macOS the last tab (Options / Einstellungen) gets Cmd+, instead of Cmd+9,
        // following the platform convention for preferences.
        #[cfg(target_os = "macos")]
        let label = if *t == Tab::Program {
            format!("&{} {}\tCtrl+,", i + 1, t.title())
        } else {
            format!("&{} {}\tCtrl+{}", (i + 1) % 10, t.title(), (i + 1) % 10)
        };
        #[cfg(not(target_os = "macos"))]
        // the tenth tab gets Ctrl+0
        let label = format!("&{} {}\tCtrl+{}", (i + 1) % 10, t.title(), (i + 1) % 10);
        tabs = tabs.append_item(TAB + i as i32, &label, "");
    }
    let tabs = tabs
        .append_separator()
        .append_item(FIND, tr("&Einstellung finden…\tCtrl+F", "&Find setting…\tCtrl+F"), "");
    let slice = Menu::builder()
        .append_item(SLICE, slice_accel, "")
        .append_item(CANCEL, tr("Slicen &abbrechen\tShift+F5", "&Cancel slicing\tShift+F5"), "");
    #[cfg(windows)]
    let slice = slice.append_separator().append_item(PRINT, tr("Auf dem &Drucker drucken…\tCtrl+P", "&Print on printer…\tCtrl+P"), "");
    let slice = slice.build();
    let help = Menu::builder()
        .append_item(KEYS, keys_accel, "")
        .append_item(DOWNLOAD, tr("Bambu Studio &herunterladen", "&Download Bambu Studio"), "")
        .append_item(UPDATE, tr("Nach &Updates suchen", "&Check for updates"), "")
        .append_item(ABOUT, tr("&Über Bambu Access", "&About Bambu Access"), "")
        .build();
    MenuBar::builder()
        .append(file, tr("&Datei", "&File"))
        .append(tabs.build(), tr("&Reiter", "&Tabs"))
        .append(slice, tr("&Slicen", "&Slice"))
        .append(help, tr("&Hilfe", "&Help"))
        .build()
}

fn load_store(studio: &Result<Studio, Missing>) -> Store {
    let profiles = studio.as_ref().map(|s| s.profiles.clone()).unwrap_or_default();
    Store::load(&profiles, studio::data_dir().as_deref(), &config::dir().join("profiles"))
}

fn system_lang() -> Lang {
    platform::system_lang()
}

/// A crash must not make the window vanish without a word.
fn report_crashes() {
    let window_thread = std::thread::current().id();
    std::panic::set_hook(Box::new(move |info| {
        // other threads report through the task they work for
        if std::thread::current().id() != window_thread {
            return;
        }
        let text = trf!(
            "Bambu Access hat einen Fehler und muss beendet werden. Nicht gespeicherte Änderungen gehen verloren.\n\nTechnische Angaben:\n{}",
            "Bambu Access has run into an error and must close. Unsaved changes are lost.\n\nTechnical details:\n{}",
            info
        );
        platform::fatal_error(&text, "Bambu Access");
        std::process::exit(1);
    }));
}

pub fn run() {
    report_crashes();
    let result = wxdragon::main(|wx| {
        // changing the language replaces the window
        wx.set_exit_on_frame_delete(true);
        let config = Config::load();
        set_lang(config.lang.unwrap_or_else(system_lang));
        let found = studio::detect(Some(Path::new(&config.studio_path)));
        let store = load_store(&found);
        let first_start = config.last.is_none();
        let taken = || studio::data_dir().and_then(|d| config::from_studio(&store, &d));
        let mut project = config.last.clone().or_else(taken).unwrap_or_default();
        let notes = job::repair_selection(&mut project, &store);
        let app: &'static App = Box::leak(Box::new(App {
            config: RefCell::new(config),
            project: RefCell::new(project),
            store: RefCell::new(store),
            studio: RefCell::new(found),
            file: Default::default(),
            dirty: Default::default(),
            stale: Cell::new(true),
            report: Default::default(),
            job: Default::default(),
            tasks: Default::default(),
            finished: Default::default(),
            message: Default::default(),
            status: Default::default(),
            main: Default::default(),
        }));
        APP.set(Some(app));
        app.build(Tab::Models);
        update::after_first_show(&app.frame());
        if app.studio.borrow().is_err() {
            program::missing_dialog(&app.frame());
        } else if !notes.is_empty() {
            announce(&notes.join(" "));
        } else if first_start && !app.project.borrow().printer.is_empty() {
            announce(&trf!(
                "Willkommen. Eingestellt ist der Drucker {}. Mit Strg+O fügst du Modelle hinzu, F1 erklärt die Bedienung.",
                "Welcome. The printer is set to {}. Press Ctrl+O to add models, F1 explains how to use the program.",
                app.project.borrow().printer
            ));
        }
        update::restore_after_update();
        let files: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
        if !files.is_empty() {
            models::open(files);
        }
        if app.config.borrow().check_updates {
            update::check(false);
        }
        // whoever printed through Bambu Cloud before finds the printer tab ready
        #[cfg(windows)]
        if !app.config.borrow().last_printer.is_empty() {
            session::prepare();
        }
    });
    if let Err(e) = result {
        eprintln!("{e}");
    }
}

/// Puts the status line of a dialog on top while the dialog is open.
fn push_status(line: StaticText) {
    app().status.borrow_mut().push(line);
}

fn pop_status() {
    app().status.borrow_mut().pop();
}
