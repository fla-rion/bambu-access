//! Reads the finished G-code and describes the print in words - the preview for
//! people who cannot look at one.

use super::i18n::{duration, num, tr};
use crate::trf;
use serde_json::Value;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default)]
pub struct Feature {
    pub name: String,
    pub from: f64,
    pub to: f64,
    pub seconds: f64,
}

#[derive(Debug, Clone, Default)]
pub struct Plate {
    pub index: u32,
    pub seconds: f64,
    pub layers: u32,
    pub height: f64,
    /// Filament number, grams, metres
    pub filaments: Vec<(u32, f64, f64)>,
    pub features: Vec<Feature>,
    pub changes: i64,
    pub warning: String,
    pub objects: Vec<String>,
    pub gcode: PathBuf,
}

#[derive(Debug, Clone, Default)]
pub struct Report {
    pub plates: Vec<Plate>,
    pub file: PathBuf,
}

fn numbers(s: &str) -> Vec<f64> {
    s.split([',', ';']).filter_map(|p| p.trim().parse().ok()).collect()
}

fn read_gcode(path: &Path, plate: &mut Plate) -> std::io::Result<()> {
    let mut r = BufReader::with_capacity(1 << 20, File::open(path)?);
    let mut line = Vec::new();
    let (mut z, mut top) = (0.0_f64, 0.0_f64);
    let (mut grams, mut mm, mut ids) = (Vec::new(), Vec::new(), Vec::new());
    loop {
        line.clear();
        if r.read_until(b'\n', &mut line)? == 0 {
            break;
        }
        // almost all lines are movements; skip them without decoding
        if !line.starts_with(b"; ") {
            continue;
        }
        let text = String::from_utf8_lossy(&line[2..]);
        let Some((key, value)) = text.split_once(": ").map(|(k, v)| (k.trim(), v.trim())) else { continue };
        match key {
            "total layer number" => plate.layers = value.parse().unwrap_or(0),
            "total filament weight [g]" => grams = numbers(value),
            "total filament length [mm]" => mm = numbers(value),
            "max_z_height" => plate.height = value.parse().unwrap_or(0.0),
            "filament" => ids = numbers(value),
            "Z_HEIGHT" => {
                z = value.parse().unwrap_or(z);
                top = top.max(z);
            }
            "FEATURE" if value != "Custom" => {
                match plate.features.iter_mut().find(|f| f.name == value) {
                    Some(f) => (f.from, f.to) = (f.from.min(z), f.to.max(z)),
                    None => plate.features.push(Feature { name: value.into(), from: z, to: z, seconds: 0.0 }),
                }
            }
            _ => {}
        }
    }
    if plate.height == 0.0 {
        plate.height = top;
    }
    plate.filaments = grams
        .iter()
        .enumerate()
        .map(|(i, g)| {
            (ids.get(i).map_or(i as u32 + 1, |n| *n as u32), *g, mm.get(i).copied().unwrap_or(0.0) / 1000.0)
        })
        .collect();
    Ok(())
}

/// `result`: the content of `result.json`, `dir`: the folder with the G-code files.
pub fn read(result: &Value, dir: &Path, file: PathBuf) -> Report {
    let mut plates = Vec::new();
    for p in result["sliced_plates"].as_array().into_iter().flatten() {
        let index = p["id"].as_u64().unwrap_or(1) as u32;
        let mut plate = Plate {
            index,
            seconds: p["total_predication"].as_f64().unwrap_or(0.0),
            changes: p["filament_change_times"].as_i64().unwrap_or(0),
            warning: p["warning_message"].as_str().unwrap_or("").trim().into(),
            gcode: dir.join(format!("plate_{index}.gcode")),
            objects: p["objects"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|o| o["name"].as_str().map(str::to_string))
                .collect(),
            ..Default::default()
        };
        // without the file the times are still worth showing
        let _ = read_gcode(&plate.gcode.clone(), &mut plate);
        for f in &mut plate.features {
            f.seconds = p["feature_type_times"][&f.name].as_f64().unwrap_or(0.0);
        }
        plate.features.sort_by(|a, b| b.seconds.total_cmp(&a.seconds));
        plates.push(plate);
    }
    Report { plates, file }
}

