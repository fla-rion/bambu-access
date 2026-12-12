//! Tab "Bibliotheken": suchen und herunterladen aus Thingiverse und Printables.

use super::models::open as models_open;
use super::widgets::*;
use super::{Page, Tab, announce, app};
use crate::engine::i18n::tr;
use crate::engine::printables::api::{Client as PClient, SearchSort as PSort};
use crate::engine::printables::models::{ModelDetails, SearchResult, html_to_text as p_html_to_text};
use crate::engine::thingiverse::api::{Client as TVClient, SearchSort as TVSort};
use crate::engine::thingiverse::models::{SearchPage, ThingDetails, html_to_text as tv_html_to_text};
use crate::trf;
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use wxdragon::prelude::*;

const PER_PAGE: u32 = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    Thingiverse,
    Printables,
}

impl Source {
    const ALL: [Self; 2] = [Self::Thingiverse, Self::Printables];
    fn label(self) -> &'static str {
        match self {
            Self::Thingiverse => "Thingiverse",
            Self::Printables => "Printables",
        }
    }
}

#[derive(Clone)]
pub struct LibrariesPage {
    form: Form,
    source: Choice,
    // Thingiverse auth group
    tv_auth: Form,
    tv_token: TextCtrl,
    tv_apply: Button,
    tv_browser: Button,
    // Printables auth group
    p_auth: Form,
    p_token: TextCtrl,
    p_apply: Button,
    p_sign_out: Button,
    // common search / results
    content: Form,
    search_field: TextCtrl,
    sort: Choice,
    results_label: StaticText,
    results: ListBox,
    open_details: Button,
    load_more: Button,
    tv_sign_out: Button,
    tv_publish: Button,
    p_publish: Button,
    // state
    state: Rc<RefCell<PageState>>,
    filling: Rc<Cell<bool>>,
}

struct PageState {
    source: Source,
    tv_client: Option<TVClient>,
    tv_page: Option<SearchPage>,
    tv_sign_in_cancel: Option<Arc<AtomicBool>>,
    p_page: Option<SearchResult>,
    p_client: Option<PClient>,
}

impl Default for PageState {
    fn default() -> Self {
        Self {
            source: Source::Thingiverse,
            tv_client: None,
            tv_page: None,
            tv_sign_in_cancel: None,
            p_page: None,
            p_client: None,
        }
    }
}

