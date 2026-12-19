//! What the user has put together: models, printer, filaments, changed settings.

use super::i18n::tr;
use super::mesh::{Info, Transform};
use super::presets::Values;
use crate::trf;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const MODEL_TYPES: [&str; 5] = ["stl", "obj", "3mf", "step", "stp"];
pub const MAX_PLATES: u32 = 36;
pub const MAX_FILAMENTS: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum PartKind {
    #[default]
    Normal,
    Negative,
    Modifier,
    SupportBlocker,
    SupportEnforcer,
}

impl PartKind {
    pub const ALL: [Self; 5] =
        [Self::Normal, Self::Negative, Self::Modifier, Self::SupportBlocker, Self::SupportEnforcer];

    pub fn label(self) -> &'static str {
        match self {
            Self::Normal => tr("Normales Teil", "Normal part"),
            Self::Negative => tr("Negatives Teil, wird ausgeschnitten", "Negative part, is cut out"),
            Self::Modifier => tr("Modifikator, ändert Einstellungen in seinem Bereich", "Modifier, changes settings in its area"),
            Self::SupportBlocker => tr("Stützenblocker, hier keine Stützen", "Support blocker, no supports here"),
            Self::SupportEnforcer => tr("Stützenverstärker, hier immer Stützen", "Support enforcer, always supports here"),
        }
    }

    pub fn cli(self) -> &'static str {
        match self {
            Self::Normal => "normal_part",
            Self::Negative => "negative_part",
            Self::Modifier => "modifier_part",
            Self::SupportBlocker => "support_blocker",
            Self::SupportEnforcer => "support_enforcer",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HeightRange {
    pub from: f64,
    pub to: f64,
    pub changes: Values,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Object {
    /// The file the user picked.
    pub path: PathBuf,
    /// STL made from it, for formats this program cannot read itself.
    #[serde(default)]
    pub mesh: Option<PathBuf>,
    pub name: String,
    pub info: Info,
    pub count: u32,
    pub plate: u32,
    pub filament: usize,
    pub transform: Transform,
    #[serde(default)]
    pub auto_orient: bool,
    /// Centre on the plate and height above it; used without automatic arranging.
    pub position: [f64; 3],
    /// Shift of a part inside its group, in addition to the coordinates of its file.
    #[serde(default)]
    pub offset: [f64; 3],
    /// Objects with the same number are printed as one model. 0: on its own.
    pub group: u32,
    pub kind: PartKind,
    #[serde(default)]
    pub changes: Values,
    #[serde(default)]
    pub ranges: Vec<HeightRange>,
}

impl Object {
    pub fn new(path: &Path, info: Info, center: [f64; 2]) -> Self {
        Self {
            path: path.into(),
            mesh: None,
            name: path.file_stem().unwrap_or_default().to_string_lossy().into_owned(),
            info,
            count: 1,
            plate: 1,
            filament: 1,
            transform: Transform::default(),
            auto_orient: false,
            position: [center[0], center[1], 0.0],
            offset: [0.0; 3],
            group: 0,
            kind: PartKind::Normal,
            changes: Values::new(),
            ranges: Vec::new(),
        }
    }

    pub fn source(&self) -> &Path {
        self.mesh.as_deref().unwrap_or(&self.path)
    }

    /// Size after scaling, before rotating.
    pub fn size(&self) -> [f64; 3] {
        std::array::from_fn(|a| self.info.size[a] * self.transform.scale[a] / 100.0)
    }

    /// One line for the model list.
    pub fn summary(&self) -> String {
        let mut s = trf!(
            "{}, {}, Anzahl {}, Platte {}, Filament {}",
            "{}, {}, copies {}, plate {}, filament {}",
            self.name,
            Info { size: self.size(), ..self.info.clone() }.size_text(),
            self.count,
            self.plate,
            self.filament
        );
        let mut add = |t: String| {
            s.push_str(", ");
            s.push_str(&t);
        };
        if self.kind != PartKind::Normal {
            add(self.kind.label().split(',').next().unwrap_or("").to_string());
        }
        if self.group > 0 {
            add(trf!("Gruppe {}", "group {}", self.group));
        }
        if self.auto_orient {
            add(tr("wird automatisch ausgerichtet", "oriented automatically").into());
        }
        if !self.changes.is_empty() || !self.ranges.is_empty() {
            add(tr("eigene Einstellungen", "own settings").into());
        }
        s
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Slot {
    pub preset: String,
    /// "#RRGGBB"
    pub color: String,
    #[serde(default)]
    pub changes: Values,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum EventKind {
    Pause,
    Filament(usize),
}

/// Something that happens once the print reaches a height.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HeightEvent {
    pub z: f64,
    pub kind: EventKind,
}

impl HeightEvent {
    pub fn summary(&self) -> String {
        let z = super::i18n::num(self.z, 2);
        match self.kind {
            EventKind::Pause => trf!("Pause bei {} mm", "Pause at {} mm", z),
            EventKind::Filament(n) => trf!("Wechsel zu Filament {} bei {} mm", "Change to filament {} at {} mm", n, z),
        }
    }
}

/// A finished Bambu Studio project that is sliced as it is.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Imported3mf {
    pub path: PathBuf,
    pub plates: u32,
    /// 0: all plates
    pub plate: u32,
    pub keep_settings: bool,
    pub summary: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Project {
    pub objects: Vec<Object>,
    pub imported: Option<Imported3mf>,
    pub printer: String,
    pub process: String,
    pub filaments: Vec<Slot>,
    pub plate_type: String,
    pub process_changes: Values,
    pub machine_changes: Values,
    pub arrange: bool,
    pub arrange_rotate: bool,
    pub multi_color_plate: bool,
    pub timelapse: bool,
    pub events: Vec<HeightEvent>,
}

impl Default for Project {
    fn default() -> Self {
        Self {
            objects: Vec::new(),
            imported: None,
            printer: String::new(),
            process: String::new(),
            filaments: Vec::new(),
            plate_type: String::new(),
            process_changes: Values::new(),
            machine_changes: Values::new(),
            arrange: true,
            arrange_rotate: true,
            multi_color_plate: true,
            timelapse: false,
            events: Vec::new(),
        }
    }
}

impl Project {
    /// Reasons why slicing cannot start. Better told here than after a long wait.
    pub fn check(&self) -> Result<(), String> {
        if let Some(i) = &self.imported {
            return if i.path.is_file() {
                Ok(())
            } else {
                Err(trf!("Die Datei wurde nicht gefunden:\n{}", "The file was not found:\n{}", i.path.display()))
            };
        }
        if self.objects.is_empty() {
            return Err(tr(
                "Es ist noch kein Modell geladen. Füge auf dem Reiter Modelle eine Datei hinzu, oder drücke Strg+O.",
                "No model is loaded yet. Add a file on the Models tab, or press Ctrl+O.",
            )
            .into());
        }
        if self.printer.is_empty() || self.process.is_empty() || self.filaments.is_empty() {
            return Err(tr(
                "Drucker, Druckprofil oder Filament fehlen noch. Wähle sie auf dem Reiter Drucker und Filament.",
                "Printer, print profile or filament are still missing. Choose them on the Printer and filament tab.",
            )
            .into());
        }
        for o in &self.objects {
            if !o.source().is_file() {
                return Err(trf!(
                    "Die Modelldatei wurde nicht gefunden:\n{}\n\nEntferne das Modell aus der Liste, oder lege die Datei wieder an diesen Ort.",
                    "The model file was not found:\n{}\n\nRemove the model from the list, or put the file back in this place.",
                    o.path.display()
                ));
            }
            if o.filament == 0 || o.filament > self.filaments.len() {
                return Err(trf!(
                    "Das Modell {} verwendet Filament {}, das es nicht gibt. Vorhandene Filamente: {}.",
                    "The model {} uses filament {}, which does not exist. Available filaments: {}.",
                    o.name,
                    o.filament,
                    self.filaments.len()
                ));
            }
            let has_body = |g| self.objects.iter().any(|x| x.group == g && x.plate == o.plate && x.kind == PartKind::Normal);
            if o.kind != PartKind::Normal && (o.group == 0 || !has_body(o.group)) {
                return Err(trf!(
                    "Das Teil {} ist kein normales Teil. Gib ihm dieselbe Gruppennummer wie dem Modell, auf das es wirken soll.",
                    "The part {} is not a normal part. Give it the same group number as the model it should act on.",
                    o.name
                ));
            }
        }
        let used: std::collections::BTreeSet<u32> = self.objects.iter().map(|o| o.plate).collect();
        if let Some(gap) = (1..=used.len() as u32).find(|n| !used.contains(n)) {
            return Err(trf!(
                "Platte {} ist leer. Nummeriere die Platten ohne Lücke ab 1.",
                "Plate {} is empty. Number the plates from 1 without gaps.",
                gap
            ));
        }
        for e in &self.events {
            if let EventKind::Filament(n) = e.kind
                && (n == 0 || n > self.filaments.len())
            {
                return Err(trf!(
                    "Ein Filamentwechsel verwendet Filament {}, das es nicht gibt.",
                    "A filament change uses filament {}, which does not exist.",
                    n
                ));
            }
        }
        Ok(())
    }

    /// Puts numbers back in range that only a damaged or hand-edited file can hold, and that
    /// the lists of the window cannot show.
    pub fn repair_numbers(&mut self) {
        let filaments = self.filaments.len().max(1);
        for o in &mut self.objects {
            o.plate = o.plate.clamp(1, MAX_PLATES);
            o.count = o.count.max(1);
            o.filament = o.filament.clamp(1, filaments);
        }
        if let Some(i) = &mut self.imported {
            i.plates = i.plates.max(1);
            i.plate = i.plate.min(i.plates);
        }
    }

    pub fn plates(&self) -> u32 {
        self.objects.iter().map(|o| o.plate).max().unwrap_or(1)
    }

    /// A name for the result, taken from the first model.
    pub fn suggested_name(&self) -> String {
        let stem = match &self.imported {
            Some(i) => i.path.file_stem().map(|s| s.to_string_lossy().trim_end_matches(".gcode").to_string()),
            None => self.objects.first().map(|o| o.name.clone()),
        };
        super::presets::file_name(&stem.unwrap_or_else(|| tr("Druck", "Print").into()))
    }

    /// Models on the removed filament move to filament 1. Changes to the removed filament are
    /// deleted, because a change to filament 1 instead would print in a colour nobody chose.
    /// Returns the number of deleted changes.
    pub fn remove_filament(&mut self, index: usize) -> usize {
        self.filaments.remove(index);
        let gone = index + 1;
        let fix = |n: &mut usize| {
            if *n == gone {
                *n = 1;
            } else if *n > gone {
                *n -= 1;
            }
        };
        self.objects.iter_mut().for_each(|o| fix(&mut o.filament));
        let before = self.events.len();
        self.events.retain(|e| e.kind != EventKind::Filament(gone));
        for e in &mut self.events {
            if let EventKind::Filament(n) = &mut e.kind {
                fix(n);
            }
        }
        before - self.events.len()
    }
}

/// Names for the usual filament colours, so nobody has to know hex codes.
pub const COLORS: [(&str, &str, &str); 16] = [
    ("Weiß", "White", "#FFFFFF"),
    ("Schwarz", "Black", "#000000"),
    ("Grau", "Grey", "#8E9089"),
    ("Silber", "Silver", "#A6A9AA"),
    ("Rot", "Red", "#C12E1F"),
    ("Orange", "Orange", "#FF6A13"),
    ("Gelb", "Yellow", "#FFFF00"),
    ("Gold", "Gold", "#E4BD68"),
    ("Grün", "Green", "#00AE42"),
    ("Hellgrün", "Light green", "#BECF00"),
    ("Türkis", "Turquoise", "#00B1B7"),
    ("Blau", "Blue", "#0000FF"),
    ("Hellblau", "Light blue", "#56B7E6"),
    ("Lila", "Purple", "#5E43B7"),
    ("Rosa", "Pink", "#F55A74"),
    ("Braun", "Brown", "#9D432C"),
];

/// A colour name or code as typed, turned into "#RRGGBB".
pub fn parse_color(typed: &str) -> Option<String> {
    let t = typed.trim();
    if let Some((.., hex)) = COLORS.iter().find(|(de, en, _)| de.eq_ignore_ascii_case(t) || en.eq_ignore_ascii_case(t)) {
        return Some(hex.to_string());
    }
    let h = t.strip_prefix('#').unwrap_or(t);
    (h.len() == 6 && h.chars().all(|c| c.is_ascii_hexdigit())).then(|| format!("#{}", h.to_uppercase()))
}

pub fn color_name(hex: &str) -> String {
    let short = hex.get(..7).unwrap_or(hex);
    COLORS
        .iter()
        .find(|(.., h)| h.eq_ignore_ascii_case(short))
        .map(|(de, en, _)| tr(de, en).to_string())
        .unwrap_or_else(|| hex.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn object(plate: u32, filament: usize) -> Object {
        let info = Info { size: [10.0; 3], volume_cm3: 1.0, triangles: 12, open_edges: 0 };
        let mut o = Object::new(&std::env::current_exe().unwrap(), info, [128.0, 128.0]);
        (o.plate, o.filament) = (plate, filament);
        o
    }

    fn project(objects: Vec<Object>) -> Project {
        let slot = Slot { preset: "x".into(), color: "#FFFFFF".into(), changes: Values::new() };
        Project { objects, printer: "p".into(), process: "q".into(), filaments: vec![slot; 3], ..Default::default() }
    }

    #[test]
    fn mistakes_are_found_before_slicing() {
        assert!(Project::default().check().is_err());
        assert!(project(vec![object(1, 1), object(2, 3)]).check().is_ok());
        assert!(project(vec![object(1, 4)]).check().is_err());
        assert!(project(vec![object(1, 1), object(3, 1)]).check().unwrap_err().contains('2'));
        let mut blocker = object(1, 1);
        blocker.kind = PartKind::SupportBlocker;
        assert!(project(vec![object(1, 1), blocker.clone()]).check().is_err());
        blocker.group = 1;
        let mut body = object(1, 1);
        body.group = 1;
        assert!(project(vec![body, blocker]).check().is_ok());
    }

    #[test]
    fn removing_a_filament_keeps_the_others_assigned() {
        let mut p = project(vec![object(1, 1), object(1, 2), object(1, 3)]);
        p.events = vec![
            HeightEvent { z: 2.0, kind: EventKind::Filament(2) },
            HeightEvent { z: 4.0, kind: EventKind::Filament(3) },
            HeightEvent { z: 6.0, kind: EventKind::Pause },
        ];
        assert_eq!(p.remove_filament(1), 1);
        assert_eq!(p.objects.iter().map(|o| o.filament).collect::<Vec<_>>(), [1, 1, 2]);
        assert_eq!(p.events.iter().map(|e| e.kind).collect::<Vec<_>>(), [EventKind::Filament(2), EventKind::Pause]);
    }

    #[test]
    fn numbers_from_damaged_files_are_put_in_range() {
        let mut p = project(vec![object(0, 0), object(99, 7)]);
        p.objects[0].count = 0;
        p.repair_numbers();
        let got: Vec<_> = p.objects.iter().map(|o| (o.plate, o.filament, o.count)).collect();
        assert_eq!(got, [(1, 1, 1), (MAX_PLATES, 3, 1)]);
    }

    #[test]
    fn change_to_filament_zero_is_refused() {
        let mut p = project(vec![object(1, 1)]);
        p.events.push(HeightEvent { z: 1.0, kind: EventKind::Filament(0) });
        assert!(p.check().is_err());
    }

    #[test]
    fn colours_by_name_and_code() {
        assert_eq!(parse_color("rot").as_deref(), Some("#C12E1F"));
        assert_eq!(parse_color("Red").as_deref(), Some("#C12E1F"));
        assert_eq!(parse_color("00ae42").as_deref(), Some("#00AE42"));
        assert_eq!(parse_color("kariert"), None);
    }
}
