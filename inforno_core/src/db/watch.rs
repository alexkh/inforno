//! Notices what others do to the file of an open plain Folio: another window
//! that writes to it, or a program that replaces, moves or deletes it.
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, atomic::{AtomicBool, AtomicU8, Ordering}},
    time::Duration,
};
use rusqlite::{Connection, OpenFlags};

const EVERY: Duration = Duration::from_secs(1);

/// What became of the file under the Folio's path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Same,
    /// Another file is there now, as after a sync. Only Unix allows this
    /// while a program has the old one open.
    Replaced,
    Gone,
}

#[derive(Default)]
struct Shared {
    /// Someone wrote, perhaps this window itself.
    written: AtomicBool,
    place: AtomicU8,
}

/// Watches until it is dropped. A thread looks once a second, so that an idle
/// window has nothing to do.
pub struct Watch {
    folio: PathBuf,
    /// SQLite's count of the changes that didn't come from the window's own
    /// connection, when the window last read the Folio.
    version: i64,
    shared: Arc<Shared>,
}

/// It changes when another connection has written, never for its own changes.
fn version(conn: &Connection) -> rusqlite::Result<i64> {
    conn.query_row("PRAGMA data_version", [], |row| row.get(0))
}

fn open(folio: &Path) -> rusqlite::Result<Connection> {
    Connection::open_with_flags(folio, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)
}

#[cfg(unix)]
fn identity(folio: &Path) -> io::Result<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    fs::metadata(folio).map(|m| (m.dev(), m.ino()))
}

#[cfg(not(unix))]
fn identity(folio: &Path) -> io::Result<()> {
    fs::metadata(folio).map(|_| ())
}

impl Watch {
    /// Watch `folio`, which the window has open as `conn`. `wake` is called
    /// from the thread when there may be something new.
    pub fn new(folio: &Path, conn: &Connection, wake: impl Fn() + Send + 'static) -> rusqlite::Result<Self> {
        Self::looking(folio, conn, EVERY, wake)
    }

    fn looking(folio: &Path, conn: &Connection, every: Duration, wake: impl Fn() + Send + 'static) -> rusqlite::Result<Self> {
        let shared = Arc::new(Shared::default());
        let watch = Self { folio: folio.to_owned(), version: version(conn)?, shared: shared.clone() };
        let (window, folio, first) = (Arc::downgrade(&shared), folio.to_owned(), identity(folio).ok());
        drop(shared);
        std::thread::spawn(move || {
            let mut reader = None;
            let mut seen = None;
            let mut before = Place::Same;
            while let Some(shared) = window.upgrade() {
                if reader.is_none() {
                    reader = open(&folio).ok();
                    seen = None;
                }
                let mut news = false;
                match reader.as_ref().map(version) {
                    Some(Ok(now)) if seen != Some(now) => {
                        seen = Some(now);
                        shared.written.store(true, Ordering::Release);
                        news = true;
                    }
                    Some(Err(_)) => reader = None,
                    _ => {}
                }
                let place = match identity(&folio) {
                    Ok(now) if first.is_some_and(|first| first != now) => Place::Replaced,
                    Err(e) if e.kind() == io::ErrorKind::NotFound => Place::Gone,
                    _ => Place::Same,
                };
                // Some programs delete a file just before they write the new one.
                if place == before && shared.place.swap(place as u8, Ordering::Relaxed) != place as u8 {
                    news = true;
                }
                before = place;
                drop(shared);
                if news {
                    wake();
                }
                std::thread::sleep(every);
            }
        });
        Ok(watch)
    }

    pub fn folio(&self) -> &Path {
        &self.folio
    }

    /// Whether another window or program has written since the last call. This
    /// costs nothing while nobody writes.
    pub fn changed(&mut self, conn: &Connection) -> bool {
        if !self.shared.written.swap(false, Ordering::Acquire) {
            return false;
        }
        match version(conn) {
            Ok(now) => std::mem::replace(&mut self.version, now) != now,
            Err(_) => {
                self.shared.written.store(true, Ordering::Release); // locked: ask again
                false
            }
        }
    }

    pub fn place(&self) -> Place {
        match self.shared.place.load(Ordering::Relaxed) {
            p if p == Place::Replaced as u8 => Place::Replaced,
            p if p == Place::Gone as u8 => Place::Gone,
            _ => Place::Same,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::connect_folio_db;
    use std::{sync::mpsc::{Receiver, channel}, time::Instant};

    const SOON: Duration = Duration::from_millis(10);

    fn watched(dir: &Path) -> (PathBuf, Connection, Watch, Receiver<()>) {
        let path = dir.join("notes.rno");
        let conn = connect_folio_db(&path).unwrap();
        let (tx, rx) = channel();
        let watch = Watch::looking(&path, &conn, SOON, move || { let _ = tx.send(()); }).unwrap();
        (path, conn, watch, rx)
    }

    fn within_seconds(mut done: impl FnMut() -> bool) -> bool {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(5) {
            if done() { return true; }
            std::thread::sleep(SOON);
        }
        false
    }

    // A small id. A random one would raise the ids of every other test in this process.
    const WRITE: &str = "INSERT INTO rno_chat(id, title) SELECT ifnull(max(id), 0) + 1, 'x' FROM rno_chat";

    #[test]
    fn it_notices_others_and_not_itself() {
        let dir = tempfile::tempdir().unwrap();
        let (path, conn, mut watch, wake) = watched(dir.path());
        let quiet = |watch: &mut Watch| (0..20).all(|_| { std::thread::sleep(SOON); !watch.changed(&conn) });
        assert!(quiet(&mut watch), "nothing happened yet");
        conn.execute(WRITE, []).unwrap();
        assert!(quiet(&mut watch), "its own change");
        let other = connect_folio_db(&path).unwrap();
        for _ in 0..2 {
            assert!(quiet(&mut watch), "opening isn't writing");
            while wake.try_recv().is_ok() {}
            other.execute(WRITE, []).unwrap();
            assert!(wake.recv_timeout(Duration::from_secs(5)).is_ok());
            assert!(within_seconds(|| watch.changed(&conn)));
        }
        assert_eq!(watch.place(), Place::Same);
    }

    #[test]
    fn it_notices_a_file_that_goes_and_comes_back() {
        let dir = tempfile::tempdir().unwrap();
        let (path, conn, watch, wake) = watched(dir.path());
        let aside = dir.path().join("aside.rno");
        drop(wake);
        fs::rename(&path, &aside).unwrap();
        assert!(within_seconds(|| watch.place() == Place::Gone));
        #[cfg(unix)]
        {
            fs::copy(&aside, &path).unwrap();
            assert!(within_seconds(|| watch.place() == Place::Replaced));
        }
        fs::rename(&aside, &path).unwrap();
        assert!(within_seconds(|| watch.place() == Place::Same));
        drop(conn);
    }

    #[test]
    fn it_ends_with_the_window() {
        let dir = tempfile::tempdir().unwrap();
        let (_path, _conn, watch, wake) = watched(dir.path());
        drop(watch);
        assert!(within_seconds(|| matches!(wake.try_recv(), Err(std::sync::mpsc::TryRecvError::Disconnected))));
    }
}
