//! The desktop's side of the Folio database: where Folios live on disk, and
//! opening them. The schema and every query are in `inforno_folio::db`,
//! re-exported here.

use std::{fs, path::{Path, PathBuf}};
use rusqlite::{Connection, OpenFlags, ffi};
use directories::ProjectDirs;
use crate::common::MyError;

pub use inforno_folio::db::*;

pub mod cache;
pub mod migrate;
pub mod protected;
pub mod shelf;
pub mod versions;
pub mod watch;

/// Where Inforno creates new Folios unless told otherwise:
/// `<data_dir>/folios`. A Folio can live anywhere; a Realm links to each
/// one by absolute path.
pub fn folios_dir() -> Option<PathBuf> {
    ProjectDirs::from("", "", "inforno").map(|d| d.data_dir().join("folios"))
}

/// The path of a Folio called `name` in `folios_dir()`, adding `.rno` when
/// it's missing. `name` must be a plain file name: a separator, `.` or
/// `..` could take the path outside the folios directory.
pub fn folio_path_for(name: &str) -> Result<PathBuf, MyError> {
    let name = name.trim();
    let file = if name.ends_with(".rno") { name.to_string() } else { format!("{}.rno", name) };
    if file == ".rno" || !crate::realm::is_safe_path_component(&file) {
        return Err(MyError::FolioName);
    }
    folios_dir().map(|dir| dir.join(file)).ok_or(MyError::ProjectDir)
}

// Helper to securely find the user's home folio file
pub fn get_home_folio_path() -> Option<PathBuf> {
    if let Some(proj_dirs) = ProjectDirs::from("", "", "inforno") {
        let file_path = PathBuf::from(proj_dirs.data_dir()).join("info.rno");
        if file_path.exists() {
            return Some(file_path);
        }
    }
    None
}

/// Opens the Folio at `path`, creating it, and its directory, if needed.
/// A newly created Folio can start with a copy of the home Folio's presets;
/// an existing one is left as it is.
pub fn init_folio(path: &Path, copy_presets: bool) -> Result<(), MyError> {
    let is_new = !path.exists();

    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|_| MyError::FolioDir)?;
    }

    // Open/create the Folio database
    let new_conn = connect_folio_db(path)?;

    // If the user wants presets, fetch them from the home DB
    if is_new && copy_presets {
        if let Some(home_path) = get_home_folio_path().filter(|home| home.as_path() != path) {
            if let Ok(home_conn) = connect_folio_db(&home_path) {
                if let Ok(presets) = load_model_presets_vec(&home_conn) {
                    for mut preset in presets {
                        preset.id = 0; // Set to 0 so `save_model_preset` treats it as a brand new insert!
                        let _ = save_model_preset(&new_conn, &mut preset);
                    }
                }
            }
        }
    }
    Ok(())
}

/// Where the Home Folio lives, `<data_dir>/info.rno`, whether or not it
/// exists yet.
pub fn home_folio_file() -> Option<PathBuf> {
    ProjectDirs::from("", "", "inforno").map(|d| d.data_dir().join("info.rno"))
}

/// `folio` if one is given, otherwise the Home Folio's path, creating the
/// directory it goes in.
pub fn folio_or_home_path(folio: &Option<PathBuf>) -> Result<PathBuf, MyError> {
    if let Some(folio) = folio {
        return Ok(folio.clone());
    }
    let path = home_folio_file().ok_or(MyError::ProjectDir)?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|_| MyError::ProjectDir)?;
    }
    Ok(path)
}

/// Opens the Folio at `folio`, creating the current schema if it has none.
/// A Folio in another format is refused before anything is written to it
/// (`prepare_folio`); `migrate::convert_legacy_folio` converts the older ones.
/// An `.rni` is refused: SQLite would read an encrypted Folio as a damaged
/// database, or create a plaintext one at that path. `protected` opens it.
pub fn connect_folio_db(folio: &Path) -> Result<Connection, MyError> {
    if protected::is_encrypted(folio) {
        return Err(MyError::EncryptedFolio);
    }
    let conn = Connection::open(folio)?;
    prepare_folio(&conn)?;
    Ok(conn)
}

