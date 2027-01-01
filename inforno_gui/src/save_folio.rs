//! Save As and Save a Copy. Neither ever moves, removes or changes the old
//! file: Save As continues in the new one, Save a Copy stays in the old one.
//! A plain Folio is copied from disk to disk on a thread of its own. For an
//! encrypted one, `protect` writes what is in memory.
use std::{
    path::{Path, PathBuf},
    sync::mpsc::{Receiver, TryRecvError, channel},
    time::Duration,
};
use eframe::egui;
use inforno_core::common::FileOp;
use inforno_core::db::{connect_folio_db, folios_dir, protected, watch::Place};
use inforno_core::names;
use rust_i18n::t;
use crate::protect;
use crate::state::State;

/// A plain Folio being copied.
pub struct Saving {
    to: PathBuf,
    /// Continue in the new file.
    switch: bool,
    /// The open connection's change counter when the copy began.
    changes: u64,
    rx: Receiver<Result<(), String>>,
    /// The window asked to close and waits for the copy.
    closing: bool,
}

/// The save dialog for every kind of copy, with a suggested name.
pub fn dialog(state: &mut State, op: FileOp) {
    let encrypted = match op {
        FileOp::SavePlainCopy | FileOp::OwnCopy => false,
        FileOp::SaveEncryptedCopy => true,
        _ => state.protection.is_some(),
    };
    let extension = if encrypted { protected::EXTENSION } else { "rno" };
    let new_keys = state.protection.is_some() && matches!(op, FileOp::SaveEncryptedCopy);
    let mut dialog = egui_file_dialog::FileDialog::new().add_file_filter(
        "Inforno Folio",
        egui_file_dialog::Filter::new(move |p: &Path| p.extension().is_some_and(|e| e == extension)),
    );
    let mut folder = std::env::current_dir().unwrap_or_default();
    // New keys: next to the old file. Never for a plain copy: that may be a
    // cloud folder.
    if new_keys && let Some(dir) = state.folio.parent().filter(|dir| dir.is_dir()) {
        folder = dir.to_owned();
        dialog = dialog.initial_directory(folder.clone());
    }
    // Not beside the shared file either. Inforno's own folder is made with the first Folio.
    if matches!(op, FileOp::OwnCopy) && let Some(own) = folios_dir().filter(|own| std::fs::create_dir_all(own).is_ok()) {
        folder = own;
        dialog = dialog.initial_directory(folder.clone());
    }
    let mut name = suggested(state, encrypted || state.protection.is_some());
    if new_keys {
        name.push_str("_new");
    } else if matches!(op, FileOp::OwnCopy) {
        name = protect::own_name(state, name);
    }
    let name = names::free_name(&name, |name| folder.join(format!("{name}.{extension}")).exists());
    state.pending_file_dialog_op = Some(op);
    state.file_dialog = dialog.default_file_name(&format!("{name}.{extension}"));
    state.file_dialog.save_file();
}

/// Beside the buttons that make a file for elsewhere: how large it is, once that
/// matters. A phone, for example, may have no memory for it.
pub fn size_remark(ui: &mut egui::Ui, state: &State) {
    let size: i64 = state.view.db_conn.query_row(
        "SELECT page_count * page_size FROM pragma_page_count, pragma_page_size", [], |r| r.get(0)).unwrap_or(0);
    if size >= protected::LARGE as i64 {
        ui.small(t!("folio_large", size = size >> 20));
    }
}

/// The open Folio's own name. The Home Folio has none, so it's named after
/// the chat in front, unless that would say what is in a `secret` Folio.
fn suggested(state: &State, secret: bool) -> String {
    if !state.is_in_home_folio && let Some(stem) = state.folio.file_stem() {
        return stem.to_string_lossy().into_owned();
    }
    let front = state.view.db_chats.iter().find(|c| Some(c.id) == state.view.active_chat_id);
    names::file_name(front.filter(|_| !secret).map_or("", |c| &c.title))
}

/// `picked` with its ending. The dialog asked before replacing a file, but
/// only one of the name as it was typed.
pub fn with_ending(picked: &Path, extension: &str) -> Result<PathBuf, String> {
    let path = protected::with_extension(picked, extension);
    if path != picked && path.exists() {
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        return Err(t!("save_exists", name = name).into());
    }
    Ok(path)
}

