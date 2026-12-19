//! Building blocks for all pages and dialogs.
//!
//! Every input is created through [`Form`], which demands a label. The label is shown as
//! text directly before the control (Windows derives the name from it) and is also set as
//! accessibility label, so a screen reader always has something to say.

use super::{announce, pop_status, push_status};
use crate::engine::i18n::{num, parse_num, tr};
use crate::engine::studio::Problem;
use crate::platform;
use crate::trf;
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};
use wxdragon::prelude::*;

const GAP: i32 = 6;
/// Space above each control with its label, and around a whole page, so that the blocks of a
/// page stand apart instead of running into each other and into the edge of the window.
const BLOCK: i32 = 10;
const MARGIN: i32 = 12;
/// wxALIGN_BOTTOM, which wxdragon leaves out. Lines buttons up with the fields next to them.
const ALIGN_BOTTOM: SizerFlag = SizerFlag::from_bits_retain(0x400);

/// `&` marks shortcut letters in Windows, so it has to be doubled.
fn esc(label: &str) -> String {
    label.replace('&', "&&")
}

#[derive(Clone, Copy)]
pub struct Form {
    pub panel: Panel,
    pub sizer: BoxSizer,
    horizontal: bool,
}

impl Form {
    pub fn new(parent: &dyn WxWidget) -> Self {
        let form = Self::bare(parent);
        let outer = BoxSizer::builder(Orientation::Vertical).build();
        outer.add_sizer(&form.sizer, 1, SizerFlag::Expand | SizerFlag::All, MARGIN);
        form.panel.set_sizer(outer, true);
        form
    }

    fn bare(parent: &dyn WxWidget) -> Self {
        let panel = Panel::builder(parent).build();
        let sizer = BoxSizer::builder(Orientation::Vertical).build();
        Self { panel, sizer, horizontal: false }
    }

    /// Controls that are shown and hidden together, with their labels. Use it for everything
    /// that is of no use at the moment, so that nobody has to walk past it.
    pub fn group(&self, grow: bool) -> Form {
        let g = Self::bare(&self.panel);
        g.panel.set_sizer(g.sizer, true);
        let place = if self.horizontal { ALIGN_BOTTOM } else { SizerFlag::Expand };
        self.sizer.add(&g.panel, i32::from(grow || self.horizontal), place, 0);
        g
    }

    /// Shows or hides a group. `layout` has to be called on the page afterwards.
    pub fn show(&self, on: bool) {
        self.panel.show(on);
    }

    /// Closes the gaps after controls were shown or hidden.
    pub fn layout(&self) {
        self.panel.layout();
    }

    /// Controls added to the returned form stand next to each other.
    pub fn row(&self) -> Form {
        let sizer = BoxSizer::builder(Orientation::Horizontal).build();
        self.sizer.add_sizer(&sizer, 0, SizerFlag::Expand, 0);
        Form { panel: self.panel, sizer, horizontal: true }
    }

    fn add<W: WxWidget>(&self, label: Option<StaticText>, w: &W, grow: bool) {
        let side = SizerFlag::Left | SizerFlag::Right | SizerFlag::Expand;
        // no spacers here: they would stay behind as gaps when the control is hidden
        let column = BoxSizer::builder(Orientation::Vertical).build();
        if let Some(l) = label {
            column.add(&l, 0, side | SizerFlag::Top, BLOCK);
            column.add(w, i32::from(grow), side, GAP);
        } else {
            column.add(w, i32::from(grow), side | SizerFlag::Top, BLOCK);
        }
        let place = if self.horizontal { ALIGN_BOTTOM } else { SizerFlag::Expand };
        self.sizer.add_sizer(&column, i32::from(grow || self.horizontal), place, 0);
    }

    pub fn label(&self, text: &str) -> StaticText {
        StaticText::builder(&self.panel).with_label(&esc(text)).build()
    }

    /// A heading that splits a page into parts the eye can find. Only for looking at: every
    /// control below still has its own full name for screen readers.
    pub fn heading(&self, text: &str) -> StaticText {
        let t = self.label(text);
        if let Some(mut font) = t.get_font() {
            font.make_bold();
            font.set_point_size(font.get_point_size() + 1);
            t.set_font(&font);
        }
        let side = SizerFlag::Left | SizerFlag::Right | SizerFlag::Top | SizerFlag::Expand;
        self.sizer.add(&t, 0, side, GAP * 2);
        t
    }

    /// Plain text that is not needed for operating the page.
    pub fn note(&self, text: &str) -> StaticText {
        let t = self.label(text);
        self.add(None, &t, false);
        t
    }

