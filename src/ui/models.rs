//! Tab "Models": adding files, copies, size, position, parts and settings per model.

use super::settings::{SettingsView, Target};
use super::widgets::*;
use super::{Page, announce, app};
use crate::engine::i18n::{num, tr};
use crate::engine::presets::Values;
use crate::engine::project::{HeightRange, MAX_PLATES, MODEL_TYPES, Object, PartKind};
use crate::engine::studio::{Problem, RunError, Studio};
use crate::engine::{config, job, mesh, threemf};
use crate::trf;
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::AtomicBool;
use std::time::{SystemTime, UNIX_EPOCH};
use wxdragon::prelude::*;

const MAX_COPIES: f64 = 999.0;

#[derive(Clone)]
pub struct ModelsPage {
    list: ListBox,
    add: Button,
    remove: Button,
    duplicate: Button,
    count: Number,
    plate: Choice,
    filament: Choice,
    place: Button,
    settings: Button,
    info: TextCtrl,
    filling: Rc<Cell<bool>>,
}

impl ModelsPage {
    pub fn new(form: &Form) -> Rc<dyn Page> {
        let list = form.list(tr("Modelle auf der Druckplatte", "Models on the build plate"), 180, true);
        let row = form.row();
        let add = row.button(tr("Modelle hinzufügen…", "Add models…"));
        let remove = row.button(tr("Modell entfernen", "Remove model"));
        let duplicate = row.button(tr("Modell duplizieren", "Duplicate model"));
        let row = form.row();
        let count = row.number(tr("Anzahl", "Copies"), 1.0, (1.0, MAX_COPIES), 0);
        let plate = row.choice(tr("Druckplatte Nummer", "Build plate number"), &[], None);
        let filament = row.choice(tr("Filament", "Filament"), &[], None);
        let row = form.row();
        let place = row.button(tr("Größe und Lage…", "Size and position…"));
        let settings = row.button(tr("Einstellungen nur für dieses Modell…", "Settings for this model only…"));
        let info = form.reading(tr("Angaben zum Modell", "Model details"), 110, false);
        let v = Self {
            list,
            add,
            remove,
            duplicate,
            count: count.clone(),
            plate,
            filament,
            place,
            settings,
            info,
            filling: Default::default(),
        };
        let c = v.clone();
        list.on_selection_changed(move |_| c.details());
        // Windows keeps Enter from lists, so it has to be caught before
        let c = v.clone();
        list.on_char_hook(move |e| {
            if let WindowEventData::Keyboard(k) = &e {
                match k.get_key_code() {
                    Some(WXK_DELETE | WXK_NUMPAD_DELETE) => return c.remove(),
                    Some(WXK_RETURN) if c.selected().is_some() => return c.place(),
                    _ => {}
                }
            }
            e.skip(true);
        });
        add.on_click(|_| add_dialog());
        let c = v.clone();
        remove.on_click(move |_| c.remove());
        let c = v.clone();
        duplicate.on_click(move |_| c.duplicate());
        let c = v.clone();
        count.on_change(move |n| c.edit(|o| o.count = n as u32));
        let c = v.clone();
        plate.on_selection_changed(move |_| {
            let n = c.plate.get_selection().unwrap_or(0) + 1;
            c.edit(|o| o.plate = n);
        });
        let c = v.clone();
        filament.on_selection_changed(move |_| {
            let n = c.filament.get_selection().unwrap_or(0) as usize + 1;
            c.edit(|o| o.filament = n);
        });
        let c = v.clone();
        place.on_click(move |_| c.place());
        let c = v.clone();
        settings.on_click(move |_| c.settings());
        Rc::new(v)
    }

    fn selected(&self) -> Option<usize> {
        let i = self.list.get_selection()? as usize;
        (i < app().project.borrow().objects.len()).then_some(i)
    }

    fn edit(&self, f: impl FnOnce(&mut Object)) {
        if self.filling.get() {
            return;
        }
        let Some(i) = self.selected() else { return };
        {
            let mut p = app().project.borrow_mut();
            f(&mut p.objects[i]);
        }
        app().touch();
        let line = app().project.borrow().objects[i].summary();
        self.list.set_string(i as u32, &line);
        self.list.set_selection(i as u32, true);
        self.info.change_value(&info_text(&app().project.borrow().objects[i]));
    }

