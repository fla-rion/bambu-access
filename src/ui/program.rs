//! Tab "Options", help and the dialog for a missing Bambu Studio.

use super::widgets::*;
use super::{Page, Tab, announce, app};
use crate::engine::i18n::{Lang, lang, set_lang, tr};
use crate::engine::options::TABLE;
use crate::engine::studio::{DOWNLOAD_URL, Problem, detect};
use crate::engine::update::{self, Channel};
use crate::trf;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use wxdragon::prelude::*;

#[derive(Clone)]
pub struct ProgramPage {
    form: Form,
    path: TextCtrl,
    /// Only needed while there is no Bambu Studio. The help menu always has it.
    get: Button,
    state: TextCtrl,
    channel: Choice,
    at_start: CheckBox,
}

impl ProgramPage {
    pub fn new(form: &Form) -> Rc<dyn Page> {
        // both names stay as they are, so that everyone finds their language
        let language = form.choice(
            "Sprache / Language",
            &["Deutsch".into(), "English".into()],
            Some(if lang() == Lang::De { 0 } else { 1 }),
        );
        language.on_selection_changed(move |_| {
            let new = if language.get_selection() == Some(0) { Lang::De } else { Lang::En };
            if new == lang() {
                return;
            }
            set_lang(new);
            app().config.borrow_mut().lang = Some(new);
            // not while this control is still handling its event
            call_after(Box::new(|| {
                app().rebuild(Tab::Program);
                announce(tr("Die Sprache ist jetzt Deutsch.", "The language is now English."));
            }));
        });
        form.heading("Bambu Studio");
        let row = form.row();
        let path = row.text(
            &trf!("Pfad zu {}, leer für automatische Suche", "Path to {}, empty to search automatically", STUDIO_FILE),
            "",
        );
        let browse = row.button(&choose_label());
        let check = row.button(tr("Pfad übernehmen und prüfen", "Apply and check path"));
        let get = form.button(tr("Bambu Studio herunterladen", "Download Bambu Studio"));
        let state = form.reading(tr("Gefundenes Bambu Studio", "Bambu Studio that was found"), 130, false);
        form.heading(tr("Updates", "Updates"));
        let channels = [
            tr("Stabil: nur veröffentlichte Versionen", "Stable: released versions only").to_string(),
            tr("Dev: neuer Stand nach jeder Änderung, kann Fehler haben", "Dev: a new build after every change, may have bugs").to_string(),
        ];
        let channel = form.choice(tr("Update-Kanal", "Update channel"), &channels, Some(0));
        let at_start = form.check(tr("Beim Start nach Updates suchen", "Check for updates at start"), true);
        let check_now = form.button(tr("Jetzt nach Updates suchen", "Check for updates now"));
        channel.on_selection_changed(move |_| {
            let picked = if channel.get_selection() == Some(1) { Channel::Dev } else { Channel::Stable };
            app().config.borrow_mut().update_channel = Some(picked);
        });
        at_start.on_toggled(move |_| {
            app().config.borrow_mut().check_updates = at_start.get_value();
        });
        check_now.on_click(|_| super::update::check(true));
        let v = Self { form: *form, path, get, state, channel, at_start };
        let c = v.clone();
        browse.on_click(move |_| {
            if let Some(p) = choose_exe(&app().frame()) {
                c.path.set_value(&p.to_string_lossy());
                c.apply();
            }
        });
        let c = v.clone();
        check.on_click(move |_| c.apply());
        get.on_click(|_| download());
        Rc::new(v)
    }

    fn apply(&self) {
        app().config.borrow_mut().studio_path = self.path.get_value().trim().trim_matches('"').to_string();
        app().reload_studio();
        self.show();
        let problem = app().studio.borrow().as_ref().err().map(|m| m.problem());
        match problem {
            Some(p) => error(&app().frame(), &p),
            None => announce(tr("Bambu Studio gefunden, alles bereit.", "Bambu Studio found, everything is ready.")),
        }
    }
}

impl Page for ProgramPage {
    fn show(&self) {
        self.path.change_value(&app().config.borrow().studio_path);
        self.get.show(app().studio.borrow().is_err());
        let (channel, at_start) = {
            let c = app().config.borrow();
            (c.channel(), c.check_updates)
        };
        self.channel.set_selection(if channel == Channel::Dev { 1 } else { 0 });
        self.at_start.set_value(at_start);
        self.form.layout();
        let text = match &*app().studio.borrow() {
            Ok(s) => trf!(
                "Programm: {}\nVersion: {}\nDrucker mit Profilen: {}\nBeschreibungen der Einstellungen aus Version {}",
                "Program: {}\nVersion: {}\nPrinters with profiles: {}\nDescriptions of the settings from version {}",
                s.exe.display(),
                s.version.as_deref().unwrap_or(tr("unbekannt", "unknown")),
                app().store.borrow().printers.len(),
                TABLE.source_version
            ),
            Err(m) => {
                let p = m.problem();
                format!("{}\n{}", p.title, p.text)
            }
        };
        self.state.change_value(&text);
    }
}

