//! Printables GraphQL client. Call only from worker threads.
//!
//! Printables uses a public GraphQL endpoint — no API key is required for
//! browsing and searching. File downloads use direct CDN URLs; a 401/403
//! means the file requires a Printables account (use the web URL instead).

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};
use ureq::Agent;
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

use super::models::{Model, ModelDetails, ModelFile, ModelUser, SearchResult};
use crate::engine::thingiverse::api::{safe_file_name};

pub const BASE_URL: &str = "https://api.printables.com/graphql/";

#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    #[error("Suche fehlgeschlagen: {0} / Search failed: {0}")]
    GraphQl(String),
    #[error("Zugriff verweigert. Datei erfordert ein Printables-Konto. / Access denied. File requires a Printables account.")]
    Forbidden,
    #[error("Nicht gefunden. / Not found.")]
    NotFound,
    #[error("Serverfehler {status}: {message}")]
    Http { status: u16, message: String },
    #[error("Netzwerkfehler: {0} / Network error: {0}")]
    Network(String),
    #[error("Unerwartete Antwort: {0} / Unexpected response: {0}")]
    Decode(String),
    #[error("Dateifehler: {0} / File error: {0}")]
    Io(#[from] io::Error),
    #[error("Diese Datei hat keinen Downloadlink. Öffne das Modell im Browser. / This file has no download link. Open the model in the browser.")]
    NoDownloadUrl,
}

impl From<ureq::Error> for ApiError {
    fn from(e: ureq::Error) -> Self {
        match e {
            ureq::Error::Json(e) => ApiError::Decode(e.to_string()),
            ureq::Error::Io(e) => ApiError::Network(e.to_string()),
            other => ApiError::Network(other.to_string()),
        }
    }
}

pub type Result<T> = std::result::Result<T, ApiError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchSort {
    Relevant,
    Newest,
    Popular,
    MostMakes,
}

impl SearchSort {
    pub const ALL: [Self; 4] = [Self::Relevant, Self::Newest, Self::Popular, Self::MostMakes];

    pub fn api_value(self) -> &'static str {
        match self {
            Self::Relevant => "relevant",
            Self::Newest => "datePublished",
            Self::Popular => "likes",
            Self::MostMakes => "makes",
        }
    }

    pub fn label(self) -> &'static str {
        use crate::engine::i18n::tr;
        match self {
            Self::Relevant => tr("Relevanz", "Relevant"),
            Self::Newest => tr("Neueste", "Newest"),
            Self::Popular => tr("Beliebteste", "Most popular"),
            Self::MostMakes => tr("Meiste Makes", "Most makes"),
        }
    }
}

fn make_agent() -> Agent {
    let tls = TlsConfig::builder().provider(TlsProvider::Rustls).root_certs(RootCerts::PlatformVerifier).build();
    Agent::config_builder()
        .tls_config(tls)
        .max_redirects(10)
        .http_status_as_error(false)
        .https_only(true)
        .user_agent(concat!("bambu-access/", env!("CARGO_PKG_VERSION")))
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        .timeout_recv_body(Some(Duration::from_secs(60)))
        .build()
        .into()
}

fn make_download_agent() -> Agent {
    let tls = TlsConfig::builder().provider(TlsProvider::Rustls).root_certs(RootCerts::PlatformVerifier).build();
    Agent::config_builder()
        .tls_config(tls)
        .max_redirects(10)
        .http_status_as_error(false)
        .https_only(false) // some CDN redirects may use http
        .user_agent(concat!("bambu-access/", env!("CARGO_PKG_VERSION")))
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        .timeout_recv_body(None) // unlimited for file downloads
        .build()
        .into()
}

#[derive(Clone)]
pub struct Client {
    agent: Agent,
    download_agent: Agent,
    token: String,
}

impl Client {
    pub fn new(token: impl Into<String>) -> Self {
        Self { agent: make_agent(), download_agent: make_download_agent(), token: token.into() }
    }

    fn auth(&self) -> String {
        format!("Bearer {}", self.token.trim())
    }

    fn gql(&self, query: &str, variables: Value) -> Result<Value> {
        let body = json!({ "query": query, "variables": variables });
        let mut resp = self
            .agent
            .post(BASE_URL)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json")
            .header("Authorization", self.auth())
            .send_json(body)?;
        let status = resp.status().as_u16();
        let text = resp.body_mut().with_config().limit(10 * 1024 * 1024).read_to_string()?;
        match status {
            200..=299 => {}
            401 | 403 => return Err(ApiError::Forbidden),
            404 => return Err(ApiError::NotFound),
            s => return Err(ApiError::Http { status: s, message: text.chars().take(200).collect() }),
        }
        let v: Value = serde_json::from_str(&text).map_err(|e| ApiError::Decode(e.to_string()))?;
        if let Some(errors) = v.get("errors").and_then(|e| e.as_array()) {
            let msg = errors
                .first()
                .and_then(|e| e.get("message").and_then(|m| m.as_str()))
                .unwrap_or("unknown error");
            return Err(ApiError::GraphQl(msg.to_string()));
        }
        Ok(v["data"].clone())
    }