/// A file was picked in the dialog of Save As (`switch`) or Save a Copy.
pub fn picked(ctx: &egui::Context, state: &mut State, switch: bool, path: &Path) {
    let extension = if state.protection.is_some() { protected::EXTENSION } else { "rno" };
    match with_ending(path, extension) {
        Err(message) => state.error_msg = Some(message),
        Ok(path) if state.protection.is_some() => {
            if switch { protect::save_as(state, &path) } else { protect::save_copy(state, &path) }
        }
        // It is in its own file already, with every change.
        Ok(path) if switch && crate::watch::place(state) == Place::Same
            && protected::is_same_file(&state.folio, &path) => {}
        Ok(path) => start(ctx, state, switch, path, false),
    }
}

fn start(ctx: &egui::Context, state: &mut State, switch: bool, to: PathBuf, closing: bool) {
    let (tx, rx) = channel();
    // The path leads to another file now, or to none. The open one is still
    // there for this window alone.
    if crate::watch::place(state) != Place::Same {
        let result = if protected::is_same_file(&state.folio, &to) {
            Err(protected::ProtectedError::SameFile)
        } else {
            protected::copy_open(&state.view.db_conn, &to, || std::fs::metadata(&state.folio).map(|m| m.permissions()))
        };
        let _ = tx.send(result.map_err(|e| protect::describe(&e)));
        state.saving = Some(Saving { to, switch, changes: state.view.db_conn.total_changes(), rx, closing });
        return;
    }
    let (from, target, ctx) = (state.folio.clone(), to.clone(), ctx.clone());
    std::thread::spawn(move || {
        let _ = tx.send(protected::copy_plain(&from, &target).map_err(|e| protect::describe(&e)));
        ctx.request_repaint();
    });
    state.is_modal_open = true;
    state.saving = Some(Saving { to, switch, changes: state.view.db_conn.total_changes(), rx, closing });
}

/// Once per frame: the window while a copy is made, and what follows it.
pub fn tick(ctx: &egui::Context, state: &mut State) {
    let Some(saving) = state.saving.as_mut() else { return };
    if ctx.input(|i| i.viewport().close_requested()) {
        ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        saving.closing = true;
    }
    let result = match saving.rx.try_recv() {
        Ok(result) => result,
        Err(TryRecvError::Disconnected) => Err(t!("save_stopped").into()),
        Err(TryRecvError::Empty) => {
            egui::Window::new(t!("save_title"))
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(saving.to.file_name().unwrap_or_default().to_string_lossy());
                    });
                });
            ctx.request_repaint_after(Duration::from_millis(100));
            return;
        }
    };
    let Some(Saving { to, switch, changes, closing, .. }) = state.saving.take() else { return };
    state.is_modal_open = false;
    ctx.request_repaint(); // the panels were drawn before this
    if let Err(message) = result {
        state.error_msg = Some(message);
        return;
    }
    if switch {
        // A model's reply may have ended meanwhile, and the new file needs it.
        if state.view.db_conn.total_changes() != changes {
            return start(ctx, state, switch, to, closing);
        }
        if let Err(message) = switch_to(state, to) {
            state.error_msg = Some(message);
            return;
        }
    }
    if closing {
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }
}

/// Continue in `path`, an exact copy of the open plain Folio. Tabs, drafts
/// and a running reply stay as they are, because every ID is the same.
fn switch_to(state: &mut State, path: PathBuf) -> Result<(), String> {
    // A Realm only keeps the Folios it lists, so that is looked at again.
    if state.perma.active_realm_name.lock().unwrap().is_some() {
        state.reload(Some(path));
        return Ok(());
    }
    let conn = connect_folio_db(&path).map_err(|e| e.to_string())?;
    // The reading mode was for the old file.
    state.view.replace_conn(conn).and_then(|()| state.view.set_reading(false)).map_err(|e| state.view.why(&e))?;
    state.folio = path;
    state.is_in_home_folio = false;
    // What another window wrote just before the copy is in it too.
    if !state.chat_streaming_state.streaming {
        state.view.reload_changed().map_err(|e| e.to_string())?;
    }
    Ok(())
}
