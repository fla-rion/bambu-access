//! Tabs for the print, filament and printer profile: choose, change, save as own.

use super::printer::{preset_labels, slot_labels, switch_printer};
use super::settings::{SettingsView, Target};
use super::widgets::*;
use super::{Page, Tab, announce, app};
use crate::engine::i18n::tr;
use crate::engine::job::io_problem;
use crate::engine::presets::{Origin, PresetType, Values, short_name};
use crate::engine::studio::Problem;
use crate::engine::config;
use crate::trf;
use std::cell::RefCell;
use std::rc::Rc;
use wxdragon::prelude::*;

#[derive(Clone)]
pub struct ProfilePage {
    ty: PresetType,
    slot: Option<Choice>,
    preset: Choice,
    names: Rc<RefCell<Vec<String>>>,
    view: SettingsView,
    save: Button,
    delete: Button,
}

/// The name of the chosen profile.
fn chosen(t: Target) -> String {
    let p = app().project.borrow();
    match t {
        Target::Machine => p.printer.clone(),
        Target::Filament(i) => p.filaments.get(i).map(|f| f.preset.clone()).unwrap_or_default(),
        _ => p.process.clone(),
    }
}

fn changes(t: Target) -> Values {
    let p = app().project.borrow();
    match t {
        Target::Machine => p.machine_changes.clone(),
        Target::Filament(i) => p.filaments.get(i).map(|f| f.changes.clone()).unwrap_or_default(),
        _ => p.process_changes.clone(),
    }
}

/// Chooses another profile and asks what happens to changed values.
/// Returns false if the user wants to stay with the old one.
pub fn change_preset(t: Target, name: &str) -> bool {
    if chosen(t) == name {
        return true;
    }
    let n = changes(t).len();
    let mut keep = false;
    if n > 0 {
        let text = trf!(
            "Geänderte Einstellungen im bisherigen Profil: {}. Sollen die Änderungen auch für {} gelten?",
            "Changed settings in the current profile: {}. Should the changes also apply to {}?",
            n,
            short_name(name)
        );
        let title = tr("Profil wechseln", "Change profile");
        match ask(&app().frame(), title, &text, tr("Änderungen übernehmen", "Keep changes"), tr("Änderungen verwerfen", "Discard changes")) {
            Some(k) => keep = k,
            None => return false,
        }
    }
    set_preset(t, name, keep);
    true
}

fn set_preset(t: Target, name: &str, keep: bool) {
    let notes = match t {
        Target::Machine => {
            let old = app().project.borrow().machine_changes.clone();
            let notes = switch_printer(name);
            if keep {
                app().project.borrow_mut().machine_changes = old;
            }
            notes
        }
        Target::Filament(i) => {
            if let Some(f) = app().project.borrow_mut().filaments.get_mut(i) {
                f.preset = name.into();
                if !keep {
                    f.changes.clear();
                }
            }
            Vec::new()
        }
        _ => {
            let mut p = app().project.borrow_mut();
            p.process = name.into();
            if !keep {
                p.process_changes.clear();
            }
            Vec::new()
        }
    };
    app().touch();
    if !notes.is_empty() {
        announce(&notes.join(" "));
    }
}

impl ProfilePage {
    pub fn new(form: &Form, tab: Tab) -> Rc<dyn Page> {
        let (ty, target, label) = match tab {
            Tab::Filament => (PresetType::Filament, Target::Filament(0), tr("Profil des Filaments", "Profile of the filament")),
            Tab::Machine => (PresetType::Machine, Target::Machine, tr("Profil des Druckers", "Profile of the printer")),
            _ => (PresetType::Process, Target::Process, tr("Druckprofil", "Print profile")),
        };
        let row = form.row();
        let slot = (ty == PresetType::Filament).then(|| row.choice(tr("Filament bearbeiten", "Edit filament"), &[], None));
        let preset = row.choice(label, &[], None);
        let view = SettingsView::new(form, target, Rc::new(|| {}));
        let save = view.buttons.button(tr("Als eigenes Profil speichern…", "Save as own profile…"));
        let delete = view.buttons.button(tr("Eigenes Profil löschen", "Delete own profile"));
        let v = Self { ty, slot, preset, names: Default::default(), view, save, delete };
        if let Some(s) = slot {
            let c = v.clone();
            s.on_selection_changed(move |_| c.show());
        }
        let c = v.clone();
        preset.on_selection_changed(move |_| {
            let i = c.preset.get_selection().unwrap_or(0) as usize;
            let name = c.names.borrow().get(i).cloned();
            if let Some(n) = name {
                change_preset(c.target(), &n);
            }
            c.show();
        });
        let c = v.clone();
        save.on_click(move |_| c.save());
        let c = v.clone();
        delete.on_click(move |_| c.delete());
        Rc::new(v)
    }

    fn target(&self) -> Target {
        match self.ty {
            PresetType::Machine => Target::Machine,
            PresetType::Process => Target::Process,
            PresetType::Filament => {
                Target::Filament(self.slot.and_then(|s| s.get_selection()).unwrap_or(0) as usize)
            }
        }
    }

