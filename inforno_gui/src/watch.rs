//! What another window or program does to the file of the open plain Folio.
//! An encrypted one is in memory: `Protected::watch` notices when its file changes.
use eframe::egui;
use inforno_core::db::watch::{Place, Watch};
use rust_i18n::t;
use crate::state::State;

/// Once per frame, before anything is drawn: shows what another window has
/// changed.
pub fn tick(ctx: &egui::Context, state: &mut State) {
    if state.protection.is_some() || state.folio_unavailable.is_some() {
        state.watch = None;
        return;
    }
    if state.watch.as_ref().is_none_or(|watch| watch.folio() != state.folio) {
        let wake = ctx.clone();
        state.watch = Watch::new(&state.folio, &state.view.db_conn, move || wake.request_repaint())
            .inspect_err(|e| eprintln!("Changes from other windows won't be shown: {e}"))
            .ok();
    }
    // A reply that is being written exists only here. It's shown again after it.
    if state.chat_streaming_state.streaming {
        return;
    }
    if state.watch.as_mut().is_some_and(|watch| watch.changed(&state.view.db_conn))
        && let Err(e) = state.view.reload_changed()
    {
        state.error_msg = Some(t!("watch_failed", detail = e.to_string()).into());
    }
}

/// Whether the open Folio's file is still the one under its path.
pub fn place(state: &State) -> Place {
    state.watch.as_ref().map_or(Place::Same, Watch::place)
}

/// Strip under the menu bar when the file was replaced or is gone.
pub fn banner(ui: &mut egui::Ui, state: &mut State) {
    let place = place(state);
    let text = match place {
        Place::Same => return,
        Place::Replaced => t!("watch_replaced"),
        Place::Gone => t!("watch_gone"),
    };
    let mut open = false;
    egui::Panel::top("folio_place_banner").show(ui, |ui| {
        if state.is_modal_open {
            ui.disable();
        }
        ui.horizontal_wrapped(|ui| {
            ui.colored_label(ui.visuals().error_fg_color, text);
            open = place == Place::Replaced && ui.button(t!("watch_open_btn")).clicked();
        });
    });
    if open {
        state.reload(Some(state.folio.clone()));
    }
}
