//! Chat view: the pane tree host (`ChatView::ui`) and the message list of one
//! chat (`render_chat_messages`). Rendering is split across submodules:
//! - `message`: user/assistant frames, headers, reasoning, attachments
//! - `cell`:    welcome note, note cells, the appender, draft commit
//! - `content`: a single message body (markdown, math, scores, Rhai, code blocks)
//! - `latex`:   LaTeX → SVG for math in markdown

use std::collections::HashMap;

use egui_commonmark::CommonMarkCache;
use rust_i18n::t;

use inforno_folio::types::{Chat, ChatMsg, MsgRole};

use crate::host::ChatHost;
use crate::view::{Changed, ChatView, why};

mod cell;
pub mod content;
pub(crate) mod latex;
mod message;
mod table;

/// Follow the web canvas palette while keeping desktop editor defaults intact.
pub(crate) fn editor(ui: &egui::Ui) -> bulat::editor::CodeEditor {
    use bulat::editor::{CodeEditor, ColorTheme};
    if cfg!(target_arch = "wasm32") {
        let theme = if ui.visuals().dark_mode { ColorTheme::SV } else { ColorTheme::GITHUB_LIGHT };
        CodeEditor::default().with_theme(theme).with_fontsize(14.0)
    } else {
        CodeEditor::default().with_theme(ColorTheme::SV)
    }
}

/// Byte cache shared by compiled math SVGs and decoded image attachments.
pub type MathCache = std::rc::Rc<std::cell::RefCell<HashMap<String, std::sync::Arc<[u8]>>>>;

/// What the UI keeps about one message between frames.
#[derive(Default, Clone)]
pub struct ChatMsgUi {
    pub show_raw: bool,
    /// Caches the syntax detection per message
    pub is_rhai: Option<bool>,
    /// A note just inserted ("Insert note below"): opens in Edit mode the
    /// next time it's drawn.
    pub open_in_edit: bool,
    /// What was typed is given up (`ChatView::drop_typed`): back to View mode the
    /// next time it's drawn.
    pub leave_edit: bool,
    /// In the reading mode, a note cell shows its text as it was written.
    pub show_source: bool,
}

/// Everything the message renderers read (plus the markdown cache and
/// the host, which they need mutably). Built once per `render_chat_messages` call.
struct RenderCtx<'a> {
    cache: &'a mut CommonMarkCache,
    math_cache: MathCache,
    host: &'a mut dyn ChatHost,
    /// Width of the pane the chat is drawn in.
    total_width: f32,
    /// User-adjustable cap on message width (Ctrl+[ / Ctrl+] / slider).
    max_msg_width: f32,
    /// `ChatView::changed`, while they are only here.
    local: Option<&'a Changed>,
    /// Only for reading: nothing is drawn that would change the Folio or run a script.
    reading: bool,
}

/// Everything the renderers want changed. The chat is borrowed immutably
/// while drawing, so mutations are queued here and applied afterwards by
/// `apply_actions`.
#[derive(Default)]
struct ChatActions {
    delete_requests: Vec<i64>,
    #[cfg(target_arch = "wasm32")]
    move_note: Option<(i64, bool)>,
    /// Note cells to turn into assistant messages (one way).
    cell_conversions: Vec<i64>,
    /// Messages to insert an empty note right after ("Insert note below").
    insert_note_below: Vec<i64>,
    /// (msg_id, text) of notes being typed, not saved yet.
    note_edits: Vec<(i64, String)>,
    /// (msg_id, text) of notes to save in the Folio.
    note_saves: Vec<(i64, String)>,
    /// (msg_id, output) from a Rhai ▶ Run
    rhai_updates: Vec<(i64, String)>,
    /// A score to show in a score pane: (ABC text, text to select, where it opens).
    score_pane_request: Option<(String, Option<nulla_render::abc::datatypes::Span>, crate::panes::ScorePlace)>,
    /// New appender text and whether it's now treated as Rhai.
    new_draft: Option<(String, bool)>,
    /// The appender lost focus (or Ctrl+Enter): commit it as a note cell.
    draft_lost_focus: bool,
}

