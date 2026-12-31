//! Converting a Folio in an older format to the current version 3:
//! - a version 2 Folio (tables `agent` and `preset`, long role names),
//! - one a development build of version 3 wrote without the `rno_` prefix,
//! - one a development build of version 3 wrote with the prefix, but with
//!   each talker's messages still in `msg_ids` instead of `rno_msg_map`.
//!
//! All three go the same way: v2 tables to v3 ones, the `rno_` prefix, then
//! `lists_to_msg_map` (microsecond ids everywhere, `rno_msg_map`, the new
//! chat columns), each step starting where the Folio's format stands.
//!
//! The original is never written to. It's copied with `VACUUM INTO`, the
//! copy is converted in one transaction, and only then is the original
//! renamed to a backup next to it (`<name>.sandbox-v2.bak` for a Folio from
//! before the prefix, `<name>.dev-v3.bak` for an outdated version 3) and the
//! copy put in its place.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use inforno_folio::names;
use rusqlite::{Connection, OpenFlags, params};

use crate::common::MyError;
use super::{
    ensure_manual_preset, folio_path_for, folios_dir, home_folio_file, is_outdated_v3,
    legacy_schema_version, msg_table_sql, schema_version, CHAT_TABLE_SQL, CHAT_TIMESTAMP_TRIGGER,
    CURRENT_FOLIO_VERSION, LAST_TIME, MODEL_PRESET_TABLE_SQL, MSG_MAP_TABLE_SQL, TALKER_TABLE_SQL,
};

/// Each v2 role string and its v3 code. In v2, `developer` only ever meant
/// a note cell, so it becomes `cell`, not `dev`.
const ROLE_CODES: &[(&str, &str)] = &[
    ("user", "usr"),
    ("assistant", "asst"),
    ("system", "sys"),
    ("developer", "cell"),
    ("tool", "tool"),
];

fn failed(why: impl Into<String>) -> MyError {
    MyError::FolioConvert(why.into())
}

fn canonical(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Whether `a` and `b` name the same file. Compares the directories
/// canonically, so it works for a file that doesn't exist (any more).
pub fn same_file(a: &Path, b: &Path) -> bool {
    a == b
        || (a.file_name() == b.file_name()
            && match (a.parent(), b.parent()) {
                (Some(x), Some(y)) => canonical(x) == canonical(y),
                _ => false,
            })
}

/// `path` with `suffix` added to its file name: `x.rno` → `x.rno-wal`.
fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

/// Where "Move into folios" puts a converted Folio: `<stem>.rno` in the
/// folios directory, or `<stem>_2.rno`, `<stem>_3.rno`... if that's taken.
/// A project's `.inforno/info.rno` is named after the project directory.
/// None when the Folio stays where it is: it's already in the folios
/// directory, or it's the Home Folio, which Inforno opens from its fixed
/// place.
pub fn conversion_destination(src: &Path) -> Option<PathBuf> {
    let dir = folios_dir()?;
    let parent = src.parent()?;
    if canonical(parent) == canonical(&dir)
        || home_folio_file().is_some_and(|home| same_file(&home, src))
    {
        return None;
    }

    let is_project_folio = src.file_name().is_some_and(|n| n == "info.rno")
        && parent.file_name().is_some_and(|n| n == ".inforno");
    let stem = if is_project_folio {
        parent.parent().and_then(|p| p.file_name()).map(|n| names::file_name(&n.to_string_lossy()))
    } else {
        src.file_stem().and_then(|s| s.to_str()).map(str::to_owned)
    }
    .filter(|s| folio_path_for(s).is_ok())
    .unwrap_or_else(|| "folio".into());

    let name = names::free_name(&stem, |name| folio_path_for(name).is_ok_and(|path| path.exists()));
    folio_path_for(&name).ok()
}

/// The older format a Folio is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OldFormat {
    /// From before the `rno_` prefix: version 2, or a development build's 3.
    Legacy(i32),
    /// A development build's version 3 with the prefix, from before
    /// `rno_msg_map`.
    OutdatedV3,
}

impl OldFormat {
    /// What its backup's name says it was.
    fn backup_tag(self) -> &'static str {
        match self {
            OldFormat::Legacy(_) => "sandbox-v2",
            OldFormat::OutdatedV3 => "dev-v3",
        }
    }
}

/// The older format the Folio `conn` is in, or None if it's in none this
/// version converts (the current one included).
pub(crate) fn old_format(conn: &Connection) -> rusqlite::Result<Option<OldFormat>> {
    if let Some(version) = schema_version(conn)? {
        let outdated = version == CURRENT_FOLIO_VERSION && is_outdated_v3(conn)?;
        return Ok(outdated.then_some(OldFormat::OutdatedV3));
    }
    Ok(match legacy_schema_version(conn)? {
        Some(version @ (2 | 3)) => Some(OldFormat::Legacy(version)),
        _ => None,
    })
}

/// Where the original is kept once its conversion succeeds: next to it, as
/// `<name>.<tag>.bak`, or `<name>.<tag>-2.bak`... if that's taken.
fn tagged_backup_path(src: &Path, tag: &str) -> PathBuf {
    let name = src
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "folio.rno".to_string());
    (1u32..)
        .map(|n| {
            if n == 1 {
                format!("{}.{}.bak", name, tag)
            } else {
                format!("{}.{}-{}.bak", name, tag, n)
            }
        })
        .map(|file| src.with_file_name(file))
        .find(|p| !p.exists())
        .expect("some backup name is free")
}

/// Where the original of a Folio in `format` is kept once its conversion
/// succeeds.
pub fn backup_path(src: &Path, format: OldFormat) -> PathBuf {
    tagged_backup_path(src, format.backup_tag())
}

/// Where the original of a Folio from before the `rno_` prefix is kept:
/// `<name>.sandbox-v2.bak`, or `<name>.sandbox-v2-2.bak`... if that's taken.
pub fn legacy_backup_path(src: &Path) -> PathBuf {
    tagged_backup_path(src, OldFormat::Legacy(2).backup_tag())
}

/// What a conversion found and did beyond converting, by the Folio's old
/// ids, so you can look things up in the backup.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ConversionReport {
    /// List entries whose message doesn't exist: (chat, talker index,
    /// message). Dropped.
    pub dangling: Vec<(i64, i64, i64)>,
    /// Messages no talker listed, left behind by deleting chats. Deleted;
    /// the backup still has them.
    pub orphans_deleted: Vec<i64>,
    /// Talkers whose chat doesn't exist. Deleted.
    pub talkers_without_chat: Vec<i64>,
    /// Messages a talker listed but its chat's Omnis didn't: (chat,
    /// message). Added to Omnis, at the end of the chat.
    pub added_to_omnis: Vec<(i64, i64)>,
}

/// A finished conversion.
#[derive(Clone, Debug)]
pub struct ConvertedFolio {
    /// Where the original was kept.
    pub backup: PathBuf,
    /// The format it was in.
    pub format: OldFormat,
    pub report: ConversionReport,
}

