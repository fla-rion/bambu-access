//! Thingiverse search and download — API client, OAuth, and data models.
//!
//! The API layer is adapted from TV-Blind (https://github.com/garo-pro/tvb),
//! MIT licence, by garo-pro. Used with attribution under AGPL-3.0 compatibility.

pub mod api;
pub mod models;
pub mod oauth;

pub use api::{Client, SearchSort};
pub use models::{SearchPage, Thing, ThingDetails, ThingFile, html_to_text};
