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
    // /Applications, or ~/Applications for an installation of one user. The program file of
    // the bundle is `BambuStudio`; `bambu-studio` is kept for self-built versions.
    let bundles = [PathBuf::from("/Applications/BambuStudio.app"), Path::new(&home).join("Applications/BambuStudio.app")];
    bundles
        .iter()
        .flat_map(|b| ["BambuStudio", "bambu-studio"].map(|n| b.join("Contents/MacOS").join(n)))
        .collect()
}

/// `CFBundleShortVersionString` from the Info.plist of the app bundle.
pub fn studio_installed_version(exe: &Path) -> Option<String> {
    let plist = exe.parent()?.parent()?.join("Info.plist");
    let text = std::fs::read_to_string(plist).ok()?;
    let after = &text[text.find("<key>CFBundleShortVersionString</key>")?..];
    let start = after.find("<string>")? + "<string>".len();
    let end = after[start..].find("</string>")? + start;
    Some(after[start..end].trim().to_string()).filter(|v| !v.is_empty())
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

/// Opens a file, folder or URL with the default handler. `open` cannot pass arguments to a
/// program; use `open_with` for that.
pub fn shell_open(target: &str, _args: &str) -> bool {
    std::process::Command::new("open").arg(target).spawn().is_ok()
}

/// Opens `file` in the program `exe`: through its app bundle, so that a running Bambu Studio
/// gets the file instead of a second copy starting.
pub fn open_with(exe: &Path, file: &Path) -> bool {
    let bundle = exe.ancestors().find(|p| p.extension().is_some_and(|e| e == "app"));
    let mut cmd = match bundle {
        Some(b) => {
            let mut c = std::process::Command::new("open");
            c.arg("-a").arg(b).arg(file);
            c
        }
        None => {
            let mut c = std::process::Command::new(exe);
            c.arg(file);
            c
        }
    };
    cmd.spawn().is_ok()
}

/// Service name of the entries of this program in the keychain.
const KEYCHAIN_SERVICE: &str = "io.github.ui-hater.bambu-access";

/// Puts a secret into the keychain of the user. The config file only keeps the word
/// "keychain", so that it is clear where the secret is.
pub fn protect_secret(name: &str, secret: &str) -> Option<String> {
    security_framework::passwords::set_generic_password(KEYCHAIN_SERVICE, name, secret.as_bytes()).ok()?;
    Some("keychain".into())
}

/// Reads what `protect_secret` put into the keychain.
pub fn reveal_secret(name: &str, stored: &str) -> Option<String> {
    if stored != "keychain" {
        return None;
    }
    let bytes = security_framework::passwords::get_generic_password(KEYCHAIN_SERVICE, name).ok()?;
    String::from_utf8(bytes).ok()
}

/// Removes the secret from the keychain, for example after signing out.
pub fn forget_secret(name: &str) {
    let _ = security_framework::passwords::delete_generic_password(KEYCHAIN_SERVICE, name);
}
