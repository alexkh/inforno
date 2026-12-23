//! Cells inside a chat (notebook-style): the welcome note shown in an empty
//! chat, note cells (`MsgRole::Cell`; Markdown or Rhai, view/edit), and the
//! appender at the bottom, which commits into a new note cell and promotes
//! a temporary chat to a saved one if needed.

use std::collections::HashMap;

use bulat::editor::{CodeEditor, CodeEditorOutput, Syntax};
use egui::{Margin, RichText, Stroke};

use inforno_folio::rhai_check::is_likely_rhai;
use inforno_folio::types::{Chat, ChatMsg, MsgRole};

use crate::host::ChatHost;
use crate::view::ChatView;

use super::content::render_msg_content;
use super::message::render_msg_menu;
use super::{ChatActions, ChatMsgUi, RenderCtx};

// --- Layout helpers ---

/// Width of every notebook cell: the pane width minus the chat view's
/// padding, capped by the user's max message width.
fn cell_width(ctx: &RenderCtx) -> f32 {
    (ctx.total_width - 40.0).max(400.0).min(ctx.max_msg_width)
}

/// A left-aligned row at most `max_w` wide that claims the rest of the line.
fn cell_row(ui: &mut egui::Ui, max_w: f32, add_contents: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal(|ui| {
        ui.set_max_width(max_w);
        ui.vertical(|ui| {
            ui.set_max_width(max_w);
            add_contents(ui);
        });
        ui.allocate_space(egui::vec2(ui.available_width(), 0.0));
    });
}

/// Frame shared by the welcome note and note cells.
fn note_frame(ui: &egui::Ui) -> egui::Frame {
    egui::Frame::default()
        .outer_margin(Margin { top: 5, right: 10, bottom: 5, left: 10 })
        .inner_margin(10.0)
        .fill(ui.visuals().extreme_bg_color)
        .corner_radius(5.0)
        .stroke(Stroke::new(1.0, ui.visuals().widgets.noninteractive.bg_stroke.color))
}

/// Shows `editor` with one extra trailing line (so the cursor can always
/// reach the end of the text) and strips that padding again afterwards.
fn show_padded_editor(ui: &mut egui::Ui, mut editor: CodeEditor, text: &mut String) -> CodeEditorOutput {
    text.push('\n');
    let out = editor.show(ui, text);
    if text.ends_with('\n') {
        text.pop();
        if text.ends_with('\r') {
            text.pop();
        }
    }
    out
}

/// Once text looks like Rhai it stays Rhai while being edited, until the
/// cell is emptied.
fn sticky_rhai(was_rhai: bool, text: &str) -> bool {
    if !was_rhai && is_likely_rhai(text) {
        true
    } else if was_rhai && text.trim().is_empty() {
        false
    } else {
        was_rhai
    }
}

fn syntax_for(is_rhai: bool) -> Syntax {
    if is_rhai { Syntax::rhai() } else { Syntax::from_mime("text/markdown") }
}

/// Ctrl+S (Cmd+S on macOS) while a cell's editor has focus: saves a note
/// cell and switches it back to View mode, or commits the appender.
const SAVE_SHORTCUT: egui::KeyboardShortcut = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::S);

/// Into Edit mode: remembers the text Esc goes back to, and asks for the
/// editor to be focused once it's shown.
fn enter_edit_mode(ui: &egui::Ui, edit_mode_id: egui::Id, content: &str) {
    ui.data_mut(|d| {
        d.insert_temp(edit_mode_id, true);
        d.insert_temp(edit_mode_id.with("original"), content.to_string());
        d.insert_temp(edit_mode_id.with("focus"), true);
    });
}

/// Back to View mode, forgetting the Edit-mode snapshot.
fn leave_edit_mode(ui: &egui::Ui, edit_mode_id: egui::Id) {
    ui.data_mut(|d| {
        d.insert_temp(edit_mode_id, false);
        d.remove::<String>(edit_mode_id.with("original"));
        d.remove::<bool>(edit_mode_id.with("focus"));
    });
}

// --- Cells ---

