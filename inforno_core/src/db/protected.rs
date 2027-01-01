//! Encrypted Folios on disk (`.rni`, see `inforno_rni/FORMAT_RNI.md`).
//!
//! The decrypted Folio lives only in an in-memory SQLite connection, whose
//! journal and temporary storage stay in memory. A file only ever receives a
//! complete container, written beside it and atomically renamed over it.
//! Plaintext is never created at an `.rni` path.
use std::{
    fs::{self, File, Permissions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, atomic::{AtomicBool, Ordering}},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use inforno_folio::image;
pub use inforno_folio::image::{LARGE, OpenError, is_memory};
use inforno_rni::{Change, Compared, Kind, Prepared, Seen, Session, credential, inspect};
pub use inforno_rni::{Error as RniError, Locator, Older, Role};
use rusqlite::{Connection, OpenFlags, backup::{Backup, StepResult}};
use tempfile::NamedTempFile;
use zeroize::Zeroizing;
use super::versions::Memory;

pub const EXTENSION: &str = "rni";
const MAGIC: &[u8; 4] = b"RNI\0";
const SQLITE: &[u8; 16] = b"SQLite format 3\0";
/// The visible start of a container.
const START: usize = 64;
/// Temporary files are written beside the destination and end with this.
const TEMPORARY: &str = ".inforno-tmp";

#[derive(Debug, thiserror::Error)]
pub enum ProtectedError {
    #[error("{0}")]
    Io(#[from] io::Error),
    #[error("{0}")]
    Rni(#[from] RniError),
    #[error("{0}")]
    Folio(#[from] OpenError),
    #[error("{0}")]
    Sqlite(#[from] rusqlite::Error),
    /// Someone else replaced the file since it was opened or last saved.
    #[error("another program changed the file since it was opened")]
    Conflict,
    /// A copy was asked for at the place of the open Folio's own file.
    #[error("this is the open Folio's own file")]
    SameFile,
    /// Nothing is saved into an older or separate version until the person
    /// continues from it.
    #[error("an older or separate version")]
    Older,
    /// The owner changed the coauthors elsewhere, and someone who isn't one any
    /// more has saved in this version.
    #[error("the newer member list doesn't know everyone who saved here")]
    Coauthors,
    /// The other thing that an `.rni` can be.
    #[error("collections can't be opened yet")]
    Collection,
}

type Result<T> = std::result::Result<T, ProtectedError>;

fn has_extension(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case(EXTENSION))
}

fn starts_with(path: &Path, start: &[u8]) -> bool {
    let mut bytes = vec![0; start.len()];
    File::open(path).and_then(|mut f| f.read_exact(&mut bytes)).is_ok() && bytes == start
}

/// An `.rni` name, or a file that starts like a container. SQLite never gets
/// one of these: it would create a plain file at a path that is still free.
pub fn is_encrypted(path: &Path) -> bool {
    has_extension(path) || starts_with(path, MAGIC)
}

/// A collection, encrypted or not. The first bytes say so, before anyone is
/// asked for a code. What is wrong with a file is found out when it's opened.
pub fn is_collection(path: &Path) -> bool {
    matches!(read_start(path), Err(ProtectedError::Collection))
}

/// `path` with the given extension, unless it already has it.
pub fn with_extension(path: &Path, extension: &str) -> PathBuf {
    if path.extension().is_some_and(|e| e.eq_ignore_ascii_case(extension)) {
        path.to_owned()
    } else {
        let mut name = path.as_os_str().to_owned();
        name.push(".");
        name.push(extension);
        PathBuf::from(name)
    }
}

/// New credentials, shown once. Inforno never stores them.
#[derive(Default)]
pub struct Secrets {
    pub code: Option<Zeroizing<String>>,
    pub rnikey: Option<Zeroizing<String>>,
    pub words: Option<Zeroizing<String>>,
}

impl Secrets {
    fn recovery(key: &[u8; 32]) -> Self {
        Self {
            code: None,
            rnikey: Some(credential::recovery_code(key)),
            words: Some(credential::recovery_words(key)),
        }
    }
}

/// New credentials. They open nothing until a container saved with them has
/// been stored, so cancelling changes nothing.
pub struct Pending {
    keys: Keys,
    pub secrets: Secrets,
}

enum Keys {
    /// For a Folio in a container of its own.
    New(Prepared),
    /// For the container of the open Folio.
    Changed(Change),
}

/// A new container with a fresh access code and recovery key. Runs Argon2id.
pub fn new_credentials() -> Result<Pending> {
    let code = credential::access_code()?;
    let (prepared, key) = Session::create(Kind::Folio, &code)?;
    let mut secrets = Secrets::recovery(&key);
    secrets.code = Some(code);
    Ok(Pending { keys: Keys::New(prepared), secrets })
}

/// Unix seconds, for the list of saves. Nothing is decided by them.
fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs() as i64)
}

/// The start of a container that holds a Folio, and the rest of the file.
/// Everything that can be refused by its start is refused here.
fn read_start(path: &Path) -> Result<(Vec<u8>, File)> {
    let mut file = File::open(path)?;
    let length = file.metadata()?.len();
    let mut start = Vec::with_capacity(START);
    Read::by_ref(&mut file).take(START as u64).read_to_end(&mut start)?;
    if has_extension(path) && start.starts_with(SQLITE) || inspect(&start, length)?.kind == Kind::Collection {
        return Err(ProtectedError::Collection);
    }
    Ok((start, file))
}

/// A container that holds a Folio. A file that isn't one, or claims another
/// length than it has, is refused before the rest is read.
fn read_container(path: &Path) -> Result<Vec<u8>> {
    let (mut bytes, mut file) = read_start(path)?;
    file.read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Bytes that are new with each save, so they name one save.
type Stamp = [u8; 24];

fn stamp(file: &[u8]) -> Option<Stamp> {
    let overview = inspect(file, file.len() as u64).ok()?;
    file.get(overview.stamp())?.try_into().ok()
}

// Keep the guard alive through the rename. On Unix the lock stays on
// the old inode, so always read the stamp by *path* after acquiring it.
// Never wait for another writer on the UI thread.
#[cfg(not(windows))]
fn writer(path: &Path) -> Result<File> {
    let file = match File::open(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(ProtectedError::Conflict),
        result => result?,
    };
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(std::fs::TryLockError::WouldBlock) => Err(ProtectedError::Conflict),
        Err(std::fs::TryLockError::Error(e)) => Err(e.into()),
    }
}

// Windows locks on the container would block readers. Use an exclusive,
// delete-on-close companion instead. A crash closes the handle too.
#[cfg(windows)]
fn writer(path: &Path) -> Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x04000000;
    let guard = directory(path).join(format!("{}inforno-writing", temporary_prefix(path)?));
    match File::options().write(true).create_new(true).share_mode(0)
        .custom_flags(FILE_FLAG_DELETE_ON_CLOSE).open(guard)
    {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Err(ProtectedError::Conflict),
        result => Ok(result?),
    }
}

/// Which container this is, and which credentials open it. Both are readable
/// without any credential.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    /// Stays the same for the life of the container. New keys make another one.
    pub id: [u8; 16],
    /// One for each access code and recovery key. A new one gets another
    /// locator, so older versions of the file have others.
    pub locators: Vec<Locator>,
}

