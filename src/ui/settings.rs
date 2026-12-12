//! The editor for slicer settings: a list of all settings with their values, and one
//! field for the selected one. Used for the print, filament and printer profile and for
//! the settings of single models and height ranges.

use super::widgets::{Form, relabel, set_items, set_line, set_list};
use super::{announce, app};
use crate::engine::i18n::tr;
use crate::engine::options::{self, Kind, NIL, OptionDef, Page, TABLE, elements};
use crate::engine::presets::{PresetType, Values};
use crate::trf;
use serde_json::Value;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use wxdragon::prelude::*;

/// Whose settings are edited.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Target {
    Process,
    Machine,
    Filament(usize),
    Object(usize),
    Range(usize, usize),
}

impl Target {
    fn pages(self) -> &'static [Page] {
        match self {
            Self::Machine => &TABLE.layout.machine,
            Self::Filament(_) => &TABLE.layout.filament,
            _ => &TABLE.layout.process,
        }
    }

    fn allows(self, key: &str, d: &OptionDef) -> bool {
        match self {
            Self::Object(_) => d.scope.is_some(),
            Self::Range(..) => d.scope.as_deref() == Some("region") || key == "layer_height",
            _ => true,
        }
    }

    /// The values that apply without the changes made here.
    fn base(self) -> Values {
        let (p, store) = (app().project.borrow(), app().store.borrow());
        let get = |ty, name: &str| store.flatten(ty, name, &p.printer).map(|v| (*v).clone()).unwrap_or_default();
        match self {
            Self::Process => get(PresetType::Process, &p.process),
            Self::Machine => get(PresetType::Machine, &p.printer),
            Self::Filament(i) => p.filaments.get(i).map(|f| get(PresetType::Filament, &f.preset)).unwrap_or_default(),
            Self::Object(i) | Self::Range(i, _) => {
                let mut v = get(PresetType::Process, &p.process);
                v.extend(p.process_changes.clone());
                if let (Self::Range(..), Some(o)) = (self, p.objects.get(i)) {
                    v.extend(o.changes.clone());
                }
                v
            }
        }
    }

    fn with_changes<R>(self, f: impl FnOnce(&mut Values) -> R) -> Option<R> {
        let mut p = app().project.borrow_mut();
        let v = match self {
            Self::Process => &mut p.process_changes,
            Self::Machine => &mut p.machine_changes,
            Self::Filament(i) => &mut p.filaments.get_mut(i)?.changes,
            Self::Object(i) => &mut p.objects.get_mut(i)?.changes,
            Self::Range(i, r) => &mut p.objects.get_mut(i)?.ranges.get_mut(r)?.changes,
        };
        Some(f(v))
    }
}

struct Row {
    key: &'static str,
    element: usize,
    page: usize,
    group: usize,
}

struct State {
    target: Target,
    base: Values,
    changes: Values,
    rows: Vec<Row>,
    /// How often a label occurs, to tell "Type" and "Type" apart.
    labels: HashMap<&'static str, u32>,
}

impl State {
    fn values(&self, key: &str) -> Vec<String> {
        let v = self.changes.get(key).or_else(|| self.base.get(key));
        let v = v.map(elements).filter(|v| !v.is_empty());
        v.unwrap_or_else(|| options::def(key).map(|d| elements(&d.fallback())).unwrap_or_default())
    }

    fn raw(&self, row: &Row) -> String {
        self.values(row.key).get(row.element).cloned().unwrap_or_default()
    }

    fn label(&self, row: &Row, d: &'static OptionDef) -> String {
        let name = name(d);
        let mut s = name.trim().to_string();
        if self.labels.get(name).copied().unwrap_or(0) > 1 {
            let page = &self.target.pages()[row.page];
            s = format!("{}, {s}", page.groups[row.group].title.get());
        }
        let n = self.values(row.key).len();
        if n > 1 {
            s.push_str(&trf!(", Wert {} von {}", ", value {} of {}", row.element + 1, n));
        }
        s
    }

    fn line(&self, row: &Row) -> String {
        let Some(d) = options::def(row.key) else { return String::new() };
        let mut s = format!("{}: {}", self.label(row, d), d.display(&self.raw(row)));
        if self.changes.contains_key(row.key) {
            s.push_str(tr(" (geändert)", " (changed)"));
        }
        s
    }
}

