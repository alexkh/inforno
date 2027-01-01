//! The reading mode, like `gvim -R`: nothing in the open Folio can be changed, and
//! nothing runs. Readers of a shared Folio are always in it. Anyone can open any Folio
//! in it, and it isn't remembered. It belongs to the file: whoever goes on in a copy
//! can edit there.
//!
//! What would change the Folio isn't on the screen. Below that, SQLite refuses to write
//! (`ChatView::set_reading`), and a plain Folio is open only for reading.
use eframe::egui;
use inforno_core::db::{connect_folio_db, protected::is_same_file, read_folio_db, watch::Place};
use rust_i18n::t;
use crate::state::State;

/// Whether the person may switch to editing.
pub fn may_edit(state: &State) -> bool {
    state.protection.as_ref().is_none_or(|p| !p.local())
}

/// The mode that the person chose, for opening the same file again. `None` is the Home
/// Folio. A reader doesn't choose it: their role decides, each time.
pub fn chosen_for(state: &State, folio: Option<&std::path::Path>) -> bool {
    let same = folio.map_or(state.is_in_home_folio, |folio| is_same_file(folio, &state.folio));
    state.view.is_reading() && may_edit(state) && same
}

/// Windows that change the open Folio or run something.
fn close_windows(state: &mut State) {
    state.chat_to_rename = None;
    state.chat_to_move = None;
    state.delete_chat_window = None;
    state.show_workflow_editor = false;
    state.talker_config_state.is_open = false;
    state.preset_editor_state.editing = false;
}

/// Start reading. What is typed must be in the Folio before that.
pub fn start(state: &mut State) {
    if state.view.is_reading() || state.chat_streaming_state.streaming {
        return;
    }
    if state.view.has_typed() {
        state.error_msg = Some(t!("reading_unsaved").into());
        return;
    }
    close_windows(state);
    if let Err(e) = state.view.set_reading(true) {
        state.error_msg = Some(state.view.why(&e));
        return;
    }
    // Under this path is still the file that is open. If it can't be opened like this,
    // the connection stays as it is, and refuses to write all the same.
    if state.protection.is_none() && crate::watch::place(state) == Place::Same
        && let Ok(conn) = read_folio_db(&state.folio)
        && state.view.replace_conn(conn).is_ok()
    {
        state.watch = None; // it counts the changes for one connection
    }
}

/// Start editing, with one click.
pub fn stop(state: &mut State) {
    if !state.view.is_reading() || !may_edit(state) {
        return;
    }
    let result = if state.protection.is_some() {
        state.view.set_reading(false).map_err(|e| state.view.why(&e))
    } else {
        match crate::watch::place(state) {
            Place::Same => edit_plain(state),
            // SQLite would create an empty Folio in its place.
            Place::Gone => Err(t!("folios_gone", path = state.folio.display().to_string()).into()),
            Place::Replaced => {
                let realm = state.perma.active_realm_name.lock().unwrap().clone();
                state.open(realm, Some(state.folio.clone()));
                return;
            }
        }
    };
    if let Err(message) = result {
        state.error_msg = Some(message);
    }
}

fn edit_plain(state: &mut State) -> Result<(), String> {
    let conn = connect_folio_db(&state.folio).map_err(|e| e.to_string())?;
    state.view.replace_conn(conn)
        .and_then(|()| state.view.set_reading(false))
        // What another window wrote a moment ago
        .and_then(|()| state.view.reload_changed())
        .map_err(|e| state.view.why(&e))?;
    state.watch = None;
    Ok(())
}

/// Once per frame: a reader with nothing of their own here only reads. Someone who
/// became a reader with unsaved text can go on typing, until it is in a copy or dropped.
pub fn tick(state: &mut State) {
    if state.view.is_reading() || state.chat_streaming_state.streaming || state.view.has_typed()
        || !state.protection.as_ref().is_some_and(|p| p.reads_only())
    {
        return;
    }
    close_windows(state);
    if let Err(e) = state.view.set_reading(true) {
        state.error_msg = Some(state.view.why(&e));
    }
}

/// "Only for reading" in the bar. Whoever may edit clicks on it to start.
pub fn status(ui: &mut egui::Ui, state: &mut State) {
    if !may_edit(state) {
        ui.label(t!("reader_status")).on_hover_text(t!("reader_tooltip"));
    } else if ui.button(format!("{} ✏", t!("reader_status"))).on_hover_text(t!("reading_stop_tooltip")).clicked() {
        stop(state);
    }
}

/// The switch in the Folio menu.
pub fn menu(ui: &mut egui::Ui, state: &mut State) {
    if !may_edit(state) || state.folio_unavailable.is_some() {
        return;
    }
    let mut on = state.view.is_reading();
    let switch = ui.add_enabled(!state.chat_streaming_state.streaming, egui::Checkbox::new(&mut on, t!("reader_status")))
        .on_hover_text(t!("reading_switch_tooltip"));
    if switch.changed() {
        if on { start(state) } else { stop(state) }
        ui.close();
    }
}