pub fn feature_name(en: &str) -> String {
    let de = match en {
        "Inner wall" => "Innenwand",
        "Outer wall" => "Außenwand",
        "Overhang wall" => "Überhangwand",
        "Sparse infill" => "Füllung",
        "Internal solid infill" => "Innere massive Füllung",
        "Top surface" => "Oberseite",
        "Bottom surface" => "Unterseite",
        "Bridge" | "Internal Bridge" => "Brücke",
        "Gap infill" => "Lückenfüllung",
        "Ironing" => "Glätten",
        "Skirt" => "Umrandung",
        "Brim" => "Rand",
        "Support" => "Stützen",
        "Support interface" => "Stützen, Kontaktfläche",
        "Support transition" => "Stützen, Übergang",
        "Prime tower" => "Reinigungsturm",
        "Floating vertical shell" => "Schwebende senkrechte Wand",
        "Multiple" => "Mehrere",
        other => other,
    };
    tr(de, en).to_string()
}

impl Report {
    pub fn text(&self) -> String {
        let mut out: Vec<String> = Vec::new();
        let total: f64 = self.plates.iter().map(|p| p.seconds).sum();
        let grams: f64 = self.plates.iter().flat_map(|p| &p.filaments).map(|f| f.1).sum();
        if self.plates.len() > 1 {
            out.push(trf!(
                "{} Platten, zusammen {}, {} Gramm Filament.",
                "{} plates, {} in total, {} grams of filament.",
                self.plates.len(),
                duration(total),
                num(grams, 1)
            ));
            out.push(String::new());
        }
        for p in &self.plates {
            if self.plates.len() > 1 {
                out.push(trf!("Platte {}", "Plate {}", p.index));
            }
            out.push(trf!("Druckzeit: {}", "Print time: {}", duration(p.seconds)));
            for (n, g, m) in &p.filaments {
                out.push(trf!(
                    "Filament {}: {} Gramm, {} Meter",
                    "Filament {}: {} grams, {} metres",
                    n,
                    num(*g, 2),
                    num(*m, 2)
                ));
            }
            if p.changes > 0 {
                out.push(trf!("Filamentwechsel: {}", "Filament changes: {}", p.changes));
            }
            out.push(trf!("Schichten: {}, Höhe {} mm", "Layers: {}, height {} mm", p.layers, num(p.height, 2)));
            if !p.objects.is_empty() {
                out.push(trf!("Modelle: {}", "Models: {}", p.objects.join(", ")));
            }
            let supports = p.features.iter().any(|f| f.name.starts_with("Support"));
            out.push(if supports {
                tr("Stützen: ja", "Supports: yes").into()
            } else {
                tr("Stützen: keine", "Supports: none").into()
            });
            if !p.warning.is_empty() {
                out.push(trf!("Warnung: {}", "Warning: {}", p.warning));
            }
            out.push(String::new());
            out.push(tr("Was wo gedruckt wird, nach Dauer:", "What is printed where, by duration:").into());
            for f in &p.features {
                out.push(trf!(
                    "{}: {}, von {} bis {} mm Höhe",
                    "{}: {}, from {} to {} mm height",
                    feature_name(&f.name),
                    duration(f.seconds),
                    num(f.from, 2),
                    num(f.to, 2)
                ));
            }
            out.push(String::new());
        }
        out.push(trf!("Datei: {}", "File: {}", self.file.display()));
        out.join("\n")
    }

    /// One sentence that is spoken when slicing is done.
    pub fn headline(&self) -> String {
        let total: f64 = self.plates.iter().map(|p| p.seconds).sum();
        let grams: f64 = self.plates.iter().flat_map(|p| &p.filaments).map(|f| f.1).sum();
        trf!(
            "Slicen fertig. Druckzeit {}, {} Gramm Filament.",
            "Slicing finished. Print time {}, {} grams of filament.",
            duration(total),
            num(grams, 1)
        )
    }
}