/// Converts the older-format Folio `src` and puts the result at `dest`, which
/// may be `src` itself to convert it where it is. On any failure the
/// original stays as it was.
pub fn convert_folio(src: &Path, dest: &Path) -> Result<ConvertedFolio, MyError> {
    if !same_file(src, dest) && dest.exists() {
        return Err(failed(format!("{} already exists", dest.display())));
    }
    // A journal or WAL file means the Folio wasn't closed cleanly, and
    // SQLite would apply it to whatever file ends up at that path.
    for side in ["-journal", "-wal"] {
        let side_file = with_suffix(src, side);
        if side_file.exists() {
            return Err(failed(format!(
                "{} exists, so the Folio wasn't closed cleanly. Open it once with the \
                 sqlite3 tool (or the previous Inforno) so SQLite can recover it, then convert it.",
                side_file.display()
            )));
        }
    }

    if let Some(dir) = dest.parent() {
        fs::create_dir_all(dir).map_err(|_| MyError::FolioDir)?;
    }
    let tmp = with_suffix(dest, ".converting");
    let _ = fs::remove_file(&tmp); // left over from an interrupted conversion

    let (format, report) = match copy_and_migrate(src, &tmp) {
        Ok(done) => done,
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
    };

    let backup = backup_path(src, format);
    if let Err(e) = fs::rename(src, &backup) {
        let _ = fs::remove_file(&tmp);
        return Err(failed(format!(
            "couldn't move {} to {}: {}", src.display(), backup.display(), e
        )));
    }
    if let Err(e) = fs::rename(&tmp, dest) {
        let _ = fs::rename(&backup, src);
        let _ = fs::remove_file(&tmp);
        return Err(failed(format!(
            "couldn't put the converted Folio at {}: {}", dest.display(), e
        )));
    }
    Ok(ConvertedFolio { backup, format, report })
}

/// `convert_folio`, returning only where the original was kept.
pub fn convert_legacy_folio(src: &Path, dest: &Path) -> Result<PathBuf, MyError> {
    convert_folio(src, dest).map(|converted| converted.backup)
}

/// Copies `src` to `tmp` and converts the copy. `src` is opened read-only.
fn copy_and_migrate(src: &Path, tmp: &Path) -> Result<(OldFormat, ConversionReport), MyError> {
    let src_conn = Connection::open_with_flags(src, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let format = old_format(&src_conn)?
        .ok_or_else(|| failed("it isn't a Folio in an older format"))?;
    let tmp_str = tmp
        .to_str()
        .ok_or_else(|| failed(format!("{} isn't valid UTF-8", tmp.display())))?;
    src_conn.execute("VACUUM INTO ?1", [tmp_str])?;
    drop(src_conn);

    let mut conn = Connection::open(tmp)?;
    let report = convert_to_current(&mut conn)?;
    conn.close().map_err(|(_, e)| MyError::Database(e))?;
    Ok((format, report))
}

/// Converts a Folio in an older format (`old_format`) to the current
/// version 3, in one transaction: the Folio is either fully converted or
/// left as it was.
pub(crate) fn convert_to_current(conn: &mut Connection) -> Result<ConversionReport, MyError> {
    // Rebuilding a table needs foreign keys off (SQLite's procedure for
    // changing a table), and they can't be switched inside a transaction.
    conn.pragma_update(None, "foreign_keys", "OFF")?;
    let result = migrate(conn);
    let restored = conn.pragma_update(None, "foreign_keys", "ON");
    let report = result?;
    restored?;
    Ok(report)
}

fn migrate(conn: &mut Connection) -> Result<ConversionReport, MyError> {
    let tx = conn.transaction()?;

    match old_format(&tx)? {
        Some(OldFormat::Legacy(2)) => {
            v2_tables_to_v3(&tx)?;
            add_rno_prefix(&tx)?;
        }
        Some(OldFormat::Legacy(_)) => add_rno_prefix(&tx)?,
        Some(OldFormat::OutdatedV3) => {}
        None => {
            return Err(match schema_version(&tx)? {
                Some(v) if v == CURRENT_FOLIO_VERSION => {
                    failed(format!("this Folio is already in the current format (version {})", v))
                }
                Some(v) => failed(format!("this Folio is version {}, which this Inforno doesn't convert", v)),
                None => failed("this isn't a Folio in an older format"),
            });
        }
    }
    let report = lists_to_msg_map(&tx)?;

    tx.commit()?;
    Ok(report)
}

/// The version 2 tables to the version 3 ones, still without the `rno_`
/// prefix (`add_rno_prefix` comes next).
fn v2_tables_to_v3(tx: &Connection) -> Result<(), MyError> {
    // A role this doesn't know about stops the conversion.
    let known = ROLE_CODES
        .iter()
        .map(|(old, _)| format!("'{}'", old))
        .collect::<Vec<_>>()
        .join(", ");
    let mut stmt = tx.prepare(&format!(
        "SELECT DISTINCT role FROM msg WHERE role NOT IN ({})", known
    ))?;
    let unknown = stmt
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<String>>>()?;
    drop(stmt);
    if !unknown.is_empty() {
        return Err(failed(format!(
            "some messages have a role this version doesn't know ({}); nothing was converted",
            unknown.join(", ")
        )));
    }

    // 1. msg: rebuilt, since its CHECK constraint lists the role strings.
    // Its ids are replaced later anyway (`lists_to_msg_map`).
    let role_case = ROLE_CODES
        .iter()
        .map(|(old, new)| format!("WHEN '{}' THEN '{}'", old, new))
        .collect::<Vec<_>>()
        .join(" ");
    tx.execute_batch(&msg_table_sql("msg_v3"))?;
    tx.execute(&format!(
        "INSERT INTO msg_v3 (id, content, reasoning, role, name, details,
             model_preset_id, model_preset_json, prompt_tokens, completion_tokens,
             cost, ts_created)
         SELECT id, content, reasoning, CASE role {} END, name, details,
             preset_id, preset_json, prompt_tokens, completion_tokens,
             cost, ts_created
         FROM msg", role_case
    ), [])?;
    tx.execute_batch("DROP TABLE msg; ALTER TABLE msg_v3 RENAME TO msg;")?;

    // 2. agent -> talker
    tx.execute_batch(
        "ALTER TABLE agent RENAME TO talker;
         ALTER TABLE talker RENAME COLUMN agent_ind TO talker_ind;
         ALTER TABLE talker RENAME COLUMN preset_id TO model_preset_id;
         ALTER TABLE talker RENAME COLUMN preset_json TO model_preset_json;",
    )?;

    // 3. preset -> model_preset. Its trigger goes: a Manual preset takes its
    // place (`lists_to_msg_map`).
    tx.execute_batch(
        "DROP TRIGGER IF EXISTS ensure_preset_not_empty_trigger;
         ALTER TABLE preset RENAME TO model_preset;",
    )?;

    tx.execute("UPDATE schema_version SET version = 3", [])?;
    Ok(())
}

