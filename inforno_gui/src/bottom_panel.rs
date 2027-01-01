use std::sync::atomic::Ordering;

use egui::{Key, Modifiers, Ui};
use rusqlite::Connection;
use rust_i18n::t;

use inforno_core::{common::{Attachment, ModelPresetSelection, ModelPresets, Talker}, db::mod_talker_model_preset};
use crate::{talker_config::TalkerConfigState, state::{State, router_color, text_color}};

use bulat::editor::{Token, Syntax, TokenType};

pub struct BottomPanelState {
    pub col1_width: f32,
    pub col2_width: f32,
    pub height: f32,
    pub row_height: f32,
    pub height_modified: bool,
    pub desired_rows: usize,
    pub system_prompt_edited: String,
    pub prompt_edited: String,
    pub show_system_prompt: bool,
    pub pending_attachments: Vec<Attachment>,
}

impl Default for BottomPanelState {
    fn default() -> Self {
        Self {
            col1_width: 80.0,
            col2_width: 250.0,
            height: 80.0,
            row_height: 0.0,
            height_modified: false,
            desired_rows: 5,
            system_prompt_edited: String::new(),
            prompt_edited: String::new(),
            show_system_prompt: false,
            pending_attachments: Vec::new(),
        }
    }
}

pub fn ui_bottom_panel(ui: &mut egui::Ui, state: &mut State) {
    // Everything here changes the Folio or asks a model.
    if state.view.is_reading() {
        return;
    }
    let ctx = ui.ctx().clone();

    // 1. Extract state values we might modify locally
    let mut col1_w = state.bottom_panel_state.col1_width;
    let mut col2_w = state.bottom_panel_state.col2_width;
    let mut panel_h = state.bottom_panel_state.height;

    egui::Panel::bottom("chat_input_panel")
        .resizable(false) // We implement custom resizing below
        .exact_size(panel_h)
        .show(ui, |ui| {

            if state.is_modal_open {
                ui.disable();
            }

            // 2. Handle the manual resize logic (returns updated height)
            panel_h = handle_panel_resize(ui, state, panel_h);

            // --- FIX: Grey out the panel if a chat is not actively focused ---
            let is_chat_active = state.view.active_chat_id.is_some();

            ui.add_enabled_ui(is_chat_active, |ui| {
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Min), |ui| {
                    let panel_height = ui.available_height();

                    ui.vertical(|ui| {
                        // Toggle Button (System prompt)
                        if ui.add(egui::Button::new("💻").small().selected(
                                state.bottom_panel_state.show_system_prompt))
                                .on_hover_text(t!("toggle_system_prompt"))
                                .clicked()
                        {
                            state.bottom_panel_state.show_system_prompt =
                                    !state.bottom_panel_state.show_system_prompt;
                        }

                        ui.add_space(4.0);

                        // Attachment Menu Button, with the number of pending attachments
                        let attach_count = state.bottom_panel_state.pending_attachments.len();
                        let attach_button = if attach_count > 0 {
                            egui::containers::menu::MenuButton::new((
                                "📎",
                                egui::RichText::new(format!("{}", attach_count)).color(egui::Color32::GREEN),
                            ))
                        } else {
                            egui::containers::menu::MenuButton::new("📎")
                        };

                        attach_button.ui(ui, |ui| {
                            // Dynamically resolve the currently selected place to a local filesystem path
                            let mut current_root = state.project_root.clone();

                            if let Some(realm) = &state.active_realm {
                                if !realm.raw_config.places.is_empty() {
                                    let cache_id = egui::Id::unique("active_place").with(&realm.name);
                                    let active_place_name = ctx.data_mut(|d| {
                                        let first = realm.raw_config.places.keys().next().unwrap().clone();
                                        d.get_temp::<String>(cache_id).unwrap_or(first)
                                    });

                                    if let Some(place_vpath) = realm.raw_config.places.get(&active_place_name) {
                                        for mount in &realm.mounts {
                                            let p_clean = place_vpath.0.trim_matches('/');
                                            let m_clean = mount.virtual_path.trim_matches('/');

                                            let is_match = if m_clean.is_empty() {
                                                true
                                            } else if p_clean == m_clean {
                                                true
                                            } else if p_clean.starts_with(&format!("{}/", m_clean)) {
                                                true
                                            } else {
                                                false
                                            };

                                            if is_match {
                                                let relative = if m_clean.is_empty() {
                                                    p_clean
                                                } else {
                                                    p_clean.strip_prefix(m_clean).unwrap_or("").trim_start_matches('/')
                                                };
                                                current_root = Some(mount.host_path.join(relative));
                                                break;
                                            }
                                        }
                                    }
                                }
                            }

                            if ui.button("Attach Workspace / 'src/' (.rs)").clicked() {
                                if let Some(root) = &current_root {
                                    let src_dirs = get_workspace_src_dirs(root);

                                    // Recursive helper to read .rs files into Attachments
                                    fn read_dir_recursive(dir: &std::path::Path, out: &mut Vec<Attachment>, root_path: &std::path::Path, realm: &Option<inforno_core::realm::ActiveRealm>) {
                                        if let Ok(entries) = std::fs::read_dir(dir) {
                                            for entry in entries.flatten() {
                                                let path = entry.path();
                                                if path.is_dir() {
                                                    read_dir_recursive(&path, out, root_path, realm);
                                                } else if path.extension().and_then(|s| s.to_str()) == Some("rs") {
                                                    if let Ok(content) = std::fs::read_to_string(&path) {
                                                        // Get VFS path for LLM alignment
                                                        let relative_path = inforno_core::realm::get_relative_path(realm, &Some(root_path.to_path_buf()), &path);
                                                        out.push(Attachment {
                                                            filename: relative_path,
                                                            mime_type: "text/rust".to_string(),
                                                            content,
                                                        });
                                                    }
                                                }
                                            }
                                        }
                                    }

                                    for src_path in src_dirs {
                                        read_dir_recursive(&src_path, &mut state.bottom_panel_state.pending_attachments, root, &state.active_realm);
                                    }
                                }
                                ui.close();
                            }

                            // Generate and insert TOC
                            if ui.button("Attach TOC of Workspace / 'src/' (.rs)").clicked() {
                                if let Some(root) = &current_root {
                                    let src_dirs = get_workspace_src_dirs(root);
                                    let mut toc = String::new();

                                    for src_path in src_dirs {
                                        generate_rust_toc(&src_path, root, &mut toc, &state.active_realm);
                                    }

                                    if !toc.is_empty() {
                                        // Instead of inserting into the prompt, we create an Attachment!
                                        state.bottom_panel_state.pending_attachments.push(
                                            inforno_core::common::Attachment {
                                                filename: "project_toc.md".to_string(),
                                                mime_type: "text/markdown".to_string(),
                                                content: toc,
                                            }
                                        );
                                    }
                                }
                                ui.close();
                            }

                            // Attach Multiple Files and or Folders
                            if ui.button("📄 Attach Files/Folders...").clicked() {
                                // 1. Reconfigure the dialog with the project root (if active)
                                if let Some(root) = &current_root {
                                    state.file_dialog = egui_file_dialog::FileDialog::new()
                                        .initial_directory(root.clone());
                                } else {
                                    state.file_dialog = egui_file_dialog::FileDialog::new();
                                }

                                // 2. Trigger the multi-select dialog
                                state.file_dialog.pick_multiple();
                                ui.close();
                            }

                            if !state.bottom_panel_state.pending_attachments.is_empty() {
                                if ui.button("Clear Attachments").clicked() {
                                    state.bottom_panel_state.pending_attachments.clear();
                                    ui.close();
                                }
                            }
                        }).0.on_hover_text("Attachments");

                        ui.add_space(4.0);

                        // More Options Menu Button
                        ui.menu_button("...", |ui| {
                            if ui.button("Deep copy").clicked() {
                                let deep_text = inforno_core::common::format_deep_copy(
                                    &state.bottom_panel_state.prompt_edited,
                                    &state.bottom_panel_state.pending_attachments,
                                );
                                ui.ctx().copy_text(deep_text);
                                ui.close();
                            }
                        }).response.on_hover_text("More options");
                    });

                    // --- Column 1: System Prompt ---
                    let mut sys_has_focus = false;
                    if state.bottom_panel_state.show_system_prompt {
                        ui.allocate_ui(egui::vec2(col1_w, panel_height), |ui| {
                            ui.set_width(col1_w);
                            sys_has_focus = render_system_prompt_col(ui, state);
                        });
                        // Splitter 1
                        vertical_splitter(ui, &mut col1_w);
                    }

                    // --- Column 2: User Prompt ---
                    let mut prompt_has_focus = false;
                    ui.allocate_ui(egui::vec2(col2_w, panel_height), |ui| {
                        ui.set_width(col2_w);
                        prompt_has_focus = render_user_prompt_col(ui, state, panel_height);
                    });

                    // Splitter 2
                    vertical_splitter(ui, &mut col2_w);

                    // --- Column 3: Actions (Send & Presets) ---
                    render_actions_col(ui, state, &ctx, sys_has_focus || prompt_has_focus);
                });
            });
        });

    // 4. Write modified sizes back to state
    state.bottom_panel_state.col1_width = col1_w;
    state.bottom_panel_state.col2_width = col2_w;
    state.bottom_panel_state.height = panel_h;
}