impl ChatView {
    /// Draws the panes. `enabled` is false while a modal window is open over them.
    pub fn ui(&mut self, ui: &mut egui::Ui, host: &mut dyn ChatHost, enabled: bool) {
        let view = self;
        egui::CentralPanel::default()
        //.stick_to_the_bottom(true)
        .show(ui, |ui| {
            if !enabled {
                ui.disable();
            }

            // 1. Temporarily extract the tree from the view.
            // We replace it with a cheap, empty placeholder so the state remains valid.
            let mut tree = std::mem::replace(
                &mut view.pane_tree,
                egui_tiles::Tree::empty(egui::Id::unique("temp_tree"))
            );

            // 2. Create the behavior bridge WITH the new action queue
            let mut behavior = crate::panes::PaneBehavior {
                view,
                host,
                enabled,
                split_requests: Vec::new(),
                close_requests: Vec::new(),
                open_chat_requests: Vec::new(),
                float_requests: Vec::new(),
            };

            // 3. Render the layout
            tree.ui(&mut behavior, ui);

            // 3.1 Panes floating in windows over the main one, drawn by the same
            // behavior. Their list is out of `state` while they draw, like the tree.
            let mut floating = std::mem::take(&mut behavior.view.floating_panes);
            let floating_actions = behavior.floating_ui(ui.ctx(), &mut floating);

            // --- Layout Auto-Fix Pass ---
            // When a user drags the active tab out of a container to split the screen,
            // the old container still remembers that tab as "active", even though it's gone!
            // This sweep ensures every Tabs container points to a valid, existing child.
            let mut needs_repaint = false;
            for (_, tile) in tree.tiles.iter_mut() {
                if let egui_tiles::Tile::Container(egui_tiles::Container::Tabs(tabs)) = tile {
                    if !tabs.children.is_empty() {
                        // Check if the currently active tab actually exists inside this container
                        let has_valid_active = tabs.active.is_some_and(|id| tabs.children.contains(&id));

                        if !has_valid_active {
                            // The active tab was dragged away. Reset focus to the first remaining tab.
                            tabs.active = Some(tabs.children[0]);
                            needs_repaint = true;
                        }
                    }
                }
            }

            if needs_repaint {
                ui.ctx().request_repaint();
            }

            // Extract the queues to drop `behavior` and release the borrow on `state`
            let split_requests = behavior.split_requests;
            let close_requests = behavior.close_requests;
            let open_chat_requests = behavior.open_chat_requests;
            let float_requests = behavior.float_requests;

            // 4. Process any requested splits safely
            for (new_pane, direction) in split_requests {
                let new_tile = tree.tiles.insert_pane(new_pane);
                let new_tabs = tree.tiles.insert_tab_tile(vec![new_tile]);

                if let Some(root_id) = tree.root {
                    // Determine whether to split horizontally or vertically
                    let new_root = match direction {
                        crate::panes::SplitAction::Right => {
                            tree.tiles.insert_horizontal_tile(vec![root_id, new_tabs])
                        }
                        crate::panes::SplitAction::Down => {
                            tree.tiles.insert_vertical_tile(vec![root_id, new_tabs])
                        }
                    };
                    tree.root = Some(new_root);
                } else {
                    tree.root = Some(new_tabs);
                }
            }

            // 5. Process any requested closes safely
            for dead_id in close_requests {
                if view.active_tile_id == Some(dead_id) {
                    view.active_tile_id = None;
                    view.active_chat_id = None;
                }

                host.pane_closed(dead_id);

                // This safely removes the tab and cleans up its parent containers
                tree.remove_recursively(dead_id);
            }

            // 5.1 Floating windows: docked back as tabs, or closed
            for action in floating_actions {
                match action {
                    crate::panes::FloatingAction::Dock(id) => {
                        if let Some(i) = floating.iter().position(|f| f.id == id) {
                            crate::panes::dock_pane(&mut tree, floating.remove(i));
                            view.active_tile_id = Some(id);
                            if let Some(egui_tiles::Tile::Pane(crate::panes::Pane::Score { .. })) = tree.tiles.get(id) {
                                crate::score::restore_selection(ui.ctx(), crate::score::editor_id(id));
                            }
                            view.active_chat_id = match tree.tiles.get(id) {
                                Some(egui_tiles::Tile::Pane(crate::panes::Pane::Chat { chat_id })) => Some(*chat_id),
                                _ => None,
                            };
                            ui.ctx().request_repaint();
                        }
                    }
                    crate::panes::FloatingAction::Close(id) => {
                        floating.retain(|f| f.id != id);
                        if view.active_tile_id == Some(id) {
                            view.active_tile_id = None;
                            view.active_chat_id = None;
                        }
                        host.pane_closed(id);
                    }
                }
            }

            // 5.2 Tabs turned into floating windows ("Float" in the tab bar)
            for tile_id in float_requests {
                if let Some(fp) = crate::panes::float_pane(&mut tree, tile_id) {
                    if matches!(fp.pane, crate::panes::Pane::Score { .. }) {
                        crate::score::restore_selection(ui.ctx(), crate::score::editor_id(tile_id));
                    }
                    floating.push(fp);
                    ui.ctx().request_repaint();
                }
            }

            // 6. Put the updated tree and the floating panes back! (Safe because `behavior` is dead)
            view.pane_tree = tree;
            view.floating_panes = floating;

            // 6.1 Score panes asked for while the tree was out (clicks on chat scores)
            for (source, selection, place) in std::mem::take(&mut view.pending_score_panes) {
                crate::panes::open_score(view, ui.ctx(), source, selection, place);
            }

            // 6.5 Process Tab Upgrades (e.g., Temporary Notebooks converting to saved Chats)
            let upgrades = ui.data_mut(|d| {
                let u = d.get_temp::<Vec<(i64, i64)>>(egui::Id::unique("tab_upgrades")).unwrap_or_default();
                d.insert_temp(egui::Id::unique("tab_upgrades"), Vec::<(i64, i64)>::new());
                u
            });

            for (old_id, new_id) in upgrades {
                for (_, tile) in view.pane_tree.tiles.iter_mut() {
                    if let egui_tiles::Tile::Pane(crate::panes::Pane::Chat { chat_id: id }) = tile {
                        if *id == old_id {
                            *id = new_id;
                        }
                    }
                }
                for fp in view.floating_panes.iter_mut() {
                    if let crate::panes::Pane::Chat { chat_id: id } = &mut fp.pane {
                        if *id == old_id {
                            *id = new_id;
                        }
                    }
                }
                // Safely drop the old ghost chat from memory now that tabs are updated
                view.open_chats.remove(&old_id);
            }

            // 7. Process any requested chat opens
            for (chat_id, open_right) in open_chat_requests {
                // Guarantee the target chat is loaded into application memory
                view.load_chat(chat_id);

                // Route the UI appropriately
                if open_right {
                    crate::panes::open_chat_in_right_pane(view, chat_id);
                } else {
                    crate::panes::open_chat_in_tab(view, chat_id);
                }
            }
        });
    }
}