    /// Profiles to choose from. For the printer: the variants of the chosen model and own ones.
    fn list(&self) -> Vec<String> {
        let (p, store) = (app().project.borrow(), app().store.borrow());
        if self.ty != PresetType::Machine {
            return store.compatible(self.ty, &p.printer);
        }
        let parent = store.system_parent(PresetType::Machine, &p.printer);
        let model = store.printers.iter().find(|x| x.preset == parent).map(|x| x.model.clone());
        let same = |n: &str| {
            let base = store.system_parent(PresetType::Machine, n);
            store.printers.iter().find(|x| x.preset == base).map(|x| x.model.clone()) == model
        };
        store.printers.iter().filter(|x| same(&x.preset)).map(|x| x.preset.clone()).collect()
    }

    fn save(&self) {
        let t = self.target();
        let old = chosen(t);
        let own = app().store.borrow().origin(self.ty, &old) == Some(Origin::Own);
        let start = if own { old.clone() } else { trf!("{} angepasst", "{} customised", short_name(&old)) };
        let name = Rc::new(RefCell::new(String::new()));
        let (out, ty) = (name.clone(), self.ty);
        let title = tr("Als eigenes Profil speichern", "Save as own profile");
        let ok = dialog(&app().frame(), title, (520, 220), true, move |form, d| {
            let field = form.text(tr("Name des Profils", "Name of the profile"), &start);
            field.set_focus();
            field.select_all();
            Box::new(move || {
                let n = field.get_value().trim().to_string();
                let exists = app().store.borrow().origin(ty, &n);
                let text = if n.is_empty() {
                    tr("Gib einen Namen ein.", "Enter a name.")
                } else if matches!(exists, Some(Origin::System | Origin::Studio)) {
                    tr(
                        "Diesen Namen hat schon ein Profil von Bambu Studio. Wähle einen anderen.",
                        "A profile of Bambu Studio already has this name. Choose another one.",
                    )
                } else {
                    let question = trf!("Das Profil {} gibt es schon. Ersetzen?", "The profile {} already exists. Replace it?", n);
                    let replace = exists.is_none()
                        || ask(&d, title, &question, tr("Ersetzen", "Replace"), tr("Anderer Name", "Other name")) == Some(true);
                    if replace {
                        *out.borrow_mut() = n;
                    }
                    return replace;
                };
                error(&d, &Problem::new(title, text));
                field.set_focus();
                false
            })
        });
        if !ok {
            return;
        }
        let name = name.borrow().clone();
        let printer = app().project.borrow().printer.clone();
        let saved = app().store.borrow_mut().save_own(self.ty, &name, &old, &printer, &changes(t));
        if let Err(e) = saved {
            return error(&app().frame(), &io_problem(&config::dir().join("profiles"), e));
        }
        set_preset(t, &name, false);
        // an own profile saved under its old name keeps the name but has no open changes
        if let Target::Machine = t {
            app().project.borrow_mut().machine_changes.clear();
        }
        self.show();
        announce(&trf!("Profil {} gespeichert", "Profile {} saved", name));
    }

    fn delete(&self) {
        let t = self.target();
        let name = chosen(t);
        let text = trf!("Soll das Profil {} gelöscht werden?", "Delete the profile {}?", name);
        let title = tr("Eigenes Profil löschen", "Delete own profile");
        if ask(&app().frame(), title, &text, tr("Löschen", "Delete"), tr("Behalten", "Keep")) != Some(true) {
            return;
        }
        let parent = app().store.borrow().system_parent(self.ty, &name);
        self.preset.set_focus();
        if self.ty == PresetType::Machine {
            switch_printer(&parent);
        }
        let deleted = app().store.borrow_mut().delete_own(self.ty, &name);
        if let Err(e) = deleted {
            return error(&app().frame(), &io_problem(&config::dir().join("profiles"), e));
        }
        {
            // every filament that used it goes back to the profile it was based on
            let mut p = app().project.borrow_mut();
            if self.ty == PresetType::Filament {
                p.filaments.iter_mut().filter(|f| f.preset == name).for_each(|f| f.preset = parent.clone());
            } else if p.process == name {
                p.process = parent.clone();
            }
        }
        app().touch();
        self.show();
        announce(&trf!("Profil {} gelöscht", "Profile {} deleted", name));
    }
}

impl Page for ProfilePage {
    fn show(&self) {
        if let Some(s) = self.slot {
            let p = app().project.borrow();
            let now = (s.get_selection().unwrap_or(0) as usize).min(p.filaments.len().saturating_sub(1));
            set_items(&s, &slot_labels(&p), Some(now));
        }
        let t = self.target();
        let (names, now) = (self.list(), chosen(t));
        set_items(&self.preset, &preset_labels(self.ty, &names), names.iter().position(|n| *n == now));
        let own = app().store.borrow().origin(self.ty, &now) == Some(Origin::Own);
        if !own && self.delete.has_focus() {
            self.preset.set_focus();
        }
        self.delete.show(own); // the view below closes the gap
        self.save.enable(!now.is_empty());
        *self.names.borrow_mut() = names;
        self.view.set_target(t);
    }

    fn find(&self, key: &'static str) -> bool {
        self.view.select(key)
    }
}
