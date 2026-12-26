//! The search field over the chat list, and the tab with what it found. Both
//! apps show them as they are here.

use std::{collections::HashMap, time::Duration};

use inforno_folio::search::{Search, SearchScope};
use rust_i18n::t;

use crate::chat_tree::{chat_path, shown_title};
use crate::host::ChatHost;
use crate::search_highlight::{ChatHighlight, snippet_job};
use crate::split_button::SplitButton;
use crate::view::ChatView;

/// How much of each frame a running search takes, so that the window stays
/// usable while a large Folio is searched. In a browser there is no thread
/// to move it to, and an unlocked Folio exists only on this connection.
const STEP: Duration = Duration::from_millis(8);

/// The search field and its button. Enter or 🔍 searches; an emptied field
/// removes the highlights from opened chats.
pub fn search_field(ui: &mut egui::Ui, view: &mut ChatView) -> rusqlite::Result<()> {
    let search = ui.horizontal(|ui| {
        let field = ui.add(
            egui::TextEdit::singleline(&mut view.search_query)
                .hint_text(t!("search_hint"))
                .desired_width(ui.available_width() - 44.0),
        );
        if field.changed() && view.search_query.trim().is_empty() {
            view.chat_highlights.clear();
        }
        let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        ui.button("🔍").clicked() || enter
    }).inner;
    if search && !view.search_query.trim().is_empty() {
        let search = Search::start(&view.db_conn, &view.search_query, SearchScope::User)?;
        crate::panes::open_search_in_tab(view, search);
    }
    Ok(())
}

/// The results tab. It also carries the search on, a step per frame. Returns
/// the chat that was clicked, and whether to open it in the right pane.
pub fn results_pane(
    ui: &mut egui::Ui,
    search: &mut Search,
    view: &mut ChatView,
    host: &mut dyn ChatHost,
) -> Option<(i64, bool)> {
    if !search.is_done() {
        if let Err(e) = search.step(&view.db_conn, STEP) {
            host.error(e.to_string());
        }
        ui.ctx().request_repaint();
    }
    let mut open = None;
    ui.heading(t!("search_results", query = search.query));
    ui.separator();
    let places: HashMap<i64, usize> = view.db_chats.iter().enumerate().map(|(i, c)| (c.id, i)).collect();
    egui::ScrollArea::vertical().id_salt("search_scroll").show(ui, |ui| {
        for result in &search.results {
            ui.group(|ui| {
                let path = places.get(&result.chat_id).map(|&i| chat_path(&view.db_chats, i));
                if let Some(path) = path.filter(|path| !path.is_empty()) {
                    ui.weak(path);
                }
                let title = shown_title(&result.chat_title);
                // As wide as the title, but no wider than the tab
                let font = egui::TextStyle::Button.resolve(ui.style());
                let text = ui.painter().layout_no_wrap(title.to_owned(), font, egui::Color32::TRANSPARENT);
                let width = text.size().x + 2.0 * ui.spacing().button_padding.x;
                let button = SplitButton::new(title)
                    .id_salt(result.chat_id)
                    .desired_width(width.min(ui.available_width()))
                    .arrow_tooltip(t!("right_pane"))
                    .show(ui);
                if button.main_clicked || button.arrow_clicked {
                    view.chat_highlights.insert(result.chat_id, ChatHighlight::new(&search.query));
                    open = Some((result.chat_id, button.arrow_clicked));
                }
                match &result.snippet {
                    Some(snippet) => ui.label(snippet_job(ui, snippet, &search.query)),
                    None => ui.weak(t!("search_in_title")),
                };
            });
        }
        if !search.is_done() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.weak(t!("search_running"));
            });
        } else if search.results.is_empty() {
            ui.weak(t!("search_none"));
        }
    });
    open
}