/// Gives Inforno's tables the `rno_` prefix, so that whatever else is in
/// the file is the user's. Renaming a table also rewrites the foreign keys,
/// triggers and views that refer to it (the user's included) and its
/// `sqlite_sequence` row. Triggers keep their names, so Inforno's are
/// dropped; `lists_to_msg_map` creates the chat one again.
fn add_rno_prefix(tx: &Connection) -> Result<(), MyError> {
    tx.execute_batch(
        "DROP TRIGGER IF EXISTS update_chat_timestamp;
         DROP TRIGGER IF EXISTS ensure_model_preset_not_empty_trigger;
         DROP TRIGGER IF EXISTS ensure_preset_not_empty_trigger;
         ALTER TABLE msg RENAME TO rno_msg;
         ALTER TABLE chat RENAME TO rno_chat;
         ALTER TABLE talker RENAME TO rno_talker;
         ALTER TABLE model_preset RENAME TO rno_model_preset;
         ALTER TABLE schema_version RENAME TO rno_schema_version;",
    )?;
    Ok(())
}

/// One talker of the Folio being converted, as its old table has it.
struct OldTalker {
    id: i64,
    chat_id: i64,
    ind: i64,
    /// `msg_ids`; an invalid list reads as empty, as Inforno always read it.
    list: Vec<i64>,
}

/// `(id, ts_created in Unix seconds)` of every row of `table`, by id. The new ids
/// are made from the time, so one that is too late for an id counts as missing.
fn ids_and_times(tx: &Connection, table: &str) -> rusqlite::Result<Vec<(i64, Option<i64>)>> {
    let mut stmt = tx.prepare(&format!(
        "SELECT id, unixepoch(ts_created) FROM {} ORDER BY id", table
    ))?;
    let rows = stmt.query_map([], |row| {
        Ok((row.get(0)?, row.get::<_, Option<i64>>(1)?.filter(|time| *time < LAST_TIME / 1_000_000)))
    })?;
    rows.collect()
}

/// The SQL for preset id `col` in the converted Folio: 0 (no preset) stays
/// 0, and so does a preset that doesn't exist any more.
fn new_preset_id_sql(col: &str) -> String {
    format!(
        "CASE WHEN {col} = 0 THEN 0 ELSE coalesce(
             (SELECT new FROM temp.rno_id_map WHERE tbl = 'preset' AND old = {col}), 0) END"
    )
}

/// The SQL for a preset snapshot `col` (JSON) with its `id` rewritten the
/// same way. A snapshot that isn't valid JSON, or has no id, stays as it is.
fn new_snapshot_sql(col: &str) -> String {
    format!(
        "CASE WHEN json_valid({col}) AND json_type({col}, '$.id') = 'integer'
              THEN json_set({col}, '$.id', {})
              ELSE {col} END",
        new_preset_id_sql(&format!("json_extract({col}, '$.id')"))
    )
}

/// The last step of every conversion, on `rno_` tables whose talkers still
/// list their messages in `msg_ids`:
/// - every row of `rno_msg`, `rno_chat`, `rno_talker` and `rno_model_preset`
///   gets a new id: its `ts_created` in Unix microseconds, made strictly
///   increasing, as `new_id` would have made it. Every reference follows
///   through a map from old to new ids: talkers' `chat_id`, chats' `parent`,
///   messages in the lists, `model_preset_id` on talkers and messages, the
///   `id` inside their preset snapshots, and the user's own tables' foreign
///   keys to these four tables.
/// - `rno_msg_map` replaces the lists. A message's `pos` in a chat comes
///   from its `ts_created`, made strictly increasing along Omnis' list, so
///   the order stays exactly as it was.
/// - `rno_chat` gets `parent` as a real foreign key (`0` becomes null) and
///   `pinned`.
/// - messages no list mentions are deleted, as are list entries whose
///   message doesn't exist, and talkers whose chat doesn't exist. The
///   report lists them all.
/// - the old "never empty" trigger goes, and a Manual preset comes in.
fn lists_to_msg_map(tx: &Connection) -> Result<ConversionReport, MyError> {
    let mut report = ConversionReport::default();

    // 1. What the old tables hold.
    let presets = ids_and_times(tx, "rno_model_preset")?;
    let chats = ids_and_times(tx, "rno_chat")?;
    let msgs = ids_and_times(tx, "rno_msg")?;
    let talker_times: HashMap<i64, Option<i64>> = ids_and_times(tx, "rno_talker")?.into_iter().collect();
    let talkers: Vec<OldTalker> = {
        let mut stmt = tx.prepare(
            "SELECT id, chat_id, talker_ind, msg_ids FROM rno_talker ORDER BY chat_id, talker_ind, id",
        )?;
        let rows = stmt.query_map([], |row| {
            let list: Option<String> = row.get(3)?;
            Ok(OldTalker {
                id: row.get(0)?,
                chat_id: row.get(1)?,
                ind: row.get(2)?,
                list: list.and_then(|l| serde_json::from_str(&l).ok()).unwrap_or_default(),
            })
        })?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    let msg_time: HashMap<i64, Option<i64>> = msgs.iter().copied().collect();
    let chat_ids: HashSet<i64> = chats.iter().map(|&(id, _)| id).collect();

    // 2. The lists, chat by chat, Omnis (talker 0) first: (talker, message,
    // pos), by old ids.
    let mut map_rows: Vec<(i64, i64, i64)> = Vec::new();
    let mut by_chat: BTreeMap<i64, Vec<&OldTalker>> = BTreeMap::new();
    for talker in &talkers {
        if chat_ids.contains(&talker.chat_id) {
            by_chat.entry(talker.chat_id).or_default().push(talker);
        } else {
            report.talkers_without_chat.push(talker.id);
        }
    }
    for (&chat_id, chat_talkers) in &by_chat {
        let omnis = chat_talkers.iter().find(|t| t.ind == 0).map(|t| t.id);
        let mut pos_of: HashMap<i64, i64> = HashMap::new();
        let mut mapped: HashSet<(i64, i64)> = HashSet::new();
        let mut last = 0i64;
        for talker in chat_talkers {
            for &msg_id in &talker.list {
                let Some(&time) = msg_time.get(&msg_id) else {
                    report.dangling.push((chat_id, talker.ind, msg_id));
                    continue;
                };
                let pos = match pos_of.get(&msg_id) {
                    Some(&pos) => pos,
                    None => {
                        let pos = time.map_or(0, |s| s * 1_000_000).max(last + 1);
                        last = pos;
                        pos_of.insert(msg_id, pos);
                        // Only reached past Omnis' own list: Omnis lacked it.
                        if talker.ind != 0 && let Some(omnis) = omnis {
                            report.added_to_omnis.push((chat_id, msg_id));
                            mapped.insert((omnis, msg_id));
                            map_rows.push((omnis, msg_id, pos));
                        }
                        pos
                    }
                };
                if mapped.insert((talker.id, msg_id)) {
                    map_rows.push((talker.id, msg_id, pos));
                }
            }
        }
    }

    // 3. Messages no list mentions go (the backup keeps them).
    let used: HashSet<i64> = map_rows.iter().map(|&(_, msg, _)| msg).collect();
    report.orphans_deleted = msgs.iter().map(|&(id, _)| id).filter(|id| !used.contains(id)).collect();

    // 4. New ids: `ts_created` in microseconds, in old-id order within each
    // table (a missing time takes the previous row's), then strictly
    // increasing across all four tables, as `new_id` makes them.
    let kept_talkers: Vec<(i64, Option<i64>)> = talkers
        .iter()
        .filter(|t| chat_ids.contains(&t.chat_id))
        .map(|t| (t.id, talker_times.get(&t.id).copied().flatten()))
        .collect();
    let kept_msgs: Vec<(i64, Option<i64>)> = msgs.iter().copied().filter(|(id, _)| used.contains(id)).collect();
    let mut kept_talkers = kept_talkers;
    kept_talkers.sort();
    let mut order: Vec<(i64, u8, i64)> = Vec::new(); // (time in µs, table, old id)
    for (rank, rows) in [&presets, &chats, &kept_talkers, &kept_msgs].into_iter().enumerate() {
        let mut time = 0i64;
        for &(old, ts) in rows {
            time = time.max(ts.map_or(0, |s| s * 1_000_000));
            order.push((time, rank as u8, old));
        }
    }
    order.sort();
    const TABLES: [&str; 4] = ["preset", "chat", "talker", "msg"];
    let mut new_ids: HashMap<(u8, i64), i64> = HashMap::new();
    let mut last = 0i64;
    for &(time, rank, old) in &order {
        last = time.max(last + 1);
        new_ids.insert((rank, old), last);
    }
    tx.execute_batch(
        "CREATE TEMP TABLE rno_id_map (
             tbl text NOT NULL, old integer NOT NULL, new integer NOT NULL,
             PRIMARY KEY (tbl, old))",
    )?;
    {
        let mut stmt = tx.prepare("INSERT INTO temp.rno_id_map (tbl, old, new) VALUES (?1, ?2, ?3)")?;
        for (&(rank, old), &new) in &new_ids {
            stmt.execute(params![TABLES[rank as usize], old, new])?;
        }
    }

    // 5. The new tables, under the real names; the old ones step aside.
    // Renaming in legacy mode leaves the user's views, triggers and foreign
    // keys naming `rno_chat` and the rest, so they find the new tables.
    tx.execute_batch("PRAGMA legacy_alter_table = ON")?;
    let rebuilt = rebuild_tables(tx, &map_rows, &new_ids);
    let restored = tx.execute_batch("PRAGMA legacy_alter_table = OFF");
    rebuilt?;
    restored?;

    tx.execute_batch("DROP TABLE temp.rno_id_map")?;
    ensure_manual_preset(tx)?;

    // Nothing the new tables refer to may be missing.
    for table in ["rno_chat", "rno_talker", "rno_msg_map"] {
        let broken: i64 = tx.query_row(
            "SELECT count(*) FROM pragma_foreign_key_check(?1)",
            [table],
            |row| row.get(0),
        )?;
        if broken > 0 {
            return Err(failed(format!(
                "{} rows of {} refer to rows that aren't there; nothing was converted", broken, table
            )));
        }
    }
    Ok(report)
}

