//! The desktop's part of a search in several Folios: it reads those that
//! aren't open, on a thread, and never writes to them.
use std::{
    path::PathBuf,
    sync::mpsc::{Receiver, Sender, TryRecvError, channel},
    time::{Duration, Instant},
};
use eframe::egui;
use inforno_core::{db::shelf, realm::RealmConfig};
use inforno_render::reach::{Answer, Errand, Look};
use crate::state::State;

/// How often a thread tells what it has found so far.
const TELL: Duration = Duration::from_millis(300);

struct Running {
    search: i64,
    rx: Receiver<(PathBuf, Answer)>,
    /// The Folios that weren't searched to the end yet.
    left: Vec<PathBuf>,
}

/// The searches that go on. A thread ends when nobody listens any more.
#[derive(Default)]
pub struct Searching(Vec<Running>);

/// Once per frame, before anything is drawn.
pub fn tick(ctx: &egui::Context, state: &mut State) {
    state.view.reach.here = crate::folios_panel::here(state);
    if state.view.reach.listing
        && let Some(places) = crate::folios_panel::places(ctx, state)
    {
        state.view.reach.listed = Some(places);
    }
    while let Some(errand) = state.view.reach.next_errand() {
        let (tx, rx) = channel();
        state.folios_panel.searching.0.push(Running { search: errand.search, rx, left: errand.places.clone() });
        let realm = state.active_realm.as_ref().map(|realm| realm.raw_config.clone());
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            look(errand, realm, &tx, &ctx);
            drop(tx);
            ctx.request_repaint();
        });
    }
    let view = &mut state.view;
    state.folios_panel.searching.0.retain_mut(|running| loop {
        match running.rx.try_recv() {
            Ok((folio, answer)) => {
                if !matches!(answer, Answer::Found { done: false, .. }) {
                    running.left.retain(|left| *left != folio);
                }
                if !view.search_answer(running.search, &folio, answer) {
                    return false; // its tab was closed
                }
            }
            Err(TryRecvError::Empty) => return true,
            Err(TryRecvError::Disconnected) => {
                for folio in &running.left {
                    view.search_answer(running.search, folio, Answer::Skipped);
                }
                return false;
            }
        }
    });
    if let Some(result) = state.view.reach.take_clicked() {
        crate::folios_panel::open_result(state, result);
        ctx.request_repaint();
    }
}

fn look(errand: Errand, realm: Option<RealmConfig>, tx: &Sender<(PathBuf, Answer)>, ctx: &egui::Context) {
    for folio in errand.places {
        let tell = |answer| {
            let heard = tx.send((folio.clone(), answer)).is_ok();
            ctx.request_repaint();
            heard
        };
        // The choice may be older than the Realm's list.
        let allowed = realm.as_ref().is_none_or(|realm| realm.lists_folio(&folio, crate::chat_host::GUI_DUTY));
        let conn = if allowed { shelf::look_into(&folio) } else { None };
        let started = conn.and_then(|conn| Look::new(&conn, &errand.query).ok().map(|look| (conn, look)));
        let Some((conn, mut look)) = started else {
            if !tell(Answer::Skipped) { return }
            continue;
        };
        let mut told = Instant::now();
        let last = loop {
            match look.step(&conn, Duration::from_millis(50)) {
                Ok(true) if told.elapsed() < TELL => {}
                Ok(true) => {
                    told = Instant::now();
                    if !tell(Answer::Found { hits: look.hits(), done: false }) { return }
                }
                Ok(false) => break Answer::Found { hits: look.hits(), done: true },
                Err(_) => break Answer::Skipped,
            }
        };
        if !tell(last) { return }
    }
}
