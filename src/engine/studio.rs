//! Finding Bambu Studio and running its command line.

use super::i18n::{Lang, lang, tr};
use crate::trf;
use serde_json::Value;
use std::ffi::OsString;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use winreg::RegKey;
use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY};

pub const DOWNLOAD_URL: &str = "https://bambulab.com/download/studio";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// An error with everything a person needs to get on: what happened and what to do.
#[derive(Debug, Clone, PartialEq)]
pub struct Problem {
    pub title: String,
    pub text: String,
}

impl Problem {
    pub fn new(title: &str, text: impl Into<String>) -> Self {
        Self { title: title.into(), text: text.into() }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Studio {
    pub exe: PathBuf,
    pub profiles: PathBuf,
    pub version: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Missing {
    NotInstalled,
    WrongPath(PathBuf),
    NoProfiles(PathBuf),
}

impl Missing {
    pub fn problem(&self) -> Problem {
        match self {
            Self::NotInstalled => Problem::new(
                tr("Bambu Studio ist nicht installiert", "Bambu Studio is not installed"),
                tr(
                    "Dieses Programm braucht Bambu Studio, um Modelle zu slicen. Es wurde auf diesem Computer nicht gefunden.\n\n\
                     Installiere Bambu Studio, oder wähle die Datei bambu-studio.exe selbst aus, falls es an einem besonderen Ort liegt.",
                    "This program needs Bambu Studio to slice models. It was not found on this computer.\n\n\
                     Install Bambu Studio, or choose the file bambu-studio.exe yourself if it is in an unusual place.",
                ),
            ),
            Self::WrongPath(p) => Problem::new(
                tr("Bambu Studio wurde nicht gefunden", "Bambu Studio was not found"),
                trf!(
                    "Unter dem eingestellten Pfad gibt es kein Bambu Studio:\n{}\n\nWähle die Datei bambu-studio.exe neu aus, oder lass automatisch suchen. Dafür muss der Pfad auf dem Reiter Optionen leer sein.",
                    "There is no Bambu Studio at the configured path:\n{}\n\nChoose the file bambu-studio.exe again, or search automatically. For that, the path on the Options tab must be empty.",
                    p.display()
                ),
            ),
            Self::NoProfiles(p) => Problem::new(
                tr("Die Installation von Bambu Studio ist unvollständig", "The Bambu Studio installation is incomplete"),
                trf!(
                    "Der Ordner mit den Druckerprofilen fehlt:\n{}\n\nInstalliere Bambu Studio neu.",
                    "The folder with the printer profiles is missing:\n{}\n\nReinstall Bambu Studio.",
                    p.display()
                ),
            ),
        }
    }
}

/// `custom`: the path from the options, empty for automatic search.
pub fn detect(custom: Option<&Path>) -> Result<Studio, Missing> {
    match custom.filter(|p| !p.as_os_str().is_empty()) {
        Some(p) => {
            let exe = if p.is_dir() { p.join("bambu-studio.exe") } else { p.to_path_buf() };
            let named = exe.file_name().is_some_and(|n| n.eq_ignore_ascii_case("bambu-studio.exe"));
            if named && exe.is_file() { check(exe) } else { Err(Missing::WrongPath(p.into())) }
        }
        None => candidates().into_iter().find(|p| p.is_file()).map_or(Err(Missing::NotInstalled), check),
    }
}

fn check(exe: PathBuf) -> Result<Studio, Missing> {
    let profiles = exe.with_file_name("resources").join("profiles");
    if !profiles.is_dir() {
        return Err(Missing::NoProfiles(profiles));
    }
    let version = installed().into_iter().find(|(p, _)| *p == exe).and_then(|(_, v)| v);
    Ok(Studio { exe, profiles, version })
}

/// Installed copies according to the Windows list of programs.
fn installed() -> Vec<(PathBuf, Option<String>)> {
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

fn candidates() -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = installed().into_iter().map(|(p, _)| p).collect();
    for (var, sub) in [("ProgramFiles", ""), ("ProgramW6432", ""), ("LOCALAPPDATA", "Programs")] {
        if let Some(d) = std::env::var_os(var) {
            out.push(Path::new(&d).join(sub).join("Bambu Studio").join("bambu-studio.exe"));
        }
    }
    out
}

/// %APPDATA%\BambuStudio with the user's own profiles.
pub fn data_dir() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|d| Path::new(&d).join("BambuStudio")).filter(|d| d.is_dir())
}

#[derive(Debug)]
pub enum RunError {
    Cancelled,
    Failed(Problem),
}

/// Waits for the end of a program, or ends it when the user cancels.
pub fn wait(mut child: Child, cancel: &AtomicBool) -> Result<ExitStatus, RunError> {
    loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(RunError::Cancelled);
        }
        match child.try_wait() {
            Ok(Some(s)) => return Ok(s),
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => return Err(RunError::Failed(crashed(&e.to_string()))),
        }
    }
}