    pub fn text(&self, label: &str, value: &str) -> TextCtrl {
        let l = self.label(label);
        let w = TextCtrl::builder(&self.panel).with_value(value).build();
        w.set_accessibility_label(label);
        self.add(Some(l), &w, false);
        w
    }

    /// A text field whose label changes later. A single line reports the Enter key.
    pub fn text_with_label(&self, label: &str, multiline: bool) -> (StaticText, TextCtrl) {
        let l = self.label(label);
        let style = if multiline { TextCtrlStyle::MultiLine | TextCtrlStyle::DontWrap } else { TextCtrlStyle::ProcessEnter };
        let mut b = TextCtrl::builder(&self.panel).with_style(style);
        if multiline {
            b = b.with_size(Size::new(-1, 90));
        }
        let w = b.build();
        w.set_accessibility_label(label);
        self.add(Some(l), &w, false);
        (l, w)
    }

    /// Text to read: reachable with Tab and readable line by line with the arrow keys.
    pub fn reading(&self, label: &str, height: i32, grow: bool) -> TextCtrl {
        let l = self.label(label);
        let w = TextCtrl::builder(&self.panel)
            .with_style(TextCtrlStyle::MultiLine | TextCtrlStyle::ReadOnly | TextCtrlStyle::WordWrap)
            .with_size(Size::new(-1, height))
            .build();
        w.set_accessibility_label(label);
        w.enable_focus_from_keyboard();
        self.add(Some(l), &w, grow);
        w
    }

    pub fn choice(&self, label: &str, items: &[String], selected: Option<usize>) -> Choice {
        self.choice_with_label(label, items, selected).1
    }

    pub fn choice_with_label(&self, label: &str, items: &[String], selected: Option<usize>) -> (StaticText, Choice) {
        let l = self.label(label);
        let w = Choice::builder(&self.panel).with_choices(items.to_vec()).build();
        w.set_accessibility_label(label);
        if let Some(i) = selected {
            w.set_selection(i as u32);
        }
        self.add(Some(l), &w, false);
        (l, w)
    }

    pub fn list(&self, label: &str, height: i32, grow: bool) -> ListBox {
        self.list_with_label(label, height, grow).1
    }

    /// A list whose label changes later.
    pub fn list_with_label(&self, label: &str, height: i32, grow: bool) -> (StaticText, ListBox) {
        let l = self.label(label);
        let w = ListBox::builder(&self.panel).with_size(Size::new(-1, height)).build();
        w.set_accessibility_label(label);
        self.add(Some(l), &w, grow);
        (l, w)
    }

    pub fn check(&self, label: &str, value: bool) -> CheckBox {
        let w = CheckBox::builder(&self.panel).with_label(&esc(label)).with_value(value).build();
        self.add(None, &w, false);
        w
    }

    /// A field for a number. Wrong input is explained and undone when the field is left.
    pub fn number(&self, label: &str, value: f64, range: (f64, f64), digits: usize) -> Number {
        let n = Number {
            ctrl: self.text(label, &num(value, digits)),
            label: label.into(),
            range,
            digits,
            value: Rc::new(Cell::new(value)),
            filling: Default::default(),
            undone: Default::default(),
        };
        let c = n.clone();
        n.ctrl.on_kill_focus(move |e| {
            e.skip(true);
            if let Err(why) = c.read() {
                let old = num(c.value.get(), c.digits);
                c.set(c.value.get());
                *c.undone.borrow_mut() = Some((Instant::now(), why.clone()));
                bell();
                announce(&trf!("{}: {} Es bleibt bei {}.", "{}: {} The value stays {}.", c.label, why, old));
            }
        });
        n
    }

    /// Tabs inside a dialog.
    pub fn notebook(&self, label: &str) -> Notebook {
        let w = Notebook::builder(&self.panel).build();
        w.set_accessibility_label(label);
        focus_tabs_on_change(&w);
        self.sizer.add(&w, 1, SizerFlag::Expand | SizerFlag::All, GAP);
        w
    }

    pub fn button(&self, label: &str) -> Button {
        self.button_id(label, ID_ANY as Id)
    }

    pub fn button_id(&self, label: &str, id: Id) -> Button {
        let w = Button::builder(&self.panel).with_label(&esc(label)).with_id(id).build();
        let side = SizerFlag::Left | SizerFlag::Right | SizerFlag::Top;
        self.sizer.add(&w, 0, if self.horizontal { side | ALIGN_BOTTOM } else { side }, GAP);
        w
    }
}

