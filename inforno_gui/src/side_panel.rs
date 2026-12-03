use inforno_core::{common::Chat, db::{delete_chat, export_chat_to_markdown, fetch_chat, plan_delete_chat, DeleteChatReport}};
use crate::state::State;
use crate::split_button;
use rust_i18n::t;
use split_button::SplitButton;

pub fn ui_side_panel(ui: &mut egui::Ui, state: &mut State) {
    // Testing aid: NOSIDE=1 skips the side panel entirely (like NOCHAT)
    if std::env::var_os("NOSIDE").is_some() {
        return;
    }
    egui::Panel::left("panel").show(ui, |ui| {
        // Disable main UI if a modal/rename is open to force focus
        if state.is_modal_open || state.chat_to_rename.is_some() || state.delete_chat_window.is_some() {
            ui.disable();
        }
        egui::ScrollArea::vertical().show(ui, |ui| {

            ui.add(egui::Image::new(
                egui::include_image!("../assets/inforno.webp"))
                .max_width(260.0)
                .corner_radius(5));

            ui.label(t!("chats_label"));

            ui.horizontal(|ui| {
                let response = ui.add(
                    egui::TextEdit::singleline(&mut state.search_query)
                        .hint_text("Search chats...")
                        .desired_width(ui.available_width() - 80.0)
                );

                // Emptying the search box also removes the highlights from opened chats
                if response.changed() && state.search_query.trim().is_empty() {
                    state.chat_highlights.clear();
                }

                // Allow triggering search on button click OR pressing Enter
                let enter_pressed = response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));

                if (ui.button("🔍").clicked() || enter_pressed) && !state.search_query.trim().is_empty() {
                    if let Ok(results) = inforno_core::db::search_chats(&state.db_conn, &state.search_query, inforno_core::db::SearchScope::User) {
                        crate::panes::open_search_results_in_tab(state, state.search_query.clone(), results);
                    }
                }
            });

            // --- NEW: Horizontal Layout for New Chat actions ---
            ui.horizontal(|ui| {
                // Helper to find the next available temporary ID (0, -1, -2...)
                let get_temp_id = |state: &State| {
                    let mut id = 0;
                    while state.open_chats.contains_key(&id) { id -= 1; }
                    id
                };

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
                    let temp_id = get_temp_id(state);
                    let mut new_chat = Chat::default();
                    new_chat.id = temp_id;
                    state.open_chats.insert(temp_id, new_chat);
                    crate::panes::open_chat_in_tab(state, temp_id);
                }

                if btn_resp.arrow_clicked {
                    let temp_id = get_temp_id(state);
                    let mut new_chat = Chat::default();
                    new_chat.id = temp_id;
                    state.open_chats.insert(temp_id, new_chat);
                    crate::panes::open_chat_in_right_pane(state, temp_id);
                }

                if ui.button(t!("new_chat_copying_talkers_btn")).on_hover_text(egui::RichText::new(t!("new_chat_copying_talkers_tooltip")).strong().heading()).clicked() {
                    let active_id = state.active_chat_id.unwrap_or(0);
                    let temp_id = get_temp_id(state);
                    let mut template = state.open_chats.get(&active_id).cloned().unwrap_or_default();
                    template.id = temp_id;
                    template.title = "Unnamed Chat".to_string();
                    template.msg_pool.clear();
                    for talker in &mut template.talkers {
                        talker.id = 0;
                        talker.msg_ids.clear();
                    }
                    state.open_chats.insert(temp_id, template);
                    crate::panes::open_chat_in_tab(state, temp_id);
                }

                if ui.button(t!("new_chat_copying_prompts_btn")).on_hover_text(egui::RichText::new(t!("new_chat_copying_prompts_tooltip")).strong().heading()).clicked() {
                    let active_id = state.active_chat_id.unwrap_or(0);
                    if let Some(chat) = state.open_chats.get(&active_id) {
                        extract_prompts(chat, &mut state.bottom_panel_state, &state.project_root);
                    }
                    let temp_id = get_temp_id(state);
                    let mut new_chat = Chat::default();
                    new_chat.id = temp_id;
                    state.open_chats.insert(temp_id, new_chat);
                    crate::panes::open_chat_in_tab(state, temp_id);
                }

                if ui.button(t!("new_chat_copying_talkers_prompts_btn")).on_hover_text(egui::RichText::new(t!("new_chat_copying_talkers_prompts_tooltip")).strong().heading()).clicked() {
                    let active_id = state.active_chat_id.unwrap_or(0);
                    let temp_id = get_temp_id(state);
                    let mut template = state.open_chats.get(&active_id).cloned().unwrap_or_default();
                    extract_prompts(&template, &mut state.bottom_panel_state, &state.project_root);
                    template.id = temp_id;
                    template.title = "Unnamed Chat".to_string();
                    template.msg_pool.clear();
                    for talker in &mut template.talkers {
                        talker.id = 0;
                        talker.msg_ids.clear();
                    }
                    state.open_chats.insert(temp_id, template);
                    crate::panes::open_chat_in_tab(state, temp_id);
                }
            });

            // Deleting needs all of `state`, so it waits until the loop is done.
            let mut ask_delete: Option<(i64, String)> = None;
            let mut silent_delete: Option<i64> = None;
            let mut clicked_chat_id = None; // 1. Create a temporary holder
            let mut right_clicked_chat_id: Option<i64> = None; // track right arrow clicks

            // Iterate through chats
            for db_chat in &mut state.db_chats {
                ui.horizontal_top(|ui| {
                    ui.set_max_height(20.0);
                    ui.spacing_mut().item_spacing.x = 2.0;

                    let is_selected = state.active_chat_id == Some(db_chat.id);

                    // ONE layout. Right-to-Left.
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {

                        // 1. Gather Pane Badges
                        let mut prefixes = String::new();
                        if let Some(locations) = state.chat_locations.get(&db_chat.id) {
                            for loc in locations.iter().rev() {
                                prefixes.push_str(&format!("[{}] ", loc));
                            }
                        }

                        let raw_title = db_chat.title.split('\n').next().unwrap_or(&db_chat.title).trim();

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

                                    ui.separator();

                                    if ui.add(egui::Button::new(egui::RichText::new(t!("export_chat_btn"))).frame(false)).on_hover_text(egui::RichText::new(t!("export_chat_tooltip")).heading()).clicked() {
                                        if let Ok(markdown) = export_chat_to_markdown(&state.db_conn, db_chat.id, &state.presets) {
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

                                    if ui.add(egui::Button::new(egui::RichText::new("Export Notebook")).frame(false)).on_hover_text(egui::RichText::new("Export as a raw Rhai Notebook v2").heading()).clicked() {
                                        if let Ok(ron_data) = inforno_core::db::export_notebook_to_ron(&state.db_conn, db_chat.id, &state.presets) {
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
                                    if ui.add(egui::Button::new(egui::RichText::new("Delete…").color(error_color)).frame(false))
                                        .on_hover_text(egui::RichText::new(
                                            "Delete this chat and the chats under it, with the messages no other chat uses. Shows what goes and what stays first, then what it did."
                                        ).heading().color(error_color))
                                        .clicked()
                                    {
                                        ask_delete = Some((db_chat.id, db_chat.title.clone()));
                                        ui.close();
                                    }
                                    if ui.add(egui::Button::new(egui::RichText::new("Silent Delete").color(error_color)).frame(false))
                                        .on_hover_text(egui::RichText::new(
                                            "Delete right away, without asking or reporting: for deleting many chats."
                                        ).heading().color(error_color))
                                        .clicked()
                                    {
                                        silent_delete = Some(db_chat.id);
                                        ui.close();
                                    }
                                });
                            });
                        }
                    });
                });
            }

            if let Some(chat_id) = silent_delete {
                match delete_chat(&state.db_conn, chat_id) {
                    Ok(report) => forget_deleted_chats(state, &report.chats),
                    Err(e) => state.error_msg = Some(format!("Couldn't delete the chat: {}", e)),
                }
            }
            if let Some((chat_id, title)) = ask_delete {
                match plan_delete_chat(&state.db_conn, chat_id) {
                    Ok(report) => {
                        state.delete_chat_window = Some(DeleteChatWindow { chat_id, title, report, done: false });
                    }
                    Err(e) => state.error_msg = Some(format!("Couldn't look at the chat: {}", e)),
                }
            }

            // 3. Handle the click outside the loop safely!
            if let Some(chat_id) = clicked_chat_id {
                if !state.open_chats.contains_key(&chat_id) {
                    let loaded_chat = fetch_chat(&state.db_conn, chat_id, &state.presets).unwrap_or_default();
                    state.open_chats.insert(chat_id, loaded_chat);
                }
                crate::panes::open_chat_in_tab(state, chat_id);
            }

            // Handle opening in the right pane!
            if let Some(chat_id) = right_clicked_chat_id {
                if !state.open_chats.contains_key(&chat_id) {
                    let loaded_chat = fetch_chat(&state.db_conn, chat_id, &state.presets).unwrap_or_default();
                    state.open_chats.insert(chat_id, loaded_chat);
                }
                crate::panes::open_chat_in_right_pane(state, chat_id);
            }
        });
    });

    // --- RENAME POPUP WINDOW ---
    // This draws a small window on top of everything if a chat is being renamed
    render_rename_window(ui, state);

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