// --- Helper Functions ---

/// Handles the thin strip at the top used to resize the panel height
fn handle_panel_resize(ui: &mut Ui, state: &mut State, mut current_height: f32)
            -> f32 {
    let (_rect, response) = ui.allocate_at_least(
        egui::vec2(ui.available_width(), 2.0),
        egui::Sense::drag()
    );

    let response = response.on_hover_cursor(egui::CursorIcon::ResizeVertical);

    if response.dragged() {
        // Delta Y is negative when moving UP, so we subtract it to increase height
        current_height -= ui.input(|i| i.pointer.delta().y);
        current_height = current_height.clamp(80.0, f32::MAX);
        state.bottom_panel_state.height_modified = true;
    }

    current_height
}

fn render_system_prompt_col(ui: &mut Ui, state: &mut State) -> bool {
    let mut has_focus = false;
    egui::ScrollArea::vertical()
    .id_salt("system_prompt_scroll")
    .show(ui, |ui| {
        egui::Frame::new()
            .stroke(egui::Stroke::new(1.0, ui.visuals().hyperlink_color))
            .corner_radius(ui.visuals().widgets.active.corner_radius)
            .show(ui, |ui| {
                let response = ui.add(
                    egui::TextEdit::multiline(
                        &mut state.bottom_panel_state.system_prompt_edited)
                        .desired_width(f32::INFINITY)
                        .desired_rows(state.bottom_panel_state.desired_rows)
                        .hint_text(t!("system_prompt_optional"))
                );
                has_focus = response.has_focus();
            });
    });
    has_focus
}

