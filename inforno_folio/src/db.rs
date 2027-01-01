//! The Folio: a single-file SQLite database (`.rno`) holding chats, talkers,
//! messages and presets. Everything here works on an open connection; where
//! the file comes from is the app's business (`inforno_core::db` has the
//! desktop's paths).

use std::{collections::HashMap, sync::OnceLock};
use std::sync::atomic::{AtomicI64, Ordering};
use regex::Regex;
use rusqlite::{Connection, OptionalExtension, params, Result};
// The system clock, and in a browser (where std's panics) the browser's.
use web_time::{SystemTime, UNIX_EPOCH};
use crate::types::{Chat, ChatMsg, ChatRouter, DbChat, ModelPreset, ModelPresetSelection, ModelPresets, MyError, Talker};

pub const CURRENT_FOLIO_VERSION: i32 = 3;

/// No id is larger than this, 9,007,199,254,740,991, so that each one can go
/// through JSON and back without being changed (`DESIGN.md`).
pub const MAX_ID: i64 = (1 << 53) - 1;

/// The largest id that new ones continue above: the time in about the year
/// 2255. An id between this and `MAX_ID` is no time, and going on from it could
/// lead past `MAX_ID`.
pub const LAST_TIME: i64 = 9_000_000_000_000_000;

/// The largest id handed out so far, in this process (`new_id`).
static LAST_ID: AtomicI64 = AtomicI64::new(0);

/// Now, in Unix microseconds.
fn now_us() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_micros() as i64)
        .unwrap_or(0)
}

/// A new id for any row in any table: its creation time in Unix
/// microseconds, `max(now, last + 1)`. Ids are unique and increasing even
/// when many rows are made in one microsecond, or when the clock steps
/// back. Rows made on different devices rarely collide, which makes merging
/// two copies of a Folio easier. They stay below 2^53, exact in JSON, until
/// about the year 2255. Every insert takes its id from here; nothing falls
/// back to SQLite's own numbering.
pub fn new_id() -> i64 {
    let now = now_us();
    let mut last = LAST_ID.load(Ordering::Relaxed);
    loop {
        let id = now.max(last + 1);
        match LAST_ID.compare_exchange_weak(last, id, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return id,
            Err(seen) => last = seen,
        }
    }
}

/// Raises `new_id`'s `last` to the largest id in the Folio, so ids stay
/// above it even when this machine's clock is behind the one that made it.
/// `last` is shared by every Folio this process opens, so an id that can't be a
/// time (`LAST_TIME`) doesn't count: it would raise the ids in all of them.
pub fn seed_ids(conn: &Connection) -> rusqlite::Result<()> {
    let max: Option<i64> = conn.query_row(
        "select max(id) from (
             select max(id) as id from rno_msg where id <= ?1
             union all select max(id) from rno_chat where id <= ?1
             union all select max(id) from rno_talker where id <= ?1
             union all select max(id) from rno_model_preset where id <= ?1)",
        [LAST_TIME],
        |row| row.get(0),
    )?;
    LAST_ID.fetch_max(max.unwrap_or(0), Ordering::Relaxed);
    Ok(())
}

