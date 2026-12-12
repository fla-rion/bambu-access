//! macOS-specific platform implementations.

use crate::engine::i18n::Lang;
use std::path::{Path, PathBuf};

pub fn system_lang() -> Lang {
    // Check LANG / LC_ALL / LANGUAGE in that order, same as most Unix software.
    for var in ["LC_ALL", "LANG", "LANGUAGE"] {
        if let Ok(v) = std::env::var(var) {
            if v.starts_with("de") {
                return Lang::De;
            }
            if !v.is_empty() && !v.starts_with("C") {
                return Lang::En;
            }
        }
    }
    Lang::En
}

pub fn fatal_error(text: &str, title: &str) {
    // On macOS we cannot rely on AppKit being initialised in a panic hook, so
    // write to stderr and let the system crash reporter show it.
    eprintln!("{title}: {text}");
}

/// Only needed on Windows, where focusing the tabs would report the old one.
pub fn mark_tab(_book: &wxdragon::prelude::Notebook, _index: i32) {}

/// Only needed on Windows, which leaves the focus on controls that get hidden.
pub fn focus_is_lost() -> bool {
    false
}

/// Only needed on Windows, where NVDA ignores announcements of windows in the background.
pub fn is_foreground(_frame: &wxdragon::prelude::Frame) -> bool {
    true
}

pub fn announce_live_region(_line: &wxdragon::prelude::StaticText) {
    // TODO(macos): post NSAccessibilityAnnouncementRequestedNotification so
    // VoiceOver speaks the text automatically.
    //
    // The AppKit call is:
    //   NSAccessibilityPostNotificationWithUserInfo(
    //       NSApp,
    //       NSAccessibilityAnnouncementRequestedNotification,  // = @"AXAnnouncementRequested"
    //       @{ NSAccessibilityAnnouncementKey: text,
    //          NSAccessibilityPriorityKey: @(NSAccessibilityPriorityHigh) }
    //   )
    //
    // For now the status bar label is updated by the caller, so VoiceOver
    // readers can navigate to it. Auto-announce will follow in a later patch.
}

pub fn studio_candidates() -> Vec<PathBuf> {
    let home = std::env::var_os("HOME").unwrap_or_default();
    vec![
        // Standard installation path
        PathBuf::from("/Applications/BambuStudio.app/Contents/MacOS/bambu-studio"),
        // User-local installation (drag-and-drop into ~/Applications)
        Path::new(&home).join("Applications/BambuStudio.app/Contents/MacOS/bambu-studio"),
    ]
}

pub fn studio_installed_version(_exe: &Path) -> Option<String> {
    // macOS has no central registry; version is in the app bundle's Info.plist.
    // Not required for the core workflow; return None for now.
    None
}

pub fn studio_data_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .map(|h| Path::new(&h).join("Library/Application Support/BambuStudio"))
        .filter(|d| d.is_dir())
}

pub fn app_data_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(|h| Path::new(&h).join("Library/Application Support/BambuAccess"))
        .unwrap_or_else(|| PathBuf::from("/tmp/BambuAccess"))
}

pub fn documents_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(|h| Path::new(&h).join("Documents"))
        .unwrap_or_default()
}

pub fn downloads_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(|h| Path::new(&h).join("Downloads"))
        .unwrap_or_default()
}

pub fn spawn_error_detail(e: &std::io::Error) -> String {
    use crate::trf;
    trf!(
        "macOS meldet: {}\n\nPrüfe den Pfad auf dem Reiter Optionen.",
        "macOS says: {}\n\nCheck the path on the Options tab.",
        e
    )
}
