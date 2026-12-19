//! Blocking Thingiverse REST client. Call only from worker threads.
//!
//! Adapted from TV-Blind (https://github.com/garo-pro/tvb), MIT licence.
//! Key difference from native-tls: rustls is used intentionally — Cloudflare
//! in front of Thingiverse filters bots by TLS fingerprint and answers
//! native-tls with 403 challenges. rustls passes today.

use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::de::DeserializeOwned;
use ureq::Agent;
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

use super::models::{Image, SearchPage, Thing, ThingDetails, ThingFile, lenient_vec};

pub const BASE_URL: &str = "https://api.thingiverse.com";
/// Largest file that is downloaded, so that a wrong answer cannot fill the drive.
const MAX_DOWNLOAD: u64 = 2 << 30;

#[derive(Debug)]
pub enum ApiError {
    Unauthorized,
    Forbidden,
    NotFound,
    RateLimited,
    Http { status: u16, message: String },
    Network(String),
    Decode(String),
    Io(io::Error),
    NoDownloadUrl,
    Blocked,
    TooLarge,
}

/// In the language that is set, like every other text a screen reader speaks.
impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use crate::engine::i18n::tr;
        use crate::trf;
        let text = match self {
            Self::Unauthorized => tr("API-Token wurde abgelehnt. Gib ihn erneut ein.", "API token was rejected. Enter it again.").into(),
            Self::Forbidden => tr("Zugriff verweigert.", "Access forbidden.").into(),
            Self::NotFound => tr("Nicht gefunden.", "Not found.").into(),
            Self::RateLimited => tr("Thingiverse drosselt die Anfragen. Warte eine Minute.", "Thingiverse is rate-limiting. Wait a minute.").into(),
            Self::Http { status, message } => trf!("Serverfehler {}: {}", "Server error {}: {}", status, message),
            Self::Network(m) => trf!("Netzwerkfehler: {}", "Network error: {}", m),
            Self::Decode(m) => trf!("Unerwartete Antwort: {}", "Unexpected response: {}", m),
            Self::Io(e) => trf!("Dateifehler: {}", "File error: {}", e),
            Self::NoDownloadUrl => tr("Diese Datei hat keinen Downloadlink.", "This file has no download link.").into(),
            Self::Blocked => tr(
                "Cloudflare hat die Anfrage blockiert. Warte kurz und versuche es erneut.",
                "Cloudflare blocked the request. Wait and try again.",
            )
            .into(),
            Self::TooLarge => tr(
                "Die Datei ist größer als 2 GB und wird nicht geladen.",
                "The file is larger than 2 GB and is not downloaded.",
            )
            .into(),
        };
        f.write_str(&text)
    }
}

impl std::error::Error for ApiError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for ApiError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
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

/// Sort order for `search_things`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchSort {
    Relevant,
    Popular,
    MostMakes,
    Newest,
}

impl SearchSort {
    pub const ALL: [Self; 4] = [Self::Relevant, Self::Popular, Self::MostMakes, Self::Newest];

    pub fn api_value(self) -> &'static str {
        match self {
            Self::Relevant => "relevant",
            Self::Popular => "popular",
            Self::MostMakes => "makes",
            Self::Newest => "newest",
        }
    }

    pub fn label(self) -> &'static str {
        use crate::engine::i18n::tr;
        match self {
            Self::Relevant => tr("Relevanz", "Relevant"),
            Self::Popular => tr("Beliebteste", "Most popular"),
            Self::MostMakes => tr("Meiste Makes", "Most makes"),
            Self::Newest => tr("Neueste", "Newest"),
        }
    }
}

/// Cloneable handle; the underlying agent shares its connection pool.
#[derive(Clone)]
pub struct Client {
    agent: Agent,
    download_agent: Agent,
    token: String,
}

pub(super) fn agent(recv_timeout: Option<Duration>) -> Agent {
    agent_with_redirects(recv_timeout, 10)
}

fn agent_with_redirects(recv_timeout: Option<Duration>, max_redirects: u32) -> Agent {
    let tls = TlsConfig::builder().provider(TlsProvider::Rustls).root_certs(RootCerts::PlatformVerifier).build();
    Agent::config_builder()
        .tls_config(tls)
        .max_redirects(max_redirects)
        .http_status_as_error(false)
        .https_only(true)
        .user_agent(concat!("bambu-access/", env!("CARGO_PKG_VERSION")))
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        .timeout_recv_body(recv_timeout)
        .build()
        .into()
}

fn encode_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => { let _ = write!(out, "%{b:02X}"); }
        }
    }
    out
}

fn error_message(body: &str) -> String {
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(body) {
        for key in ["error", "message", "detail"] {
            if let Some(s) = v.get(key).and_then(|m| m.as_str()) {
                return s.to_string();
            }
        }
    }
    let text = body.trim();
    if text.starts_with('<') || text.is_empty() { "no details".to_string() } else { text.chars().take(200).collect() }
}