/// Whether a JSON number holds every id in the Folio exactly.
pub fn ids_fit(conn: &Connection) -> rusqlite::Result<bool> {
    for table in ["rno_msg", "rno_chat", "rno_talker", "rno_model_preset"] {
        let largest: Option<i64> = conn.query_row(&format!("select max(id) from {table}"), [], |row| row.get(0))?;
        let smallest: Option<i64> = conn.query_row(&format!("select min(id) from {table}"), [], |row| row.get(0))?;
        if largest.is_some_and(|id| id > MAX_ID) || smallest.is_some_and(|id| id < -MAX_ID) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Runs `f` all or nothing, in a savepoint: unlike a transaction, it nests
/// inside a caller's transaction or savepoint. The pages may only be written at the
/// end. If there is no room for them then, nothing of it stays either.
pub fn atomic<T>(conn: &Connection, f: impl FnOnce() -> rusqlite::Result<T>) -> rusqlite::Result<T> {
    conn.execute_batch("SAVEPOINT rno_atomic")?;
    match f().and_then(|value| conn.execute_batch("RELEASE rno_atomic").map(|()| value)) {
        Ok(value) => Ok(value),
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK TO rno_atomic; RELEASE rno_atomic");
            Err(e)
        }
    }
}

/// The Folio's schema version, or None if it has no Inforno schema (yet).
/// Inforno's own tables, triggers and views all start with `rno_`; every
/// other object in the file belongs to the user and is left alone.
pub fn schema_version(conn: &Connection) -> rusqlite::Result<Option<i32>> {
    if !table_exists(conn, "rno_schema_version")? {
        return Ok(None);
    }
    conn.query_row("SELECT version FROM rno_schema_version", [], |row| row.get(0))
        .map(Some)
}

/// The version of a Folio from before the `rno_` prefix (version 2, or a
/// development build of version 3), or None if this isn't one.
pub fn legacy_schema_version(conn: &Connection) -> rusqlite::Result<Option<i32>> {
    if !table_exists(conn, "schema_version")? {
        return Ok(None);
    }
    // Read leniently: a user's own `schema_version` table, with other
    // columns or without Inforno's row, only means this isn't an old Folio.
    Ok(conn
        .query_row(
            "SELECT version FROM schema_version WHERE name = 'inforno_main_db'",
            [],
            |row| row.get(0),
        )
        .ok())
}

/// Whether a version 3 Folio is one a development build wrote before
/// `rno_msg_map`: its talkers still keep their messages in `msg_ids`.
/// Version 3 isn't released, so these carry the same version number.
pub fn is_outdated_v3(conn: &Connection) -> rusqlite::Result<bool> {
    Ok(!table_exists(conn, "rno_msg_map")?)
}

/// Gets an open SQLite database ready as a Folio: foreign keys on, its format
/// checked, and the current schema created if it has none (a new file, or a
/// user's own database, whose tables are left alone). A Folio in another
/// format is refused before anything is written to it: one from before the
/// `rno_` prefix with `LegacyFolio`, and a development build's version 3 from
/// before `rno_msg_map` with `OutdatedFolio`. Both are converted by the
/// desktop's `migrate::convert_legacy_folio`. One with an id that is too large
/// for JSON is refused with `FolioIds`.
pub fn prepare_folio(conn: &Connection) -> Result<(), MyError> {
    if matches!(check_schema(conn), Err(MyError::NoFolio)) {
        println!("Folio has no schema yet. Creating it...");
        conn.pragma_update(None, "foreign_keys", "ON")?;
        create_database_schema(conn)?;
    }
    prepare_reading(conn)
}

/// The same for a Folio that is only read. It writes nothing: a file without the
/// schema is refused with `NoFolio`.
pub fn prepare_reading(conn: &Connection) -> Result<(), MyError> {
    conn.pragma_update(None, "foreign_keys", "ON")?;
    check_schema(conn)?;
    if !ids_fit(conn)? {
        return Err(MyError::FolioIds);
    }
    seed_ids(conn)?;
    Ok(())
}

/// Whether the Folio is in the current format.
fn check_schema(conn: &Connection) -> Result<(), MyError> {
    match schema_version(conn)? {
        Some(CURRENT_FOLIO_VERSION) if is_outdated_v3(conn)? => Err(MyError::OutdatedFolio),
        Some(CURRENT_FOLIO_VERSION) => Ok(()),
        Some(other) => Err(MyError::FolioVersionMismatch(CURRENT_FOLIO_VERSION, other)),
        None => match legacy_schema_version(conn)? {
            Some(version @ (2 | 3)) => Err(MyError::LegacyFolio(version)),
            Some(other) => Err(MyError::FolioVersionMismatch(CURRENT_FOLIO_VERSION, other)),
            None => Err(MyError::NoFolio),
        },
    }
}

/// An empty Folio in memory. It stands in when no Folio could be opened, so
/// the app still runs; nothing in it is saved.
pub fn open_scratch_folio() -> rusqlite::Result<Connection> {
    let conn = Connection::open_in_memory()?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    create_database_schema(&conn)?;
    seed_ids(&conn)?;
    Ok(conn)
}

/// Clear Folio: drops Inforno's own objects (the `rno_` ones) and creates
/// them afresh. Tables the user added to the file are kept; triggers the
/// user put on Inforno's tables go with those tables.
pub fn reset_folio_db(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute("PRAGMA foreign_keys = OFF", [])?;
    let dropped = drop_own_objects(conn);
    conn.execute("PRAGMA foreign_keys = ON", [])?;
    dropped?;
    conn.execute("VACUUM", [])?;

    create_database_schema(&conn)?;

    Ok(())
}

fn drop_own_objects(conn: &Connection) -> rusqlite::Result<()> {
    let tx = conn.unchecked_transaction()?;

    // 1. Get Inforno's views (Wrap in block so `stmt` dies at the closing brace)
    let views: Vec<String> = {
        let mut stmt = tx.prepare(
            "SELECT name FROM sqlite_master WHERE type='view' AND substr(name, 1, 4) = 'rno_'"
        )?;
        stmt.query_map([], |row| row.get(0))?
            .collect::<Result<_, _>>()?
    }; // <--- `stmt` is dropped here, releasing the borrow on `tx`

    // 2. Get Inforno's tables (Wrap in block here too)
    let tables: Vec<String> = {
        let mut stmt = tx.prepare(
            "SELECT name FROM sqlite_master WHERE type='table' AND substr(name, 1, 4) = 'rno_'"
        )?;
        stmt.query_map([], |row| row.get(0))?
            .collect::<Result<_, _>>()?
    }; // <--- `stmt` is dropped here

    // 3. Now we can use `tx` freely to drop things
    for view in views {
        tx.execute(&format!("DROP VIEW IF EXISTS \"{}\"", view), [])?;
    }

    for table in tables {
        tx.execute(&format!("DROP TABLE IF EXISTS \"{}\"", table), [])?;
    }

    // 4. Finally, commit (requires ownership of `tx`)
    tx.commit()
}

pub fn is_table_empty(conn: &Connection, table_name: &str) -> rusqlite::Result<bool> {
    let query = format!("select exists(select 1 from {})", table_name);
    let exists: bool = conn.query_row(&query, [], |row| row.get(0))?;
    Ok(!exists)
}

pub fn table_exists(conn: &Connection, table_name: &str) -> rusqlite::Result<bool> {
    // SQLite stores table metadata in 'sqlite_master'
    let mut stmt = conn.prepare(
        "SELECT count(*) FROM sqlite_master WHERE type='table' AND name=?1"
    )?;

    // query_row returns a Result. We read the count (i32).
    let count: i32 = stmt.query_row(params![table_name], |row| {
        row.get(0)
    })?;

    // If count > 0, the table exists
    Ok(count > 0)
}

/// Saves `chat` as a new chat, with its talkers, all or nothing: under its
/// `parent`, or at the top level if that chat is gone. Sets the ids of the
/// chat and its talkers.
pub fn mk_chat(conn: &Connection, chat: &mut Chat) -> rusqlite::Result<()> {
    // Clean title to ensure no newlines are saved
    chat.title = chat.title.split('\n').next().unwrap_or(&chat.title).trim().to_string();
    let id = new_id();

    atomic(conn, || {
        conn.execute(
            "INSERT INTO rno_chat (id, title, parent)
             VALUES (?1, ?2, (SELECT id FROM rno_chat WHERE id = ?3))",
            params![id, chat.title, chat.parent],
        )?;
        for talker in &mut chat.talkers {
            mk_talker(conn, id, talker)?;
        }
        Ok(())
    })?;
    chat.id = id;
    Ok(())
}

/// Saves `talker` as a new talker of chat `chat_id` and sets its id. Any
/// messages already in its `msg_ids` are mapped too: at the place they
/// already have in this chat, or at its end.
pub fn mk_talker(
    conn: &rusqlite::Connection,
    chat_id: i64,
    talker: &mut Talker
) -> rusqlite::Result<()> {
    let preset_json = talker.preset.as_ref().and_then(|p| p.to_json());
    let id = new_id();

    atomic(conn, || {
        conn.execute(
            "INSERT INTO rno_talker (
                id,
                chat_id,
                talker_ind,
                name,
                model_preset_id,
                model_preset_json,
                muted,
                hidden,
                deleted
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            rusqlite::params![
                id,
                chat_id,
                talker.talker_ind as i64,
                talker.name,
                talker.preset_selection.id,
                preset_json,
                talker.muted,
                talker.hidden,
                talker.deleted
            ],
        )?;
        for &msg_id in &talker.msg_ids {
            add_msg(conn, chat_id, msg_id, &[id])?;
        }
        Ok(())
    })?;
    talker.id = id;
    Ok(())
}

// --- Which messages each talker sees: rno_msg_map ---
//
// A message has one `pos` in a chat, the same in every talker of that chat,
// so all talkers share Omnis' order. A message shared with another chat
// has its own `pos` there. Order is `pos, msg_id`.

/// The gap renumbering leaves between neighbouring positions: one second.
const POS_GAP: i64 = 1_000_000;

/// Chat `chat_id`'s messages in order: (pos, msg_id).
fn chat_positions(conn: &Connection, chat_id: i64) -> rusqlite::Result<Vec<(i64, i64)>> {
    let mut stmt = conn.prepare(
        "SELECT DISTINCT mm.pos, mm.msg_id
         FROM rno_msg_map mm JOIN rno_talker t ON t.id = mm.talker_id
         WHERE t.chat_id = ?1
         ORDER BY mm.pos, mm.msg_id",
    )?;
    let rows = stmt.query_map([chat_id], |row| Ok((row.get(0)?, row.get(1)?)))?;
    rows.collect()
}

/// `msg_id`'s position in chat `chat_id`, if the chat has it.
fn msg_pos(conn: &Connection, chat_id: i64, msg_id: i64) -> rusqlite::Result<Option<i64>> {
    conn.query_row(
        "SELECT mm.pos
         FROM rno_msg_map mm JOIN rno_talker t ON t.id = mm.talker_id
         WHERE t.chat_id = ?1 AND mm.msg_id = ?2
         LIMIT 1",
        params![chat_id, msg_id],
        |row| row.get(0),
    )
    .optional()
}

/// Gives chat `chat_id`'s messages new positions `POS_GAP` apart, starting
/// at the first one's, in the same order. Nothing refers to `pos`, so this
/// changes nothing but the room between neighbours.
fn renumber_chat(conn: &Connection, chat_id: i64) -> rusqlite::Result<()> {
    let positions = chat_positions(conn, chat_id)?;
    let Some(&(base, _)) = positions.first() else { return Ok(()) };
    atomic(conn, || {
        let mut stmt = conn.prepare(
            "UPDATE rno_msg_map SET pos = ?1
             WHERE msg_id = ?2
               AND talker_id IN (SELECT id FROM rno_talker WHERE chat_id = ?3)",
        )?;
        for (i, &(_, msg_id)) in positions.iter().enumerate() {
            stmt.execute(params![base + i as i64 * POS_GAP, msg_id, chat_id])?;
        }
        Ok(())
    })
}

/// A position in chat `chat_id` right after message `after`, or before the
/// first message if `after` is None, leaving `moving` (a message being
/// moved) out of the count. Takes the midpoint of the two neighbours; when
/// no integer is left between them, renumbers the chat first. After the
/// last message, it's now (in microseconds) or just past the last one.
/// Fails with `QueryReturnedNoRows` if `after` isn't in the chat.
fn pos_after(conn: &Connection, chat_id: i64, after: Option<i64>, moving: Option<i64>) -> rusqlite::Result<i64> {
    let order = |conn: &Connection| -> rusqlite::Result<Vec<(i64, i64)>> {
        Ok(chat_positions(conn, chat_id)?
            .into_iter()
            .filter(|&(_, id)| Some(id) != moving)
            .collect())
    };
    let mut positions = order(conn)?;
    let Some(after) = after else {
        return Ok(match positions.first() {
            Some(&(first, _)) => first - POS_GAP,
            None => now_us(),
        });
    };
    let i = positions
        .iter()
        .position(|&(_, id)| id == after)
        .ok_or(rusqlite::Error::QueryReturnedNoRows)?;
    let Some(&(next, _)) = positions.get(i + 1) else {
        return Ok(now_us().max(positions[i].0 + 1));
    };
    if next - positions[i].0 < 2 {
        renumber_chat(conn, chat_id)?;
        positions = order(conn)?;
    }
    let (lo, hi) = (positions[i].0, positions[i + 1].0);
    Ok(lo + (hi - lo) / 2)
}

/// Maps `msg_id` into the talkers `talker_ids` of chat `chat_id` at `pos`,
/// or at the position it already has in that chat. Talkers that already
/// have it are left as they are.
fn map_msg(conn: &Connection, chat_id: i64, msg_id: i64, talker_ids: &[i64], pos: i64) -> rusqlite::Result<i64> {
    let pos = msg_pos(conn, chat_id, msg_id)?.unwrap_or(pos);
    let mut stmt = conn.prepare(
        "INSERT OR IGNORE INTO rno_msg_map (talker_id, msg_id, pos) VALUES (?1, ?2, ?3)",
    )?;
    for &talker_id in talker_ids {
        stmt.execute(params![talker_id, msg_id, pos])?;
    }
    Ok(pos)
}

/// Adds `msg_id` at the end of chat `chat_id`, for the talkers
/// `talker_ids` (talkers of that chat). A message the chat already has
/// keeps its place. Returns its position.
pub fn add_msg(conn: &Connection, chat_id: i64, msg_id: i64, talker_ids: &[i64]) -> rusqlite::Result<i64> {
    atomic(conn, || {
        let pos = match chat_positions(conn, chat_id)?.last() {
            Some(&(last, _)) => now_us().max(last + 1),
            None => now_us(),
        };
        map_msg(conn, chat_id, msg_id, talker_ids, pos)
    })
}

/// Adds `msg_id` to chat `chat_id` right after message `after`, for the
/// talkers `talker_ids`. Returns its position.
pub fn insert_msg_after(conn: &Connection, chat_id: i64, after: i64, msg_id: i64, talker_ids: &[i64]) -> rusqlite::Result<i64> {
    atomic(conn, || {
        let pos = pos_after(conn, chat_id, Some(after), None)?;
        map_msg(conn, chat_id, msg_id, talker_ids, pos)
    })
}

/// Moves `msg_id` in chat `chat_id` to right after message `after`, or to
/// the top if `after` is None, in every talker of the chat. Its place in
/// other chats doesn't change.
pub fn move_msg(conn: &Connection, chat_id: i64, msg_id: i64, after: Option<i64>) -> rusqlite::Result<()> {
    atomic(conn, || {
        let pos = pos_after(conn, chat_id, after, Some(msg_id))?;
        conn.execute(
            "UPDATE rno_msg_map SET pos = ?1
             WHERE msg_id = ?2
               AND talker_id IN (SELECT id FROM rno_talker WHERE chat_id = ?3)",
            params![pos, msg_id, chat_id],
        )?;
        Ok(())
    })
}

/// Removes `msg_id` from every talker of chat `chat_id`. The message itself
/// is deleted only when no talker anywhere still has it; returns whether it
/// was.
pub fn remove_msg(conn: &Connection, chat_id: i64, msg_id: i64) -> rusqlite::Result<bool> {
    atomic(conn, || {
        conn.execute(
            "DELETE FROM rno_msg_map
             WHERE msg_id = ?1
               AND talker_id IN (SELECT id FROM rno_talker WHERE chat_id = ?2)",
            params![msg_id, chat_id],
        )?;
        let deleted = conn.execute(
            "DELETE FROM rno_msg
             WHERE id = ?1 AND NOT EXISTS (SELECT 1 FROM rno_msg_map WHERE msg_id = ?1)",
            [msg_id],
        )?;
        Ok(deleted == 1)
    })
}

/// The messages talker `talker_id` sees, in order.
pub fn talker_msg_ids(conn: &Connection, talker_id: i64) -> rusqlite::Result<Vec<i64>> {
    let mut stmt = conn.prepare(
        "SELECT msg_id FROM rno_msg_map WHERE talker_id = ?1 ORDER BY pos, msg_id",
    )?;
    let rows = stmt.query_map([talker_id], |row| row.get(0))?;
    rows.collect()
}

/// Reloads every saved talker's `msg_ids` of `chat` from the Folio, after
/// messages were added, moved or removed.
pub fn reload_msg_ids(conn: &Connection, chat: &mut Chat) -> rusqlite::Result<()> {
    for talker in chat.talkers.iter_mut().filter(|t| t.id > 0) {
        talker.msg_ids = talker_msg_ids(conn, talker.id)?;
    }
    Ok(())
}

/// Updates a talker's base model preset selection and its snapshot
pub fn mod_talker_model_preset(
    conn: &Connection,
    id: i64,
    preset_id: i64,
    preset_snapshot: Option<&ModelPreset>
) -> Result<()> {

    // Serialize (or get None)
    let json = preset_snapshot.and_then(|p| p.to_json());

    conn.execute(
        "UPDATE rno_talker
         SET model_preset_id = ?1, model_preset_json = ?2
         WHERE id = ?3",
        params![preset_id, json, id],
    )?;
    Ok(())
}

// only update snapshot - when tweaking parameters in the bottom_panel
pub fn update_talker_model_preset_snapshot(
    conn: &Connection,
    talker_id: i64,
    preset: Option<&ModelPreset>
) -> rusqlite::Result<()> {

    let json = preset.and_then(|p| p.to_json());

    conn.execute(
        "UPDATE rno_talker SET model_preset_json = ?1 WHERE id = ?2",
        rusqlite::params![json, talker_id]
    )?;

    Ok(())
}

// some LLMs produce code blocks where the initial triple tick is
// indented. CommonMark creates squeezed boxes instead of a normal full-sized
// box, which is annoying. This fix removes the indentation of the fences of
// each fenced code block (not of fences inside one). In the database, we store
// verbatim original data not to introduce any unforeseen issues.
// We also use this to safely pad display math ($$) and blockquotes (>)
// with newlines to force proper block rendering in egui_commonmark.
pub fn normalize_code_blocks(markdown: &str) -> String {
    static RE_BQ_UNINDENT: OnceLock<Regex> = OnceLock::new();
    static RE_MATH_UNINDENT: OnceLock<Regex> = OnceLock::new();
    static RE_TABLE_UNINDENT: OnceLock<Regex> = OnceLock::new();
    static RE_TABLE_PRE_PAD: OnceLock<Regex> = OnceLock::new();
    static RE_TABLE_POST_PAD: OnceLock<Regex> = OnceLock::new();

    // NEW: Regexes for native LaTeX delimiters
    static RE_LATEX_DISPLAY: OnceLock<Regex> = OnceLock::new();
    static RE_LATEX_INLINE: OnceLock<Regex> = OnceLock::new();

    static RE_MATH_PAD: OnceLock<Regex> = OnceLock::new();

    // Shield code: inline spans, and the placeholders put back at the end
    static RE_CODE_SPANS: OnceLock<Regex> = OnceLock::new();
    static RE_RESTORE: OnceLock<Regex> = OnceLock::new();

    // 1. Shield fenced code blocks: each one is swapped for a placeholder,
    // so nothing below changes the code. Fences are found as parse_chunks
    // finds them (`fenced_blocks`): a ```` block can hold ``` blocks, and
    // only the outer fences lose their indentation (some LLMs indent them,
    // and CommonMark then draws a squeezed box instead of a full-width one).
    let mut fences = Vec::new();
    let mut step1 = String::with_capacity(markdown.len());
    let mut last_fence_end = 0;
    for block in crate::parsing::fenced_blocks(markdown) {
        step1.push_str(&markdown[last_fence_end..block.start]);
        step1.push_str(&format!("\x00FENCE_{}\x00", fences.len()));
        fences.push(block.unindented(markdown));
        last_fence_end = block.end;
    }
    step1.push_str(&markdown[last_fence_end..]);

    // Then inline code spans the same way, so table and math formatting
    // doesn't modify them either.
    let re_code_spans = RE_CODE_SPANS.get_or_init(|| {
        Regex::new(r"(?s)(`{3}.*?`{3}|`[^`]*`)").unwrap()
    });

    let mut spans = Vec::new();
    let step1_no_code = re_code_spans.replace_all(&step1, |caps: &regex::Captures| {
        spans.push(caps[0].to_string());
        format!("\x00SPAN_{}\x00", spans.len() - 1)
    });

    // 2. Unindent Blockquotes
    let re_bq = RE_BQ_UNINDENT.get_or_init(|| Regex::new(r"(?m)^[ \t]+(>)").unwrap());
    let step2 = re_bq.replace_all(&step1_no_code, "$1");

    // 3. Unindent Display Math
    let re_math_un = RE_MATH_UNINDENT.get_or_init(|| Regex::new(r"(?m)^[ \t]+(\$\$)").unwrap());
    let step3 = re_math_un.replace_all(&step2, "$1");

    // 4. Unindent Tables
    let re_table_un = RE_TABLE_UNINDENT.get_or_init(|| Regex::new(r"(?m)^[ \t]+(\|)").unwrap());
    let step4 = re_table_un.replace_all(&step3, "$1");

    // 5. Ensure an empty line BEFORE tables
    let re_table_pre = RE_TABLE_PRE_PAD.get_or_init(|| {
        Regex::new(r"(?m)^([ \t]*[^|\s][^\n]*)\r?\n(\|)").unwrap()
    });
    let step5 = re_table_pre.replace_all(&step4, "$1\n\n$2");

    // 6. Ensure an empty line AFTER tables
    let re_table_post = RE_TABLE_POST_PAD.get_or_init(|| {
        Regex::new(r"(?m)^(\|.*)\r?\n([^|\r\n].*)").unwrap()
    });
    let step6 = re_table_post.replace_all(&step5, "$1\n\n$2");

    // Converts \[ ... \] to $$ ... $$
    let re_latex_disp = RE_LATEX_DISPLAY.get_or_init(|| Regex::new(r"(?s)\\\[(.*?)\\\]").unwrap());
    let step6_5 = re_latex_disp.replace_all(&step6, |caps: &regex::Captures| {
        // We trim() to safely remove leading/trailing spaces or newlines
        format!("$${}$$", caps[1].trim())
    });

    // Converts \( ... \) to $ ... $
    let re_latex_in = RE_LATEX_INLINE.get_or_init(|| Regex::new(r"(?s)\\\((.*?)\\\)").unwrap());
    let step6_6 = re_latex_in.replace_all(&step6_5, |caps: &regex::Captures| {
        // CRITICAL: .trim() removes spaces so `$ \sqrt{-4} $` becomes `$\sqrt{-4}$`
        // which completely satisfies strict Markdown inline math rules!
        format!("${}$", caps[1].trim())
    });

    // 7. Pad Display Math (Simplified since Code Blocks are safely hidden!)
    let re_math_pad = RE_MATH_PAD.get_or_init(|| {
        Regex::new(r"(\$\$(?s:.*?)\$\$)").unwrap()
    });

    let mut step7 = String::with_capacity(step6_6.len() + 128);
    let mut last_end = 0;

    for caps in re_math_pad.captures_iter(&step6_6) {
        let full_match = caps.get(0).unwrap();

        // Push everything before the matched part
        step7.push_str(&step6_6[last_end..full_match.start()]);

        let math = caps.get(1).unwrap();
        let before_match = &step6_6[..full_match.start()];
        let last_newline = before_match.rfind('\n').map(|i| i + 1).unwrap_or(0);
        let line_start = &before_match[last_newline..];

        // Inside a table row, padding would split the row into paragraphs
        // and break the table: leave the formula where it is.
        if line_start.trim_start().starts_with('|') {
            step7.push_str(full_match.as_str());
            last_end = full_match.end();
            continue;
        }

        let mut prefix = String::new();
        for c in line_start.chars() {
            if c == ' ' || c == '\t' || c == '>' {
                prefix.push(c);
            } else {
                break;
            }
        }

        if !prefix.contains('>') {
            prefix.clear();
        }

        let empty_prefix = prefix.trim_end();
        let m = math.as_str().trim_matches(|c| c == '\n' || c == '\r');

        let next_char = step6_6[full_match.end()..].chars().next();
        let append_prefix = match next_char {
            Some('\n') | Some('\r') | None => "",
            _ => prefix.as_str(),
        };

        let padded = format!("\n{empty_prefix}\n{prefix}{m}\n{empty_prefix}\n{append_prefix}");
        step7.push_str(&padded);

        last_end = full_match.end();
    }

    step7.push_str(&step6_6[last_end..]);

    // 8. Restore the code. Spans first: a stray backtick can make a span
    // swallow a fence's placeholder, never the other way round.
    let re_restore = RE_RESTORE.get_or_init(|| Regex::new(r"\x00(SPAN|FENCE)_(\d+)\x00").unwrap());
    let restore = |text: &str, kind: &str, saved: &[String]| -> String {
        re_restore.replace_all(text, |caps: &regex::Captures| {
            match caps[2].parse::<usize>().ok().and_then(|idx| saved.get(idx)) {
                Some(code) if &caps[1] == kind => code.clone(),
                _ => caps[0].to_string(),
            }
        }).into_owned()
    };
    let with_spans = restore(&step7, "SPAN", &spans);
    restore(&with_spans, "FENCE", &fences)
}

pub fn mk_msg(conn: &rusqlite::Connection, msg: &mut ChatMsg)
            -> rusqlite::Result<()> {
    // 1. Serialize fields
    let preset_json = msg.preset.as_ref().and_then(|p| p.to_json());

    let id = new_id();

    // 2. Insert
    conn.execute(
        "INSERT INTO rno_msg (
            id, role, content, reasoning, name, details, model_preset_json, model_preset_id
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        rusqlite::params![
            id,
            msg.msg_role,
            msg.content,
            msg.reasoning,
            msg.name,
            msg.details,
            preset_json,
            msg.preset_id
        ],
    )?;

    msg.id = id;
    let text = std::mem::take(&mut msg.content);
    msg.set_source(text);

    Ok(())
}

/// Saves a message's fields, all but its role: the only change of role is
/// `convert_cell_to_assistant`.
pub fn mod_msg(conn: &Connection, msg: &ChatMsg) -> Result<()> {
    // 1. Serialize the embedded preset
    let preset_json = msg.preset.as_ref().and_then(|p| p.to_json());

    // 2. Update the row
    conn.execute(
        "UPDATE rno_msg
         SET content = ?1,
             reasoning = ?2,
             name = ?3,
             details = ?4,
             model_preset_json = ?5,
             model_preset_id = ?6
         WHERE id = ?7",
        params![
            msg.content,
            msg.reasoning,
            msg.name,
            msg.details,
            preset_json,
            msg.preset_id,
            msg.id
        ],
    )?;

    Ok(())
}

pub fn mod_msg_content(conn: &Connection, id: i64, content: &str) -> Result<()> {
    conn.execute(
        "UPDATE rno_msg
         SET content = ?2
         WHERE id = ?1",
        params![id, content],
    )?;
    Ok(())
}

pub fn mod_msg_content_reasoning(conn: &Connection, id: i64, content: &str,
        reasoning: &str) -> Result<()> {
    conn.execute(
        "UPDATE rno_msg
         SET content = ?2, reasoning = ?3
         WHERE id = ?1",
        params![id, content, reasoning],
    )?;
    Ok(())
}

/// Turns the note cell `msg_id` into an assistant message in chat
/// `chat_id`, for good: from then on it's part of what models see there.
/// This is the only change of role there is, and nothing ever becomes a
/// cell. If this chat is the note's only user, its role changes in place.
/// Otherwise a new assistant message with the same content takes the
/// note's place in this chat only, and the note stays a note elsewhere.
/// Returns the assistant message's id (`msg_id` itself or the new one), or
/// None if `msg_id` isn't a cell.
pub fn convert_cell_to_assistant(conn: &Connection, chat_id: i64, msg_id: i64) -> rusqlite::Result<Option<i64>> {
    use crate::types::MsgRole;

    atomic(conn, || {
        let role: Option<MsgRole> = conn
            .query_row("SELECT role FROM rno_msg WHERE id = ?1", [msg_id], |row| row.get(0))
            .optional()?;
        if role != Some(MsgRole::Cell) {
            return Ok(None);
        }

        let elsewhere: bool = conn.query_row(
            "SELECT EXISTS (
                 SELECT 1 FROM rno_msg_map mm JOIN rno_talker t ON t.id = mm.talker_id
                 WHERE mm.msg_id = ?1 AND t.chat_id != ?2)",
            params![msg_id, chat_id],
            |row| row.get(0),
        )?;
        if !elsewhere {
            conn.execute(
                "UPDATE rno_msg SET role = ?1 WHERE id = ?2",
                params![MsgRole::Assistant, msg_id],
            )?;
            return Ok(Some(msg_id));
        }

        let copy = new_id();
        conn.execute(
            "INSERT INTO rno_msg (id, content, reasoning, role, name, details,
                 model_preset_id, model_preset_json)
             SELECT ?1, content, reasoning, ?2, name, details,
                 model_preset_id, model_preset_json
             FROM rno_msg WHERE id = ?3",
            params![copy, MsgRole::Assistant, msg_id],
        )?;
        conn.execute(
            "UPDATE rno_msg_map SET msg_id = ?1
             WHERE msg_id = ?2
               AND talker_id IN (SELECT id FROM rno_talker WHERE chat_id = ?3)",
            params![copy, msg_id, chat_id],
        )?;
        Ok(Some(copy))
    })
}

