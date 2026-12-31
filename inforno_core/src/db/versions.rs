//! What this device remembers about encrypted Folios, section 6 of
//! `inforno_rni/FORMAT_RNI.md`: the newest save that it has seen in each file,
//! and for each container the newest of every version that has gone its own way.
//! With it, an older or forged file is noticed. No key, no code and no text.
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io,
    path::{Path, PathBuf},
};
use inforno_rni::{Older, Seen, Session};
use serde::{Deserialize, Serialize};
use super::protected::atomic_write;

const FORMAT: u32 = 1;

/// The record of this device, in a file of its own that all windows share.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Memory(PathBuf);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Record {
    format: u32,
    /// By container ID.
    #[serde(default)]
    containers: BTreeMap<String, Container>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Container {
    newest: Vec<String>,
    files: BTreeMap<String, String>,
}

impl Default for Record {
    fn default() -> Self {
        Self { format: FORMAT, containers: BTreeMap::new() }
    }
}

fn seen(text: &String) -> Option<Seen> {
    Seen::from_bytes(&hex::decode(text).ok()?).ok()
}

fn written(seen: &Seen) -> String {
    hex::encode(seen.to_bytes())
}

/// One name for each file, however its path was given.
fn place(path: &Path) -> String {
    path.canonicalize().unwrap_or_else(|_| path.to_owned()).to_string_lossy().into_owned()
}

impl Memory {
    pub fn new(file: PathBuf) -> Self {
        Self(file)
    }

    pub fn of_this_device() -> Option<Self> {
        directories::ProjectDirs::from("", "", "inforno").map(|d| Self(d.data_dir().join("folio_versions.json")))
    }

    /// None if a newer Inforno wrote it. One that is damaged counts as empty.
    fn read(&self) -> io::Result<Option<Record>> {
        let record = match fs::read(&self.0) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Record::default(),
            bytes => match serde_json::from_slice::<serde_json::Value>(&bytes?) {
                Ok(value) if value["format"].as_u64().is_some_and(|format| format > FORMAT.into()) => return Ok(None),
                value => value.and_then(serde_json::from_value).unwrap_or_default(),
            },
        };
        Ok(Some(record))
    }

    /// Whether the file at `path`, which `session` has just opened, is an older
    /// or a separate version. Without a record there is nothing to compare.
    pub fn judge(&self, path: &Path, session: &Session) -> Option<Older> {
        let record = self.read().ok()??;
        let container = record.containers.get(&hex::encode(session.container_id()))?;
        let own = container.files.get(&place(path)).and_then(seen);
        let newest: Vec<_> = container.newest.iter().filter_map(seen).collect();
        session.judge(own.as_ref(), &newest)
    }

    /// The file at `path` has the newest save of `session`. `saved` means that it
    /// was just stored there. If this fails, the device only notices less later.
    pub fn remember(&self, path: &Path, session: &Session, saved: bool) -> io::Result<()> {
        self.change(path, session.container_id(), |container| {
            let known: Vec<_> = container.newest.iter().filter_map(seen).collect();
            container.newest = session.newest(&known, saved).iter().map(written).collect();
            session.seen()
        })
    }

    /// The app has made a copy at `path` of the file with this state.
    pub fn remember_copy(&self, path: &Path, seen: &Seen) -> io::Result<()> {
        self.change(path, seen.container_id(), |_| seen.clone())
    }

    /// Change the record as it is in the file now, so that what another window
    /// did stays.
    fn change(&self, path: &Path, id: [u8; 16], change: impl FnOnce(&mut Container) -> Seen) -> io::Result<()> {
        if let Some(folder) = self.0.parent() {
            fs::create_dir_all(folder)?;
        }
        let guard = File::create(self.0.with_extension("lock"))?;
        let _ = guard.lock(); // some file systems have no locks
        let Some(mut record) = self.read()? else { return Ok(()) };
        let before = record.clone();
        let (id, place) = (hex::encode(id), place(path));
        // There is only one file at a place.
        for (_, other) in record.containers.iter_mut().filter(|(other, _)| **other != id) {
            other.files.remove(&place);
        }
        let container = record.containers.entry(id).or_default();
        let seen = change(container);
        container.files.insert(place, written(&seen));
        if record != before {
            atomic_write(&self.0, &serde_json::to_vec_pretty(&record)?)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