/// Drops deleted chats from memory and reloads the side panel's list. If
/// the active chat went, an empty one takes its place.
fn forget_deleted_chats(state: &mut State, chats: &[i64]) {
    for id in chats {
        state.open_chats.remove(id);
    }
    if state.active_chat_id.is_some_and(|id| chats.contains(&id)) {
        state.open_chats.insert(0, Chat::default());
        state.active_chat_id = Some(0);
    }
    crate::state::reload_db_chats(&state.db_conn, &mut state.db_chats);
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

    egui::Window::new(if window.done { "Chat Deleted" } else { "Delete Chat" })
        .id(egui::Id::unique("delete_chat_window"))
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ui, |ui| {
            ui.set_max_width(560.0);
            let report = &window.report;
            let under = match report.chats.len().saturating_sub(1) {
                0 => String::new(),
                1 => " and the chat under it".to_string(),
                n => format!(" and the {} chats under it", n),
            };
            let kept = joined(report.kept_msgs.iter().map(|(id, chats)| {
                format!("{} (in chat {})", id, joined(chats))
            }));
            let kept_ids = joined(report.kept_msgs.iter().map(|(id, _)| id));

            if window.done {
                ui.label(format!("Deleted '{}'{}.", window.title, under));
            } else {
                ui.label(format!("Delete '{}'{}?", window.title, under));
            }
            ui.add_space(8.0);
            id_list(ui, "delete_chats", "Chats:", &joined(&report.chats));

            let deleted_label = if window.done {
                format!("Deleted messages ({}):", report.deleted_msgs.len())
            } else {
                format!("Messages that will be deleted, since no other chat uses them ({}):", report.deleted_msgs.len())
            };
            id_list(ui, "delete_deleted", &deleted_label, &joined(&report.deleted_msgs));
            if window.done && !report.deleted_msgs.is_empty() {
                ui.label(egui::RichText::new(
                    "They're gone from this Folio; only a copy saved before (Save Copy) still has them.",
                ).weak());
            }

            if !report.kept_msgs.is_empty() {
                let kept_label = if window.done {
                    format!("Kept messages, which other chats still use ({}):", report.kept_msgs.len())
                } else {
                    format!("Messages that will stay, since other chats use them ({}):", report.kept_msgs.len())
                };
                id_list(ui, "delete_kept", &kept_label, &kept);
                let command = format!(
                    "sqlite3 -readonly '{}' \"select id, role, substr(content, 1, 80) from rno_msg where id in ({})\"",
                    state.folio.display(), kept_ids
                );
                id_list(ui, "delete_command", "To look at them from a terminal:", &command);
            }

            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if window.done {
                    if ui.button("Close").clicked() {
                        close = true;
                    }
                } else {
                    let delete = egui::Button::new(
                        egui::RichText::new("Delete").color(ui.visuals().error_fg_color),
                    );
                    if ui.add(delete).clicked() {
                        confirm = true;
                    }
                    if ui.button("Cancel").clicked() {
                        close = true;
                    }
                }
            });
        });

    if confirm {
        match delete_chat(&state.db_conn, chat_id) {
            Ok(report) => {
                forget_deleted_chats(state, &report.chats);
                if let Some(window) = state.delete_chat_window.as_mut() {
                    window.report = report;
                    window.done = true;
                }
            }
            Err(e) => {
                state.error_msg = Some(format!("Couldn't delete the chat: {}", e));
                state.delete_chat_window = None;
            }
        }
    }
    if close || !open {
        state.delete_chat_window = None;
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
    if let Some(target_db_chat) =
            state.db_chats.iter_mut().find(|c| c.id == chat_id) {

        let clean_title = state.chat_rename_buffer.split('\n').next().unwrap_or(&state.chat_rename_buffer).trim().to_string();

        // Update DB
        if let Err(error) = inforno_core::db::mod_chat_title(&state.db_conn,
                chat_id, &clean_title) {
            println!("Error: could not rename chat in the Folio: {}", error);
            return;
        }

        // Update the sidebar chat list locally
        target_db_chat.title = clean_title;

        // --- NEW: Unconditionally update the chat object if it's loaded in memory ---
        if let Some(chat) = state.open_chats.get_mut(&chat_id) {
            chat.title = target_db_chat.title.clone();
        }

        println!("Renamed chat {} to {}", chat_id, target_db_chat.title);
        state.chat_to_rename = None;
    }
}
