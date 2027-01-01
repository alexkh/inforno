//! `ChatView`: an open Folio and everything on screen that shows it.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use egui_commonmark::CommonMarkCache;
use egui_tiles::TileId;
use rusqlite::Connection;
use rust_i18n::t;

use inforno_folio::db::{fetch_chat, fetch_chat_titles, insert_msg_after, mk_msg, mod_chat_title, reload_msg_ids};
use inforno_folio::types::{Chat, ChatMsg, DbChat, ModelPresets, MsgRole, load_model_presets};

use crate::chat::{ChatMsgUi, MathCache};
use crate::chat_tree::{Folding, shown_title};
use crate::panes::{FloatingPane, Pane, ScorePlace, open_chat_in_tab};
use crate::reach::Reach;
use crate::search_highlight::ChatHighlight;

/// See `ChatView::changed`.
pub type Changed = HashMap<i64, Option<String>>;

pub struct ChatView {
    /// The open Folio.
    pub db_conn: Connection,
    /// Only for reading, see `set_reading`.
    reading: bool,
    /// Every chat in the Folio, in tree order, for the side panel.
    pub db_chats: Vec<DbChat>,
    /// Which of them are unfolded there.
    pub folding: Folding,
    pub presets: ModelPresets,
    pub open_chats: HashMap<i64, Chat>,
    pub active_chat_id: Option<i64>,
    /// For a Folio that is only in memory: the notes that its file hasn't got like this,
    /// each with the text that the file has, or None for a new one. The app takes them out
    /// when it saves, and puts them back if that fails (`not_filed`).
    pub changed: Option<Changed>,
    /// Nothing goes from here into the file, because the person may only read it. Then
    /// each of those notes says so.
    pub only_here: bool,
    pub chat_msg_ui: HashMap<i64, ChatMsgUi>,
    pub common_mark_cache: CommonMarkCache,
    pub math_cache: MathCache,
    pub chat_widths: HashMap<i64, f32>,
    /// What's typed in the search field.
    pub search_query: String,
    /// Which Folios the search field searches.
    pub reach: Reach,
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

/// Why SQLite couldn't write to this Folio. In memory, it calls a Folio that can't grow
/// a full disk, and can call missing memory a failed disk.
pub fn why(conn: &Connection, error: &rusqlite::Error) -> String {
    let in_memory = conn.path().is_none_or(str::is_empty);
    if inforno_folio::image::is_memory(error) {
        t!("no_memory").into()
    } else if in_memory && error.sqlite_error_code() == Some(rusqlite::ErrorCode::DiskFull) {
        t!("folio_full").into()
    } else {
        error.to_string()
    }
}

impl ChatView {
    pub fn why(&self, error: &rusqlite::Error) -> String {
        why(&self.db_conn, error)
    }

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
            reading: false,
            db_chats,
            folding: Folding::default(),
            presets,
            open_chats,
            active_chat_id,
            changed: None,
            only_here: false,
            chat_msg_ui: HashMap::new(),
            common_mark_cache: CommonMarkCache::default(),
            math_cache: Rc::new(RefCell::new(HashMap::new())),
            chat_widths: HashMap::new(),
            search_query: String::new(),
            reach: Reach::default(),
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

    /// The reading mode: nothing in the Folio can be changed, and no script runs.
    pub fn is_reading(&self) -> bool {
        self.reading
    }

    /// Switches the reading mode on or off. What can change the Folio isn't on the
    /// screen then, and SQLite refuses to write, in case a place was forgotten.
    pub fn set_reading(&mut self, on: bool) -> rusqlite::Result<()> {
        self.db_conn.pragma_update(None, "query_only", on)?;
        self.reading = on;
        Ok(())
    }

    /// Goes on with another connection, in the same mode. Also after an error: the old one
    /// may belong to a version that isn't open any more.
    pub fn replace_conn(&mut self, conn: Connection) -> rusqlite::Result<()> {
        self.db_conn = conn;
        self.db_conn.pragma_update(None, "query_only", self.reading)
    }

    /// Whether something is typed that isn't in the open Folio yet.
    pub fn has_typed(&self) -> bool {
        self.open_chats.values().any(|chat| {
            !chat.draft_note.trim().is_empty() || chat.msg_pool.values().any(|m| m.is_unsaved)
        })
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
        let here = self.reach.here.key.clone();
        self.searches().for_each(|search| search.forget(&here, chats));
        if self.active_chat_id.is_some_and(|id| chats.contains(&id)) {
            // A new chat that isn't saved yet keeps what was typed in it.
            self.open_chats.entry(0).or_default();
            open_chat_in_tab(self, 0);
        }
        self.reload_db_chats();
    }

    /// These notes didn't get into the file after all.
    pub fn not_filed(&mut self, notes: Changed) {
        // What the file has is what it had before the save that failed.
        self.changed.get_or_insert_default().extend(notes);
    }