pub(super) fn is_challenge<B>(resp: &ureq::http::Response<B>) -> bool {
    resp.headers().get("cf-mitigated").is_some_and(|v| v == "challenge")
}

pub(super) fn check_status(status: u16, body: impl FnOnce() -> String) -> Result<()> {
    match status {
        200..=299 => Ok(()),
        401 => Err(ApiError::Unauthorized),
        403 => Err(ApiError::Forbidden),
        404 => Err(ApiError::NotFound),
        429 => Err(ApiError::RateLimited),
        s => Err(ApiError::Http { status: s, message: error_message(&body()) }),
    }
}

impl Client {
    pub fn new(token: impl Into<String>) -> Self {
        Self {
            agent: agent(Some(Duration::from_secs(60))),
            download_agent: agent_with_redirects(None, 0),
            token: token.into(),
        }
    }

    fn auth(&self) -> String {
        format!("Bearer {}", self.token.trim())
    }

    fn get_json<T: DeserializeOwned>(&self, path: &str, query: &[(&str, String)]) -> Result<T> {
        let mut req = self
            .agent
            .get(format!("{BASE_URL}{path}"))
            .header("Authorization", self.auth())
            .header("Accept", "application/json");
        for (k, v) in query {
            req = req.query(*k, v);
        }
        let mut resp = req.call()?;
        if is_challenge(&resp) {
            return Err(ApiError::Blocked);
        }
        let status = resp.status().as_u16();
        let text = resp.body_mut().with_config().limit(20 * 1024 * 1024).read_to_string()?;
        check_status(status, || text.clone())?;
        serde_json::from_str(&text).map_err(|e| ApiError::Decode(e.to_string()))
    }

    /// `GET /search/{term}/?type=things`. `page` is 1-based.
    pub fn search_things(&self, term: &str, sort: SearchSort, page: u32, per_page: u32) -> Result<SearchPage> {
        let path = format!("/search/{}/", encode_segment(term.trim()));
        let v: serde_json::Value = self.get_json(
            &path,
            &[
                ("type", "things".into()),
                ("page", page.to_string()),
                ("per_page", per_page.to_string()),
                ("sort", sort.api_value().into()),
            ],
        )?;
        let (total, hits) = match v {
            serde_json::Value::Array(_) => (None, v),
            serde_json::Value::Object(mut o) => {
                let total = o.get("total").and_then(|t| t.as_u64().or_else(|| t.as_str()?.parse().ok()));
                (total, o.remove("hits").unwrap_or_default())
            }
            _ => (None, serde_json::Value::Null),
        };
        let hits: Vec<Thing> = lenient_vec(hits).map_err(|e| ApiError::Decode(e.to_string()))?;
        Ok(SearchPage { term: term.to_string(), page, per_page, total, hits })
    }

    pub fn me(&self) -> Result<super::models::User> {
        self.get_json("/users/me", &[])
    }

    pub fn thing(&self, id: u64) -> Result<Thing> {
        self.get_json(&format!("/things/{id}"), &[])
    }

    pub fn files(&self, thing_id: u64) -> Result<Vec<ThingFile>> {
        let v: serde_json::Value = self.get_json(&format!("/things/{thing_id}/files"), &[])?;
        lenient_vec(v).map_err(|e| ApiError::Decode(e.to_string()))
    }

    pub fn images(&self, thing_id: u64) -> Result<Vec<Image>> {
        let v: serde_json::Value = self.get_json(&format!("/things/{thing_id}/images"), &[])?;
        lenient_vec(v).map_err(|e| ApiError::Decode(e.to_string()))
    }

    pub fn details(&self, id: u64) -> Result<ThingDetails> {
        let thing = self.thing(id)?;
        let files = self.files(id)?;
        let images = self.images(id).unwrap_or_default();
        Ok(ThingDetails { thing, files, images })
    }

    pub fn download_file(
        &self,
        file: &ThingFile,
        dir: &Path,
        mut progress: impl FnMut(u64, Option<u64>),
    ) -> Result<PathBuf> {
        fs::create_dir_all(dir)?;
        let name = safe_file_name(&file.display_name());
        let dest = unique_path(dir, &name);
        let part = dest.with_extension(match dest.extension() {
            Some(e) => format!("{}.part", e.to_string_lossy()),
            None => "part".into(),
        });

        let mut candidates: Vec<(String, bool)> = Vec::new();
        if let Some(id) = file.id {
            candidates.push((format!("{BASE_URL}/files/{id}/download"), true));
        }
        for u in [&file.direct_url, &file.public_url, &file.download_url].into_iter().flatten() {
            candidates.push((u.clone(), u.starts_with(BASE_URL)));
        }
        if candidates.is_empty() {
            return Err(ApiError::NoDownloadUrl);
        }

        let mut last_err = ApiError::NoDownloadUrl;
        for (url, with_auth) in candidates {
            match self.fetch_to(&url, with_auth, &part, file.size, &mut progress) {
                Ok(()) => {
                    fs::rename(&part, &dest)?;
                    return Ok(dest);
                }
                // the other addresses lead to the same file and would be refused as well
                Err(e @ (ApiError::Blocked | ApiError::Unauthorized | ApiError::Forbidden | ApiError::TooLarge)) => {
                    let _ = fs::remove_file(&part);
                    return Err(e);
                }
                Err(e) => {
                    last_err = e;
                    let _ = fs::remove_file(&part);
                }
            }
        }
        Err(last_err)
    }