    fn fill(&self, selected: Option<usize>) {
        let lines: Vec<String> = {
            let p = app().project.borrow();
            match &p.imported {
                Some(i) => vec![i.summary.clone()],
                None => p.objects.iter().map(Object::summary).collect(),
            }
        };
        set_list(&self.list, &lines, selected);
        self.details();
    }

    fn details(&self) {
        self.filling.set(true);
        let i = self.selected();
        let p = app().project.borrow();
        for b in [&self.duplicate, &self.place, &self.settings] {
            b.enable(i.is_some());
        }
        self.remove.enable(i.is_some() || p.imported.is_some());
        self.count.ctrl.enable(i.is_some());
        self.plate.enable(i.is_some());
        self.filament.enable(i.is_some());
        let text = match i.map(|i| &p.objects[i]) {
            Some(o) => {
                self.count.set(o.count as f64);
                let plates: Vec<String> = (1..=(p.plates() + 1).min(MAX_PLATES)).map(|n| n.to_string()).collect();
                set_items(&self.plate, &plates, Some(o.plate as usize - 1));
                set_items(&self.filament, &super::printer::slot_labels(&p), Some(o.filament - 1));
                info_text(o)
            }
            None => match &p.imported {
                Some(i) => format!(
                    "{}\n{}",
                    i.summary,
                    tr(
                        "Das Projekt wird so gedruckt, wie es gespeichert wurde. Platte und Einstellungen wählst du auf dem Reiter Slicen.",
                        "The project is printed the way it was saved. Choose plate and settings on the Slice tab."
                    )
                ),
                None => tr(
                    "Noch kein Modell geladen. Möglich sind STL, OBJ, 3MF und STEP.",
                    "No model loaded yet. STL, OBJ, 3MF and STEP are possible.",
                )
                .into(),
            },
        };
        self.info.change_value(&text);
        self.filling.set(false);
    }

    fn remove(&self) {
        let name = {
            let mut p = app().project.borrow_mut();
            match (p.imported.take(), self.selected_in(&p.objects)) {
                (Some(i), _) => i.path.file_name().unwrap_or_default().to_string_lossy().into_owned(),
                (None, Some(i)) => p.objects.remove(i).name,
                _ => return,
            }
        };
        app().touch();
        // the button is about to be disabled when nothing is left
        if app().project.borrow().objects.is_empty() {
            self.add.set_focus();
        }
        self.fill(self.list.get_selection().map(|i| i as usize));
        announce(&trf!("{} entfernt", "{} removed", name));
    }

    /// Like `selected`, for use while the project is borrowed.
    fn selected_in(&self, objects: &[Object]) -> Option<usize> {
        self.list.get_selection().map(|i| i as usize).filter(|i| *i < objects.len())
    }

    fn duplicate(&self) {
        let Some(i) = self.selected() else { return };
        let name = {
            let mut p = app().project.borrow_mut();
            let copy = p.objects[i].clone();
            let name = copy.name.clone();
            p.objects.insert(i + 1, copy);
            name
        };
        app().touch();
        self.fill(Some(i + 1));
        announce(&trf!("{} dupliziert", "{} duplicated", name));
    }

    fn place(&self) {
        let Some(i) = self.selected() else { return };
        let old = app().project.borrow().objects[i].clone();
        if let Some(new) = place_dialog(&old) {
            app().project.borrow_mut().objects[i] = new;
            app().touch();
            self.fill(Some(i));
        }
        self.list.set_focus();
    }

    fn settings(&self) {
        let Some(i) = self.selected() else { return };
        settings_dialog(i);
        self.fill(Some(i));
        self.list.set_focus();
    }
}

impl Page for ModelsPage {
    fn show(&self) {
        self.fill(self.list.get_selection().map(|i| i as usize));
    }
}

/// Details with the mistakes people usually see at a glance.
fn info_text(o: &Object) -> String {
    let mut s = o.info.describe();
    let size = o.size();
    if o.transform.scale != [100.0; 3] {
        s.push_str(&trf!(
            "\nGröße nach dem Skalieren: {} × {} × {} mm",
            "\nSize after scaling: {} × {} × {} mm",
            num(size[0], 2),
            num(size[1], 2),
            num(size[2], 2)
        ));
    }
    let (p, store) = (app().project.borrow(), app().store.borrow());
    if let Some(space) = store.printable_space(&p.printer) {
        let (mut a, mut b) = (size, space);
        a.sort_by(f64::total_cmp);
        b.sort_by(f64::total_cmp);
        if a.iter().zip(&b).any(|(m, s)| m > s) {
            s.push_str(&trf!(
                "\nAchtung: Das Modell ist größer als der Druckraum von {} × {} × {} mm.",
                "\nWarning: The model is larger than the printable space of {} × {} × {} mm.",
                num(space[0], 0),
                num(space[1], 0),
                num(space[2], 0)
            ));
        }
    }
    if size.iter().all(|v| *v < 2.0) {
        s.push_str(tr(
            "\nAchtung: Das Modell ist winzig. Vielleicht ist die Datei in Zoll oder Metern angelegt. Ändere die Größe unter „Größe und Lage“.",
            "\nWarning: The model is tiny. The file may use inches or metres. Change the size under “Size and position”.",
        ));
    }
    s
}