/// Fake note shown in an empty chat. Uses a fixed temporary id (-1) so its
/// UI state (e.g. Raw toggle) survives across frames.
pub(super) fn render_welcome(
    ui: &mut egui::Ui,
    ctx: &mut RenderCtx,
    actions: &mut ChatActions,
    msg_ui_map: &mut HashMap<i64, ChatMsgUi>,
) {
    let _welcome_span = tracing::info_span!("render_welcome_message").entered();
    let max_w = cell_width(ctx);

    let fake_msg = ChatMsg {
        id: -1,
        // Normalize so strict Markdown rules (e.g. table spacing) are met
        content: inforno_folio::db::normalize_code_blocks(&ctx.host.welcome()),
        ..Default::default()
    };
    let fake_msg_ui = msg_ui_map.entry(fake_msg.id).or_default();

    cell_row(ui, max_w, |ui| {
        note_frame(ui).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(rust_i18n::t!("note_cell")).weak().small());
                let color = if cfg!(target_arch = "wasm32") && ui.visuals().dark_mode {
                    egui::Color32::LIGHT_GREEN
                } else {
                    egui::Color32::DARK_GREEN
                };
                ui.label(RichText::new(rust_i18n::t!("welcome_cell")).color(color).small());
            });
            ui.add_space(5.0);
            render_msg_content(ui, ctx, actions, &fake_msg, fake_msg_ui, max_w as usize);
        });
    });
}

/// A note cell (`MsgRole::Cell`): rendered like any message in View mode, editable
/// as Markdown/Rhai in Edit mode. Saved on switching back to View, on focus
/// loss, or on Ctrl+S; Esc returns to View, discarding the edit. A note
/// still empty when Edit mode ends is removed, as the appender never saves
/// empty text. A note just inserted (`ChatMsgUi::open_in_edit`) opens in
/// Edit mode.
pub(super) fn render_note_cell(
    ui: &mut egui::Ui,
    ctx: &mut RenderCtx,
    actions: &mut ChatActions,
    msg: &ChatMsg,
    msg_ui: &mut ChatMsgUi,
) {
    // The text as written: `msg.content` is adjusted for drawing.
    let mut note_content = msg.source().to_string();
    let num_lines = note_content.lines().count().max(1);

    // Syntax detection runs once per message, then stays cached in UI state
    let is_rhai = *msg_ui.is_rhai.get_or_insert_with(|| is_likely_rhai(&note_content));

    let edit_mode_id = ui.scope_id().with(format!("note_edit_mode_{}", msg.id));
    let mut is_edit_mode = ui.data(|d| d.get_temp::<bool>(edit_mode_id).unwrap_or(false));

    if msg_ui.open_in_edit {
        msg_ui.open_in_edit = false;
        enter_edit_mode(ui, edit_mode_id, &note_content);
        is_edit_mode = true;
    }

    let max_w = cell_width(ctx);

    cell_row(ui, max_w, |ui| {
        note_frame(ui).show(ui, |ui| {
            ui.horizontal(|ui| {
                render_msg_menu(ui, msg.id, actions, true);

                ui.label(RichText::new(rust_i18n::t!("note_cell")).weak().small());
                // In the browser the Folio status covers even the active draft.
                #[cfg(not(target_arch = "wasm32"))]
                if msg.is_unsaved {
                    ui.label(RichText::new(rust_i18n::t!("unsaved")).color(ui.visuals().warn_fg_color).small());
                } else {
                    ui.label(RichText::new("✔ Saved").color(egui::Color32::DARK_GREEN).small());
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("🗐").on_hover_text(rust_i18n::t!("copy_note")).clicked() {
                        ui.ctx().copy_text(note_content.clone());
                    }

                    let toggle_label = if is_edit_mode { rust_i18n::t!("view_cell") } else { rust_i18n::t!("edit_cell") };
                    if ui.toggle_value(&mut is_edit_mode, toggle_label)
                        .on_hover_text(rust_i18n::t!("edit_keys"))
                        .clicked()
                    {
                        if is_edit_mode {
                            enter_edit_mode(ui, edit_mode_id, &note_content);
                        } else if note_content.trim().is_empty() {
                            // Nothing in it: the note goes
                            leave_edit_mode(ui, edit_mode_id);
                            actions.delete_requests.push(msg.id);
                        } else {
                            // Explicitly save when switching back to View mode
                            leave_edit_mode(ui, edit_mode_id);
                            if msg.is_unsaved {
                                actions.note_saves.push((msg.id, note_content.clone()));
                            }
                        }
                    }
                });
            });

            if is_edit_mode {
                render_note_editor(
                    ui, actions, msg, msg_ui, &mut note_content,
                    num_lines, is_rhai, max_w, edit_mode_id,
                );
            } else {
                ui.add_space(5.0);
                render_msg_content(ui, ctx, actions, msg, msg_ui, max_w as usize);
            }
        });
    });
}

