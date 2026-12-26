//! `ChatView`: an open Folio and everything on screen that shows it.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use egui_commonmark::CommonMarkCache;
use egui_tiles::TileId;
use rusqlite::Connection;
use rust_i18n::t;

use inforno_folio::db::{fetch_chat, fetch_chat_titles, mod_chat_title};
use inforno_folio::types::{Chat, DbChat, ModelPresets, load_model_presets};

use crate::chat::{ChatMsgUi, MathCache};
use crate::chat_tree::{Folding, shown_title};
use crate::panes::{FloatingPane, Pane, ScorePlace, open_chat_in_tab};
use crate::search_highlight::ChatHighlight;

pub struct ChatView {
    /// The open Folio.
    pub db_conn: Connection,
    /// Every chat in the Folio, in tree order, for the side panel.
    pub db_chats: Vec<DbChat>,
    /// Which of them are unfolded there.
    pub folding: Folding,
    pub presets: ModelPresets,
    pub open_chats: HashMap<i64, Chat>,
    pub active_chat_id: Option<i64>,
    pub chat_msg_ui: HashMap<i64, ChatMsgUi>,
    pub common_mark_cache: CommonMarkCache,
    pub math_cache: MathCache,
    pub chat_widths: HashMap<i64, f32>,
    /// What's typed in the search field.
    pub search_query: String,
    /// Search term highlighted in a chat opened from the search results, by chat id
    pub chat_highlights: HashMap<i64, ChatHighlight>,
    pub pane_tree: egui_tiles::Tree<Pane>,
    /// Panes shown in windows of their own instead of as tabs.
    pub floating_panes: Vec<FloatingPane>,
    /// A floating window to bring to the front on the next frame.
    pub raise_window: Option<TileId>,
    pub active_tile_id: Option<TileId>,
    /// "A1", "B2"... for each pane, and the panes each chat is open in.
    pub tile_labels: HashMap<TileId, String>,
    pub chat_locations: HashMap<i64, Vec<String>>,
    /// Score panes to open once the pane tree is back in place:
    /// (ABC text, text to select, where it opens).
    pub pending_score_panes: Vec<(String, Option<nulla_render::abc::datatypes::Span>, ScorePlace)>,
}

impl ChatView {
    /// Shows the Folio `db_conn`: its first chat in one tab. Also returns
    /// what couldn't be read, for the user to hear about.
    pub fn new(db_conn: Connection) -> (Self, Option<String>) {
        let mut error: Option<String> = None;
        let mut presets = ModelPresets::default();
        load_model_presets(&db_conn, &mut presets);

        let db_chats = match fetch_chat_titles(&db_conn) {
            Ok(titles) => titles,
            Err(e) => {
                eprintln!("Could not fetch chat titles: {}", e);
                error.get_or_insert(format!("Couldn't read the chats in this Folio: {}", e));
                Vec::new()
            }
        };

        let mut open_chats: HashMap<i64, Chat> = HashMap::new();
        let active_chat_id: Option<i64>;
        let first_chat = db_chats.first().and_then(|info| match fetch_chat(&db_conn, info.id, &presets) {
            Ok(chat) => Some((info.id, chat)),
            Err(e) => {
                eprintln!("Could not fetch initial chat: {}", e);
                error.get_or_insert(format!("Couldn't open the chat '{}': {}", info.title, e));
                None
            }
        });
        if let Some((chat_id, chat)) = first_chat {
            open_chats.insert(chat_id, chat);
            active_chat_id = Some(chat_id);
        } else {
            // FIX: Ensure a blank slate properly initializes the chat state
            // so the bottom panel doesn't start locked out.
            open_chats.insert(0, Chat::default());
            active_chat_id = Some(0);
        }

        // Inforno keeps no layout between runs (a stale one could leave it in
        // a confusing state that restarting wouldn't fix): one chat tab.
        let mut tiles = egui_tiles::Tiles::default();
        let chat_pane = tiles.insert_pane(Pane::Chat { chat_id: active_chat_id.unwrap_or(0) });
        let tabs_container = tiles.insert_tab_tile(vec![chat_pane]);
        let mut pane_tree = egui_tiles::Tree::new(egui::Id::unique("main_pane_tree"), tabs_container, tiles);
        pane_tree.make_active(|tid, _| tid == chat_pane);

        let view = Self {
            db_conn,
            db_chats,
            folding: Folding::default(),
            presets,
            open_chats,
            active_chat_id,
            chat_msg_ui: HashMap::new(),
            common_mark_cache: CommonMarkCache::default(),
            math_cache: Rc::new(RefCell::new(HashMap::new())),
            chat_widths: HashMap::new(),
            search_query: String::new(),
            chat_highlights: HashMap::new(),
            pane_tree,
            floating_panes: Vec::new(),
            raise_window: None,
            active_tile_id: Some(chat_pane),
            tile_labels: HashMap::new(),
            chat_locations: HashMap::new(),
            pending_score_panes: Vec::new(),
        };
        (view, error)
    }

