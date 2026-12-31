//! The page's part of a search in several Folios. Only the page can read the
//! others, from the browser or a folder. It hands them over one at a time, as
//! they are stored, and each is searched in memory, a step per frame.
use super::*;
use inforno_render::reach::{Answer, Carried, Errand, Look, Place, Target};
use std::{collections::VecDeque, path::PathBuf};

#[derive(Default)]
pub struct Search {
    errands: VecDeque<Errand>,
    looking: Option<Looking>,
    /// The page was asked for the list.
    listing: bool,
    clicked: Option<Target>,
    pub carried: Option<Carried>,
}

struct Looking {
    search: i64,
    key: PathBuf,
    conn: rusqlite::Connection,
    look: Look,
}

#[wasm_bindgen]
impl Demo {
    /// The open Folio, for the menu and the results.
    pub fn here(&self, key: &str, name: &str) {
        if let Some(mut app) = self.0.app_mut::<App>() {
            app.view.reach.here = Place { key: key.into(), name: name.into(), group: String::new() };
        }
    }

    /// Whether the menu waits for the list of Folios.
    pub fn search_lists(&self) -> bool {
        self.0.app_mut::<App>().is_some_and(|app| app.search.listing && app.view.reach.listing)
    }

    /// `large` has the keys of those that a small device may have no memory for.
    pub fn search_list(&self, keys: Vec<String>, names: Vec<String>, groups: Vec<String>, large: Vec<String>) {
        if let Some(mut app) = self.0.app_mut::<App>() {
            let places = keys.into_iter().zip(names).zip(groups)
                .map(|((key, name), group)| Place { key: key.into(), name, group });
            app.view.reach.listed = Some(places.collect());
            app.view.reach.large = large.into_iter().map(PathBuf::from).collect();
            app.ctx.request_repaint();
        }
    }

    /// The next Folio to search, if none is being searched.
    pub fn search_next(&self) -> Option<String> {
        let app = self.0.app_mut::<App>()?;
        if app.search.looking.is_some() { return None; }
        Some(app.search.errands.front()?.places.first()?.to_str()?.to_owned())
    }

    /// That Folio, or nothing if the page can't read it.
    pub fn search_in(&self, key: &str, bytes: Option<js_sys::Uint8Array>) {
        let Some(mut app) = self.0.app_mut::<App>() else { return };
        let Some(errand) = app.search.errands.front_mut() else { return };
        if errand.places.first().is_none_or(|place| place.to_str() != Some(key)) { return; }
        let (search, key) = (errand.search, errand.places.remove(0));
        let query = errand.query.clone();
        if errand.places.is_empty() { app.search.errands.pop_front(); }
        let look = bytes.and_then(|bytes| {
            let conn = folio::decode(&bytes).ok()?;
            let look = Look::new(&conn, &query).ok()?;
            Some(Looking { search, key: key.clone(), conn, look })
        });
        match look {
            Some(_) => app.search.looking = look,
            None => {
                app.view.search_answer(search, &key, Answer::Skipped);
                folio_search();
            }
        }
        app.ctx.request_repaint();
    }

    /// The Folio of a result that was clicked.
    pub fn search_clicked(&self) -> Option<String> {
        let mut app = self.0.app_mut::<App>()?;
        app.search.clicked = app.view.reach.take_clicked();
        Some(app.search.clicked.as_ref()?.key.to_str()?.to_owned())
    }

    /// That Folio opens now, instead of this one.
    pub fn carry(&self, encrypted: bool) {
        if let Some(mut app) = self.0.app_mut::<App>() {
            app.search.carried = app.search.clicked.take().map(|target| app.view.carry_searches(target, encrypted));
        }
    }

    /// It did, or it didn't.
    pub fn carried(&self) {
        if let Some(mut app) = self.0.app_mut::<App>() {
            app.search.carried = None;
        }
    }
}

impl App {
    /// Goes on with a search in another Folio. Tells the page if it's wanted.
    pub fn search_on(&mut self) {
        let mut wanted = false;
        while let Some(errand) = self.view.reach.next_errand() {
            self.search.errands.push_back(errand);
            wanted = true;
        }
        if let Some(Looking { search, key, conn, look }) = &mut self.search.looking {
            let more = look.step(conn, inforno_render::search::STEP);
            let answer = match &more {
                Ok(more) => Answer::Found { hits: look.hits(), done: !more },
                Err(_) => Answer::Skipped,
            };
            let open = self.view.search_answer(*search, key, answer);
            if !open {
                let closed = *search;
                self.search.errands.retain(|errand| errand.search != closed);
            }
            if !open || !matches!(more, Ok(true)) {
                self.search.looking = None;
                wanted = true;
            }
            self.ctx.request_repaint();
        }
        let listing = self.view.reach.listing;
        wanted |= listing && !self.search.listing;
        self.search.listing = listing;
        if wanted || self.view.reach.is_clicked() { folio_search(); }
    }
}
