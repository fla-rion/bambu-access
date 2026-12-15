//! Printables GraphQL client. Call only from worker threads.
//!
//! The endpoint is public: searching and reading details need neither an
//! account nor a key. Downloads are different: `getDownloadLink` answers
//! `turnstile_verification_failed` outside a browser, so files are
//! downloaded on the website.

use std::time::Duration;

use serde_json::{Value, json};
use ureq::Agent;
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

use super::models::{Model, ModelDetails, ModelFile, SearchResult};

pub const BASE_URL: &str = "https://api.printables.com/graphql/";

#[derive(Debug)]
pub enum ApiError {
    GraphQl(String),
    Forbidden,
    NotFound,
    Http { status: u16, message: String },
    Network(String),
    Decode(String),
}

/// In the language that is set, like every other text a screen reader speaks.
impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use crate::engine::i18n::tr;
        use crate::trf;
        let text = match self {
            Self::GraphQl(m) => trf!("Printables meldet: {}", "Printables says: {}", m),
            Self::Forbidden => tr("Zugriff verweigert.", "Access denied.").into(),
            Self::NotFound => tr("Nicht gefunden.", "Not found.").into(),
            Self::Http { status, message } => trf!("Serverfehler {}: {}", "Server error {}: {}", status, message),
            Self::Network(m) => trf!("Netzwerkfehler: {}", "Network error: {}", m),
            Self::Decode(m) => trf!("Unerwartete Antwort: {}", "Unexpected response: {}", m),
        };
        f.write_str(&text)
    }
}

impl std::error::Error for ApiError {}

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

    /// Values of the `SearchChoicesEnum` of the API.
    pub fn api_value(self) -> &'static str {
        match self {
            Self::Relevant => "best_match",
            Self::Newest => "latest",
            Self::Popular => "popular",
            Self::MostMakes => "makes_count",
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

#[derive(Clone)]
pub struct Client {
    agent: Agent,
}

impl Client {
    pub fn new() -> Self {
        Self { agent: make_agent() }
    }

    fn gql(&self, query: &str, variables: Value) -> Result<Value> {
        let body = json!({ "query": query, "variables": variables });
        let mut resp = self
            .agent
            .post(BASE_URL)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json")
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
            query SearchPrints($query: String!, $limit: Int, $offset: Int, $ordering: SearchChoicesEnum) {
              searchPrints2(query: $query, limit: $limit, offset: $offset, ordering: $ordering) {
                totalCount
                items {
                  id name slug likesCount makesCount
                  user { handle publicUsername }
                }
              }
            }"#,
            json!({
                "query": term.trim(),
                "limit": limit,
                "offset": offset,
                "ordering": sort.api_value(),
            }),
        )?;
        let items: Vec<Model> = data["searchPrints2"]["items"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| serde_json::from_value(v.clone()).ok())
                    .collect()
            })
            .unwrap_or_default();
        let total = data["searchPrints2"]["totalCount"].as_u64();
        Ok(SearchResult { term: term.to_string(), offset, per_page: limit, total, items })
    }

    pub fn details(&self, id: u64) -> Result<ModelDetails> {
        let data = self.gql(
            r#"
            query PrintDetail($id: ID!) {
              print(id: $id) {
                id name slug description likesCount makesCount
                user { handle publicUsername }
                stls { id name fileSize }
              }
            }"#,
            json!({ "id": id.to_string() }),
        )?;
        if data["print"].is_null() {
            return Err(ApiError::NotFound);
        }
        let model: Model = serde_json::from_value(data["print"].clone())
            .map_err(|e| ApiError::Decode(e.to_string()))?;
        let files: Vec<ModelFile> = data["print"]["stls"]
            .as_array()
            .map(|arr| arr.iter().filter_map(|v| serde_json::from_value(v.clone()).ok()).collect())
            .unwrap_or_default();
        Ok(ModelDetails { model, files })
    }
}

impl Default for Client {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Needs the network: `cargo test --release --lib printables -- --ignored`
    #[test]
    #[ignore]
    fn search_and_details_work_without_a_key() {
        let client = Client::new();
        for sort in SearchSort::ALL {
            let page = client.search("benchy", sort, 0, 5).unwrap();
            assert_eq!(page.items.len(), 5, "{sort:?}");
            assert!(page.has_more(), "{sort:?}");
        }
        let first = client.search("benchy", SearchSort::Relevant, 0, 1).unwrap();
        let next = client.search("benchy", SearchSort::Relevant, 1, 1).unwrap();
        assert_ne!(first.items[0].id, next.items[0].id);
        let details = client.details(3161).unwrap();
        assert!(details.model.title().to_lowercase().contains("benchy"));
        assert!(details.files.iter().any(|f| f.display_name().ends_with(".stl") && f.file_size.is_some()));
        assert!(matches!(client.details(999_999_999), Err(ApiError::NotFound)));
    }
}