// --- Message list ---

/// Draws one chat and returns the screen-space top of each message row, in
/// order, for `apply_chat_nav` (empty when nothing was drawn).
#[tracing::instrument(skip_all)]
pub fn render_chat_messages(
    ui: &mut egui::Ui,
    view: &mut ChatView,
    host: &mut dyn ChatHost,
    chat_id: i64,
    total_width: f32,
) -> Vec<f32> {
    if std::env::var_os("NOCHAT").is_some() {
        return Vec::new();
    }
    let _render_span = tracing::info_span!("render_chat_messages", chat_id).entered();

    let max_msg_width = update_chat_width(ui, view, chat_id);

    if !view.open_chats.contains_key(&chat_id) {
        return Vec::new(); // Chat not loaded yet
    }

    let mut actions = ChatActions::default();
    let reading = view.is_reading();
    let msg_tops = {
        let mut ctx = RenderCtx {
            cache: &mut view.common_mark_cache,
            math_cache: view.math_cache.clone(),
            host: &mut *host,
            total_width,
            max_msg_width,
            local: view.changed.as_ref().filter(|_| view.only_here),
            reading,
        };
        let msg_ui_map = &mut view.chat_msg_ui;
        let chat = &view.open_chats[&chat_id];

        render_chat_body(ui, &mut ctx, &mut actions, msg_ui_map, chat_id, chat)
    };

    apply_actions(ui, view, host, chat_id, actions);

    render_width_slider(ui, view, chat_id, total_width, max_msg_width);
    msg_tops
}

/// Applies the Ctrl+[ / Ctrl+] width shortcuts and returns this chat's
/// current max message width (never below 400).
fn update_chat_width(ui: &mut egui::Ui, view: &mut ChatView, chat_id: i64) -> f32 {
    let mut max_msg_width = *view.chat_widths.entry(chat_id).or_insert(800.0);

    ui.input_mut(|i| {
        if i.consume_shortcut(&egui::KeyboardShortcut::new(egui::Modifiers::CTRL, egui::Key::OpenBracket)) {
            max_msg_width -= 50.0;
        }
        if i.consume_shortcut(&egui::KeyboardShortcut::new(egui::Modifiers::CTRL, egui::Key::CloseBracket)) {
            max_msg_width += 50.0;
        }
    });

    // Only enforce the minimum bound so it doesn't break layout
    max_msg_width = max_msg_width.max(400.0);
    view.chat_widths.insert(chat_id, max_msg_width);
    max_msg_width
}

