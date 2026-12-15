//! Turns a project into files and arguments for the command line of Bambu Studio.

use super::i18n::tr;
use super::mesh::{self, Mesh};
use super::options::{self, serialize};
use super::presets::{PresetType, Store, Values, file_name, short_name};
use super::project::{EventKind, Object, PartKind, Project, Slot};
#[cfg(windows)]
use super::step;
use super::studio::{self, Problem, RunError, Studio};
use crate::trf;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Goal {
    /// Printable file with G-code.
    Slice,
    /// Project for Bambu Studio, without slicing.
    Project3mf,
}

/// The complete profiles of a project. Plain data, so it can go to another thread.
#[derive(Clone, Debug)]
pub struct Settings {
    pub machine: Values,
    pub process: Values,
    pub filaments: Vec<Values>,
}

/// Replaces profiles that do not exist or do not fit the printer.
/// Returns what was changed, as sentences for the user.
pub fn repair_selection(p: &mut Project, store: &Store) -> Vec<String> {
    let mut notes = Vec::new();
    if !store.printers.iter().any(|x| x.preset == p.printer) {
        let Some(first) = store.printers.first() else { return notes };
        if !p.printer.is_empty() {
            notes.push(trf!("Drucker {} gibt es nicht mehr.", "Printer {} no longer exists.", p.printer));
        }
        p.printer = first.preset.clone();
        p.machine_changes.clear();
    }
    let pick = |ty, name: &str, list: &[String]| {
        if list.iter().any(|n| n == name) {
            return None;
        }
        // the same material or quality for the new printer, if there is one
        let same = list.iter().find(|n| short_name(n) == short_name(name)).cloned();
        Some(same.or_else(|| store.default_for(ty, &p.printer)).unwrap_or_default())
    };
    let processes = store.compatible(PresetType::Process, &p.printer);
    if let Some(new) = pick(PresetType::Process, &p.process, &processes) {
        if !p.process.is_empty() {
            notes.push(trf!("Druckprofil ist jetzt {}.", "Print profile is now {}.", short_name(&new)));
        }
        p.process = new;
        p.process_changes.clear();
    }
    let filaments = store.compatible(PresetType::Filament, &p.printer);
    if p.filaments.is_empty() {
        p.filaments.push(Slot { preset: String::new(), color: "#FFFFFF".into(), changes: Values::new() });
    }
    for (i, slot) in p.filaments.iter_mut().enumerate() {
        if let Some(new) = pick(PresetType::Filament, &slot.preset, &filaments) {
            if !slot.preset.is_empty() && short_name(&new) != short_name(&slot.preset) {
                notes.push(trf!("Filament {} ist jetzt {}.", "Filament {} is now {}.", i + 1, short_name(&new)));
            }
            slot.preset = new;
            slot.changes.clear();
        }
    }
    let (plates, default) = store.plate_types(&p.printer);
    if !plates.contains(&p.plate_type) {
        p.plate_type = default;
    }
    notes
}

fn complete(store: &Store, ty: PresetType, name: &str, printer: &str, changes: &Values) -> Result<Values, Problem> {
    let Some(flat) = store.flatten(ty, name, printer) else {
        return Err(Problem::new(
            tr("Ein Profil fehlt", "A profile is missing"),
            trf!(
                "Das Profil {} kann nicht gelesen werden. Wähle ein anderes.",
                "The profile {} cannot be read. Choose another one.",
                name
            ),
        ));
    };
    let mut v = (*flat).clone();
    v.extend(changes.clone());
    let parent = store.system_parent(ty, name);
    let system = parent == name;
    let base = store.flatten(ty, &parent, printer).unwrap_or_default();
    // Bambu Studio needs the list of changes, or it restores the system values on opening the file
    let changed: Vec<&str> = v.iter().filter(|(k, x)| base.get(*k) != Some(x)).map(|(k, _)| k.as_str()).collect();
    let changed = changed.join(";");
    if ty != PresetType::Machine {
        v.insert("different_settings_to_system".into(), json!([changed]));
    }
    v.insert("type".into(), ty.dir().into());
    v.insert("name".into(), name.into());
    v.insert("from".into(), if system { "system" } else { "User" }.into());
    if !system {
        v.insert("inherits".into(), parent.into());
    }
    if let Some(id) = store.setting_id(ty, name, printer) {
        v.insert("setting_id".into(), id.into());
    }
    Ok(v)
}

