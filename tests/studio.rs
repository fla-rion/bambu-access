//! Tests against the installed Bambu Studio. They are skipped when it is missing.
//! Nothing is sent to a printer; everything happens in a temporary folder.

use bambu_access::engine::{
    config, job,
    job::Goal,
    mesh::Mesh,
    options,
    presets::{PresetType, Store, Values},
    project::*,
    report, studio,
};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

static RUN: AtomicBool = AtomicBool::new(false);

struct Env {
    studio: studio::Studio,
    store: Store,
    dir: PathBuf,
}

fn env(test: &str) -> Option<Env> {
    let Ok(studio) = studio::detect(None) else {
        eprintln!("skipped: Bambu Studio is not installed");
        return None;
    };
    let dir = std::env::temp_dir().join(format!("bambu-access-test-{}-{test}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // profiles of the person running the tests are left out, so results are the same everywhere
    let store = Store::load(&studio.profiles, None, &dir.join("own"));
    Some(Env { studio, store, dir })
}

fn cuboid(x: f32, y: f32, z: f32) -> Mesh {
    let v = [[0., 0., 0.], [x, 0., 0.], [x, y, 0.], [0., y, 0.], [0., 0., z], [x, 0., z], [x, y, z], [0., y, z]];
    let f = [
        [0, 2, 1], [0, 3, 2], [4, 5, 6], [4, 6, 7], [0, 1, 5], [0, 5, 4],
        [1, 2, 6], [1, 6, 5], [2, 3, 7], [2, 7, 6], [3, 0, 4], [3, 4, 7],
    ];
    Mesh { tris: f.iter().map(|t| t.map(|i: usize| v[i])).collect() }
}

fn object(e: &Env, name: &str, size: [f32; 3]) -> Object {
    let path = e.dir.join(format!("{name}.stl"));
    let m = cuboid(size[0], size[1], size[2]);
    m.write_stl(&path).unwrap();
    Object::new(&path, m.info(), [128.0, 128.0])
}

fn a1(e: &Env, objects: Vec<Object>) -> Project {
    let mut p = Project { objects, printer: "Bambu Lab A1 0.4 nozzle".into(), ..Default::default() };
    p.process = "0.20mm Standard @BBL A1".into();
    p.filaments = vec![Slot { preset: "Bambu PLA Basic @BBL A1".into(), color: "#C12E1F".into(), changes: Values::new() }];
    assert!(job::repair_selection(&mut p, &e.store).is_empty());
    p
}

fn slice(e: &Env, p: &Project, goal: Goal) -> Result<(report::Report, PathBuf), studio::Problem> {
    p.check().map_err(|t| studio::Problem::new("check", t))?;
    let out = e.dir.join("job");
    let _ = std::fs::remove_dir_all(&out);
    let s = job::settings(p, &e.store)?;
    let flat = |r| match r {
        studio::RunError::Failed(p) => p,
        studio::RunError::Cancelled => studio::Problem::new("cancelled", ""),
    };
    let args = job::prepare(&e.studio, p, &s, goal, "Prüfung", &out, &RUN).map_err(flat)?;
    let r = studio::run(&e.studio, &args, &out, &RUN).map_err(flat)?;
    let ext = if goal == Goal::Slice { "gcode.3mf" } else { "3mf" };
    let file = out.join(format!("Prüfung.{ext}"));
    assert!(file.is_file(), "no {}", file.display());
    Ok((report::read(&r, &out, file), out))
}

fn gcode_value(out: &Path, plate: u32, key: &str) -> String {
    let text = std::fs::read_to_string(out.join(format!("plate_{plate}.gcode"))).unwrap();
    let start = format!("; {key} = ");
    text.lines().find_map(|l| l.strip_prefix(&start)).unwrap_or_else(|| panic!("{key} not in G-code")).to_string()
}

#[test]
fn every_profile_of_every_printer_is_complete() {
    let Some(e) = env("profiles") else { return };
    assert!(e.store.printers.len() > 50);
    for p in e.store.printers.iter().filter(|p| p.preset.starts_with("Bambu Lab")) {
        let m = e.store.flatten(PresetType::Machine, &p.preset, &p.preset).unwrap();
        assert!(m.contains_key("printable_area") && m.contains_key("machine_start_gcode"), "{}", p.preset);
        let processes = e.store.compatible(PresetType::Process, &p.preset);
        let filaments = e.store.compatible(PresetType::Filament, &p.preset);
        assert!(!processes.is_empty() && !filaments.is_empty(), "{}", p.preset);
        assert!(!e.store.plate_types(&p.preset).0.is_empty());
        assert!(e.store.printable_space(&p.preset).is_some_and(|s| s.iter().all(|v| *v > 100.0)), "{}", p.preset);
        for f in &filaments {
            let v = e.store.flatten(PresetType::Filament, f, &p.preset).unwrap();
            let density: f64 = options::elements(&v["filament_density"])[0].parse().unwrap();
            assert!(density > 0.0, "{f}");
        }
    }
}

/// Every value in every profile must be shown as words and accepted when it is typed again.
#[test]
fn every_profile_value_can_be_shown_and_edited() {
    let Some(e) = env("values") else { return };
    let mut bad = std::collections::BTreeSet::new();
    let layout = &options::TABLE.layout;
    for p in e.store.printers.iter().filter(|p| p.preset.starts_with("Bambu Lab")) {
        for (ty, pages) in
            [(PresetType::Machine, &layout.machine), (PresetType::Process, &layout.process), (PresetType::Filament, &layout.filament)]
        {
            let names = if ty == PresetType::Machine { vec![p.preset.clone()] } else { e.store.compatible(ty, &p.preset) };
            for n in names {
                let v = e.store.flatten(ty, &n, &p.preset).unwrap();
                for k in pages.iter().flat_map(|p| &p.groups).flat_map(|g| &g.keys) {
                    let d = options::def(k).unwrap();
                    for raw in v.get(k).map(options::elements).unwrap_or_else(|| options::elements(&d.fallback())) {
                        let shown = d.display(&raw);
                        let known = d.kind() != options::Kind::Choice || d.choices.iter().any(|c| c.value == raw) || raw == options::NIL;
                        if shown.trim().is_empty() || !known {
                            bad.insert(format!("{k} ({}) raw=\"{raw}\" shown=\"{shown}\"", d.ty));
                        // Bambu Lab ships these two outside of their own limits
                        } else if k != "filament_retraction_distances_when_cut"
                            && k != "textured_plate_temp_initial_layer"
                            && raw != options::NIL
                            && d.parse(&raw).is_err()
                        {
                            bad.insert(format!("{k} ({}) raw=\"{raw}\": {}", d.ty, d.parse(&raw).unwrap_err()));
                        }
                    }
                }
            }
        }
    }
    assert!(bad.is_empty(), "{} problems:\n{}", bad.len(), bad.into_iter().collect::<Vec<_>>().join("\n"));
}

#[test]
fn slices_with_the_complete_profile() {
    let Some(e) = env("slice") else { return };
    // umlauts and spaces in file names are normal
    let p = a1(&e, vec![object(&e, "Würfel größer", [20.0, 20.0, 20.0])]);
    let (r, out) = slice(&e, &p, Goal::Slice).unwrap();
    assert_eq!(gcode_value(&out, 1, "sparse_infill_density"), "15%");
    assert!(gcode_value(&out, 1, "printable_area").contains("256x256"));
    assert_eq!(gcode_value(&out, 1, "curr_bed_type"), "Textured PEI Plate");
    assert_eq!(gcode_value(&out, 1, "filament_colour"), "#C12E1F");
    let plate = &r.plates[0];
    assert!((19.0..21.0).contains(&plate.height), "{plate:?}");
    assert!(plate.filaments[0].1 > 1.0 && plate.filaments[0].1 < 20.0, "{plate:?}");
    assert!(plate.objects[0].contains("Würfel größer"), "{plate:?}");
    assert!(plate.features.iter().any(|f| f.name == "Outer wall" && f.seconds > 0.0));
    println!("{}", r.text());
}

#[test]
fn changed_settings_reach_the_gcode() {
    let Some(e) = env("changes") else { return };
    let mut p = a1(&e, vec![object(&e, "a", [20.0, 20.0, 10.0])]);
    p.process_changes.insert("wall_loops".into(), "5".into());
    p.process_changes.insert("sparse_infill_density".into(), "33%".into());
    p.filaments[0].changes.insert("nozzle_temperature".into(), serde_json::json!(["207"]));
    p.machine_changes.insert("printer_notes".into(), "test".into());
    p.plate_type = "High Temp Plate".into();
    let (_, out) = slice(&e, &p, Goal::Slice).unwrap();
    assert_eq!(gcode_value(&out, 1, "wall_loops"), "5");
    assert_eq!(gcode_value(&out, 1, "sparse_infill_density"), "33%");
    assert_eq!(gcode_value(&out, 1, "nozzle_temperature"), "207");
    assert_eq!(gcode_value(&out, 1, "curr_bed_type"), "High Temp Plate");
    let diff = gcode_value(&out, 1, "different_settings_to_system");
    assert!(diff.contains("wall_loops") && diff.contains("nozzle_temperature"), "{diff}");
}

#[test]
fn own_profiles_can_be_saved_and_used() {
    let Some(mut e) = env("own") else { return };
    let printer = "Bambu Lab A1 0.4 nozzle";
    let one = |k: &str, v: serde_json::Value| Values::from_iter([(k.to_string(), v)]);
    e.store.save_own(PresetType::Process, "Stabil ä", "0.20mm Standard @BBL A1", printer, &one("wall_loops", "4".into())).unwrap();
    e.store.save_own(PresetType::Process, "Stabil 2", "Stabil ä", printer, &one("top_shell_layers", "7".into())).unwrap();
    e.store
        .save_own(PresetType::Filament, "Mein PLA", "Bambu PLA Basic @BBL A1", printer, &one("nozzle_temperature", serde_json::json!(["211"])))
        .unwrap();
    let store = Store::load(&e.studio.profiles, None, &e.dir.join("own"));
    assert!(store.compatible(PresetType::Process, printer).contains(&"Stabil 2".to_string()));
    e.store = store;
    let mut p = a1(&e, vec![object(&e, "a", [20.0, 20.0, 10.0])]);
    p.process = "Stabil 2".into();
    p.filaments[0].preset = "Mein PLA".into();
    let (_, out) = slice(&e, &p, Goal::Slice).unwrap();
    assert_eq!(gcode_value(&out, 1, "wall_loops"), "4");
    assert_eq!(gcode_value(&out, 1, "top_shell_layers"), "7");
    assert_eq!(gcode_value(&out, 1, "nozzle_temperature"), "211");
    assert_eq!(gcode_value(&out, 1, "filament_type"), "PLA");
    e.store.delete_own(PresetType::Process, "Stabil 2").unwrap();
    assert!(!e.store.compatible(PresetType::Process, printer).contains(&"Stabil 2".to_string()));
}

#[test]
fn several_plates_colours_and_copies() {
    let Some(e) = env("plates") else { return };
    let (mut a, mut b) = (object(&e, "a", [20.0, 20.0, 5.0]), object(&e, "b", [30.0, 10.0, 5.0]));
    (a.count, b.plate) = (3, 2);
    let mut c = object(&e, "c", [15.0, 15.0, 5.0]);
    c.filament = 2;
    let mut p = a1(&e, vec![a, b, c]);
    p.filaments.push(Slot { color: "#FFFFFF".into(), ..p.filaments[0].clone() });
    let (r, _) = slice(&e, &p, Goal::Slice).unwrap();
    assert_eq!(r.plates.len(), 2);
    assert_eq!((r.plates[0].objects.len(), r.plates[1].objects.len()), (4, 1), "{:?}", r.plates);
    assert_eq!(r.plates[0].filaments.len(), 2, "{:?}", r.plates[0]);
    assert!(r.plates[0].changes > 0);
}

#[test]
fn position_rotation_and_scale() {
    let Some(e) = env("place") else { return };
    let mut o = object(&e, "a", [40.0, 20.0, 10.0]);
    o.transform.rotate = [0.0, 0.0, 90.0];
    o.transform.scale = [50.0, 100.0, 200.0];
    o.position = [60.0, 200.0, 0.0];
    let mut p = a1(&e, vec![o]);
    p.arrange = false;
    let (r, out) = slice(&e, &p, Goal::Slice).unwrap();
    let json: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(out.join("result.json")).unwrap()).unwrap();
    let b = &json["sliced_plates"][0]["objects"][0]["bbox"];
    let get = |k: &str| b[k].as_f64().unwrap();
    assert!((r.plates[0].height - 20.0).abs() < 0.3, "{b}");
    assert!((get("x") + get("width") / 2.0 - 60.0).abs() < 0.1 && (get("y") + get("depth") / 2.0 - 200.0).abs() < 0.1, "{b}");
}

#[test]
fn own_settings_ranges_parts_and_pauses() {
    let Some(e) = env("parts") else { return };
    let mut a = object(&e, "a", [30.0, 30.0, 20.0]);
    a.group = 1;
    a.changes.insert("sparse_infill_density".into(), "40%".into());
    a.changes.insert("brim_type".into(), "outer_only".into());
    a.ranges.push(HeightRange { from: 5.0, to: 10.0, changes: Values::from_iter([("layer_height".into(), "0.12".into())]) });
    let mut hole = object(&e, "loch", [10.0, 10.0, 40.0]);
    (hole.group, hole.kind, hole.offset) = (1, PartKind::Negative, [10.0, 10.0, -5.0]);
    let mut p = a1(&e, vec![a, hole]);
    p.events.push(HeightEvent { z: 8.0, kind: EventKind::Pause });
    let (with, out) = slice(&e, &p, Goal::Slice).unwrap();
    let text = std::fs::read_to_string(out.join("plate_1.gcode")).unwrap();
    assert!(text.contains("PAUSE_PRINTING"), "no pause");
    // 5 mm at 0.12 instead of 0.2 adds about 17 layers to 100
    assert!((110..125).contains(&with.plates[0].layers), "{}", with.plates[0].layers);
    assert!(with.plates[0].features.iter().any(|f| f.name == "Brim"), "brim of the group is missing");
    let mut solid = p.clone();
    solid.objects.pop();
    solid.objects[0].group = 0;
    let (without, _) = slice(&e, &solid, Goal::Slice).unwrap();
    assert_eq!(without.plates[0].layers, with.plates[0].layers);
    assert!(with.plates[0].filaments[0].1 < without.plates[0].filaments[0].1, "the negative part cut nothing out");
}

#[test]
fn filament_change_at_height() {
    let Some(e) = env("toolchange") else { return };
    let mut p = a1(&e, vec![object(&e, "a", [20.0, 20.0, 10.0])]);
    p.filaments.push(Slot { color: "#FFFFFF".into(), ..p.filaments[0].clone() });
    p.events.push(HeightEvent { z: 5.0, kind: EventKind::Filament(2) });
    let (r, _) = slice(&e, &p, Goal::Slice).unwrap();
    assert_eq!(r.plates[0].filaments.len(), 2, "{:?}", r.plates[0]);
}

#[test]
fn projects_can_be_exported_and_sliced_again() {
    let Some(e) = env("project") else { return };
    let mut p = a1(&e, vec![object(&e, "a", [20.0, 20.0, 10.0])]);
    p.process_changes.insert("wall_loops".into(), "6".into());
    let (_, out) = slice(&e, &p, Goal::Project3mf).unwrap();
    let file = e.dir.join("projekt.3mf");
    std::fs::copy(out.join("Prüfung.3mf"), &file).unwrap();
    let mut again = a1(&e, vec![]);
    again.imported = Some(Imported3mf { path: file, plates: 1, plate: 1, keep_settings: true, summary: String::new() });
    let (_, out) = slice(&e, &again, Goal::Slice).unwrap();
    assert_eq!(gcode_value(&out, 1, "wall_loops"), "6");
    again.imported.as_mut().unwrap().keep_settings = false;
    let (_, out) = slice(&e, &again, Goal::Slice).unwrap();
    assert_eq!(gcode_value(&out, 1, "wall_loops"), "2");
}

#[test]
fn orients_and_converts() {
    let Some(e) = env("orient") else { return };
    // a plate standing on its thin edge
    let mut o = object(&e, "hochkant", [60.0, 3.0, 50.0]);
    o.auto_orient = true;
    let (r, _) = slice(&e, &a1(&e, vec![o]), Goal::Slice).unwrap();
    assert!(r.plates[0].height < 4.0, "{}", r.plates[0].height);
}

#[test]
fn failures_are_explained() {
    let Some(e) = env("errors") else { return };
    let big = a1(&e, vec![object(&e, "riesig", [400.0, 400.0, 20.0])]);
    let err = slice(&e, &big, Goal::Slice).unwrap_err();
    println!("{}\n{}", err.title, err.text);
    assert!(!err.text.contains("meldet:"), "not translated: {}", err.text);
    let mut broken = a1(&e, vec![object(&e, "a", [10.0; 3])]);
    std::fs::write(&broken.objects[0].path, "kein Modell").unwrap();
    assert!(slice(&e, &broken, Goal::Slice).is_err());
    broken.objects[0].path = e.dir.join("weg.stl");
    assert!(slice(&e, &broken, Goal::Slice).unwrap_err().text.contains("weg.stl"));
}

#[test]
fn takes_over_the_selection_of_bambu_studio() {
    let Some(e) = env("conf") else { return };
    let conf = r##"{"presets":{"machine":"Bambu Lab A1 0.4 nozzle","process":"0.16mm High Quality @BBL A1","filaments":["Generic PLA Silk @BBL A1","gibt es nicht"],"filament_colors":"#0000FF,#FFFF00"}}
# MD5 checksum 123"##;
    std::fs::write(e.dir.join("BambuStudio.conf"), conf).unwrap();
    let p = config::from_studio(&e.store, &e.dir).unwrap();
    assert_eq!(p.process, "0.16mm High Quality @BBL A1");
    assert_eq!(p.filaments[0].preset, "Generic PLA Silk @BBL A1");
    assert_eq!(p.filaments[1].preset, "Bambu PLA Basic @BBL A1");
    assert_eq!(p.filaments[1].color, "#FFFF00");
}

#[test]
fn reads_step_files_in_a_second_process() {
    let Some(e) = env("step") else { return };
    let lib = e.studio.exe.parent().unwrap();
    let run = |src: &Path| {
        std::process::Command::new(env!("CARGO_BIN_EXE_bambu-access"))
            .arg("--read-step")
            .args([lib, src, &e.dir])
            .status()
            .unwrap()
            .code()
    };
    let sample = lib.join(r"resources\calib\volumetric_speed\SpeedTestStructure.step");
    if sample.is_file() {
        let copy = e.dir.join("Prüfkörper ä.step");
        std::fs::copy(sample, &copy).unwrap();
        assert_eq!(run(&copy), Some(0));
        let m = bambu_access::engine::mesh::load(&e.dir.join("001.stl")).unwrap();
        println!("{}", m.info().describe());
        assert!(m.tris.len() > 100 && m.info().volume_cm3 > 0.1 && m.info().open_edges == 0);
    }
    let two = e.dir.join("two.step");
    std::fs::write(&two, step_boxes(&[([0.0; 3], [10.0, 20.0, 30.0]), ([50.0, 0.0, 5.0], [4.0, 4.0, 4.0])])).unwrap();
    assert_eq!(run(&two), Some(0));
    for (file, size, lowest, volume) in [("001.stl", [10.0, 20.0, 30.0], 0.0, 6.0), ("002.stl", [4.0, 4.0, 4.0], 5.0, 0.064)] {
        let m = bambu_access::engine::mesh::load(&e.dir.join(file)).unwrap();
        let i = m.info();
        assert!((0..3).all(|a| (i.size[a] - size[a]).abs() < 0.01), "{file}: {:?}", i.size);
        assert!((i.volume_cm3 - volume).abs() < 0.001, "{file}: {}", i.volume_cm3);
        assert!(i.open_edges == 0 && (m.bounds().0[2] - lowest).abs() < 0.01);
    }
    let bad = e.dir.join("bad.step");
    std::fs::write(&bad, "no STEP file").unwrap();
    assert_ne!(run(&bad), Some(0));
}
/// A STEP file with one body per box (corner, size).
fn step_boxes(boxes: &[([f64; 3], [f64; 3])]) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut add = |text: String| {
        lines.push(format!("#{}={text};", lines.len() + 100));
        lines.len() + 99
    };
    let list = |ids: &[usize]| ids.iter().map(|i| format!("#{i}")).collect::<Vec<_>>().join(",");
    let mut solids = Vec::new();
    for (at, size) in boxes {
        let corner = |i: usize| [0, 1, 2].map(|a| at[a] + if i >> a & 1 == 1 { size[a] } else { 0.0 });
        let vector = |v: [f64; 3]| format!("({:?},{:?},{:?})", v[0], v[1], v[2]);
        let points: Vec<usize> = (0..8).map(|i| add(format!("CARTESIAN_POINT('',{})", vector(corner(i))))).collect();
        let vertices: Vec<usize> = points.iter().map(|p| add(format!("VERTEX_POINT('',#{p})"))).collect();
        let mut edges = std::collections::HashMap::new();
        let mut faces = Vec::new();
        // corners counter-clockwise from outside, with the outward direction
        for (loop_, normal) in [
            ([0usize, 2, 3, 1], [0.0, 0.0, -1.0]),
            ([4, 5, 7, 6], [0.0, 0.0, 1.0]),
            ([0, 1, 5, 4], [0.0, -1.0, 0.0]),
            ([2, 6, 7, 3], [0.0, 1.0, 0.0]),
            ([0, 4, 6, 2], [-1.0, 0.0, 0.0]),
            ([1, 3, 7, 5], [1.0, 0.0, 0.0]),
        ] {
            let mut oriented = Vec::new();
            for k in 0..4 {
                let (a, b) = (loop_[k], loop_[(k + 1) % 4]);
                let (lo, hi) = (a.min(b), a.max(b));
                let edge = *edges.entry((lo, hi)).or_insert_with(|| {
                    let mut d = [0.0; 3];
                    d[(hi - lo).trailing_zeros() as usize] = 1.0;
                    let d = add(format!("DIRECTION('',{})", vector(d)));
                    let v = add(format!("VECTOR('',#{d},1.)"));
                    let l = add(format!("LINE('',#{},#{v})", points[lo]));
                    add(format!("EDGE_CURVE('',#{},#{},#{l},.T.)", vertices[lo], vertices[hi]))
                });
                oriented.push(add(format!("ORIENTED_EDGE('',*,*,#{edge},.{}.)", if a < b { "T" } else { "F" })));
            }
            let l = add(format!("EDGE_LOOP('',({}))", list(&oriented)));
            let bound = add(format!("FACE_OUTER_BOUND('',#{l},.T.)"));
            let n = add(format!("DIRECTION('',{})", vector(normal)));
            let r = add(format!("DIRECTION('',{})", vector([normal[1].abs() + normal[2].abs(), normal[0].abs(), 0.0])));
            let axis = add(format!("AXIS2_PLACEMENT_3D('',#{},#{n},#{r})", points[loop_[0]]));
            let plane = add(format!("PLANE('',#{axis})"));
            faces.push(add(format!("ADVANCED_FACE('',(#{bound}),#{plane},.T.)")));
        }
        let shell = add(format!("CLOSED_SHELL('',({}))", list(&faces)));
        solids.push(add(format!("MANIFOLD_SOLID_BREP('',#{shell})")));
    }
    format!(
        "ISO-10303-21;\nHEADER;\nFILE_DESCRIPTION((''),'2;1');\nFILE_NAME('','',(''),(''),'','','');\n\
         FILE_SCHEMA(('AUTOMOTIVE_DESIGN {{ 1 0 10303 214 1 1 1 1 }}'));\nENDSEC;\nDATA;\n\
         #1=APPLICATION_CONTEXT('');\n#2=PRODUCT_CONTEXT('',#1,'mechanical');\n#3=PRODUCT('p','p','',(#2));\n\
         #4=PRODUCT_DEFINITION_FORMATION('','',#3);\n#5=PRODUCT_DEFINITION_CONTEXT('part definition',#1,'design');\n\
         #6=PRODUCT_DEFINITION('design','',#4,#5);\n#7=PRODUCT_DEFINITION_SHAPE('','',#6);\n\
         #8=SHAPE_DEFINITION_REPRESENTATION(#7,#9);\n#9=ADVANCED_BREP_SHAPE_REPRESENTATION('',({}),#10);\n\
         #10=(GEOMETRIC_REPRESENTATION_CONTEXT(3) GLOBAL_UNCERTAINTY_ASSIGNED_CONTEXT((#14)) \
         GLOBAL_UNIT_ASSIGNED_CONTEXT((#11,#12,#13)) REPRESENTATION_CONTEXT('',''));\n\
         #11=(LENGTH_UNIT() NAMED_UNIT(*) SI_UNIT(.MILLI.,.METRE.));\n\
         #12=(NAMED_UNIT(*) PLANE_ANGLE_UNIT() SI_UNIT($,.RADIAN.));\n\
         #13=(NAMED_UNIT(*) SI_UNIT($,.STERADIAN.) SOLID_ANGLE_UNIT());\n\
         #14=UNCERTAINTY_MEASURE_WITH_UNIT(LENGTH_MEASURE(1.E-5),#11,'','');\n{}\nENDSEC;\nEND-ISO-10303-21;\n",
        list(&solids),
        lines.join("\n")
    )
}