/// Runs the command line and waits. `out` is the folder that receives `result.json`.
pub fn run(studio: &Studio, args: &[OsString], out: &Path, cancel: &AtomicBool) -> Result<Value, RunError> {
    let _ = std::fs::remove_file(out.join("result.json"));
    let child = Command::new(&studio.exe)
        .args(args)
        .current_dir(out)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| {
            RunError::Failed(Problem::new(
                tr("Bambu Studio lässt sich nicht starten", "Bambu Studio cannot be started"),
                trf!(
                    "Windows meldet: {}\n\nPrüfe den Pfad auf dem Reiter Optionen.",
                    "Windows says: {}\n\nCheck the path on the Options tab.",
                    e
                ),
            ))
        })?;
    let status = wait(child, cancel)?;
    let result: Option<Value> =
        std::fs::read_to_string(out.join("result.json")).ok().and_then(|t| serde_json::from_str(&t).ok());
    match result {
        Some(r) if r["return_code"].as_i64() == Some(0) && status.success() => Ok(r),
        Some(r) if r["return_code"].as_i64().is_some_and(|c| c != 0) => Err(RunError::Failed(explain(&r))),
        // some calls (exporting STL files) end well without writing a result
        None if status.success() => Ok(Value::Null),
        _ => Err(RunError::Failed(crashed(&format!("{:#x}", status.code().unwrap_or(-1))))),
    }
}

fn crashed(detail: &str) -> Problem {
    Problem::new(
        tr("Bambu Studio wurde unerwartet beendet", "Bambu Studio ended unexpectedly"),
        trf!(
            "Das Slicen wurde nicht fertig (Code {}). Das passiert meist bei beschädigten oder sehr großen Modellen.\n\nVersuche es noch einmal, oder slice die Modelle einzeln, um das auslösende Modell zu finden.",
            "Slicing did not finish (code {}). This mostly happens with damaged or very large models.\n\nTry again, or slice the models one by one to find the one that causes it.",
            detail
        ),
    )
}

