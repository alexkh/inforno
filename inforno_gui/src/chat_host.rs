//! What the desktop adds to the shared chat view (`inforno_render`): code
//! blocks with their file / merge-tool / inline-diff tooling and ComfyUI
//! workflows, running Rhai scripts, the editor and merge panes, and the save
//! dialog for scores.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::mpsc::Sender;

use egui::RichText;
use regex::Regex;
use rust_i18n::t;

use inforno_core::common::{FileOp, FileOpMsg};
use inforno_core::realm::ActiveRealm;
use inforno_render::chat::content::{code_header, language_label, plain_code};
use inforno_render::host::{ChatHost, CodeBlock};
use inforno_render::panes::{Pane, spawn_in_right_pane, spawn_in_tab};
use inforno_render::split_button::SplitButton;

use crate::state::State;
use crate::workflow_editor::WorkflowEditorState;

/// The duty the GUI itself acts under in a Realm: the VFS terminal it opens
/// runs as this duty, the Folio entry it suggests authorizes it, and it's
/// passed when resolving Realm paths referenced in chat ("open in editor",
/// autocorrected links on code blocks). A Realm needs a `gui:` entry under
/// `duties:` for the terminal to start.
pub const GUI_DUTY: &str = "gui";

/// An inline diff mounted in a code block.
pub struct InlineDiff {
    app: bulat::DiffApp,
    /// The change is in the file.
    saved: bool,
}

/// The mounted inline diffs, by message id and the block's place in it.
pub type InlineDiffs = HashMap<(i64, usize), InlineDiff>;

/// The chats and panes, with the desktop's own tools in them.
pub fn ui_chat(ui: &mut egui::Ui, state: &mut State) {
    let enabled = !state.is_modal_open;
    let mut host = DesktopHost {
        folio: &state.folio,
        reading: state.view.is_reading(),
        project_root: &state.project_root,
        active_realm: &state.active_realm,
        op_tx: &state.op_tx,
        inline_diffs: &mut state.inline_diffs,
        editor_apps: &mut state.editor_apps,
        merge_apps: &mut state.merge_apps,
        error_msg: &mut state.error_msg,
        is_modal_open: &mut state.is_modal_open,
        show_workflow_editor: &mut state.show_workflow_editor,
        workflow_editor_state: &mut state.workflow_editor_state,
        file_dialog: &mut state.file_dialog,
        pending_file_dialog_op: &mut state.pending_file_dialog_op,
        pending_score_export: &mut state.pending_score_export,
    };
    state.view.ui(ui, &mut host, enabled);
}

/// The mark beside a Save button when the Realm means the file to be
/// read-only for the app's duty. The user can still save.
fn read_only_note(realm: &Option<ActiveRealm>, path: &Path) -> Option<bulat::SaveNote> {
    let name = &realm.as_ref()?.name;
    inforno_core::realm::is_read_only_for(realm, GUI_DUTY, path).then(|| bulat::SaveNote {
        text: t!("save_read_only").into(),
        tooltip: t!("save_read_only_tooltip", realm = name, duty = GUI_DUTY).into(),
    })
}

/// In place of Save, while the Folio is open only for reading.
fn reading_note() -> bulat::SaveNote {
    bulat::SaveNote { text: t!("reader_status").into(), tooltip: t!("reading_file_tooltip").into() }
}

/// The parts of `State` the chat view's host needs.
struct DesktopHost<'a> {
    folio: &'a Path,
    /// Only for reading: files open without a way to change them, and nothing runs.
    reading: bool,
    project_root: &'a Option<PathBuf>,
    active_realm: &'a Option<ActiveRealm>,
    op_tx: &'a Sender<FileOpMsg>,
    inline_diffs: &'a mut InlineDiffs,
    editor_apps: &'a mut HashMap<egui_tiles::TileId, bulat::BulatEditorApp>,
    merge_apps: &'a mut HashMap<egui_tiles::TileId, bulat::DiffApp>,
    error_msg: &'a mut Option<String>,
    is_modal_open: &'a mut bool,
    show_workflow_editor: &'a mut bool,
    workflow_editor_state: &'a mut WorkflowEditorState,
    file_dialog: &'a mut egui_file_dialog::FileDialog,
    pending_file_dialog_op: &'a mut Option<FileOp>,
    pending_score_export: &'a mut Option<Vec<u8>>,
}

