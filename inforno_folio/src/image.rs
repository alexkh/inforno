//! Whole SQLite images. Never rebuild an imported Folio from visible chats.
use crate::db;
use rusqlite::{Connection, ErrorCode, FileControl, MAIN_DB, config::DbConfig, ffi, serialize::Data};
use std::io::Read;
use thiserror::Error;

/// SQLite keeps a Folio in memory in one block, and never asks for a larger one. That
/// is just under 2 GiB. Its own limit for such a database is only 1 GiB.
pub const MAX_SIZE: i64 = 0x7fff_feff;
/// From here on, the apps say that some devices may not open the Folio.
pub const LARGE: u64 = 64 << 20;

#[derive(Debug, Error)]
pub enum OpenError {
    #[error("not a Folio")]
    NotFolio,
    #[error("convert this older Folio with the desktop application")]
    Older,
    #[error("this Folio needs a newer version of Inforno")]
    Newer,
    #[error("damaged or incomplete Folio")]
    Damaged,
    #[error("unexpected database objects or unsafe values")]
    Unsupported,
    #[error("not enough memory")]
    Memory,
    #[error("cannot read the SQLite database")]
    Sqlite(rusqlite::Error),
}

impl From<rusqlite::Error> for OpenError {
    fn from(error: rusqlite::Error) -> Self {
        if is_memory(&error) { Self::Memory } else { Self::Sqlite(error) }
    }
}

/// Whether memory ran out. In a Folio in memory, SQLite can say so as a failed write.
pub fn is_memory(error: &rusqlite::Error) -> bool {
    error.sqlite_error().is_some_and(|e|
        e.code == ErrorCode::OutOfMemory || e.extended_code.get() == ffi::SQLITE_IOERR_NOMEM)
}

fn no_memory() -> rusqlite::Error {
    rusqlite::Error::SqliteFailure(ffi::Error::new(ffi::SQLITE_NOMEM), None)
}

/// The image of an open Folio. One that came from [`decode`] or [`scratch`] is lent
/// as it is, and any other is copied.
pub fn borrow(conn: &mut Connection) -> rusqlite::Result<Data<'_>> {
    let lent = conn.file_control(Some(MAIN_DB), FileControl::SizeLimit(&mut -1)).is_ok();
    if !lent {
        // `serialize` panics if SQLite gets no memory for the copy. So ask before.
        let size: i64 = conn.query_row(
            "SELECT page_count * page_size FROM pragma_page_count, pragma_page_size", [], |r| r.get(0))?;
        if size > MAX_SIZE || Vec::<u8>::new().try_reserve_exact(size as usize).is_err() {
            return Err(no_memory());
        }
    }
    conn.serialize(MAIN_DB)
}

/// A new Folio in memory, which saves without a copy like an opened one.
pub fn scratch() -> rusqlite::Result<Connection> {
    snapshot(&mut db::open_scratch_folio()?)
}

pub fn encode(conn: &mut Connection) -> rusqlite::Result<Vec<u8>> {
    let image = borrow(conn)?;
    let mut bytes = Vec::new();
    // Rust ends the program if an ordinary copy gets no memory, and the text with it.
    bytes.try_reserve_exact(image.len()).map_err(|_| no_memory())?;
    bytes.extend_from_slice(&image);
    Ok(bytes)
}

fn memory(bytes: impl Read, len: usize) -> rusqlite::Result<Connection> {
    let mut conn = Connection::open_in_memory()?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true)?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false)?;
    conn.deserialize_read_exact(MAIN_DB, bytes, len, false)?;
    conn.file_control(Some(MAIN_DB), FileControl::SizeLimit(&mut { MAX_SIZE }))?;
    conn.pragma_update(None, "foreign_keys", true)?;
    // The journal of a deserialized database is already in memory. Keep
    // sorts, temporary tables and VACUUM there too: the desktop's bundled
    // SQLite otherwise spills them to temporary files.
    conn.pragma_update(None, "temp_store", "MEMORY")?;
    Ok(conn)
}

/// Make a working copy of an already-open connection for an in-progress edit.
pub fn snapshot(conn: &mut Connection) -> rusqlite::Result<Connection> {
    let image = borrow(conn)?;
    memory(&image[..], image.len())
}

/// Inspect a separate connection before replacing the editor's current one.
/// In particular, never call prepare_folio on a database without a version:
/// the desktop deliberately initializes such databases.
pub fn decode(bytes: &[u8]) -> Result<Connection, OpenError> {
    decode_from(bytes, bytes.len())
}

