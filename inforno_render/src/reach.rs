//! Which Folios a search looks through, and what it found in them. The open
//! Folio is searched on its own connection, a step per frame. The app looks
//! into the others, one after the other, because only it can read them: the
//! desktop on a thread, the page in the browser's storage. Nothing here says
//! which Folio couldn't be searched, or why: that would show where secrets are.

use std::{collections::VecDeque, path::{Path, PathBuf}, time::Duration};

use inforno_folio::{
    db::{fetch_chat_titles, new_id},
    search::{Search, SearchScope},
    types::{DbChat, SearchResult},
};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};

use crate::chat_tree::chat_path;
use crate::panes::Pane;
use crate::search_highlight::ChatHighlight;
use crate::view::ChatView;

/// A Folio in the app's lists. The key is what the app finds it by.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Place {
    pub key: PathBuf,
    pub name: String,
    /// The folder it is listed under.
    pub group: String,
}

/// A chat that was found, and the chats it is under.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Hit {
    pub result: SearchResult,
    pub path: String,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(crate) enum Found {
    /// In the open Folio. It goes on while its tab is drawn.
    Here(Search),
    /// In another one, as the app reported it.
    There { hits: Vec<Hit>, done: bool },
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Group {
    pub place: Place,
    pub found: Found,
}

/// A search through one Folio or several, and what it found so far.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct FolioSearch {
    id: i64,
    pub query: String,
    pub(crate) groups: Vec<Group>,
    /// How many Folios couldn't be searched.
    pub(crate) skipped: usize,
}

impl FolioSearch {
    pub fn is_done(&self) -> bool {
        self.groups.iter().all(|group| match &group.found {
            Found::Here(search) => search.is_done(),
            Found::There { done, .. } => *done,
        })
    }

    /// Drops deleted chats of the open Folio.
    pub(crate) fn forget(&mut self, here: &Path, chats: &[i64]) {
        for group in &mut self.groups {
            match &mut group.found {
                Found::Here(search) => search.results.retain(|r| !chats.contains(&r.chat_id)),
                Found::There { hits, .. } if group.place.key == here => hits.retain(|h| !chats.contains(&h.result.chat_id)),
                Found::There { .. } => {}
            }
        }
    }

    fn unfinished(&self) -> Vec<PathBuf> {
        self.groups.iter().filter(|g| matches!(g.found, Found::There { done: false, .. }))
            .map(|g| g.place.key.clone()).collect()
    }
}

/// What the app should look for in other Folios, in this order.
#[derive(Clone, Debug, PartialEq)]
pub struct Errand {
    pub search: i64,
    pub query: String,
    pub places: Vec<PathBuf>,
}

/// What the app found out about one of them.
pub enum Answer {
    /// Everything so far, not only what is new.
    Found { hits: Vec<Hit>, done: bool },
    /// It is locked, damaged, gone, or anything else.
    Skipped,
}

/// A result that was clicked, in a Folio that isn't open.
#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    pub key: PathBuf,
    pub chat: i64,
    pub query: String,
    pub right: bool,
}

/// What comes along when a result opens another Folio.
pub struct Carried {
    searches: Vec<FolioSearch>,
    chosen: Vec<Place>,
    listed: Option<Vec<Place>>,
    target: Target,
}

/// Where the search field searches, and what that needs from the app.
#[derive(Default)]
pub struct Reach {
    /// The open Folio, kept up to date by the app.
    pub here: Place,
    /// The menu is open, so the app should fill in `listed`.
    pub listing: bool,
    /// Every Folio that can be chosen, in the order of the app's list.
    pub listed: Option<Vec<Place>>,
    /// Those of them that are large for a browser. The Web fills this in.
    pub large: Vec<PathBuf>,
    /// Empty for the open Folio, whichever that is.
    pub(crate) chosen: Vec<Place>,
    errands: VecDeque<Errand>,
    pub(crate) clicked: Option<Target>,
}

impl Reach {
    pub fn next_errand(&mut self) -> Option<Errand> {
        self.errands.pop_front()
    }

    pub fn is_clicked(&self) -> bool {
        self.clicked.is_some()
    }

    pub fn take_clicked(&mut self) -> Option<Target> {
        self.clicked.take()
    }

    pub(crate) fn is_chosen(&self, key: &Path) -> bool {
        if self.chosen.is_empty() { key == self.here.key } else { self.chosen.iter().any(|p| p.key == key) }
    }

    pub(crate) fn has_large(&self) -> bool {
        self.chosen.iter().any(|p| p.key != self.here.key && self.large.contains(&p.key))
    }

    /// Ticks or unticks these. With none left, it's the open Folio again.
    pub(crate) fn choose(&mut self, places: &[Place], on: bool) {
        if self.chosen.is_empty() {
            self.chosen.push(self.here.clone());
        }
        self.chosen.retain(|p| !places.iter().any(|q| q.key == p.key));
        if on {
            for place in places {
                if !self.chosen.iter().any(|p| p.key == place.key) {
                    self.chosen.push(place.clone());
                }
            }
        }
        if let [only] = &self.chosen[..] && only.key == self.here.key {
            self.chosen.clear();
        }
    }

    /// The chosen Folios: the open one, then the others as they are listed.
    fn places(&self) -> Vec<Place> {
        let at = |p: &Place| self.listed.iter().flatten().position(|q| q.key == p.key);
        // As it is listed, with its folder
        let here = at(&self.here).map_or(&self.here, |i| &self.listed.as_ref().unwrap()[i]);
        let mut others: Vec<Place> = self.chosen.iter().filter(|p| p.key != here.key).cloned().collect();
        others.sort_by_key(|p| at(p).unwrap_or(usize::MAX));
        if self.is_chosen(&here.key) {
            others.insert(0, here.clone());
        }
        others
    }
}