impl ChatHost for DesktopHost<'_> {
    fn welcome(&self) -> String {
        t!("welcome_tour").into_owned()
    }

    fn error(&mut self, message: String) {
        *self.error_msg = Some(message);
    }

    /// Opens the save dialog; `MyApp::ui` writes the file once it's picked.
    fn save_score(&mut self, bytes: Vec<u8>) {
        *self.pending_file_dialog_op = None;
        *self.pending_score_export = Some(bytes);
        self.file_dialog.save_file();
    }

    fn runs_scripts(&self) -> bool {
        true
    }

    fn run_script(&mut self, code: &str) -> String {
        // TODO: nothing uses the prompt that Rhai's `send_prompt()` sets yet.
        let (output, _prompt_request) = inforno_core::scripting::run_rhai(code, self.folio);
        output
    }

    fn code_block(&mut self, ui: &mut egui::Ui, block: &CodeBlock) {
        let CodeBlock { msg_id, chunk_idx, code, filepath, mime_type } = *block;
        let key = (msg_id, chunk_idx);
        ui.add_space(6.0);

        if !self.reading && let Some(workflow) = render_comfy_workflow_button(ui, code) {
            *self.show_workflow_editor = true;
            self.workflow_editor_state.pending_import_json = Some(workflow);
            ui.ctx().request_repaint();
        }

        let resolved = filepath.and_then(|p| {
            inforno_core::realm::resolve_filepath(self.active_realm, GUI_DUTY, self.project_root, p)
        });

        // --- HEADER: path / merge buttons on the left, copy + inline diff on the right ---
        code_header(
            ui,
            code,
            |ui| match (&resolved, filepath) {
                (Some((path, autocorrected)), Some(display_path)) => {
                    render_file_buttons(
                        ui, msg_id, chunk_idx, path, display_path, *autocorrected,
                        code, self.project_root, self.active_realm, self.op_tx,
                    );
                }
                (_, Some(path)) => {
                    // No project root or Realm to resolve it in, or it leads out
                    // of them (`resolve_filepath`). The model chose this path, so
                    // nothing here opens or writes it.
                    ui.label(RichText::new(format!("📄 {}", path)).weak())
                        .on_hover_text("Outside the project and the Realm, so it can't be opened from here");
                }
                (_, None) => {
                    ui.label(RichText::new(language_label(mime_type)).weak());
                }
            },
            |ui| {
                // It looks into the file as soon as it's drawn, and writes to it.
                if let Some((path, _)) = resolved.as_ref().filter(|_| !self.reading) {
                    render_inline_diff_controls(
                        ui, self.inline_diffs, key, code, path, self.project_root, self.active_realm,
                    );
                }
            },
        );

        // --- BODY: inline diff tool if one was mounted, otherwise plain code ---
        if let Some(diff) = self.inline_diffs.get_mut(&key).filter(|_| !self.reading) {
            ui.push_id(format!("diff_app_wrapper_{}_{}", msg_id, chunk_idx), |ui| {
                egui::Frame::default()
                    .inner_margin(4.0)
                    .stroke(egui::Stroke::new(1.0, ui.visuals().widgets.noninteractive.bg_stroke.color))
                    .show(ui, |ui| {
                        diff.app.show(ui);
                    });
            });
        } else {
            plain_code(ui, block);
        }

        ui.add_space(6.0);
    }

    fn file_tooltip(&self, path: &Path) -> Option<String> {
        Some(inforno_core::realm::get_relative_path(self.active_realm, self.project_root, path))
    }

    fn file_pane(&mut self, ui: &mut egui::Ui, tile_id: egui_tiles::TileId, is_active: bool, pane: &mut Pane) {
        match pane {
            Pane::Editor { path, content: _ } => {
                if let Some(app) = self.editor_apps.get_mut(&tile_id) {
                    app.active = is_active;
                    // What was typed before the reading mode can still be saved.
                    app.read_only = self.reading && !app.is_dirty;
                    app.save_note = if app.read_only { Some(reading_note()) } else { read_only_note(self.active_realm, path) };
                    if let Some(action) = app.show(ui) {
                        match action {
                            bulat::EditorAction::SaveRequested => {
                                // Inforno handles the actual disk write safely using its realm knowledge
                                if let Err(e) = std::fs::write(&path, &app.content) {
                                    *self.error_msg = Some(format!("Failed to save file: {}", e));
                                    *self.is_modal_open = true;
                                }
                            },
                            bulat::EditorAction::ThemeChanged(_new_theme) => {
                                // Inforno updates the global egui visual context here if needed
                            }
                        }
                    }
                } else {
                    ui.vertical_centered(|ui| {
                        ui.add_space(20.0);
                        ui.colored_label(ui.visuals().warn_fg_color, "Editor session data lost.");
                        ui.label("Please close this tab and reopen it.");
                    });
                }
            }

            Pane::Merge { path } => {
                if let Some(app) = self.merge_apps.get_mut(&tile_id) {
                    // Let the embedded tool know the virtual filename and the ID string
                    app.left_filepath = Some(inforno_core::realm::get_relative_path(self.active_realm, self.project_root, path));
                    app.right_filepath = None;
                    app.search_state_id = Some(egui::Id::unique("tab_search").with(tile_id));
                    app.active = is_active;
                    app.read_only = self.reading && !app.changed;
                    app.save_note = if app.read_only { Some(reading_note()) } else { read_only_note(self.active_realm, path) };

                    let (save_left, _) = app.show(ui);

                    if save_left {
                        match std::fs::write(&path, &app.left_code_real) {
                            Ok(()) => app.changed = false,
                            Err(e) => {
                                *self.error_msg = Some(format!("Failed to save file: {}", e));
                                *self.is_modal_open = true;
                            }
                        }
                    }
                } else {
                    ui.vertical_centered(|ui| {
                        ui.add_space(20.0);
                        ui.colored_label(ui.visuals().warn_fg_color, "Merge session data lost.");
                        ui.label("Please close this tab and reopen it from the chat.");
                    });
                }
            }

            Pane::Chat { .. } | Pane::SearchResults { .. } | Pane::Score { .. } => {}
        }
    }

    fn pane_closed(&mut self, tile_id: egui_tiles::TileId) {
        self.merge_apps.remove(&tile_id);
        self.editor_apps.remove(&tile_id);
    }
}

