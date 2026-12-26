//! The chat list as a tree: which rows are shown, folding, the path of a
//! chat, and "Move to…". Both apps draw their own rows with it.

use std::collections::HashSet;

use inforno_folio::{db::set_chat_parent, search, types::DbChat};
use rust_i18n::t;

use crate::view::ChatView;

/// How far each level is set in, and how much of the width that may take.
const INDENT: f32 = 12.0;
const MAX_INDENT: f32 = 0.25;
/// Wide enough for a finger, with the height of the row.
const TOGGLE: f32 = 22.0;

/// What is folded: everything, until someone unfolds it or opens a chat
/// further down. Nothing of it is saved.
#[derive(Default)]
pub struct Folding {
    unfolded: HashSet<i64>,
    /// The active chat the list has already been unfolded for.
    pub(crate) shown: Option<i64>,
}

/// One row of the chat list.
pub struct TreeRow {
    /// Its place in `ChatView::db_chats`.
    pub index: usize,
    /// Whether it's unfolded, or None if there is nothing under it.
    pub open: Option<bool>,
    /// Scroll to it: it was just opened, maybe from somewhere else.
    pub reveal: bool,
    /// None if no chat is under another: the list then looks like a plain one.
    indent: Option<f32>,
}

impl TreeRow {
    /// The space before the title, with the triangle. True if that was clicked.
    pub fn toggle(&self, ui: &mut egui::Ui, height: f32) -> bool {
        let Some(indent) = self.indent else { return false };
        ui.add_space(indent.min(ui.available_width() * MAX_INDENT));
        let size = egui::vec2(TOGGLE, height);
        let Some(open) = self.open else {
            ui.allocate_exact_size(size, egui::Sense::hover());
            return false;
        };
        let hint = if open { t!("fold_chats") } else { t!("unfold_chats") };
        let (_, response) = ui.allocate_exact_size(size, egui::Sense::click());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::DisclosureTriangle, true, &*hint));
        let icon = egui::Rect::from_center_size(response.rect.center(), egui::Vec2::splat(12.0));
        egui::collapsing_header::paint_default_icon(ui, open as u8 as f32, &response.clone().with_new_rect(icon));
        response.on_hover_text(hint).clicked()
    }
}

impl ChatView {
    /// The rows to draw now. Call it once per frame.
    pub fn tree_rows(&mut self) -> Vec<TreeRow> {
        let reveal = self.active_chat_id.filter(|_| self.folding.shown != self.active_chat_id);
        self.folding.shown = self.active_chat_id;
        if let Some(id) = reveal {
            self.unfold_to(id);
        }
        let is_tree = self.db_chats.iter().any(|c| c.depth > 0);
        let mut rows = Vec::new();
        // The depth of the folded chat whose branch is being skipped.
        let mut folded: Option<usize> = None;
        for (index, chat) in self.db_chats.iter().enumerate() {
            if folded.is_some_and(|depth| chat.depth > depth) {
                continue;
            }
            let has_chats = self.db_chats.get(index + 1).is_some_and(|next| next.depth > chat.depth);
            let open = has_chats.then(|| self.folding.unfolded.contains(&chat.id));
            folded = (open == Some(false)).then_some(chat.depth);
            rows.push(TreeRow {
                index,
                open,
                reveal: reveal == Some(chat.id),
                indent: is_tree.then_some(chat.depth as f32 * INDENT),
            });
        }
        rows
    }

    /// Folds or unfolds what is under chat `id`.
    pub fn toggle_fold(&mut self, id: i64) {
        if !self.folding.unfolded.remove(&id) {
            self.folding.unfolded.insert(id);
        }
    }

    /// Unfolds every chat that `id` is under.
    fn unfold_to(&mut self, id: i64) {
        let above: Vec<i64> = self.chats_above(id).iter().map(|c| c.id).collect();
        self.folding.unfolded.extend(above);
    }

    /// The chats that `id` is under, the top one first.
    pub fn chats_above(&self, id: i64) -> Vec<&DbChat> {
        self.db_chats.iter().position(|c| c.id == id).map_or(Vec::new(), |index| above(&self.db_chats, index))
    }

    /// The place of chat `id` in the list, and how many chats are under it.
    fn branch(&self, id: i64) -> std::ops::Range<usize> {
        let Some(start) = self.db_chats.iter().position(|c| c.id == id) else { return 0..0 };
        let depth = self.db_chats[start].depth;
        let below = self.db_chats[start + 1..].iter().take_while(|c| c.depth > depth).count();
        start..start + 1 + below
    }

    /// The remark next to Delete: how many chats go with chat `id`.
    pub fn delete_remark(&self, id: i64) -> String {
        match self.branch(id).len() {
            0 | 1 => t!("delete_chat_remark").into(),
            n => t!("delete_branch_remark", count = n - 1).into(),
        }
    }

