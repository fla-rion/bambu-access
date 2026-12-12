//! Windows-specific platform implementations.

use crate::engine::i18n::Lang;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use windows_sys::Win32::Globalization::GetUserDefaultUILanguage;
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::UI::Shell::{FOLDERID_Downloads, SHGetKnownFolderPath};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, IsWindowVisible, MB_ICONERROR, MB_SETFOREGROUND, MessageBoxW, SendMessageW};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetFocus, IsWindowEnabled};
use winreg::RegKey;
use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY};

pub fn system_lang() -> Lang {
    // SAFETY: takes no arguments and cannot fail
    let id = unsafe { GetUserDefaultUILanguage() };
    if id & 0x3ff == 0x07 { Lang::De } else { Lang::En }
}

pub fn fatal_error(text: &str, title: &str) {
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (text, title) = (wide(text), wide(title));
    // SAFETY: both texts are zero-terminated and outlive the call
    unsafe { MessageBoxW(std::ptr::null_mut(), text.as_ptr(), title.as_ptr(), MB_ICONERROR | MB_SETFOREGROUND) };
}

pub fn announce_live_region(line: &wxdragon::prelude::StaticText) {
    use wxdragon::accessible::{Accessible, AccObjectType};
    // Windows WinEvent that tells screen readers a live region has changed.
    const EVENT_OBJECT_LIVEREGIONCHANGED: u32 = 0x8019;
    Accessible::notify_event(EVENT_OBJECT_LIVEREGIONCHANGED, line, AccObjectType::Client, 0);
}

/// Selects a tab without changing the page yet. Focusing the tabs then reports the new tab
/// and not the one that is about to be left.
pub fn mark_tab(book: &wxdragon::prelude::Notebook, index: i32) {
    use wxdragon::prelude::WxWidget;
    const TCM_SETCURSEL: u32 = 0x130C;
    // SAFETY: the handle belongs to a living tab control; the message takes only an index
    unsafe { SendMessageW(book.get_handle(), TCM_SETCURSEL, index as usize, 0) };
}

/// True if the focus is on a control that was hidden or disabled, where no key has an effect.
pub fn focus_is_lost() -> bool {
    // SAFETY: the calls take no pointers and accept any handle
    unsafe {
        let w = GetFocus();
        !w.is_null() && (IsWindowVisible(w) == 0 || IsWindowEnabled(w) == 0)
    }
}

/// True if the user is working in this very window, not in a dialog or another program.
pub fn is_foreground(frame: &wxdragon::prelude::Frame) -> bool {
    use wxdragon::prelude::WxWidget;
    // SAFETY: takes no arguments; the handle is only compared
    let front = unsafe { GetForegroundWindow() };
    !front.is_null() && front == frame.get_handle()
}

/// Installed copies of Bambu Studio according to the Windows registry.
pub fn studio_installed() -> Vec<(PathBuf, Option<String>)> {
    const KEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall";
    let mut out = Vec::new();
    for hive in [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER] {
        let Ok(list) = RegKey::predef(hive).open_subkey_with_flags(KEY, KEY_READ | KEY_WOW64_64KEY) else { continue };
        for sub in list.enum_keys().flatten().filter_map(|k| list.open_subkey(k).ok()) {
            let get = |n: &str| sub.get_value::<String, _>(n).unwrap_or_default();
            if get("DisplayName").starts_with("Bambu Studio") {
                let icon = get("DisplayIcon");
                let exe = PathBuf::from(icon.trim_matches('"').split(".exe").next().unwrap_or("").to_string() + ".exe");
                out.push((exe, Some(get("DisplayVersion")).filter(|v| !v.is_empty())));
            }
        }
    }
    out
}

pub fn studio_candidates() -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = studio_installed().into_iter().map(|(p, _)| p).collect();
    for (var, sub) in [("ProgramFiles", ""), ("ProgramW6432", ""), ("LOCALAPPDATA", "Programs")] {
        if let Some(d) = std::env::var_os(var) {
            out.push(Path::new(&d).join(sub).join("Bambu Studio").join("bambu-studio.exe"));
        }
    }
    out
}

pub fn studio_installed_version(exe: &Path) -> Option<String> {
    studio_installed().into_iter().find(|(p, _)| p == exe).and_then(|(_, v)| v)
}

pub fn studio_data_dir() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|d| Path::new(&d).join("BambuStudio")).filter(|d| d.is_dir())
}

pub fn app_data_dir() -> PathBuf {
    std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir).join("BambuAccess")
}

pub fn documents_dir() -> PathBuf {
    std::env::var_os("USERPROFILE").map(|p| Path::new(&p).join("Documents")).unwrap_or_default()
}

/// Asks Windows, because the folder can be moved to another drive.
pub fn downloads_dir() -> PathBuf {
    let mut p = std::ptr::null_mut();
    // SAFETY: on success `p` is a zero-terminated text; it is copied and then freed as documented,
    // also after a failure
    let known = unsafe {
        let ok = SHGetKnownFolderPath(&FOLDERID_Downloads, 0, std::ptr::null_mut(), &mut p) >= 0 && !p.is_null();
        let text = ok.then(|| {
            let len = (0..).take_while(|&i| *p.add(i) != 0).count();
            std::ffi::OsString::from_wide(std::slice::from_raw_parts(p, len))
        });
        CoTaskMemFree(p as _);
        text
    };
    known.map(PathBuf::from).unwrap_or_else(|| std::env::var_os("USERPROFILE").map(|p| Path::new(&p).join("Downloads")).unwrap_or_default())
}

pub fn spawn_error_detail(e: &std::io::Error) -> String {
    use crate::trf;
    trf!(
        "Windows meldet: {}\n\nPrüfe den Pfad auf dem Reiter Optionen.",
        "Windows says: {}\n\nCheck the path on the Options tab.",
        e
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn download_folder_is_found() {
        assert!(super::downloads_dir().is_dir(), "{:?}", super::downloads_dir());
    }
}