// ---------------------------------------------------------------------------
// Opening file panes
// ---------------------------------------------------------------------------

pub fn open_editor_in_tab(state: &mut State, path: PathBuf, content: String) {
    let new_tile_id = spawn_in_tab(&mut state.view, Pane::Editor { path: path.clone(), content: String::new() });

    // Generate the clean, relative path for the editor's UI display
    let display_path = inforno_core::realm::get_relative_path(&state.active_realm, &state.project_root, &path);
    state.editor_apps.insert(new_tile_id, bulat::BulatEditorApp::new(Some(PathBuf::from(display_path)), content));

    state.view.active_chat_id = None; // Disconnect the bottom panel
}

pub fn open_editor_in_right_pane(state: &mut State, path: PathBuf, content: String) {
    let new_tile_id = spawn_in_right_pane(&mut state.view, Pane::Editor { path: path.clone(), content: String::new() });

    // Generate the clean, relative path for the editor's UI display
    let display_path = inforno_core::realm::get_relative_path(&state.active_realm, &state.project_root, &path);
    state.editor_apps.insert(new_tile_id, bulat::BulatEditorApp::new(Some(PathBuf::from(display_path)), content));

    state.view.active_chat_id = None;
}

/// The prompt stays with the chat the merge came from.
pub fn open_merge_in_tab(state: &mut State, path: PathBuf, left: String, right: String) {
    let new_tile_id = spawn_in_tab(&mut state.view, Pane::Merge { path });
    state.merge_apps.insert(new_tile_id, bulat::DiffApp::new(left, right));
}

