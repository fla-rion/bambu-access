//! Data types for Thingiverse API responses.
//!
//! Adapted from TV-Blind (https://github.com/garo-pro/tvb), MIT licence.
//!
//! The API is inconsistent: fields go missing, ids and counts arrive as either
//! numbers or strings, and nulls appear anywhere. Every field is therefore
//! optional and numeric fields go through a lenient deserialiser.

use serde::{Deserialize, Deserializer, Serialize};

fn lenient_u64<'de, D: Deserializer<'de>>(d: D) -> Result<Option<u64>, D::Error> {
    let v = Option::<serde_json::Value>::deserialize(d)?;
    Ok(match v {
        Some(serde_json::Value::Number(n)) => n.as_u64().or_else(|| {
            n.as_f64().filter(|f| f.fract() == 0.0 && *f >= 0.0).and_then(|f| format!("{f:.0}").parse().ok())
        }),
        Some(serde_json::Value::String(s)) => s.trim().parse().ok(),
        _ => None,
    })
}

fn lenient_string<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    let v = Option::<serde_json::Value>::deserialize(d)?;
    Ok(match v {
        Some(serde_json::Value::String(s)) if !s.trim().is_empty() => Some(s),
        Some(serde_json::Value::Number(n)) => Some(n.to_string()),
        _ => None,
    })
}

fn lenient_obj<'de, D, T>(d: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    let v = Option::<serde_json::Value>::deserialize(d)?;
    Ok(v.and_then(|v| serde_json::from_value(v).ok()))
}

pub(super) fn lenient_vec<'de, D, T>(d: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    let v = Option::<serde_json::Value>::deserialize(d)?;
    Ok(match v {
        Some(serde_json::Value::Array(items)) => {
            items.into_iter().filter_map(|i| serde_json::from_value(i).ok()).collect()
        }
        _ => Vec::new(),
    })
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct User {
    #[serde(deserialize_with = "lenient_u64")]
    pub id: Option<u64>,
    #[serde(deserialize_with = "lenient_string")]
    pub name: Option<String>,
    #[serde(deserialize_with = "lenient_string")]
    pub first_name: Option<String>,
    #[serde(deserialize_with = "lenient_string")]
    pub last_name: Option<String>,
    #[serde(deserialize_with = "lenient_string")]
    pub public_url: Option<String>,
}

