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
/// padding, capped by the user's max message width. In a narrow pane, as on a
/// phone, it takes all there is, so that its right side isn't cut off.
fn cell_width(ctx: &RenderCtx) -> f32 {
    let least = ctx.total_width.clamp(240.0, 400.0);
    (ctx.total_width - 40.0).max(least).min(ctx.max_msg_width)
}

/// Width of what is in a cell. Text may push a wide cell's frame a little to the
/// right, but a narrow pane has no room for that.
fn content_width(ui: &egui::Ui, max_w: f32) -> f32 {
    if max_w < 400.0 { max_w.min(ui.available_width()) } else { max_w }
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
    let was_empty = text.is_empty();
    text.push('\n');
    let mut out = editor.show(ui, text);
    // A click on the extra line of an empty note would put an empty line
    // above what is typed.
    if was_empty && text == "\n" && let Some(cursor) = out.output.state.cursor.char_range()
        && cursor.primary.index.0 > 0
    {
        out.output.state.cursor.set_char_range(Some(Default::default()));
        out.output.state.clone().store(ui.ctx(), out.output.response.id);
    }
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

/// Into Edit mode: remembers the text Cancel and Esc go back to, and asks for
/// the editor to be focused once it's shown ("focus": true puts the cursor at
/// the start, false leaves it where it was).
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
        d.remove::<String>(edit_mode_id.with("saving"));
        d.remove::<bool>(edit_mode_id.with("changed"));
    });
}

/// The text Cancel and Esc go back to: from before Edit was pressed, or from
/// the last click on Save.
fn edit_original(ui: &egui::Ui, edit_mode_id: egui::Id) -> Option<String> {
    ui.data(|d| d.get_temp::<String>(edit_mode_id.with("original")))
}

/// Cancel or Esc: back to View mode with the original text. It's written to
/// the database too, since a focus loss earlier in this edit may have saved
/// a draft. A note that was empty before (one just inserted) goes.
fn cancel_edit(
    ui: &egui::Ui,
    actions: &mut ChatActions,
    msg: &ChatMsg,
    msg_ui: &mut ChatMsgUi,
    note_content: &str,
    edit_mode_id: egui::Id,
) {
    let original = edit_original(ui, edit_mode_id).unwrap_or_else(|| note_content.to_string());
    leave_edit_mode(ui, edit_mode_id);
    if original.trim().is_empty() {
        actions.delete_requests.push(msg.id);
        return;
    }
    msg_ui.is_rhai = Some(is_likely_rhai(&original));
    if msg.is_unsaved || note_content != original {
        actions.note_saves.push((msg.id, original));
    }
}

/// Whether anything was typed since Edit was pressed, or since the last click
/// on Save, so that Save and Cancel have something to do. `is_unsaved` isn't
/// enough to go by: pressing the mouse on a button takes the focus from the
/// editor, which saves the draft before the click is complete.
fn edit_changed(ui: &egui::Ui, msg: &ChatMsg, edit_mode_id: egui::Id) -> bool {
    let changed_id = edit_mode_id.with("changed");
    // Save was clicked on the frame before. Once the text is stored, it's
    // what Cancel goes back to. If that failed, nothing changes.
    if let Some(saved) = ui.data_mut(|d| d.remove_temp::<String>(edit_mode_id.with("saving")))
        && !msg.is_unsaved
    {
        ui.data_mut(|d| {
            d.insert_temp(edit_mode_id.with("original"), saved);
            d.remove::<bool>(changed_id);
        });
    }
    ui.data(|d| d.get_temp::<bool>(changed_id)).unwrap_or(false)
}

/// Save and Cancel, beside the title of a note being edited. Save stays in
/// Edit mode. Returns whether Cancel was clicked.
fn save_cancel_buttons(
    ui: &mut egui::Ui,
    actions: &mut ChatActions,
    msg: &ChatMsg,
    note_content: &str,
    edit_mode_id: egui::Id,
) -> bool {
    if ui.button(rust_i18n::t!("save_btn")).on_hover_text(rust_i18n::t!("save_note_hint")).clicked() {
        if msg.is_unsaved {
            actions.note_saves.push((msg.id, note_content.to_string()));
        }
        ui.data_mut(|d| {
            d.insert_temp(edit_mode_id.with("saving"), note_content.to_string());
            // Typing goes on where it was
            d.insert_temp(edit_mode_id.with("focus"), false);
        });
        ui.request_repaint();
    }
    ui.button(rust_i18n::t!("cancel_btn")).on_hover_text(rust_i18n::t!("cancel_note_hint")).clicked()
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
            render_msg_content(ui, ctx, actions, &fake_msg, fake_msg_ui, content_width(ui, max_w) as usize);
        });
    });
}