impl Identity {
    /// The identity of the container at `path`, from its first 1 MiB at most.
    /// Only lengths are checked. Whether it is genuine shows when it's opened.
    pub fn read(path: &Path) -> Result<Self> {
        let (mut head, file) = read_start(path)?;
        let overview = inspect(&head, file.metadata()?.len())?;
        file.take((overview.head() - head.len()) as u64).read_to_end(&mut head)?;
        Ok(Self { id: overview.id, locators: overview.locators(&head)? })
    }
}

/// The stamp of the save in a file. None if there is no complete container.
fn stamp_on_disk(path: &Path) -> Result<Option<Stamp>> {
    let (start, mut file) = match read_start(path) {
        Ok(read) => read,
        Err(ProtectedError::Io(e)) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
        Err(_) => return Ok(None),
    };
    let Ok(overview) = inspect(&start, file.metadata()?.len()) else { return Ok(None) };
    let mut stamp = Stamp::default();
    file.seek(SeekFrom::Start(overview.stamp().start as u64))?;
    file.read_exact(&mut stamp)?;
    Ok(Some(stamp))
}

fn temporary_prefix(path: &Path) -> io::Result<String> {
    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    Ok(format!(".{}.", name.to_string_lossy()))
}

fn directory(path: &Path) -> &Path {
    path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."))
}