    /// Reloads the side panel's list of chats from the Folio.
    pub fn reload_db_chats(&mut self) {
        self.db_chats = fetch_chat_titles(&self.db_conn).unwrap_or_else(|e| {
            eprintln!("Error: {}", e);
            vec![]
        });
    }

    /// Loads chat `chat_id` from the Folio, unless it's open already.
    pub fn load_chat(&mut self, chat_id: i64) {
        if !self.open_chats.contains_key(&chat_id) {
            let loaded_chat = fetch_chat(&self.db_conn, chat_id, &self.presets).unwrap_or_default();
            self.open_chats.insert(chat_id, loaded_chat);
        }
    }

    /// Opens `chat` as a new one, in a tab or in the pane on the right. It
    /// gets the next free temporary id (0, -1, -2...) and is saved once
    /// something is added to it.
    pub fn open_new_chat(&mut self, mut chat: Chat, right: bool) {
        let mut temp_id = 0;
        while self.open_chats.contains_key(&temp_id) {
            temp_id -= 1;
        }
        chat.id = temp_id;
        self.open_chats.insert(temp_id, chat);
        if right {
            crate::panes::open_chat_in_right_pane(self, temp_id);
        } else {
            crate::panes::open_chat_in_tab(self, temp_id);
        }
    }

    /// Opens a new chat, as `open_new_chat` does, that will be under `parent`.
    pub fn open_new_sub_chat(&mut self, parent: i64) {
        let title = self.db_chats.iter().find(|c| c.id == parent).map_or("", |c| &c.title);
        // Its tab says so until the first message gives it a title of its own.
        let title = t!("new_chat_under", title = shown_title(title)).into_owned();
        self.open_new_chat(Chat { title, parent: Some(parent), ..Default::default() }, false);
    }

    /// Renames chat `chat_id` in the Folio and wherever it's shown.
    pub fn rename_chat(&mut self, chat_id: i64, title: &str) -> rusqlite::Result<()> {
        let title = title.split('\n').next().unwrap_or(title).trim();
        mod_chat_title(&self.db_conn, chat_id, title)?;
        if let Some(db_chat) = self.db_chats.iter_mut().find(|c| c.id == chat_id) {
            db_chat.title = title.to_string();
        }
        if let Some(chat) = self.open_chats.get_mut(&chat_id) {
            chat.title = title.to_string();
        }
        Ok(())
    }

    /// Closes every tab and floating window that shows one of `chats`.
    pub fn close_chats(&mut self, chats: &[i64]) {
        let gone = |pane: &Pane| matches!(pane, Pane::Chat { chat_id } if chats.contains(chat_id));
        let tiles: Vec<TileId> = self.pane_tree.tiles.iter()
            .filter_map(|(id, tile)| matches!(tile, egui_tiles::Tile::Pane(pane) if gone(pane)).then_some(*id))
            .collect();
        for tile in tiles {
            self.pane_tree.remove_recursively(tile);
        }
        self.floating_panes.retain(|f| !gone(&f.pane));
        for id in chats {
            self.open_chats.remove(id);
        }
    }

    /// Drops deleted chats from memory, from the tabs and from search
    /// results, and reloads the side panel's list. If the active chat went, an
    /// empty one takes its place.
    pub fn forget_deleted_chats(&mut self, chats: &[i64]) {
        self.close_chats(chats);
        let tabs = self.pane_tree.tiles.iter_mut().filter_map(|(_, tile)| match tile {
            egui_tiles::Tile::Pane(pane) => Some(pane),
            _ => None,
        });
        for pane in tabs.chain(self.floating_panes.iter_mut().map(|f| &mut f.pane)) {
            if let Pane::SearchResults { search } = pane {
                search.results.retain(|r| !chats.contains(&r.chat_id));
            }
        }
        if self.active_chat_id.is_some_and(|id| chats.contains(&id)) {
            // A new chat that isn't saved yet keeps what was typed in it.
            self.open_chats.entry(0).or_default();
            open_chat_in_tab(self, 0);
        }
        self.reload_db_chats();
    }

    /// Names the panes ("A1", "B2"...) and finds the ones each chat is in.
    /// Call it at the start of a frame.
    pub fn update_tile_labels(&mut self) {
        (self.tile_labels, self.chat_locations) =
            crate::panes::compute_tile_locations(&self.pane_tree, &self.floating_panes);
    }
}