/// Draws the Omnis (talker 0) timeline: user/system messages one per row,
/// consecutive assistant replies side by side in a grid, note cells, and
/// the appender at the bottom. Returns the screen-space top of each row (a
/// message, or a grid of replies), in order.
fn render_chat_body(
    ui: &mut egui::Ui,
    ctx: &mut RenderCtx,
    actions: &mut ChatActions,
    msg_ui_map: &mut HashMap<i64, ChatMsgUi>,
    chat_id: i64,
    chat: &Chat,
) -> Vec<f32> {
    let msg_pool = &chat.msg_pool;
    let mut msg_tops = Vec::new();

    if msg_pool.is_empty() {
        // No early return: the appender still renders beneath the welcome note.
        cell::render_welcome(ui, ctx, actions, msg_ui_map);
    }

    let Some(omnis) = chat.talkers.first() else { return msg_tops };
    let _omnis_span = tracing::info_span!("process_omnis_messages", talker_id = omnis.id).entered();

    let mut assistant_batch: Vec<i64> = Vec::new();

    for &msg_id in &omnis.msg_ids {
        let Some(msg) = msg_pool.get(&msg_id) else { continue };
        let _msg_span = tracing::info_span!("process_message", msg_id = msg_id, role = msg.msg_role.db_code()).entered();

        match msg.msg_role {
            MsgRole::User | MsgRole::System | MsgRole::Developer | MsgRole::Cell => {
                if !assistant_batch.is_empty() {
                    message::render_assistant_grid(ui, ctx, actions, msg_pool, msg_ui_map, &assistant_batch);
                    assistant_batch.clear();
                }
                msg_tops.push(ui.cursor().top());

                let msg_ui = msg_ui_map.entry(msg_id).or_default();
                if msg.msg_role == MsgRole::Cell {
                    cell::render_note_cell(ui, ctx, actions, msg, msg_ui);
                } else {
                    message::render_user_msg(ui, ctx, actions, msg, msg_ui);
                }
            }
            _ => {
                // The grid is drawn here when the batch ends; nothing is
                // drawn in between, so the cursor already marks its top.
                if assistant_batch.is_empty() {
                    msg_tops.push(ui.cursor().top());
                }
                assistant_batch.push(msg_id);
            }
        }
    }

    if !assistant_batch.is_empty() {
        let _assistant_grid_span = tracing::info_span!("render_assistant_grid", count = assistant_batch.len()).entered();
        message::render_assistant_grid(ui, ctx, actions, msg_pool, msg_ui_map, &assistant_batch);
    }

    if !ctx.reading {
        cell::render_appender(ui, ctx, actions, chat_id, chat);
    }
    msg_tops
}