/// Every chat, followed by the chats under it. On each level the pinned ones
/// come first, then the newest.
pub fn fetch_chat_titles(conn: &Connection) -> rusqlite::Result<Vec<DbChat>> {
    let mut stmt = conn.prepare(
        "select id, coalesce(title, ''), parent from rno_chat
        order by pinned desc, ts_created desc, id desc"
    )?;
    let chats = stmt.query_map([], |row| {
        Ok(DbChat { id: row.get(0)?, title: row.get(1)?, parent: row.get(2)?, depth: 0 })
    })?;
    Ok(tree_order(chats.collect::<rusqlite::Result<_>>()?))
}

/// Puts `chats` in tree order and fills in their `depth`.
fn tree_order(chats: Vec<DbChat>) -> Vec<DbChat> {
    let places: HashMap<i64, usize> = chats.iter().enumerate().map(|(i, c)| (c.id, i)).collect();
    let parents: Vec<Option<usize>> =
        chats.iter().map(|c| c.parent.and_then(|id| places.get(&id).copied())).collect();
    // Backwards, because `place` takes the last one first.
    let mut under = vec![Vec::new(); chats.len()];
    let mut top = Vec::new();
    for (i, parent) in parents.iter().enumerate().rev() {
        match parent {
            Some(parent) => under[*parent].push(i),
            None => top.push((i, 0)),
        }
    }

    let mut order = Vec::with_capacity(chats.len());
    let mut placed = vec![false; chats.len()];
    let mut place = |mut next: Vec<(usize, usize)>, placed: &mut Vec<bool>| {
        while let Some((i, depth)) = next.pop() {
            if !std::mem::replace(&mut placed[i], true) {
                order.push((i, depth));
                next.extend(under[i].iter().map(|&child| (child, depth + 1)));
            }
        }
    };
    place(top, &mut placed);
    // `set_chat_parent` refuses circles, but another program may have made
    // one. Start at one of its chats, so that none is missing from the list.
    for mut i in 0..chats.len() {
        if !placed[i] {
            let mut seen = std::collections::HashSet::new();
            while seen.insert(i) {
                i = parents[i].unwrap_or(i);
            }
            place(vec![(i, 0)], &mut placed);
        }
    }

    let mut chats: Vec<_> = chats.into_iter().map(Some).collect();
    order.into_iter()
        .filter_map(|(i, depth)| chats[i].take().map(|chat| DbChat { depth, ..chat }))
        .collect()
}