    /// Moves chat `id`, with everything under it, below `parent` or to the
    /// top level. False if that isn't possible, because `parent` is itself
    /// under it.
    pub fn move_chat(&mut self, id: i64, parent: Option<i64>) -> rusqlite::Result<bool> {
        let moved = set_chat_parent(&self.db_conn, id, parent)?;
        self.reload_db_chats();
        if moved {
            self.unfold_to(id);
        }
        Ok(moved)
    }
}

/// The chats above the one at `index`, the top one first.
fn above(chats: &[DbChat], index: usize) -> Vec<&DbChat> {
    let mut above = Vec::new();
    let mut depth = chats[index].depth;
    for chat in chats[..index].iter().rev() {
        if depth == 0 {
            break;
        }
        if chat.depth < depth {
            depth = chat.depth;
            above.push(chat);
        }
    }
    above.reverse();
    above
}

/// Where the chat at `index` is: "Trips › Riga". Empty at the top level.
/// Long titles are cut, so that the last ones aren't lost.
pub fn chat_path(chats: &[DbChat], index: usize) -> String {
    let short = |chat: &&DbChat| {
        let title = shown_title(&chat.title);
        match title.char_indices().nth(30) {
            Some((end, _)) => format!("{}…", title[..end].trim_end()),
            None => title.to_owned(),
        }
    };
    above(chats, index).iter().map(short).collect::<Vec<_>>().join(" › ")
}

/// A title on one line. A chat without one still needs something to click.
pub fn shown_title(title: &str) -> &str {
    match title.lines().next().unwrap_or_default().trim() {
        "" => "…",
        title => title,
    }
}

/// A row with a title. It starts at the left, so that the levels can be seen,
/// and is cut at the right.
pub fn title_button(ui: &mut egui::Ui, selected: bool, title: &str, size: [f32; 2]) -> egui::Response {
    ui.add_sized(size, egui::Button::selectable(selected, (title, egui::Atom::grow())).truncate())
}

/// "Move to…": the list of places a chat can go.
pub struct MoveChat {
    pub id: i64,
    filter: String,
}

impl MoveChat {
    pub fn new(id: i64) -> Self {
        Self { id, filter: String::new() }
    }

    /// Draws the list, `height` high. Returns where the chat should go once
    /// that was clicked: under a chat, or to the top level.
    pub fn ui(&mut self, ui: &mut egui::Ui, view: &ChatView, height: f32) -> Option<Option<i64>> {
        let branch = view.branch(self.id);
        let chat = view.db_chats.get(branch.start).filter(|c| c.id == self.id)?;
        ui.add(egui::Label::new(t!("move_chat", title = shown_title(&chat.title))).truncate());
        ui.add(
            egui::TextEdit::singleline(&mut self.filter)
                .hint_text(t!("move_filter"))
                .desired_width(ui.available_width()),
        );

        // Nothing under itself, so the chat's own branch isn't offered.
        let term = search::term(&self.filter);
        let places: Vec<usize> = (0..view.db_chats.len())
            .filter(|i| !branch.contains(i))
            .filter(|&i| term.is_empty() || search::find(&view.db_chats[i].title, &term).is_some())
            .collect();
        let mut chosen = None;
        let row_height = 29.0;
        let top = term.is_empty() as usize;
        egui::ScrollArea::vertical().id_salt("move_scroll").max_height(height).auto_shrink([false, true]).show_rows(
            ui, row_height, places.len() + top,
            |ui, rows| {
                for row in rows {
                    let place = row.checked_sub(top).map(|row| places[row]);
                    let target = place.map(|i| &view.db_chats[i]);
                    let text = match place {
                        None => t!("move_to_top").into_owned(),
                        Some(i) => {
                            let title = shown_title(&view.db_chats[i].title);
                            // Out of the tree, the title alone may not say which one it is.
                            let path = if term.is_empty() { String::new() } else { chat_path(&view.db_chats, i) };
                            if path.is_empty() { title.into() } else { format!("{title}  ({path})") }
                        }
                    };
                    let here = chat.parent == target.map(|c| c.id);
                    ui.push_id(target.map(|c| c.id), |ui| ui.horizontal(|ui| {
                        if let (true, Some(target)) = (term.is_empty(), target) {
                            // One level in, because the top level is a row too.
                            ui.add_space(((target.depth + 1) as f32 * INDENT).min(ui.available_width() * MAX_INDENT));
                        }
                        ui.add_enabled_ui(!here, |ui| {
                            let size = [ui.available_width(), row_height];
                            if title_button(ui, here, &text, size)
                                .on_disabled_hover_text(t!("move_here")).clicked()
                            {
                                chosen = Some(target.map(|c| c.id));
                            }
                        });
                    }));
                }
            },
        );
        if places.is_empty() && !term.is_empty() {
            ui.weak(t!("search_none"));
        }
        chosen
    }
}