// --- adding files ---

pub fn add_dialog() {
    let all = MODEL_TYPES.map(|t| format!("*.{t}")).join(";");
    let filter = trf!("3D-Modelle ({})|{}|Alle Dateien|*.*", "3D models ({})|{}|All files|*.*", all, all);
    let files = open_files(&app().frame(), tr("Modelle hinzufügen", "Add models"), &filter, true);
    if !files.is_empty() {
        open(files);
    }
}

/// Opens models and projects, from the dialog, the command line or drag and drop.
pub fn open(files: Vec<PathBuf>) {
    let mut models = Vec::new();
    for f in files {
        let ext = f.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        if !f.is_file() {
            let text = trf!(
                "Diese Datei gibt es nicht:\n{}\n\nVielleicht wurde sie verschoben oder umbenannt, oder das Laufwerk ist nicht verbunden.",
                "This file does not exist:\n{}\n\nIt may have been moved or renamed, or the drive is not connected.",
                f.display()
            );
            error(&app().frame(), &Problem::new(tr("Die Datei wurde nicht gefunden", "The file was not found"), text));
        } else if ext == super::PROJECT_TYPE {
            app().open_project(&f);
        } else if !MODEL_TYPES.contains(&ext.as_str()) {
            let text = trf!(
                "{} ist kein 3D-Modell, das gelesen werden kann.\n\nMöglich sind STL, OBJ, 3MF und STEP.",
                "{} is not a 3D model that can be read.\n\nSTL, OBJ, 3MF and STEP are possible.",
                f.file_name().unwrap_or_default().to_string_lossy()
            );
            error(&app().frame(), &Problem::new(tr("Dieser Dateityp geht nicht", "This file type does not work"), text));
        } else if let Some(p) = (ext == "3mf").then(|| threemf::inspect(&f)).flatten() {
            let question = format!(
                "{}\n\n{}",
                p.summary,
                tr(
                    "Du kannst das Projekt unverändert mit seinen Einstellungen drucken, oder nur die Modelle daraus laden und selbst einstellen.",
                    "You can print the project unchanged with its settings, or load only its models and set everything yourself.",
                )
            );
            let title = tr("Bambu-Studio-Projekt", "Bambu Studio project");
            match ask(&app().frame(), title, &question, tr("Als Projekt öffnen", "Open as project"), tr("Nur Modelle laden", "Load models only")) {
                Some(true) => {
                    if !app().may_discard() {
                        continue;
                    }
                    let summary = p.summary.clone();
                    {
                        let mut now = app().project.borrow_mut();
                        now.objects.clear();
                        now.events.clear();
                        now.imported = Some(p);
                    }
                    *app().file.borrow_mut() = None;
                    app().dirty.set(false);
                    app().refresh();
                    announce(&summary);
                }
                Some(false) => models.push(f),
                None => {}
            }
        } else {
            models.push(f);
        }
    }
    if models.is_empty() {
        return;
    }
    let reads_itself = |f: &PathBuf| f.extension().is_some_and(|e| ["stl", "obj"].iter().any(|x| e.eq_ignore_ascii_case(x)));
    let studio = if models.iter().all(reads_itself) {
        None
    } else {
        match app().need_studio() {
            Some(s) => Some(s),
            None => return,
        }
    };
    let center = {
        let (p, store) = (app().project.borrow(), app().store.borrow());
        store.printable_space(&p.printer).map_or([128.0, 128.0], |s| [s[0] / 2.0, s[1] / 2.0])
    };
    announce(&trf!("Dateien werden geladen: {}", "Loading files: {}", models.len()));
    let work = move || {
        let one = |(i, f): (usize, &PathBuf)| load(f, studio.as_ref(), center, i as u32 + 1);
        models.iter().enumerate().map(one).collect::<Vec<_>>()
    };
    app().spawn(work, || {}, |result| {
        let (mut added, mut problems) = (Vec::new(), Vec::new());
        for r in result.unwrap_or_else(|| vec![Err(super::slicing::internal_problem())]) {
            match r {
                Ok(o) => added.extend(o),
                Err(p) => problems.push(p),
            }
        }
        if !added.is_empty() {
            let n = added.len();
            let text = if n == 1 { added[0].summary() } else { trf!("{} Modelle", "{} models", n) };
            {
                let mut p = app().project.borrow_mut();
                p.imported = None;
                // numbers given while loading must not join models that are already there
                let used = p.objects.iter().map(|o| o.group).max().unwrap_or(0);
                added.iter_mut().filter(|o| o.group > 0).for_each(|o| o.group += used);
                p.objects.extend(added);
            }
            app().touch();
            app().refresh();
            announce(&trf!("Hinzugefügt: {}", "Added: {}", text));
        }
        for p in problems {
            error(&app().frame(), &p);
        }
    });
}