fn render_note_editor(
    ui: &mut egui::Ui,
    actions: &mut ChatActions,
    msg: &ChatMsg,
    msg_ui: &mut ChatMsgUi,
    note_content: &mut String,
    num_lines: usize,
    is_rhai: bool,
    max_w: f32,
    edit_mode_id: egui::Id,
) {
    let msg_id = msg.id;
    let editor = crate::chat::editor(ui)
        .id_source(format!("note_{}", msg_id))
        .with_syntax(syntax_for(is_rhai))
        .with_numlines(false)
        .with_rows(num_lines + 1)
        .vscroll(false)
        .v_auto_shrink(true) // Uncap height to display full text
        .desired_width(max_w);
    let out = show_padded_editor(ui, editor, note_content);
    let response = &out.output.response;

    // Just switched to Edit mode: focus the editor, cursor at the start
    if ui.data_mut(|d| d.remove_temp::<bool>(edit_mode_id.with("focus"))).unwrap_or(false) {
        response.request_focus();
        let mut state = out.output.state.clone();
        state.cursor.set_char_range(Some(egui::text::CCursorRange::one(egui::text::CCursor::new(0))));
        state.store(ui.ctx(), response.id);
    }

    // Esc: back to View mode with the text from before Edit was pressed.
    // egui drops the focus on Esc itself, so it shows up as a focus loss
    // here, and must be caught before the focus-loss save below. The old
    // text is written to the database too, since a focus loss earlier in
    // this edit may have saved a draft. A note that was empty before (one
    // just inserted) goes.
    if response.lost_focus() && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        let original = ui.data(|d| d.get_temp::<String>(edit_mode_id.with("original")))
            .unwrap_or_else(|| note_content.clone());
        if original.trim().is_empty() {
            leave_edit_mode(ui, edit_mode_id);
            actions.delete_requests.push(msg_id);
            return;
        }
        msg_ui.is_rhai = Some(is_likely_rhai(&original));
        if msg.is_unsaved || *note_content != original {
            actions.note_saves.push((msg_id, original.clone()));
        }
        *note_content = original;
        leave_edit_mode(ui, edit_mode_id);
        return;
    }

    // Mark as unsaved while typing
    if response.changed() {
        msg_ui.is_rhai = Some(sticky_rhai(is_rhai, note_content));
        actions.note_edits.push((msg_id, note_content.clone()));
    }

    // Ctrl+S: save and switch back to View mode
    let mut force_save = false;
    if response.has_focus() && ui.input_mut(|i| i.consume_shortcut(&SAVE_SHORTCUT)) {
        force_save = true;
        response.surrender_focus();
        leave_edit_mode(ui, edit_mode_id);
    }

    // Leaving Edit mode with nothing in the note: it goes
    if force_save && note_content.trim().is_empty() {
        actions.delete_requests.push(msg_id);
        return;
    }

    // Commit to the database and mark as saved on focus loss, if anything
    // was typed
    if (response.lost_focus() || force_save) && (msg.is_unsaved || response.changed()) {
        actions.note_saves.push((msg_id, note_content.clone()));
    }
}