/// The program file the user is asked for.
#[cfg(windows)]
const STUDIO_FILE: &str = "bambu-studio.exe";
#[cfg(not(windows))]
const STUDIO_FILE: &str = "BambuStudio.app";

#[cfg(windows)]
const STUDIO_FILTER: &str = "bambu-studio.exe|bambu-studio.exe|*.exe|*.exe";
// app bundles are folders: no filter, `studio::detect` also takes the bundle itself
#[cfg(not(windows))]
const STUDIO_FILTER: &str = "*|*";

fn choose_label() -> String {
    trf!("{} auswählen…", "Choose {}…", STUDIO_FILE)
}

fn choose_exe(parent: &dyn WxWidget) -> Option<PathBuf> {
    let title = trf!("{} auswählen", "Choose {}", STUDIO_FILE);
    open_files(parent, &title, STUDIO_FILTER, false).into_iter().next()
}

pub fn download() {
    if !shell_open(DOWNLOAD_URL, "") {
        let text = trf!("Öffne diese Adresse im Browser:\n{}", "Open this address in a browser:\n{}", DOWNLOAD_URL);
        error(&app().frame(), &Problem::new(tr("Der Browser lässt sich nicht öffnen", "The browser cannot be opened"), text));
    }
}

/// Explains that Bambu Studio is missing and offers every way to get on.
pub fn missing_dialog(parent: &dyn WxWidget) {
    let Some(p) = app().studio.borrow().as_ref().err().map(|m| m.problem()) else { return };
    let title = p.title.clone();
    let closed = dialog(parent, &title, (620, 380), false, move |form, d| {
        let text = form.reading(tr("Was ist passiert", "What happened"), 150, true);
        text.change_value(&format!("{}\n\n{}", p.title, p.text));
        let choose = form.button(&choose_label());
        let get = form.button(tr("Bambu Studio herunterladen", "Download Bambu Studio"));
        let again = form.button(tr("Automatisch suchen", "Search automatically"));
        choose.on_click(move |_| {
            let Some(path) = choose_exe(&d) else { return };
            match detect(Some(Path::new(&path))) {
                Ok(_) => {
                    app().config.borrow_mut().studio_path = path.to_string_lossy().into_owned();
                    app().reload_studio();
                    d.end_modal(ID_OK);
                }
                Err(m) => error(&d, &m.problem()),
            }
        });
        get.on_click(|_| download());
        again.on_click(move |_| {
            // a wrong path in the options would be in the way
            if detect(None).is_ok() {
                app().config.borrow_mut().studio_path.clear();
                app().reload_studio();
                d.end_modal(ID_OK);
            } else {
                announce(tr(
                    "Bambu Studio wurde nicht gefunden. Installiere es zuerst.",
                    "Bambu Studio was not found. Install it first.",
                ));
            }
        });
        text.set_focus();
        Box::new(|| true)
    });
    let _ = closed;
    app().refresh();
    if app().studio.borrow().is_ok() {
        announce(tr("Bambu Studio gefunden, alles bereit.", "Bambu Studio found, everything is ready."));
    }
}

fn text_dialog(title: &str, label: &str, text: &str) {
    dialog(&app().frame(), title, (700, 560), false, |form, _| {
        let t = form.reading(label, 400, true);
        t.change_value(text);
        t.set_insertion_point(0);
        t.set_focus();
        Box::new(|| true)
    });
}