/// The prompt stays with the chat the merge came from.
pub fn open_merge_in_right_pane(state: &mut State, path: PathBuf, left: String, right: String) {
    let new_tile_id = spawn_in_right_pane(&mut state.view, Pane::Merge { path });
    state.merge_apps.insert(new_tile_id, bulat::DiffApp::new(left, right));
}

// ---------------------------------------------------------------------------
// ComfyUI workflows
// ---------------------------------------------------------------------------

/// Shows "Open in Workflow Editor" above any code block holding ComfyUI
/// workflow JSON (API or UI format), whatever language tag the fence has.
/// Real-world exports may contain raw control chars inside strings, so the
/// same repair pass as the importer runs first. Returns the workflow when
/// the button is clicked.
fn render_comfy_workflow_button(ui: &mut egui::Ui, code: &str) -> Option<String> {
    // Cheap check: avoids a repair pass + JSON parse on every non-JSON block, every frame.
    let trimmed = code.trim();
    if !trimmed.starts_with('{') {
        return None;
    }
    let sanitized = crate::workflow_editor::sanitize_json_control_chars(trimmed);
    let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&sanitized) else { return None };
    if !crate::workflow_editor::is_comfy_workflow_json(&parsed) {
        return None;
    }

    let mut clicked = false;
    ui.horizontal(|ui| {
        ui.label("🧩 ComfyUI Workflow");
        clicked = ui.button("Open in Workflow Editor").clicked();
    });
    ui.add_space(4.0);
    clicked.then(|| sanitized.to_string())
}

// ---------------------------------------------------------------------------
// File buttons: open in editor / open in merge tool
// ---------------------------------------------------------------------------

fn render_file_buttons(
    ui: &mut egui::Ui,
    msg_id: i64,
    chunk_idx: usize,
    path: &Path,
    display_path: &str,
    autocorrected: bool,
    code: &str,
    project_root: &Option<PathBuf>,
    active_realm: &Option<ActiveRealm>,
    op_tx: &Sender<FileOpMsg>,
) {
    ui.spacing_mut().item_spacing.x = 6.0;

    let mut btn_text = format!("📄 {}", display_path);
    let mut tooltip = "Open file in editor".to_string();
    if autocorrected {
        btn_text.push_str(" ⚠️");
        let rel_path_str = inforno_core::realm::get_relative_path(active_realm, project_root, path);
        tooltip = format!("File path autocorrected to:\n{}", rel_path_str);
    }

    let open_resp = SplitButton::new(btn_text)
        .id_salt(format!("open_btn_{}_{}", msg_id, chunk_idx))
        .main_tooltip(tooltip)
        .arrow_tooltip(t!("right_button_tooltip"))
        .show(ui);
    if open_resp.main_clicked {
        send_open_editor(op_tx, path.to_path_buf(), FileOp::OpenEditor);
    }
    if open_resp.arrow_clicked {
        send_open_editor(op_tx, path.to_path_buf(), FileOp::OpenEditorRight);
    }

    let merge_resp = SplitButton::new(t!("open_in_merge_tool_btn"))
        .id_salt(format!("merge_btn_{}_{}", msg_id, chunk_idx))
        .main_tooltip(t!("open_in_merge_tool_tooltip"))
        .arrow_tooltip(t!("right_button_tooltip"))
        .show(ui);
    if merge_resp.main_clicked {
        send_merge_request(op_tx, path, code, false);
    }
    if merge_resp.arrow_clicked {
        send_merge_request(op_tx, path, code, true);
    }
}

fn send_open_editor(op_tx: &Sender<FileOpMsg>, path: PathBuf, op: FileOp) {
    let _ = op_tx.send(FileOpMsg {
        op,
        cancelled: false,
        path: Some(path),
        ..Default::default()
    });
}

