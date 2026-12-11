//! The table of all slicer settings (`assets/options.json`, see `scripts/generate-options.ps1`).

use super::i18n::{self, Lang, lang, localize, parse_num, tr};
use crate::trf;
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::LazyLock;

#[derive(Deserialize, Debug, Clone, Default)]
pub struct Text {
    pub en: String,
    pub de: Option<String>,
}

impl Text {
    pub fn get(&self) -> &str {
        match (lang(), &self.de) {
            (Lang::De, Some(de)) => de,
            _ => &self.en,
        }
    }
}

#[derive(Deserialize, Debug, Clone)]
pub struct EnumItem {
    pub value: String,
    pub en: String,
    pub de: Option<String>,
}

impl EnumItem {
    pub fn label(&self) -> &str {
        match (lang(), &self.de) {
            (Lang::De, Some(de)) => de,
            _ => &self.en,
        }
    }
}

#[derive(Deserialize, Debug, Clone)]
pub struct OptionDef {
    #[serde(rename = "type")]
    pub ty: String,
    #[serde(default)]
    pub nullable: bool,
    pub label: Text,
    pub full_label: Option<Text>,
    pub tooltip: Option<Text>,
    pub unit: Option<Text>,
    pub min: Option<f64>,
    pub max: Option<f64>,
    #[serde(default)]
    pub mode: u8,
    #[serde(default)]
    pub multiline: bool,
    #[serde(default)]
    pub open: bool,
    #[serde(default, rename = "enum")]
    pub choices: Vec<EnumItem>,
    pub default: Option<String>,
    pub scope: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Bool,
    Int,
    Float,
    Percent,
    FloatOrPercent,
    Choice,
    Text,
}

/// What a setting holds when it is not set, so that the printer value applies.
pub const NIL: &str = "nil";

impl OptionDef {
    pub fn is_vector(&self) -> bool {
        self.ty.ends_with('s') && self.ty != "coPointsGroups"
    }

    pub fn kind(&self) -> Kind {
        match self.ty.as_str() {
            "coBool" | "coBools" => Kind::Bool,
            "coInt" | "coInts" => Kind::Int,
            "coFloat" | "coFloats" => Kind::Float,
            "coPercent" | "coPercents" => Kind::Percent,
            "coFloatOrPercent" | "coFloatsOrPercents" => Kind::FloatOrPercent,
            _ if !self.choices.is_empty() && !self.open => Kind::Choice,
            _ => Kind::Text,
        }
    }

    pub fn is_gcode(&self, key: &str) -> bool {
        self.multiline || key.ends_with("_gcode") || key.ends_with("_notes")
    }

    pub fn unit(&self) -> &str {
        self.unit.as_ref().map(Text::get).unwrap_or("")
    }

    /// One value as it is shown and spoken.
    pub fn display(&self, raw: &str) -> String {
        if raw == NIL {
            return tr("Wert des Druckers", "printer value").into();
        }
        match self.kind() {
            Kind::Bool => if raw == "1" || raw == "true" { tr("ein", "on") } else { tr("aus", "off") }.into(),
            Kind::Choice => self
                .choices
                .iter()
                .find(|c| c.value == raw)
                .map(|c| c.label().to_string())
                .unwrap_or_else(|| raw.to_string()),
            Kind::Text => {
                let first = raw.lines().next().unwrap_or("");
                if first.is_empty() {
                    tr("leer", "empty").into()
                } else if raw.lines().count() > 1 {
                    trf!("{} Zeilen", "{} lines", raw.lines().count())
                } else {
                    first.into()
                }
            }
            _ => {
                let unit = self.unit();
                if raw.is_empty() {
                    tr("leer", "empty").into()
                } else if unit.is_empty() || raw.ends_with('%') {
                    localize(raw)
                } else {
                    format!("{} {unit}", localize(raw))
                }
            }
        }
    }

