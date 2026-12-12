//! Adds models that the user downloads in the browser.

use super::models::open;
use super::widgets::*;
use super::{announce, app};
use crate::engine::downloads::{Download, Watch, unpack};
use crate::engine::i18n::tr;
use crate::engine::studio::Problem;
use crate::platform;
use crate::trf;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use wxdragon::prelude::*;

/// How long to wait for downloads after the browser was opened.
const PATIENCE: Duration = Duration::from_secs(30 * 60);

struct Shared {
    until: Mutex<Instant>,
    /// Downloads were found but not added yet.
    waiting: AtomicBool,
}

thread_local! {
    static RUNNING: RefCell<Option<Arc<Shared>>> = const { RefCell::new(None) };
}

/// Watches the download folder for a while. Call it before opening the browser.
/// Returns false if the folder cannot be read.
pub fn expect() -> bool {
    let until = Instant::now() + PATIENCE;
    if let Some(s) = RUNNING.with_borrow(|r| r.clone()) {
        *s.until.lock().unwrap() = until;
        return true;
    }
    let Ok(mut watch) = Watch::new(&platform::downloads_dir()) else { return false };
    let shared = Arc::new(Shared { until: Mutex::new(until), waiting: AtomicBool::new(false) });
    RUNNING.set(Some(shared.clone()));

    let (tx, rx) = channel();
    let s = shared.clone();
    let work = move || {
        while s.waiting.load(Ordering::SeqCst) || Instant::now() < *s.until.lock().unwrap() {
            std::thread::sleep(Duration::from_secs(1));
            for d in watch.scan() {
                let _ = tx.send(d);
                // after sending, because the window resets it before receiving
                s.waiting.store(true, Ordering::SeqCst);
            }
        }
    };

    let mut pending: Vec<Download> = Vec::new();
    let mut in_front = 0;
    let any = Rc::new(Cell::new(false));
    let found = any.clone();
    let tick = move || {
        shared.waiting.store(false, Ordering::SeqCst);
        pending.extend(rx.try_iter());
        // NVDA speaks only for the window in front, and reads its title first on return
        in_front = if platform::is_foreground(&app().frame()) && !app().in_dialog() { in_front + 1 } else { 0 };
        if pending.is_empty() {
            return;
        }
        found.set(true);
        shared.waiting.store(true, Ordering::SeqCst);
        if in_front >= 10 {
            let files = std::mem::take(&mut pending);
            // it may open dialogs, which must not stop the timer
            call_after(Box::new(move || add(files)));
        }
    };
    app().spawn(work, tick, move |_| {
        RUNNING.set(None);
        if !any.get() {
            announce(tr(
                "Im Download-Ordner ist kein Modell angekommen. Mit Strg+O kannst du es selbst hinzufügen.",
                "No model arrived in the download folder. You can add it yourself with Ctrl+O.",
            ));
        }
    });
    true
}

fn add(found: Vec<Download>) {
    let (zips, files): (Vec<_>, Vec<_>) = found.into_iter().partition(|d| d.zipped > 0);
    if !files.is_empty() {
        open(files.into_iter().map(|d| d.path).collect());
    }
    for z in zips {
        let text = trf!(
            "{} wurde heruntergeladen. Modelle darin: {}.\n\nSollen sie entpackt und hinzugefügt werden?",
            "{} was downloaded. Models in it: {}.\n\nDo you want to unpack and add them?",
            z.path.file_name().unwrap_or_default().to_string_lossy(),
            z.zipped
        );
        let title = tr("ZIP-Archiv heruntergeladen", "ZIP archive downloaded");
        if ask(&app().frame(), title, &text, tr("Hinzufügen", "Add"), tr("Nicht hinzufügen", "Don't add")) != Some(true) {
            continue;
        }
        let dir = app().config.borrow().output_dir.join("Printables");
        app().spawn(move || unpack(&z.path, &dir), || {}, |result| match result {
            Some(Ok(files)) => open(files),
            Some(Err(e)) => {
                let title = tr("Das Archiv kann nicht entpackt werden", "The archive cannot be unpacked");
                let text = trf!(
                    "{}\n\nEntpacke es selbst und füge die Modelle mit Strg+O hinzu.",
                    "{}\n\nUnpack it yourself and add the models with Ctrl+O.",
                    e
                );
                error(&app().frame(), &Problem::new(title, text));
            }
            None => error(&app().frame(), &super::slicing::internal_problem()),
        });
    }
}