pub fn settings(p: &Project, store: &Store) -> Result<Settings, Problem> {
    let get = |ty, name: &str, changes: &Values| complete(store, ty, name, &p.printer, changes);
    Ok(Settings {
        machine: get(PresetType::Machine, &p.printer, &p.machine_changes)?,
        process: get(PresetType::Process, &p.process, &p.process_changes)?,
        filaments: p
            .filaments
            .iter()
            .map(|s| get(PresetType::Filament, &s.preset, &s.changes))
            .collect::<Result<_, _>>()?,
    })
}

pub fn io_problem(path: &Path, e: std::io::Error) -> Problem {
    // by kind, not by number: the numbers differ between Windows and macOS
    let hint = match e.kind() {
        std::io::ErrorKind::StorageFull => tr("Auf dem Laufwerk ist kein Platz mehr.", "There is no space left on the drive."),
        std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::ReadOnlyFilesystem => {
            tr("Für diesen Ordner fehlt die Schreibberechtigung.", "There is no write permission for this folder.")
        }
        _ => "",
    };
    Problem::new(
        tr("Eine Datei kann nicht geschrieben werden", "A file cannot be written"),
        format!("{}\n{e}\n\n{hint}", path.display()).trim_end().to_string(),
    )
}

fn write_json(path: &Path, v: &Value) -> Result<(), Problem> {
    fs::write(path, v.to_string()).map_err(|e| io_problem(path, e))
}

fn arg(args: &mut Vec<OsString>, name: &str, value: impl Into<OsString>) {
    args.push(name.into());
    args.push(value.into());
}

/// `a.json;b.json`
fn joined(paths: &[PathBuf]) -> OsString {
    let mut s = OsString::new();
    for (i, p) in paths.iter().enumerate() {
        if i > 0 {
            s.push(";");
        }
        s.push(p);
    }
    s
}

fn params(v: &Values) -> Value {
    v.iter().map(|(k, v)| (k.clone(), Value::String(serialize(v)))).collect::<Values>().into()
}

pub fn is_step(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("step") || e.eq_ignore_ascii_case("stp"))
}

/// Converts formats this program cannot read, or lets Bambu Studio find the best orientation.
/// Returns the STL files, one per object in the source.
pub fn to_stl(studio: &Studio, src: &Path, dir: &Path, orient: bool, cancel: &AtomicBool) -> Result<Vec<PathBuf>, RunError> {
    let _ = fs::remove_dir_all(dir);
    let out = dir.join("stl");
    fs::create_dir_all(&out).map_err(|e| RunError::Failed(io_problem(&out, e)))?;
    if is_step(src) {
        #[cfg(windows)]
        step::convert(studio, src, &out, cancel)?;
        #[cfg(not(windows))]
        return Err(RunError::Failed(Problem::new(
            crate::engine::i18n::tr("STEP wird nicht unterstützt", "STEP is not supported"),
            crate::engine::i18n::tr(
                "STEP-Dateien werden auf macOS nicht unterstützt.",
                "STEP files are not supported on macOS.",
            ),
        )));
    } else {
        let mut args = Vec::new();
        arg(&mut args, "--orient", if orient { "1" } else { "0" });
        arg(&mut args, "--arrange", "0");
        arg(&mut args, "--export-stls", &out);
        arg(&mut args, "--outputdir", dir);
        args.push(src.into());
        studio::run(studio, &args, dir, cancel)?;
    }
    let mut files: Vec<PathBuf> = fs::read_dir(&out)
        .into_iter()
        .flatten()
        .flatten()
        .map(|f| f.path())
        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("stl")))
        .collect();
    files.sort();
    if files.is_empty() {
        return Err(RunError::Failed(Problem::new(
            tr("Das Modell kann nicht gelesen werden", "The model cannot be read"),
            trf!(
                "Bambu Studio hat in der Datei {} kein Modell gefunden.",
                "Bambu Studio found no model in the file {}.",
                src.file_name().unwrap_or_default().to_string_lossy()
            ),
        )));
    }
    Ok(files)
}