fn render_user_prompt_col(ui: &mut Ui, state: &mut State, panel_height: f32) -> bool {
    let mut has_focus = false;
    egui::ScrollArea::vertical()
        .id_salt("prompt_scroll")
        .show(ui, |ui| {
            let response = ui.add(
                egui::TextEdit::multiline(
                            &mut state.bottom_panel_state.prompt_edited)
                    .desired_width(f32::INFINITY)
                    .desired_rows(state.bottom_panel_state.desired_rows)
                    .hint_text(t!("enter_prompt_here")),
            );
            has_focus = response.has_focus();

            // Calculate row height once if unknown
            if state.bottom_panel_state.row_height == 0.0 {
                state.bottom_panel_state.row_height =
                        response.rect.height() /
                        (state.bottom_panel_state.desired_rows as f32);
                state.bottom_panel_state.height_modified = true;
            }

            // Recalculate desired rows if panel height changed
            if state.bottom_panel_state.height_modified {
                if state.bottom_panel_state.row_height > 0.0 {
                    state.bottom_panel_state.desired_rows =
                            (panel_height / state.bottom_panel_state.row_height)
                            as usize;
                }
                state.bottom_panel_state.height_modified = false;
            }
        });
    has_focus
}

fn render_actions_col(ui: &mut Ui, state: &mut State,  ctx: &egui::Context, prompt_is_focused: bool) {
    let mut do_send_prompt_now = false;

    if prompt_is_focused && ui.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::Enter)) {
        do_send_prompt_now = true;
    }

    let btn_height = state.bottom_panel_state.desired_rows as f32 * state.bottom_panel_state.row_height;
    let actual_btn_height = if btn_height > 0.0 { btn_height } else { 30.0 };

    let button_text = if state.chat_streaming_state.streaming {
        "⏹ Stop".to_string()
    } else {
        t!("send_prompt_btn").to_string()
    };

    let send_btn = egui::Button::new(button_text).wrap().selected(state.chat_streaming_state.streaming);
    let send_clicked = ui.add_sized([80.0, actual_btn_height], send_btn).clicked();

    if do_send_prompt_now || send_clicked {
        if state.chat_streaming_state.streaming {
            if let Some(flag) = &state.chat_streaming_state.abort_flag {
                flag.store(true, Ordering::Relaxed);
            }
            return;
        }
        if !state.bottom_panel_state.prompt_edited.is_empty() {
            submit_prompt(state, ctx);
        } else {
            state.error_msg = Some(t!("error_empty_prompt").to_string());
            state.is_modal_open = true;
        }
    }

    // Safely get or create the active chat
    let active_chat_id = state.view.active_chat_id.unwrap_or(0);
    if !state.view.open_chats.contains_key(&active_chat_id) {
        state.view.open_chats.insert(active_chat_id, inforno_core::common::Chat::default());
    }

    egui::ScrollArea::vertical().id_salt("talker_scroll").show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(2.0, 2.0);
            ui.vertical(|ui| {
                let presets = &state.view.presets;
                // Scope the mutable borrow of the chat
                let chat = state.view.open_chats.get_mut(&active_chat_id).unwrap();

                for (i, talker) in chat.talkers.iter_mut().enumerate().skip(1) {
                    if talker.deleted { continue; }
                    ui.horizontal(|ui| {
                        ui.set_width(ui.available_width());
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let id_source = format!("chat_talker_{}", i);
                        // Its number within this chat; the Folio's row id is on hover
                        ui.label(format!("{}", talker.talker_ind))
                            .on_hover_text(format!("Talker id in the Folio: {}", talker.id));
                        render_talker(ui, talker, &mut state.talker_config_state, presets, &id_source, &state.view.db_conn);
                    });
                }

                let is_full = chat.talkers.len() >= 127;
                if ui.add_enabled(!is_full, egui::Button::new("+"))
                .on_hover_text(if is_full { "Max talkers reached" } else { "Add another talker" })
                .clicked() {
                    if let Err(e) = chat.add_talker_try_sync(&state.view.db_conn) {
                        eprintln!("Failed to add talker: {}", e);
                        state.error_msg = Some(format!("Failed to add talker: {}", e));
                        state.is_modal_open = true;
                    }
                }
            });
        });
    });
}

