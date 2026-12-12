//! Accessible front end for Bambu Studio. engine works without any window.

pub mod engine;
pub mod platform;
pub mod ui;

// German texts of the updater dialogs, compiled from po/de.po into locale/de
patois::embed_domain!();