/// The same for `len` bytes that are somewhere else, for example in the page. They go
/// straight into SQLite's memory, so there is never a second copy of them here.
pub fn decode_from(mut from: impl Read, len: usize) -> Result<Connection, OpenError> {
    use OpenError::*;
    let mut head = [0; 100];
    let bytes = &mut head[..len.min(100)];
    from.read_exact(bytes).map_err(|_| Damaged)?;
    if !bytes.starts_with(b"SQLite format 3\0") {
        return Err(NotFolio);
    }
    if len < 100 {
        return Err(Damaged);
    }
    let page = match u16::from_be_bytes([bytes[16], bytes[17]]) {
        1 => 65536,
        n => n as usize,
    };
    if page < 512 || !page.is_power_of_two() || !len.is_multiple_of(page) {
        return Err(Damaged);
    }
    // A WAL file may have uncheckpointed changes in a separate file.
    if bytes[18..20] != [1, 1] {
        return Err(Unsupported);
    }
    let conn = memory(bytes.chain(from), len)?;
    conn.pragma_update(None, "query_only", true)?;
    let Some(version) = db::schema_version(&conn)? else {
        return Err(match db::legacy_schema_version(&conn)? {
            Some(v) if v <= db::CURRENT_FOLIO_VERSION => Older,
            Some(_) => Newer,
            None => NotFolio,
        });
    };
    let marker: bool = conn.query_row(
        "SELECT count(*) = 1 AND min(id = 0 AND name = 'inforno_main_db')
         FROM rno_schema_version", [], |row| row.get(0))?;
    if !marker { return Err(NotFolio); }
    if version < db::CURRENT_FOLIO_VERSION { return Err(Older); }
    if version > db::CURRENT_FOLIO_VERSION { return Err(Newer); }
    if db::is_outdated_v3(&conn)? {
        let legacy: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('rno_talker') WHERE name='msg_ids')",
            [], |row| row.get(0))?;
        return Err(if legacy { Older } else { Damaged });
    }
    // Derive the required columns from the same schema as a new desktop Folio.
    let reference = db::open_scratch_folio()?;
    for table in ["rno_schema_version", "rno_chat", "rno_talker", "rno_msg",
                  "rno_msg_map", "rno_model_preset"] {
        if !db::table_exists(&conn, table)? { return Err(Damaged); }
        let columns = |db: &Connection| -> rusqlite::Result<Vec<(String, i64)>> {
            db.prepare("SELECT name, pk FROM pragma_table_info(?1) ORDER BY name")?
                .query_map([table], |r| Ok((r.get(0)?, r.get(1)?)))?.collect()
        };
        if columns(&reference)? != columns(&conn)? { return Err(Damaged); }
    }
    // Custom tables and their triggers remain intact. Do not run arbitrary
    // trigger programs as a side effect of editing Inforno's records.
    let mut triggers = conn.prepare(
        "SELECT sql FROM sqlite_schema WHERE type='trigger' AND lower(tbl_name) GLOB 'rno_*'")?;
    for sql in triggers.query_map([], |row| row.get::<_, String>(0))? {
        if sql? != db::CHAT_TIMESTAMP_TRIGGER.trim_end_matches(';') {
            return Err(Unsupported);
        }
    }
    drop(triggers);
    let integrity: String = conn.query_row("PRAGMA integrity_check(1)", [], |row| row.get(0))?;
    if integrity != "ok" || conn.prepare("PRAGMA foreign_key_check")?.exists([])? {
        return Err(Damaged);
    }
    // The desktop still opens these. `prepare_folio` below refuses ids that are too
    // large, as it does there.
    for table in ["rno_chat", "rno_msg", "rno_model_preset", "rno_talker"] {
        let sql = format!("SELECT 1 FROM {table} WHERE id <= 0");
        if conn.prepare(&sql)?.exists([])? { return Err(Unsupported); }
    }
    if conn.prepare(
        "SELECT 1 FROM rno_chat c WHERE NOT EXISTS
           (SELECT 1 FROM rno_talker t WHERE t.chat_id=c.id AND talker_ind=0)
         UNION ALL SELECT 1 FROM rno_talker WHERE talker_ind NOT BETWEEN 0 AND 127
         UNION ALL SELECT 1 FROM rno_msg_map WHERE pos NOT BETWEEN -9007199254740991 AND 9007199254740991"
    )?.exists([])? { return Err(Damaged); }
    let mut presets = crate::types::ModelPresets::default();
    presets.replace_all(db::load_model_presets_vec(&conn)?);
    let mut chats = conn.prepare("SELECT id FROM rno_chat")?;
    for id in chats.query_map([], |row| row.get::<_, i64>(0))? {
        db::fetch_chat(&conn, id?, &presets)?;
    }
    drop(chats);
    conn.pragma_update(None, "query_only", false)?;
    db::prepare_folio(&conn).map_err(|e| match e {
        crate::types::MyError::Database(e) if is_memory(&e) => Memory,
        _ => Damaged,
    })?;
    Ok(conn)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn changed(sql: &str) -> Vec<u8> {
        let mut db = db::open_scratch_folio().unwrap();
        db.execute_batch(sql).unwrap();
        encode(&mut db).unwrap()
    }

    #[test]
    fn refuses_unrelated_and_broken_images() {
        let mut other = Connection::open_in_memory().unwrap();
        other.execute_batch("CREATE TABLE example(x)").unwrap();
        assert!(matches!(decode(&encode(&mut other).unwrap()), Err(OpenError::NotFolio)));
        assert!(matches!(decode(b"plain text"), Err(OpenError::NotFolio)));
        assert!(matches!(decode(b"SQLite format 3\0"), Err(OpenError::Damaged)));
        let mut truncated = changed("");
        truncated.pop();
        assert!(matches!(decode(&truncated), Err(OpenError::Damaged)));
        assert!(decode(&changed("DROP TABLE rno_msg_map")).is_err());
        let with_id = |id: i64| decode(&changed(&format!("UPDATE rno_model_preset SET id = {id}")));
        assert!(matches!(with_id(1 << 53), Err(OpenError::Damaged)));
        assert!(matches!(with_id(0), Err(OpenError::Unsupported)));
        assert!(with_id(1).is_ok());
        assert!(decode(&changed("CREATE TRIGGER bad AFTER INSERT ON rno_msg BEGIN DELETE FROM rno_chat; END")).is_err());
    }

    #[test]
    fn distinguishes_formats() {
        assert!(matches!(decode(&changed("UPDATE rno_schema_version SET version=2")), Err(OpenError::Older)));
        assert!(matches!(decode(&changed("UPDATE rno_schema_version SET version=99")), Err(OpenError::Newer)));
        assert!(matches!(decode(&changed("ALTER TABLE rno_schema_version RENAME TO schema_version")), Err(OpenError::Older)));
        let bytes = changed("CREATE TABLE custom(x); INSERT INTO custom VALUES(17)");
        let mut opened = decode(&bytes).unwrap();
        let mut copy = snapshot(&mut opened).unwrap();
        copy.execute("UPDATE custom SET x=42", []).unwrap();
        let updated = decode(&encode(&mut copy).unwrap()).unwrap();
        for (conn, expected) in [(opened, 17), (updated, 42)] {
            assert_eq!(conn.query_row("SELECT x FROM custom", [], |r| r.get::<_, i64>(0)).unwrap(), expected);
        }
    }

    #[test]
    fn an_image_can_come_in_pieces() {
        struct Drops<'a>(&'a [u8]);
        impl Read for Drops<'_> {
            fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
                let n = out.len().min(7).min(self.0.len());
                out[..n].copy_from_slice(&self.0[..n]);
                self.0 = &self.0[n..];
                Ok(n)
            }
        }
        let bytes = changed("CREATE TABLE custom(x); INSERT INTO custom VALUES(17)");
        let mut opened = decode_from(Drops(&bytes), bytes.len()).unwrap();
        assert_eq!(encode(&mut opened).unwrap(), encode(&mut decode(&bytes).unwrap()).unwrap());
        // It ends before it should.
        assert!(decode_from(Drops(&bytes[..5000]), bytes.len()).is_err());
        assert!(matches!(decode_from(Drops(&bytes[..50]), bytes.len()), Err(OpenError::Damaged)));
        assert!(matches!(decode_from(Drops(b""), 0), Err(OpenError::NotFolio)));
    }

    /// Only what was opened, or made with `scratch`, is lent. Otherwise saving needs
    /// memory for another copy.
    #[test]
    fn lends_the_image_without_a_copy() {
        let lent = |mut conn: Connection| matches!(borrow(&mut conn).unwrap(), Data::Shared(_));
        assert!(lent(scratch().unwrap()) && lent(decode(&changed("")).unwrap()));
        assert!(!lent(db::open_scratch_folio().unwrap()));
        decode(&encode(&mut scratch().unwrap()).unwrap()).unwrap();
    }

    #[test]
    fn missing_memory_is_an_error() {
        let error = |code| rusqlite::Error::SqliteFailure(ffi::Error::new(code), None);
        for code in [ffi::SQLITE_NOMEM, ffi::SQLITE_IOERR_NOMEM] {
            assert!(matches!(OpenError::from(error(code)), OpenError::Memory));
        }
        for code in [ffi::SQLITE_FULL, ffi::SQLITE_IOERR, ffi::SQLITE_CORRUPT] {
            assert!(matches!(OpenError::from(error(code)), OpenError::Sqlite(_)));
        }
        let mut limit = -1;
        let conn = decode(&changed("")).unwrap();
        conn.file_control(Some(MAIN_DB), FileControl::SizeLimit(&mut limit)).unwrap();
        assert_eq!(limit, MAX_SIZE, "every opened Folio can grow this far");
    }
}