/// `group`: for the bodies of a STEP file, which belong together. They keep their places,
/// and each of them can still get its own filament.
fn load(path: &Path, studio: Option<&Studio>, center: [f64; 2], group: u32) -> Result<Vec<Object>, Problem> {
    let problem = |e: String| Problem::new(tr("Das Modell kann nicht gelesen werden", "The model cannot be read"), e);
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    if ["stl", "obj"].contains(&ext.as_str()) {
        let m = mesh::load(path).map_err(problem)?;
        return Ok(vec![Object::new(path, m.info(), center)]);
    }
    let Some(studio) = studio else { return Ok(Vec::new()) };
    // kept, because saved projects refer to it
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let dir = config::dir().join("models").join(stamp.to_string());
    let files = job::to_stl(studio, path, &dir, false, &AtomicBool::new(false)).map_err(|e| match e {
        RunError::Failed(p) => p,
        RunError::Cancelled => problem(String::new()),
    })?;
    let many = files.len() > 1;
    files
        .into_iter()
        .enumerate()
        .map(|(i, f)| {
            let m = mesh::load(&f).map_err(problem)?;
            let mut o = Object::new(path, m.info(), center);
            if many {
                o.name = format!("{} {}", o.name, i + 1);
                if job::is_step(path) {
                    o.group = group;
                }
            }
            o.mesh = Some(f);
            Ok(o)
        })
        .collect()
}

// --- dialogs ---