/// Pre-merges the snippet into the current file (LLM search/replace diffs,
/// then single-function splicing, then the raw snippet as a last resort)
/// and asks the GUI to open the merge tool on the result.
fn send_merge_request(op_tx: &Sender<FileOpMsg>, path: &Path, code: &str, right_pane: bool) {
    let original_content = std::fs::read_to_string(path).unwrap_or_default();
    let clean_snippet = strip_snippet_header(code);

    let merged = bulat::engine::apply_llm_diffs(&original_content, &clean_snippet)
        .or_else(|| bulat::engine::try_splice_snippet(&original_content, &clean_snippet));
    let right_content = merged.unwrap_or(clean_snippet);

    let _ = op_tx.send(FileOpMsg {
        op: if right_pane { FileOp::OpenMergeRight } else { FileOp::OpenMerge },
        path: Some(path.to_path_buf()),
        left_content: Some(original_content),
        right_content: Some(right_content),
        ..Default::default()
    });
}

/// Removes file-path metadata an LLM tends to put at the top of a snippet:
/// a `--- File: x.rs ---` style line, a bare `---` divider, or a stray
/// filename line sitting right above a `<<<<` diff marker.
fn strip_snippet_header(code: &str) -> String {
    static RE_STRIP_FILE: OnceLock<Regex> = OnceLock::new();
    let re_strip = RE_STRIP_FILE.get_or_init(|| {
        Regex::new(r"(?im)^[ \t]*(?://|/\*|#)?[ \t]*(?:---[ \t]*(?:File:)?[ \t]*|File:[ \t]*)[a-z0-9_/\.\-]+\.[a-z]+[ \t]*(?:---|\*/)?\r?\n?").unwrap()
    });

    let stripped_owned = re_strip.replace(code, "");
    let mut clean_snippet = stripped_owned.as_ref();

    // Malformed header: an empty "---" or similar line
    let trimmed = clean_snippet.trim_start();
    if trimmed.starts_with("---") || trimmed.starts_with("// ---") || trimmed.starts_with("/* ---") {
        clean_snippet = match clean_snippet.find('\n') {
            Some(nl) => &clean_snippet[nl + 1..],
            None => "", // single-line snippet removed entirely
        };
    }

    // Standalone filename line right before the <<<< marker
    let mut lines = clean_snippet.lines().filter(|l| !l.trim().is_empty());
    if let (Some(first_line), Some(second_line)) = (lines.next(), lines.next()) {
        let looks_like_filename = first_line.contains('.')
            && !first_line.contains('{')
            && !first_line.contains('(')
            && !first_line.contains(';');
        if second_line.trim_start().starts_with("<<<<") && looks_like_filename {
            // Slice by pointer offset so the diff marker's indentation is kept intact
            let offset = (second_line.as_ptr() as usize) - (clean_snippet.as_ptr() as usize);
            clean_snippet = &clean_snippet[offset..];
        }
    }

    clean_snippet.to_string()
}

// ---------------------------------------------------------------------------
// Inline diff: embedded DiffApp with Save / Quick Merge
// ---------------------------------------------------------------------------

/// Line endings normalized and trimmed, for comparing blocks loosely.
fn norm(s: &str) -> String {
    s.replace("\r\n", "\n").trim().to_string()
}

/// `text` with its only occurrence of `from` replaced by `to`; None when
/// `from` is missing or occurs more than once.
fn swap_unique(text: &str, from: &str, to: &str) -> Option<String> {
    let mut found = text.match_indices(from);
    let (idx, _) = found.next()?;
    if found.next().is_some() {
        return None;
    }
    Some(format!("{}{}{}", &text[..idx], to, &text[idx + from.len()..]))
}

/// The file with a merged edit taken back out (its REPLACE text swapped back
/// for SEARCH), if that can be done cleanly: the edit is applied and REPLACE
/// occurs exactly once, matched the way a merge writes it (verbatim, or with
/// normalized line endings). A pure deletion leaves nothing to anchor the
/// restored text to, so it can't be undone.
fn undo_merge_text(file: &str, search_block: &str, replace_block: &str) -> Option<String> {
    if norm(replace_block).is_empty() || !bulat::engine::is_diff_applied(file, search_block, replace_block) {
        return None;
    }
    match file.matches(replace_block).count() {
        1 => swap_unique(file, replace_block, search_block),
        0 => swap_unique(&file.replace("\r\n", "\n"), &norm(replace_block), &norm(search_block)),
        _ => None, // ambiguous
    }
}


