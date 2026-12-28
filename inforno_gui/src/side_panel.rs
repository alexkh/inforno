use inforno_core::{common::Chat, db::{delete_chat, export_chat_to_markdown, plan_delete_chat, DeleteChatReport}};
use crate::state::State;
use rust_i18n::t;
use inforno_render::{chat_tree::{MoveChat, shown_title}, split_button::SplitButton};

pub fn ui_side_panel(ui: &mut egui::Ui, state: &mut State) {
    // Testing aid: NOSIDE=1 skips the side panel entirely (like NOCHAT)
    if std::env::var_os("NOSIDE").is_some() {
        return;
    }
    egui::Panel::left("panel").show(ui, |ui| {
        // Disable main UI if a modal/rename is open to force focus
        if state.is_modal_open || state.chat_to_rename.is_some() || state.chat_to_move.is_some() || state.delete_chat_window.is_some() {
            ui.disable();
        }
        egui::ScrollArea::vertical().show(ui, |ui| {

            ui.add(egui::Image::new(
                egui::include_image!("../assets/inforno.webp"))
                .max_width(260.0)
                .corner_radius(5));

            crate::folios_panel::tabs(ui, state);
            if state.folios_panel.shown {
                crate::folios_panel::ui(ui, state);
                return;
            }

            if let Err(e) = inforno_render::search::search_field(ui, &mut state.view) {
                state.error_msg = Some(e.to_string());
            }

            // --- NEW: Horizontal Layout for New Chat actions ---
            ui.horizontal(|ui| {
                let new_chat_text = t!("new_chat_btn").to_string();
                let new_chat_tooltip = t!("new_chat_tooltip").to_string();

                // Calculate exactly how much width the button needs
                let font_id = egui::TextStyle::Button.resolve(ui.style());
                let text_width = ui.painter().layout_no_wrap(
                    new_chat_text.clone(), font_id,
                    egui::Color32::TRANSPARENT).size().x;
                let button_padding = ui.spacing().button_padding;
                let text_height = ui.text_style_height(&egui::TextStyle::Button);
                let _height = text_height + button_padding.y * 2.0;

                // Base text width + extra allocated space for the double-wide arrow
                let desired_width = text_width + button_padding.x * 2.0;

                let btn_resp = SplitButton::new(&new_chat_text)
                    .id_salt("new_chat_btn")
                    .main_tooltip(&new_chat_tooltip)
                    .arrow_tooltip(t!("right_button_tooltip"))
                    .desired_width(desired_width)
                    .show(ui);

                if btn_resp.main_clicked {
                    state.view.open_new_chat(Chat::default(), false);
                }

                if btn_resp.arrow_clicked {
                    state.view.open_new_chat(Chat::default(), true);
                }

                if ui.button(t!("new_chat_copying_talkers_btn")).on_hover_text(egui::RichText::new(t!("new_chat_copying_talkers_tooltip")).strong().heading()).clicked() {
                    let active_id = state.view.active_chat_id.unwrap_or(0);
                    let mut template = state.view.open_chats.get(&active_id).cloned().unwrap_or_default();
                    template.title = "Unnamed Chat".to_string();
                    template.parent = None;
                    template.msg_pool.clear();
                    for talker in &mut template.talkers {
                        talker.id = 0;
                        talker.msg_ids.clear();
                    }
                    state.view.open_new_chat(template, false);
                }

                if ui.button(t!("new_chat_copying_prompts_btn")).on_hover_text(egui::RichText::new(t!("new_chat_copying_prompts_tooltip")).strong().heading()).clicked() {
                    let active_id = state.view.active_chat_id.unwrap_or(0);
                    if let Some(chat) = state.view.open_chats.get(&active_id) {
                        extract_prompts(chat, &mut state.bottom_panel_state, &state.project_root);
                    }
                    state.view.open_new_chat(Chat::default(), false);
                }

                if ui.button(t!("new_chat_copying_talkers_prompts_btn")).on_hover_text(egui::RichText::new(t!("new_chat_copying_talkers_prompts_tooltip")).strong().heading()).clicked() {
                    let active_id = state.view.active_chat_id.unwrap_or(0);
                    let mut template = state.view.open_chats.get(&active_id).cloned().unwrap_or_default();
                    extract_prompts(&template, &mut state.bottom_panel_state, &state.project_root);
                    template.title = "Unnamed Chat".to_string();
                    template.parent = None;
                    template.msg_pool.clear();
                    for talker in &mut template.talkers {
                        talker.id = 0;
                        talker.msg_ids.clear();
                    }
                    state.view.open_new_chat(template, false);
                }
            });

            // Deleting needs all of `state`, so it waits until the loop is done.
            let mut ask_delete: Option<(i64, String)> = None;
            let mut silent_delete: Option<i64> = None;
            let mut clicked_chat_id = None; // 1. Create a temporary holder
            let mut right_clicked_chat_id: Option<i64> = None; // track right arrow clicks

            let mut toggled: Option<i64> = None;
            let mut new_under: Option<i64> = None;
            let mut menu_opened = false;

            // The rows of the tree that aren't folded away
            for row in state.view.tree_rows() {
                let db_chat = &state.view.db_chats[row.index];
                let line = ui.horizontal_top(|ui| {
                    ui.set_max_height(20.0);
                    ui.spacing_mut().item_spacing.x = 2.0;

                    let is_selected = state.view.active_chat_id == Some(db_chat.id);

                    // ONE layout. Right-to-Left.
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {

                        // 0. The indentation, and the triangle that folds
                        if row.toggle(ui, 20.0) {
                            toggled = Some(db_chat.id);
                        }

                        // 1. Gather Pane Badges
                        let mut prefixes = String::new();
                        if let Some(locations) = state.view.chat_locations.get(&db_chat.id) {
                            for loc in locations.iter().rev() {
                                prefixes.push_str(&format!("[{}] ", loc));
                            }
                        }

                        let raw_title = shown_title(&db_chat.title);

                        // 2. The Unified Split Button
                        // We pass the full available width to our custom component, which handles the hover split automatically.
                        let available_width = ui.available_width();
                        let btn_resp = SplitButton::new(raw_title)
                            .prefix(prefixes)
                            .id_salt(db_chat.id)
                            .selected(is_selected)
                            .transparent(true) // Transparent for sidebar!
                            .main_tooltip(&db_chat.title)
                            .arrow_tooltip(t!("right_button_tooltip"))
                            .left_tool("🔧") // <-- Enable the left tool
                            .left_tooltip(t!("chat_options_tooltip"))
                            .left_reveal_on_hover(true) // <-- Keep it invisible until the button is hovered
                            .desired_width(available_width)
                            .arrow_width(35.0)
                            .show(ui);

                        if btn_resp.main_clicked {
                            clicked_chat_id = Some(db_chat.id);
                        }
                        if btn_resp.arrow_clicked {
                            right_clicked_chat_id = Some(db_chat.id);
                        }

                        // 3. Wrench Menu Logic (Bound perfectly to the left tool region)
                        if let Some(left_resp) = btn_resp.left_response {
                            menu_opened |= left_resp.clicked();
                            let popup_id = ui.make_persistent_id(format!("wrench_menu_{}", db_chat.id));

                            egui::Popup::from_toggle_button_response(&left_resp)
                            .id(popup_id)
                            .close_behavior(egui::PopupCloseBehavior::CloseOnClick)
                            .show(|ui: &mut egui::Ui| {
                                ui.set_min_width(140.0); // Slightly wider to avoid squishing

                                // Force top-down layout so buttons stretch horizontally
                                ui.with_layout(egui::Layout::top_down_justified(egui::Align::LEFT), |ui| {

                                    if ui.add(egui::Button::new(egui::RichText::new(t!("rename_chat_btn"))).frame(false)).on_hover_text(egui::RichText::new(t!("rename_chat_tooltip")).heading()).clicked() {
                                        state.chat_to_rename = Some(db_chat.id);
                                        state.chat_rename_buffer = db_chat.title.split('\n').next().unwrap_or(&db_chat.title).trim().to_string();
                                        ui.close();
                                    }

                                    if ui.add(egui::Button::new(t!("new_sub_chat_btn")).frame(false)).clicked() {
                                        new_under = Some(db_chat.id);
                                        ui.close();
                                    }
                                    if ui.add(egui::Button::new(t!("move_chat_btn")).frame(false)).clicked() {
                                        state.chat_to_move = Some(MoveChat::new(db_chat.id));
                                        ui.close();
                                    }

                                    ui.separator();

                                    let plain_note = if state.protection.is_some() { format!("\n{}", t!("protect_export_plain")) } else { String::new() };
                                    if ui.add(egui::Button::new(egui::RichText::new(t!("export_chat_btn"))).frame(false)).on_hover_text(egui::RichText::new(format!("{}{}", t!("export_chat_tooltip"), plain_note)).heading()).clicked() {
                                        if let Ok(markdown) = export_chat_to_markdown(&state.view.db_conn, db_chat.id, &state.view.presets) {
                                            // Trigger the native egui dialog for saving
                                            state.pending_file_dialog_op = Some(inforno_core::common::FileOp::ExportChat);
                                            state.pending_export_content = Some(markdown);

                                            // Create a safe default filename based on the chat's title
                                            let safe_title = db_chat.title.replace(|c: char| !c.is_alphanumeric() && c != ' ' && c != '-', "_");
                                            let default_name = format!("{}.md", safe_title); // <--- Create the String

                                            state.file_dialog = egui_file_dialog::FileDialog::new()
                                                .default_file_name(&default_name) // <--- Pass it as a reference (&str)
                                                .add_file_filter(
                                                    "Markdown",
                                                    egui_file_dialog::Filter::new(|p: &std::path::Path| {
                                                        p.extension().is_some_and(|ext| ext == "md")
                                                    })
                                                );
                                            state.file_dialog.save_file();
                                        }
                                        ui.close();
                                    }

                                    if ui.add(egui::Button::new(egui::RichText::new("Export Notebook")).frame(false)).on_hover_text(egui::RichText::new(format!("Export as a raw Rhai Notebook v2{}", plain_note)).heading()).clicked() {
                                        if let Ok(ron_data) = inforno_core::db::export_notebook_to_ron(&state.view.db_conn, db_chat.id, &state.view.presets) {
                                            state.pending_file_dialog_op = Some(inforno_core::common::FileOp::ExportNotebook);
                                            state.pending_export_content = Some(ron_data);

                                            let safe_title = db_chat.title.replace(|c: char| !c.is_alphanumeric() && c != ' ' && c != '-', "_");
                                            let default_name = format!("{}.ron", safe_title);

                                            state.file_dialog = egui_file_dialog::FileDialog::new()
                                                .default_file_name(&default_name)
                                                .add_file_filter(
                                                    "Inforno Notebook",
                                                    egui_file_dialog::Filter::new(|p: &std::path::Path| {
                                                        p.extension().is_some_and(|ext| ext == "ron")
                                                    })
                                                );
                                            state.file_dialog.save_file();
                                        }
                                        ui.close();
                                    }

                                    ui.separator();

                                    let error_color = ui.visuals().error_fg_color;
                                    if ui.add(egui::Button::new(egui::RichText::new(t!("delete_chat_ask_btn")).color(error_color)).frame(false))
                                        .on_hover_text(egui::RichText::new(t!("delete_chat_ask_tooltip")).heading().color(error_color))
                                        .clicked()
                                    {
                                        ask_delete = Some((db_chat.id, db_chat.title.clone()));
                                        ui.close();
                                    }
                                    if ui.add(egui::Button::new(egui::RichText::new(t!("delete_chat_silent_btn")).color(error_color)).frame(false))
                                        .on_hover_text(egui::RichText::new(t!("delete_chat_silent_tooltip")).heading().color(error_color))
                                        .clicked()
                                    {
                                        silent_delete = Some(db_chat.id);
                                        ui.close();
                                    }
                                    // For both of them
                                    ui.weak(state.view.delete_remark(db_chat.id));
                                });
                            });
                        }
                    });
                });
                if row.reveal {
                    line.response.scroll_to_me(None);
                }
            }

            if let Some(chat_id) = toggled {
                state.view.toggle_fold(chat_id);
            }
            if let Some(parent) = new_under {
                state.view.open_new_sub_chat(parent);
            }
            if menu_opened {
                // Another program may have changed the Folio: the remark next
                // to Delete has to count what is there now.
                state.view.reload_db_chats();
            }
            if let Some(chat_id) = silent_delete {
                match delete_chat(&state.view.db_conn, chat_id) {
                    Ok(report) => state.view.forget_deleted_chats(&report.chats),
                    Err(e) => state.error_msg = Some(t!("delete_chat_error", error = e).into()),
                }
            }
            if let Some((chat_id, title)) = ask_delete {
                match plan_delete_chat(&state.view.db_conn, chat_id) {
                    Ok(report) => {
                        state.delete_chat_window = Some(DeleteChatWindow { chat_id, title, report, done: false });
                    }
                    Err(e) => state.error_msg = Some(t!("delete_chat_look_error", error = e).into()),
                }
            }

            // 3. Handle the click outside the loop safely!
            if let Some(chat_id) = clicked_chat_id {
                state.view.load_chat(chat_id);
                inforno_render::panes::open_chat_in_tab(&mut state.view, chat_id);
            }

            // Handle opening in the right pane!
            if let Some(chat_id) = right_clicked_chat_id {
                state.view.load_chat(chat_id);
                inforno_render::panes::open_chat_in_right_pane(&mut state.view, chat_id);
            }
        });
    });

    // --- RENAME POPUP WINDOW ---
    // This draws a small window on top of everything if a chat is being renamed
    render_rename_window(ui, state);
    render_move_window(ui, state);

    render_delete_chat_window(ui, state);
}