/// What the messages of the command line mean, and what helps.
/// (start of the English message, German text, English hint)
const ERRORS: &[(&str, &str, &str)] = &[
    ("Invalid parameters", "Bambu Studio hat die Einstellungen abgelehnt. Setze zuletzt geänderte Werte zurück.", "Reset the values you changed last."),
    ("The input files to the slicer are not found", "Eine Modelldatei wurde nicht gefunden. Wurde sie verschoben oder gelöscht?", "Was a model file moved or deleted?"),
    ("The input preset file is invalid", "Ein Profil enthält einen Wert, den Bambu Studio nicht lesen kann. Setze geänderte Einstellungen zurück oder wähle ein anderes Profil.", "Reset changed settings or choose another profile."),
    ("The input model file", "Ein Modell kann nicht gelesen werden. Die Datei ist beschädigt oder leer.", "The file is damaged or empty."),
    ("Out of memory", "Der Arbeitsspeicher reicht nicht. Verwende ein Modell mit weniger Dreiecken, oder schließe andere Programme.", "Close other programs or use a simpler model."),
    ("The selected printer is not supported", "Der gewählte Drucker wird für diese 3MF-Datei nicht unterstützt.", "Use the settings stored in the 3MF file."),
    ("The selected printer is not compatible with the 3mf", "Die 3MF-Datei passt nicht zum gewählten Drucker. Verwende die Einstellungen aus der Datei.", "Use the settings stored in the 3MF file."),
    ("The selected printer is not compatible with the process", "Das Druckprofil passt nicht zum gewählten Drucker. Wähle auf dem Reiter Druckprofil ein anderes.", "Choose another profile on the Print profile tab."),
    ("Invalid parameter value(s)", "Die 3MF-Datei enthält ungültige Einstellungen.", "Switch off “Use settings from the 3MF file”."),
    ("post_process is not supported", "Nachbearbeitungsskripte können hier nicht ausgeführt werden. Entferne sie aus dem Druckprofil.", "Remove them from the print profile."),
    ("The selected printer's bed size", "Das Druckbett des gewählten Druckers ist kleiner als im Profil vorgesehen.", "Choose a matching profile."),
    ("An error occurred when auto-arranging", "Die Modelle passen nicht auf die Druckplatte. Verkleinere sie, verringere die Anzahl, oder verteile sie auf mehrere Platten.", "Make the models smaller, reduce the copies, or use more plates."),
    ("An error occurred when auto-orienting", "Das automatische Ausrichten ist fehlgeschlagen. Schalte es aus und drehe das Modell selbst.", "Switch it off and rotate the model yourself."),
    ("Unsupported 3MF version", "Die 3MF-Datei stammt aus einer neueren oder nicht offiziellen Version. Aktualisiere Bambu Studio.", "Update Bambu Studio."),
    ("One of the plate is empty", "Eine Platte ist leer, oder kein Modell liegt vollständig darauf. Verkleinere das Modell, oder schalte das automatische Anordnen ein.", "Make the model smaller, or switch on automatic arranging."),
    ("There are some incorrect slicing parameters", "Einige Einstellungen passen nicht zusammen. Setze zuletzt geänderte Werte zurück.", "Reset the values you changed last."),
    ("Some objects are located over the boundary", "Ein Modell ragt über den Rand der Druckplatte hinaus. Verkleinere es, ändere seine Position, oder schalte das automatische Anordnen ein.", "Make it smaller, change its position, or switch on automatic arranging."),
    ("Slicing time of a certain plate", "Das Slicen dauert zu lange. Vereinfache das Modell oder wähle eine größere Schichthöhe.", ""),
    ("Filaments are not compatible with the plate type", "Das Filament ist für den gewählten Druckplattentyp nicht geeignet. Wähle auf dem Reiter Drucker und Filament eine andere Druckplatte.", "Choose another plate type on the Printer and filament tab."),
    ("The temperature difference", "Die Filamente brauchen zu unterschiedliche Temperaturen. Drucke sie nicht auf derselben Platte.", "Do not print them on the same plate."),
    ("Object conflicts were detected when using print-by-object", "Beim Drucken nach Objekt würden sich Druckkopf und Modelle berühren. Vergrößere den Abstand, oder stelle die Druckreihenfolge auf „Nach Schicht“.", "Increase the distance, or set the print sequence to “By layer”."),
    ("Object conflicts were detected", "Modelle überschneiden sich. Schalte das automatische Anordnen ein, oder ändere die Positionen.", "Switch on automatic arranging, or change the positions."),
    ("Some slicing parameters cannot work with Spiral Vase", "Der Vasenmodus verträgt sich nicht mit anderen Einstellungen. Er braucht eine Wand, keine Füllung und keine Stützen.", "It needs one wall, no infill and no supports."),
    ("Some filaments cannot be mapped", "Ein Filament kann keiner Düse des Druckers zugeordnet werden.", "Choose another filament."),
    ("Not support printing 2 or more TPU", "Mehrere TPU-Filamente in einem Druck werden nicht unterstützt.", ""),
    ("Some filaments cannot be printed on the extruder", "Ein Filament kann mit der zugeordneten Düse nicht gedruckt werden.", "Choose another filament."),
    ("Failed slicing the model", "Das Slicen ist fehlgeschlagen. Prüfe das Modell und zuletzt geänderte Einstellungen.", "Check the model and the values you changed last."),
    ("G-code conflicts detected", "Druckwege überschneiden sich, meist zwischen Reinigungsturm und Modell. Lege weniger Modelle auf die Platte.", "Put fewer models on the plate."),
    ("Found G-code in unprintable area", "Ein Teil liegt in einem Bereich, den die Düse nicht erreicht. Verschiebe oder verkleinere das Modell.", "Move the model or make it smaller."),
    ("Found some filament unprintable at first layer", "Ein Filament haftet in der ersten Schicht nicht auf dieser Druckplatte. Wähle einen anderen Druckplattentyp.", "Choose another plate type."),
    ("Found G-code outside of the printable area", "Ein Teil des Drucks liegt außerhalb der Druckfläche, zum Beispiel Stützen, Rand oder Reinigungsturm. Verkleinere das Modell oder den Rand.", "Make the model or the brim smaller."),
    ("Found G-code in the wrapping detect area", "Ein Teil des Drucks liegt im Bereich der Klumpenerkennung. Verschiebe das Modell, oder schalte die Klumpenerkennung aus.", "Move the model, or switch off clumping detection."),
];

pub fn explain(result: &Value) -> Problem {
    let message = result["error_string"].as_str().unwrap_or("").trim();
    let code = result["return_code"].as_i64().unwrap_or(-1);
    let known = ERRORS.iter().find(|(start, ..)| message.starts_with(start));
    let mut text = match (lang(), known) {
        (Lang::De, Some((_, de, _))) => de.to_string(),
        (Lang::De, None) => format!("Bambu Studio meldet: {message}"),
        (Lang::En, Some((_, _, hint))) => format!("{message} {hint}").trim().to_string(),
        (Lang::En, None) => message.to_string(),
    };
    if let Some(plate) = result["plate_index"].as_i64().filter(|p| *p > 0) {
        text.push_str(&trf!("\n\nBetroffene Platte: {}", "\n\nAffected plate: {}", plate));
    }
    text.push_str(&trf!("\n\nFehlercode: {}", "\n\nError code: {}", code));
    Problem::new(tr("Das Slicen hat nicht geklappt", "Slicing failed"), text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_installation_is_explained() {
        let e = detect(Some(Path::new(r"C:\gibt es nicht\bambu-studio.exe"))).unwrap_err();
        assert!(matches!(e, Missing::WrongPath(_)));
        assert!(e.problem().text.contains("gibt es nicht"));
        // some other program must not be started as if it were the slicer
        assert!(detect(Some(Path::new(r"C:\Windows\System32\notepad.exe"))).is_err());
    }

    #[test]
    fn unknown_errors_still_show_the_original_message() {
        let p = explain(&serde_json::json!({"return_code": -999, "error_string": "Something new.", "plate_index": 2}));
        assert!(p.text.contains("Something new.") && p.text.contains("-999") && p.text.contains(": 2"));
    }
}