#[derive(Clone)]
pub struct Number {
    pub ctrl: TextCtrl,
    label: String,
    range: (f64, f64),
    digits: usize,
    /// The last valid value.
    value: Rc<Cell<f64>>,
    filling: Rc<Cell<bool>>,
    /// When and why wrong input was replaced.
    undone: Rc<RefCell<Option<(Instant, String)>>>,
}

impl Number {
    pub fn set(&self, v: f64) {
        self.value.set(v);
        self.filling.set(true);
        self.ctrl.change_value(&num(v, self.digits));
        self.filling.set(false);
    }

    fn read(&self) -> Result<f64, String> {
        let text = self.ctrl.get_value();
        let v = parse_num(&text).ok_or_else(|| trf!("„{}“ ist keine Zahl.", "“{}” is not a number.", text.trim()))?;
        if self.digits == 0 && v.fract() != 0.0 {
            return Err(tr("Hier ist nur eine ganze Zahl erlaubt.", "Only a whole number is allowed here.").into());
        }
        let (min, max) = self.range;
        if v < min || v > max {
            return Err(trf!("Erlaubt ist {} bis {}.", "Allowed is {} to {}.", num(min, 2), num(max, 2)));
        }
        Ok(v)
    }

    /// Called for every valid value while typing.
    pub fn on_change(&self, f: impl Fn(f64) + 'static) {
        let c = self.clone();
        self.ctrl.on_text_updated(move |_| {
            if !c.filling.get()
                && let Ok(v) = c.read()
                && v != c.value.get()
            {
                c.value.set(v);
                f(v);
            }
        });
    }

    /// For the OK button of a dialog: explains a wrong value and goes to the field.
    pub fn check(&self) -> bool {
        // a click on OK leaves the field first, which already replaced the wrong input
        let just_now = self.undone.take().filter(|(t, _)| t.elapsed() < Duration::from_millis(400));
        let Some(why) = self.read().err().or(just_now.map(|(_, why)| why)) else { return true };
        error(&self.ctrl, &Problem::new(&self.label, why));
        self.ctrl.set_focus();
        self.ctrl.select_all();
        false
    }
}

/// Changes a label together with the name a screen reader uses.
pub fn relabel(label: &StaticText, w: &impl WxWidget, text: &str) {
    label.set_label(&esc(text));
    w.set_accessibility_label(text);
}

pub fn set_items(c: &Choice, items: &[String], selected: Option<usize>) {
    c.freeze();
    c.clear();
    for i in items {
        c.append(i);
    }
    if let Some(i) = selected {
        c.set_selection(i as u32);
    }
    c.thaw();
}

/// Changes a list without a screen reader speaking its entries while the focus is elsewhere.
/// Windows reports the focus for every entry that gets selected, even in a list that does not
/// have it. NVDA believes that while the focus is on the tabs, because they contain the list.
/// Hidden lists report nothing.
fn quietly(l: &ListBox, change: impl FnOnce()) {
    let hide = cfg!(windows) && l.is_shown() && !l.has_focus();
    if hide {
        l.show(false);
    }
    change();
    if hide {
        l.show(true);
    }
}

/// Replaces the entries of a list and keeps the selection close to where it was.
pub fn set_list(l: &ListBox, items: &[String], selected: Option<usize>) {
    quietly(l, || {
        l.freeze();
        l.set_items(&items.iter().map(String::as_str).collect::<Vec<_>>());
        if !items.is_empty() {
            l.set_selection(selected.unwrap_or(0).min(items.len() - 1) as u32, true);
        }
        l.thaw();
    });
}

/// Replaces the text of the selected entry.
pub fn set_line(l: &ListBox, i: usize, text: &str) {
    quietly(l, || {
        l.set_string(i as u32, text);
        l.set_selection(i as u32, true);
    });
}

/// Puts the focus on the tabs when another one is chosen, so that its name is spoken. If the
/// focus was inside a page, wxWidgets would give it to the first control of the new page.
pub fn focus_tabs_on_change(book: &Notebook) {
    let b = *book;
    book.on_page_changing(move |e| {
        if !b.has_focus() {
            if let Some(i) = e.get_selection() {
                platform::mark_tab(&b, i);
            }
            b.set_focus();
        }
        e.base.skip(true);
    });
}

/// A dialog with a form and the buttons OK and Cancel (or just Close). `build` fills the
/// form and returns a check that runs on OK. Returns true for OK.
pub fn dialog(
    parent: &dyn WxWidget,
    title: &str,
    size: (i32, i32),
    cancel: bool,
    build: impl FnOnce(&Form, Dialog) -> Box<dyn Fn() -> bool>,
) -> bool {
    let buttons = if cancel { (tr("OK", "OK"), Some(tr("Abbrechen", "Cancel"))) } else { (tr("Schließen", "Close"), None) };
    dialog_with(parent, title, size, buttons, build)
}