/// "Delete…" on a chat: first what would go and what would stay, then,
/// once confirmed, what went.
pub struct DeleteChatWindow {
    pub chat_id: i64,
    pub title: String,
    /// What would be deleted until `done`, then what was.
    pub report: DeleteChatReport,
    pub done: bool,
}

/// The "Delete…" window: the plan and a Delete button, then the report,
/// with the ids to copy and a command to look at the kept messages.
fn render_delete_chat_window(ui: &mut egui::Ui, state: &mut State) {
    use crate::folio_convert::{id_list, joined};

    let Some(window) = &state.delete_chat_window else { return };
    let chat_id = window.chat_id;
    let mut open = true;
    let mut confirm = false;
    let mut close = false;

    egui::Window::new(if window.done { t!("delete_chat_done_title") } else { t!("delete_chat_title") })
        .id(egui::Id::unique("delete_chat_window"))
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ui, |ui| {
            ui.set_max_width(560.0);
            let report = &window.report;
            let under = report.chats.len().saturating_sub(1);
            let kept = joined(report.kept_msgs.iter().map(|(id, chats)| {
                t!("delete_chat_kept_in", id = id, chats = joined(chats))
            }));
            let kept_ids = joined(report.kept_msgs.iter().map(|(id, _)| id));

            let title = shown_title(&window.title);
            ui.label(if window.done {
                t!("delete_chat_done", title = title)
            } else {
                t!("delete_chat_question", title = title)
            });
            if under > 0 {
                ui.label(if window.done {
                    t!("delete_chat_done_under", count = under)
                } else {
                    t!("delete_chat_under", count = under)
                });
            }
            ui.add_space(8.0);
            id_list(ui, "delete_chats", &t!("chats_label"), &joined(&report.chats));

            let deleted_label = if window.done {
                t!("delete_chat_deleted_msgs", count = report.deleted_msgs.len())
            } else {
                t!("delete_chat_doomed_msgs", count = report.deleted_msgs.len())
            };
            id_list(ui, "delete_deleted", &deleted_label, &joined(&report.deleted_msgs));
            if window.done && !report.deleted_msgs.is_empty() {
                ui.weak(t!("delete_chat_gone"));
            }

            if !report.kept_msgs.is_empty() {
                let kept_label = if window.done {
                    t!("delete_chat_kept_msgs", count = report.kept_msgs.len())
                } else {
                    t!("delete_chat_staying_msgs", count = report.kept_msgs.len())
                };
                id_list(ui, "delete_kept", &kept_label, &kept);
                let command = format!(
                    "sqlite3 -readonly '{}' \"select id, role, substr(content, 1, 80) from rno_msg where id in ({})\"",
                    state.folio.display(), kept_ids
                );
                id_list(ui, "delete_command", &t!("delete_chat_terminal"), &command);
            }

            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if window.done {
                    if ui.button(t!("close_btn")).clicked() {
                        close = true;
                    }
                } else {
                    let delete = egui::Button::new(
                        egui::RichText::new(t!("delete_chat_btn")).color(ui.visuals().error_fg_color),
                    );
                    if ui.add(delete).clicked() {
                        confirm = true;
                    }
                    if ui.button(t!("cancel_btn")).clicked() {
                        close = true;
                    }
                    ui.weak(t!("delete_chat_remark"));
                }
            });
        });

    if confirm {
        match delete_chat(&state.view.db_conn, chat_id) {
            Ok(report) => {
                state.view.forget_deleted_chats(&report.chats);
                if let Some(window) = state.delete_chat_window.as_mut() {
                    window.report = report;
                    window.done = true;
                }
            }
            Err(e) => {
                state.error_msg = Some(t!("delete_chat_error", error = e).into());
                state.delete_chat_window = None;
            }
        }
    }
    if close || !open {
        state.delete_chat_window = None;
    }
}