impl User {
    pub fn display_name(&self) -> Option<String> {
        let full = [self.first_name.as_deref(), self.last_name.as_deref()]
            .into_iter()
            .flatten()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        if full.is_empty() { self.name.clone() } else { Some(full) }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Thing {
    #[serde(deserialize_with = "lenient_u64")]
    pub id: Option<u64>,
    #[serde(deserialize_with = "lenient_string")]
    pub name: Option<String>,
    #[serde(deserialize_with = "lenient_obj")]
    pub creator: Option<User>,
    #[serde(deserialize_with = "lenient_u64")]
    pub like_count: Option<u64>,
    #[serde(deserialize_with = "lenient_u64")]
    pub make_count: Option<u64>,
    #[serde(deserialize_with = "lenient_string")]
    pub public_url: Option<String>,
    #[serde(deserialize_with = "lenient_string")]
    pub description_html: Option<String>,
    #[serde(deserialize_with = "lenient_string")]
    pub instructions_html: Option<String>,
}

impl Thing {
    pub fn title(&self) -> String {
        match (&self.name, self.id) {
            (Some(n), _) => n.trim().to_string(),
            (None, Some(id)) => format!("Thing {id}"),
            (None, None) => "Untitled".to_string(),
        }
    }

    pub fn creator_name(&self) -> String {
        self.creator.as_ref().and_then(User::display_name).unwrap_or_else(|| "?".to_string())
    }

    /// The page on Thingiverse. The address from the API is only taken if it leads there,
    /// because it is handed to the system, which would also start programs or open files.
    pub fn web_url(&self) -> Option<String> {
        let safe = |u: &&String| u.starts_with("https://www.thingiverse.com/") && !u.chars().any(|c| c.is_whitespace() || c.is_control() || c == '"');
        self.public_url.as_ref().filter(safe).cloned().or_else(|| self.id.map(|id| format!("https://www.thingiverse.com/thing:{id}")))
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ThingFile {
    #[serde(deserialize_with = "lenient_u64")]
    pub id: Option<u64>,
    #[serde(deserialize_with = "lenient_string")]
    pub name: Option<String>,
    #[serde(deserialize_with = "lenient_u64")]
    pub size: Option<u64>,
    #[serde(deserialize_with = "lenient_string")]
    pub formatted_size: Option<String>,
    #[serde(deserialize_with = "lenient_string")]
    pub download_url: Option<String>,
    #[serde(deserialize_with = "lenient_string")]
    pub direct_url: Option<String>,
    #[serde(deserialize_with = "lenient_string")]
    pub public_url: Option<String>,
}

impl ThingFile {
    pub fn display_name(&self) -> String {
        self.name.clone().or_else(|| self.id.map(|id| format!("file-{id}"))).unwrap_or_else(|| "file".to_string())
    }

    pub fn size_text(&self) -> String {
        if let Some(s) = &self.formatted_size {
            return s.clone();
        }
        match self.size {
            Some(b) if b >= 1024 * 1024 => format!("{:.1} MB", b as f64 / (1024.0 * 1024.0)),
            Some(b) if b >= 1024 => format!("{:.1} kB", b as f64 / 1024.0),
            Some(b) => format!("{b} B"),
            None => "?".to_string(),
        }
    }

    /// True if this file is a 3D model that bambu-access can open.
    pub fn is_model(&self) -> bool {
        let name = self.display_name().to_lowercase();
        name.ends_with(".stl") || name.ends_with(".obj") || name.ends_with(".3mf")
    }
}

/// Thumbnail / gallery image attached to a thing.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Image {
    #[serde(deserialize_with = "lenient_u64")]
    pub id: Option<u64>,
    #[serde(deserialize_with = "lenient_string")]
    pub name: Option<String>,
}

/// All data about a single thing: metadata + files + images.
#[derive(Debug, Clone)]
pub struct ThingDetails {
    pub thing: Thing,
    pub files: Vec<ThingFile>,
    pub images: Vec<Image>,
}

/// One page of search results.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SearchPage {
    pub term: String,
    pub page: u32,
    pub per_page: u32,
    pub total: Option<u64>,
    pub hits: Vec<Thing>,
}

impl SearchPage {
    pub fn has_more(&self) -> bool {
        match self.total {
            Some(t) => u64::from(self.page) * u64::from(self.per_page) < t,
            None => u32::try_from(self.hits.len()).unwrap_or(u32::MAX) >= self.per_page,
        }
    }
}

/// Minimal plain text from an HTML fragment. Strips tags, decodes basic entities,
/// collapses whitespace — good enough for descriptions without external deps.
pub fn html_to_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut in_tag = false;
    let mut prev_space = true;
    for c in html.chars() {
        match c {
            '<' => { in_tag = true; }
            '>' => {
                in_tag = false;
                if !out.ends_with('\n') { out.push('\n'); }
                prev_space = true;
            }
            _ if in_tag => {}
            '\n' | '\r' => {
                if !prev_space { out.push(' '); }
                prev_space = true;
            }
            ' ' | '\t' => {
                if !prev_space { out.push(' '); }
                prev_space = true;
            }
            c => { out.push(c); prev_space = false; }
        }
    }
    out.replace("&amp;", "&")
       .replace("&lt;", "<")
       .replace("&gt;", ">")
       .replace("&nbsp;", "\u{00A0}")
       .replace("&quot;", "\"")
       .replace("&#39;", "'")
       .replace("&apos;", "'")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_thingiverse_pages_are_opened() {
        let thing = |u: &str| Thing { id: Some(7), public_url: Some(u.into()), ..Default::default() };
        assert_eq!(thing("https://www.thingiverse.com/thing:7").web_url().unwrap(), "https://www.thingiverse.com/thing:7");
        assert_eq!(thing("C:\\Windows\\System32\\calc.exe").web_url().unwrap(), "https://www.thingiverse.com/thing:7");
        assert_eq!(thing("file:///etc/passwd").web_url().unwrap(), "https://www.thingiverse.com/thing:7");
        assert_eq!(thing("https://www.thingiverse.com.evil.example/").web_url().unwrap(), "https://www.thingiverse.com/thing:7");
    }
}