/// Applies everything the renderers queued while the chat was borrowed.
fn apply_actions(
    ui: &mut egui::Ui,
    view: &mut ChatView,
    host: &mut dyn ChatHost,
    chat_id: i64,
    actions: ChatActions,
) {
    if !actions.note_edits.is_empty() || actions.new_draft.is_some() {
        host.draft_changed();
    }
    let mut draft_to_commit = None;

    if let Some(chat) = view.open_chats.get_mut(&chat_id) {
        #[cfg(target_arch = "wasm32")]
        if let Some((id, down)) = actions.move_note
            && let Some(omnis) = chat.talkers.first()
            && let Some(i) = omnis.msg_ids.iter().position(|msg| *msg == id)
            && (if down { i + 1 < omnis.msg_ids.len() } else { i > 0 })
        {
            let after = if down {
                Some(omnis.msg_ids[i + 1])
            } else {
                i.checked_sub(2).map(|j| omnis.msg_ids[j])
            };
            if let Err(e) = inforno_folio::db::move_msg(&view.db_conn, chat_id, id, after)
                .and_then(|_| inforno_folio::db::reload_msg_ids(&view.db_conn, chat))
            {
                host.error(e.to_string());
            }
        }
        // Out of this chat; the message itself goes only if no other chat
        // still has it.
        for id in &actions.delete_requests {
            match inforno_folio::db::remove_msg(&view.db_conn, chat_id, *id) {
                Ok(_) => {
                    chat.msg_pool.remove(id);
                    for talker in chat.talkers.iter_mut() {
                        talker.msg_ids.retain(|x| x != id);
                    }
                }
                Err(e) => {
                    host.error(format!("Couldn't delete the message: {}", e));
                }
            }
        }

        for id in actions.cell_conversions {
            match inforno_folio::db::convert_cell_to_assistant(&view.db_conn, chat_id, id) {
                Ok(Some(new_id)) => {
                    if let Some(mut m) = chat.msg_pool.remove(&id) {
                        m.msg_role = MsgRole::Assistant;
                        m.id = new_id;
                        chat.msg_pool.insert(new_id, m);
                    }
                    // Another chat uses the note: a copy took its place here.
                    if new_id != id {
                        for talker in chat.talkers.iter_mut() {
                            for m in talker.msg_ids.iter_mut().filter(|m| **m == id) {
                                *m = new_id;
                            }
                        }
                    }
                }
                Ok(None) => {} // not a cell (any more)
                Err(e) => {
                    host.error(format!("Couldn't convert the note: {}", e));
                }
            }
        }

        // An empty note right after the message, in every talker, opening in
        // Edit mode.
        for after in actions.insert_note_below {
            let mut note = ChatMsg { msg_role: MsgRole::Cell, ..Default::default() };
            let talker_ids: Vec<i64> = chat.talkers.iter().map(|t| t.id).collect();
            if let Err(e) = inforno_folio::db::mk_msg(&view.db_conn, &mut note) {
                host.error(format!("Couldn't insert the note: {}", why(&view.db_conn, &e)));
                continue;
            }
            let inserted = inforno_folio::db::insert_msg_after(&view.db_conn, chat_id, after, note.id, &talker_ids)
                .and_then(|_| inforno_folio::db::reload_msg_ids(&view.db_conn, chat));
            match inserted {
                Ok(()) => {
                    if let Some(changed) = &mut view.changed { changed.insert(note.id, None); }
                    view.chat_msg_ui.entry(note.id).or_default().open_in_edit = true;
                    chat.msg_pool.insert(note.id, note);
                }
                Err(e) => {
                    // The note is in no chat: it goes.
                    let _ = inforno_folio::db::remove_msg(&view.db_conn, chat_id, note.id);
                    host.error(format!("Couldn't insert the note: {}", why(&view.db_conn, &e)));
                }
            }
        }

        for (id, text) in actions.note_edits {
            if let Some(m) = chat.msg_pool.get_mut(&id) {
                m.set_unsaved(text);
            }
        }

        // A note that can't be saved stays "Unsaved".
        for (id, text) in actions.note_saves {
            match inforno_folio::db::mod_msg_content(&view.db_conn, id, &text) {
                Ok(()) => {
                    if let Some(m) = chat.msg_pool.get_mut(&id) {
                        if let Some(changed) = &mut view.changed {
                            let filed = changed.entry(id).or_insert_with(|| {
                                Some(m.stored.clone().filter(|_| m.is_unsaved).unwrap_or_else(|| m.source().to_owned()))
                            });
                            // After Cancel, for example, it is as in the file again.
                            if filed.as_ref() == Some(&text) { changed.remove(&id); }
                        }
                        m.set_source(text);
                        m.is_unsaved = false;
                    }
                }
                Err(e) => host.error(format!("Couldn't save the note: {}", why(&view.db_conn, &e))),
            }
        }

        for (id, out_text) in actions.rhai_updates {
            if let Some(m) = chat.msg_pool.get_mut(&id) {
                m.volatile_output = Some(out_text);
            }
        }

        if let Some((draft, is_rhai)) = actions.new_draft {
            chat.draft_note = draft;
            chat.draft_is_rhai = is_rhai;
        }

        if actions.draft_lost_focus && !chat.draft_note.trim().is_empty() {
            draft_to_commit = Some(std::mem::take(&mut chat.draft_note));
        }
    } // borrow on view.open_chats ends here

    if let Some(draft_content) = draft_to_commit {
        cell::commit_draft(ui, view, host, chat_id, draft_content);
    }

    // The pane tree is out of the view while chats draw; `ChatView::ui` opens it.
    if let Some(request) = actions.score_pane_request {
        // A popup opens centered on this chat's view (its clip rect here).
        if request.2 == crate::panes::ScorePlace::Window {
            let over = ui.clip_rect();
            ui.data_mut(|d| d.insert_temp(crate::panes::score_popup_over_id(&request.0), over));
        }
        view.pending_score_panes.push(request);
    }
}