impl LibrariesPage {
    pub fn new(form: &Form) -> Rc<dyn Page> {
        // ── Source selector ──────────────────────────────────────────────────
        let source_labels: Vec<String> = Source::ALL.iter().map(|s| s.label().to_string()).collect();
        let source = form.choice(tr("Quelle", "Source"), &source_labels, Some(0));

        // ── Thingiverse auth ─────────────────────────────────────────────────
        let tv_auth = form.group(false);
        let token_row = tv_auth.row();
        let tv_token = token_row.text(
            tr("Anmelden mit API-Token von thingiverse.com/apps", "Sign in with an API token from thingiverse.com/apps"),
            "",
        );
        let tv_apply = token_row.button(tr("Token übernehmen", "Apply token"));
        let tv_browser = token_row.button(tr("Im Browser anmelden…", "Sign in with browser…"));

        // ── Printables auth ──────────────────────────────────────────────────
        let p_auth = form.group(false);
        let p_row = p_auth.row();
        let p_token = p_row.text(
            tr("API-Token von printables.com/account/api-keys", "API token from printables.com/account/api-keys"),
            "",
        );
        let p_apply = p_row.button(tr("Token übernehmen", "Apply token"));
        let p_sign_out = p_row.button(tr("Abmelden (Printables)", "Sign out (Printables)"));

        // ── Search / results ─────────────────────────────────────────────────
        let content = form.group(true);
        let search_row = content.row();
        let search_field = search_row.text(tr("Suchbegriff", "Search term"), "");
        let sort = search_row.choice(tr("Sortieren nach", "Sort by"), &sort_labels_for(Source::Thingiverse), Some(0));
        let search_btn = search_row.button(tr("Suchen", "Search"));

        let (results_label, results) = content.list_with_label(tr("Suchergebnisse", "Search results"), 180, true);
        let btn_row = content.row();
        let open_details = btn_row.button(tr("Details öffnen", "Open details"));
        let load_more = btn_row.button(tr("Mehr laden", "Load more"));
        let tv_sign_out = btn_row.button(tr("Abmelden (Thingiverse)", "Sign out (Thingiverse)"));
        let tv_publish = btn_row.button(tr("Auf Thingiverse veröffentlichen…", "Publish on Thingiverse…"));
        let p_publish = btn_row.button(tr("Auf Printables veröffentlichen…", "Publish on Printables…"));

        let state: Rc<RefCell<PageState>> = Rc::new(RefCell::new(PageState::default()));
        let filling = Rc::new(Cell::new(false));

        let v = Self {
            form: *form,
            source,
            tv_auth,
            tv_token,
            tv_apply,
            tv_browser,
            p_auth,
            p_token,
            p_apply,
            p_sign_out,
            content,
            search_field,
            sort,
            results_label,
            results,
            open_details,
            load_more,
            tv_sign_out,
            tv_publish,
            p_publish,
            state: state.clone(),
            filling: filling.clone(),
        };

        // ── Wire up events ───────────────────────────────────────────────────
        let c = v.clone();
        source.on_selection_changed(move |_| {
            let src = c.current_source();
            c.state.borrow_mut().source = src;
            // reset results when switching sources
            c.state.borrow_mut().tv_page = None;
            c.state.borrow_mut().p_page = None;
            c.fill_results();
            c.update_sort_labels();
            c.refresh_ui();
        });

        let c = v.clone();
        tv_apply.on_click(move |_| c.do_tv_apply_token());

        let c = v.clone();
        tv_browser.on_click(move |_| c.do_tv_sign_in_browser());

        let c = v.clone();
        p_apply.on_click(move |_| c.do_p_apply_token());

        let c = v.clone();
        p_sign_out.on_click(move |_| {
            c.state.borrow_mut().p_client = None;
            c.state.borrow_mut().p_page = None;
            app().config.borrow_mut().printables_token = None;
            let _ = app().config.borrow().save();
            relabel(&c.results_label, &c.results, tr("Suchergebnisse", "Search results"));
            c.fill_results();
            c.refresh_ui();
            announce(tr("Abgemeldet.", "Signed out."));
        });

        let c = v.clone();
        tv_sign_out.on_click(move |_| {
            c.state.borrow_mut().tv_client = None;
            c.state.borrow_mut().tv_page = None;
            app().config.borrow_mut().thingiverse_token = None;
            let _ = app().config.borrow().save();
            relabel(&c.results_label, &c.results, tr("Suchergebnisse", "Search results"));
            c.fill_results();
            c.refresh_ui();
            announce(tr("Abgemeldet.", "Signed out."));
        });

        tv_publish.on_click(move |_| { shell_open("https://www.thingiverse.com/thing:add", ""); });
        p_publish.on_click(move |_| { shell_open("https://www.printables.com/upload", ""); });

        let c = v.clone();
        search_btn.on_click(move |_| c.do_search(0));

        let c = v.clone();
        search_field.on_char_hook(move |e| {
            if let WindowEventData::Keyboard(k) = &e {
                if k.get_key_code() == Some(WXK_RETURN) {
                    c.do_search(0);
                    return;
                }
            }
            e.skip(true);
        });

        let c = v.clone();
        sort.on_selection_changed(move |_| {
            let has_results = match c.state.borrow().source {
                Source::Thingiverse => c.state.borrow().tv_page.is_some(),
                Source::Printables => c.state.borrow().p_page.is_some(),
            };
            if has_results {
                c.do_search(0);
            }
        });

        let c = v.clone();
        load_more.on_click(move |_| {
            let offset = match c.state.borrow().source {
                Source::Thingiverse => {
                    let next = c.state.borrow().tv_page.as_ref().map(|p| p.page + 1).unwrap_or(1);
                    next as u32
                }
                Source::Printables => {
                    let loaded = c.state.borrow().p_page.as_ref().map(|p| p.offset + p.per_page).unwrap_or(0);
                    loaded
                }
            };
            c.do_search(offset);
        });

        let c = v.clone();
        open_details.on_click(move |_| c.do_open_details());

        let c = v.clone();
        results.on_selection_changed(move |_| {
            let has_sel = c.results.get_selection().is_some();
            c.open_details.enable(has_sel);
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

    fn current_source(&self) -> Source {
        let idx = self.source.get_selection().unwrap_or(0) as usize;
        Source::ALL.get(idx).copied().unwrap_or(Source::Thingiverse)
    }

    fn current_tv_sort(&self) -> TVSort {
        let idx = self.sort.get_selection().unwrap_or(0) as usize;
        TVSort::ALL.get(idx).copied().unwrap_or(TVSort::Relevant)
    }

    fn current_p_sort(&self) -> PSort {
        let idx = self.sort.get_selection().unwrap_or(0) as usize;
        PSort::ALL.get(idx).copied().unwrap_or(PSort::Relevant)
    }

    fn update_sort_labels(&self) {
        let src = self.current_source();
        let labels = sort_labels_for(src);
        self.sort.clear();
        for lbl in &labels {
            self.sort.append(lbl);
        }
        self.sort.set_selection(0);
    }

    fn selected_index(&self) -> Option<usize> {
        self.results.get_selection().map(|i| i as usize)
    }

    fn selected_tv_id(&self) -> Option<u64> {
        let idx = self.selected_index()?;
        self.state.borrow().tv_page.as_ref()?.hits.get(idx)?.id
    }

    fn selected_p_id(&self) -> Option<u64> {
        let idx = self.selected_index()?;
        self.state.borrow().p_page.as_ref()?.items.get(idx)?.id
    }

    fn refresh_ui(&self) {
        let src = self.current_source();
        let tv_signed_in = self.state.borrow().tv_client.is_some();

        let p_signed_in = self.state.borrow().p_client.is_some();

        let (has_results, has_more) = match src {
            Source::Thingiverse => match &self.state.borrow().tv_page {
                Some(p) => (!p.hits.is_empty(), p.has_more()),
                None => (false, false),
            },
            Source::Printables => match &self.state.borrow().p_page {
                Some(p) => (!p.items.is_empty(), p.has_more()),
                None => (false, false),
            },
        };

        self.tv_browser.show(crate::engine::thingiverse::oauth::client_id().is_some());
        match src {
            Source::Thingiverse => {
                self.p_auth.show(false);
                if tv_signed_in {
                    let leaving = self.tv_token.has_focus() || self.tv_apply.has_focus() || self.tv_browser.has_focus();
                    if leaving { self.search_field.set_focus(); }
                    self.tv_auth.show(false);
                    self.content.show(true);
                } else {
                    let leaving = self.tv_sign_out.has_focus();
                    if leaving { self.tv_token.set_focus(); }
                    self.tv_auth.show(true);
                    self.content.show(false);
                }
                self.tv_sign_out.show(tv_signed_in);
            }
            Source::Printables => {
                self.tv_auth.show(false);
                self.tv_sign_out.show(false);
                if p_signed_in {
                    let leaving = self.p_token.has_focus() || self.p_apply.has_focus();
                    if leaving { self.search_field.set_focus(); }
                    self.p_auth.show(false);
                    self.content.show(true);
                } else {
                    let leaving = self.p_sign_out.has_focus();
                    if leaving { self.p_token.set_focus(); }
                    self.p_auth.show(true);
                    self.content.show(false);
                }
                self.p_sign_out.show(p_signed_in);
            }
        }

        if !has_more && self.load_more.has_focus() {
            self.results.set_focus();
        }
        self.load_more.show(has_more);
        self.open_details.show(has_results);
        self.open_details.enable(self.results.get_selection().is_some());
        self.tv_publish.show(src == Source::Thingiverse && tv_signed_in);
        self.p_publish.show(src == Source::Printables && p_signed_in);
        self.content.layout();
        self.form.layout();
    }

    fn do_p_apply_token(&self) {
        let token = self.p_token.get_value().trim().to_string();
        if token.is_empty() {
            announce(tr("Kein Token eingegeben.", "No token entered."));
            return;
        }
        self.p_token.change_value("");
        let client = PClient::new(token.clone());
        let c = self.clone();
        app().spawn(
            move || client.search("benchy", PSort::Relevant, 0, 1),
            || {},
            move |result| match result {
                Some(Ok(_)) => {
                    c.state.borrow_mut().p_client = Some(PClient::new(token.clone()));
                    app().config.borrow_mut().printables_token = Some(token);
                    let _ = app().config.borrow().save();
                    c.refresh_ui();
                    announce(tr("Printables-Token akzeptiert. Du kannst jetzt suchen.", "Printables token accepted. You can now search."));
                }
                Some(Err(e)) => {
                    c.refresh_ui();
                    announce(&format!("{}: {e}", tr("Token ungültig", "Invalid token")));
                }
                None => {}
            },
        );
        announce(tr("Token wird geprüft…", "Checking token…"));
    }

    fn do_tv_apply_token(&self) {
        let token = self.tv_token.get_value().trim().to_string();
        if token.is_empty() {
            announce(tr("Kein Token eingegeben.", "No token entered."));
            return;
        }
        self.tv_token.change_value("");
        let client = TVClient::new(token.clone());
        let c = self.clone();
        app().spawn(
            move || client.me(),
            || {},
            move |result| match result {
                Some(Ok(user)) => {
                    let name = user.display_name().unwrap_or_else(|| "?".to_string());
                    c.state.borrow_mut().tv_client = Some(TVClient::new(token.clone()));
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
            },
        );
        announce(tr("Token wird geprüft…", "Checking token…"));
    }

    fn do_tv_sign_in_browser(&self) {
        use crate::engine::thingiverse::oauth;
        if oauth::client_id().is_none() {
            announce(tr(
                "Browser-Anmeldung ist in dieser Version nicht eingerichtet.",
                "Browser sign-in is not set up in this build.",
            ));
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.state.borrow_mut().tv_sign_in_cancel = Some(cancel.clone());
        let c = self.clone();
        app().spawn(
            move || oauth::sign_in(&cancel, std::time::Duration::from_secs(300)),
            || {},
            move |result| {
                c.state.borrow_mut().tv_sign_in_cancel = None;
                match result {
                    Some(Ok(signed_in)) => {
                        let token = signed_in.token;
                        let name = signed_in.user_name.unwrap_or_else(|| "?".to_string());
                        c.state.borrow_mut().tv_client = Some(TVClient::new(token.clone()));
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

    fn do_search(&self, offset_or_page: u32) {
        let src = self.current_source();
        let term = self.search_field.get_value().trim().to_string();
        if term.is_empty() {
            announce(tr("Gib einen Suchbegriff ein.", "Enter a search term."));
            self.search_field.set_focus();
            return;
        }

        match src {
            Source::Thingiverse => {
                let Some(client) = self.state.borrow().tv_client.clone() else {
                    announce(tr("Melde dich zuerst bei Thingiverse an.", "Sign in to Thingiverse first."));
                    self.tv_token.set_focus();
                    return;
                };
                let page = if offset_or_page == 0 { 1 } else { offset_or_page };
                let append = page > 1;
                let sort = self.current_tv_sort();
                let c = self.clone();
                app().spawn(
                    move || client.search_things(&term, sort, page, PER_PAGE),
                    || {},
                    move |result| match result {
                        Some(Ok(new_page)) => {
                            let total = new_page.total;
                            let got = new_page.hits.len();
                            if append {
                                if let Some(existing) = c.state.borrow_mut().tv_page.as_mut() {
                                    existing.hits.extend(new_page.hits);
                                    existing.page = new_page.page;
                                }
                            } else {
                                c.state.borrow_mut().tv_page = Some(new_page);
                            }
                            c.fill_results();
                            c.refresh_ui();
                            let n = c.state.borrow().tv_page.as_ref().map(|p| p.hits.len()).unwrap_or(got);
                            let (info, shown) = match total {
                                Some(t) => (trf!("{} von {} Ergebnissen", "{} of {} results", n, t), trf!("{} von {}", "{} of {}", n, t)),
                                None => (trf!("{} Ergebnisse", "{} results", n), n.to_string()),
                            };
                            relabel(&c.results_label, &c.results, &trf!("Suchergebnisse: {}", "Search results: {}", shown));
                            if !append { announce(&info); } else { announce(&trf!("{} weitere geladen.", "{} more loaded.", got)); }
                        }
                        Some(Err(e)) => announce(&format!("{}: {e}", tr("Suche fehlgeschlagen", "Search failed"))),
                        None => {}
                    },
                );
            }
            Source::Printables => {
                let Some(client) = self.state.borrow().p_client.clone() else {
                    announce(tr("Melde dich zuerst bei Printables an.", "Sign in to Printables first."));
                    self.p_token.set_focus();
                    return;
                };
                let append = offset_or_page > 0;
                let offset = offset_or_page;
                let sort = self.current_p_sort();
                let c = self.clone();
                app().spawn(
                    move || client.search(&term, sort, offset, PER_PAGE),
                    || {},
                    move |result| match result {
                        Some(Ok(new_page)) => {
                            let total = new_page.total;
                            let got = new_page.items.len();
                            if append {
                                if let Some(existing) = c.state.borrow_mut().p_page.as_mut() {
                                    existing.items.extend(new_page.items);
                                    existing.offset = new_page.offset;
                                }
                            } else {
                                c.state.borrow_mut().p_page = Some(new_page);
                            }
                            c.fill_results();
                            c.refresh_ui();
                            let n = c.state.borrow().p_page.as_ref().map(|p| p.items.len()).unwrap_or(got);
                            let (info, shown) = match total {
                                Some(t) => (trf!("{} von {} Ergebnissen", "{} of {} results", n, t), trf!("{} von {}", "{} of {}", n, t)),
                                None => (trf!("{} Ergebnisse", "{} results", n), n.to_string()),
                            };
                            relabel(&c.results_label, &c.results, &trf!("Suchergebnisse: {}", "Search results: {}", shown));
                            if !append { announce(&info); } else { announce(&trf!("{} weitere geladen.", "{} more loaded.", got)); }
                        }
                        Some(Err(e)) => announce(&format!("{}: {e}", tr("Suche fehlgeschlagen", "Search failed"))),
                        None => {}
                    },
                );
            }
        }

        if offset_or_page == 0 {
            announce(tr("Suche läuft…", "Searching…"));
        } else {
            announce(tr("Weitere Ergebnisse werden geladen…", "Loading more results…"));
        }
    }

    fn fill_results(&self) {
        self.filling.set(true);
        let src = self.current_source();
        let items: Vec<String> = match src {
            Source::Thingiverse => match self.state.borrow().tv_page.as_ref() {
                None => Vec::new(),
                Some(page) => page.hits.iter().map(|t| {
                    trf!("{} — {} — {} Likes", "{} — {} — {} likes", t.title(), t.creator_name(), t.like_count.unwrap_or(0))
                }).collect(),
            },
            Source::Printables => match self.state.borrow().p_page.as_ref() {
                None => Vec::new(),
                Some(page) => page.items.iter().map(|m| {
                    trf!("{} — {} — {} Likes", "{} — {} — {} likes", m.title(), m.creator_name(), m.likes_count.unwrap_or(0))
                }).collect(),
            },
        };
        set_list(&self.results, &items, None);
        self.filling.set(false);
    }

    fn do_open_details(&self) {
        let src = self.current_source();
        match src {
            Source::Thingiverse => {
                let Some(id) = self.selected_tv_id() else { return };
                let Some(client) = self.state.borrow().tv_client.clone() else { return };
                let c = self.clone();
                app().spawn(
                    move || client.details(id),
                    || {},
                    move |result| match result {
                        Some(Ok(details)) => tv_details_dialog(&details, &c),
                        Some(Err(e)) => announce(&format!("{}: {e}", tr("Fehler beim Laden", "Failed to load"))),
                        None => {}
                    },
                );
                announce(tr("Details werden geladen…", "Loading details…"));
            }
            Source::Printables => {
                let Some(id) = self.selected_p_id() else { return };
                let Some(client) = self.state.borrow().p_client.clone() else { return };
                let c = self.clone();
                app().spawn(
                    move || client.details(id),
                    || {},
                    move |result| match result {
                        Some(Ok(details)) => p_details_dialog(&details, &c),
                        Some(Err(e)) => announce(&format!("{}: {e}", tr("Fehler beim Laden", "Failed to load"))),
                        None => {}
                    },
                );
                announce(tr("Details werden geladen…", "Loading details…"));
            }
        }
    }
}

impl Page for LibrariesPage {
    fn show(&self) {
        // Restore saved tokens on first show
        if self.state.borrow().tv_client.is_none() {
            if let Some(token) = app().config.borrow().thingiverse_token.clone() {
                self.state.borrow_mut().tv_client = Some(TVClient::new(token));
            }
        }
        if self.state.borrow().p_client.is_none() {
            if let Some(token) = app().config.borrow().printables_token.clone() {
                self.state.borrow_mut().p_client = Some(PClient::new(token));
            }
        }
        self.refresh_ui();
    }
}

fn sort_labels_for(src: Source) -> Vec<String> {
    match src {
        Source::Thingiverse => TVSort::ALL.iter().map(|s| s.label().to_string()).collect(),
        Source::Printables => PSort::ALL.iter().map(|s| s.label().to_string()).collect(),
    }
}

// ── Thingiverse details dialog ───────────────────────────────────────────────

fn tv_details_dialog(details: &ThingDetails, page: &LibrariesPage) {
    let thing = &details.thing;
    let title = thing.title();
    let url = thing.web_url();
    let description = thing.description_html.as_deref().map(tv_html_to_text).unwrap_or_default();
    let instructions = thing.instructions_html.as_deref().map(tv_html_to_text).unwrap_or_default();
    let files = details.files.clone();
    let page = page.clone();

    dialog(&app().frame(), &title, (680, 520), false, move |form, d| {
        if !description.is_empty() {
            let t = form.reading(tr("Beschreibung", "Description"), 100, false);
            t.change_value(&description);
        }
        if !instructions.is_empty() {
            let t = form.reading(tr("Anleitung", "Instructions"), 80, false);
            t.change_value(&instructions);
        }
        let file_items: Vec<String> = files.iter().map(|f| format!("{} — {}", f.display_name(), f.size_text())).collect();
        let file_list = form.list(tr("Dateien (Eingabe = laden)", "Files (Enter = download)"), 140, false);
        set_list(&file_list, &file_items, Some(0));

        let btn_row = form.row();
        let dl_btn = btn_row.button(tr("Datei laden", "Download file"));
        let web_btn = btn_row.button(tr("Auf Thingiverse öffnen", "Open on Thingiverse"));

        let files_h = files.clone();
        let page_h = page.clone();
        file_list.on_char_hook(move |e| {
            if let WindowEventData::Keyboard(k) = &e {
                if k.get_key_code() == Some(WXK_RETURN) {
                    if let Some(f) = file_list.get_selection().and_then(|i| files_h.get(i as usize)) {
                        spawn_tv_download(vec![f.clone()], d, &page_h);
                    }
                    return;
                }
            }
            e.skip(true);
        });
        let files_d = files.clone();
        let page_d = page.clone();
        dl_btn.on_click(move |_| {
            if let Some(f) = file_list.get_selection().and_then(|i| files_d.get(i as usize)) {
                spawn_tv_download(vec![f.clone()], d, &page_d);
            } else {
                announce(tr("Keine Datei ausgewählt.", "No file selected."));
            }
        });
        if let Some(u) = url.clone() {
            web_btn.on_click(move |_| { shell_open(&u, ""); });
        } else {
            web_btn.enable(false);
        }
        file_list.set_focus();
        Box::new(|| true)
    });
}

fn spawn_tv_download(
    files: Vec<crate::engine::thingiverse::models::ThingFile>,
    dialog_win: Dialog,
    page: &LibrariesPage,
) {
    let Some(token) = app().config.borrow().thingiverse_token.clone() else {
        announce(tr("Nicht angemeldet.", "Not signed in."));
        return;
    };
    let client = TVClient::new(token);
    let download_dir = app().config.borrow().output_dir.join("Thingiverse");
    let total = files.len();
    let page = page.clone();

    app().spawn(
        move || -> Result<Vec<PathBuf>, String> {
            let mut paths = Vec::new();
            for file in &files {
                match client.download_file(file, &download_dir, |_, _| {}) {
                    Ok(p) => paths.push(p),
                    Err(e) => return Err(format!("{}: {e}", file.display_name())),
                }
            }
            Ok(paths)
        },
        || {},
        move |result| {
            finish_download(result, dialog_win, &page);
        },
    );
    announce(&trf!(
        "{} {} werden geladen…", "Downloading {} {}…",
        total, if total == 1 { tr("Datei", "file") } else { tr("Dateien", "files") }
    ));
}

// ── Printables details dialog ────────────────────────────────────────────────

fn p_details_dialog(details: &ModelDetails, page: &LibrariesPage) {
    let model = &details.model;
    let title = model.title();
    let url = model.web_url();
    let description = model.description.as_deref().map(p_html_to_text).unwrap_or_default();
    let files = details.files.clone();
    let page = page.clone();

    dialog(&app().frame(), &title, (680, 520), false, move |form, d| {
        if !description.is_empty() {
            let t = form.reading(tr("Beschreibung", "Description"), 100, false);
            t.change_value(&description);
        }
        let file_items: Vec<String> = files.iter().map(|f| format!("{} — {}", f.display_name(), f.size_text())).collect();
        let file_list = form.list(tr("Dateien (Eingabe = laden)", "Files (Enter = download)"), 160, false);
        set_list(&file_list, &file_items, Some(0));

        let btn_row = form.row();
        let dl_btn = btn_row.button(tr("Datei laden", "Download file"));
        let web_btn = btn_row.button(tr("Auf Printables öffnen", "Open on Printables"));

        let url_hook = url.clone();
        let url_dl = url.clone();
        let files_h = files.clone();
        let page_h = page.clone();
        file_list.on_char_hook(move |e| {
            if let WindowEventData::Keyboard(k) = &e {
                if k.get_key_code() == Some(WXK_RETURN) {
                    if let Some(f) = file_list.get_selection().and_then(|i| files_h.get(i as usize)) {
                        spawn_p_download(vec![f.clone()], d, &page_h, url_hook.clone());
                    }
                    return;
                }
            }
            e.skip(true);
        });
        let files_d = files.clone();
        let page_d = page.clone();
        dl_btn.on_click(move |_| {
            if let Some(f) = file_list.get_selection().and_then(|i| files_d.get(i as usize)) {
                spawn_p_download(vec![f.clone()], d, &page_d, url_dl.clone());
            } else {
                announce(tr("Keine Datei ausgewählt.", "No file selected."));
            }
        });
        if let Some(u) = url {
            web_btn.on_click(move |_| { shell_open(&u, ""); });
        } else {
            web_btn.enable(false);
        }
        file_list.set_focus();
        Box::new(|| true)
    });
}

fn spawn_p_download(
    files: Vec<crate::engine::printables::models::ModelFile>,
    dialog_win: Dialog,
    page: &LibrariesPage,
    model_url: Option<String>,
) {
    let download_dir = app().config.borrow().output_dir.join("Printables");
    let Some(client) = page.state.borrow().p_client.clone() else {
        announce(tr("Nicht angemeldet.", "Not signed in."));
        return;
    };
    let total = files.len();
    let page = page.clone();

    app().spawn(
        move || -> Result<Vec<PathBuf>, String> {
            let mut paths = Vec::new();
            for file in &files {
                match client.download_file(file, &download_dir, |_, _| {}) {
                    Ok(p) => paths.push(p),
                    Err(crate::engine::printables::api::ApiError::Forbidden) => {
                        // Download requires a Printables account — offer browser fallback
                        return Err(tr(
                            "Diese Datei erfordert ein Printables-Konto. Öffne das Modell im Browser und lade es dort herunter.",
                            "This file requires a Printables account. Open the model in the browser and download it there.",
                        ).to_string());
                    }
                    Err(e) => return Err(format!("{}: {e}", file.display_name())),
                }
            }
            Ok(paths)
        },
        || {},
        move |result| match result {
            Some(Ok(paths)) => {
                finish_download(Some(Ok(paths)), dialog_win, &page);
            }
            Some(Err(msg)) => {
                // If it's the auth error, offer to open in browser
                if let Some(url) = &model_url {
                    let url = url.clone();
                    let text = format!("{msg}\n\n{}", tr("Jetzt im Browser öffnen?", "Open in browser now?"));
                    let title = tr("Download nicht möglich", "Download not possible");
                    if ask(&app().frame(), title, &text, tr("Im Browser öffnen", "Open in browser"), tr("Schließen", "Close")) == Some(true) {
                        shell_open(&url, "");
                    }
                } else {
                    announce(&format!("{}: {msg}", tr("Download fehlgeschlagen", "Download failed")));
                }
            }
            None => {}
        },
    );
    announce(&trf!(
        "{} {} werden geladen…", "Downloading {} {}…",
        total, if total == 1 { tr("Datei", "file") } else { tr("Dateien", "files") }
    ));
}

// ── Shared download finish ───────────────────────────────────────────────────

fn finish_download(result: Option<Result<Vec<PathBuf>, String>>, dialog_win: Dialog, page: &LibrariesPage) {
    match result {
        Some(Ok(paths)) => {
            let msg = if paths.len() == 1 {
                trf!("{} geladen.", "{} downloaded.", paths[0].file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())
            } else {
                trf!("{} Dateien geladen.", "{} files downloaded.", paths.len())
            };
            announce(&msg);
            dialog_win.end_modal(ID_OK);
            let models: Vec<PathBuf> = paths.into_iter().filter(|p| {
                let n = p.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
                n.ends_with(".stl") || n.ends_with(".obj") || n.ends_with(".3mf")
            }).collect();
            if !models.is_empty() {
                models_open(models);
                app().go_to(Tab::Models);
            }
            drop(page);
        }
        Some(Err(msg)) => announce(&format!("{}: {msg}", tr("Download fehlgeschlagen", "Download failed"))),
        None => {}
    }
}