/// A note cell (`MsgRole::Cell`): rendered like any message in View mode, editable
/// as Markdown/Rhai in Edit mode. Saved on switching back to View, on focus
/// loss, on Save, or on Ctrl+S; Cancel and Esc return to View, discarding the
/// edit. A note still empty when Edit mode ends is removed, as the appender
/// never saves empty text. A note just inserted (`ChatMsgUi::open_in_edit`)
/// opens in Edit mode.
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

    if ctx.reading {
        msg_ui.open_in_edit = false;
        if is_edit_mode {
            msg_ui.leave_edit = true;
        }
    } else {
        msg_ui.show_source = false;
    }
    if std::mem::take(&mut msg_ui.leave_edit) && is_edit_mode {
        leave_edit_mode(ui, edit_mode_id);
        is_edit_mode = false;
    }
    if msg_ui.open_in_edit {
        msg_ui.open_in_edit = false;
        enter_edit_mode(ui, edit_mode_id, &note_content);
        is_edit_mode = true;
    }
    // Another window may have changed the note since Edit was pressed. Cancel
    // must not bring the old text back.
    if is_edit_mode && !edit_changed(ui, msg, edit_mode_id)
        && edit_original(ui, edit_mode_id).is_some_and(|original| original != note_content)
    {
        ui.data_mut(|d| d.insert_temp(edit_mode_id.with("original"), note_content.clone()));
    }

    let max_w = cell_width(ctx);

    cell_row(ui, max_w, |ui| {
        note_frame(ui).show(ui, |ui| {
            ui.horizontal(|ui| {
                if !ctx.reading {
                    render_msg_menu(ui, msg.id, actions, true);
                }

                let changed = is_edit_mode && edit_changed(ui, msg, edit_mode_id);
                // In a narrow pane, Save and Cancel need the title's place.
                if !changed || ui.available_width() > 400.0 {
                    ui.label(RichText::new(rust_i18n::t!("note_cell")).weak().small());
                }
                if changed {
                    if save_cancel_buttons(ui, actions, msg, &note_content, edit_mode_id) {
                        cancel_edit(ui, actions, msg, msg_ui, &note_content, edit_mode_id);
                        is_edit_mode = false;
                    }
                } else if let Some(local) = ctx.local {
                    // Whether it is saved in the open Folio doesn't matter here: the
                    // file never gets it.
                    if msg.is_unsaved || local.contains_key(&msg.id) {
                        ui.label(RichText::new(rust_i18n::t!("note_local")).color(ui.visuals().warn_fg_color).small())
                            .on_hover_text(rust_i18n::t!("note_local_hint"));
                    }
                } else if cfg!(not(target_arch = "wasm32")) && !ctx.reading {
                    // In the browser the Folio status covers even the active draft.
                    if msg.is_unsaved {
                        ui.label(RichText::new(rust_i18n::t!("unsaved")).color(ui.visuals().warn_fg_color).small());
                    } else {
                        ui.label(RichText::new("✔ Saved").color(egui::Color32::DARK_GREEN).small());
                    }
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("🗐").on_hover_text(rust_i18n::t!("copy_note")).clicked() {
                        ui.ctx().copy_text(note_content.clone());
                    }

                    if ctx.reading {
                        ui.toggle_value(&mut msg_ui.show_source, rust_i18n::t!("raw"));
                        return;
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

            if msg_ui.show_source {
                // `&str` can be selected and copied, but not changed.
                crate::chat::editor(ui)
                    .id_source(format!("note_source_{}", msg.id))
                    .with_syntax(syntax_for(is_rhai))
                    .with_numlines(false)
                    .with_rows(num_lines)
                    .vscroll(false)
                    .v_auto_shrink(true)
                    .desired_width(content_width(ui, max_w))
                    .show(ui, &mut note_content.as_str());
            } else if is_edit_mode {
                render_note_editor(
                    ui, actions, msg, msg_ui, &mut note_content,
                    num_lines, is_rhai, max_w, edit_mode_id,
                );
            } else {
                ui.add_space(5.0);
                render_msg_content(ui, ctx, actions, msg, msg_ui, content_width(ui, max_w) as usize);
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
        .desired_width(content_width(ui, max_w));
    let out = show_padded_editor(ui, editor, note_content);
    let response = &out.output.response;

    // Just switched to Edit mode: focus the editor, cursor at the start.
    // After Save: only focus it again.
    if let Some(to_start) = ui.data_mut(|d| d.remove_temp::<bool>(edit_mode_id.with("focus"))) {
        response.request_focus();
        if to_start {
            let mut state = out.output.state.clone();
            state.cursor.set_char_range(Some(egui::text::CCursorRange::one(egui::text::CCursor::new(0))));
            state.store(ui.ctx(), response.id);
        }
    }

    // Esc: the same as Cancel. egui drops the focus on Esc itself, so it shows
    // up as a focus loss here, and must be caught before the focus-loss save
    // below.
    if response.lost_focus() && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        cancel_edit(ui, actions, msg, msg_ui, note_content, edit_mode_id);
        return;
    }

    // Mark as unsaved while typing
    if response.changed() {
        msg_ui.is_rhai = Some(sticky_rhai(is_rhai, note_content));
        ui.data_mut(|d| d.insert_temp(edit_mode_id.with("changed"), true));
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
        if let Err(e) = inforno_folio::db::mk_chat(&view.db_conn, &mut new_chat) {
            return keep_draft(view, host, chat_id, draft_content, &e);
        } else {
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
        content: draft_content.clone(),
        ..Default::default()
    };

    let Some(target_chat) = view.open_chats.get_mut(&actual_chat_id) else { return };
    let talker_ids: Vec<i64> = target_chat.talkers.iter().map(|t| t.id).collect();
    let saved = inforno_folio::db::atomic(&view.db_conn, || {
        inforno_folio::db::mk_msg(&view.db_conn, &mut new_msg)?;
        inforno_folio::db::add_msg(&view.db_conn, actual_chat_id, new_msg.id, &talker_ids)
    });
    match saved {
        Ok(_) => {
            for talker in target_chat.talkers.iter_mut() {
                talker.msg_ids.push(new_msg.id);
            }
            if let Some(changed) = &mut view.changed { changed.insert(new_msg.id, None); }
            target_chat.msg_pool.insert(new_msg.id, new_msg);
        }
        Err(e) => keep_draft(view, host, actual_chat_id, draft_content, &e),
    }
}

/// A note that can't be saved stays in the field where it was typed.
fn keep_draft(view: &mut ChatView, host: &mut dyn ChatHost, chat_id: i64, draft: String, e: &rusqlite::Error) {
    host.error(format!("Couldn't save the note: {}", view.why(e)));
    if let Some(chat) = view.open_chats.get_mut(&chat_id) {
        chat.draft_note = draft;
    }
}