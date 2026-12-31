//! Whole SQLite images. Never rebuild an imported Folio from visible chats.
use crate::db;
use rusqlite::{Connection, MAIN_DB, config::DbConfig};
use thiserror::Error;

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
    #[error("cannot read the SQLite database")]
    Sqlite(#[from] rusqlite::Error),
}

pub fn encode(conn: &mut Connection) -> rusqlite::Result<Vec<u8>> {
    Ok(conn.serialize(MAIN_DB)?.to_vec())
}

fn memory(bytes: &[u8]) -> rusqlite::Result<Connection> {
    let mut conn = Connection::open_in_memory()?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true)?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false)?;
    conn.deserialize_read_exact(MAIN_DB, bytes, bytes.len(), false)?;
    conn.pragma_update(None, "foreign_keys", true)?;
    // The journal of a deserialized database is already in memory. Keep
    // sorts, temporary tables and VACUUM there too: the desktop's bundled
    // SQLite otherwise spills them to temporary files.
    conn.pragma_update(None, "temp_store", "MEMORY")?;
    Ok(conn)
}

/// Make a working copy of an already-open connection for an in-progress edit.
pub fn snapshot(conn: &mut Connection) -> rusqlite::Result<Connection> {
    memory(&conn.serialize(MAIN_DB)?)
}

/// Inspect a separate connection before replacing the editor's current one.
/// In particular, never call prepare_folio on a database without a version:
/// the desktop deliberately initializes such databases.
pub fn decode(bytes: &[u8]) -> Result<Connection, OpenError> {
    use OpenError::*;
    if !bytes.starts_with(b"SQLite format 3\0") {
        return Err(NotFolio);
    }
    if bytes.len() < 100 {
        return Err(Damaged);
    }
    let page = match u16::from_be_bytes([bytes[16], bytes[17]]) {
        1 => 65536,
        n => n as usize,
    };
    if page < 512 || !page.is_power_of_two() || !bytes.len().is_multiple_of(page) {
        return Err(Damaged);
    }
    // A WAL file may have uncheckpointed changes in a separate file.
    if bytes[18..20] != [1, 1] {
        return Err(Unsupported);
    }
    let conn = memory(bytes)?;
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
    db::prepare_folio(&conn).map_err(|_| Damaged)?;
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
}
