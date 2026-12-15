//! Tab "Printer and filament".

use super::widgets::*;
use super::{Page, announce, app};
use crate::engine::i18n::tr;
use crate::engine::presets::{Origin, PresetType, short_name};
use crate::engine::project::{COLORS, MAX_FILAMENTS, Project, color_name, parse_color};
use crate::engine::{config, job, options, studio};
use crate::trf;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use wxdragon::prelude::*;

/// "Filament 1: Bambu PLA Basic, Red"
pub fn slot_labels(p: &Project) -> Vec<String> {
    p.filaments
        .iter()
        .enumerate()
        .map(|(i, s)| format!("{}: {}, {}", i + 1, short_name(&s.preset), color_name(&s.color)))
        .collect()
}

/// Names to choose from, with a hint at profiles that are not from Bambu Lab.
pub fn preset_labels(ty: PresetType, names: &[String]) -> Vec<String> {
    let store = app().store.borrow();
    names
        .iter()
        .map(|n| match store.origin(ty, n) {
            Some(Origin::System) | None => short_name(n).to_string(),
            Some(Origin::Own) => trf!("{} (eigenes Profil)", "{} (own profile)", n),
            Some(Origin::Studio) => trf!("{} (aus Bambu Studio)", "{} (from Bambu Studio)", n),
        })
        .collect()
}

#[derive(Clone)]
pub struct PrinterPage {
    form: Form,
    model: Choice,
    nozzle: Choice,
    plate: Choice,
    slots: ListBox,
    add: Button,
    remove: Button,
    preset: Choice,
    color: Choice,
    code: TextCtrl,
    /// Holds the colour code, which is only shown for an own colour.
    own_color: Form,
    /// What the choices currently offer.
    names: Rc<RefCell<(Vec<String>, Vec<String>)>>,
    filling: Rc<Cell<bool>>,
}

impl PrinterPage {
    pub fn new(form: &Form) -> Rc<dyn Page> {
        let model = form.choice(tr("Drucker", "Printer"), &[], None);
        let row = form.row();
        let nozzle = row.choice(tr("Düsendurchmesser in mm", "Nozzle diameter in mm"), &[], None);
        let plate = row.choice(tr("Druckplattentyp", "Build plate type"), &[], None);
        let slots = form.list(tr("Filamente", "Filaments"), 120, true);
        let row = form.row();
        let add = row.button(tr("Filament hinzufügen", "Add filament"));
        let remove = row.button(tr("Filament entfernen", "Remove filament"));
        let preset = form.choice(tr("Material des gewählten Filaments", "Material of the selected filament"), &[], None);
        let row = form.row();
        let mut colors: Vec<String> = COLORS.iter().map(|(de, en, _)| tr(de, en).to_string()).collect();
        colors.push(tr("Eigener Farbcode", "Own colour code").into());
        let color = row.choice(tr("Farbe des gewählten Filaments", "Colour of the selected filament"), &colors, None);
        let own_color = row.group(false);
        let code = own_color.text(tr("Farbcode, zum Beispiel #00AE42", "Colour code, for example #00AE42"), "");
        let take = form.button(tr("Auswahl aus Bambu Studio übernehmen", "Use the selection from Bambu Studio"));
        let v = Self {
            form: *form,
            model,
            nozzle,
            plate,
            slots,
            add,
            remove,
            preset,
            color,
            code,
            own_color,
            names: Default::default(),
            filling: Default::default(),
        };
        let c = v.clone();
        model.on_selection_changed(move |_| c.choose_printer(false));
        let c = v.clone();
        nozzle.on_selection_changed(move |_| c.choose_printer(true));
        let c = v.clone();
        plate.on_selection_changed(move |_| {
            let i = c.plate.get_selection().unwrap_or(0) as usize;
            let mut p = app().project.borrow_mut();
            if let Some(t) = app().store.borrow().plate_types(&p.printer).0.get(i) {
                p.plate_type = t.clone();
                app().touch();
            }
        });
        let c = v.clone();
        slots.on_selection_changed(move |_| c.details());
        let c = v.clone();
        add.on_click(move |_| c.add_slot());
        let c = v.clone();
        remove.on_click(move |_| c.remove_slot());
        let c = v.clone();
        preset.on_selection_changed(move |_| {
            let i = c.preset.get_selection().unwrap_or(0) as usize;
            let name = c.names.borrow().1.get(i).cloned();
            let Some(slot) = c.slot() else { return };
            if let Some(name) = name
                && !super::profiles::change_preset(super::settings::Target::Filament(slot), &name)
            {
                return c.details();
            }
            c.update_slot(slot);
        });
        let c = v.clone();
        color.on_selection_changed(move |_| match COLORS.get(c.color.get_selection().unwrap_or(0) as usize) {
            Some((.., hex)) => {
                c.set_color(hex);
                c.code.change_value(hex);
                c.show_code(false);
            }
            // no jump to the field: with the arrow keys one only passes by
            None => c.show_code(true),
        });
        let c = v.clone();
        code.on_text_updated(move |_| {
            if let Some(hex) = parse_color(&c.code.get_value()).filter(|_| !c.filling.get()) {
                c.set_color(&hex);
            }
        });
        let c = v.clone();
        code.on_kill_focus(move |e| {
            e.skip(true);
            if parse_color(&c.code.get_value()).is_none() && !c.filling.get() {
                let Some(i) = c.slot() else { return };
                let old = app().project.borrow().filaments[i].color.clone();
                c.code.change_value(&old);
                bell();
                announce(&trf!(
                    "Das ist kein Farbcode. Ein Farbcode besteht aus # und sechs Zeichen von 0 bis 9 und A bis F. Es bleibt bei {}.",
                    "That is not a colour code. A colour code is # and six characters from 0 to 9 and A to F. The colour stays {}.",
                    old
                ));
            }
        });
        let c = v.clone();
        take.on_click(move |_| c.take_from_studio());
        Rc::new(v)
    }