/// Renders a single talker's controls (Label + Model Preset Selector)
fn render_talker(
    ui: &mut egui::Ui,
    talker: &mut Talker,
    substate: &mut TalkerConfigState,
    presets: &ModelPresets,
    id_source: &str,
    conn: &Connection,
) {
    // button that mutes/unmutes the talker
    let btn_text = &talker.name;
    let btn = egui::Button::new(btn_text).selected(!talker.muted);

    if ui.add(btn).on_hover_text("Click to Mute or Unmute").clicked() {
        talker.muted = !talker.muted;
    }

    // Sync the selection first (ensure title matches ID)
    talker.preset_selection.sync_with_presets(presets);

    // Model Preset Combo Box
    // We pass the specific talker's preset_selection
    if model_preset_combo_box(
        ui,
        id_source,
        &mut talker.preset_selection,
        presets
    ) {
        // value changed. Save it to the database
        let _ = mod_talker_model_preset(conn, talker.id, talker.preset_selection.id,
                presets.get(talker.preset_selection.id));
        talker.preset = presets.get(talker.preset_selection.id).cloned();
    }

    // wrench menu here 🔧
    if ui.button("🔧").on_hover_text("Modify this model preset").clicked() {
        // A. Get the current preset data
        if let Some(_current_preset) = presets.get(talker.preset_selection.id) {
            if let Some(talker_preset) = talker.preset.as_ref() {

                // B. Initialize the Talker Config Window State
                substate.target_talker_id = Some(talker.id);
                substate.target_talker_ind = Some(talker.talker_ind);

                // C. Clone the preset into the editor state
                substate.editor_state.edited_preset = talker_preset.clone();
                substate.editor_state.router_changed = true; // Trigger validation refresh

                // D. Set up UI strings (seed/temp) for the text inputs
                substate.editor_state.seed_entered = talker_preset.options.seed
                    .map(|s| s.to_string()).unwrap_or_default();
                substate.editor_state.temperature_entered =
                    talker_preset.options.temperature
                    .map(|t| t.to_string()).unwrap_or_default();

                substate.is_open = true;
            }
        }
    }

    if let Some(current) = &talker.preset {
        if let Some(original) = presets.get(talker.preset_selection.id) {
            if current.options.include_reasoning !=
                    original.options.include_reasoning {
                egui::Frame::new()
                .stroke(egui::Stroke::new(1.0, text_color()))
                .inner_margin(egui::Margin::symmetric(3, 0))
                .corner_radius(3.0)
                .show(ui, |ui| {
                    ui.label(format!("{} {}", t!("reasoning_label"),
                    current.options.include_reasoning
                    .map_or(t!("unset").to_string(), |s| {
                    if s { t!("yes").to_string() } else { t!("no").to_string()
                    }})));
                });
            }

            if current.options.temperature !=
                    original.options.temperature {
                egui::Frame::new()
                .stroke(egui::Stroke::new(1.0, text_color()))
                .inner_margin(egui::Margin::symmetric(3, 0))
                .corner_radius(3.0)
                .show(ui, |ui| {
                    ui.label(format!("{} {}", t!("temperature_label"),
                    current.options.temperature.map(|t| t.to_string())
                    .unwrap_or_else(|| t!("unset").to_string())));
                });
            }

            if current.options.seed !=
                   original.options.seed {
                egui::Frame::new()
                .stroke(egui::Stroke::new(1.0, text_color()))
                .inner_margin(egui::Margin::symmetric(3, 0))
                .corner_radius(3.0)
                .show(ui, |ui| {
                    ui.label(format!("{} {}", t!("seed_label"),
                    current.options.seed.map(|t| t.to_string())
                    .unwrap_or_else(|| t!("unset").to_string())));
                });
            }

            if current.options.stream !=
                   original.options.stream {
                egui::Frame::new()
                .stroke(egui::Stroke::new(1.0, text_color()))
                .inner_margin(egui::Margin::symmetric(3, 0))
                .corner_radius(3.0)
                .show(ui, |ui| {
                    ui.label(format!("{} {}", t!("stream_label"),
                    current.options.stream
                    .map_or(t!("unset").to_string(), |s| {
                    if s { t!("yes").to_string() } else { t!("no").to_string()
                    }})));
                });
            }
/*
            // If we found changes, display the indicator
            if !changes.is_empty() {
                let text = changes.join(", ");
                let tooltip = format!("Modified options:\n{}", text);

                ui.label(
                    egui::RichText::new("*")
                        .color(egui::Color32::from_rgb(255, 165, 0)) // Orange warning color
                        .strong()
                )
                .on_hover_text(tooltip);
            }
*/
        }
    }
}