pub fn fetch_chat(conn: &Connection, chat_id: i64, presets: &ModelPresets)
        -> rusqlite::Result<Chat> {
    // ---------------------------------------------------------
    // 0. Fetch Chat Metadata (Title)
    // ---------------------------------------------------------
    // We do this first so we fail fast if the chat_id doesn't exist.
    let title: String = conn.query_row(
        "SELECT coalesce(title, '') FROM rno_chat WHERE id = ?1",
        [chat_id],
        |row| row.get(0),
    )?;

    // ---------------------------------------------------------
    // 1. Fetch Chat Histories (aka Talkers), each with the messages it
    // sees, in order (rno_msg_map)
    let mut stmt_talker = conn.prepare(
        "SELECT talker_ind, id, model_preset_id, model_preset_json,
                name, muted, hidden, deleted
         FROM rno_talker
         WHERE chat_id = ?1
         ORDER BY talker_ind ASC"
    )?;

    let talker_iter = stmt_talker.query_map([chat_id], |row| {
        let talker_ind: usize = row.get::<_, i64>(0)? as usize;
        let id: i64 = row.get(1)?;
        let msg_ids = talker_msg_ids(conn, id)?;
        let preset_id: i64 = row.get(2)?;
        let preset_json_raw: Option<String> = row.get(3)?;
        let preset_snapshot = ModelPreset::from_json(preset_json_raw.as_ref());
        let name: String = row.get(4)?;
        let muted: bool = row.get(5)?;
        let hidden: bool = row.get(6)?;
        let deleted: bool = row.get(7)?;

    Ok(Talker {
            id,
            talker_ind,
            msg_ids,
            preset_selection: ModelPresetSelection::from_id(preset_id, presets),
            preset: preset_snapshot, // <--- Populated from DB
            name,
            muted,
            hidden,
            deleted
        })
    })?;

    let talkers = talker_iter.collect::<rusqlite::Result<Vec<Talker>>>()?;

    // ---------------------------------------------------------
    // 2. Fetch every message any talker of this chat sees
    // ---------------------------------------------------------
    let mut msg_pool = HashMap::new();

    {
        let mut stmt_msgs = conn.prepare(
            "SELECT id, role, content, name, reasoning, details, model_preset_json,
                    model_preset_id
             FROM rno_msg
             WHERE id IN (SELECT mm.msg_id
                          FROM rno_msg_map mm JOIN rno_talker t ON t.id = mm.talker_id
                          WHERE t.chat_id = ?1)",
        )?;

        let msgs_iter = stmt_msgs.query_map([chat_id], |row| {
            // Load the Preset Snapshot for the message
            let p_json: Option<String> = row.get(6)?;
            let msg_preset = ModelPreset::from_json(p_json.as_ref());

            Ok(ChatMsg {
                id: row.get(0)?,
                msg_role: row.get(1)?,
                content: row.get(2)?,
                name: row.get(3)?,
                reasoning: row.get(4)?,
                details: row.get(5)?,
                preset: msg_preset,
                preset_id: row.get(7)?,
                ..Default::default()
            })
        })?;

        for msg_res in msgs_iter {
            let mut msg = msg_res?;
            // clean up the input immediately:
            let text = std::mem::take(&mut msg.content);
            msg.set_source(text);
            msg_pool.insert(msg.id, msg);
        }
    }

    Ok(Chat {
        id: chat_id,
        title,
        parent: None,
        msg_pool,
        talkers,
        draft_note: String::new(),
        draft_is_rhai: false,
    })

}

pub fn mod_chat_title(conn: &Connection, chat_id: i64,  new_title: &str)
        -> rusqlite::Result<()> {
    let clean_title = new_title.split('\n').next().unwrap_or(new_title).trim();
    conn.execute("update rno_chat set title = ?1 where id = ?2",
        params![clean_title, chat_id])?;
    Ok(())
}

/// Pins or unpins chat `chat_id`: pinned chats come first in the side panel.
pub fn set_chat_pinned(conn: &Connection, chat_id: i64, pinned: bool) -> rusqlite::Result<()> {
    conn.execute("update rno_chat set pinned = ?1 where id = ?2", params![pinned, chat_id])?;
    Ok(())
}

/// Puts chat `chat_id` under `parent`, or at the top level with None.
/// Returns false, and changes nothing, if that would make the chat its own
/// ancestor.
pub fn set_chat_parent(conn: &Connection, chat_id: i64, parent: Option<i64>) -> rusqlite::Result<bool> {
    if let Some(parent) = parent {
        let in_subtree: bool = conn.query_row(
            "WITH RECURSIVE sub(id) AS (
                 SELECT ?1
                 UNION SELECT c.id FROM rno_chat c JOIN sub ON c.parent = sub.id)
             SELECT EXISTS (SELECT 1 FROM sub WHERE id = ?2)",
            params![chat_id, parent],
            |row| row.get(0),
        )?;
        if in_subtree {
            return Ok(false);
        }
    }
    conn.execute("update rno_chat set parent = ?1 where id = ?2", params![parent, chat_id])?;
    Ok(true)
}

/// What deleting a chat does, or did: for `delete_chat`'s report.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DeleteChatReport {
    /// The chat and every chat under it.
    pub chats: Vec<i64>,
    /// Messages only these chats used: deleted with them.
    pub deleted_msgs: Vec<i64>,
    /// Messages other chats still use, with those chats: kept.
    pub kept_msgs: Vec<(i64, Vec<i64>)>,
}