/// Minimal width slider floating at the top of the chat viewport. Only
/// visible while hovered or being dragged.
fn render_width_slider(ui: &mut egui::Ui, view: &mut ChatView, chat_id: i64, total_width: f32, mut max_msg_width: f32) {
    let clip_rect = ui.clip_rect();
    let mut slider_rect = clip_rect;
    slider_rect.max.y = slider_rect.min.y + 12.0;

    let mut ui_top = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(slider_rect)
            .layout(egui::Layout::top_down(egui::Align::Center))
    );
    ui_top.scope(|ui| {
        // Determine if the mouse is inside the slider's bounding box
        let pointer_pos = ui.input(|i| i.pointer.hover_pos());
        let is_hovered = pointer_pos.map_or(false, |pos| slider_rect.contains(pos));

        // Fetch the drag state of THIS specific slider from the previous frame
        let state_id = ui.scope_id().with("slider_drag_state");
        let was_dragged_last_frame = ui.data(|d| d.get_temp::<bool>(state_id).unwrap_or(false));

        let show_slider = is_hovered || was_dragged_last_frame;

        // Not hovered and not dragging: hide the rail and the grabber
        if !show_slider {
            let visuals = ui.visuals_mut();
            visuals.widgets.inactive.bg_fill = egui::Color32::TRANSPARENT;
            visuals.widgets.inactive.bg_stroke = egui::Stroke::NONE;
            visuals.widgets.hovered.bg_fill = egui::Color32::TRANSPARENT;
            visuals.widgets.hovered.bg_stroke = egui::Stroke::NONE;
            visuals.widgets.active.bg_fill = egui::Color32::TRANSPARENT;
            visuals.widgets.active.bg_stroke = egui::Stroke::NONE;
            visuals.widgets.inactive.fg_stroke = egui::Stroke::NONE;
        }

        let prev_width = max_msg_width;
        let resp = ui.add_sized(
            [ui.available_width(), 12.0],
            // Allow the slider to extend to the current window size OR the currently saved max
            egui::Slider::new(&mut max_msg_width, 400.0..=(total_width.max(400.0).max(prev_width)))
                .show_value(false)
                .text("")
        );

        if show_slider {
            resp.clone().on_hover_text(
                egui::RichText::new(t!("adjust_message_width_tooltip"))
                    .strong()
                    .heading()
            );
        }

        // Save the exact drag state of this slider for the NEXT frame
        ui.data_mut(|d| d.insert_temp(state_id, resp.dragged()));

        // Instantly save state if the slider was dragged this frame
        if prev_width != max_msg_width {
            view.chat_widths.insert(chat_id, max_msg_width);
            ui.ctx().request_repaint();
        }
    });
}

// --- Navigation buttons ---

/// Where a chat navigation button takes the view.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ChatNav {
    /// The top of the chat.
    Top,
    /// Up: the start of the message being read, or of the previous one
    /// when the view already starts there.
    MessageBack,
    /// Down: the start of the next message.
    MessageForward,
    /// The bottom of the chat.
    Bottom,
}

/// Carries out a navigation button press from the last frame. Call at the
/// END of the chat ScrollArea's contents, after every nested ScrollArea:
/// egui hands a `scroll_to_rect` request to the first ScrollArea that ends
/// after it. A request also beats the chat's stick-to-bottom, which a
/// directly set offset wouldn't. `msg_tops` are the screen-space tops of
/// the message rows, as `render_chat_messages` returns them.
pub fn apply_chat_nav(ui: &egui::Ui, nav_id: egui::Id, msg_tops: &[f32]) {
    let Some(nav) = ui.data_mut(|d| {
        let nav = d.get_temp::<ChatNav>(nav_id);
        d.remove::<ChatNav>(nav_id);
        nav
    }) else {
        return;
    };
    let viewport = ui.clip_rect();
    let target = match nav {
        // Beyond either end is fine: the offset is clamped.
        ChatNav::Top => Some((ui.max_rect().top(), egui::Align::TOP)),
        ChatNav::Bottom => Some((ui.min_rect().bottom(), egui::Align::BOTTOM)),
        ChatNav::MessageBack | ChatNav::MessageForward => {
            // `scroll_to_rect` leaves an item spacing above its target.
            let slack = ui.spacing().item_spacing.y + 2.0;
            let forward = nav == ChatNav::MessageForward;
            message_target(msg_tops, viewport.top(), slack, forward).map(|y| (y, egui::Align::TOP))
        }
    };
    if let Some((y, align)) = target {
        ui.scroll_to_rect(egui::Rect::from_x_y_ranges(viewport.x_range(), y..=y), Some(align));
        ui.ctx().request_repaint();
    }
}