struct DiffLocation {
    search_found: bool,
    replace_found: bool,
    /// 0-based line in the file where the found block starts.
    line_offset: usize,
    search_norm: String,
    replace_norm: String,
}

/// Finds `block` in the file, first verbatim, then with normalized line
/// endings. Returns the 0-based line where it starts.
fn find_line(original: &str, orig_norm: &str, block: &str, block_norm: &str) -> Option<usize> {
    let line_of = |text: &str, idx: usize| text[..idx].matches('\n').count();
    if let Some(idx) = original.find(block) {
        return Some(line_of(original, idx));
    }
    if !block_norm.is_empty() {
        if let Some(idx) = orig_norm.find(block_norm) {
            return Some(line_of(orig_norm, idx));
        }
    }
    None
}

/// Checks whether the SEARCH block (still to apply) or the REPLACE block
/// (already applied) is present in the live file.
fn locate_diff(original: &str, search_block: &str, replace_block: &str) -> DiffLocation {
    let orig_norm = original.replace("\r\n", "\n");
    let mut loc = DiffLocation {
        search_found: false,
        replace_found: false,
        line_offset: 0,
        search_norm: norm(search_block),
        replace_norm: norm(replace_block),
    };

    if !search_block.is_empty() {
        if let Some(line) = find_line(original, &orig_norm, search_block, &loc.search_norm) {
            loc.search_found = true;
            loc.line_offset = line;
        }
    }

    if !replace_block.is_empty() {
        if let Some(line) = find_line(original, &orig_norm, replace_block, &loc.replace_norm) {
            loc.replace_found = true;
            if !loc.search_found {
                loc.line_offset = line;
            }
        }

        // Only the replace block matched: too generic to assume it's our applied snippet
        if loc.replace_found && !loc.search_found
            && loc.replace_norm.lines().count() <= 1 && loc.replace_norm.len() <= 20
        {
            loc.replace_found = false;
        }
    }

    loc
}

/// What the live file says about one inline diff snippet.
struct DiffStatus {
    search_block: String,
    replace_block: String,
    loc: DiffLocation,
    applied: bool,
    can_undo: bool,
}

/// `status` is None when the snippet holds no `<<<< ==== >>>>` diff.
#[derive(Clone)]
struct CachedDiffStatus {
    file_stamp: Option<(Option<std::time::SystemTime>, u64)>,
    status: Option<std::sync::Arc<DiffStatus>>,
}

/// The diff status of a code block, recomputed only when the file's
/// modification time or size changes (or the snippet does, as it's part of
/// the key), so the frame loop doesn't read and search the file every frame.
fn inline_diff_status(ui: &egui::Ui, code: &str, path: &Path) -> Option<std::sync::Arc<DiffStatus>> {
    let id = egui::Id::unique(("inline_diff_status", path, code));
    let file_stamp = std::fs::metadata(path).ok().map(|m| (m.modified().ok(), m.len()));
    if let Some(cached) = ui.data(|d| d.get_temp::<CachedDiffStatus>(id)) {
        if cached.file_stamp == file_stamp {
            return cached.status;
        }
    }

    let status = bulat::engine::extract_raw_diff_blocks(code).map(|(search_block, replace_block)| {
        let file = std::fs::read_to_string(path).unwrap_or_default();
        std::sync::Arc::new(DiffStatus {
            loc: locate_diff(&file, &search_block, &replace_block),
            applied: bulat::engine::is_diff_applied(&file, &search_block, &replace_block),
            can_undo: undo_merge_text(&file, &search_block, &replace_block).is_some(),
            search_block,
            replace_block,
        })
    });
    ui.data_mut(|d| d.insert_temp(id, CachedDiffStatus { file_stamp, status: status.clone() }));
    status
}

