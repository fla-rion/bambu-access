//! Printables.com search and details — GraphQL client and data models.

pub mod api;
pub mod models;

pub use api::{Client, SearchSort};
pub use models::{ModelDetails, ModelFile, SearchResult};