/// Opens the Folio at `folio` only for reading, for the reading mode. SQLite can't
/// write to the file then, and nothing is created if it is missing or empty. After a
/// program stopped in the middle of writing, SQLite has to repair the file before
/// anyone can read it, so that is refused with `InterruptedFolio`.
pub fn read_folio_db(folio: &Path) -> Result<Connection, MyError> {
    if protected::is_encrypted(folio) {
        return Err(MyError::EncryptedFolio);
    }
    let conn = Connection::open_with_flags(folio, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    prepare_reading(&conn).map_err(|e| match e {
        MyError::Database(e) if needs_repair(&e) => MyError::InterruptedFolio,
        e => e,
    })?;
    Ok(conn)
}

fn needs_repair(error: &rusqlite::Error) -> bool {
    error.sqlite_error().is_some_and(|e| {
        [ffi::SQLITE_READONLY_ROLLBACK, ffi::SQLITE_READONLY_RECOVERY].contains(&e.extended_code.get())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Everything in the folder: names, bytes and times.
    fn state(dir: &Path) -> Vec<(std::ffi::OsString, Vec<u8>, std::time::SystemTime)> {
        let mut all: Vec<_> = fs::read_dir(dir).unwrap().flatten()
            .map(|e| (e.file_name(), fs::read(e.path()).unwrap(), e.metadata().unwrap().modified().unwrap())).collect();
        all.sort();
        all
    }

    #[test]
    fn reading_a_folio_never_writes() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        let writer = connect_folio_db(&at("good.rno")).unwrap();
        writer.execute_batch("INSERT INTO rno_chat (id, title) VALUES (1, 'found')").unwrap();
        fs::write(at("empty.rno"), b"").unwrap();
        fs::write(at("secret.rni"), b"RNI\0and more, all of it encrypted").unwrap();
        Connection::open(at("other.rno")).unwrap().execute_batch("CREATE TABLE notes (text)").unwrap();
        let before = state(dir.path());

        let conn = read_folio_db(&at("good.rno")).unwrap();
        assert_eq!(fetch_chat_titles(&conn).unwrap()[0].title, "found");
        for sql in ["DELETE FROM rno_chat", "CREATE TABLE mine (a)", "PRAGMA user_version = 3", "VACUUM"] {
            assert!(conn.execute_batch(sql).is_err(), "{sql}");
        }
        // Not even if someone switches the other lock off.
        conn.pragma_update(None, "query_only", false).unwrap();
        assert!(conn.execute_batch("DELETE FROM rno_chat").is_err());
        for name in ["empty.rno", "other.rno"] {
            assert!(matches!(read_folio_db(&at(name)), Err(MyError::NoFolio)), "{name}");
        }
        assert!(matches!(read_folio_db(&at("secret.rni")), Err(MyError::EncryptedFolio)));
        assert!(read_folio_db(&at("gone.rno")).is_err());
        assert_eq!(state(dir.path()), before);
        // It shows what others write, and doesn't keep them from it.
        writer.execute_batch("UPDATE rno_chat SET title = 'changed'").unwrap();
        assert_eq!(fetch_chat_titles(&conn).unwrap()[0].title, "changed");
    }

    #[test]
    fn an_interrupted_folio_is_repaired_only_for_editing() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        // Copied in the middle of a transaction, as a crash would leave them.
        let conn = connect_folio_db(&at("open.rno")).unwrap();
        conn.execute_batch("INSERT INTO rno_chat (id, title) VALUES (1, 'before'); PRAGMA cache_size = 2;
            BEGIN; UPDATE rno_chat SET title = 'half'; CREATE TABLE much (a)").unwrap();
        for _ in 0..200 { conn.execute_batch("INSERT INTO much VALUES (randomblob(3000))").unwrap(); }
        fs::copy(at("open.rno"), at("crashed.rno")).unwrap();
        fs::copy(at("open.rno-journal"), at("crashed.rno-journal")).unwrap();
        conn.execute_batch("ROLLBACK").unwrap();
        drop(conn);

        let before = state(dir.path());
        assert!(matches!(read_folio_db(&at("crashed.rno")), Err(MyError::InterruptedFolio)));
        assert_eq!(state(dir.path()), before);
        assert_eq!(fetch_chat_titles(&connect_folio_db(&at("crashed.rno")).unwrap()).unwrap()[0].title, "before");
        assert_eq!(fetch_chat_titles(&read_folio_db(&at("crashed.rno")).unwrap()).unwrap()[0].title, "before");
    }
}
