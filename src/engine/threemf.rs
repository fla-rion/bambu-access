//! Looks into a 3MF file to find out whether it is a Bambu Studio project.

use super::presets::short_name;
use super::project::Imported3mf;
use crate::trf;
use serde_json::Value;
use std::fs::File;
use std::io::Read;
use std::path::Path;

/// Files are read up to this size; a damaged archive cannot fill the memory.
const LIMIT: u64 = 64 << 20;

fn read(zip: &mut zip::ZipArchive<File>, name: &str) -> Option<String> {
    let mut out = Vec::new();
    zip.by_name(name).ok()?.take(LIMIT).read_to_end(&mut out).ok()?;
    Some(String::from_utf8_lossy(&out).into_owned())
}

/// `None` for plain 3MF files that hold models only.
pub fn inspect(path: &Path) -> Option<Imported3mf> {
    let mut zip = zip::ZipArchive::new(File::open(path).ok()?).ok()?;
    let settings: Value = serde_json::from_str(&read(&mut zip, "Metadata/project_settings.config")?).ok()?;
    let model = read(&mut zip, "Metadata/model_settings.config").unwrap_or_default();
    let plates = (model.matches("<plate>").count() as u32).max(1);
    let objects = model.matches("<object ").count();
    let name = |k: &str| match &settings[k] {
        Value::String(s) => short_name(s).to_string(),
        Value::Array(a) => a.iter().filter_map(Value::as_str).map(short_name).collect::<Vec<_>>().join(", "),
        _ => String::new(),
    };
    let summary = trf!(
        "Bambu-Studio-Projekt {}. Platten: {}. Modelle: {}. Drucker: {}. Druckprofil: {}. Filamente: {}.",
        "Bambu Studio project {}. Plates: {}. Models: {}. Printer: {}. Print profile: {}. Filaments: {}.",
        path.file_name().unwrap_or_default().to_string_lossy(),
        plates,
        objects,
        name("printer_settings_id"),
        name("print_settings_id"),
        name("filament_settings_id")
    );
    Some(Imported3mf { path: path.into(), plates, plate: 0, keep_settings: true, summary })
}