/// The always-present empty cell at the bottom of a chat. Its text lives in
/// `chat.draft_note`; it is committed (see `commit_draft`) on focus loss or
/// Ctrl+S.
pub(super) fn render_appender(
    ui: &mut egui::Ui,
    ctx: &RenderCtx,
    actions: &mut ChatActions,
    chat_id: i64,
    chat: &Chat,
) {
    let _appender_span = tracing::info_span!("render_notebook_appender").entered();
    ui.add_space(1.0);

    let max_w = cell_width(ctx);

    cell_row(ui, max_w, |ui| {
        egui::Frame::default()
            .outer_margin(Margin { top: 1, right: 1, bottom: 1, left: 1 })
            .inner_margin(1.0)
            .fill(ui.visuals().faint_bg_color)
            .corner_radius(5.0)
            .show(ui, |ui| {
                let mut draft_note = chat.draft_note.clone();
                let num_lines = draft_note.lines().count().max(1);

                let editor = crate::chat::editor(ui)
                    .id_source(format!("draft_{}", chat_id))
                    .with_syntax(syntax_for(chat.draft_is_rhai))
                    .with_numlines(false)
                    .with_rows(num_lines + 1)
                    .vscroll(false)
                    .v_auto_shrink(true) // Uncap height to display full text
                    .desired_width(max_w - 50.0);
                let out = show_padded_editor(ui, editor, &mut draft_note);
                let response = &out.output.response;

                // Placeholder text while empty
                if draft_note.is_empty() && !response.has_focus() {
                    ui.painter().text(
                        response.rect.min + egui::vec2(2.0, 2.0),
                        egui::Align2::LEFT_TOP,
                        if cfg!(target_arch = "wasm32") {
                            rust_i18n::t!("add_note").into_owned()
                        } else {
                            "Click to add a note or executable script...".to_owned()
                        },
                        egui::FontId::monospace(14.0),
                        if cfg!(target_arch = "wasm32") {
                            ui.visuals().weak_text_color()
                        } else {
                            ui.visuals().text_color().linear_multiply(0.5)
                        }
                    );
                }

                if response.has_focus() && ui.input_mut(|i| i.consume_shortcut(&SAVE_SHORTCUT)) {
                    response.surrender_focus();
                    actions.draft_lost_focus = true; // Force commit immediately
                }

                if response.changed() || draft_note != chat.draft_note {
                    let is_rhai = sticky_rhai(chat.draft_is_rhai, &draft_note);
                    actions.new_draft = Some((draft_note.clone(), is_rhai));
                }

                if response.lost_focus() {
                    actions.draft_lost_focus = true;
                }
            });
    });
}

/// Saves `draft_content` as a new note cell at the end of the chat, in
/// every talker.
///
/// A temporary chat (id <= 0) is first saved as it is, talkers and all
/// (e.g. from "New chat copying talkers"), titled after the draft's first
/// non-empty line. Its tab is retargeted through the `tab_upgrades` queue
/// in egui memory, because the pane tree is borrowed by the layout engine
/// right now (see `ChatView::ui`).
pub(super) fn commit_draft(
    ui: &mut egui::Ui,
    view: &mut ChatView,
    host: &mut dyn ChatHost,
    chat_id: i64,
    draft_content: String,
) {
    let mut actual_chat_id = chat_id;

    if actual_chat_id <= 0 {
        let mut new_chat = view.open_chats.get(&chat_id).cloned().unwrap_or_default();

        let title = draft_content.lines()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("Notebook")
            .trim();
        new_chat.title = if title.chars().count() > 40 {
            format!("{}...", title.chars().take(37).collect::<String>())
        } else {
            title.to_string()
        };

        // mk_chat() saves its talkers, Omnis (talker 0) included
        if let Ok(()) = inforno_folio::db::mk_chat(&view.db_conn, &mut new_chat) {
            actual_chat_id = new_chat.id;
            view.open_chats.insert(actual_chat_id, new_chat);
            view.active_chat_id = Some(actual_chat_id);

            ui.data_mut(|d| {
                let mut upgrades = d.get_temp::<Vec<(i64, i64)>>(egui::Id::unique("tab_upgrades")).unwrap_or_default();
                upgrades.push((chat_id, actual_chat_id));
                d.insert_temp(egui::Id::unique("tab_upgrades"), upgrades);
            });

            view.reload_db_chats();
        }
    }

    let mut new_msg = ChatMsg {
        id: 0,
        msg_role: MsgRole::Cell,
        content: draft_content,
        ..Default::default()
    };

    if let Ok(()) = inforno_folio::db::mk_msg(&view.db_conn, &mut new_msg) {
        let new_id = new_msg.id;
        if let Some(target_chat) = view.open_chats.get_mut(&actual_chat_id) {
            let talker_ids: Vec<i64> = target_chat.talkers.iter().map(|t| t.id).collect();
            match inforno_folio::db::add_msg(&view.db_conn, actual_chat_id, new_id, &talker_ids) {
                Ok(_) => {
                    target_chat.msg_pool.insert(new_id, new_msg);
                    for talker in target_chat.talkers.iter_mut() {
                        talker.msg_ids.push(new_id);
                    }
                }
                Err(e) => {
                    host.error(format!("Couldn't save the note: {}", e));
                }
            }
        }
    }
}