/// A temporary file beside `path`, private to the user. It is removed when
/// dropped, unless `replace` put it at `path`.
fn temporary(path: &Path) -> io::Result<NamedTempFile> {
    tempfile::Builder::new()
        .prefix(&temporary_prefix(path)?)
        .suffix(TEMPORARY)
        .tempfile_in(directory(path))
}

/// Whether both paths lead to the same file.
pub fn is_same_file(a: &Path, b: &Path) -> bool {
    a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

/// Write `bytes` beside `path`, sync, rename over `path` and sync the folder.
/// A crash leaves either the old file or the new one, never a mix. A new
/// file is private to the user; a replaced one keeps its permissions. The
/// temporary file is removed on failure.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = temporary(path)?;
    // Keep an active temporary file distinguishable from a crash remnant,
    // including when Save As writes into a different directory.
    file.as_file().lock()?;
    if let Ok(existing) = fs::metadata(path) {
        file.as_file().set_permissions(existing.permissions())?;
    }
    file.write_all(bytes)?;
    replace(file, path)
}

/// Sync a complete temporary file, rename it over `path` and sync the folder.
fn replace(file: NamedTempFile, path: &Path) -> io::Result<()> {
    file.as_file().sync_all()?;
    #[cfg(test)]
    tests::before_replace(path);
    file.persist(path).map_err(|e| e.error)?;
    #[cfg(unix)]
    {
        // Some file systems cannot sync a folder. The rename has happened.
        if let Ok(folder) = File::open(directory(path)) {
            let _ = folder.sync_all();
        }
    }
    Ok(())
}