/// Right side of a code block header. If the snippet is a single
/// `<<<< ==== >>>>` diff that matches the live file, this mounts an
/// embedded DiffApp for the chunk and shows Save / Quick Merge, or
/// "✔ Merged" once the change is on disk.
fn render_inline_diff_controls(
    ui: &mut egui::Ui,
    inline_diffs: &mut InlineDiffs,
    key: (i64, usize),
    code: &str,
    path: &Path,
    project_root: &Option<PathBuf>,
    active_realm: &Option<ActiveRealm>,
) {
    let Some(status) = inline_diff_status(ui, code, path) else { return };
    let loc = &status.loc;
    if !loc.search_found && !loc.replace_found {
        return;
    }

    let diff = inline_diffs.entry(key).or_insert_with(|| {
        let mut app = bulat::DiffApp::new(status.search_block.clone(), status.replace_block.clone())
            .with_line_offset(loc.line_offset);
        app.embedded = true; // full height inside the chat
        app.left_filepath = Some(inforno_core::realm::get_relative_path(active_realm, project_root, path));
        InlineDiff { app, saved: false }
    });

    if loc.replace_found && status.applied {
        diff.saved = true;
    }

    ui.add_space(10.0);
    if let Some(note) = read_only_note(active_realm, path) {
        // Only the lock: this row has no room for words
        ui.colored_label(ui.visuals().warn_fg_color, "🔒").on_hover_text(note.tooltip);
    }
    if diff.saved {
        if status.can_undo {
            let undo = ui.small_button("↶ Undo")
                .on_hover_text("Put the original text back. Offered only while the merged text is in the file exactly once.");
            if undo.clicked() {
                // Built from the file as it is now, not as it was when cached
                let file = std::fs::read_to_string(path).unwrap_or_default();
                match undo_merge_text(&file, &status.search_block, &status.replace_block) {
                    Some(undone) => match std::fs::write(path, undone) {
                        Ok(()) => diff.saved = false,
                        Err(e) => eprintln!("Failed to undo merge: {}", e),
                    },
                    None => eprintln!("Undo skipped: the file changed and the merge can no longer be undone cleanly."),
                }
            }
        }
        ui.label(RichText::new("✔ Merged").color(egui::Color32::GREEN));
        return;
    }

    let save_left = ui.button("💾 Save").on_hover_text("Save the manually merged code (Left side).").clicked();
    let save_right = ui.button("⚡ Quick Merge").on_hover_text("Instantly apply the LLM's full replacement (Right side).").clicked();

    if save_left || save_right {
        let replacement = if save_right {
            diff.app.right_code_real.clone()
        } else {
            diff.app.left_code_real.clone()
        };
        if quick_merge_to_disk(path, &status.search_block, replacement) {
            diff.saved = true;
        }
    }
}

/// Writes `replacement` over `search_block` in the file on disk, re-reading
/// it first in case it changed since the last frame. Returns true when the
/// file now contains the change, either written now or already present.
fn quick_merge_to_disk(path: &Path, search_block: &str, mut replacement: String) -> bool {
    let latest = std::fs::read_to_string(path).unwrap_or_default();

    // DiffApp::new appends one trailing newline; drop it so the inline
    // merge doesn't insert an empty line.
    if replacement.ends_with('\n') {
        replacement.pop();
        if replacement.ends_with('\r') {
            replacement.pop();
        }
    }

    // Prevent double-apply on fast clicks
    let search_norm = norm(search_block);
    if bulat::engine::is_diff_applied(&latest, search_block, &replacement) {
        return true;
    }

    let new_text = if let Some(idx) = latest.find(search_block) {
        format!("{}{}{}", &latest[..idx], replacement, &latest[idx + search_block.len()..])
    } else {
        let orig_norm = latest.replace("\r\n", "\n");
        match orig_norm.find(&search_norm) {
            Some(idx) => format!(
                "{}{}{}",
                &orig_norm[..idx],
                replacement.replace("\r\n", "\n"),
                &orig_norm[idx + search_norm.len()..]
            ),
            None => {
                eprintln!("Quick merge failed: Target block modified or no longer matches.");
                return false;
            }
        }
    };

    match std::fs::write(path, new_text) {
        Ok(()) => true,
        Err(e) => {
            eprintln!("Failed to quick merge: {}", e);
            false
        }
    }
}