// returns true if changed
pub fn model_preset_combo_box(
    ui: &mut egui::Ui,
    salt: impl std::hash::Hash + std::fmt::Debug, // Unique ID for egui memory
    selection: &mut ModelPresetSelection,
    presets: &ModelPresets,
) -> bool {
    // 1. Sync Logic: Ensure index points to the right ID before drawing
    selection.sync_with_presets(presets);

    // 2. Prepare the Header Text (Closed Box)
    let current_text_widget = if selection.ind == usize::MAX {
        // No selection
        egui::RichText::new(t!("select_a_preset"))
                .color(ui.visuals().text_color())
    } else {
        // Selection exists
        let title = selection.title.clone();
        // Try to find the router for the current selection to color it
        if let Some(preset) = presets.get(selection.id) {
            let color = router_color(&preset.chat_router);
            egui::RichText::new(title).color(color)
        } else {
            // Fallback if lookup fails
            egui::RichText::new(title)
        }
    };

    let tooltip_text = presets
        .get(selection.id)
        .map(|p| p.tooltip.as_str())
        .unwrap_or("");
    let tooltip_color = presets
        .get(selection.id)
        .map(|p| router_color(&p.chat_router))
        .unwrap_or(ui.visuals().text_color());

    let mut changed = false;

    let response = egui::ComboBox::from_id_salt(salt)
    .height(500.0)
    .selected_text(current_text_widget)
    .show_ui(ui, |ui| {
        for (index, (id, title)) in presets.cache.iter().enumerate() {
            let is_selected = selection.id == *id;

            // Determine color for this specific item in the list
            let mut label_text = egui::RichText::new(title);
            if let Some(preset) = presets.get(*id) {
                label_text = label_text.color(router_color(
                    &preset.chat_router));
            }

            if ui.selectable_label(is_selected, label_text).clicked() {
                selection.ind = index;
                selection.id = *id;
                selection.title = title.clone();
                changed = true;
            }
        }
    });

    if !tooltip_text.is_empty() {
        response.response.on_hover_text(
            egui::RichText::new(tooltip_text)
            .strong()
            .heading()
            .color(tooltip_color)
        );
    }

    changed
}

