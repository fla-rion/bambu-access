//! Tab "Thingiverse": search, browse, and download 3D models directly into the slicer.

use super::models::open as models_open;
use super::widgets::*;
use super::{Page, Tab, announce, app};
use crate::engine::i18n::tr;
use crate::engine::thingiverse::api::{Client, SearchSort};
use crate::engine::thingiverse::models::{SearchPage, ThingDetails, html_to_text};
use crate::trf;
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use wxdragon::prelude::*;

const PER_PAGE: u32 = 20;

#[derive(Clone)]
pub struct ThingiversePage {
    form: Form,
    // Signing in; not shown to those who are signed in
    sign_in: Form,
    token_field: TextCtrl,
    apply_token: Button,
    sign_in_browser: Button,
    // Everything else; only shown to those who are signed in
    content: Form,
    search_field: TextCtrl,
    sort: Choice,
    results_label: StaticText,
    results: ListBox,
    open_details: Button,
    load_more: Button,
    sign_out: Button,
    // State
    state: Rc<RefCell<PageState>>,
    filling: Rc<Cell<bool>>,
}

struct PageState {
    client: Option<Client>,
    page: Option<SearchPage>,
    sign_in_cancel: Option<Arc<AtomicBool>>,
}

impl Default for PageState {
    fn default() -> Self {
        Self { client: None, page: None, sign_in_cancel: None }
    }
}

impl ThingiversePage {
    pub fn new(form: &Form) -> Rc<dyn Page> {
        // ── Signing in ────────────────────────────────────────────────────
        let sign_in = form.group(false);
        let token_row = sign_in.row();
        let token_field = token_row.text(
            tr("Anmelden mit API-Token von thingiverse.com/apps", "Sign in with an API token from thingiverse.com/apps"),
            "",
        );
        let apply_token = token_row.button(tr("Token übernehmen", "Apply token"));
        let sign_in_browser = token_row.button(tr("Im Browser anmelden…", "Sign in with browser…"));

        // ── Search ────────────────────────────────────────────────────────
        let content = form.group(true);
        let search_row = content.row();
        let search_field = search_row.text(tr("Suchbegriff", "Search term"), "");
        let sort_labels: Vec<String> = SearchSort::ALL.iter().map(|s| s.label().to_string()).collect();
        let sort = search_row.choice(tr("Sortieren nach", "Sort by"), &sort_labels, Some(0));
        let search_button = search_row.button(tr("Suchen", "Search"));

        // ── Results ───────────────────────────────────────────────────────
        let (results_label, results) = content.list_with_label(tr("Suchergebnisse", "Search results"), 180, true);
        let btn_row = content.row();
        let open_details = btn_row.button(tr("Details öffnen", "Open details"));
        let load_more = btn_row.button(tr("Mehr laden", "Load more"));
        let sign_out = btn_row.button(tr("Abmelden", "Sign out"));

        let state: Rc<RefCell<PageState>> = Rc::new(RefCell::new(PageState::default()));
        let filling = Rc::new(Cell::new(false));

        let v = Self {
            form: *form,
            sign_in,
            token_field,
            apply_token,
            sign_in_browser,
            content,
            search_field,
            sort,
            results_label,
            results,
            open_details,
            load_more,
            sign_out,
            state: state.clone(),
            filling: filling.clone(),
        };

        // ── Wire up events ────────────────────────────────────────────────
        let c = v.clone();
        apply_token.on_click(move |_| c.do_apply_token());

        let c = v.clone();
        sign_in_browser.on_click(move |_| c.do_sign_in_browser());

        let c = v.clone();
        sign_out.on_click(move |_| {
            c.state.borrow_mut().client = None;
            c.state.borrow_mut().page = None;
            app().config.borrow_mut().thingiverse_token = None;
            let _ = app().config.borrow().save();
            relabel(&c.results_label, &c.results, tr("Suchergebnisse", "Search results"));
            c.fill_results();
            c.refresh_ui();
            announce(tr("Abgemeldet.", "Signed out."));
        });

        let c = v.clone();
        search_button.on_click(move |_| c.do_search(1));

        // Enter in the search field starts the search
        let c = v.clone();
        search_field.on_char_hook(move |e| {
            if let WindowEventData::Keyboard(k) = &e {
                if k.get_key_code() == Some(WXK_RETURN) {
                    c.do_search(1);
                    return;
                }
            }
            e.skip(true);
        });

        let c = v.clone();
        sort.on_selection_changed(move |_| {
            if c.state.borrow().page.is_some() {
                c.do_search(1);
            }
        });

        let c = v.clone();
        load_more.on_click(move |_| {
            let next_page = c.state.borrow().page.as_ref().map(|p| p.page + 1).unwrap_or(1);
            c.do_search(next_page);
        });

        let c = v.clone();
        open_details.on_click(move |_| c.do_open_details());

        let c = v.clone();
        results.on_selection_changed(move |_| {
            let has_results = c.state.borrow().page.as_ref().map(|p| !p.hits.is_empty()).unwrap_or(false);
            c.open_details.enable(has_results && c.results.get_selection().is_some());
        });

        let c = v.clone();
        results.on_char_hook(move |e| {
            if let WindowEventData::Keyboard(k) = &e {
                if k.get_key_code() == Some(WXK_RETURN) {
                    c.do_open_details();
                    return;
                }
            }
            e.skip(true);
        });

        Rc::new(v)
    }

