//! Options of this program, and what it can learn from Bambu Studio.

use crate::platform;
use super::i18n::Lang;
use super::update::Channel;
use super::presets::{Store, Values};
use super::project::{MAX_FILAMENTS, Project, Slot};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Config {
    pub lang: Option<Lang>,
    pub studio_path: String,
    pub output_dir: PathBuf,
    /// 0 simple, 1 advanced, 3 everything
    pub level: u8,
    /// Printer, profiles and filaments of the last session, without models.
    pub last: Option<Project>,
    /// Thingiverse API token (stored in config.json; not a password but
    /// grants full API access to the user's account).
    pub thingiverse_token: Option<String>,
    /// Releases to update from; None until chosen, then the channel of the build counts.
    pub update_channel: Option<Channel>,
    /// Look for an update at every start.
    pub check_updates: bool,
}

impl Config {
    pub fn channel(&self) -> Channel {
        self.update_channel.unwrap_or_else(Channel::of_build)
    }
}

impl Default for Config {
    fn default() -> Self {
        let docs = platform::documents_dir();
        Self { lang: None, studio_path: String::new(), output_dir: docs.join("Bambu Access"), level: 0, last: None, thingiverse_token: None, update_channel: None, check_updates: true }
    }
}

/// Per-platform app data directory, or the folder in BAMBU_ACCESS_DATA for tests.
pub fn dir() -> PathBuf {
    if let Some(d) = std::env::var_os("BAMBU_ACCESS_DATA") {
        return d.into();
    }
    platform::app_data_dir()
}

impl Config {
    pub fn load() -> Self {
        fs::read_to_string(dir().join("config.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }

    pub fn save(&self) -> std::io::Result<()> {
        fs::create_dir_all(dir())?;
        fs::write(dir().join("config.json"), serde_json::to_string_pretty(self)?)
    }
}

/// Takes over printer, process, filaments and colours last used in Bambu Studio.
pub fn from_studio(store: &Store, data: &Path) -> Option<Project> {
    let text = fs::read_to_string(data.join("BambuStudio.conf")).ok()?;
    // a checksum line follows the JSON
    let json = &text[..=text.rfind('}')?];
    let conf: serde_json::Value = serde_json::from_str(json).ok()?;
    let p = &conf["presets"];
    let printer = p["machine"].as_str()?.to_string();
    if !store.printers.iter().any(|x| x.preset == printer) {
        return None;
    }
    let colors: Vec<&str> = p["filament_colors"].as_str().unwrap_or("").split(',').collect();
    let filaments = p["filaments"].as_array().into_iter().flatten().filter_map(|f| f.as_str()).enumerate();
    let filaments: Vec<Slot> = filaments
        .take(MAX_FILAMENTS)
        .map(|(i, name)| Slot {
            preset: name.into(),
            color: colors.get(i).and_then(|c| super::project::parse_color(c.get(..7)?)).unwrap_or_else(|| "#FFFFFF".into()),
            changes: Values::new(),
        })
        .collect();
    let mut out = Project { printer, process: p["process"].as_str().unwrap_or("").into(), filaments, ..Default::default() };
    super::job::repair_selection(&mut out, store);
    Some(out)
}
