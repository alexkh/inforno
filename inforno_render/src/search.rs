//! The search field over the chat list, and the tab with what it found. Both
//! apps show them as they are here. `reach.rs` has what is behind them.

use std::{collections::HashMap, time::Duration};

use rust_i18n::t;

use crate::chat_tree::{chat_path, shown_title};
use crate::host::ChatHost;
use crate::reach::{FolioSearch, Found, Place, Reach, Target};
use crate::search_highlight::{ChatHighlight, snippet_job};
use crate::split_button::SplitButton;
use crate::view::ChatView;

/// How much of each frame a running search takes, so that the window stays
/// usable while a large Folio is searched. In a browser there is no thread
/// to move it to, and an unlocked Folio exists only on this connection.
pub const STEP: Duration = Duration::from_millis(8);

/// The Web says «фолио», the desktop «фолиант».
macro_rules! folio_text {
    ($key:literal $(, $name:ident = $value:expr)*) => {
        if cfg!(target_arch = "wasm32") { t!(concat!($key, "_web") $(, $name = $value)*) } else { t!($key $(, $name = $value)*) }
    };
}

/// The search field, its button, and the menu with the Folios to search.
/// Enter or 🔍 searches; an emptied field removes the highlights from opened
/// chats.
pub fn search_field(ui: &mut egui::Ui, view: &mut ChatView) -> rusqlite::Result<()> {
    let search = ui.horizontal(|ui| {
        // Any more than there is room for, and the panel grows.
        let button = |text: &str| {
            let font = egui::TextStyle::Button.resolve(ui.style());
            let text = ui.painter().layout_no_wrap(text.to_owned(), font, egui::Color32::TRANSPARENT).size().x;
            (text + 2.0 * ui.spacing().button_padding.x).ceil() + ui.spacing().item_spacing.x
        };
        let buttons = button("🔍") + button("▼");
        let field = ui.add(
            egui::TextEdit::singleline(&mut view.search_query)
                .hint_text(t!("search_hint"))
                .desired_width(ui.available_width() - buttons - 1.0),
        );
        if field.changed() && view.search_query.trim().is_empty() {
            view.chat_highlights.clear();
        }
        let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let clicked = ui.button("🔍").clicked();
        let menu = ui.button("▼").on_hover_text(t!("search_where"));
        view.reach.listing = egui::Popup::menu(&menu)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui: &mut egui::Ui| choose(ui, &mut view.reach))
            .is_some();
        clicked || enter
    }).inner;
    if !view.reach.chosen.is_empty() {
        ui.weak(folio_text!("search_in_count", count = view.reach.chosen.len()));
    }
    if search && !view.search_query.trim().is_empty() {
        view.start_search()?;
    }
    Ok(())
}

/// The Folios to choose from: the open one, then the others as the app lists
/// them. A folder's own box is for all of its Folios.
fn choose(ui: &mut egui::Ui, reach: &mut Reach) {
    ui.set_width(ui.ctx().content_rect().width().min(300.0) - 40.0);
    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
    let mut change: Option<(Vec<Place>, bool)> = None;
    let mut on = reach.is_chosen(&reach.here.key);
    if ui.checkbox(&mut on, folio_text!("search_here")).on_hover_text(&reach.here.name).changed() {
        change = Some((vec![reach.here.clone()], on));
    }
    let Some(listed) = reach.listed.as_ref() else {
        ui.weak("…");
        return;
    };
    let others: Vec<&Place> = listed.iter().filter(|p| p.key != reach.here.key).collect();
    if others.is_empty() {
        ui.weak(folio_text!("search_no_others"));
    } else {
        ui.horizontal(|ui| {
            // Buttons in a menu look like text otherwise.
            ui.visuals_mut().widgets.inactive.weak_bg_fill = ui.ctx().global_style().visuals.widgets.inactive.weak_bg_fill;
            ui.spacing_mut().button_padding = egui::vec2(6.0, 2.0);
            if ui.button(t!("search_all")).clicked() {
                change = Some((listed.iter().chain([&reach.here]).cloned().collect(), true));
            }
            if ui.button(folio_text!("search_only_here")).clicked() {
                change = Some((listed.iter().chain(&reach.chosen).filter(|p| p.key != reach.here.key).cloned().collect(), false));
            }
        });
        if reach.has_large() {
            // A button's text in this menu is cut off, but this has to be read.
            ui.add(egui::Label::new(egui::RichText::new(t!("search_large")).small()).wrap());
        }
        ui.separator();
        // Without a minimum, a menu that once was short stays short.
        let height = (ui.ctx().content_rect().height() - 200.0).clamp(80.0, 360.0);
        egui::ScrollArea::vertical().max_height(height).min_scrolled_height(height).show(ui, |ui| {
            for (i, group) in others.chunk_by(|a, b| a.group == b.group).enumerate() {
                let name = &group[0].group;
                if !name.is_empty() {
                    let count = group.iter().filter(|p| reach.is_chosen(&p.key)).count();
                    let mut all = count == group.len();
                    let label = egui::RichText::new(name).strong();
                    let some = count > 0 && !all;
                    if ui.add(egui::Checkbox::new(&mut all, label).indeterminate(some)).changed() {
                        change = Some((group.iter().map(|p| (*p).clone()).collect(), all));
                    }
                }
                let mut lines = |ui: &mut egui::Ui| for place in group {
                    let mut on = reach.is_chosen(&place.key);
                    ui.push_id(&place.key, |ui| {
                        if ui.checkbox(&mut on, &place.name).changed() {
                            change = Some((vec![(*place).clone()], on));
                        }
                    });
                };
                if name.is_empty() { lines(ui) } else { ui.indent(("search_group", i), lines); }
            }
        });
    }
    if let Some((places, on)) = change {
        reach.choose(&places, on);
    }
}