    fn fetch_to(
        &self,
        url: &str,
        with_auth: bool,
        part: &Path,
        size_hint: Option<u64>,
        progress: &mut impl FnMut(u64, Option<u64>),
    ) -> Result<()> {
        let mut url = url.to_string();
        let mut resp = None;
        for _ in 0..=5 {
            let mut req = self.download_agent.get(&url);
            if with_auth && is_api_url(&url) {
                req = req.header("Authorization", self.auth());
            }
            let r = req.call()?;
            if !r.status().is_redirection() {
                resp = Some(r);
                break;
            }
            let location = r
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| ApiError::Decode("redirect without location".into()))?;
            url = resolve_redirect(&url, location)?;
        }
        let mut resp = resp.ok_or_else(|| ApiError::Network("too many redirects".into()))?;
        if is_challenge(&resp) {
            return Err(ApiError::Blocked);
        }
        check_status(resp.status().as_u16(), String::new)?;
        if resp.body().mime_type() == Some("text/html") {
            return Err(ApiError::Decode("got a web page instead of the file".into()));
        }
        let total = resp.body().content_length().or(size_hint);
        if total.is_some_and(|t| t > MAX_DOWNLOAD) {
            return Err(ApiError::TooLarge);
        }
        let mut reader = resp.body_mut().as_reader();
        let mut out = File::create(part)?;
        let mut buf = vec![0u8; 64 * 1024];
        let mut done = 0u64;
        loop {
            let n = reader.read(&mut buf).map_err(|e| ApiError::Network(e.to_string()))?;
            if n == 0 { break; }
            done += n as u64;
            if done > MAX_DOWNLOAD {
                return Err(ApiError::TooLarge);
            }
            out.write_all(&buf[..n])?;
            progress(done, total);
        }
        out.sync_all()?;
        Ok(())
    }
}

fn is_api_url(url: &str) -> bool {
    url.starts_with(BASE_URL) && matches!(url.as_bytes().get(BASE_URL.len()), None | Some(b'/' | b'?'))
}

fn resolve_redirect(current: &str, location: &str) -> Result<String> {
    let next = if location.starts_with("https://") {
        location.to_string()
    } else if location.starts_with('/') && !location.starts_with("//") {
        let host_end = current.get(8..).and_then(|rest| rest.find('/')).map_or(current.len(), |i| i + 8);
        format!("{}{location}", &current[..host_end])
    } else {
        return Err(ApiError::Decode("unsupported redirect".into()));
    };
    Ok(next)
}

pub fn safe_file_name(name: &str) -> String {
    let bad: &[char] = &['/', '\\', ':', '*', '?', '"', '<', '>', '|', '\0'];
    let s: String = name.trim().chars().map(|c| if bad.contains(&c) || c.is_control() { '_' } else { c }).collect();
    let s = s.trim_matches(['.', ' ', '_']).to_string();
    if s.is_empty() {
        "download".to_string()
    } else if crate::engine::presets::is_device_name(&s) {
        format!("_{s}")
    } else {
        s
    }
}

pub fn unique_path(dir: &Path, name: &str) -> PathBuf {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names_stay_in_the_folder() {
        assert_eq!(safe_file_name("../../evil.stl"), "evil.stl");
        assert_eq!(safe_file_name("C:\\Windows\\x.stl"), "C__Windows_x.stl");
        assert_eq!(safe_file_name(".."), "download");
        assert_eq!(safe_file_name("con.stl"), "_con.stl");
        assert_eq!(safe_file_name("LPT1"), "_LPT1");
        assert_eq!(safe_file_name("console.stl"), "console.stl");
        assert_eq!(safe_file_name("COM10.stl"), "COM10.stl");
    }

    #[test]
    fn token_goes_to_the_api_only() {
        assert!(is_api_url("https://api.thingiverse.com/files/1"));
        assert!(!is_api_url("https://api.thingiverse.com.evil.example/files/1"));
        assert!(!is_api_url("https://api.thingiverse.com@evil.example/"));
    }
}