    fn slot(&self) -> Option<usize> {
        let i = self.slots.get_selection()? as usize;
        (i < app().project.borrow().filaments.len()).then_some(i)
    }

    fn fill(&self, selected: Option<usize>) {
        self.filling.set(true);
        {
            let (p, store) = (app().project.borrow(), app().store.borrow());
            let mut models: Vec<String> = Vec::new();
            for x in &store.printers {
                if !models.contains(&x.model) {
                    models.push(x.model.clone());
                }
            }
            let now = store.printers.iter().find(|x| x.preset == p.printer);
            let model = now.map(|x| x.model.clone()).unwrap_or_default();
            set_items(&self.model, &models, models.iter().position(|m| *m == model));
            let nozzles: Vec<String> = store.printers.iter().filter(|x| x.model == model).map(|x| x.nozzle.clone()).collect();
            let shown: Vec<String> = nozzles.iter().map(|n| crate::engine::i18n::localize(n)).collect();
            let nozzle = now.and_then(|x| nozzles.iter().position(|n| *n == x.nozzle));
            set_items(&self.nozzle, &shown, nozzle);
            let plates = store.plate_types(&p.printer).0;
            let names: Vec<String> = match options::def("curr_bed_type") {
                Some(d) => plates.iter().map(|t| d.display(t)).collect(),
                None => plates.clone(),
            };
            set_items(&self.plate, &names, plates.iter().position(|t| *t == p.plate_type));
            self.names.borrow_mut().0 = models;
            set_list(&self.slots, &slot_labels(&p), selected);
        }
        self.filling.set(false);
        self.details();
    }

    fn details(&self) {
        self.filling.set(true);
        let names = {
            let (p, store) = (app().project.borrow(), app().store.borrow());
            store.compatible(PresetType::Filament, &p.printer)
        };
        let labels = preset_labels(PresetType::Filament, &names);
        let p = app().project.borrow();
        let slot = self.slots.get_selection().and_then(|i| p.filaments.get(i as usize));
        set_items(&self.preset, &labels, slot.and_then(|s| names.iter().position(|n| *n == s.preset)));
        if let Some(s) = slot {
            let known = COLORS.iter().position(|(.., h)| h.eq_ignore_ascii_case(&s.color));
            self.color.set_selection(known.unwrap_or(COLORS.len()) as u32);
            self.code.change_value(&s.color);
            // not while the code is being typed
            self.show_code(known.is_none() || self.code.has_focus());
        }
        self.names.borrow_mut().1 = names;
        self.remove.enable(p.filaments.len() > 1);
        self.add.enable(p.filaments.len() < MAX_FILAMENTS);
        self.filling.set(false);
    }

    fn show_code(&self, on: bool) {
        self.own_color.show(on);
        self.form.layout();
    }

    fn update_slot(&self, i: usize) {
        let line = slot_labels(&app().project.borrow())[i].clone();
        set_line(&self.slots, i, &line);
    }