/// The results tab. It also carries the search in the open Folio on, a step
/// per frame. Returns the chat that was clicked, and whether to open it in the
/// right pane. One in another Folio is left for the app.
pub fn results_pane(
    ui: &mut egui::Ui,
    search: &mut FolioSearch,
    view: &mut ChatView,
    host: &mut dyn ChatHost,
) -> Option<(i64, bool)> {
    for group in &mut search.groups {
        if let Found::Here(found) = &mut group.found && !found.is_done() {
            if let Err(e) = found.step(&view.db_conn, STEP) {
                host.error(e.to_string());
            }
            ui.ctx().request_repaint();
        }
    }
    let mut open = None;
    let done = search.is_done();
    ui.heading(t!("search_results", query = search.query));
    ui.separator();
    let places: HashMap<i64, usize> = view.db_chats.iter().enumerate().map(|(i, c)| (c.id, i)).collect();
    // The usual search, in the open Folio alone, needs no names.
    let named = search.skipped > 0 || search.groups.len() > 1 || search.groups.iter().any(|g| matches!(g.found, Found::There { .. }));
    let mut nothing = true;
    egui::ScrollArea::vertical().id_salt("search_scroll").show(ui, |ui| {
        for (i, group) in search.groups.iter().enumerate() {
            let hits: Vec<_> = match &group.found {
                Found::Here(found) => found.results.iter().map(|result| {
                    (result, places.get(&result.chat_id).map(|&i| chat_path(&view.db_chats, i)).unwrap_or_default())
                }).collect(),
                Found::There { hits, .. } => hits.iter().map(|hit| (&hit.result, hit.path.clone())).collect(),
            };
            if hits.is_empty() { continue; }
            nothing = false;
            if named {
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.strong(&group.place.name);
                    if !group.place.group.is_empty() {
                        ui.weak(&group.place.group);
                    }
                });
            }
            // A copy of a Folio has the same chat ids.
            ui.push_id(i, |ui| for (result, path) in hits {
                ui.group(|ui| {
                    if !path.is_empty() {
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
                        let (chat, right) = (result.chat_id, button.arrow_clicked);
                        let searched_here = matches!(group.found, Found::Here(_));
                        if !searched_here && group.place.key != view.reach.here.key {
                            view.reach.clicked = Some(Target { key: group.place.key.clone(), chat, query: search.query.clone(), right });
                            ui.ctx().request_repaint();
                        } else if searched_here || places.contains_key(&chat) {
                            view.chat_highlights.insert(chat, ChatHighlight::new(&search.query));
                            open = Some((chat, right));
                        } else {
                            host.error(t!("search_chat_gone").into());
                        }
                    }
                    match &result.snippet {
                        Some(snippet) => ui.label(snippet_job(ui, snippet, &search.query)),
                        None => ui.weak(t!("search_in_title")),
                    };
                });
            });
        }
        if !done {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.weak(t!("search_running"));
            });
        } else if nothing {
            ui.weak(t!("search_none"));
        }
        if search.skipped > 0 {
            ui.add_space(6.0);
            ui.weak(folio_text!("search_skipped", count = search.skipped));
        }
    });
    open
}