fn name(d: &'static OptionDef) -> &'static str {
    d.full_label.as_ref().unwrap_or(&d.label).get()
}

/// "0.20" and "0.2" are the same value.
fn same(a: &str, b: &str) -> bool {
    let n = |s: &str| (s.trim_end_matches('%').parse::<f64>().ok(), s.ends_with('%'));
    a == b || (n(a).0.is_some() && n(a) == n(b))
}

#[derive(Clone)]
pub struct SettingsView {
    form: Form,
    search: TextCtrl,
    page: Choice,
    level: Choice,
    changed_only: CheckBox,
    list: ListBox,
    edit_label: StaticText,
    edit: TextCtrl,
    multi_label: StaticText,
    multi: TextCtrl,
    choice_label: StaticText,
    choice: Choice,
    check: CheckBox,
    help: TextCtrl,
    reset: Button,
    reset_all: Button,
    /// The last row, for buttons of the page around this view.
    pub buttons: Form,
    state: Rc<RefCell<State>>,
    /// Set while the program itself fills the fields.
    filling: Rc<Cell<bool>>,
    on_change: Rc<dyn Fn()>,
}

const LEVELS: [u8; 3] = [0, 1, 3];

impl SettingsView {
    pub fn new(form: &Form, target: Target, on_change: Rc<dyn Fn()>) -> Self {
        let mut labels = HashMap::new();
        for k in target.pages().iter().flat_map(|p| &p.groups).flat_map(|g| &g.keys) {
            if let Some(d) = options::def(k) {
                *labels.entry(name(d)).or_default() += 1;
            }
        }
        let top = form.row();
        let search = top.text(tr("Einstellung suchen", "Search setting"), "");
        let mut areas = vec![tr("Alle Bereiche", "All areas").to_string()];
        areas.extend(target.pages().iter().map(|p| p.title.get().to_string()));
        let page = top.choice(tr("Bereich", "Area"), &areas, Some(1));
        let levels = [tr("Einfach", "Simple"), tr("Erweitert", "Advanced"), tr("Alles", "Everything")].map(String::from);
        let level_now = LEVELS.iter().position(|l| *l == app().config.borrow().level);
        let level = top.choice(tr("Umfang", "Detail level"), &levels, level_now.or(Some(0)));
        let changed_only = top.check(tr("Nur geänderte zeigen", "Show only changed"), false);
        let list = form.list(tr("Einstellungen", "Settings"), 160, true);
        let (edit_label, edit) = form.text_with_label(tr("Wert", "Value"), false);
        let (multi_label, multi) = form.text_with_label(tr("Wert", "Value"), true);
        let (choice_label, choice) = form.choice_with_label(tr("Wert", "Value"), &[], None);
        let check = form.check(tr("Wert", "Value"), false);
        let help = form.reading(tr("Beschreibung der Einstellung", "Description of the setting"), 80, false);
        let buttons = form.row();
        let reset = buttons.button(tr("Auf Profilwert zurücksetzen", "Reset to profile value"));
        let reset_all = buttons.button(tr("Alle Änderungen zurücksetzen", "Reset all changes"));

        let state = State { target, base: Values::new(), changes: Values::new(), rows: Vec::new(), labels };
        let v = Self {
            form: *form,
            search,
            page,
            level,
            changed_only,
            list,
            edit_label,
            edit,
            multi_label,
            multi,
            choice_label,
            choice,
            check,
            help,
            reset,
            reset_all,
            buttons,
            state: Rc::new(RefCell::new(state)),
            filling: Default::default(),
            on_change,
        };
        let c = v.clone();
        v.search.on_text_updated(move |_| c.refresh());
        let c = v.clone();
        v.page.on_selection_changed(move |_| c.refresh());
        let c = v.clone();
        v.level.on_selection_changed(move |_| {
            let l = LEVELS[c.level.get_selection().unwrap_or(0) as usize];
            app().config.borrow_mut().level = l;
            c.refresh();
        });
        let c = v.clone();
        v.changed_only.on_toggled(move |_| c.refresh());
        let c = v.clone();
        v.list.on_selection_changed(move |_| c.show_editor());
        // Windows keeps Enter from lists, so it has to be caught before
        let c = v.clone();
        v.list.on_char_hook(move |e| {
            if let WindowEventData::Keyboard(k) = &e
                && matches!(k.get_key_code(), Some(WXK_RETURN | WXK_F2))
            {
                c.focus_editor();
                return;
            }
            e.skip(true);
        });
        for field in [v.edit, v.multi] {
            let c = v.clone();
            field.on_text_updated(move |_| {
                if !c.filling.get() {
                    c.take_text(&field, false);
                }
            });
            let c = v.clone();
            field.on_kill_focus(move |e| {
                e.skip(true);
                c.take_text(&field, true);
            });
        }
        // Enter goes from the list to the value and back again
        let c = v.clone();
        v.edit.on_enter_pressed(move |_| {
            c.take_text(&c.edit, true);
            c.list.set_focus();
        });
        let c = v.clone();
        v.choice.on_selection_changed(move |_| {
            let i = c.choice.get_selection().unwrap_or(0) as usize;
            if let Some((_, d)) = c.current()
                && let Some(raw) = choices(d).get(i)
            {
                c.store(&raw.0.clone(), true);
            }
        });
        let c = v.clone();
        v.check.on_toggled(move |_| c.store(if c.check.get_value() { "1" } else { "0" }, true));
        let c = v.clone();
        reset.on_click(move |_| c.reset());
        let c = v.clone();
        reset_all.on_click(move |_| c.reset_all());
        v
    }

    pub fn set_target(&self, t: Target) {
        self.state.borrow_mut().target = t;
        self.reload();
    }

    /// Reads profile and changes again, after either was replaced.
    pub fn reload(&self) {
        let t = self.state.borrow().target;
        let (base, changes) = (t.base(), t.with_changes(|c| c.clone()).unwrap_or_default());
        {
            let mut s = self.state.borrow_mut();
            s.base = base;
            s.changes = changes;
        }
        let level = app().config.borrow().level;
        self.level.set_selection(LEVELS.iter().position(|l| *l == level).unwrap_or(0) as u32);
        self.refresh();
    }

    fn current(&self) -> Option<(usize, &'static OptionDef)> {
        let i = self.list.get_selection()? as usize;
        let d = options::def(self.state.borrow().rows.get(i)?.key)?;
        Some((i, d))
    }

    fn refresh(&self) {
        let words: Vec<String> = self.search.get_value().to_lowercase().split_whitespace().map(String::from).collect();
        let area = self.page.get_selection().unwrap_or(0) as usize;
        let changed_only = self.changed_only.get_value();
        let level = LEVELS[self.level.get_selection().unwrap_or(0) as usize];
        let old = self.current().map(|(i, _)| {
            let s = self.state.borrow();
            (s.rows[i].key, s.rows[i].element)
        });
        let mut rows = Vec::new();
        {
            let s = self.state.borrow();
            for (pi, p) in s.target.pages().iter().enumerate() {
                for (gi, g) in p.groups.iter().enumerate() {
                    for key in &g.keys {
                        let Some(d) = options::def(key).filter(|d| s.target.allows(key, d)) else { continue };
                        // searching looks everywhere: nobody knows in which area a setting is
                        let wanted = if !words.is_empty() {
                            let text = format!("{} {} {} {key}", name(d), g.title.get(), p.title.get()).to_lowercase();
                            words.iter().all(|w| text.contains(w))
                        } else if changed_only {
                            true
                        } else {
                            (area == 0 || area == pi + 1) && d.mode <= level
                        };
                        if wanted && (!changed_only || s.changes.contains_key(key)) {
                            rows.extend((0..s.values(key).len()).map(|element| Row { key, element, page: pi, group: gi }));
                        }
                    }
                }
            }
        }
        let keep = old.and_then(|(k, e)| rows.iter().position(|r| r.key == k && r.element == e));
        let lines: Vec<String> = {
            let mut s = self.state.borrow_mut();
            s.rows = rows;
            s.rows.iter().map(|r| s.line(r)).collect()
        };
        set_list(&self.list, &lines, keep);
        if !words.is_empty() {
            announce(&trf!("Gefundene Einstellungen: {}", "Settings found: {}", lines.len()));
        }
        self.show_editor();
    }

    fn show_editor(&self) {
        self.filling.set(true);
        let visible = |w: &dyn Fn(bool), on: bool| w(on);
        let mut kind = None;
        if let Some((i, d)) = self.current() {
            let s = self.state.borrow();
            let row = &s.rows[i];
            let raw = s.raw(row);
            let unit = match d.unit() {
                "" => String::new(),
                u => trf!(" in {}", " in {}", u),
            };
            let label = format!("{}{unit}", s.label(row, d));
            let k = editor_kind(d, row.key);
            match k {
                Editor::Check => {
                    self.check.set_label(&label.replace('&', "&&"));
                    self.check.set_value(raw == "1" || raw == "true");
                }
                Editor::Choice => {
                    relabel(&self.choice_label, &self.choice, &label);
                    let items = choices(d);
                    let sel = items.iter().position(|c| c.0 == raw);
                    set_items(&self.choice, &items.into_iter().map(|c| c.1).collect::<Vec<_>>(), sel);
                }
                Editor::Multi => {
                    relabel(&self.multi_label, &self.multi, &label);
                    self.multi.change_value(if raw == NIL { "" } else { &raw });
                }
                Editor::Line => {
                    relabel(&self.edit_label, &self.edit, &label);
                    self.edit.change_value(&typed(d, &raw));
                }
            }
            kind = Some(k);
            self.help.change_value(&describe(&s, row, d));
        } else {
            self.help.change_value(tr("Keine Einstellung gefunden.", "No setting found."));
        }
        visible(&|on| { self.edit_label.show(on); self.edit.show(on) }, kind == Some(Editor::Line));
        visible(&|on| { self.multi_label.show(on); self.multi.show(on) }, kind == Some(Editor::Multi));
        visible(&|on| { self.choice_label.show(on); self.choice.show(on) }, kind == Some(Editor::Choice));
        visible(&|on| self.check.show(on), kind == Some(Editor::Check));
        self.form.layout();
        self.filling.set(false);
        self.update_buttons();
    }

    /// There is only something to reset where something was changed.
    fn update_buttons(&self) {
        let (one, any) = {
            let s = self.state.borrow();
            let key = self.list.get_selection().and_then(|i| s.rows.get(i as usize)).map(|r| r.key);
            (key.is_some_and(|k| s.changes.contains_key(k)), !s.changes.is_empty())
        };
        // a disabled button would swallow the focus
        if (!one && self.reset.has_focus()) || (!any && self.reset_all.has_focus()) {
            self.list.set_focus();
        }
        self.reset.enable(one);
        self.reset_all.enable(any);
    }

    fn focus_editor(&self) {
        let Some((i, d)) = self.current() else { return };
        let key = self.state.borrow().rows[i].key;
        match editor_kind(d, key) {
            Editor::Check => self.check.set_focus(),
            Editor::Choice => self.choice.set_focus(),
            Editor::Multi => self.multi.set_focus(),
            Editor::Line => {
                self.edit.set_focus();
                self.edit.select_all();
            }
        }
    }

    /// While typing, valid values are taken over at once. On leaving the field, wrong ones
    /// are explained and replaced by the last valid value.
    fn take_text(&self, field: &TextCtrl, leaving: bool) {
        let Some((i, d)) = self.current() else { return };
        let (old, label) = {
            let s = self.state.borrow();
            (s.raw(&s.rows[i]), s.label(&s.rows[i], d))
        };
        let text = field.get_value();
        // some profiles hold values outside the limits; just passing by is no mistake
        if text.replace("\r\n", "\n") == typed(d, &old) {
            if leaving {
                self.update_line(i);
            }
            return;
        }
        match d.parse(&text) {
            Ok(v) if !same(&v, &old) => self.store(&v, leaving),
            Ok(_) if leaving => self.update_line(i),
            Err(e) if leaving => {
                self.filling.set(true);
                field.change_value(&typed(d, &old));
                self.filling.set(false);
                bell();
                announce(&trf!(
                    "{}: {} Es bleibt bei {}.",
                    "{}: {} The value stays {}.",
                    label,
                    e,
                    d.display(&old)
                ));
            }
            _ => {}
        }
    }

    fn update_line(&self, i: usize) {
        let s = self.state.borrow();
        let line = s.line(&s.rows[i]);
        if self.list.get_string(i as u32).as_deref() != Some(&line) {
            set_line(&self.list, i, &line);
        }
    }

    fn store(&self, raw: &str, redraw: bool) {
        if self.filling.get() {
            return;
        }
        let Some((i, d)) = self.current() else { return };
        {
            let mut s = self.state.borrow_mut();
            let (key, element) = (s.rows[i].key, s.rows[i].element);
            let mut values = s.values(key);
            values[element] = raw.to_string();
            let base = s.base.get(key).map(elements).unwrap_or_else(|| elements(&d.fallback()));
            let unchanged = base.len() == values.len() && base.iter().zip(&values).all(|(a, b)| same(a, b));
            let value = if d.is_vector() {
                Value::Array(values.into_iter().map(Value::String).collect())
            } else {
                Value::String(values.swap_remove(0))
            };
            if unchanged {
                s.changes.shift_remove(key);
            } else {
                s.changes.insert(key.into(), value);
            }
            let changes = s.changes.clone();
            s.target.with_changes(|c| *c = changes);
        }
        app().touch();
        if redraw {
            self.update_line(i);
        }
        self.update_buttons();
        (self.on_change)();
    }

    fn reset(&self) {
        let Some((i, d)) = self.current() else { return };
        {
            let mut s = self.state.borrow_mut();
            let key = s.rows[i].key;
            s.changes.shift_remove(key);
            let changes = s.changes.clone();
            s.target.with_changes(|c| *c = changes);
        }
        app().touch();
        self.refresh();
        let s = self.state.borrow();
        if let Some(r) = s.rows.get(i) {
            announce(&trf!("{} ist wieder {}", "{} is back to {}", s.label(r, d), d.display(&s.raw(r))));
        }
        (self.on_change)();
    }

    fn reset_all(&self) {
        let n = self.state.borrow().changes.len();
        if n == 0 {
            return;
        }
        let question = trf!("Alle geänderten Einstellungen zurücksetzen? Es betrifft: {}", "Reset all changed settings? This affects: {}", n);
        let title = tr("Alle Änderungen zurücksetzen", "Reset all changes");
        if super::widgets::ask(&self.form.panel, title, &question, tr("Zurücksetzen", "Reset"), tr("Behalten", "Keep"))
            != Some(true)
        {
            return;
        }
        let t = self.state.borrow().target;
        t.with_changes(|c| c.clear());
        app().touch();
        self.reload();
        announce(tr("Alle Änderungen sind zurückgesetzt.", "All changes have been reset."));
        (self.on_change)();
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Editor {
    Line,
    Multi,
    Choice,
    Check,
}

fn editor_kind(d: &OptionDef, key: &str) -> Editor {
    match d.kind() {
        Kind::Bool if !d.nullable => Editor::Check,
        Kind::Bool | Kind::Choice => Editor::Choice,
        Kind::Text if d.is_gcode(key) => Editor::Multi,
        _ => Editor::Line,
    }
}

/// (value, label) of everything that can be chosen
fn choices(d: &OptionDef) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if d.nullable {
        out.push((NIL.to_string(), d.display(NIL)));
    }
    if d.kind() == Kind::Bool {
        out.extend(["1", "0"].map(|v| (v.to_string(), d.display(v))));
    } else {
        out.extend(d.choices.iter().map(|c| (c.value.clone(), c.label().to_string())));
    }
    out
}

/// How a value appears in the text field.
fn typed(d: &OptionDef, raw: &str) -> String {
    match d.kind() {
        _ if raw == NIL => String::new(),
        Kind::Percent => crate::engine::i18n::localize(raw.trim_end_matches('%')),
        Kind::Int | Kind::Float | Kind::FloatOrPercent => crate::engine::i18n::localize(raw),
        _ => raw.to_string(),
    }
}

fn describe(s: &State, row: &Row, d: &OptionDef) -> String {
    let mut out = Vec::new();
    if let Some(t) = &d.tooltip {
        out.push(t.get().to_string());
    }
    let base = s.base.get(row.key).map(elements).unwrap_or_else(|| elements(&d.fallback()));
    if let Some(b) = base.get(row.element) {
        out.push(trf!("Profilwert: {}", "Profile value: {}", d.display(b)));
    }
    if matches!(d.kind(), Kind::Int | Kind::Float | Kind::Percent) {
        let n = |v: f64| crate::engine::i18n::num(v, 4);
        match (d.min, d.max) {
            (Some(a), Some(b)) => out.push(trf!("Erlaubt: {} bis {}", "Allowed: {} to {}", n(a), n(b))),
            (Some(a), None) => out.push(trf!("Erlaubt: ab {}", "Allowed: from {}", n(a))),
            (None, Some(b)) => out.push(trf!("Erlaubt: bis {}", "Allowed: up to {}", n(b))),
            _ => {}
        }
    }
    if d.kind() == Kind::FloatOrPercent {
        out.push(tr("Möglich ist eine Zahl oder ein Prozentwert.", "A number or a percentage is possible.").into());
    }
    if d.nullable {
        out.push(tr("Leer lassen, um den Wert des Druckers zu verwenden.", "Leave empty to use the printer value.").into());
    }
    let page = &s.target.pages()[row.page];
    let group = page.groups[row.group].title.get();
    let area = if group.is_empty() { page.title.get().to_string() } else { format!("{}, {group}", page.title.get()) };
    out.push(trf!("Bereich: {}. Interner Name: {}", "Area: {}. Internal name: {}", area, row.key));
    out.join("\n")
}