/// The chats in `chat_id`'s subtree, the chat itself included, as a JSON
/// array for `json_each`. An empty array if the chat doesn't exist.
const SUBTREE_SQL: &str =
    "WITH RECURSIVE sub(id) AS (
         SELECT id FROM rno_chat WHERE id = ?1
         UNION SELECT c.id FROM rno_chat c JOIN sub ON c.parent = sub.id)
     SELECT json_group_array(id) FROM (SELECT id FROM sub ORDER BY id)";

/// What `delete_chat(chat_id)` would delete and keep, without deleting
/// anything: for asking first.
pub fn plan_delete_chat(conn: &Connection, chat_id: i64) -> rusqlite::Result<DeleteChatReport> {
    let chats_json: String = conn.query_row(SUBTREE_SQL, [chat_id], |row| row.get(0))?;
    let chats: Vec<i64> = serde_json::from_str(&chats_json)
        .map_err(|e| rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e)))?;

    // Every message these chats use, and the other chats that use it too.
    let mut stmt = conn.prepare(
        "WITH doomed(id) AS (SELECT value FROM json_each(?1)),
              used(msg_id) AS (
                  SELECT DISTINCT mm.msg_id
                  FROM rno_msg_map mm JOIN rno_talker t ON t.id = mm.talker_id
                  WHERE t.chat_id IN (SELECT id FROM doomed))
         SELECT u.msg_id, t.chat_id
         FROM used u
         LEFT JOIN rno_msg_map mm ON mm.msg_id = u.msg_id
         LEFT JOIN rno_talker t ON t.id = mm.talker_id
                               AND t.chat_id NOT IN (SELECT id FROM doomed)
         GROUP BY u.msg_id, t.chat_id
         ORDER BY u.msg_id, t.chat_id",
    )?;
    let rows = stmt.query_map([&chats_json], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Option<i64>>(1)?)))?;

    // message -> the other chats using it (none: it goes)
    let mut others: std::collections::BTreeMap<i64, Vec<i64>> = Default::default();
    for row in rows {
        let (msg_id, other_chat) = row?;
        let entry = others.entry(msg_id).or_default();
        entry.extend(other_chat);
    }

    let mut report = DeleteChatReport { chats, ..Default::default() };
    for (msg_id, chats) in others {
        if chats.is_empty() {
            report.deleted_msgs.push(msg_id);
        } else {
            report.kept_msgs.push((msg_id, chats));
        }
    }
    Ok(report)
}

/// Deletes chat `chat_id` and every chat under it, with their talkers, all
/// or nothing. Their messages are deleted too, except those another chat
/// still uses. Returns what was deleted and kept; a chat that doesn't
/// exist gives an empty report.
pub fn delete_chat(conn: &Connection, chat_id: i64) -> rusqlite::Result<DeleteChatReport> {
    atomic(conn, || {
        let report = plan_delete_chat(conn, chat_id)?;
        let chats = serde_json::to_string(&report.chats).unwrap_or_else(|_| "[]".into());
        let msgs = serde_json::to_string(&report.deleted_msgs).unwrap_or_else(|_| "[]".into());
        // Spelled out rather than left to the foreign keys' cascades, so it
        // doesn't depend on `foreign_keys` being on.
        conn.execute(
            "DELETE FROM rno_msg_map WHERE talker_id IN
                 (SELECT id FROM rno_talker WHERE chat_id IN (SELECT value FROM json_each(?1)))",
            [&chats],
        )?;
        conn.execute(
            "DELETE FROM rno_talker WHERE chat_id IN (SELECT value FROM json_each(?1))",
            [&chats],
        )?;
        conn.execute("DELETE FROM rno_chat WHERE id IN (SELECT value FROM json_each(?1))", [&chats])?;
        conn.execute("DELETE FROM rno_msg WHERE id IN (SELECT value FROM json_each(?1))", [&msgs])?;
        Ok(report)
    })
}

/// The title the Manual preset gets in a new Folio.
pub const MANUAL_PRESET_TITLE: &str = "Manual (no reply)";

/// Makes sure the Folio has a Manual preset (`ChatRouter::Manual`): one
/// that sends nothing anywhere. A talker using it only gets your prompt,
/// for chatting with a model in your browser. With one always there, the
/// presets list is never empty.
pub fn ensure_manual_preset(conn: &Connection) -> rusqlite::Result<()> {
    let has_one: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM rno_model_preset WHERE chat_router = ?1 AND deleted = 0)",
        [&ChatRouter::Manual],
        |row| row.get(0),
    )?;
    if has_one {
        return Ok(());
    }
    // Titles are unique: take the first one free.
    for n in 1.. {
        let title = if n == 1 { MANUAL_PRESET_TITLE.to_string() } else { format!("{} {}", MANUAL_PRESET_TITLE, n) };
        let taken: bool = conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM rno_model_preset WHERE title = ?1)",
            [&title],
            |row| row.get(0),
        )?;
        if !taken {
            let mut preset = ModelPreset {
                title,
                tooltip: "Adds your prompt to the chat and sends it nowhere: for chatting with a model in your browser.".to_string(),
                chat_router: ChatRouter::Manual,
                ..Default::default()
            };
            save_model_preset(conn, &mut preset)?;
            break;
        }
    }
    Ok(())
}

/// Deletes model preset `id`, unless it's the Folio's last Manual preset:
/// that one stays, so the list is never empty. Returns whether it was
/// deleted.
pub fn delete_model_preset(conn: &Connection, id: i64) ->
        rusqlite::Result<bool> {
    let deleted = conn.execute(
        "delete from rno_model_preset where id = ?1
         and not (chat_router = ?2 and not exists (
             select 1 from rno_model_preset
             where chat_router = ?2 and deleted = 0 and id != ?1))",
        params![id, ChatRouter::Manual],
    )?;
    Ok(deleted == 1)
}

// upsert the model preset
pub fn save_model_preset(conn: &Connection, entry: &mut ModelPreset) ->
            rusqlite::Result<i64> {
    let options_json = serde_json::to_string(&entry.options)
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    if entry.id == 0 {
        // 0 means that the preset is brand new, we need to insert it
        let id = new_id();
        conn.execute(
            "INSERT INTO rno_model_preset (id, title, tooltip, chat_router, model, options)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                id,
                entry.title,
                entry.tooltip,
                &entry.chat_router, // CLEANER: Pass directly, ToSql handles the string conversion
                entry.model,
                options_json
            ]
        )?;
        Ok(id)
    } else {
        // the preset is already in the database, we just need to update it
        let changes = conn.execute(
            "UPDATE rno_model_preset
             SET title = ?2,
                 tooltip = ?3,
                 chat_router = ?4,
                 model = ?5,
                 options = ?6,
                 ts_modified = current_timestamp
             WHERE id = ?1",
            params![
                entry.id,
                entry.title,
                entry.tooltip,
                &entry.chat_router, // CLEANER: Pass directly
                entry.model,
                options_json
            ]
        )?;
        if changes == 0 {
            Ok(0) // special result meaning that no update was made
        } else {
            Ok(entry.id)
        }
    }
}

pub fn load_model_presets_vec(conn: &Connection)
        -> rusqlite::Result<Vec<ModelPreset>> {
    let mut stmt = conn.prepare(
        "select id, title, tooltip, chat_router, model, options, deleted
        from rno_model_preset order by title"
    )?;

    let rows = stmt.query_map([], |row| {
        Ok(ModelPreset {
            id: row.get(0)?,
            title: row.get(1)?,
            tooltip: row.get(2)?,
            chat_router: row.get(3)?,
            model: row.get(4)?,
            options: serde_json::from_str(&row.get::<_, String>(5)?)
                    .unwrap_or_default(),
            deleted: row.get(6)?,
            ..Default::default()
        })
    })?;

    let mut results = Vec::new();
    for row in rows {
        results.push(row?);
    }

    Ok(results)
}

/// The `msg` table. `name` lets the v2 migration build it under a temporary
/// name. Roles are stored by their codes (`MsgRole::db_code`). Ids come
/// from `new_id`, as in every table.
pub fn msg_table_sql(name: &str) -> String {
    format!("create table {name} (
        id integer primary key,
        content text not null,
        reasoning text,
        role text not null check(role in ('usr', 'asst', 'sys', 'dev',
            'tool', 'cell')),
        name text,
        details text,
        model_preset_id integer not null default 0,
        model_preset_json text,
        prompt_tokens integer,
        completion_tokens integer,
        cost real,
        ts_created datetime default current_timestamp
    );")
}

/// Keeps a chat's `ts_modified` current on any update that doesn't set it
/// itself (the WHEN clause), so the trigger's own update doesn't loop.
pub const CHAT_TIMESTAMP_TRIGGER: &str =
    "CREATE TRIGGER rno_chat_timestamp_trigger
     AFTER UPDATE ON rno_chat
     FOR EACH ROW
     WHEN NEW.ts_modified IS OLD.ts_modified
     BEGIN
         UPDATE rno_chat SET ts_modified = CURRENT_TIMESTAMP WHERE id = NEW.id;
     END;";

/// The `rno_chat` table: `parent` is null at the top level, and deleting a
/// chat deletes the chats under it. Pinned chats come first in the side
/// panel.
pub const CHAT_TABLE_SQL: &str =
    "create table rno_chat (
        id integer primary key,
        parent integer references rno_chat(id) on delete cascade,
        title text,
        pinned integer not null default 0,
        ts_created datetime default current_timestamp,
        ts_modified datetime default current_timestamp
    );
    create index rno_chat_parent on rno_chat(parent);";

/// The `rno_talker` table: a talker's view of a chat, and its model preset.
/// `rno_msg_map` says which messages it sees.
pub const TALKER_TABLE_SQL: &str =
    "create table rno_talker (
        id integer primary key,
        name text not null default '',
        chat_id integer not null,
        talker_ind integer not null,
        model_preset_id integer not null default 0,
        model_preset_json text,
        muted integer not null default 0,
        hidden integer not null default 0,
        deleted integer not null default 0,
        ts_created datetime default current_timestamp,
        unique(chat_id, talker_ind),
        foreign key (chat_id) references rno_chat(id) on delete cascade
    );";

/// The `rno_model_preset` table.
pub const MODEL_PRESET_TABLE_SQL: &str =
    "create table rno_model_preset (
        id integer primary key,
        title text not null unique,
        tooltip text,
        chat_router text,
        model text,
        options text,
        hidden integer not null default 0,
        deleted integer not null default 0,
        ts_created datetime default current_timestamp,
        ts_modified datetime default current_timestamp
    );";