pub fn submit_prompt(state: &mut State, ctx: &egui::Context) {
    if state.view.is_reading() {
        return;
    }
    let active_chat_id = state.view.active_chat_id.unwrap_or(0);

    // Temporarily extract the active chat to satisfy the borrow checker
    let mut chat = state.view.open_chats.remove(&active_chat_id).unwrap_or_default();

    if !chat.talkers.iter().skip(1).any(|t| state.view.presets.get(t.preset_selection.id).is_some()) {
        state.error_msg = Some(t!("error_no_talker_preset_selected").to_string());
        state.is_modal_open = true;
        // Put it back if we fail early
        state.view.open_chats.insert(active_chat_id, chat);
        return;
    }

    let prompt_text = state.bottom_panel_state.prompt_edited.clone();
    let rt_handle = state.perma.rt.clone();
    let tx_base = state.chat_streaming_state.tx.clone();

    let old_chat_id = chat.id;

    if chat.id <= 0 {
        chat.title = state.bottom_panel_state.prompt_edited
            .lines() // Split into lines
            .find(|line| !line.trim().is_empty()) // Grab the first non-empty line
            .unwrap_or("Unnamed Chat")
            .chars()
            .take(40)
            .collect::<String>();

        match inforno_core::db::mk_chat(&state.view.db_conn, &mut chat) {
            Ok(()) => state.view.reload_db_chats(),
            Err(e) => {
                eprintln!("CRITICAL DB ERROR (create chat): {}", e);
                state.view.open_chats.insert(active_chat_id, chat);
                return;
            }
        }
    }

    let new_active_id = chat.id;

    if old_chat_id <= 0 && old_chat_id != new_active_id {
        for (_tile_id, tile) in state.view.pane_tree.tiles.iter_mut() {
            if let egui_tiles::Tile::Pane(inforno_render::panes::Pane::Chat { chat_id }) = tile {
                if *chat_id == old_chat_id {
                    *chat_id = new_active_id;
                }
            }
        }
        for fp in state.view.floating_panes.iter_mut() {
            if let inforno_render::panes::Pane::Chat { chat_id } = &mut fp.pane {
                if *chat_id == old_chat_id {
                    *chat_id = new_active_id;
                }
            }
        }
    }

    if state.bottom_panel_state.show_system_prompt {
        let sys_content = state.bottom_panel_state.system_prompt_edited.trim();
        if !sys_content.is_empty() {
            let mut sys_msg = inforno_core::common::ChatMsg {
                id: 0,
                msg_role: inforno_core::common::MsgRole::System,
                content: state.bottom_panel_state.system_prompt_edited.clone(),
                ..Default::default()
            };

            if let Ok(()) = inforno_core::db::mk_msg(&state.view.db_conn, &mut sys_msg) {
                chat.msg_pool.insert(sys_msg.id, sys_msg.clone());
                let talker_ids: Vec<i64> = chat.talkers.iter().map(|t| t.id).collect();
                if let Err(e) = inforno_core::db::add_msg(&state.view.db_conn, chat.id, sys_msg.id, &talker_ids) {
                    eprintln!("DB ERROR (map system message): {}", e);
                }
                for talker in chat.talkers.iter_mut() {
                    talker.msg_ids.push(sys_msg.id);
                }
                state.bottom_panel_state.show_system_prompt = false;
            }
        }
    }

    let details_json = if !state.bottom_panel_state.pending_attachments.is_empty() {
        serde_json::to_string(&state.bottom_panel_state.pending_attachments).ok()
    } else {
        None
    };

    state.bottom_panel_state.pending_attachments.clear();

    let mut usr_msg = inforno_core::common::ChatMsg {
        id: 0,
        msg_role: inforno_core::common::MsgRole::User,
        content: prompt_text.clone(),
        details: details_json,
        ..Default::default()
    };

    if let Err(e) = inforno_core::db::mk_msg(&state.view.db_conn, &mut usr_msg) {
        eprintln!("CRITICAL DB ERROR (save msg): {}", e);
        state.view.open_chats.insert(new_active_id, chat);
        state.view.active_chat_id = Some(new_active_id);
        return;
    }

    let usr_msg_id = usr_msg.id;
    chat.msg_pool.insert(usr_msg.id, usr_msg.clone());

    // Streaming starts below only if some talker sends a request (none
    // does when every talker uses a Manual preset).
    state.chat_streaming_state.bitmask = 0;

    let abort_flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    state.chat_streaming_state.abort_flag = Some(abort_flag.clone());

    let talker_count = std::cmp::min(chat.talkers.len(), 128);
    state.chat_streaming_state.msg_ids.clear();
    state.chat_streaming_state.msg_ids.resize_with(talker_count, || 0);
    state.chat_streaming_state.content_buffers.clear();
    state.chat_streaming_state.content_buffers.resize_with(talker_count, || String::new());
    state.chat_streaming_state.reasoning_buffers.clear();
    state.chat_streaming_state.reasoning_buffers.resize_with(talker_count, || String::new());

    let talker_ids: Vec<i64> = chat.talkers.iter().map(|t| t.id).collect();
    if let Err(e) = inforno_core::db::add_msg(&state.view.db_conn, chat.id, usr_msg_id, &talker_ids) {
        eprintln!("DB ERROR (map user message): {}", e);
    }
    for talker in chat.talkers.iter_mut() {
        talker.msg_ids.push(usr_msg_id);
    }

    let mut chat_for_llm = chat.clone();
    for msg in chat_for_llm.msg_pool.values_mut() {
        msg.reasoning = None;
    }

    let shared_chat = std::sync::Arc::new(chat_for_llm);

    for index in 1..chat.talkers.len() {
        if chat.talkers[index].deleted || chat.talkers[index].muted {
            continue;
        }

        if chat.talkers[index].preset.is_none() {
            let preset_id = chat.talkers[index].preset_selection.id;
            chat.talkers[index].preset = state.view.presets.get(preset_id).cloned();
            let _ = inforno_core::db::update_talker_model_preset_snapshot(&state.view.db_conn, chat.talkers[index].id, chat.talkers[index].preset.as_ref());
        }

        let Some(mut preset) = chat.talkers[index].preset.clone() else {
            continue;
        };

        // A Manual preset sends nothing: this talker only gets the prompt.
        if preset.chat_router == inforno_core::common::ChatRouter::Manual {
            continue;
        }

        if preset.chat_router == inforno_core::common::ChatRouter::Openrouter {
            preset.api_key = state.openrouter_api_key.clone();
        }

        let tx = tx_base.clone();
        let que = inforno_core::common::ChatQue {
            preset,
            chat: shared_chat.clone(),
            talker_ind: index,
        };

        let (effective_preset, preset_id) = {
            let talker = &chat.talkers[index];
            if let Some(override_p) = &talker.preset {
                // Explicitly annotate Option<ModelPreset> here to satisfy E0282
                let override_preset: Option<inforno_core::common::ModelPreset> = Some(override_p.clone());
                (override_preset, talker.preset_selection.id)
            } else {
                (state.view.presets.get(talker.preset_selection.id).cloned(), talker.preset_selection.id)
            }
        };

        let mut assistant_msg = inforno_core::common::ChatMsg {
            id: 0,
            msg_role: inforno_core::common::MsgRole::Assistant,
            content: String::new(),
            reasoning: None,
            preset: effective_preset,
            preset_id,
            name: Some(chat.talkers[index].name.clone()),
            ..Default::default()
        };

        if let Ok(()) = inforno_core::db::mk_msg(&state.view.db_conn, &mut assistant_msg) {
            state.chat_streaming_state.msg_ids[index] = assistant_msg.id;

            // The reply is Omnis' and this talker's, at one position.
            let talker_ids = [chat.talkers[0].id, chat.talkers[index].id];
            if let Err(e) = inforno_core::db::add_msg(&state.view.db_conn, chat.id, assistant_msg.id, &talker_ids) {
                eprintln!("DB ERROR (map reply): {}", e);
            }
            chat.talkers[0].msg_ids.push(assistant_msg.id);
            chat.talkers[index].msg_ids.push(assistant_msg.id);

            chat.msg_pool.insert(assistant_msg.id, assistant_msg);
        }

        state.chat_streaming_state.bitmask |= 1 << index as u128;
        let ctx_clone = ctx.clone();
        // Bundle the egui repaint trigger into a pure function
        let wakeup: std::sync::Arc<dyn Fn() + Send + Sync> = std::sync::Arc::new(move || ctx_clone.request_repaint());
        let thread_abort = abort_flag.clone();

        rt_handle.spawn(async move {
            if let Err(e) = inforno_core::common::run_chat_stream_router(que, tx.clone(), wakeup, thread_abort).await {
                let _ = tx.send(inforno_core::common::ChatStreamEvent::Error(index, format!("Error: {}", e)));
            }
            let _ = tx.send(inforno_core::common::ChatStreamEvent::Finished(index));
        });
    }

    state.chat_streaming_state.streaming = state.chat_streaming_state.bitmask != 0;

    // Reinsert the chat back into the HashMap now that we are done modifying it
    state.view.open_chats.insert(new_active_id, chat);
    state.view.active_chat_id = Some(new_active_id);
}