/// Where the view of a chat starts, kept from one frame to the next by
/// `keep_chat_anchor`.
#[derive(Clone, Copy)]
struct ChatAnchor {
    /// Width of the view.
    width: f32,
    /// The row the view starts in (0 is the content above the first
    /// message), and how far into it, as a fraction of its height.
    row: usize,
    fraction: f32,
    /// The view is at the bottom; stick-to-bottom keeps it there.
    at_bottom: bool,
}

/// Keeps a chat's view on the same text while the chat's width changes (a
/// splitter dragged, a window resized). The text reflows, and the same
/// offset would show other text, so the view goes back to the same place in
/// the message it started in, as a fraction of that message's height. Call
/// at the END of the chat ScrollArea's contents, like `apply_chat_nav`.
pub fn keep_chat_anchor(ui: &egui::Ui, anchor_id: egui::Id, msg_tops: &[f32]) {
    let viewport = ui.clip_rect();
    // the content's top, each message row's top, and the content's end
    let rows: Vec<f32> = std::iter::once(ui.max_rect().top())
        .chain(msg_tops.iter().copied())
        .chain(std::iter::once(ui.min_rect().bottom()))
        .collect();
    let width = viewport.width();

    let previous = ui.data(|d| d.get_temp::<ChatAnchor>(anchor_id));
    if let Some(prev) = previous
        && (prev.width - width).abs() > 0.5
        && !prev.at_bottom
        && prev.row + 1 < rows.len()
    {
        let (top, end) = (rows[prev.row], rows[prev.row + 1]);
        let delta = top + prev.fraction * (end - top) - viewport.top();
        if delta.abs() > 0.5 {
            ui.scroll_with_delta_animation(egui::vec2(0.0, -delta), egui::style::ScrollAnimation::none());
            ui.ctx().request_repaint();
        }
        // the same place until the width settles: the text moves only next frame
        ui.data_mut(|d| d.insert_temp(anchor_id, ChatAnchor { width, ..prev }));
        return;
    }

    let row = rows[..rows.len() - 1].iter().rposition(|&t| t <= viewport.top()).unwrap_or(0);
    let (top, end) = (rows[row], rows[row + 1]);
    let fraction = ((viewport.top() - top) / (end - top).max(1.0)).clamp(0.0, 1.0);
    let at_bottom = ui.min_rect().bottom() <= viewport.bottom() + 1.0;
    ui.data_mut(|d| d.insert_temp(anchor_id, ChatAnchor { width, row, fraction, at_bottom }));
}

/// Where a message button goes, given the rows' tops and the view's top. A
/// row starting at the view's top, or up to `slack` below it, counts as
/// where the view already is.
/// - Back: the nearest row top above the view's top: the start of the
///   message being read, or of the previous one when the view starts there.
/// - Forward: the first row top below the view's top.
///
/// None when there's no such row.
fn message_target(tops: &[f32], view_top: f32, slack: f32, forward: bool) -> Option<f32> {
    if forward {
        tops.iter().copied().find(|&t| t > view_top + slack)
    } else {
        tops.iter().copied().rev().find(|&t| t < view_top - 1.0)
    }
}