/// Which messages each talker sees, and where they sit (`pos`, the same in
/// every talker of one chat). A message still mapped can't be deleted: its
/// foreign key has no cascade.
pub const MSG_MAP_TABLE_SQL: &str =
    "create table rno_msg_map (
        talker_id integer not null references rno_talker(id) on delete cascade,
        msg_id    integer not null references rno_msg(id),
        pos       integer not null,
        primary key (talker_id, msg_id)
    );
    create index rno_msg_map_msg on rno_msg_map(msg_id);";

fn create_database_schema(conn: &Connection) -> rusqlite::Result<()> {
    // we keep a history of all the messages in this database for easy access
    conn.execute_batch(&msg_table_sql("rno_msg"))?;
    // chats contain messages, and can sit under another chat (`parent`;
    // null at the top level). Deleting a chat deletes the chats under it.
    conn.execute_batch(CHAT_TABLE_SQL)?;
    conn.execute_batch(CHAT_TIMESTAMP_TRIGGER)?;
    // a talker's view of a chat: its model preset; rno_msg_map says which
    // messages it sees
    conn.execute_batch(TALKER_TABLE_SQL)?;
    conn.execute_batch(MSG_MAP_TABLE_SQL)?;
    // this version is needed to update older tables to newer versions
    conn.execute("create table rno_schema_version (
        id integer primary key check (id = 0),
        name text,
        version int,
        applied_on datetime default current_timestamp
    );", ())?;
    // model presets are for ease of use, to fine-tune settings and keep them handy
    conn.execute_batch(MODEL_PRESET_TABLE_SQL)?;
    // the presets list is never empty: there's always a Manual preset
    ensure_manual_preset(conn)?;

    conn.execute("insert into rno_schema_version (id, name, version)
        values (0, 'inforno_main_db', ?1);",
        (CURRENT_FOLIO_VERSION,))?;
/*
    mk_chat(conn, "Welcome to Inforno!")?;

    let usr_msg_id = mk_msg(conn,
        &t!("how_to_use"),
        "user", None, None, None,
    )?;

    let answer_msg_id = mk_msg(conn,
        &t!("welcome_tour"),
        "assistant", None, None, None,
    )?;

    mod_agent_msgs(conn, 1, &[1, 2])?;
    mod_agent_preset(conn, 2, 1)?;
*/
    Ok(())
}

/// Exports a chat as an executable Notebook in .ron format
pub fn export_notebook_to_ron(conn: &Connection, chat_id: i64, presets: &ModelPresets) -> rusqlite::Result<String> {
    let chat = fetch_chat(conn, chat_id, presets)?;
    let mut cells = Vec::new();

    // Export the linear timeline from Omnis (talker 0)
    if let Some(omnis) = chat.talkers.first() {
        for msg_id in &omnis.msg_ids {
            if let Some(msg) = chat.msg_pool.get(msg_id) {
                cells.push(crate::types::NotebookCellExport {
                    role: msg.msg_role.clone(),
                    content: msg.content.clone(),
                });
            }
        }
    }

    let export = crate::types::NotebookExportV2 {
        version: "2.0".to_string(),
        title: chat.title,
        cells,
    };

    Ok(ron::ser::to_string_pretty(&export, ron::ser::PrettyConfig::default()).unwrap_or_default())
}

/// Exports a chat to a Markdown-formatted string.
pub fn export_chat_to_markdown(conn: &Connection, chat_id: i64, presets: &ModelPresets) -> rusqlite::Result<String> {
    let chat = fetch_chat(conn, chat_id, presets)?;
    let mut md = String::new();
    md.push_str(&format!("# {}\n\n", chat.title));

    if let Some(omnis) = chat.talkers.first() {
        for msg_id in &omnis.msg_ids {
            if let Some(msg) = chat.msg_pool.get(msg_id) {
                let role_label = match msg.msg_role {
                    crate::types::MsgRole::User => "User",
                    crate::types::MsgRole::Assistant => {
                        msg.name.as_deref().unwrap_or("Assistant")
                    },
                    crate::types::MsgRole::System => "System",
                    crate::types::MsgRole::Developer => "Developer",
                    crate::types::MsgRole::Tool => "Tool",
                    crate::types::MsgRole::Cell => "Note",
                };

                md.push_str(&format!("## {}\n\n", role_label));

                if let Some(reasoning) = &msg.reasoning {
                    if !reasoning.is_empty() {
                        md.push_str("<details>\n<summary>Thought Process</summary>\n\n");
                        md.push_str(reasoning);
                        md.push_str("\n\n</details>\n\n");
                    }
                }

                md.push_str(&msg.content);
                md.push_str("\n\n---\n\n");
            }
        }
    }

    Ok(md)
}

#[cfg(test)]
mod tests {
    use std::fmt::Write;

    use super::*;
    use rusqlite::Connection;

    use crate::types::MsgRole;

    // An in-memory Folio with the schema, foreign keys on, as Inforno opens one
    fn setup_db() -> Connection {
        open_scratch_folio().expect("failed to open an in-memory Folio")
    }

