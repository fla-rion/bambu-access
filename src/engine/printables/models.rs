//! Data types for Printables GraphQL responses.
//!
//! All fields are optional — GraphQL schemas evolve and production data
//! occasionally omits declared fields. `#[serde(default)]` on every struct
//! and `Option<T>` on every field prevents a single missing key from
//! discarding an entire result.

use serde::{Deserialize, Serialize};

fn lenient_u64<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<u64>, D::Error> {
    let v = Option::<serde_json::Value>::deserialize(d)?;
    Ok(match v {
        Some(serde_json::Value::Number(n)) => n.as_u64(),
        Some(serde_json::Value::String(s)) => s.trim().parse().ok(),
        _ => None,
    })
}

fn lenient_string<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    let v = Option::<serde_json::Value>::deserialize(d)?;
    Ok(match v {
        Some(serde_json::Value::String(s)) if !s.trim().is_empty() => Some(s),
        Some(serde_json::Value::Number(n)) => Some(n.to_string()),
        _ => None,
    })
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ModelUser {
    #[serde(deserialize_with = "lenient_string")]
    pub handle: Option<String>,
    #[serde(rename = "publicUsername", deserialize_with = "lenient_string")]
    pub public_username: Option<String>,
}

impl ModelUser {
    pub fn display_name(&self) -> Option<String> {
        self.public_username.clone().or_else(|| self.handle.clone())
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Model {
    #[serde(deserialize_with = "lenient_u64")]
    pub id: Option<u64>,
    #[serde(deserialize_with = "lenient_string")]
    pub name: Option<String>,
    #[serde(deserialize_with = "lenient_string")]
    pub slug: Option<String>,
    #[serde(rename = "likesCount", deserialize_with = "lenient_u64")]
    pub likes_count: Option<u64>,
    #[serde(rename = "makesCount", deserialize_with = "lenient_u64")]
    pub makes_count: Option<u64>,
    pub user: Option<ModelUser>,
    #[serde(deserialize_with = "lenient_string")]
    pub description: Option<String>,
}

impl Model {
    pub fn title(&self) -> String {
        match (&self.name, self.id) {
            (Some(n), _) => n.trim().to_string(),
            (None, Some(id)) => format!("Model {id}"),
            (None, None) => "Untitled".to_string(),
        }
    }

    pub fn creator_name(&self) -> String {
        self.user.as_ref().and_then(ModelUser::display_name).unwrap_or_else(|| "?".to_string())
    }

    pub fn web_url(&self) -> Option<String> {
        match (self.id, &self.slug) {
            (Some(id), Some(slug)) if !slug.is_empty() => {
                Some(format!("https://www.printables.com/model/{id}-{slug}"))
            }
            (Some(id), _) => Some(format!("https://www.printables.com/model/{id}")),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ModelFile {
    #[serde(deserialize_with = "lenient_u64")]
    pub id: Option<u64>,
    #[serde(deserialize_with = "lenient_string")]
    pub name: Option<String>,
    #[serde(rename = "fileSize", deserialize_with = "lenient_u64")]
    pub file_size: Option<u64>,
    /// Direct CDN download URL, if the API returns it.
    #[serde(rename = "downloadUrl", deserialize_with = "lenient_string")]
    pub download_url: Option<String>,
    /// Nested inside displayProperties.
    #[serde(rename = "filePreviewPath", deserialize_with = "lenient_string")]
    pub file_preview_path: Option<String>,
}

impl ModelFile {
    pub fn display_name(&self) -> String {
        self.name.clone()
            .or_else(|| self.id.map(|id| format!("file-{id}")))
            .unwrap_or_else(|| "file".to_string())
    }

    pub fn size_text(&self) -> String {
        match self.file_size {
            Some(b) if b >= 1024 * 1024 => format!("{:.1} MB", b as f64 / (1024.0 * 1024.0)),
            Some(b) if b >= 1024 => format!("{:.1} kB", b as f64 / 1024.0),
            Some(b) => format!("{b} B"),
            None => "?".to_string(),
        }
    }

    pub fn is_model(&self) -> bool {
        let name = self.display_name().to_lowercase();
        name.ends_with(".stl") || name.ends_with(".obj") || name.ends_with(".3mf")
    }

    /// Best available download URL: explicit field first, then CDN path constructed from id+name.
    pub fn best_download_url(&self) -> Option<String> {
        if let Some(url) = &self.download_url {
            if !url.is_empty() {
                return Some(url.clone());
            }
        }
        // Fallback: construct media CDN URL from file id and name
        if let (Some(id), Some(name)) = (self.id, &self.name) {
            return Some(format!(
                "https://media.printables.com/media/prints/stls/{id}/{name}"
            ));
        }
        None
    }
}

/// One page / batch of search results.
#[derive(Debug, Clone, Default)]
pub struct SearchResult {
    pub term: String,
    pub offset: u32,
    pub per_page: u32,
    pub total: Option<u64>,
    pub items: Vec<Model>,
}

impl SearchResult {
    pub fn has_more(&self) -> bool {
        match self.total {
            Some(t) => u64::from(self.offset + self.per_page) < t,
            None => u32::try_from(self.items.len()).unwrap_or(u32::MAX) >= self.per_page,
        }
    }
}

/// Full details of one model: metadata + file list.
#[derive(Debug, Clone)]
pub struct ModelDetails {
    pub model: Model,
    pub files: Vec<ModelFile>,
}

/// Strip HTML tags and decode basic entities — same logic as in thingiverse::models.
pub fn html_to_text(html: &str) -> String {
    crate::engine::thingiverse::models::html_to_text(html)
}
