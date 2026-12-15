//! Windows-specific platform implementations.

use crate::engine::i18n::Lang;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use windows_sys::Win32::Globalization::GetUserDefaultUILanguage;
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::UI::Shell::{FOLDERID_Downloads, SHGetKnownFolderPath, ShellExecuteW};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, IsWindowVisible, MB_ICONERROR, MB_SETFOREGROUND, MessageBoxW, SW_SHOWNORMAL, SendMessageW};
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

/// Opens a file, folder or URL with the default handler. `args` go to a program as they are.
pub fn shell_open(target: &str, args: &str) -> bool {
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (verb, file, args) = (wide("open"), wide(target), wide(args));
    // SAFETY: all pointers are to zero-terminated strings that outlive the call
    let r = unsafe {
        ShellExecuteW(std::ptr::null_mut(), verb.as_ptr(), file.as_ptr(), args.as_ptr(), std::ptr::null(), SW_SHOWNORMAL)
    };
    r as usize > 32
}

/// Opens `file` in the program `exe`.
pub fn open_with(exe: &Path, file: &Path) -> bool {
    shell_open(&exe.to_string_lossy(), &format!("\"{}\"", file.display()))
}

/// Encrypts a secret for the Windows user who is signed in (DPAPI), as hex text for the
/// config file. Other users and other computers cannot read it.
pub fn protect_secret(_name: &str, secret: &str) -> Option<String> {
    use windows_sys::Win32::Security::Cryptography::{CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData};
    let mut data = secret.as_bytes().to_vec();
    let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_mut_ptr() };
    let mut out = CRYPT_INTEGER_BLOB::default();
    // SAFETY: `input` points to `data`, which lives through the call; the optional pointers are
    // null; `out` receives memory from LocalAlloc that `take_blob` frees
    let ok = unsafe {
        CryptProtectData(&input, std::ptr::null(), std::ptr::null(), std::ptr::null(), std::ptr::null(), CRYPTPROTECT_UI_FORBIDDEN, &mut out)
    };
    let bytes = take_blob(ok != 0, out)?;
    Some(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// Decrypts what `protect_secret` wrote.
pub fn reveal_secret(_name: &str, stored: &str) -> Option<String> {
    use windows_sys::Win32::Security::Cryptography::{CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptUnprotectData};
    if stored.len() % 2 != 0 {
        return None;
    }
    let mut data = (0..stored.len()).step_by(2).map(|i| u8::from_str_radix(stored.get(i..i + 2)?, 16).ok()).collect::<Option<Vec<u8>>>()?;
    let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_mut_ptr() };
    let mut out = CRYPT_INTEGER_BLOB::default();
    // SAFETY: as in `protect_secret`
    let ok = unsafe {
        CryptUnprotectData(&input, std::ptr::null_mut(), std::ptr::null(), std::ptr::null(), std::ptr::null(), CRYPTPROTECT_UI_FORBIDDEN, &mut out)
    };
    String::from_utf8(take_blob(ok != 0, out)?).ok()
}

/// Nothing to remove: the encrypted text lives in the config file only.
pub fn forget_secret(_name: &str) {}

/// Copies the result of a DPAPI call and frees it.
fn take_blob(ok: bool, out: windows_sys::Win32::Security::Cryptography::CRYPT_INTEGER_BLOB) -> Option<Vec<u8>> {
    if out.pbData.is_null() {
        return None;
    }
    // SAFETY: on success DPAPI hands over `cbData` bytes at `pbData`, allocated with LocalAlloc
    unsafe {
        let bytes = ok.then(|| std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec());
        windows_sys::Win32::Foundation::LocalFree(out.pbData.cast());
        bytes
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn download_folder_is_found() {
        assert!(super::downloads_dir().is_dir(), "{:?}", super::downloads_dir());
    }
}