/// Writes all files of a job to `dir` and returns the arguments.
pub fn prepare(
    studio: &Studio,
    p: &Project,
    s: &Settings,
    goal: Goal,
    name: &str,
    dir: &Path,
    cancel: &AtomicBool,
) -> Result<Vec<OsString>, RunError> {
    let fail = RunError::Failed;
    fs::create_dir_all(dir).map_err(|e| fail(io_problem(dir, e)))?;
    let mut args: Vec<OsString> = Vec::new();
    let keep = p.imported.as_ref().is_some_and(|i| i.keep_settings);

    if !keep {
        let files = [(dir.join("machine.json"), &s.machine), (dir.join("process.json"), &s.process)];
        for (path, v) in &files {
            write_json(path, &Value::Object((*v).clone())).map_err(fail)?;
        }
        arg(&mut args, "--load-settings", joined(&files.map(|(p, _)| p)));
        let mut filaments = Vec::new();
        for (i, f) in s.filaments.iter().enumerate() {
            let path = dir.join(format!("filament_{}.json", i + 1));
            write_json(&path, &Value::Object(f.clone())).map_err(fail)?;
            filaments.push(path);
        }
        arg(&mut args, "--load-filaments", joined(&filaments));
        let colors: Vec<&str> = p.filaments.iter().map(|f| f.color.as_str()).collect();
        arg(&mut args, "--filament-colour", colors.join(";"));
        if !p.plate_type.is_empty() {
            arg(&mut args, "--curr-bed-type", &p.plate_type);
        }
    }
    if p.timelapse {
        args.push("--enable-timelapse".into());
    }

    let mut input = None;
    let mut plate = 0;
    if let Some(i) = &p.imported {
        // other profiles may mean another bed, so let the models be placed anew
        arg(&mut args, "--arrange", if keep { "0" } else { "1" });
        arg(&mut args, "--orient", "0");
        args.push("--allow-newer-file".into());
        plate = i.plate;
        input = Some(i.path.clone());
    } else {
        let list = dir.join("objects.json");
        write_json(&list, &assemble_list(studio, p, dir, cancel)?).map_err(fail)?;
        arg(&mut args, "--load-assemble-list", list);
        arg(&mut args, "--orient", "0");
        args.push(format!("--allow-rotations={}", u8::from(p.arrange_rotate)).into());
        args.push(format!("--allow-multicolor-oneplate={}", u8::from(p.multi_color_plate)).into());
        if !p.events.is_empty() {
            let path = dir.join("events.json");
            write_json(&path, &events(p)).map_err(fail)?;
            arg(&mut args, "--load-custom-gcodes", path);
        }
    }
    if goal == Goal::Slice {
        arg(&mut args, "--slice", plate.to_string());
    }
    let ext = if goal == Goal::Slice { "gcode.3mf" } else { "3mf" };
    arg(&mut args, "--export-3mf", format!("{}.{ext}", file_name(name)));
    arg(&mut args, "--outputdir", dir);
    args.extend(input.map(OsString::from));
    Ok(args)
}

fn events(p: &Project) -> Value {
    let mut list = p.events.clone();
    list.sort_by(|a, b| a.z.total_cmp(&b.z));
    let items: Vec<Value> = list
        .iter()
        .map(|e| match e.kind {
            EventKind::Pause => json!({"type": "PausePrint", "print_z": e.z, "color": "", "extruder": 1, "extra": ""}),
            EventKind::Filament(n) => {
                // `check` refuses 0 and numbers past the end; a hand-edited file must not crash here
                let color = n.checked_sub(1).and_then(|i| p.filaments.get(i)).map_or("", |f| &f.color);
                json!({"type": "ToolChange", "print_z": e.z, "color": color, "extruder": n, "extra": ""})
            }
        })
        .collect();
    let mode = if p.filaments.len() > 1 { "MultiAsSingle" } else { "SingleExtruder" };
    json!({"mode": mode, "gcodes": items})
}

