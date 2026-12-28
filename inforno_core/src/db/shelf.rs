//! What the "Folios" panel lists on this device: folders that were added, and
//! Folios that were opened from elsewhere. Only places are kept, nothing about
//! what is in a file. No Folio is opened for the list, so it can't tell, or
//! show, which ones are encrypted or damaged.
use std::{
    fs::{self, File},
    io,
    path::{Path, PathBuf},
};
use serde::{Deserialize, Serialize};
use super::protected::{self, is_same_file};

const RECENT: usize = 10;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Shelf {
    pub folders: Vec<PathBuf>,
    /// The last one opened comes first.
    pub recent: Vec<PathBuf>,
}

/// Where the list is kept: a file of its own, because the app's settings are
/// written by each window as a whole.
pub fn file() -> Option<PathBuf> {
    directories::ProjectDirs::from("", "", "inforno").map(|d| d.data_dir().join("folio_list.json"))
}

pub fn load(file: &Path) -> Shelf {
    fs::read(file).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
}

/// Change the list as it is in the file now, so that what another window did
/// stays.
pub fn change(file: &Path, change: impl FnOnce(&mut Shelf)) -> io::Result<()> {
    if let Some(folder) = file.parent() {
        fs::create_dir_all(folder)?;
    }
    let guard = File::create(file.with_extension("lock"))?;
    let _ = guard.lock(); // some file systems have no locks
    let mut shelf = match fs::read(file) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Shelf::default(),
        bytes => serde_json::from_slice(&bytes?).unwrap_or_else(|_| {
            // Damaged by something else: keep it for a look, and begin again.
            let _ = fs::rename(file, file.with_extension("json.bak"));
            Shelf::default()
        }),
    };
    let before = shelf.clone();
    change(&mut shelf);
    if shelf != before {
        protected::atomic_write(file, &serde_json::to_vec_pretty(&shelf)?)?;
    }
    Ok(())
}

impl Shelf {
    pub fn add_folder(&mut self, folder: &Path) {
        if !self.folders.iter().any(|f| is_same_file(f, folder)) {
            self.folders.push(folder.to_owned());
        }
    }

    /// `folio` was opened. `own` is Inforno's own folder, which is always listed.
    pub fn opened(&mut self, folio: &Path, own: Option<&Path>) {
        self.recent.retain(|f| f != folio);
        if !self.lists_folder_of(folio, own) {
            self.recent.insert(0, folio.to_owned());
            self.recent.truncate(RECENT);
        }
    }

    /// Whether `folio` appears in the group of its folder already.
    pub fn lists_folder_of(&self, folio: &Path, own: Option<&Path>) -> bool {
        folio.parent().is_some_and(|folder| {
            self.folders.iter().map(PathBuf::as_path).chain(own).any(|f| is_same_file(f, folder))
        })
    }
}

/// The Folios right in `folder`, by their names alone. Not those in folders
/// below it, and no hidden files.
pub fn folios_in(folder: &Path) -> io::Result<Vec<PathBuf>> {
    let mut found: Vec<PathBuf> = fs::read_dir(folder)?.flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension().is_some_and(|e| e.eq_ignore_ascii_case("rno") || e.eq_ignore_ascii_case(protected::EXTENSION))
                && !path.file_name().is_some_and(|name| name.as_encoded_bytes().starts_with(b"."))
                && path.is_file()
        })
        .collect();
    // The ending comes last, so that it never decides more than a tie.
    found.sort_by_cached_key(|path| (path.file_stem().map(|s| s.to_string_lossy().to_lowercase()), path.clone()));
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listed(folder: &Path) -> Vec<String> {
        folios_in(folder).unwrap().iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect()
    }

    #[test]
    fn a_folder_lists_folios_by_name_and_opens_none() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["beta.rno", "Alpha.RNO", "Мои заметки.rno", "damaged.rno", "secret.rne", ".hidden.rno",
                     ".x.rno.123.inforno-tmp", "notes.txt", "beta.rno-journal", "rno"] {
            fs::write(dir.path().join(name), b"not a Folio at all").unwrap();
        }
        fs::create_dir(dir.path().join("folder.rno")).unwrap();
        fs::write(dir.path().join("folder.rno/below.rno"), b"").unwrap();
        let before: Vec<_> = fs::read_dir(dir.path()).unwrap().flatten().map(|e| e.metadata().unwrap().modified().unwrap()).collect();
        assert_eq!(listed(dir.path()), ["Alpha.RNO", "beta.rno", "damaged.rno", "secret.rne", "Мои заметки.rno"]);
        let after: Vec<_> = fs::read_dir(dir.path()).unwrap().flatten().map(|e| e.metadata().unwrap().modified().unwrap()).collect();
        assert_eq!(before, after, "looking changes nothing");
        let gone = dir.path().join("gone");
        assert!(folios_in(&gone).is_err());
    }

    #[test]
    fn windows_that_change_the_list_at_once_lose_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("data/folio_list.json");
        std::thread::scope(|scope| {
            for i in 0..8 {
                let (file, dir) = (&file, dir.path());
                scope.spawn(move || {
                    for j in 0..5 {
                        change(file, |s| s.add_folder(&dir.join(format!("{i}_{j}")))).unwrap();
                    }
                });
            }
        });
        assert_eq!(load(&file).folders.len(), 40);
        change(&file, |s| s.folders.clear()).unwrap();
        assert_eq!(load(&file), Shelf::default());
    }

    #[test]
    fn recent_has_only_folios_from_elsewhere() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        for name in ["own", "added", "else"] { fs::create_dir(at(name)).unwrap(); }
        let own = at("own");
        let mut shelf = Shelf::default();
        shelf.add_folder(&at("added"));
        shelf.add_folder(&at("else/../added"));
        assert_eq!(shelf.folders.len(), 1, "the same folder");
        for name in ["own/a.rno", "added/b.rno", "else/c.rno", "else/d.rno", "else/c.rno"] {
            shelf.opened(&at(name), Some(&own));
        }
        assert_eq!(shelf.recent, [at("else/c.rno"), at("else/d.rno")]);
        for i in 0..20 { shelf.opened(&at(&format!("else/{i}.rno")), Some(&own)); }
        assert_eq!((shelf.recent.len(), &shelf.recent[0]), (10, &at("else/19.rno")));
    }

    #[test]
    fn a_damaged_list_is_put_aside() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("folio_list.json");
        fs::write(&file, b"{ damaged").unwrap();
        assert_eq!(load(&file), Shelf::default());
        change(&file, |s| s.add_folder(dir.path())).unwrap();
        assert_eq!(load(&file).folders, [dir.path()]);
        assert_eq!(fs::read(dir.path().join("folio_list.json.bak")).unwrap(), b"{ damaged");
    }
}