fn vertical_splitter(ui: &mut egui::Ui, width: &mut f32) {
    // 1. Allocate a thin strip of space for the handle
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(8.0, ui.available_height()),
        egui::Sense::drag()
    );

    // 2. Change cursor to indicate resizability
    let response = response.on_hover_cursor(egui::CursorIcon::ResizeHorizontal);

    // 3. Draw a visual line (optional, but looks nice)
    if ui.is_rect_visible(rect) {
        let color = if response.dragged() {
            ui.visuals().widgets.active.bg_fill
        } else if response.hovered() {
            ui.visuals().widgets.hovered.bg_fill
        } else {
            egui::Color32::from_gray(100) // Default line color
        };

        // Draw a vertical line in the center of the drag area
        let center_x = rect.center().x;
        ui.painter().vline(center_x, rect.y_range(),
                egui::Stroke::new(1.0, color));
    }

    // 4. Update the width based on drag delta
    if response.dragged() {
        *width += ui.input(|i| i.pointer.delta().x);
        // Clamp to prevent it from disappearing
        *width = width.max(50.0);
    }
}

/// Evaluates a project directory to see if it contains a Cargo Workspace.
/// Returns a list of active `src/` directories across all discovered crates.
fn get_workspace_src_dirs(root: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut dirs = Vec::new();
    let cargo_toml_path = root.join("Cargo.toml");

    if let Ok(content) = std::fs::read_to_string(&cargo_toml_path) {
        if let Ok(parsed) = toml::from_str::<toml::Value>(&content) {
            // Safely navigate the TOML AST: workspace -> members -> array
            if let Some(members) = parsed.get("workspace").and_then(|w| w.get("members")).and_then(|m| m.as_array()) {
                for item in members {
                    if let Some(clean) = item.as_str() {
                        // Handle common rust workspace globs like "crates/*"
                        if clean.ends_with("/*") {
                            let base_dir = root.join(clean.trim_end_matches("/*"));
                            if let Ok(entries) = std::fs::read_dir(&base_dir) {
                                for entry in entries.flatten() {
                                    let path = entry.path();
                                    if path.is_dir() && path.join("Cargo.toml").exists() {
                                        dirs.push(path.join("src"));
                                    }
                                }
                            }
                        } else {
                            dirs.push(root.join(clean).join("src"));
                        }
                    }
                }
            }
        }
    }

    // Fallback to standard root/src if no workspace members found.
    // Always include root/src if it exists.
    dirs.push(root.join("src"));

    // Only return directories that actually exist in the filesystem
    dirs.into_iter().filter(|d| d.is_dir()).collect()
}