/// Looks through a Folio that isn't open, for the app.
pub struct Look {
    search: Search,
    chats: Vec<DbChat>,
}

impl Look {
    pub fn new(conn: &Connection, query: &str) -> rusqlite::Result<Self> {
        Ok(Self { search: Search::start(conn, query, SearchScope::User)?, chats: fetch_chat_titles(conn)? })
    }

    /// Goes on for about `time`. False when everything was searched.
    pub fn step(&mut self, conn: &Connection, time: Duration) -> rusqlite::Result<bool> {
        self.search.step(conn, time)?;
        Ok(!self.search.is_done())
    }

    pub fn hits(&self) -> Vec<Hit> {
        with_paths(&self.search.results, &self.chats)
    }
}

fn with_paths(results: &[SearchResult], chats: &[DbChat]) -> Vec<Hit> {
    let places: std::collections::HashMap<i64, usize> = chats.iter().enumerate().map(|(i, c)| (c.id, i)).collect();
    results.iter().map(|result| Hit {
        path: places.get(&result.chat_id).map(|&i| chat_path(chats, i)).unwrap_or_default(),
        result: result.clone(),
    }).collect()
}

impl ChatView {
    /// Starts the search in the search field, in a tab of its own.
    pub fn start_search(&mut self) -> rusqlite::Result<()> {
        let query = self.search_query.trim().to_owned();
        let here = self.reach.here.key.clone();
        let groups = self.reach.places().into_iter().map(|place| {
            let found = if place.key == here {
                Found::Here(Search::start(&self.db_conn, &query, SearchScope::User)?)
            } else {
                Found::There { hits: Vec::new(), done: false }
            };
            Ok(Group { place, found })
        }).collect::<rusqlite::Result<_>>()?;
        self.show_search(FolioSearch { id: new_id(), query, groups, skipped: 0 });
        Ok(())
    }

    fn show_search(&mut self, search: FolioSearch) {
        let places = search.unfinished();
        if !places.is_empty() {
            self.reach.errands.push_back(Errand { search: search.id, query: search.query.clone(), places });
        }
        crate::panes::open_search_in_tab(self, search);
    }

    /// The searches in all tabs and windows.
    pub(crate) fn searches(&mut self) -> impl Iterator<Item = &mut FolioSearch> {
        let tabs = self.pane_tree.tiles.iter_mut().filter_map(|(_, tile)| match tile {
            egui_tiles::Tile::Pane(pane) => Some(pane),
            _ => None,
        });
        tabs.chain(self.floating_panes.iter_mut().map(|f| &mut f.pane)).filter_map(|pane| match pane {
            Pane::SearchResults { search } => Some(search),
            _ => None,
        })
    }

    /// What the app found in the Folio `key`. False if that search was closed.
    pub fn search_answer(&mut self, search: i64, key: &Path, answer: Answer) -> bool {
        let Some(search) = self.searches().find(|s| s.id == search) else { return false };
        let Some(at) = search.groups.iter().position(|g| g.place.key == key) else { return true };
        match answer {
            Answer::Found { hits, done } => search.groups[at].found = Found::There { hits, done },
            Answer::Skipped => {
                search.skipped += 1;
                // What was found before it failed stays.
                match &mut search.groups[at].found {
                    Found::There { hits, done } if !hits.is_empty() => *done = true,
                    _ => { search.groups.remove(at); }
                }
            }
        }
        true
    }

    /// What stays when `target` opens its Folio. Nothing that was found in an
    /// encrypted Folio does. It counts as one that couldn't be searched.
    pub fn carry_searches(&mut self, target: Target, encrypted: bool) -> Carried {
        let here = self.reach.here.key.clone();
        let mut searches: Vec<FolioSearch> = self.searches().map(|s| s.clone()).collect();
        searches.sort_by_key(|s| s.id);
        for search in &mut searches {
            let before = search.groups.len();
            search.groups.retain(|group| !(encrypted && group.place.key == here));
            search.skipped += before - search.groups.len();
            for group in &mut search.groups {
                if let Found::Here(found) = &group.found {
                    group.found = Found::There { hits: with_paths(&found.results, &self.db_chats), done: found.is_done() };
                }
            }
            // An app that still looks for the old one stops.
            search.id = new_id();
        }
        searches.retain(|search| !search.groups.is_empty());
        Carried { searches, chosen: self.reach.chosen.clone(), listed: self.reach.listed.clone(), target }
    }

    /// The clicked result's Folio is open now: shows the searches again, and
    /// the chat. False if the chat isn't there any more.
    pub fn go_on(&mut self, carried: Carried) -> bool {
        let Carried { searches, chosen, listed, target } = carried;
        self.reach.here.key = target.key;
        self.reach.chosen = chosen;
        self.reach.listed = listed;
        self.search_query = target.query.clone();
        let first = self.active_chat_id;
        for search in searches {
            self.show_search(search);
        }
        let found = self.db_chats.iter().any(|c| c.id == target.chat);
        if found {
            // Only what was asked for, beside the results, and only once.
            if let Some(first) = first {
                self.close_chats(&[first]);
            }
            self.load_chat(target.chat);
            self.chat_highlights.insert(target.chat, ChatHighlight::new(&target.query));
            if target.right {
                crate::panes::open_chat_in_right_pane(self, target.chat);
            } else {
                crate::panes::open_chat_in_tab(self, target.chat);
            }
        }
        found
    }
}