/// The "Move to…" window. A click on a place moves the chat there.
fn render_move_window(ui: &mut egui::Ui, state: &mut State) {
    let Some(moving) = &mut state.chat_to_move else { return };
    let id = moving.id;
    let mut open = true;
    let mut cancel = false;
    let mut target = None;
    egui::Window::new(t!("move_chat_btn"))
        .id(egui::Id::unique("move_chat_window"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ui, |ui| {
            ui.set_width(360.0);
            target = moving.ui(ui, &state.view, 300.0);
            ui.add_space(8.0);
            cancel = ui.button(t!("cancel_btn")).clicked();
        });
    if let Some(parent) = target {
        match state.view.move_chat(id, parent) {
            Ok(true) => {}
            Ok(false) => state.error_msg = Some(t!("move_refused").into()),
            Err(e) => state.error_msg = Some(e.to_string()),
        }
    }
    if target.is_some() || cancel || !open {
        state.chat_to_move = None;
    }
}

// Helper function to extract prompts and re-attach files
fn extract_prompts(
    chat: &Chat,
    bottom_state: &mut crate::bottom_panel::BottomPanelState,
    project_root: &Option<std::path::PathBuf>,
) {
    let mut first_sys = None;
    let mut first_usr = None;
    let mut details = None;

    // Omnis (talker 0) contains all the ordered messages
    if let Some(omnis) = chat.talkers.first() {
        for msg_id in &omnis.msg_ids {
            if let Some(msg) = chat.msg_pool.get(msg_id) {
                if first_sys.is_none() && msg.msg_role == inforno_core::common::MsgRole::System {
                    first_sys = Some(msg.content.clone());
                }
                if first_usr.is_none() && msg.msg_role == inforno_core::common::MsgRole::User {
                    first_usr = Some(msg.content.clone());
                    details = msg.details.clone();
                }
                if first_sys.is_some() && first_usr.is_some() {
                    break;
                }
            }
        }
    }

    if let Some(sys) = first_sys {
        bottom_state.system_prompt_edited = sys;
        bottom_state.show_system_prompt = true;
    } else {
        bottom_state.system_prompt_edited.clear();
        bottom_state.show_system_prompt = false;
    }

    if let Some(usr) = first_usr {
        bottom_state.prompt_edited = usr;
    } else {
        bottom_state.prompt_edited.clear();
    }

    bottom_state.pending_attachments.clear();
    if let Some(det) = details {
        if let Ok(atts) = serde_json::from_str::<Vec<inforno_core::common::Attachment>>(&det) {
            for mut att in atts {
                let mut reattached = false;

                // Try to re-attach from project root
                if let Some(root) = project_root {
                    let path = root.join(&att.filename);
                    if let Ok(content) = std::fs::read_to_string(&path) {
                        att.content = content;
                        reattached = true;
                    }
                }

                // Try to re-attach if it's an absolute path
                if !reattached {
                    let path = std::path::PathBuf::from(&att.filename);
                    if path.is_absolute() {
                        if let Ok(content) = std::fs::read_to_string(&path) {
                            att.content = content;
                        }
                    }
                }
                bottom_state.pending_attachments.push(att);
            }
        }
    }
}

// Helper function to handle the popup logic
fn render_rename_window(ui: &mut egui::Ui, state: &mut State) {
    if let Some(chat_id) = state.chat_to_rename.clone() {
        let mut open = true;

        // Center the window and fix the size
        egui::Window::new("Rename Chat")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ui, |ui| {

                ui.label("Enter new name:");

                // Text input
                let response = ui.text_edit_singleline(
                        &mut state.chat_rename_buffer);

                // Auto-focus the input box when window opens
                if response.lost_focus() && ui.input(
                        |i| i.key_pressed(egui::Key::Enter)) {
                    // Trigger save on Enter key
                    save_rename(state, chat_id);
                }

                ui.add_space(10.0);

                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        state.chat_to_rename = None;
                    }
                    if ui.button("Save").clicked() {
                        save_rename(state, chat_id);
                    }
                });
            });

        // Handle window close via 'X' button
        if !open {
            state.chat_to_rename = None;
        }
    }
}

// Helper to save changes to DB and State
fn save_rename(state: &mut State, chat_id: i64) {
    match state.view.rename_chat(chat_id, &state.chat_rename_buffer) {
        Ok(()) => {
            println!("Renamed chat {} to {}", chat_id, state.chat_rename_buffer.trim());
            state.chat_to_rename = None;
        }
        Err(error) => println!("Error: could not rename chat in the Folio: {}", error),
    }
}