/// Parses Rust source code and extracts high-level declarations
/// into a structured Markdown Table of Contents with line numbers.
fn generate_rust_toc(dir: &std::path::Path, root_path: &std::path::Path, toc: &mut String, realm: &Option<inforno_core::realm::ActiveRealm>) {
    if let Ok(entries) = std::fs::read_dir(dir) {
        let syntax = Syntax::rust();
        let mut tokenizer = Token::default();

        for entry in entries.flatten() {
            let path = entry.path();

            if path.is_dir() {
                // Recurse into subdirectories
                generate_rust_toc(&path, root_path, toc, realm);
            } else if path.extension().and_then(|s| s.to_str()) == Some("rs") {
                if let Ok(content) = std::fs::read_to_string(&path) {
                    // Create the large title for the file
                    let relative_path = inforno_core::realm::get_relative_path(realm, &Some(root_path.to_path_buf()), &path);
                    toc.push_str(&format!("# {}\n\n", relative_path));

                    // Tokenize the file
                    let tokens = tokenizer.tokens(&syntax, &content);
                    let mut i = 0;
                    let mut current_line = 1; // NEW: Track the current line number

                    while i < tokens.len() {
                        let t = &tokens[i];
                        let buf = t.buffer();

                        // 1. Look for standard Rust declarations
                        if t.ty() == TokenType::Keyword {
                            // Target the main structural blocks of a Rust file
                            if ["fn", "struct", "enum", "trait", "impl", "type", "mod"].contains(&buf) {
                                let start_line = current_line; // Capture the line where the keyword appears
                                let mut signature = String::from(buf);
                                let mut j = i + 1;

                                // Read ahead to capture the FULL signature
                                while j < tokens.len() {
                                    let nt = &tokens[j];
                                    let nbuf = nt.buffer();

                                    // Stop only when the body begins or the statement ends
                                    if nbuf == "{" || nbuf == ";" {
                                        break;
                                    }
                                    signature.push_str(nbuf);

                                    // IMPORTANT: We must count newlines inside multi-line signatures!
                                    current_line += nbuf.matches('\n').count();
                                    j += 1;
                                }

                                // Condense whitespace and newlines so multi-line signatures render perfectly
                                let cleaned_signature = signature.split_whitespace().collect::<Vec<_>>().join(" ");

                                // Format as a bullet point with the line number
                                toc.push_str(&format!("{}: {}\n", start_line, cleaned_signature));
                                i = j;
                                continue;
                            }
                        }
                        // 2. Special case for macros
                        else if buf == "macro_rules" {
                            let start_line = current_line;
                            let mut signature = String::from("macro_rules");
                            let mut j = i + 1;

                            while j < tokens.len() {
                                let nt = &tokens[j];
                                let nbuf = nt.buffer();
                                if nbuf == "{" {
                                    break;
                                }
                                signature.push_str(nbuf);

                                current_line += nbuf.matches('\n').count();
                                j += 1;
                            }

                            let cleaned_signature = signature.split_whitespace().collect::<Vec<_>>().join(" ");
                            toc.push_str(&format!("{}: {}\n", start_line, cleaned_signature));
                            i = j;
                            continue;
                        }

                        // 3. If we aren't capturing a signature, just count the newlines and move on
                        current_line += buf.matches('\n').count();
                        i += 1;
                    }
                    toc.push('\n'); // Extra spacing between files
                }
            }
        }
    }
}