/// Navigation buttons floating over the chat's bottom-left corner, two
/// buttons' height above it (clear of the note appender's text), in a
/// column: ⌃ to the top; < and >, half
/// size and side by side, to the start of this message (or the previous
/// one) and of the next one; ⌄ to the bottom. They fade in together while
/// the pointer is near them. Call right after the chat's
/// `ScrollArea::show`, with its output; a press is carried out on the next
/// frame by `apply_chat_nav`.
pub fn chat_nav_buttons<R>(ui: &egui::Ui, scroll: &egui::scroll_area::ScrollAreaOutput<R>, nav_id: egui::Id) {
    const SIZE: f32 = 18.0; // fits in the chat's side padding
    const HALF: f32 = SIZE / 2.0;
    const INSET: f32 = 3.0;
    const GAP: f32 = 4.0;
    const REACH: f32 = 60.0; // how close the pointer must come to the buttons

    let viewport = scroll.inner_rect;
    // The column's bottom-left corner, two buttons' height above the chat's,
    // so the column stays clear of the note appender's text.
    let base = viewport.left_bottom() + egui::vec2(INSET, -INSET - 2.0 * SIZE);
    let bottom_top = base.y - SIZE;
    let row_top = bottom_top - GAP - HALF;
    let top_top = row_top - GAP - SIZE;
    let column = egui::Rect::from_min_max(egui::pos2(base.x, top_top), egui::pos2(base.x + SIZE, base.y));

    let near = ui
        .input(|i| i.pointer.hover_pos())
        .is_some_and(|p| viewport.contains(p) && column.distance_to_pos(p) < REACH);
    let opacity = ui.ctx().animate_bool_with_time(nav_id.with("opacity"), near, 0.15);
    if opacity == 0.0 {
        return;
    }

    // The two half-size buttons share the middle row, a pixel apart.
    let cx = base.x + SIZE / 2.0;
    let buttons = [
        (ChatNav::Top, egui::pos2(base.x, top_top), SIZE, rust_i18n::t!("nav_top")),
        (ChatNav::MessageBack, egui::pos2(cx - 0.5 - HALF, row_top), HALF,
            rust_i18n::t!("nav_prev")),
        (ChatNav::MessageForward, egui::pos2(cx + 0.5, row_top), HALF,
            rust_i18n::t!("nav_next")),
        (ChatNav::Bottom, egui::pos2(base.x, bottom_top), SIZE, rust_i18n::t!("nav_bottom")),
    ];
    for (slot, (nav, pos, size, tooltip)) in buttons.into_iter().enumerate() {
        egui::Area::new(nav_id.with(slot))
            .order(egui::Order::Foreground)
            .fixed_pos(pos)
            .show(ui.ctx(), |ui| {
                ui.multiply_opacity(opacity);
                let (rect, response) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::click());
                let visuals = ui.style().interact(&response);
                let painter = ui.painter();
                painter.circle(rect.center(), size / 2.0, visuals.weak_bg_fill, visuals.bg_stroke);
                paint_nav_icon(painter, rect.center(), nav, egui::Stroke::new(1.5, visuals.fg_stroke.color));

                if response.on_hover_text(tooltip).clicked() {
                    ui.data_mut(|d| d.insert_temp(nav_id, nav));
                    ui.ctx().request_repaint();
                }
            });
    }
}

/// The button's icon, drawn rather than a glyph so no font is needed: up
/// chevron; small left and right chevrons for the half-size buttons; down
/// chevron.
fn paint_nav_icon(painter: &egui::Painter, c: egui::Pos2, nav: ChatNav, stroke: egui::Stroke) {
    let v = egui::vec2;
    let seg = |a: egui::Vec2, b: egui::Vec2| {
        painter.line_segment([c + a, c + b], stroke);
    };
    match nav {
        ChatNav::Top => {
            seg(v(-4.0, 2.0), v(0.0, -2.0));
            seg(v(0.0, -2.0), v(4.0, 2.0));
        }
        ChatNav::MessageBack => {
            seg(v(1.0, -2.0), v(-1.0, 0.0));
            seg(v(-1.0, 0.0), v(1.0, 2.0));
        }
        ChatNav::MessageForward => {
            seg(v(-1.0, -2.0), v(1.0, 0.0));
            seg(v(1.0, 0.0), v(-1.0, 2.0));
        }
        ChatNav::Bottom => {
            seg(v(-4.0, -2.0), v(0.0, 2.0));
            seg(v(0.0, 2.0), v(4.0, -2.0));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::message_target;

    const TOPS: [f32; 3] = [0.0, 100.0, 300.0];

    #[test]
    fn message_back() {
        // Reading the middle of the second message: back to its top.
        assert_eq!(message_target(&TOPS, 150.0, 5.0, false), Some(100.0));
        // Already at its top, or within the slack: back to the previous one.
        assert_eq!(message_target(&TOPS, 100.0, 5.0, false), Some(0.0));
        assert_eq!(message_target(&TOPS, 96.0, 5.0, false), Some(0.0));
        // At the first message's top: nowhere further up.
        assert_eq!(message_target(&TOPS, 0.0, 5.0, false), None);
    }

    #[test]
    fn message_forward() {
        // Reading the middle of the second message: on to the third.
        assert_eq!(message_target(&TOPS, 150.0, 5.0, true), Some(300.0));
        // At its top, or within the slack: still the third.
        assert_eq!(message_target(&TOPS, 100.0, 5.0, true), Some(300.0));
        assert_eq!(message_target(&TOPS, 96.0, 5.0, true), Some(300.0));
        // Above the first message (the welcome note): the first one.
        assert_eq!(message_target(&TOPS, -50.0, 5.0, true), Some(0.0));
        // At the last message's top: nowhere further down.
        assert_eq!(message_target(&TOPS, 300.0, 5.0, true), None);
    }
}
