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
    /// Thingiverse API token. It grants full API access to the user's account, so it is
    /// never written as it is: only older versions stored it here in plain text.
    #[serde(skip_serializing)]
    thingiverse_token: Option<String>,
    /// The token as `platform::protect_secret` stores it: encrypted for the Windows user
    /// (DPAPI), or a note that it is in the macOS keychain. After loading it is only kept if
    /// it could not be read, so that a refused keychain prompt does not delete the token.
    thingiverse_token_protected: Option<String>,
    /// Releases to update from; None until chosen, then the channel of the build counts.
    pub update_channel: Option<Channel>,
    /// Look for an update at every start.
    pub check_updates: bool,
    /// The build that ran last (`update::describe_build`), to say after an update that it happened.
    pub last_build: Option<String>,
    /// Id of the printer last chosen for printing or on the printer tab. Also tells that
    /// printing through Bambu Cloud is in use, so the connection is prepared at start.
    pub last_printer: String,
}

impl Config {
    pub fn channel(&self) -> Channel {
        self.update_channel.unwrap_or_else(Channel::of_build)
    }

    pub fn thingiverse_token(&self) -> Option<String> {
        self.thingiverse_token.clone()
    }

    /// Signs in with a token, or out with None. Saved encrypted by `save`.
    pub fn set_thingiverse_token(&mut self, token: Option<String>) {
        self.thingiverse_token = token;
        self.thingiverse_token_protected = None;
    }
}

impl Default for Config {
    fn default() -> Self {
        let docs = platform::documents_dir();
        Self { lang: None, studio_path: String::new(), output_dir: docs.join("Bambu Access"), level: 0, last: None, thingiverse_token: None, thingiverse_token_protected: None, update_channel: None, check_updates: true, last_build: None, last_printer: String::new() }
    }
}

/// Per-platform app data directory, or the folder in BAMBU_ACCESS_DATA for tests.
pub fn dir() -> PathBuf {
    if let Some(d) = std::env::var_os("BAMBU_ACCESS_DATA") {
        return d.into();
    }
    platform::app_data_dir()
}

/// Name of the Thingiverse token for `platform::protect_secret`.
const TOKEN_NAME: &str = "thingiverse-token";

impl Config {
    pub fn load() -> Self {
        Self::load_from(&dir().join("config.json"))
    }

    pub fn save(&self) -> std::io::Result<()> {
        fs::create_dir_all(dir())?;
        self.save_to(&dir().join("config.json"))
    }

    fn load_from(file: &Path) -> Self {
        let mut c: Self = fs::read_to_string(file).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        match c.thingiverse_token_protected.as_deref() {
            Some(stored) => {
                c.thingiverse_token = platform::reveal_secret(TOKEN_NAME, stored);
                if c.thingiverse_token.is_some() {
                    c.thingiverse_token_protected = None;
                }
            }
            // a token in plain text from an older version: encrypt it at once
            None if c.thingiverse_token.is_some() => {
                let _ = c.save_to(file);
            }
            None => {}
        }
        c
    }

    fn save_to(&self, file: &Path) -> std::io::Result<()> {
        let mut stored = self.clone();
        stored.thingiverse_token_protected = match &self.thingiverse_token {
            // if that fails the token is not kept, and the user signs in again next time
            Some(token) => platform::protect_secret(TOKEN_NAME, token),
            // could not be read at the start: leave it for the next start
            None if self.thingiverse_token_protected.is_some() => self.thingiverse_token_protected.clone(),
            None => {
                platform::forget_secret(TOKEN_NAME);
                None
            }
        };
        // a half-written file would lose every option and the token at the next start
        super::write_whole(file, serde_json::to_string_pretty(&stored)?)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_is_never_written_in_plain_text() {
        let file = std::env::temp_dir().join(format!("bambu-access-config-{}.json", std::process::id()));
        // as older versions wrote it
        fs::write(&file, r#"{"thingiverse_token": "geheim-1234"}"#).unwrap();
        let c = Config::load_from(&file);
        assert_eq!(c.thingiverse_token().as_deref(), Some("geheim-1234"));
        let text = fs::read_to_string(&file).unwrap();
        assert!(!text.contains("geheim-1234") && text.contains("thingiverse_token_protected"), "{text}");
        // and it comes back
        assert_eq!(Config::load_from(&file).thingiverse_token().as_deref(), Some("geheim-1234"));

        let mut c = c;
        c.set_thingiverse_token(None);
        c.save_to(&file).unwrap();
        let back = Config::load_from(&file);
        assert_eq!(back.thingiverse_token(), None);
        assert!(!fs::read_to_string(&file).unwrap().contains("thingiverse_token_protected\": \""));
        fs::remove_file(file).unwrap();
    }
}