pub fn shortcuts() {
    let text = tr(
        "So druckst du ein Modell:\n\
         1. Strg+O: Modell auswählen.\n\
         2. Strg+3: Drucker, Druckplatte und Filament prüfen.\n\
         3. Strg+4: Druckprofil wählen und bei Bedarf Einstellungen ändern. Strg+F findet jede Einstellung.\n\
         4. F5: Slicen. Danach öffnet sich das Ergebnis mit Druckzeit und Filamentverbrauch.\n\
         5. Strg+P: auf dem Drucker drucken (über Bambu Cloud, mit der Anmeldung von Bambu Studio). Sonst im Ergebnis „Mit Bambu Connect drucken“ wählen.\n\
         \n\
         Überall:\n\
         Tab und Umschalt+Tab: zum nächsten oder vorigen Feld\n\
         Strg+Tab und Strg+Umschalt+Tab: zum nächsten oder vorigen Reiter\n\
         Strg+1 bis Strg+9, Strg+0: direkt zu einem Reiter\n\
         Strg+F: eine Einstellung in Druck-, Filament- und Druckerprofil finden\n\
         Alt oder F10: Menü\n\
         F1: diese Hilfe\n\
         \n\
         Dateien:\n\
         Strg+O: Modelle hinzufügen\n\
         Strg+N: neues Projekt\n\
         Strg+Umschalt+O: Projekt öffnen\n\
         Strg+S: Projekt speichern\n\
         Strg+Umschalt+S: Projekt unter neuem Namen speichern\n\
         Strg+E: als Projekt für Bambu Studio exportieren\n\
         \n\
         Slicen:\n\
         F5: starten\n\
         Umschalt+F5: abbrechen\n\
         \n\
         Drucker:\n\
         Strg+P: auf dem Drucker drucken\n\
         Strg+0, Reiter Druckerstatus: Zustand des Druckers, pausieren, fortsetzen, abbrechen, Geschwindigkeit, kalibrieren\n\
         \n\
         In der Modellliste:\n\
         Entf: Modell entfernen\n\
         Eingabe: Größe und Lage\n\
         \n\
         In der Einstellungsliste:\n\
         Pfeiltasten: Einstellung wählen\n\
         Eingabe oder F2: Wert bearbeiten, Eingabe führt zurück zur Liste\n\
         Änderungen gelten sofort. Das Suchfeld durchsucht immer alle Bereiche, auch die Beschreibungen. Treffer im Namen stehen vorn.\n\
         Zahlen kannst du mit Komma oder Punkt schreiben.",
        "How to print a model:\n\
         1. Ctrl+O: choose a model.\n\
         2. Ctrl+3: check printer, build plate and filament.\n\
         3. Ctrl+4: choose a print profile and change settings if needed. Ctrl+F finds any setting.\n\
         4. F5: slice. The result opens with print time and filament use.\n\
         5. Ctrl+P: print on the printer (through Bambu Cloud, with the sign-in of Bambu Studio). Otherwise choose “Print with Bambu Connect” in the result.\n\
         \n\
         Everywhere:\n\
         Tab and Shift+Tab: next or previous field\n\
         Ctrl+Tab and Ctrl+Shift+Tab: next or previous tab\n\
         Ctrl+1 to Ctrl+9, Ctrl+0: go to a tab directly\n\
         Ctrl+F: find a setting in the print, filament and printer profile\n\
         Alt or F10: menu\n\
         F1: this help\n\
         \n\
         Files:\n\
         Ctrl+O: add models\n\
         Ctrl+N: new project\n\
         Ctrl+Shift+O: open project\n\
         Ctrl+S: save project\n\
         Ctrl+Shift+S: save project under a new name\n\
         Ctrl+E: export as a project for Bambu Studio\n\
         \n\
         Slicing:\n\
         F5: start\n\
         Shift+F5: cancel\n\
         \n\
         Printer:\n\
         Ctrl+P: print on the printer\n\
         Ctrl+0, Printer status tab: state of the printer, pause, resume, stop, speed, calibrate\n\
         \n\
         In the model list:\n\
         Delete: remove model\n\
         Enter: size and position\n\
         \n\
         In the list of settings:\n\
         Arrow keys: choose a setting\n\
         Enter or F2: edit the value, Enter goes back to the list\n\
         Changes apply at once. The search field always searches all areas, descriptions included. Matches in the name come first.\n\
         Numbers can be written with a comma or a point.",
    );
    text_dialog(tr("Bedienung und Tastenkürzel", "Usage and keyboard shortcuts"), tr("Hilfe", "Help"), text);
}

pub fn about() {
    let text = trf!(
        "Bambu Access {}\nUpdates aus {}\n\nEine barrierefreie Oberfläche für Bambu Studio. Das Slicen übernimmt das installierte Bambu Studio.\n\nNamen und Beschreibungen der Einstellungen stammen aus Bambu Studio {} und stehen unter der Lizenz AGPL 3.0.\n\nDies ist kein Produkt von Bambu Lab.",
        "Bambu Access {}\nUpdates from {}\n\nAn accessible front end for Bambu Studio. The installed Bambu Studio does the slicing.\n\nNames and descriptions of the settings come from Bambu Studio {} and are licensed under AGPL 3.0.\n\nThis is not a product of Bambu Lab.",
        update::describe_build(),
        update::REPO,
        TABLE.source_version
    );
    text_dialog(tr("Über Bambu Access", "About Bambu Access"), tr("Über dieses Programm", "About this program"), &text);
}
