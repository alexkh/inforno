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
use inforno_core::db::{connect_folio_db, protected};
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

/// The save dialog for `op`, SaveAs or SaveCopy.
pub fn dialog(state: &mut State, op: FileOp) {
    let extension = if state.protection.is_some() { protected::EXTENSION } else { "rno" };
    state.pending_file_dialog_op = Some(op);
    state.file_dialog = egui_file_dialog::FileDialog::new()
        .default_file_name("")
        .add_file_filter(
            "Inforno Folio",
            egui_file_dialog::Filter::new(move |p: &Path| p.extension().is_some_and(|e| e == extension)),
        );
    state.file_dialog.save_file();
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
        Ok(path) if switch && protected::is_same_file(&state.folio, &path) => {}
        Ok(path) => start(ctx, state, switch, path, false),
    }
}

fn start(ctx: &egui::Context, state: &mut State, switch: bool, to: PathBuf, closing: bool) {
    let (tx, rx) = channel();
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
    state.view.db_conn = connect_folio_db(&path).map_err(|e| e.to_string())?;
    state.folio = path;
    state.is_in_home_folio = false;
    Ok(())
}