    /// Forgets what is typed and not yet in the open Folio, which is about to be
    /// replaced by what its file has. Notes being edited go back to View mode.
    pub fn drop_typed(&mut self) {
        for chat in self.open_chats.values_mut() {
            chat.draft_note.clear();
            chat.draft_is_rhai = false;
            for msg in chat.msg_pool.values_mut() {
                msg.is_unsaved = false;
                self.chat_msg_ui.entry(msg.id).or_default().leave_edit = true;
            }
        }
    }

    /// Another window has changed the Folio: reads the list and the open chats
    /// again. Tabs stay, and so does everything typed here that isn't saved.
    pub fn reload_changed(&mut self) -> rusqlite::Result<()> {
        load_model_presets(&self.db_conn, &mut self.presets);
        let listed = fetch_chat_titles(&self.db_conn)?;
        let exists = |id: &i64| listed.iter().any(|c| c.id == *id);
        // Chats that aren't saved yet have temporary ids, 0 and below.
        let open: Vec<i64> = self.open_chats.keys().copied().filter(|id| *id > 0).collect();
        let mut gone: Vec<i64> = self.db_chats.iter().map(|c| c.id).filter(|id| !exists(id)).collect();
        gone.extend(open.iter().filter(|id| !exists(id) && !self.db_chats.iter().any(|c| c.id == **id)));

        let mut homeless: Vec<String> = Vec::new();
        for id in open {
            if gone.contains(&id) {
                let Some(chat) = self.open_chats.get_mut(&id) else { continue };
                let order = chat.talkers.first().map_or(&[][..], |omnis| &omnis.msg_ids);
                homeless.extend(order.iter().filter_map(|id| chat.msg_pool.get(id))
                    .filter(|m| m.is_unsaved).map(|m| m.content.clone()));
                homeless.push(std::mem::take(&mut chat.draft_note));
            } else {
                let fresh = fetch_chat(&self.db_conn, id, &self.presets)?;
                if let Some(old) = self.open_chats.insert(id, fresh) {
                    self.keep_unsaved(id, old)?;
                }
            }
        }
        if gone.is_empty() {
            self.db_chats = listed;
        } else {
            self.forget_deleted_chats(&gone);
        }
        homeless.retain(|text| !text.trim().is_empty());
        if !homeless.is_empty() {
            self.open_new_chat(Chat { draft_note: homeless.join("\n\n"), ..Default::default() }, false);
        }
        Ok(())
    }

    /// Puts what only this window knew about chat `id` into the chat as it was
    /// just read.
    fn keep_unsaved(&mut self, id: i64, old: Chat) -> rusqlite::Result<()> {
        let Some(chat) = self.open_chats.get_mut(&id) else { return Ok(()) };
        chat.draft_note = old.draft_note;
        chat.draft_is_rhai = old.draft_is_rhai;
        for talker in &mut chat.talkers {
            talker.muted = old.talkers.iter().find(|t| t.id == talker.id).map_or(talker.muted, |t| t.muted);
        }
        let mut both_changed = Vec::new();
        for (msg_id, was) in old.msg_pool {
            let Some(now) = chat.msg_pool.get_mut(&msg_id) else {
                // Deleted there, still being typed here
                if was.is_unsaved && !was.content.trim().is_empty() {
                    let gap = if chat.draft_note.trim().is_empty() { "" } else { "\n\n" };
                    chat.draft_note = format!("{}{gap}{}", chat.draft_note, was.content);
                }
                continue;
            };
            now.volatile_output = was.volatile_output;
            if was.is_unsaved {
                if was.stored.as_deref() != Some(now.source()) {
                    both_changed.push((msg_id, now.source().to_owned()));
                }
                now.set_unsaved(was.content);
            } else if was.content != now.content
                && let Some(ui) = self.chat_msg_ui.get_mut(&msg_id)
            {
                ui.is_rhai = None; // depends on the text
            }
        }
        // Saving would replace what the other window wrote in the same note.
        // Keep that text as a note of its own, below.
        let talkers: Vec<i64> = chat.talkers.iter().map(|t| t.id).collect();
        for (after, theirs) in both_changed {
            let mut note = ChatMsg { msg_role: MsgRole::Cell, content: theirs, ..Default::default() };
            mk_msg(&self.db_conn, &mut note)?;
            insert_msg_after(&self.db_conn, id, after, note.id, &talkers)?;
            if let Some(changed) = &mut self.changed {
                changed.insert(note.id, None);
            }
            chat.msg_pool.insert(note.id, note);
        }
        reload_msg_ids(&self.db_conn, chat)
    }

    /// Names the panes ("A1", "B2"...) and finds the ones each chat is in.
    /// Call it at the start of a frame.
    pub fn update_tile_labels(&mut self) {
        (self.tile_labels, self.chat_locations) =
            crate::panes::compute_tile_locations(&self.pane_tree, &self.floating_panes);
    }
}