    fn current_client(&self) -> Option<Client> {
        self.state.borrow().client.clone()
    }

    fn current_sort(&self) -> SearchSort {
        let idx = self.sort.get_selection().unwrap_or(0) as usize;
        SearchSort::ALL.get(idx).copied().unwrap_or(SearchSort::Relevant)
    }

    fn selected_thing_id(&self) -> Option<u64> {
        let idx = self.results.get_selection()? as usize;
        self.state.borrow().page.as_ref()?.hits.get(idx)?.id
    }

    fn refresh_ui(&self) {
        let signed_in = self.state.borrow().client.is_some();
        let (has_results, has_more) = match &self.state.borrow().page {
            Some(p) => (!p.hits.is_empty(), p.has_more()),
            None => (false, false),
        };
        self.sign_in_browser.show(crate::engine::thingiverse::oauth::client_id().is_some());
        // show first, then move the focus, so it never gets lost on a hidden control
        if signed_in {
            let leaving = self.token_field.has_focus() || self.apply_token.has_focus() || self.sign_in_browser.has_focus();
            self.content.show(true);
            if leaving {
                self.search_field.set_focus();
            }
            self.sign_in.show(false);
        } else {
            let leaving = self.sign_out.has_focus();
            self.sign_in.show(true);
            if leaving {
                self.token_field.set_focus();
            }
            self.content.show(false);
        }
        if !has_more && self.load_more.has_focus() {
            self.results.set_focus();
        }
        self.load_more.show(has_more);
        self.open_details.show(has_results);
        self.open_details.enable(self.results.get_selection().is_some());
        self.content.layout();
        self.form.layout();
    }

    fn do_apply_token(&self) {
        let token = self.token_field.get_value().trim().to_string();
        if token.is_empty() {
            announce(tr("Kein Token eingegeben.", "No token entered."));
            return;
        }
        self.token_field.change_value("");
        let client = Client::new(token.clone());
        let c = self.clone();
        app().spawn(
            move || client.me(),
            || {},
            move |result| {
                match result {
                    Some(Ok(user)) => {
                        let name = user.display_name().unwrap_or_else(|| "?".to_string());
                        let client = Client::new(token.clone());
                        c.state.borrow_mut().client = Some(client);
                        app().config.borrow_mut().thingiverse_token = Some(token);
                        let _ = app().config.borrow().save();
                        c.refresh_ui();
                        announce(&trf!("Angemeldet als {}.", "Signed in as {}.", name));
                    }
                    Some(Err(e)) => {
                        c.refresh_ui();
                        announce(&format!("{}: {e}", tr("Token ungültig", "Invalid token")));
                    }
                    None => {}
                }
            },
        );
        announce(tr("Token wird geprüft…", "Checking token…"));
    }