    fn set_color(&self, hex: &str) {
        let Some(i) = self.slot() else { return };
        app().project.borrow_mut().filaments[i].color = hex.into();
        app().touch();
        let known = COLORS.iter().position(|(.., h)| *h == hex);
        self.color.set_selection(known.unwrap_or(COLORS.len()) as u32);
        self.update_slot(i);
    }

    fn choose_printer(&self, keep_model: bool) {
        let new = {
            let store = app().store.borrow();
            let names = self.names.borrow();
            let Some(model) = names.0.get(self.model.get_selection().unwrap_or(0) as usize) else { return };
            let mut list = store.printers.iter().filter(|x| x.model == *model);
            let found = if keep_model {
                list.nth(self.nozzle.get_selection().unwrap_or(0) as usize)
            } else {
                // 0.4 mm is what printers are delivered with
                list.clone().find(|x| x.nozzle == "0.4").or_else(|| list.next())
            };
            match found {
                Some(x) => x.preset.clone(),
                None => return,
            }
        };
        let notes = switch_printer(&new);
        self.fill(self.slots.get_selection().map(|i| i as usize));
        if !notes.is_empty() {
            announce(&notes.join(" "));
        }
    }

    fn add_slot(&self) {
        let n = {
            let mut p = app().project.borrow_mut();
            let mut slot = p.filaments.last().cloned().expect("there is always a filament");
            slot.changes.clear();
            // a colour that is not used yet, so the filaments can be told apart
            if let Some((.., hex)) = COLORS.iter().find(|(.., h)| !p.filaments.iter().any(|f| f.color == *h)) {
                slot.color = hex.to_string();
            }
            p.filaments.push(slot);
            p.filaments.len()
        };
        app().touch();
        self.fill(Some(n - 1));
        self.preset.set_focus();
        announce(&trf!("Filament {} hinzugefügt. Wähle Material und Farbe.", "Filament {} added. Choose material and colour.", n));
    }

    fn remove_slot(&self) {
        let Some(i) = self.slot() else { return };
        if app().project.borrow().filaments.len() < 2 {
            return;
        }
        let dropped = app().project.borrow_mut().remove_filament(i);
        app().touch();
        self.slots.set_focus();
        self.fill(Some(i));
        if dropped == 0 {
            announce(&trf!("Filament {} entfernt", "Filament {} removed", i + 1));
        } else {
            announce(&trf!(
                "Filament {} entfernt. Gelöschte Filamentwechsel darauf: {}.",
                "Filament {} removed. Deleted filament changes to it: {}.",
                i + 1,
                dropped
            ));
        }
    }

    fn take_from_studio(&self) {
        let found = studio::data_dir().and_then(|d| config::from_studio(&app().store.borrow(), &d));
        let Some(new) = found else {
            let text = tr(
                "In Bambu Studio ist kein Drucker ausgewählt. Wähle den Drucker in der Liste aus.",
                "No printer is selected in Bambu Studio. Choose the printer from the list.",
            );
            return message(&app().frame(), tr("Nichts zu übernehmen", "Nothing to use"), text);
        };
        {
            let mut p = app().project.borrow_mut();
            let n = new.filaments.len();
            p.printer = new.printer;
            p.process = new.process;
            p.plate_type = new.plate_type;
            p.filaments = new.filaments;
            p.machine_changes.clear();
            p.process_changes.clear();
            for o in &mut p.objects {
                if o.filament > n {
                    o.filament = 1;
                }
            }
        }
        app().touch();
        self.fill(None);
        let p = app().project.borrow();
        announce(&trf!(
            "Übernommen: {}, {}, Filamente: {}",
            "Now used: {}, {}, filaments: {}",
            p.printer,
            short_name(&p.process),
            p.filaments.len()
        ));
    }
}

impl Page for PrinterPage {
    fn show(&self) {
        self.fill(self.slots.get_selection().map(|i| i as usize));
    }
}

/// Changes the printer and everything that depends on it. Returns what was replaced.
pub fn switch_printer(preset: &str) -> Vec<String> {
    let (mut p, store) = (app().project.borrow_mut(), app().store.borrow());
    if p.printer == preset {
        return Vec::new();
    }
    let center = |name: &str| store.printable_space(name).map(|s| [s[0] / 2.0, s[1] / 2.0]);
    let (old, new) = (center(&p.printer), center(preset));
    p.printer = preset.into();
    p.machine_changes.clear();
    if let (Some(old), Some(new)) = (old, new) {
        for o in p.objects.iter_mut().filter(|o| o.position[..2] == old) {
            (o.position[0], o.position[1]) = (new[0], new[1]);
        }
    }
    app().touch();
    job::repair_selection(&mut p, &store)
}