fn place_dialog(old: &Object) -> Option<Object> {
    let edited = Rc::new(RefCell::new(old.clone()));
    let title = trf!("Größe und Lage: {}", "Size and position: {}", old.name);
    let state = edited.clone();
    let size = old.info.size;
    let grouped = old.group > 0;
    let ok = dialog(&app().frame(), &title, (640, if grouped { 440 } else { 400 }), true, move |form, _| {
        let o = state.borrow().clone();
        let axes = ["X", "Y", "Z"];
        let sides = [tr("Breite X", "Width X"), tr("Tiefe Y", "Depth Y"), tr("Höhe Z", "Height Z")];
        let row = form.row();
        let mm: Vec<Number> = (0..3)
            .map(|a| {
                let label = trf!("{} in mm", "{} in mm", sides[a]);
                row.number(&label, size[a] * o.transform.scale[a] / 100.0, (0.01, 10_000.0), 3)
            })
            .collect();
        let row = form.row();
        let percent: Vec<Number> = (0..3)
            .map(|a| {
                let label = trf!("Skalierung {} in Prozent", "Scale {} in percent", axes[a]);
                row.number(&label, o.transform.scale[a], (0.01, 100_000.0), 3)
            })
            .collect();
        let together = form.check(tr("Proportionen beibehalten", "Keep proportions"), true);
        let row = form.row();
        let rotate: Vec<Number> = (0..3)
            .map(|a| {
                let label = trf!("Drehung um {} in Grad", "Rotation around {} in degrees", axes[a]);
                row.number(&label, o.transform.rotate[a], (-360.0, 360.0), 3)
            })
            .collect();
        let row = form.row();
        for a in 0..3 {
            let c = row.check(&trf!("An {} spiegeln", "Mirror along {}", axes[a]), o.transform.mirror[a]);
            let s = state.clone();
            c.on_toggled(move |_| s.borrow_mut().transform.mirror[a] = c.get_value());
        }
        if !grouped {
            let auto = form.check(
                tr("Automatisch auf die beste Fläche drehen", "Turn to the best side automatically"),
                o.auto_orient,
            );
            let s = state.clone();
            auto.on_toggled(move |_| s.borrow_mut().auto_orient = auto.get_value());
        }
        let row = form.row();
        let position: Vec<Number> = (0..3)
            .map(|a| {
                let label = match a {
                    2 => tr("Abstand über der Platte in mm", "Distance above the plate in mm").to_string(),
                    _ => trf!("Mitte auf der Platte {} in mm", "Centre on the plate {} in mm", axes[a]),
                };
                row.number(&label, o.position[a], (0.0, 2000.0), 2)
            })
            .collect();
        form.note(tr(
            "Die Lage auf der Platte gilt nur, wenn „Modelle automatisch anordnen“ auf dem Reiter Slicen ausgeschaltet ist.",
            "The place on the plate only counts when “Arrange models automatically” on the Slice tab is off.",
        ));
        let mut all: Vec<Number> = Vec::new();
        if grouped {
            let row = form.row();
            for a in 0..3 {
                let label = trf!("Versatz in der Gruppe {} in mm", "Shift inside the group {} in mm", axes[a]);
                let f = row.number(&label, o.offset[a], (-2000.0, 2000.0), 2);
                let s = state.clone();
                f.on_change(move |v| s.borrow_mut().offset[a] = v);
                all.push(f);
            }
        }

        // the six size fields follow each other
        let apply = {
            let (s, mm, percent) = (state.clone(), mm.clone(), percent.clone());
            Rc::new(move |axis: usize, scale: f64, typed_mm: bool| {
                let mut s = s.borrow_mut();
                let factor = scale / s.transform.scale[axis];
                for a in 0..3 {
                    if a == axis {
                        s.transform.scale[a] = scale;
                    } else if together.get_value() {
                        s.transform.scale[a] *= factor;
                    } else {
                        continue;
                    }
                    if !(typed_mm && a == axis) {
                        mm[a].set(size[a] * s.transform.scale[a] / 100.0);
                    }
                    if typed_mm || a != axis {
                        percent[a].set(s.transform.scale[a]);
                    }
                }
            })
        };
        for a in 0..3 {
            let f = apply.clone();
            mm[a].on_change(move |v| {
                if size[a] > 0.0 {
                    f(a, v / size[a] * 100.0, true)
                }
            });
            let f = apply.clone();
            percent[a].on_change(move |v| f(a, v, false));
            let s = state.clone();
            rotate[a].on_change(move |v| s.borrow_mut().transform.rotate[a] = v);
            let s = state.clone();
            position[a].on_change(move |v| s.borrow_mut().position[a] = v);
        }
        mm[0].ctrl.set_focus();
        all.extend(mm.into_iter().chain(percent).chain(rotate).chain(position));
        Box::new(move || all.iter().all(Number::check))
    });
    ok.then(|| edited.borrow().clone())
}

/// Part kind, group, height ranges and slicer settings of one model. Applied at once.
fn settings_dialog(index: usize) {
    let name = app().project.borrow().objects[index].name.clone();
    let title = trf!("Einstellungen für {}", "Settings for {}", name);
    dialog(&app().frame(), &title, (820, 720), false, move |form, d| {
        let book = form.notebook(tr("Reiter der Modelleinstellungen", "Tabs of the model settings"));
        let values = Form::new(&book);
        let view = SettingsView::new(&values, Target::Object(index), Rc::new(|| {}));
        book.add_page(&values.panel, tr("Druckeinstellungen", "Print settings"), true, None);
        let parts = Form::new(&book);
        parts_page(&parts, index, d);
        book.add_page(&parts.panel, tr("Teil und Höhenbereiche", "Part and height ranges"), false, None);
        view.reload();
        book.set_focus();
        Box::new(|| true)
    });
}