/// Step 5 of `lists_to_msg_map`, with `temp.rno_id_map` filled.
fn rebuild_tables(
    tx: &Connection,
    map_rows: &[(i64, i64, i64)],
    new_ids: &HashMap<(u8, i64), i64>,
) -> Result<(), MyError> {
    tx.execute_batch(
        "DROP TRIGGER IF EXISTS rno_chat_timestamp_trigger;
         DROP TRIGGER IF EXISTS rno_model_preset_not_empty_trigger;
         ALTER TABLE rno_msg RENAME TO rno_old_msg;
         ALTER TABLE rno_chat RENAME TO rno_old_chat;
         ALTER TABLE rno_talker RENAME TO rno_old_talker;
         ALTER TABLE rno_model_preset RENAME TO rno_old_model_preset;",
    )?;
    tx.execute_batch(&msg_table_sql("rno_msg"))?;
    tx.execute_batch(CHAT_TABLE_SQL)?;
    tx.execute_batch(CHAT_TIMESTAMP_TRIGGER)?;
    tx.execute_batch(TALKER_TABLE_SQL)?;
    tx.execute_batch(MSG_MAP_TABLE_SQL)?;
    tx.execute_batch(MODEL_PRESET_TABLE_SQL)?;

    tx.execute_batch(
        "INSERT INTO rno_model_preset (id, title, tooltip, chat_router, model, options,
             hidden, deleted, ts_created, ts_modified)
         SELECT m.new, p.title, p.tooltip, p.chat_router, p.model, p.options,
             p.hidden, p.deleted, p.ts_created, p.ts_modified
         FROM rno_old_model_preset p
         JOIN temp.rno_id_map m ON m.tbl = 'preset' AND m.old = p.id;

         INSERT INTO rno_chat (id, parent, title, pinned, ts_created, ts_modified)
         SELECT m.new,
             (SELECT pm.new FROM temp.rno_id_map pm WHERE pm.tbl = 'chat' AND pm.old = c.parent),
             c.title, 0, c.ts_created, c.ts_modified
         FROM rno_old_chat c
         JOIN temp.rno_id_map m ON m.tbl = 'chat' AND m.old = c.id;",
    )?;
    tx.execute_batch(&format!(
        "INSERT INTO rno_talker (id, name, chat_id, talker_ind, model_preset_id,
             model_preset_json, muted, hidden, deleted, ts_created)
         SELECT m.new, t.name, cm.new, t.talker_ind, {},
             {}, t.muted, t.hidden, t.deleted, t.ts_created
         FROM rno_old_talker t
         JOIN temp.rno_id_map m ON m.tbl = 'talker' AND m.old = t.id
         JOIN temp.rno_id_map cm ON cm.tbl = 'chat' AND cm.old = t.chat_id;

         INSERT INTO rno_msg (id, content, reasoning, role, name, details,
             model_preset_id, model_preset_json, prompt_tokens, completion_tokens,
             cost, ts_created)
         SELECT m.new, o.content, o.reasoning, o.role, o.name, o.details,
             {}, {}, o.prompt_tokens, o.completion_tokens,
             o.cost, o.ts_created
         FROM rno_old_msg o
         JOIN temp.rno_id_map m ON m.tbl = 'msg' AND m.old = o.id;",
        new_preset_id_sql("t.model_preset_id"),
        new_snapshot_sql("t.model_preset_json"),
        new_preset_id_sql("o.model_preset_id"),
        new_snapshot_sql("o.model_preset_json"),
    ))?;
    {
        let mut stmt = tx.prepare("INSERT INTO rno_msg_map (talker_id, msg_id, pos) VALUES (?1, ?2, ?3)")?;
        for &(talker, msg, pos) in map_rows {
            stmt.execute(params![new_ids[&(2, talker)], new_ids[&(3, msg)], pos])?;
        }
    }

    rewrite_user_references(tx)?;

    tx.execute_batch(
        "DROP TABLE rno_old_msg;
         DROP TABLE rno_old_talker;
         DROP TABLE rno_old_chat;
         DROP TABLE rno_old_model_preset;",
    )?;
    // Their `autoincrement` counters, if any are left.
    let has_sequence: bool = tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'sqlite_sequence')",
        [],
        |row| row.get(0),
    )?;
    if has_sequence {
        tx.execute("DELETE FROM sqlite_sequence WHERE substr(name, 1, 4) = 'rno_'", [])?;
    }
    Ok(())
}