/// Remove temporary files an interrupted save left beside `path`. They only
/// ever hold complete containers or plain copies the user asked for.
fn sweep(path: &Path) {
    let Ok(prefix) = temporary_prefix(path) else { return };
    let Ok(entries) = fs::read_dir(directory(path)) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with(&prefix) && name.ends_with(TEMPORARY) {
            if let Ok(temp) = File::open(entry.path()) && temp.try_lock().is_ok() {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
}

/// A plain `.rno` copy of an open Folio, from its [`image_of`], written atomically. Only
/// on request.
pub fn store_plain(path: &Path, image: &[u8]) -> Result<()> {
    Ok(atomic_write(path, image)?)
}

/// How long another program may keep a plain Folio locked while it is copied.
const LOCKED: Duration = Duration::from_secs(10);

/// Copy the plain Folio `from`, open or not, to the file `to`, which may be on
/// another drive. SQLite copies page by page, so a large Folio never has to
/// fit in memory, and the copy is one state of it even if another window
/// writes meanwhile. `to` is replaced only by a complete copy and keeps its
/// permissions; a new file gets those of `from`. This can take a while, so
/// don't call it on the UI thread.
pub fn copy_plain(from: &Path, to: &Path) -> Result<()> {
    if is_same_file(from, to) {
        return Err(ProtectedError::SameFile);
    }
    let source = Connection::open_with_flags(from, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    copy_open(&source, to, || fs::metadata(from).map(|m| m.permissions()))
}

/// Copy the open plain Folio `source` to the file `to`, as `copy_plain` does.
/// This works even if the file of `source` was replaced or deleted.
pub fn copy_open(source: &Connection, to: &Path, permissions: impl FnOnce() -> io::Result<Permissions>) -> Result<()> {
    let file = temporary(to)?;
    let mut target = Connection::open_with_flags(file.path(), OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    // Only a complete copy is ever used, and `replace` syncs it.
    target.execute_batch("PRAGMA journal_mode=OFF; PRAGMA synchronous=OFF")?;
    let backup = Backup::new(source, &mut target)?;
    let mut moved = Instant::now();
    loop {
        match backup.step(1024)? {
            StepResult::Done => break,
            StepResult::More => moved = Instant::now(),
            _ if moved.elapsed() > LOCKED => return Err(io::Error::from(io::ErrorKind::TimedOut).into()),
            _ => std::thread::sleep(Duration::from_millis(20)),
        }
    }
    drop(backup);
    target.close().map_err(|(_, e)| e)?;
    let permissions = fs::metadata(to).map(|m| m.permissions()).or_else(|_| permissions());
    // Without either, it stays private to the user.
    if let Ok(permissions) = permissions {
        file.as_file().set_permissions(permissions)?;
    }
    replace(file, to)?;
    // A journal of the replaced file must never be applied to the new one.
    for ending in ["-journal", "-wal", "-shm"] {
        let mut name = to.as_os_str().to_owned();
        name.push(ending);
        let _ = fs::remove_file(name);
    }
    Ok(())
}

/// The complete image of an open Folio, wiped from memory when dropped.
pub fn image_of(conn: &mut Connection) -> Result<Zeroizing<Vec<u8>>> {
    Ok(Zeroizing::new(image::encode(conn)?))
}

/// A validated in-memory copy of any open Folio, for an encrypted copy.
pub fn memory_copy(conn: &mut Connection) -> Result<Connection> {
    let image = Zeroizing::new(image::encode(conn)?);
    Ok(image::decode(&image)?)
}

/// Looks once a second, on a thread of its own, whether someone else has saved
/// in the file of `folio`, and ends with it. Then the flag is set, once for each
/// save, and `wake` is called. Also when the save that is open here comes back.
pub fn watch(folio: &Arc<Mutex<Protected>>, wake: impl Fn() + Send + 'static) -> Arc<AtomicBool> {
    watch_every(Duration::from_secs(1), folio, wake)
}

fn watch_every(every: Duration, folio: &Arc<Mutex<Protected>>, wake: impl Fn() + Send + 'static) -> Arc<AtomicBool> {
    let (folio, news) = (Arc::downgrade(folio), Arc::new(AtomicBool::new(false)));
    let flag = news.clone();
    std::thread::spawn(move || {
        let mut noticed = None;
        while let Some(folio) = folio.upgrade() {
            // Busy means that it is being saved here.
            let known = folio.try_lock().ok().map(|folio| (folio.path.clone(), folio.stamp));
            drop(folio);
            if let Some((path, stamp)) = known
                && let Ok(now @ Some(_)) = stamp_on_disk(&path)
            {
                let news = if now == stamp {
                    // The save that is open here is no news, unless it comes back
                    // after another one.
                    noticed.take().is_some_and(|other| Some(other) != stamp)
                } else {
                    std::mem::replace(&mut noticed, now) != now
                };
                if news {
                    flag.store(true, Ordering::Release);
                    wake();
                }
            }
            std::thread::sleep(every);
        }
    });
    news
}

/// The unlocked `.rni` file behind an in-memory Folio.
pub struct Protected {
    path: PathBuf,
    session: Session,
    /// Which save is on disk, as far as this process knows.
    stamp: Option<Stamp>,
    /// The number of its member list. Each new credential raises it.
    list_number: u32,
    /// The state of the file with that stamp. The session can be ahead of it,
    /// after a save that couldn't be stored.
    seen: Seen,
    /// What this device remembers about encrypted Folios. None in tests.
    memory: Option<Memory>,
    /// This file isn't the version that the device knows.
    older: Option<Older>,
}

/// What another window, program or device has stored in the file of an open
/// Folio, ready to go on with.
pub struct Newer {
    session: Session,
    stamp: Option<Stamp>,
    older: Option<Older>,
}

/// What the file now says about whoever has this Folio open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Standing {
    /// None: their access has ended. The file only looks like it, since anyone who
    /// can write to the folder can make one like that. So nothing is ever deleted
    /// because of it.
    pub role: Option<Role>,
    /// Someone else has saved since it was opened or last saved here.
    pub newer: bool,
}

impl Protected {
    fn new(path: &Path, session: Session, file: &[u8]) -> Self {
        Self {
            path: path.to_owned(),
            stamp: stamp(file),
            list_number: session.list_number(),
            seen: session.seen(),
            session,
            memory: None,
            older: None,
        }
    }

    /// Compare the file, just opened or created, with what this device
    /// remembers, and remember it. From now on, every save is remembered too.
    pub fn known_to(mut self, memory: Option<Memory>) -> Self {
        self.older = memory.as_ref().and_then(|memory| memory.judge(&self.path, &self.session));
        self.memory = memory;
        self.remember();
        self
    }

    /// Set while this is an older or a separate version that nobody has
    /// continued from. Then nothing is saved into its file.
    pub fn older(&self) -> Option<Older> {
        self.older
    }

    /// Go on with an older or separate version, as with any other. Call
    /// `remember` afterwards, which writes a file.
    pub fn continue_here(&mut self) {
        self.older = None;
    }

    /// Remember the state of the file, unless it is an older version. If that
    /// fails, the device only notices less later.
    pub fn remember(&self) {
        if let (Some(memory), None) = (&self.memory, self.older) {
            let _ = memory.remember(&self.path, &self.session, false);
        }
    }

    /// Remember the save just written. Returns whether it has other
    /// credentials than the one before.
    fn stored(&mut self, file: &[u8]) -> bool {
        self.stamp = stamp(file);
        self.seen = self.session.seen();
        self.older = None;
        if let Some(memory) = &self.memory {
            let _ = memory.remember(&self.path, &self.session, true);
        }
        let before = std::mem::replace(&mut self.list_number, self.session.list_number());
        before != self.list_number
    }

    /// Decrypt `path` with an access code or either spelling of its recovery
    /// key. The image is validated before a connection is returned.
    pub fn open(path: &Path, text: &str) -> Result<(Connection, Self)> {
        let file = read_container(path)?;
        let credential = credential::parse(text)?;
        let (session, plain) = Session::open(&file, credential.unlock(), usize::MAX)?;
        let conn = image::decode(&plain)?;
        drop(plain);
        sweep(path);
        Ok((conn, Self::new(path, session, &file)))
    }

    /// Encrypt an in-memory Folio into a new file at `path`.
    pub fn create(path: &Path, pending: Pending, conn: &mut Connection) -> Result<Self> {
        Self::begin(path, pending, &image_of(conn)?)
    }

    /// The first save of a new container. `pending` is from [`new_credentials`].
    fn begin(path: &Path, pending: Pending, image: &[u8]) -> Result<Self> {
        let Keys::New(mut prepared) = pending.keys else { return Err(RniError::Other.into()) };
        let file = prepared.save(image, now())?;
        atomic_write(path, &file)?;
        Ok(Self::new(path, prepared.stored(), &file))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Whether `path` leads to this Folio's own file.
    pub fn is_at(&self, path: &Path) -> bool {
        is_same_file(&self.path, path)
    }

    /// As it is in the file, with the credentials of the last save.
    pub fn identity(&self) -> Identity {
        Identity { id: self.session.container_id(), locators: self.session.locators() }
    }

    /// Names the credential that opened this Folio, or the one that replaced
    /// another here last.
    pub fn locator(&self) -> Locator {
        self.session.locator()
    }

    /// What whoever unlocked it may do. The file can have another role for them by
    /// now, see `standing`.
    pub fn role(&self) -> Role {
        self.session.me().role
    }

    /// The nickname of whoever unlocked it.
    pub fn nickname(&self) -> &str {
        &self.session.me().name
    }

    /// Nobody can remove the owner from their own container. So a file without the
    /// owner is damaged or forged, whatever it looks like.
    fn or_forged(&self, error: RniError) -> RniError {
        if error == RniError::Ended && self.role() == Role::Owner { RniError::Damaged } else { error }
    }

    fn begin_save(&self) -> Result<File> {
        if self.role() == Role::Reader {
            return Err(RniError::ReadOnly.into());
        }
        if self.older.is_some() {
            return Err(ProtectedError::Older);
        }
        let guard = writer(&self.path)?;
        if stamp_on_disk(&self.path)? != self.stamp {
            return Err(ProtectedError::Conflict);
        }
        Ok(guard)
    }

    /// Save a complete image. Refuses if another program replaced the file.
    pub fn save(&mut self, image: &[u8]) -> Result<()> {
        let _guard = self.begin_save()?;
        let file = self.session.save(image, now())?;
        atomic_write(&self.path, &file)?;
        self.stored(&file);
        Ok(())
    }

    /// What someone else has stored in the file since it was opened or last
    /// saved here. No code is needed (5.6). None if it's still the same save.
    /// This changes nothing yet, because there may be edits by the time it's
    /// ready. `Conflict` means that the file isn't a later version of this one.
    pub fn newer(&self) -> Result<Option<(Connection, Newer)>> {
        let file = read_container(&self.path)?;
        if stamp(&file) == self.stamp { Ok(None) } else { self.follow(&file).map(Some) }
    }

    /// The file as it is now, also if nobody else has saved: for someone who drops
    /// what they changed here. Otherwise like `newer`.
    pub fn again(&self) -> Result<(Connection, Newer)> {
        self.follow(&read_container(&self.path)?)
    }

    fn follow(&self, file: &[u8]) -> Result<(Connection, Newer)> {
        let (session, image) = self.session.take_over(file, usize::MAX).map_err(|e| match e {
            RniError::OldList | RniError::Other => ProtectedError::Conflict,
            e => self.or_forged(e).into(),
        })?;
        if session.compare(&self.seen) != Compared::Fine {
            return Err(ProtectedError::Conflict);
        }
        let older = self.memory.as_ref().and_then(|memory| memory.judge(&self.path, &session));
        Ok((image::decode(&image)?, Newer { session, stamp: stamp(file), older }))
    }

    /// For someone who has changes here, and so can't go on with the file: what does
    /// it say about them? None if it says nothing, because it is gone, damaged, or
    /// not a later version of this one.
    pub fn standing(&self) -> Option<Standing> {
        let file = read_container(&self.path).ok()?;
        let newer = stamp(&file) != self.stamp;
        if !newer {
            return Some(Standing { role: Some(self.role()), newer });
        }
        match self.follow(&file) {
            Ok((_, there)) => Some(Standing { role: Some(there.session.me().role), newer }),
            Err(ProtectedError::Rni(RniError::Ended)) => Some(Standing { role: None, newer }),
            Err(_) => None,
        }
    }

    /// Go on with that version. Everything here must have been saved, or be given
    /// up. Returns whether it has other credentials. Call `remember` afterwards.
    pub fn go_on(&mut self, newer: Newer) -> bool {
        // It follows the version that is open. So it can only be an older one if
        // that was one. (Another window may have saved and remembered once more.)
        self.older = self.older.and(newer.older);
        (self.session, self.stamp) = (newer.session, newer.stamp);
        self.seen = self.session.seen();
        std::mem::replace(&mut self.list_number, self.session.list_number()) != self.list_number
    }

    /// Take over the members, codes and keys that another window or device
    /// stored in the file, so a copy cannot bring back an old code or someone
    /// who was removed. Only that, not its list of saves: the copy hasn't got
    /// their changes. An older file, for example one restored by a sync service,
    /// changes nothing. Nor does one that is gone, damaged or another Folio:
    /// Save As must still rescue the edits.
    ///
    /// It is an error if there is a newer list that this session can't take over.
    /// A copy with the old one would open with the codes of people who were
    /// removed. A copy in a container of its own still works.
    fn adopt_newer_members(&mut self) -> Result<()> {
        let Ok(file) = read_container(&self.path) else { return Ok(()) };
        match self.session.take_members(&file, usize::MAX).map_err(|e| self.or_forged(e)) {
            Err(RniError::Ended) => Err(RniError::Ended.into()),
            Err(RniError::Changed) => Err(ProtectedError::Coauthors),
            _ => Ok(()),
        }
    }

    /// Save to `path` and continue there. The old file stays as it is.
    /// Returns true if a credential was changed elsewhere, so that the new
    /// file opens with other credentials than this process used so far.
    /// Whoever may not save here may not do it there either.
    pub fn save_as(&mut self, path: &Path, image: &[u8]) -> Result<bool> {
        if self.is_at(path) {
            return self.save(image).map(|()| false);
        }
        self.adopt_newer_members()?;
        let file = self.session.save(image, now())?;
        atomic_write(path, &file)?;
        self.path = path.to_owned();
        Ok(self.stored(&file))
    }

    /// A copy of the file, as last saved, at `path`. This one stays open.
    pub fn save_copy(&self, path: &Path) -> Result<()> {
        if self.is_at(path) {
            return Err(ProtectedError::SameFile);
        }
        let file = read_container(&self.path)?;
        atomic_write(path, &file)?;
        // Known like the file itself, so that it raises no alarm later.
        if let (Some(memory), None) = (&self.memory, self.older)
            && stamp(&file) == self.stamp
        {
            let _ = memory.remember_copy(path, &self.seen);
        }
        Ok(())
    }

    /// A new Folio at `path` with the contents in `image`. `pending` is from
    /// [`new_credentials`], so it has a container ID and secrets of its own:
    /// nothing that opens this file, or any earlier copy of it, opens the new
    /// one. A new access code or recovery key can't do that, since they only
    /// lead to the same member secret again. This file stays as it is.
    pub fn copy_with_new_keys(&self, path: &Path, pending: Pending, image: &[u8]) -> Result<(Connection, Self)> {
        if self.is_at(path) {
            return Err(ProtectedError::SameFile);
        }
        let conn = image::decode(image)?;
        Ok((conn, Self::begin(path, pending, image)?.known_to(self.memory.clone())))
    }

    /// The same Folio with a new access code. Runs Argon2id.
    pub fn new_code(&self) -> Result<Pending> {
        let code = credential::access_code()?;
        let keys = Keys::Changed(self.session.replace_code(&code)?);
        Ok(Pending { keys, secrets: Secrets { code: Some(code), ..Default::default() } })
    }

    /// The same Folio with a new recovery key.
    pub fn new_recovery(&self) -> Result<Pending> {
        let (change, key) = self.session.replace_recovery()?;
        Ok(Pending { keys: Keys::Changed(change), secrets: Secrets::recovery(&key) })
    }

    /// Store a save made with new credentials, then use them from now on.
    pub fn apply(&mut self, pending: Pending, image: &[u8]) -> Result<()> {
        let Keys::Changed(mut change) = pending.keys else { return Err(RniError::Other.into()) };
        let _guard = self.begin_save()?;
        let file = change.save(&self.session, image, now())?;
        atomic_write(&self.path, &file)?;
        self.session = change.stored();
        self.stored(&file);
        Ok(())
    }
}

#[cfg(test)]
mod tests;