    // Prints the talker table, one row per talker, with the messages each
    // sees in order. Ids are microseconds, so they're shown by their place
    // among `msgs` (m0, m1...); talker and chat ids are checked by the test.
    fn print_talker_table(conn: &Connection, msgs: &[i64], buffer: &mut impl Write) {
        let _ = writeln!(buffer, "talker_ind | name            | messages");

        let mut stmt = conn.prepare(
            "SELECT id, talker_ind, name FROM rno_talker ORDER BY chat_id, talker_ind")
            .unwrap();
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?, row.get::<_, String>(2)?))
        }).unwrap();

        for row in rows {
            let (id, talker_ind, name) = row.unwrap();
            let names: Vec<String> = talker_msg_ids(conn, id).unwrap().iter()
                .map(|m| match msgs.iter().position(|x| x == m) {
                    Some(i) => format!("m{}", i),
                    None => format!("?{}", m),
                })
                .collect();
            let _ = writeln!(buffer, "{:<10} | {:<15} | [{}]", talker_ind, name, names.join(", "));
        }
    }

    /// A chat with Omnis and Talker1, saved.
    fn saved_chat(conn: &Connection) -> Chat {
        let mut chat = Chat::default();
        mk_chat(conn, &mut chat).expect("failed to create chat");
        chat
    }

    /// A new message with `role` and `content`, saved but in no chat.
    fn new_msg(conn: &Connection, role: MsgRole, content: &str) -> i64 {
        let mut msg = ChatMsg { msg_role: role, content: content.into(), ..Default::default() };
        mk_msg(conn, &mut msg).unwrap();
        msg.id
    }

    fn all_talkers(chat: &Chat) -> Vec<i64> {
        chat.talkers.iter().map(|t| t.id).collect()
    }

    /// Chat `chat_id`'s messages in order.
    fn order(conn: &Connection, chat_id: i64) -> Vec<i64> {
        chat_positions(conn, chat_id).unwrap().into_iter().map(|(_, id)| id).collect()
    }

    fn msg_exists(conn: &Connection, id: i64) -> bool {
        conn.query_row("SELECT EXISTS (SELECT 1 FROM rno_msg WHERE id = ?1)", [id], |r| r.get(0)).unwrap()
    }

    /// Sets the position of `msg_id` in chat `chat_id` by hand.
    fn force_pos(conn: &Connection, chat_id: i64, msg_id: i64, pos: i64) {
        conn.execute(
            "UPDATE rno_msg_map SET pos = ?1 WHERE msg_id = ?2
             AND talker_id IN (SELECT id FROM rno_talker WHERE chat_id = ?3)",
            params![pos, msg_id, chat_id],
        ).unwrap();
    }

    #[test]
    fn test_talkers() {
        let conn = setup_db();

        // A new chat gets Omnis (hidden, holds every message) and Talker1
        let mut chat = saved_chat(&conn);
        let (omnis, talker1) = (chat.talkers[0].id, chat.talkers[1].id);
        assert!(chat.id > 1_000_000_000_000_000, "ids are Unix microseconds");
        assert!(chat.id < omnis && omnis < talker1, "ids increase");

        // As submit_prompt does: a user message for everyone, then each
        // talker's reply for Omnis and that talker.
        let usr = new_msg(&conn, MsgRole::User, "u");
        add_msg(&conn, chat.id, usr, &all_talkers(&chat)).unwrap();
        let reply = new_msg(&conn, MsgRole::Assistant, "a");
        add_msg(&conn, chat.id, reply, &[omnis, talker1]).unwrap();

        // A talker added later sees only what comes after it.
        chat.add_talker_try_sync(&conn).unwrap();
        let note = new_msg(&conn, MsgRole::Cell, "n");
        add_msg(&conn, chat.id, note, &all_talkers(&chat)).unwrap();

        let mut output = String::new();
        print_talker_table(&conn, &[usr, reply, note], &mut output);
        let expected = "\
talker_ind | name            | messages
0          | Omnis           | [m0, m1, m2]
1          | Talker1         | [m0, m1, m2]
2          | Talker2         | [m2]
";
        assert_eq!(output, expected);

        // fetch_chat reads the same lists back, and every message in them.
        let fetched = fetch_chat(&conn, chat.id, &ModelPresets::default()).unwrap();
        assert_eq!(fetched.talkers[0].msg_ids, vec![usr, reply, note]);
        assert_eq!(fetched.talkers[2].msg_ids, vec![note]);
        assert_eq!(fetched.msg_pool.len(), 3);
    }

    #[test]
    fn ids_increase_within_a_microsecond_and_when_the_clock_steps_back() {
        let ids: Vec<i64> = (0..10_000).map(|_| new_id()).collect();
        assert!(ids.windows(2).all(|w| w[0] < w[1]));

        // A Folio made on a machine whose clock is ahead: ids continue
        // above its largest one.
        let conn = setup_db();
        let ahead = now_us() + 3_600_000_000;
        conn.execute("UPDATE rno_model_preset SET id = ?1", [ahead]).unwrap();
        seed_ids(&conn).unwrap();
        assert!(new_id() > ahead);
    }

    #[test]
    fn an_id_too_large_for_json_is_refused_and_never_raises_new_ones() {
        for table in ["rno_msg", "rno_chat", "rno_talker", "rno_model_preset"] {
            for (id, fits) in [(MAX_ID, true), (MAX_ID + 1, false), (i64::MAX, false), (-MAX_ID, true), (-MAX_ID - 1, false)] {
                let conn = setup_db();
                let chat = saved_chat(&conn);
                new_msg(&conn, MsgRole::User, "a");
                assert!(chat.id > 0);
                conn.execute_batch("PRAGMA foreign_keys = OFF").unwrap();
                conn.execute(&format!("UPDATE {table} SET id = ?1 WHERE id = (SELECT max(id) FROM {table})"), [id]).unwrap();
                match prepare_folio(&conn) {
                    Ok(()) => assert!(fits, "{table} {id}"),
                    Err(e) => assert!(!fits && matches!(e, MyError::FolioIds), "{table} {id}: {e}"),
                }
                assert!(new_id() < LAST_TIME, "{table} {id}");
            }
        }
    }

    #[test]
    fn inserting_between_equal_positions_renumbers() {
        let conn = setup_db();
        let chat = saved_chat(&conn);
        let (a, b, c) = (new_msg(&conn, MsgRole::User, "a"), new_msg(&conn, MsgRole::User, "b"), new_msg(&conn, MsgRole::Cell, "c"));
        add_msg(&conn, chat.id, a, &all_talkers(&chat)).unwrap();
        add_msg(&conn, chat.id, b, &all_talkers(&chat)).unwrap();
        // Equal positions: order falls back to the id, and nothing fits between.
        force_pos(&conn, chat.id, a, 5_000);
        force_pos(&conn, chat.id, b, 5_000);
        assert_eq!(order(&conn, chat.id), vec![a, b]);

        insert_msg_after(&conn, chat.id, a, c, &all_talkers(&chat)).unwrap();
        assert_eq!(order(&conn, chat.id), vec![a, c, b]);
        let positions: Vec<i64> = chat_positions(&conn, chat.id).unwrap().iter().map(|p| p.0).collect();
        assert!(positions.windows(2).all(|w| w[1] - w[0] >= POS_GAP / 2), "wide gaps: {positions:?}");
        // Every talker of the chat has it, at the same place.
        for talker in &chat.talkers {
            assert_eq!(talker_msg_ids(&conn, talker.id).unwrap(), vec![a, c, b]);
        }
    }

    #[test]
    fn inserting_between_adjacent_positions_renumbers() {
        let conn = setup_db();
        let chat = saved_chat(&conn);
        let (a, b, c) = (new_msg(&conn, MsgRole::User, "a"), new_msg(&conn, MsgRole::User, "b"), new_msg(&conn, MsgRole::Cell, "c"));
        add_msg(&conn, chat.id, a, &all_talkers(&chat)).unwrap();
        add_msg(&conn, chat.id, b, &all_talkers(&chat)).unwrap();
        force_pos(&conn, chat.id, a, 5_000);
        force_pos(&conn, chat.id, b, 5_001);

        insert_msg_after(&conn, chat.id, a, c, &all_talkers(&chat)).unwrap();
        assert_eq!(order(&conn, chat.id), vec![a, c, b]);

        // With room left, it's the midpoint, and nothing else moves.
        let d = new_msg(&conn, MsgRole::Cell, "d");
        let before = chat_positions(&conn, chat.id).unwrap();
        let pos = insert_msg_after(&conn, chat.id, a, d, &all_talkers(&chat)).unwrap();
        assert_eq!(pos, before[0].0 + (before[1].0 - before[0].0) / 2);
        assert_eq!(order(&conn, chat.id), vec![a, d, c, b]);
    }

    #[test]
    fn moving_a_message() {
        let conn = setup_db();
        let chat = saved_chat(&conn);
        let ids: Vec<i64> = ["a", "b", "c"].iter().map(|s| new_msg(&conn, MsgRole::User, s)).collect();
        for &id in &ids {
            add_msg(&conn, chat.id, id, &all_talkers(&chat)).unwrap();
        }
        let (a, b, c) = (ids[0], ids[1], ids[2]);

        move_msg(&conn, chat.id, c, None).unwrap();
        assert_eq!(order(&conn, chat.id), vec![c, a, b]);
        move_msg(&conn, chat.id, c, Some(b)).unwrap();
        assert_eq!(order(&conn, chat.id), vec![a, b, c]);
        move_msg(&conn, chat.id, a, Some(b)).unwrap();
        assert_eq!(order(&conn, chat.id), vec![b, a, c]);
        // Next to its own neighbours: no change.
        move_msg(&conn, chat.id, a, Some(b)).unwrap();
        assert_eq!(order(&conn, chat.id), vec![b, a, c]);
        // After a message the chat doesn't have: refused.
        assert!(move_msg(&conn, chat.id, a, Some(-5)).is_err());
        assert_eq!(order(&conn, chat.id), vec![b, a, c]);
    }

    #[test]
    fn a_shared_message_has_its_own_place_in_each_chat() {
        let conn = setup_db();
        let (one, two) = (saved_chat(&conn), saved_chat(&conn));
        let (sys, x, y) = (new_msg(&conn, MsgRole::System, "agent"), new_msg(&conn, MsgRole::User, "x"), new_msg(&conn, MsgRole::User, "y"));
        add_msg(&conn, one.id, sys, &all_talkers(&one)).unwrap();
        add_msg(&conn, one.id, x, &all_talkers(&one)).unwrap();
        add_msg(&conn, two.id, y, &all_talkers(&two)).unwrap();
        add_msg(&conn, two.id, sys, &all_talkers(&two)).unwrap();
        move_msg(&conn, two.id, sys, None).unwrap();

        assert_eq!(order(&conn, one.id), vec![sys, x]);
        assert_eq!(order(&conn, two.id), vec![sys, y]);
        move_msg(&conn, one.id, sys, Some(x)).unwrap();
        assert_eq!(order(&conn, one.id), vec![x, sys]);
        assert_eq!(order(&conn, two.id), vec![sys, y], "the other chat doesn't change");
    }

    #[test]
    fn deleting_a_shared_and_an_unshared_message() {
        let conn = setup_db();
        let (one, two) = (saved_chat(&conn), saved_chat(&conn));
        let (shared, own) = (new_msg(&conn, MsgRole::System, "shared"), new_msg(&conn, MsgRole::User, "own"));
        add_msg(&conn, one.id, shared, &all_talkers(&one)).unwrap();
        add_msg(&conn, one.id, own, &all_talkers(&one)).unwrap();
        add_msg(&conn, two.id, shared, &all_talkers(&two)).unwrap();

        // Shared: gone from this chat, kept for the other.
        assert!(!remove_msg(&conn, one.id, shared).unwrap());
        assert!(msg_exists(&conn, shared));
        assert_eq!(order(&conn, one.id), vec![own]);
        assert_eq!(order(&conn, two.id), vec![shared]);

        // Unshared: the message goes too.
        assert!(remove_msg(&conn, one.id, own).unwrap());
        assert!(!msg_exists(&conn, own));

        // The last chat to drop the shared one deletes it.
        assert!(remove_msg(&conn, two.id, shared).unwrap());
        assert!(!msg_exists(&conn, shared));

        // A message still mapped can't be deleted by mistake.
        let mapped = new_msg(&conn, MsgRole::User, "mapped");
        add_msg(&conn, one.id, mapped, &all_talkers(&one)).unwrap();
        assert!(conn.execute("DELETE FROM rno_msg WHERE id = ?1", [mapped]).is_err());
    }

    #[test]
    fn converting_an_unshared_note() {
        let conn = setup_db();
        let chat = saved_chat(&conn);
        let (u, note) = (new_msg(&conn, MsgRole::User, "u"), new_msg(&conn, MsgRole::Cell, "answer"));
        add_msg(&conn, chat.id, u, &all_talkers(&chat)).unwrap();
        add_msg(&conn, chat.id, note, &all_talkers(&chat)).unwrap();

        assert_eq!(convert_cell_to_assistant(&conn, chat.id, note).unwrap(), Some(note));
        let role: MsgRole = conn.query_row("SELECT role FROM rno_msg WHERE id = ?1", [note], |r| r.get(0)).unwrap();
        assert!(role == MsgRole::Assistant);
        assert_eq!(order(&conn, chat.id), vec![u, note]);
        // Not a cell any more: nothing to convert.
        assert_eq!(convert_cell_to_assistant(&conn, chat.id, note).unwrap(), None);
        assert_eq!(convert_cell_to_assistant(&conn, chat.id, u).unwrap(), None);
    }

    #[test]
    fn converting_a_shared_note() {
        let conn = setup_db();
        let (one, two) = (saved_chat(&conn), saved_chat(&conn));
        let (u, note) = (new_msg(&conn, MsgRole::User, "u"), new_msg(&conn, MsgRole::Cell, "answer"));
        add_msg(&conn, one.id, note, &all_talkers(&one)).unwrap();
        add_msg(&conn, one.id, u, &all_talkers(&one)).unwrap();
        move_msg(&conn, one.id, u, None).unwrap();
        add_msg(&conn, two.id, note, &all_talkers(&two)).unwrap();

        let copy = convert_cell_to_assistant(&conn, one.id, note).unwrap().unwrap();
        assert_ne!(copy, note);
        // This chat has the assistant message in the note's place...
        assert_eq!(order(&conn, one.id), vec![u, copy]);
        let (role, content): (MsgRole, String) = conn
            .query_row("SELECT role, content FROM rno_msg WHERE id = ?1", [copy], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap();
        assert!(role == MsgRole::Assistant);
        assert_eq!(content, "answer");
        // ...and the other one still has the note.
        assert_eq!(order(&conn, two.id), vec![note]);
        let role: MsgRole = conn.query_row("SELECT role FROM rno_msg WHERE id = ?1", [note], |r| r.get(0)).unwrap();
        assert!(role == MsgRole::Cell);
    }

    #[test]
    fn deleting_a_chat_deletes_its_subtree_and_reports() {
        let conn = setup_db();
        let (root, child, grandchild, other) = (saved_chat(&conn), saved_chat(&conn), saved_chat(&conn), saved_chat(&conn));
        assert!(set_chat_parent(&conn, child.id, Some(root.id)).unwrap());
        assert!(set_chat_parent(&conn, grandchild.id, Some(child.id)).unwrap());

        let (r, c, g, shared, kept_elsewhere) = (
            new_msg(&conn, MsgRole::User, "r"), new_msg(&conn, MsgRole::User, "c"),
            new_msg(&conn, MsgRole::User, "g"), new_msg(&conn, MsgRole::System, "s"),
            new_msg(&conn, MsgRole::User, "o"),
        );
        add_msg(&conn, root.id, r, &all_talkers(&root)).unwrap();
        add_msg(&conn, root.id, shared, &all_talkers(&root)).unwrap();
        add_msg(&conn, child.id, c, &all_talkers(&child)).unwrap();
        add_msg(&conn, child.id, shared, &all_talkers(&child)).unwrap();
        add_msg(&conn, grandchild.id, g, &all_talkers(&grandchild)).unwrap();
        add_msg(&conn, other.id, shared, &all_talkers(&other)).unwrap();
        add_msg(&conn, other.id, kept_elsewhere, &all_talkers(&other)).unwrap();

        let plan = plan_delete_chat(&conn, root.id).unwrap();
        let mut deleted = vec![r, c, g];
        deleted.sort();
        let mut chats = vec![root.id, child.id, grandchild.id];
        chats.sort();
        let expected = DeleteChatReport { chats, deleted_msgs: deleted.clone(), kept_msgs: vec![(shared, vec![other.id])] };
        assert_eq!(plan, expected);
        assert!(msg_exists(&conn, r), "planning deletes nothing");

        assert_eq!(delete_chat(&conn, root.id).unwrap(), expected);
        for id in deleted {
            assert!(!msg_exists(&conn, id));
        }
        assert!(msg_exists(&conn, shared) && msg_exists(&conn, kept_elsewhere));
        let chats_left: i64 = conn.query_row("SELECT count(*) FROM rno_chat", [], |r| r.get(0)).unwrap();
        assert_eq!(chats_left, 1);
        let talkers_left: i64 = conn.query_row("SELECT count(*) FROM rno_talker", [], |r| r.get(0)).unwrap();
        assert_eq!(talkers_left, 2);
        assert_eq!(order(&conn, other.id), vec![shared, kept_elsewhere]);

        // A chat that isn't there: nothing to report.
        assert_eq!(delete_chat(&conn, root.id).unwrap(), DeleteChatReport::default());
    }

    #[test]
    fn a_chat_cant_become_its_own_ancestor() {
        let conn = setup_db();
        let (a, b, c) = (saved_chat(&conn), saved_chat(&conn), saved_chat(&conn));
        assert!(set_chat_parent(&conn, b.id, Some(a.id)).unwrap());
        assert!(set_chat_parent(&conn, c.id, Some(b.id)).unwrap());
        assert!(!set_chat_parent(&conn, a.id, Some(c.id)).unwrap());
        assert!(!set_chat_parent(&conn, a.id, Some(a.id)).unwrap());
        assert!(set_chat_parent(&conn, c.id, None).unwrap());
        assert!(set_chat_parent(&conn, a.id, Some(c.id)).unwrap());
        assert_eq!(tree(&conn), vec![(c.id, 0), (a.id, 1), (b.id, 2)]);
    }

    fn tree(conn: &Connection) -> Vec<(i64, usize)> {
        fetch_chat_titles(conn).unwrap().iter().map(|c| (c.id, c.depth)).collect()
    }

    #[test]
    fn chats_are_listed_as_a_tree() {
        let conn = setup_db();
        let ids: Vec<i64> = (0..7).map(|_| saved_chat(&conn).id).collect();
        let put = |chat: usize, parent: usize| assert!(set_chat_parent(&conn, ids[chat], Some(ids[parent])).unwrap());
        (put(1, 0), put(2, 0), put(3, 1), put(4, 1), put(6, 5));
        // The newest first, on every level.
        let expected = [(5, 0), (6, 1), (0, 0), (2, 1), (1, 1), (4, 2), (3, 2)];
        assert_eq!(tree(&conn), expected.map(|(i, depth)| (ids[i], depth)));
        // Pinned ones come before that, also among the chats under another.
        set_chat_pinned(&conn, ids[0], true).unwrap();
        set_chat_pinned(&conn, ids[3], true).unwrap();
        let expected = [(0, 0), (2, 1), (1, 1), (3, 2), (4, 2), (5, 0), (6, 1)];
        assert_eq!(tree(&conn), expected.map(|(i, depth)| (ids[i], depth)));

        // A new chat goes under its parent, or to the top if that is gone.
        let mut under = Chat { parent: Some(ids[6]), ..Chat::default() };
        mk_chat(&conn, &mut under).unwrap();
        assert!(tree(&conn).contains(&(under.id, 2)));
        let mut orphan = Chat { parent: Some(1), ..Chat::default() };
        mk_chat(&conn, &mut orphan).unwrap();
        assert!(tree(&conn).contains(&(orphan.id, 0)));

        // What another program can leave behind: no title, a parent that isn't
        // there, and a circle with a chat under it.
        conn.execute_batch("PRAGMA foreign_keys = OFF").unwrap();
        let set = |sql: &str, chat: i64| conn.execute(sql, [chat]).unwrap();
        set("UPDATE rno_chat SET title = NULL WHERE id = ?1", ids[2]);
        set("UPDATE rno_chat SET parent = 1 WHERE id = ?1", ids[5]);
        conn.execute("UPDATE rno_chat SET parent = ?1 WHERE id = ?2", [ids[3], ids[0]]).unwrap();
        let listed = tree(&conn);
        assert_eq!(listed.len(), 9);
        assert!(listed.contains(&(ids[5], 0)));
        let start = listed.iter().position(|(id, _)| [ids[0], ids[1], ids[3]].contains(id)).unwrap();
        assert_eq!(listed[start].1, 0, "a circle starts at one of its own chats");
        assert_eq!(delete_chat(&conn, listed[start].0).unwrap().chats.len(), 5);
        assert_eq!(fetch_chat(&conn, ids[5], &ModelPresets::default()).unwrap().title, "Unnamed Chat");
    }

    #[test]
    fn a_large_tree_is_listed_quickly() {
        let conn = setup_db();
        let tx = conn.unchecked_transaction().unwrap();
        // Half of it in one chain, which must not exhaust the stack either.
        for id in 1..=20_000i64 {
            let parent = if id <= 10_000 { (id > 1).then_some(id - 1) } else { Some(id - 10_000) };
            tx.execute("INSERT INTO rno_chat (id, parent, title) VALUES (?1, ?2, 'x')", params![id, parent]).unwrap();
        }
        tx.commit().unwrap();
        let start = std::time::Instant::now();
        let listed = tree(&conn);
        assert!(start.elapsed().as_millis() < 500, "{:?}", start.elapsed());
        assert_eq!((listed.len(), listed[0]), (20_000, (1, 0)));
        assert_eq!(listed.iter().map(|c| c.1).max(), Some(10_000));
    }

    #[test]
    fn there_is_always_a_manual_preset() {
        let conn = setup_db();
        let presets = load_model_presets_vec(&conn).unwrap();
        assert_eq!(presets.len(), 1);
        assert_eq!(presets[0].chat_router, ChatRouter::Manual);
        assert_eq!(presets[0].title, MANUAL_PRESET_TITLE);
        let manual = presets[0].id;

        // The last Manual preset stays...
        assert!(!delete_model_preset(&conn, manual).unwrap());
        // ...unless there's another one.
        let mut second = ModelPreset { title: "Browser chat".into(), chat_router: ChatRouter::Manual, ..Default::default() };
        let second_id = save_model_preset(&conn, &mut second).unwrap();
        assert!(delete_model_preset(&conn, manual).unwrap());
        assert!(!delete_model_preset(&conn, second_id).unwrap());
        // Any other preset can go.
        let mut ollama = ModelPreset { title: "local".into(), ..Default::default() };
        let ollama_id = save_model_preset(&conn, &mut ollama).unwrap();
        assert!(delete_model_preset(&conn, ollama_id).unwrap());
    }

    #[test]
    fn clear_folio_keeps_the_users_tables() {
        let conn = setup_db();
        let mut chat = crate::types::Chat::default();
        mk_chat(&conn, &mut chat).unwrap();
        conn.execute_batch("
            create table my_notes (
                id integer primary key,
                chat_id integer references rno_chat(id),
                note text
            );
            create table rnox (id integer);
        ").unwrap();
        conn.execute("insert into my_notes (chat_id, note) values (?1, 'mine')", [chat.id]).unwrap();

        reset_folio_db(&conn).unwrap();

        let chats: i64 = conn.query_row("select count(*) from rno_chat", [], |r| r.get(0)).unwrap();
        assert_eq!(chats, 0);
        let note: String = conn.query_row("select note from my_notes", [], |r| r.get(0)).unwrap();
        assert_eq!(note, "mine");
        assert!(table_exists(&conn, "rnox").unwrap());
        assert_eq!(schema_version(&conn).unwrap(), Some(CURRENT_FOLIO_VERSION));
    }

    #[test]
    fn a_users_schema_version_table_is_not_an_old_folio() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("
            create table schema_version (v integer);
            insert into schema_version values (7);
        ").unwrap();
        assert_eq!(legacy_schema_version(&conn).unwrap(), None);
        assert_eq!(schema_version(&conn).unwrap(), None);

        create_database_schema(&conn).unwrap();
        assert_eq!(schema_version(&conn).unwrap(), Some(CURRENT_FOLIO_VERSION));
    }

    #[test]
    fn a_message_keeps_its_text_as_written() {
        let conn = setup_db();
        let chat = saved_chat(&conn);
        let written = "text\n| a | b |\n|---|---|\n| 1 | 2 |\nafter \\(x\\)";
        let mut msg = ChatMsg { msg_role: MsgRole::Cell, content: written.into(), ..Default::default() };
        mk_msg(&conn, &mut msg).unwrap();
        add_msg(&conn, chat.id, msg.id, &all_talkers(&chat)).unwrap();

        let loaded = fetch_chat(&conn, chat.id, &ModelPresets::default()).unwrap();
        for msg in [&msg, &loaded.msg_pool[&msg.id]] {
            assert_eq!(msg.content, normalize_code_blocks(written));
            assert_ne!(msg.content, written);
            assert_eq!(msg.source(), written);
        }
    }

    #[test]
    fn normalizing_leaves_nested_fences_alone() {
        // The outer fences lose their indentation; the code inside, its
        // fences, table and math included, is left as it is.
        let md = "Intro\n  ````md\n| a | b |\n|---|---|\n$$x$$\n  ```rust\n  let x = 1;\n  ```\n  ````\n| c |\n|---|\nafter";
        assert_eq!(
            normalize_code_blocks(md),
            "Intro\n````md\n| a | b |\n|---|---|\n$$x$$\n  ```rust\n  let x = 1;\n  ```\n````\n\n| c |\n|---|\n\nafter"
        );
    }

    #[test]
    fn normalizing_restores_a_fence_inside_a_stray_span() {
        // The stray backticks pair up around the block's placeholder.
        let md = "a ` b\n```\ncode\n```\nc ` d";
        assert_eq!(normalize_code_blocks(md), md);
    }

}