/// The user's own tables (every table not starting with `rno_` or
/// `sqlite_`) keep pointing at the same rows: a column with a foreign key
/// to `id` of one of the four renumbered tables gets the new ids. A value
/// with no new id (it pointed at nothing) is left as it is. References the
/// schema doesn't declare can't be found, and aren't changed.
fn rewrite_user_references(tx: &Connection) -> Result<(), MyError> {
    let tables: Vec<String> = {
        let mut stmt = tx.prepare(
            "SELECT name FROM sqlite_master WHERE type = 'table'
             AND substr(name, 1, 4) != 'rno_' AND substr(name, 1, 7) != 'sqlite_'",
        )?;
        let rows = stmt.query_map([], |row| row.get(0))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    let quote = |name: &str| format!("\"{}\"", name.replace('"', "\"\""));
    for table in tables {
        let keys: Vec<(String, String, Option<String>)> = {
            let mut stmt = tx.prepare(r#"SELECT "table", "from", "to" FROM pragma_foreign_key_list(?1)"#)?;
            let rows = stmt.query_map([&table], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        for (target, column, to) in keys {
            let tbl = match target.as_str() {
                "rno_model_preset" => "preset",
                "rno_chat" => "chat",
                "rno_talker" => "talker",
                "rno_msg" => "msg",
                _ => continue,
            };
            if to.as_deref().is_some_and(|to| to != "id") {
                continue;
            }
            let (t, c) = (quote(&table), quote(&column));
            tx.execute(
                &format!(
                    "UPDATE {t} SET {c} = (SELECT new FROM temp.rno_id_map WHERE tbl = ?1 AND old = {t}.{c})
                     WHERE {c} IN (SELECT old FROM temp.rno_id_map WHERE tbl = ?1)"
                ),
                [tbl],
            )?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::{ChatRouter, ModelPresets};
    use crate::db::{connect_folio_db, fetch_chat, load_model_presets_vec, prepare_folio, table_exists};

    /// A version 2 Folio, as Inforno wrote them before this release.
    fn v2_folio() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("
            create table msg (
                id integer primary key autoincrement,
                content text not null,
                reasoning text,
                role text not null check(role in ('user', 'assistant', 'system',
                    'developer', 'tool')),
                name text,
                details text,
                preset_id integer not null default 0,
                preset_json text,
                prompt_tokens integer,
                completion_tokens integer,
                cost real,
                ts_created datetime default current_timestamp
            );
            create table chat (
                id integer primary key autoincrement,
                parent integer,
                title text,
                ts_created datetime default current_timestamp,
                ts_modified datetime default current_timestamp
            );
            create table agent (
                id integer primary key autoincrement,
                name text not null default '',
                chat_id integer not null,
                agent_ind integer not null,
                msg_ids text default '[]',
                preset_id integer not null default 0,
                preset_json text,
                muted integer not null default 0,
                hidden integer not null default 0,
                deleted integer not null default 0,
                ts_created datetime default current_timestamp,
                unique(chat_id, agent_ind),
                foreign key (chat_id) references chat(id) on delete cascade
            );
            create table schema_version (
                id integer primary key check (id = 0),
                name text,
                version int,
                applied_on datetime default current_timestamp
            );
            create table preset (
                id integer primary key autoincrement,
                title text not null unique,
                tooltip text,
                chat_router text,
                model text,
                options text,
                hidden integer not null default 0,
                deleted integer not null default 0,
                ts_created datetime default current_timestamp,
                ts_modified datetime default current_timestamp
            );
            create trigger ensure_preset_not_empty_trigger
                after delete on preset
                when not exists (select 1 from preset)
                begin
                    insert into preset (title, tooltip, chat_router, model, options)
                    values ('DeepSeek: R1 0528 (free)', '', 'Openrouter',
                        'deepseek/deepseek-r1-0528:free', '');
                end;
            insert into schema_version (id, name, version) values (0, 'inforno_main_db', 2);
            insert into chat (title) values ('chat');
            insert into agent (chat_id, agent_ind, name, msg_ids, preset_id, preset_json)
                values (1, 0, 'Omnis', '[1,2,3,4,5]', 0, null),
                       (1, 1, 'Agent1', '[1,2,3,4,5]', 7, '{}');
            insert into msg (content, role) values
                ('u', 'user'), ('a', 'assistant'), ('s', 'system'),
                ('n', 'developer'), ('t', 'tool'), ('gone', 'user');
            delete from msg where id = 6;
            insert into preset (title, tooltip, chat_router, model, options)
                values ('p', '', 'Ollama', 'llama', '{}');
        ").unwrap();
        conn
    }

    /// The v2 Folio as a development build of version 3 left it: `rno_`
    /// tables, but the lists still in `msg_ids`.
    fn outdated_v3_folio() -> Connection {
        let conn = v2_folio();
        v2_tables_to_v3(&conn).unwrap();
        add_rno_prefix(&conn).unwrap();
        assert_eq!(old_format(&conn).unwrap(), Some(OldFormat::OutdatedV3));
        conn
    }

    fn one<T: rusqlite::types::FromSql>(conn: &Connection, sql: &str) -> T {
        conn.query_row(sql, [], |r| r.get(0)).unwrap()
    }

    /// The messages of the only chat with `title`, as Inforno loads them:
    /// Omnis' list, by content.
    fn omnis_contents(conn: &Connection, title: &str) -> Vec<String> {
        let id: i64 = conn.query_row("select id from rno_chat where title = ?1", [title], |r| r.get(0)).unwrap();
        let chat = fetch_chat(conn, id, &ModelPresets::default()).unwrap();
        chat.talkers[0].msg_ids.iter().map(|m| chat.msg_pool[m].content.clone()).collect()
    }

    #[test]
    fn v2_converts_to_v3() {
        let mut conn = v2_folio();
        let report = convert_to_current(&mut conn).unwrap();
        assert_eq!(schema_version(&conn).unwrap(), Some(3));
        assert_eq!(old_format(&conn).unwrap(), None);
        assert_eq!(report, ConversionReport::default());

        // Roles are codes now, and the messages keep their order.
        let roles: Vec<String> = conn
            .prepare("select role from rno_msg order by id").unwrap()
            .query_map([], |r| r.get(0)).unwrap()
            .collect::<rusqlite::Result<_>>().unwrap();
        assert_eq!(roles, ["usr", "asst", "sys", "cell", "tool"]);
        assert_eq!(omnis_contents(&conn, "chat"), ["u", "a", "s", "n", "t"]);

        // Ids are Unix microseconds now.
        let smallest: i64 = one(&conn, "select min(id) from rno_msg");
        assert!(smallest > 1_000_000_000_000_000);

        // Preset 7 doesn't exist: the talker has no preset now. Its snapshot
        // has no id, so it stays as it was.
        let (preset_id, preset_json): (i64, String) = conn.query_row(
            "select model_preset_id, model_preset_json from rno_talker where talker_ind = 1",
            [], |r| Ok((r.get(0)?, r.get(1)?)),
        ).unwrap();
        assert_eq!((preset_id, preset_json.as_str()), (0, "{}"));

        // The v3 role check applies.
        assert!(conn.execute("insert into rno_msg (id, content, role) values (1, 'x', 'developer')", []).is_err());

        // The old preset is kept, a Manual one comes in, and the trigger is gone.
        let presets = load_model_presets_vec(&conn).unwrap();
        let mut titles: Vec<&str> = presets.iter().map(|p| p.title.as_str()).collect();
        titles.sort();
        assert_eq!(titles, ["Manual (no reply)", "p"]);
        assert!(presets.iter().any(|p| p.chat_router == ChatRouter::Manual));
        let triggers: i64 = one(&conn, "select count(*) from sqlite_master where type = 'trigger' and name like '%preset%'");
        assert_eq!(triggers, 0);

        // No unprefixed Inforno table, no old one, no msg_ids left behind.
        for old in ["msg", "chat", "talker", "model_preset", "schema_version", "agent", "preset",
                    "rno_old_msg", "rno_old_chat", "rno_old_talker", "rno_old_model_preset"] {
            assert!(!table_exists(&conn, old).unwrap(), "{old} is still there");
        }
        let lists: i64 = one(&conn, "select count(*) from pragma_table_info('rno_talker') where name = 'msg_ids'");
        assert_eq!(lists, 0);
        let autoincrement: i64 = one(&conn, "select count(*) from sqlite_master where sql like '%autoincrement%'");
        assert_eq!(autoincrement, 0);
    }

    #[test]
    fn the_users_tables_come_along() {
        let mut conn = v2_folio();
        conn.execute_batch("
            create table my_notes (
                id integer primary key,
                chat_id integer references chat(id),
                note text
            );
            create view my_titles as select title from chat;
            insert into my_notes (chat_id, note) values (1, 'mine');
            pragma foreign_keys = off;
            insert into my_notes (chat_id, note) values (42, 'pointing at nothing');
            pragma foreign_keys = on;
        ").unwrap();
        convert_to_current(&mut conn).unwrap();

        let note: String = one(&conn, "select note from my_notes where id = 1");
        assert_eq!(note, "mine");
        // Its foreign key followed the renamed table, and its value the new id.
        let parent: String = one(&conn, "select \"table\" from pragma_foreign_key_list('my_notes')");
        assert_eq!(parent, "rno_chat");
        let (chat_id, title): (i64, String) = conn.query_row(
            "select n.chat_id, c.title from my_notes n join rno_chat c on c.id = n.chat_id",
            [], |r| Ok((r.get(0)?, r.get(1)?)),
        ).unwrap();
        assert!(chat_id > 1_000_000_000_000_000);
        assert_eq!(title, "chat");
        // A value that pointed at nothing still does.
        let nothing: i64 = one(&conn, "select chat_id from my_notes where id = 2");
        assert_eq!(nothing, 42);
        // The user's view still works.
        let viewed: String = one(&conn, "select title from my_titles");
        assert_eq!(viewed, "chat");
    }

    #[test]
    fn a_dev_v3_folio_gets_the_prefix() {
        let mut conn = v2_folio();
        v2_tables_to_v3(&conn).unwrap();
        assert_eq!(legacy_schema_version(&conn).unwrap(), Some(3));
        assert_eq!(schema_version(&conn).unwrap(), None);
        assert_eq!(old_format(&conn).unwrap(), Some(OldFormat::Legacy(3)));

        convert_to_current(&mut conn).unwrap();
        assert_eq!(schema_version(&conn).unwrap(), Some(3));
        let msgs: i64 = one(&conn, "select count(*) from rno_msg");
        assert_eq!(msgs, 5);
        // The chat trigger was recreated on the new table.
        conn.execute("update rno_chat set title = 'renamed'", []).unwrap();
    }

    #[test]
    fn an_outdated_v3_folio_gets_the_map() {
        let mut conn = outdated_v3_folio();
        convert_to_current(&mut conn).unwrap();
        assert_eq!(old_format(&conn).unwrap(), None);
        assert_eq!(omnis_contents(&conn, "chat"), ["u", "a", "s", "n", "t"]);
        // Converting again is refused.
        let err = convert_to_current(&mut conn).unwrap_err();
        assert!(err.to_string().contains("already in the current format"));
    }

    #[test]
    fn lists_become_the_map() {
        let mut conn = outdated_v3_folio();
        conn.execute_batch("
            -- Broken references on purpose (a talker of chat 77).
            pragma foreign_keys = off;
            -- Omnis' order isn't the id order, and the times don't follow it
            -- either: equal seconds, and one going back.
            update rno_msg set ts_created = '2025-01-01 10:00:05' where id = 1;
            update rno_msg set ts_created = '2025-01-01 10:00:05' where id = 2;
            update rno_msg set ts_created = '2025-01-01 10:00:00' where id = 3;
            update rno_msg set ts_created = null where id = 4;
            update rno_msg set ts_created = 'not a time' where id = 5;
            update rno_talker set msg_ids = '[3,1,99,2,5]' where talker_ind = 0;
            -- Talker 1 sees part of it, with a message Omnis lacks (4).
            update rno_talker set msg_ids = '[3,2,4]' where talker_ind = 1;
            -- A second chat under the first, and one whose parent is 0.
            insert into rno_chat (title, parent) values ('child', 1), ('top', 0);
            insert into rno_talker (chat_id, talker_ind, name, msg_ids, model_preset_id, model_preset_json)
                values (2, 0, 'Omnis', '[5]', 1, '{\"id\": 1, \"title\": \"p\"}'),
                       (3, 0, 'Omnis', '[]', 0, 'not json'),
                       (77, 0, 'Omnis', '[1]', 0, null);
            -- A message nobody lists.
            insert into rno_msg (content, role) values ('orphan', 'usr');
            pragma foreign_keys = on;
        ").unwrap();
        let orphan: i64 = one(&conn, "select max(id) from rno_msg");
        let stray_talker: i64 = one(&conn, "select id from rno_talker where chat_id = 77");

        let report = convert_to_current(&mut conn).unwrap();
        assert_eq!(report, ConversionReport {
            dangling: vec![(1, 0, 99)],
            orphans_deleted: vec![orphan],
            talkers_without_chat: vec![stray_talker],
            added_to_omnis: vec![(1, 4)],
        });

        // The order is exactly Omnis' old one; what Omnis lacked comes last.
        assert_eq!(omnis_contents(&conn, "chat"), ["s", "u", "a", "t", "n"]);
        let chat_id: i64 = one(&conn, "select id from rno_chat where title = 'chat'");
        let chat = fetch_chat(&conn, chat_id, &ModelPresets::default()).unwrap();
        let talker1: Vec<&str> = chat.talkers[1].msg_ids.iter().map(|m| chat.msg_pool[m].content.as_str()).collect();
        assert_eq!(talker1, ["s", "a", "n"]);
        // A message has the same position in every talker of a chat.
        let spread: i64 = one(&conn, "select count(*) from (select msg_id from rno_msg_map mm
            join rno_talker t on t.id = mm.talker_id group by t.chat_id, msg_id having count(distinct pos) > 1)");
        assert_eq!(spread, 0);
        // Positions start at the first message's time (10:00:00).
        let first_pos: i64 = conn.query_row(
            "select min(pos) from rno_msg_map mm join rno_talker t on t.id = mm.talker_id where t.chat_id = ?1",
            [chat_id], |r| r.get(0),
        ).unwrap();
        assert_eq!(first_pos, 1_735_725_600 * 1_000_000);

        // A shared message: message 5 is in both chats.
        assert_eq!(omnis_contents(&conn, "child"), ["t"]);

        // parent: a real reference, and 0 became null.
        let (child_parent, top_parent): (i64, Option<i64>) = (
            one(&conn, "select parent from rno_chat where title = 'child'"),
            one(&conn, "select parent from rno_chat where title = 'top'"),
        );
        assert_eq!(child_parent, chat_id);
        assert_eq!(top_parent, None);

        // The preset reference and the id in the snapshot follow the preset.
        let preset_id: i64 = one(&conn, "select id from rno_model_preset where title = 'p'");
        let (talker_preset, snapshot): (i64, String) = conn.query_row(
            "select t.model_preset_id, t.model_preset_json from rno_talker t
             join rno_chat c on c.id = t.chat_id where c.title = 'child'",
            [], |r| Ok((r.get(0)?, r.get(1)?)),
        ).unwrap();
        assert_eq!(talker_preset, preset_id);
        let snapshot: serde_json::Value = serde_json::from_str(&snapshot).unwrap();
        assert_eq!(snapshot["id"], preset_id);
        assert_eq!(snapshot["title"], "p");
        let unreadable: String = one(&conn, "select t.model_preset_json from rno_talker t
            join rno_chat c on c.id = t.chat_id where c.title = 'top'");
        assert_eq!(unreadable, "not json");

        // Ids increase in the old order within each table, and are unique
        // across all four.
        let msg_ids: Vec<i64> = conn.prepare("select id from rno_msg order by id").unwrap()
            .query_map([], |r| r.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap();
        assert_eq!(msg_ids.len(), 5);
        let distinct: i64 = one(&conn, "select count(distinct id) from (select id from rno_msg
            union all select id from rno_chat union all select id from rno_talker
            union all select id from rno_model_preset)");
        let all: i64 = one(&conn, "select (select count(*) from rno_msg) + (select count(*) from rno_chat)
            + (select count(*) from rno_talker) + (select count(*) from rno_model_preset)");
        assert_eq!(distinct, all);
    }

    /// A Folio as the previous build's `create_database_schema` made it, with
    /// a chat filled the way `submit_prompt` fills one, and list entries
    /// whose messages were deleted (as in a real Folio's chat 134).
    fn previous_build_folio() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("
            create table rno_msg (
                id integer primary key autoincrement,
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
            );
            create table rno_chat (
                id integer primary key autoincrement,
                parent integer,
                title text,
                ts_created datetime default current_timestamp,
                ts_modified datetime default current_timestamp
            );
            CREATE TRIGGER rno_chat_timestamp_trigger
             AFTER UPDATE ON rno_chat
             FOR EACH ROW
             WHEN NEW.ts_modified IS OLD.ts_modified
             BEGIN
                 UPDATE rno_chat SET ts_modified = CURRENT_TIMESTAMP WHERE id = NEW.id;
             END;
            create table rno_talker (
                id integer primary key autoincrement,
                name text not null default '',
                chat_id integer not null,
                talker_ind integer not null,
                msg_ids text default '[]',
                model_preset_id integer not null default 0,
                model_preset_json text,
                muted integer not null default 0,
                hidden integer not null default 0,
                deleted integer not null default 0,
                ts_created datetime default current_timestamp,
                unique(chat_id, talker_ind),
                foreign key (chat_id) references rno_chat(id) on delete cascade
            );
            create table rno_schema_version (
                id integer primary key check (id = 0),
                name text,
                version int,
                applied_on datetime default current_timestamp
            );
            create table rno_model_preset (
                id integer primary key autoincrement,
                title text not null unique,
                tooltip text,
                chat_router text,
                model text,
                options text,
                hidden integer not null default 0,
                deleted integer not null default 0,
                ts_created datetime default current_timestamp,
                ts_modified datetime default current_timestamp
            );
            create trigger rno_model_preset_not_empty_trigger
                after delete on rno_model_preset
                when not exists (select 1 from rno_model_preset)
                begin
                    insert into rno_model_preset (title, tooltip, chat_router, model, options)
                    values ('DeepSeek: R1 0528 (free)', '',
                        'Openrouter',
                        'deepseek/deepseek-r1-0528:free',
                        '');
                end;
            insert into rno_model_preset (id, title) values (0, 'temporary');
            delete from rno_model_preset;
            insert into rno_schema_version (id, name, version) values (0, 'inforno_main_db', 3);

            insert into rno_model_preset (title, tooltip, chat_router, model, options)
                values ('Gemma', 'local', 'Ollama', 'gemma3', '{\"temperature\":0.7}');
            insert into rno_chat (title) values ('first'), ('deleted later'), ('second');
            insert into rno_msg (content, role) values ('question', 'usr');
            insert into rno_msg (content, role, name, model_preset_id, model_preset_json)
                values ('answer 1', 'asst', 'Talker1', 2, '{\"id\":2,\"title\":\"Gemma\"}'),
                       ('answer 2', 'asst', 'Talker2', 1, '{\"id\":1,\"title\":\"DeepSeek\"}');
            insert into rno_msg (content, role) values ('left by a deleted chat', 'usr');
            insert into rno_msg (content, role) values ('a note', 'cell');
            insert into rno_talker (chat_id, talker_ind, name, msg_ids, model_preset_id, model_preset_json, hidden) values
                (1, 0, 'Omnis', '[1,2,3,5]', 0, null, 1),
                (1, 1, 'Talker1', '[1,2,5]', 2, '{\"id\":2,\"title\":\"Gemma\"}', 0),
                (1, 2, 'Talker2', '[1,3,5]', 1, '{\"id\":1,\"title\":\"DeepSeek\"}', 0),
                (3, 0, 'Omnis', '[8,9]', 0, null, 1),
                (3, 1, 'Talker1', '[8,9]', 2, null, 0);
            delete from rno_chat where id = 2;
        ").unwrap();
        conn
    }

    #[test]
    fn a_folio_from_the_previous_build_converts() {
        let mut conn = previous_build_folio();
        assert_eq!(old_format(&conn).unwrap(), Some(OldFormat::OutdatedV3));
        let report = convert_to_current(&mut conn).unwrap();
        assert_eq!(report.dangling, vec![(3, 0, 8), (3, 0, 9), (3, 1, 8), (3, 1, 9)]);
        assert_eq!(report.orphans_deleted, vec![4]);
        assert!(report.talkers_without_chat.is_empty() && report.added_to_omnis.is_empty());

        assert_eq!(omnis_contents(&conn, "first"), ["question", "answer 1", "answer 2", "a note"]);
        assert!(omnis_contents(&conn, "second").is_empty());
        let chat_id: i64 = one(&conn, "select id from rno_chat where title = 'first'");
        let chat = fetch_chat(&conn, chat_id, &ModelPresets::default()).unwrap();
        let seen = |i: usize| -> Vec<&str> {
            chat.talkers[i].msg_ids.iter().map(|m| chat.msg_pool[m].content.as_str()).collect()
        };
        assert_eq!(seen(1), ["question", "answer 1", "a note"]);
        assert_eq!(seen(2), ["question", "answer 2", "a note"]);

        // Every preset reference follows its preset, in the columns and the snapshots.
        let gemma: i64 = one(&conn, "select id from rno_model_preset where title = 'Gemma'");
        let deepseek: i64 = one(&conn, "select id from rno_model_preset where title like 'DeepSeek%'");
        let talker = |ind: i64| -> (i64, i64) {
            conn.query_row(
                "select model_preset_id, json_extract(model_preset_json, '$.id') from rno_talker
                 where chat_id = ?1 and talker_ind = ?2",
                params![chat_id, ind], |r| Ok((r.get(0)?, r.get(1)?)),
            ).unwrap()
        };
        assert_eq!(talker(1), (gemma, gemma));
        assert_eq!(talker(2), (deepseek, deepseek));
        let answer2: (i64, i64) = conn.query_row(
            "select model_preset_id, json_extract(model_preset_json, '$.id') from rno_msg
             where content = 'answer 2'", [], |r| Ok((r.get(0)?, r.get(1)?)),
        ).unwrap();
        assert_eq!(answer2, (deepseek, deepseek));

        // It's a current Folio now: the new functions work on it.
        let note = chat.talkers[0].msg_ids[3];
        assert_eq!(crate::db::convert_cell_to_assistant(&conn, chat_id, note).unwrap(), Some(note));
        let report = crate::db::delete_chat(&conn, chat_id).unwrap();
        assert_eq!(report.deleted_msgs.len(), 4);
        let left: i64 = one(&conn, "select count(*) from rno_msg");
        assert_eq!(left, 0);
    }

    #[test]
    fn unknown_role_stops_conversion() {
        let mut conn = v2_folio();
        conn.pragma_update(None, "ignore_check_constraints", true).unwrap();
        conn.execute("insert into msg (content, role) values ('?', 'oracle')", []).unwrap();
        conn.pragma_update(None, "ignore_check_constraints", false).unwrap();

        let err = convert_to_current(&mut conn).unwrap_err();
        assert!(err.to_string().contains("oracle"));
        assert_eq!(legacy_schema_version(&conn).unwrap(), Some(2));
        assert!(conn.prepare("select agent_ind from agent").is_ok());
    }

    /// A new id is its row's time. One that is too large would make a Folio that
    /// nobody can open.
    #[test]
    fn an_impossible_time_makes_no_impossible_id() {
        let mut conn = outdated_v3_folio();
        conn.execute_batch("update rno_msg set ts_created = '9999-12-31 23:59:59' where id in (1, 3);
                            update rno_chat set ts_created = '2256-01-01 00:00:00'").unwrap();
        convert_to_current(&mut conn).unwrap();
        prepare_folio(&conn).unwrap();
        assert_eq!(omnis_contents(&conn, "chat"), ["u", "a", "s", "n", "t"]);
        let largest: i64 = one(&conn, "select max(id) from (select id from rno_msg union all select id from rno_chat)");
        let last_pos: i64 = one(&conn, "select max(pos) from rno_msg_map");
        assert!(largest.max(last_pos) < LAST_TIME, "{largest} {last_pos}");
    }

    #[test]
    fn a_file_with_an_id_too_large_is_refused_and_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("damaged.rno");
        connect_folio_db(&path).unwrap().execute("update rno_model_preset set id = 1 << 53", []).unwrap();
        let before = fs::read(&path).unwrap();
        assert!(matches!(connect_folio_db(&path), Err(MyError::FolioIds)));
        assert_eq!(fs::read(&path).unwrap(), before);
    }

    #[test]
    fn an_outdated_v3_file_is_updated_in_place_with_a_backup() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mine.rno");
        outdated_v3_folio().execute("VACUUM INTO ?1", [path.to_str().unwrap()]).unwrap();
        let original = fs::read(&path).unwrap();

        // Inforno refuses to open it as it is, and writes nothing to it.
        assert!(matches!(connect_folio_db(&path), Err(MyError::OutdatedFolio)));
        assert_eq!(fs::read(&path).unwrap(), original);

        let converted = convert_folio(&path, &path).unwrap();
        assert_eq!(converted.format, OldFormat::OutdatedV3);
        assert_eq!(converted.backup, dir.path().join("mine.rno.dev-v3.bak"));
        assert_eq!(fs::read(&converted.backup).unwrap(), original, "the backup is the untouched original");
        assert!(!dir.path().join("mine.rno.converting").exists());

        let conn = connect_folio_db(&path).unwrap();
        assert_eq!(omnis_contents(&conn, "chat"), ["u", "a", "s", "n", "t"]);
        drop(conn);

        // Converting it again: it isn't in an older format any more.
        assert!(convert_folio(&path, &path).is_err());
    }

    #[test]
    fn a_v2_file_converts_to_a_new_place() {
        let dir = tempfile::tempdir().unwrap();
        let (path, dest) = (dir.path().join("old.rno"), dir.path().join("folios").join("old.rno"));
        v2_folio().execute("VACUUM INTO ?1", [path.to_str().unwrap()]).unwrap();
        assert!(matches!(connect_folio_db(&path), Err(MyError::LegacyFolio(2))));

        let shown = legacy_backup_path(&path); // what the prompt shows beforehand
        let converted = convert_folio(&path, &dest).unwrap();
        assert_eq!(converted.format, OldFormat::Legacy(2));
        assert_eq!(converted.backup, dir.path().join("old.rno.sandbox-v2.bak"));
        assert_eq!(converted.backup, shown);
        assert!(!path.exists());
        assert!(connect_folio_db(&dest).is_ok());
    }
}