/// Like `dialog`, with own labels for the buttons: the first one accepts, the second one cancels.
pub fn dialog_with(
    parent: &dyn WxWidget,
    title: &str,
    size: (i32, i32),
    (ok_label, cancel_label): (&str, Option<&str>),
    build: impl FnOnce(&Form, Dialog) -> Box<dyn Fn() -> bool>,
) -> bool {
    let cancel = cancel_label.is_some();
    let d = Dialog::builder(parent, title)
        .with_style(DialogStyle::DefaultDialogStyle | DialogStyle::ResizeBorder)
        .with_size(size.0, size.1)
        .build();
    let form = Form::new(&d);
    let outer = BoxSizer::builder(Orientation::Vertical).build();
    outer.add(&form.panel, 1, SizerFlag::Expand, 0);
    let line = form.label(" ");
    push_status(line);
    let accept = build(&form, d);
    let row = form.row();
    let ok = row.button_id(ok_label, ID_OK);
    if let Some(label) = cancel_label {
        row.button_id(label, ID_CANCEL);
        d.set_escape_id(ID_CANCEL);
    } else {
        d.set_escape_id(ID_OK);
    }
    if cancel {
        ok.set_default();
    }
    ok.on_click(move |e| {
        // wrong input keeps the dialog open
        e.event.skip(accept());
    });
    form.sizer.add(&line, 0, SizerFlag::Expand | SizerFlag::All, GAP);
    d.set_sizer(outer, true);
    d.centre();
    let r = d.show_modal() == ID_OK;
    pop_status();
    d.destroy();
    r
}

pub fn message(parent: &dyn WxWidget, title: &str, text: &str) {
    MessageDialog::builder(parent, text, title)
        .with_style(MessageDialogStyle::OK | MessageDialogStyle::IconInformation)
        .build()
        .show_modal();
}

pub fn error(parent: &dyn WxWidget, p: &Problem) {
    MessageDialog::builder(parent, &p.text, &p.title)
        .with_style(MessageDialogStyle::OK | MessageDialogStyle::IconError)
        .build()
        .show_modal();
}

/// Some(true) yes, Some(false) no, None cancel
pub fn ask(parent: &dyn WxWidget, title: &str, text: &str, yes: &str, no: &str) -> Option<bool> {
    let d = MessageDialog::builder(parent, text, title)
        .with_style(MessageDialogStyle::YesNo | MessageDialogStyle::Cancel | MessageDialogStyle::IconQuestion)
        .build();
    d.set_yes_no_labels(yes, no);
    // sets the label of Cancel here as well; otherwise it stays English
    d.set_ok_cancel_labels(tr("OK", "OK"), tr("Abbrechen", "Cancel"));
    match d.show_modal() {
        ID_YES => Some(true),
        ID_NO => Some(false),
        _ => None,
    }
}

pub fn open_files(parent: &dyn WxWidget, title: &str, wildcard: &str, multiple: bool) -> Vec<PathBuf> {
    let mut style = FileDialogStyle::Open | FileDialogStyle::FileMustExist;
    if multiple {
        style |= FileDialogStyle::Multiple;
    }
    let d = FileDialog::builder(parent).with_message(title).with_wildcard(wildcard).with_style(style).build();
    if d.show_modal() != ID_OK {
        return Vec::new();
    }
    if multiple { d.get_paths().into_iter().map(Into::into).collect() } else { d.get_path().map(Into::into).into_iter().collect() }
}

pub fn save_file(parent: &dyn WxWidget, title: &str, wildcard: &str, dir: &Path, name: &str) -> Option<PathBuf> {
    let d = FileDialog::builder(parent)
        .with_message(title)
        .with_default_dir(&dir.to_string_lossy())
        .with_default_file(name)
        .with_wildcard(wildcard)
        .with_style(FileDialogStyle::Save | FileDialogStyle::OverwritePrompt)
        .build();
    (d.show_modal() == ID_OK).then(|| d.get_path().map(Into::into)).flatten()
}

pub fn choose_dir(parent: &dyn WxWidget, title: &str, dir: &Path) -> Option<PathBuf> {
    let d = DirDialog::builder(parent, title, &dir.to_string_lossy()).build();
    (d.show_modal() == ID_OK).then(|| d.get_path().map(Into::into)).flatten()
}

/// Opens a file, folder or URL with the platform's default handler.
pub fn shell_open(target: &str, args: &str) -> bool {
    platform::shell_open(target, args)
}
