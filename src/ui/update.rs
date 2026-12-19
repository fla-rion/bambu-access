//! Looking for updates: at start without a word unless there is one, and from the menu.
//!
//! ship-shape shows the dialogs, downloads and checks the update and lets a helper replace
//! the program once it has quit. Unsaved work is kept in a recovery file across the restart,
//! because there is no time to ask: ship-shape ends the program 15 seconds after asking it to quit.

use super::{app, announce};
use crate::engine::config;
use crate::engine::i18n::tr;
use crate::engine::update;
use crate::trf;
use ship_shape::ui::{self, CheckTrigger};
use std::path::PathBuf;
use std::sync::Arc;
use wxdragon::prelude::*;

/// Project with unsaved changes, written when the program quits for an update.
fn recovery_file() -> PathBuf {
    config::dir().join(format!("nach-update.{}", super::PROJECT_TYPE))
}

/// Where that project was saved before, so that Ctrl+S saves it there again.
fn recovery_origin() -> PathBuf {
    config::dir().join("nach-update.pfad")
}

/// Looks for an update. `asked` is true when the user chose it, then "up to date" and errors
/// are reported too.
pub fn check(asked: bool) {
    let channel = app().config.borrow().channel();
    let Some((config, channel)) = update::config(channel) else {
        if asked {
            super::widgets::message(
                &app().frame(),
                tr("Keine Updates", "No updates"),
                tr(
                    "Diese Ausgabe von Bambu Access wurde ohne Signaturschlüssel gebaut und kann sich nicht selbst aktualisieren.",
                    "This build of Bambu Access was made without a signing key and cannot update itself.",
                ),
            );
        }
        return;
    };
    let trigger = if asked { CheckTrigger::Manual } else { CheckTrigger::Automatic };
    if asked {
        announce(tr("Suche nach Updates…", "Looking for updates…"));
    }
    ui::run_update_check_with_exit_handler(Arc::new(config), &app().frame(), channel, trigger, quit_for_update);
}

/// Runs on the UI thread once the update is downloaded and verified.
fn quit_for_update() {
    let a = app();
    let has_work = a.file.borrow().is_some() || !a.project.borrow().objects.is_empty();
    if a.dirty.get() && has_work {
        let text = serde_json::to_string_pretty(&*a.project.borrow()).unwrap_or_default();
        let _ = std::fs::create_dir_all(config::dir());
        let _ = crate::engine::write_whole(&recovery_file(), text);
        match a.file.borrow().as_ref() {
            Some(origin) => {
                let _ = std::fs::write(recovery_origin(), origin.to_string_lossy().as_bytes());
            }
            None => {
                let _ = std::fs::remove_file(recovery_origin());
            }
        }
    }
    // nothing left to ask about: close without the question about saving
    a.dirty.set(false);
    a.frame().close(true);
    if let Some(wx) = wxdragon::app::get_app_instance() {
        wx.exit_main_loop();
    }
}

/// Says that the program was updated, and opens the work kept by `quit_for_update`, if there
/// is any. Call once the window is open.
pub fn restore_after_update() {
    let build = update::describe_build();
    let before = app().config.borrow_mut().last_build.replace(build.clone());
    if before.as_deref() != Some(build.as_str()) {
        let _ = app().config.borrow().save();
    }
    // no message at the very first start
    let updated = before.is_some_and(|b| b != build);

    let path = recovery_file();
    let restored = path.exists();
    if restored {
        app().open_project(&path);
        let _ = std::fs::remove_file(&path);
        // back to the file it came from; without one it is not saved anywhere the user chose
        let origin = std::fs::read_to_string(recovery_origin()).ok().map(|t| PathBuf::from(t.trim())).filter(|p| !p.as_os_str().is_empty());
        let _ = std::fs::remove_file(recovery_origin());
        *app().file.borrow_mut() = origin;
        app().dirty.set(true);
        app().refresh();
    }
    match (updated, restored) {
        (true, true) => announce(&trf!(
            "Bambu Access wurde aktualisiert auf {}. Dein nicht gespeichertes Projekt ist wieder da.",
            "Bambu Access was updated to {}. Your unsaved project is back.",
            build
        )),
        (true, false) => announce(&trf!("Bambu Access wurde aktualisiert auf {}.", "Bambu Access was updated to {}.", build)),
        (false, true) => announce(tr("Dein nicht gespeichertes Projekt ist wieder da.", "Your unsaved project is back.")),
        (false, false) => {}
    }
}

/// Brings the window to the front after an update restarted the program (Windows).
pub fn after_first_show(frame: &Frame) {
    ui::bring_to_front_after_update(frame);
}
