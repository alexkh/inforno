//! The browser owns persistence. Only checked in-memory connections enter the UI.
use super::*;
use inforno_folio::image::{self, OpenError};
use js_sys::Uint8Array;

#[wasm_bindgen]
extern "C" {
    /// A `Uint8Array` with bytes of its own. The browser may have no memory for it, and
    /// then this is an error. Without `catch`, the app would stay borrowed for good.
    #[wasm_bindgen(js_name = Uint8Array)]
    pub type Copy;
    #[wasm_bindgen(constructor, catch, js_class = "Uint8Array")]
    fn new(bytes: &[u8]) -> Result<Copy, JsValue>;
}

/// Bytes of the page. They are copied only where they are needed. As a `Vec`, they
/// would be here twice, and without memory for that the whole module would end.
pub struct PageBytes<'a> {
    bytes: &'a Uint8Array,
    at: u32,
}

impl std::io::Read for PageBytes<'_> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let count = out.len().min((self.bytes.length() - self.at) as usize);
        let end = self.at + count as u32;
        self.bytes.subarray(self.at, end).copy_to(&mut out[..count]);
        self.at = end;
        Ok(count)
    }
}

/// A Folio that the page has read.
pub fn decode(bytes: &Uint8Array) -> Result<rusqlite::Connection, OpenError> {
    image::decode_from(PageBytes { bytes, at: 0 }, bytes.length() as usize)
}

#[wasm_bindgen]
impl Demo {
    /// If memory runs out here, nothing else changes: the Folio stays open.
    pub fn snapshot(&self) -> Result<Copy, JsValue> {
        let mut app = self.0.app_mut::<App>().ok_or("busy")?;
        snapshot(&mut app.view)
    }

    /// Keep navigation hints outside the desktop file. SQLite ids stay i64.
    pub fn navigation(&self) -> Result<String, JsValue> {
        let app = self.0.app_mut::<App>().ok_or("busy")?;
        Ok(format!("{},{},{}", app.view.active_chat_id.unwrap_or(0),
            app.tours[0].unwrap_or(0), app.tours[1].unwrap_or(0)))
    }

    pub fn restore(&self, bytes: &Uint8Array, navigation: &str) -> Result<(), JsValue> {
        let conn = decode(bytes).map_err(|error| match error {
            OpenError::NotFolio => "notFolio",
            OpenError::Older => "oldFormat",
            OpenError::Newer => "newer",
            OpenError::Unsupported => "unsupported",
            OpenError::Memory => "tooLarge",
            OpenError::Damaged | OpenError::Sqlite(_) => "damaged",
        })?;
        self.0.app_mut::<App>().ok_or("busy")?.install(conn, navigation)
    }

    pub fn blank(&self) -> Result<(), JsValue> {
        let conn = image::scratch().map_err(|_| "snapshot")?;
        let mut app = self.0.app_mut::<App>().ok_or("busy")?;
        app.search.carried = None; // a new or a locked Folio starts without results
        app.install(conn, "")
    }
}

impl App {
    fn install(&mut self, conn: rusqlite::Connection, navigation: &str) -> Result<(), JsValue> {
        let protected = protected(&conn).map_err(|_| "damaged")?;
        let (view, error) = ChatView::new(conn);
        if error.is_some() { return Err("damaged".into()); }
        let mut hints = navigation.split(',').map(|s| {
            s.parse::<i64>().ok().filter(|id| view.db_chats.iter().any(|c| c.id == *id))
        });
        let active = hints.next().flatten();
        self.tours = [hints.next().flatten(), hints.next().flatten()];
        self.protected = protected;
        self.view = view;
        self.editing = None;
        self.name.clear();
        self.under = None;
        self.deleting = false;
        self.moving = None;
        self.list_open = false;
        self.host.error = None;
        // Reopening another revision can reuse all the same message ids.
        self.ctx.data_mut(|d| d.clear());
        self.ctx.forget_all_images();
        if let Some(carried) = self.search.carried.take() {
            if !self.view.go_on(carried) {
                self.host.error(self.host.text("This chat isn't there any more.", "Этого чата там больше нет.").into());
            }
        } else if let Some(id) = active {
            self.open(id);
        }
        self.ctx.request_repaint();
        Ok(())
    }
}

/// The chats with read-only history, and every chat they are under: deleting
/// one of those would delete the history too.
pub fn protected(conn: &rusqlite::Connection) -> rusqlite::Result<std::collections::HashSet<i64>> {
    conn.prepare(
        "WITH RECURSIVE history(id) AS (
            SELECT t.chat_id FROM rno_talker t
            JOIN rno_msg_map mm ON t.id=mm.talker_id
            JOIN rno_msg m ON mm.msg_id=m.id WHERE m.role!='cell'
            UNION SELECT c.parent FROM rno_chat c JOIN history h ON c.id=h.id
            WHERE c.parent IS NOT NULL)
         SELECT id FROM history"
    )?.query_map([], |row| row.get(0))?.collect()
}

fn failed(error: rusqlite::Error) -> JsValue {
    if image::is_memory(&error) { "memory" } else { "snapshot" }.into()
}

fn copied(conn: &mut rusqlite::Connection) -> Result<Copy, JsValue> {
    Copy::new(&image::borrow(conn).map_err(failed)?).map_err(|_| "memory".into())
}

fn snapshot(view: &mut ChatView) -> Result<Copy, JsValue> {
    let pending = view.open_chats.values().any(|chat|
        !chat.draft_note.trim().is_empty() || chat.msg_pool.values().any(|m| m.is_unsaved));
    if !pending { return copied(&mut view.db_conn); }

    // Include live edits without committing the appender, moving the cursor,
    // or changing the original text which Esc restores.
    let mut copy = image::snapshot(&mut view.db_conn).map_err(failed)?;
    with_drafts(&mut copy, view).map_err(failed)?;
    copied(&mut copy)
}

fn with_drafts(copy: &mut rusqlite::Connection, view: &ChatView) -> rusqlite::Result<()> {
    let tx = copy.transaction()?;
    for chat in view.open_chats.values() {
        for msg in chat.msg_pool.values().filter(|m| m.is_unsaved && m.msg_role == MsgRole::Cell) {
            db::mod_msg_content(&tx, msg.id, msg.source())?;
        }
        if chat.draft_note.trim().is_empty() { continue; }
        let mut fresh;
        let target = if chat.id <= 0 {
            fresh = Chat { title: chat.draft_note.trim().lines().next().unwrap_or_default()
                .chars().take(40).collect(), ..Default::default() };
            db::mk_chat(&tx, &mut fresh)?;
            &fresh
        } else {
            chat
        };
        let mut msg = ChatMsg {
            msg_role: MsgRole::Cell, content: chat.draft_note.clone(), ..Default::default()
        };
        db::mk_msg(&tx, &mut msg)?;
        let talkers: Vec<_> = target.talkers.iter().map(|t| t.id).collect();
        db::add_msg(&tx, target.id, msg.id, &talkers)?;
    }
    tx.commit()
}