    /// Checks typed text and turns it into the form the slicer expects.
    pub fn parse(&self, typed: &str) -> Result<String, String> {
        let t = typed.trim();
        if t.is_empty() && self.nullable {
            return Ok(NIL.into());
        }
        let number = |s: &str| {
            parse_num(s).ok_or_else(|| trf!("„{}“ ist keine Zahl.", "“{}” is not a number.", t))
        };
        let in_range = |v: f64| match (self.min, self.max) {
            (Some(min), _) if v < min => {
                Err(trf!("Der kleinste erlaubte Wert ist {}.", "The smallest allowed value is {}.", i18n::num(min, 4)))
            }
            (_, Some(max)) if v > max => {
                Err(trf!("Der größte erlaubte Wert ist {}.", "The largest allowed value is {}.", i18n::num(max, 4)))
            }
            _ => Ok(v),
        };
        match self.kind() {
            Kind::Int => {
                let v = in_range(number(t)?)?;
                if v.fract() != 0.0 {
                    return Err(tr("Hier ist nur eine ganze Zahl erlaubt.", "Only a whole number is allowed here.").into());
                }
                Ok(format!("{v:.0}"))
            }
            Kind::Float => Ok(in_range(number(t)?)?.to_string()),
            Kind::Percent => Ok(format!("{}%", in_range(number(t.trim_end_matches('%'))?)?)),
            Kind::FloatOrPercent => match t.strip_suffix('%') {
                // min and max describe the absolute value
                Some(p) => Ok(format!("{}%", number(p)?)),
                None => Ok(in_range(number(t)?)?.to_string()),
            },
            _ => Ok(typed.replace("\r\n", "\n")),
        }
    }

    /// Value used when no profile mentions the setting.
    pub fn fallback(&self) -> Value {
        let d = if self.nullable { NIL.to_string() } else { self.default.clone().unwrap_or_default() };
        if self.is_vector() { Value::Array(vec![Value::String(d)]) } else { Value::String(d) }
    }
}

#[derive(Deserialize, Debug)]
pub struct Group {
    pub title: Text,
    pub keys: Vec<String>,
}

#[derive(Deserialize, Debug)]
pub struct Page {
    pub title: Text,
    pub groups: Vec<Group>,
}

#[derive(Deserialize, Debug)]
pub struct Layout {
    pub process: Vec<Page>,
    pub filament: Vec<Page>,
    pub machine: Vec<Page>,
}

#[derive(Deserialize, Debug)]
pub struct Table {
    pub source_version: String,
    pub options: HashMap<String, OptionDef>,
    pub layout: Layout,
}

/// The command line of Bambu Studio refuses to run these.
const UNSUPPORTED: [&str; 1] = ["post_process"];

pub static TABLE: LazyLock<Table> = LazyLock::new(|| {
    let mut t: Table = serde_json::from_str(include_str!("../../assets/options.json")).expect("assets/options.json");
    for pages in [&mut t.layout.process, &mut t.layout.filament, &mut t.layout.machine] {
        for g in pages.iter_mut().flat_map(|p| &mut p.groups) {
            g.keys.retain(|k| !UNSUPPORTED.contains(&k.as_str()));
        }
        for p in pages.iter_mut() {
            p.groups.retain(|g| !g.keys.is_empty());
        }
    }
    t
});

pub fn def(key: &str) -> Option<&'static OptionDef> {
    TABLE.options.get(key)
}

/// Splits a profile value into its elements; most settings have exactly one.
pub fn elements(v: &Value) -> Vec<String> {
    let one = |v: &Value| v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string());
    match v {
        Value::Array(a) => a.iter().map(one).collect(),
        v => vec![one(v)],
    }
}

/// A profile value the way the slicer writes it on a single line.
pub fn serialize(v: &Value) -> String {
    elements(v).join(",")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_is_complete() {
        for pages in [&TABLE.layout.process, &TABLE.layout.filament, &TABLE.layout.machine] {
            assert!(!pages.is_empty());
            for k in pages.iter().flat_map(|p| &p.groups).flat_map(|g| &g.keys) {
                let d = def(k).unwrap_or_else(|| panic!("{k} missing"));
                assert!(!d.label.en.trim().is_empty(), "{k} has no label");
                assert!(d.label.de.as_deref().is_some_and(|s| !s.trim().is_empty()), "{k} has no German label");
                assert!(!d.ty.starts_with("coEnum") || !d.choices.is_empty(), "{k} has no choices");
            }
        }
    }

    #[test]
    fn values_are_checked() {
        let lh = def("layer_height").unwrap();
        assert_eq!(lh.parse("0,16").unwrap(), "0.16");
        assert!(lh.parse("dick").is_err());
        let walls = def("wall_loops").unwrap();
        assert_eq!(walls.parse("3").unwrap(), "3");
        assert!(walls.parse("2,5").is_err());
        assert!(walls.parse("-1").is_err());
        let infill = def("sparse_infill_density").unwrap();
        assert_eq!(infill.parse("15").unwrap(), "15%");
        assert_eq!(infill.parse("15 %").unwrap(), "15%");
        assert!(infill.parse("101").is_err());
        assert_eq!(def("filament_retraction_length").unwrap().parse("").unwrap(), NIL);
    }
}