fn assemble_list(studio: &Studio, p: &Project, dir: &Path, cancel: &AtomicBool) -> Result<Value, RunError> {
    let models = dir.join("models");
    fs::create_dir_all(&models).map_err(|e| RunError::Failed(io_problem(&models, e)))?;
    let load = |path: &Path| {
        mesh::load(path)
            .map_err(|e| RunError::Failed(Problem::new(tr("Das Modell kann nicht gelesen werden", "The model cannot be read"), e)))
    };

    // Parts of a group keep the coordinates of their files and move together.
    let mut groups: HashMap<(u32, u32), ([f64; 3], [f64; 3])> = HashMap::new();
    let mut meshes: Vec<Mesh> = Vec::new();
    for (n, o) in p.objects.iter().enumerate() {
        let m = load(o.source())?;
        if o.group > 0 {
            let mut m = m.turned(&o.transform);
            m.shift(o.offset);
            if o.kind == PartKind::Normal {
                let (lo, hi) = m.bounds();
                let g = groups.entry((o.plate, o.group)).or_insert((lo, hi));
                for a in 0..3 {
                    g.0[a] = g.0[a].min(lo[a]);
                    g.1[a] = g.1[a].max(hi[a]);
                }
            }
            meshes.push(m);
        } else if o.auto_orient {
            // scale first: the best side to stand on depends on the proportions
            let tmp = dir.join(format!("orient_{n}"));
            fs::create_dir_all(&tmp).map_err(|e| RunError::Failed(io_problem(&tmp, e)))?;
            let src = tmp.with_extension("stl");
            m.transformed(&o.transform).write_stl(&src).map_err(|e| RunError::Failed(io_problem(&src, e)))?;
            let turned = to_stl(studio, &src, &tmp, true, cancel)?;
            meshes.push(load(&turned[0])?.transformed(&Default::default()));
        } else {
            meshes.push(m.transformed(&o.transform));
        }
    }

    let mut plates: BTreeMap<u32, Vec<Value>> = BTreeMap::new();
    for (n, (o, mut m)) in p.objects.iter().zip(meshes).enumerate() {
        if let Some((lo, hi)) = groups.get(&(o.plate, o.group)) {
            m.shift([-(lo[0] + hi[0]) / 2.0, -(lo[1] + hi[1]) / 2.0, -lo[2]]);
        }
        // the slicer names the model after its file, so each gets a folder of its own
        let folder = models.join(n.to_string());
        let path = folder.join(format!("{}.stl", file_name(&o.name)));
        fs::create_dir_all(&folder)
            .and_then(|_| m.write_stl(&path))
            .map_err(|e| RunError::Failed(io_problem(&path, e)))?;
        plates.entry(o.plate).or_default().push(object_json(p, o, &path));
    }
    let plates: Vec<Value> = plates
        .into_iter()
        .map(|(n, objects)| {
            json!({"plate_name": "", "need_arrange": p.arrange, "objects": objects, "assembled_params": group_params(p, n)})
        })
        .collect();
    Ok(json!({"plates": plates}))
}

fn range_json(o: &Object) -> impl Iterator<Item = Value> + '_ {
    o.ranges.iter().map(|r| json!({"min_z": r.from, "max_z": r.to, "range_params": params(&r.changes)}))
}

/// Settings like brim or supports exist once per model, not per part.
fn for_whole_model(key: &str) -> bool {
    options::def(key).is_some_and(|d| d.scope.as_deref() == Some("object"))
}

/// When parts become one model, Bambu Studio drops height ranges and model settings of
/// the parts, so they are handed over for the whole group.
fn group_params(p: &Project, plate: u32) -> Vec<Value> {
    let mut groups: BTreeMap<u32, (Values, Vec<Value>)> = BTreeMap::new();
    for o in p.objects.iter().filter(|o| o.plate == plate && o.group > 0 && o.kind == PartKind::Normal) {
        let g = groups.entry(o.group).or_default();
        g.0.extend(o.changes.clone().into_iter().filter(|(k, _)| for_whole_model(k)));
        g.1.extend(range_json(o));
    }
    groups
        .into_iter()
        .filter(|(_, (c, r))| !c.is_empty() || !r.is_empty())
        .map(|(n, (c, r))| json!({"assemble_index": n, "print_params": params(&c), "height_ranges": r}))
        .collect()
}

fn object_json(p: &Project, o: &Object, path: &Path) -> Value {
    // a group stands where its first part says
    let place = p.objects.iter().find(|x| x.group > 0 && (x.plate, x.group) == (o.plate, o.group)).unwrap_or(o);
    let [x, y, z] = if p.arrange { [0.0; 3] } else { place.position };
    let mut v = json!({
        "path": path.to_string_lossy(),
        "count": o.count,
        "filaments": [o.filament],
        "assemble_index": [o.group],
        "pos_x": [x], "pos_y": [y], "pos_z": [z],
        "subtype": o.kind.cli(),
    });
    if !o.changes.is_empty() {
        v["print_params"] = params(&o.changes);
    }
    if !o.ranges.is_empty() && o.group == 0 {
        v["height_ranges"] = range_json(o).collect();
    }
    v
}