fn parts_page(form: &Form, index: usize, d: Dialog) {
    let o = app().project.borrow().objects[index].clone();
    form.note(tr(
        "Teile mit derselben Gruppennummer werden zu einem Modell verbunden. So lassen sich zum Beispiel Löcher ausschneiden oder Stützen gezielt sperren.",
        "Parts with the same group number become one model. Use this to cut holes or to block supports in one place, for example.",
    ));
    let kinds = PartKind::ALL.map(|k| k.label().to_string());
    let kind = form.choice(tr("Art des Teils", "Kind of part"), &kinds, PartKind::ALL.iter().position(|k| *k == o.kind));
    kind.on_selection_changed(move |_| {
        let k = PartKind::ALL[kind.get_selection().unwrap_or(0) as usize];
        app().project.borrow_mut().objects[index].kind = k;
        app().touch();
    });
    let group = form.number(tr("Gruppennummer, 0 für keine Gruppe", "Group number, 0 for no group"), o.group as f64, (0.0, 99.0), 0);
    group.on_change(move |n| {
        app().project.borrow_mut().objects[index].group = n as u32;
        app().touch();
    });
    let list = form.list(tr("Höhenbereiche mit eigenen Einstellungen", "Height ranges with their own settings"), 120, true);
    let row = form.row();
    let add = row.button(tr("Höhenbereich hinzufügen…", "Add height range…"));
    let edit = row.button(tr("Einstellungen des Bereichs…", "Settings of the range…"));
    let remove = row.button(tr("Höhenbereich entfernen", "Remove height range"));
    let fill = move |selected: Option<usize>| {
        let lines: Vec<String> = app().project.borrow().objects[index].ranges.iter().map(range_line).collect();
        set_list(&list, &lines, selected);
        edit.enable(!lines.is_empty());
        remove.enable(!lines.is_empty());
    };
    fill(None);
    let current = move || list.get_selection().map(|i| i as usize);
    let edit_range = move |r: usize| {
        let range = app().project.borrow().objects[index].ranges[r].clone();
        let title = trf!("Einstellungen von {} bis {} mm", "Settings from {} to {} mm", num(range.from, 2), num(range.to, 2));
        dialog(&d, &title, (800, 680), false, move |form, _| {
            SettingsView::new(form, Target::Range(index, r), Rc::new(|| {})).reload();
            Box::new(|| true)
        });
        fill(Some(r));
        list.set_focus();
    };
    add.on_click(move |_| {
        if let Some(r) = range_dialog(&d, index) {
            let n = {
                let mut p = app().project.borrow_mut();
                let ranges = &mut p.objects[index].ranges;
                ranges.push(r.clone());
                ranges.sort_by(|a, b| a.from.total_cmp(&b.from));
                ranges.iter().position(|x| *x == r).unwrap_or(0)
            };
            app().touch();
            edit_range(n);
        }
    });
    edit.on_click(move |_| {
        if let Some(r) = current() {
            edit_range(r);
        }
    });
    remove.on_click(move |_| {
        let Some(r) = current() else { return };
        app().project.borrow_mut().objects[index].ranges.remove(r);
        app().touch();
        add.set_focus();
        fill(Some(r));
        announce(tr("Höhenbereich entfernt", "Height range removed"));
    });
}

fn range_line(r: &HeightRange) -> String {
    trf!(
        "{} bis {} mm, geänderte Einstellungen: {}",
        "{} to {} mm, changed settings: {}",
        num(r.from, 2),
        num(r.to, 2),
        r.changes.len()
    )
}

fn range_dialog(parent: &Dialog, index: usize) -> Option<HeightRange> {
    let (height, others) = {
        let p = app().project.borrow();
        let o = &p.objects[index];
        (o.size()[2], o.ranges.clone())
    };
    let start = others.iter().map(|r| r.to).fold(0.0, f64::max).min(height);
    let result = Rc::new(Cell::new((start, height)));
    let out = result.clone();
    let title = tr("Höhenbereich hinzufügen", "Add height range");
    let ok = dialog(parent, title, (460, 260), true, move |form, d| {
        let from = form.number(tr("Von Höhe in mm", "From height in mm"), start, (0.0, 2000.0), 2);
        let to = form.number(tr("Bis Höhe in mm", "To height in mm"), height, (0.0, 2000.0), 2);
        let (o1, o2) = (out.clone(), out.clone());
        from.on_change(move |v| o1.set((v, o1.get().1)));
        to.on_change(move |v| o2.set((o2.get().0, v)));
        from.ctrl.set_focus();
        Box::new(move || {
            if !from.check() || !to.check() {
                return false;
            }
            let (a, b) = out.get();
            let text = if a >= b {
                tr("Die obere Höhe muss größer sein als die untere.", "The upper height must be greater than the lower one.")
            } else if others.iter().any(|r| a < r.to && r.from < b) {
                tr("Der Bereich überschneidet sich mit einem vorhandenen.", "The range overlaps an existing one.")
            } else {
                return true;
            };
            error(&d, &Problem::new(title, text));
            to.ctrl.set_focus();
            false
        })
    });
    let (from, to) = result.get();
    ok.then(|| HeightRange { from, to, changes: Values::new() })
}
