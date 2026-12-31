//! The desktop's side of the Folio database: where Folios live on disk, and
//! opening them. The schema and every query are in `inforno_folio::db`,
//! re-exported here.

use std::{fs, path::{Path, PathBuf}};
use rusqlite::Connection;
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