    fn do_sign_in_browser(&self) {
        use crate::engine::thingiverse::oauth;
        if oauth::client_id().is_none() {
            announce(tr(
                "Browser-Anmeldung ist in dieser Version nicht eingerichtet. Füge deinen Token von thingiverse.com/apps manuell ein.",
                "Browser sign-in is not set up in this build. Paste your token from thingiverse.com/apps manually.",
            ));
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.state.borrow_mut().sign_in_cancel = Some(cancel.clone());
        let c = self.clone();
        app().spawn(
            move || oauth::sign_in(&cancel, std::time::Duration::from_secs(300)),
            || {},
            move |result| {
                c.state.borrow_mut().sign_in_cancel = None;
                match result {
                    Some(Ok(signed_in)) => {
                        let token = signed_in.token;
                        let name = signed_in.user_name.unwrap_or_else(|| "?".to_string());
                        let client = Client::new(token.clone());
                        c.state.borrow_mut().client = Some(client);
                        app().config.borrow_mut().thingiverse_token = Some(token);
                        let _ = app().config.borrow().save();
                        c.refresh_ui();
                        announce(&trf!("Angemeldet als {}.", "Signed in as {}.", name));
                    }
                    Some(Err(e)) => {
                        c.refresh_ui();
                        announce(&format!("{}: {e}", tr("Anmeldung fehlgeschlagen", "Sign-in failed")));
                    }
                    None => {}
                }
            },
        );
        announce(tr(
            "Browser wird geöffnet. Melde dich an und kehre dann zu Bambu Access zurück.",
            "Opening browser. Sign in, then return to Bambu Access.",
        ));
    }

    fn do_search(&self, page: u32) {
        let Some(client) = self.current_client() else {
            announce(tr("Melde dich zuerst an.", "Sign in first."));
            self.token_field.set_focus();
            return;
        };
        let term = self.search_field.get_value().trim().to_string();
        if term.is_empty() {
            announce(tr("Gib einen Suchbegriff ein.", "Enter a search term."));
            self.search_field.set_focus();
            return;
        }
        let sort = self.current_sort();
        let append = page > 1;
        let c = self.clone();
        app().spawn(
            move || client.search_things(&term, sort, page, PER_PAGE),
            || {},
            move |result| {
                match result {
                    Some(Ok(new_page)) => {
                        let total = new_page.total;
                        let got = new_page.hits.len();
                        if append {
                            if let Some(existing) = c.state.borrow_mut().page.as_mut() {
                                existing.hits.extend(new_page.hits);
                                existing.page = new_page.page;
                            }
                        } else {
                            c.state.borrow_mut().page = Some(new_page);
                        }
                        c.fill_results();
                        c.refresh_ui();
                        let n = c.state.borrow().page.as_ref().map(|p| p.hits.len()).unwrap_or(got);
                        let (info, shown) = match total {
                            Some(t) => (trf!("{} von {} Ergebnissen", "{} of {} results", n, t), trf!("{} von {}", "{} of {}", n, t)),
                            None => (trf!("{} Ergebnisse", "{} results", n), n.to_string()),
                        };
                        relabel(&c.results_label, &c.results, &trf!("Suchergebnisse: {}", "Search results: {}", shown));
                        if !append {
                            announce(&info);
                        } else {
                            announce(&trf!("{} weitere geladen.", "{} more loaded.", got));
                        }
                    }
                    Some(Err(e)) => announce(&format!("{}: {e}", tr("Suche fehlgeschlagen", "Search failed"))),
                    None => {}
                }
            },
        );
        if page == 1 {
            announce(tr("Suche läuft…", "Searching…"));
        } else {
            announce(tr("Weitere Ergebnisse werden geladen…", "Loading more results…"));
        }
    }

    fn fill_results(&self) {
        self.filling.set(true);
        let items: Vec<String> = match self.state.borrow().page.as_ref() {
            None => Vec::new(),
            Some(page) => page
                .hits
                .iter()
                .map(|thing| {
                    let likes = thing.like_count.unwrap_or(0);
                    trf!(
                        "{} — {} — {} Likes",
                        "{} — {} — {} likes",
                        thing.title(),
                        thing.creator_name(),
                        likes
                    )
                })
                .collect(),
        };
        set_list(&self.results, &items, None);
        self.filling.set(false);
    }

    fn do_open_details(&self) {
        let Some(id) = self.selected_thing_id() else { return };
        let Some(client) = self.current_client() else { return };
        let c = self.clone();
        app().spawn(
            move || client.details(id),
            || {},
            move |result| {
                match result {
                    Some(Ok(details)) => details_dialog(&details, &c),
                    Some(Err(e)) => announce(&format!("{}: {e}", tr("Fehler beim Laden", "Failed to load"))),
                    None => {}
                }
            },
        );
        announce(tr("Details werden geladen…", "Loading details…"));
    }
}

impl Page for ThingiversePage {
    fn show(&self) {
        // Restore saved token on first show
        if self.state.borrow().client.is_none() {
            if let Some(token) = app().config.borrow().thingiverse_token.clone() {
                self.state.borrow_mut().client = Some(Client::new(token));
            }
        }
        self.refresh_ui();
    }
}

fn details_dialog(details: &ThingDetails, page: &ThingiversePage) {
    let thing = &details.thing;
    let title = thing.title();
    let url = thing.web_url();
    let description = thing.description_html.as_deref().map(html_to_text).unwrap_or_default();
    let instructions = thing.instructions_html.as_deref().map(html_to_text).unwrap_or_default();
    let files = details.files.clone();
    let page = page.clone();

    dialog(&app().frame(), &title, (680, 520), false, move |form, d| {
        if !description.is_empty() {
            let desc_ctrl = form.reading(tr("Beschreibung", "Description"), 100, false);
            desc_ctrl.change_value(&description);
        }
        if !instructions.is_empty() {
            let instr_ctrl = form.reading(tr("Anleitung", "Instructions"), 80, false);
            instr_ctrl.change_value(&instructions);
        }

        let file_items: Vec<String> =
            files.iter().map(|f| format!("{} — {}", f.display_name(), f.size_text())).collect();
        let file_list = form.list(tr("Dateien (Eingabe = laden)", "Files (Enter = download)"), 140, false);
        set_list(&file_list, &file_items, Some(0));

        let btn_row = form.row();
        let dl_button = btn_row.button(tr("Datei laden", "Download file"));
        let open_web = btn_row.button(tr("Auf Thingiverse öffnen", "Open on Thingiverse"));

        let files_hook = files.clone();
        let page_hook = page.clone();
        file_list.on_char_hook(move |e| {
            if let WindowEventData::Keyboard(k) = &e {
                if k.get_key_code() == Some(WXK_RETURN) {
                    if let Some(idx) = file_list.get_selection().map(|i| i as usize) {
                        if let Some(file) = files_hook.get(idx) {
                            spawn_download(vec![file.clone()], d, &page_hook);
                        }
                    }
                    return;
                }
            }
            e.skip(true);
        });

        let files_dl = files.clone();
        let page_dl = page.clone();
        dl_button.on_click(move |_| {
            if let Some(idx) = file_list.get_selection().map(|i| i as usize) {
                if let Some(file) = files_dl.get(idx) {
                    spawn_download(vec![file.clone()], d, &page_dl);
                } else {
                    announce(tr("Keine Datei ausgewählt.", "No file selected."));
                }
            } else {
                announce(tr("Keine Datei ausgewählt.", "No file selected."));
            }
        });

        if let Some(url) = url.clone() {
            open_web.on_click(move |_| { shell_open(&url, ""); });
        } else {
            open_web.enable(false);
        }

        file_list.set_focus();
        Box::new(|| true)
    });
}

fn spawn_download(
    files: Vec<crate::engine::thingiverse::models::ThingFile>,
    dialog_win: Dialog,
    page: &ThingiversePage,
) {
    let Some(token) = app().config.borrow().thingiverse_token.clone() else {
        announce(tr("Nicht angemeldet.", "Not signed in."));
        return;
    };
    let client = Client::new(token);
    let download_dir = app().config.borrow().output_dir.join("Thingiverse");
    let total = files.len();
    let page = page.clone();

    app().spawn(
        move || -> Result<Vec<PathBuf>, String> {
            let mut paths = Vec::new();
            for file in &files {
                match client.download_file(file, &download_dir, |_, _| {}) {
                    Ok(path) => paths.push(path),
                    Err(e) => return Err(format!("{}: {e}", file.display_name())),
                }
            }
            Ok(paths)
        },
        || {},
        move |result| {
            match result {
                Some(Ok(paths)) => {
                    let msg = if paths.len() == 1 {
                        trf!(
                            "{} geladen.",
                            "{} downloaded.",
                            paths[0].file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
                        )
                    } else {
                        trf!("{} Dateien geladen.", "{} files downloaded.", paths.len())
                    };
                    announce(&msg);
                    dialog_win.end_modal(ID_OK);

                    // Send 3D model files directly to the Models tab
                    let models: Vec<PathBuf> = paths
                        .into_iter()
                        .filter(|p| {
                            let n = p.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
                            n.ends_with(".stl") || n.ends_with(".obj") || n.ends_with(".3mf")
                        })
                        .collect();
                    if !models.is_empty() {
                        models_open(models);
                        app().go_to(Tab::Models);
                    }
                    drop(page);
                }
                Some(Err(msg)) => announce(&format!("{}: {msg}", tr("Download fehlgeschlagen", "Download failed"))),
                None => {}
            }
        },
    );
    announce(&trf!(
        "{} {} werden geladen…",
        "Downloading {} {}…",
        total,
        if total == 1 { tr("Datei", "file") } else { tr("Dateien", "files") }
    ));
}