    pub fn search(&self, term: &str, sort: SearchSort, offset: u32, limit: u32) -> Result<SearchResult> {
        let data = self.gql(
            r#"
            query SearchPrints($query: String!, $limit: Int!, $offset: Int!, $ordering: String) {
              prints(query: $query, limit: $limit, offset: $offset, ordering: $ordering) {
                id name slug likesCount makesCount
                user { handle publicUsername }
              }
            }"#,
            json!({
                "query": term.trim(),
                "limit": limit,
                "offset": offset,
                "ordering": sort.api_value(),
            }),
        )?;
        let items: Vec<Model> = data["prints"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| serde_json::from_value(v.clone()).ok())
                    .collect()
            })
            .unwrap_or_default();
        let total = if items.len() as u32 >= limit { None } else { Some(offset as u64 + items.len() as u64) };
        Ok(SearchResult { term: term.to_string(), offset, per_page: limit, total, items })
    }

    pub fn details(&self, id: u64) -> Result<ModelDetails> {
        let data = self.gql(
            r#"
            query PrintDetail($id: ID!) {
              print(id: $id) {
                id name slug description likesCount makesCount
                user { handle publicUsername }
                stls {
                  id name fileSize downloadUrl
                }
              }
            }"#,
            json!({ "id": id.to_string() }),
        )?;
        let model: Model = serde_json::from_value(data["print"].clone())
            .map_err(|e| ApiError::Decode(e.to_string()))?;
        let files: Vec<ModelFile> = data["print"]["stls"]
            .as_array()
            .map(|arr| arr.iter().filter_map(|v| serde_json::from_value(v.clone()).ok()).collect())
            .unwrap_or_default();
        Ok(ModelDetails { model, files })
    }

    /// Ask the API for a signed download URL for a given STL id.
    fn download_url_for(&self, stl_id: u64, filename: &str) -> Result<String> {
        // Try a known CDN pattern first (works for many public prints)
        // If that returns 404/403 we fall back to the browser URL.
        // A proper `generateDownloadLink` mutation would need a valid token.
        let cdn = format!(
            "https://media.printables.com/media/prints/stls/{stl_id}/{filename}"
        );
        Ok(cdn)
    }

    pub fn download_file(
        &self,
        file: &ModelFile,
        dir: &Path,
        mut progress: impl FnMut(u64, Option<u64>),
    ) -> Result<PathBuf> {
        let url = match &file.download_url {
            Some(u) if !u.is_empty() => u.clone(),
            _ => match file.id {
                Some(id) => self.download_url_for(id, &file.display_name())?,
                None => return Err(ApiError::NoDownloadUrl),
            },
        };
        fs::create_dir_all(dir)?;
        let name = safe_file_name(&file.display_name());
        let dest = unique_path(dir, &name);
        let part = dest.with_extension(match dest.extension() {
            Some(e) => format!("{}.part", e.to_string_lossy()),
            None => "part".into(),
        });
        let mut resp = self.download_agent.get(&url).header("Authorization", self.auth()).call()?;
        let status = resp.status().as_u16();
        match status {
            200..=299 => {}
            401 | 403 => return Err(ApiError::Forbidden),
            404 => return Err(ApiError::NotFound),
            s => return Err(ApiError::Http { status: s, message: String::new() }),
        }
        if resp.body().mime_type() == Some("text/html") {
            return Err(ApiError::Decode("got a web page instead of the file — login may be required".into()));
        }
        let total = resp.body().content_length().or(file.file_size);
        let mut reader = resp.body_mut().as_reader();
        let mut out = File::create(&part)?;
        let mut buf = vec![0u8; 64 * 1024];
        let mut done = 0u64;
        loop {
            let n = reader.read(&mut buf).map_err(|e| ApiError::Network(e.to_string()))?;
            if n == 0 { break; }
            out.write_all(&buf[..n])?;
            done += n as u64;
            progress(done, total);
        }
        out.sync_all()?;
        fs::rename(&part, &dest)?;
        Ok(dest)
    }
}

impl Default for Client {
    fn default() -> Self {
        Self::new("")
    }
}

fn unique_path(dir: &Path, name: &str) -> PathBuf {
    let first = dir.join(name);
    if !first.exists() {
        return first;
    }
    let p = Path::new(name);
    let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = p.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    (2..=9999u32)
        .map(|n| dir.join(format!("{stem} ({n}){ext}")))
        .find(|c| !c.exists())
        .unwrap_or_else(|| dir.join(format!("{stem} (10000){ext}")))
}
