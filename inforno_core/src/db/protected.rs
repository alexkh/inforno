//! Encrypted Folios on disk (`.rne`, see `inforno_rne/FORMAT.md`).
//!
//! The decrypted Folio lives only in an in-memory SQLite connection, whose
//! journal and temporary storage stay in memory. A file only ever receives a
//! complete container, written beside it and atomically renamed over it.
//! Plaintext is never created at an `.rne` path.
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};
use inforno_folio::image::{self, OpenError};
use inforno_rne::{MAX_FILE, Session, credential};
pub use inforno_rne::Error as RneError;
use rusqlite::Connection;
use zeroize::Zeroizing;

pub const EXTENSION: &str = "rne";
const MAGIC: &[u8; 4] = b"RNE\0";
/// Temporary files are written beside the destination and end with this.
const TEMPORARY: &str = ".inforno-tmp";

#[derive(Debug, thiserror::Error)]
pub enum ProtectedError {
    #[error("{0}")]
    Io(#[from] io::Error),
    #[error("{0}")]
    Rne(#[from] inforno_rne::Error),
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
}

type Result<T> = std::result::Result<T, ProtectedError>;

/// An `.rne` name, or a file that starts like a container.
pub fn is_encrypted(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case(EXTENSION)) || {
        let mut start = [0; 4];
        File::open(path).and_then(|mut f| f.read_exact(&mut start)).is_ok() && &start == MAGIC
    }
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
    pub rnekey: Option<Zeroizing<String>>,
    pub words: Option<Zeroizing<String>>,
}

impl Secrets {
    fn recovery(key: &[u8; 32]) -> Self {
        Self {
            code: None,
            rnekey: Some(credential::recovery_code(key)),
            words: Some(credential::recovery_words(key)),
        }
    }
}

/// A session with new credentials. It replaces nothing until a container
/// saved with it has been stored, so cancelling changes nothing.
pub struct Pending {
    session: Session,
    pub secrets: Secrets,
}

/// A new Folio key with a fresh access code and recovery key. Runs Argon2id.
pub fn new_credentials() -> Result<Pending> {
    let code = credential::access_code()?;
    let (session, key) = Session::create(&code)?;
    let mut secrets = Secrets::recovery(&key);
    secrets.code = Some(code);
    Ok(Pending { session, secrets })
}

/// Read a container without allocating more than the format allows.
fn read_container(path: &Path) -> Result<Vec<u8>> {
    let file = File::open(path)?;
    if file.metadata()?.len() > MAX_FILE as u64 {
        return Err(inforno_rne::Error::Size.into());
    }
    let mut bytes = Vec::new();
    file.take(MAX_FILE as u64 + 1).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// The payload nonce. Every save draws a fresh one, so it names one save.
fn stamp(file: &[u8]) -> [u8; 24] {
    let mut stamp = [0; 24];
    if let Some(bytes) = file.get(192..216) {
        stamp.copy_from_slice(bytes);
    }
    stamp
}

/// The Folio ID and both wrapped keys, bytes 0..184 of the format. They
/// change only with a credential, not with every save.
type Slots = [u8; 184];

fn slots(file: &[u8]) -> Slots {
    let mut slots = [0; 184];
    if let Some(bytes) = file.get(..184) {
        slots.copy_from_slice(bytes);
    }
    slots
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

/// Which Folio a container holds, and which access code opens it. Both are
/// readable without any credential. The ID stays for the life of the Folio.
/// The salt changes with every new access code, not with a new recovery key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Identity {
    pub id: [u8; 16],
    pub salt: [u8; 16],
}

impl Identity {
    /// The identity of the container at `path`, which isn't checked further.
    pub fn read(path: &Path) -> Result<Self> {
        let mut head = [0; 40];
        File::open(path)?.read_exact(&mut head).map_err(|e| match e.kind() {
            io::ErrorKind::UnexpectedEof => inforno_rne::Error::Format.into(),
            _ => ProtectedError::Io(e),
        })?;
        if !head.starts_with(MAGIC) {
            return Err(inforno_rne::Error::Format.into());
        }
        // The version and algorithms this layout belongs to.
        if head[4..8] != [1; 4] {
            return Err(inforno_rne::Error::Unsupported.into());
        }
        Ok(Self::of(&head))
    }

    fn of(head: &[u8]) -> Self {
        let field = |start: usize| head[start..start + 16].try_into().expect("16 bytes");
        Self { id: field(8), salt: field(24) }
    }
}

fn stamp_on_disk(path: &Path) -> Result<Option<[u8; 24]>> {
    let mut head = Vec::with_capacity(256);
    match File::open(path) {
        Ok(file) => file.take(256).read_to_end(&mut head)?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    Ok(Some(stamp(&head)))
}

fn temporary_prefix(path: &Path) -> io::Result<String> {
    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    Ok(format!(".{}.", name.to_string_lossy()))
}

fn directory(path: &Path) -> &Path {
    path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."))
}

/// Write `bytes` beside `path`, sync, rename over `path` and sync the folder.
/// A crash leaves either the old file or the new one, never a mix. A new
/// file is private to the user; a replaced one keeps its permissions. The
/// temporary file is removed on failure.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = directory(path);
    let mut file = tempfile::Builder::new()
        .prefix(&temporary_prefix(path)?)
        .suffix(TEMPORARY)
        .tempfile_in(dir)?;
    // Keep an active temporary file distinguishable from a crash remnant,
    // including when Save As writes into a different directory.
    file.as_file().lock()?;
    if let Ok(existing) = fs::metadata(path) {
        file.as_file().set_permissions(existing.permissions())?;
    }
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    #[cfg(test)]
    tests::before_replace(path);
    file.persist(path).map_err(|e| e.error)?;
    #[cfg(unix)]
    {
        // Some file systems cannot sync a folder. The rename has happened.
        if let Ok(folder) = File::open(dir) {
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

/// A plain `.rno` copy of an open Folio, written atomically. Only on request.
pub fn write_plain(path: &Path, conn: &mut Connection) -> Result<()> {
    let image = Zeroizing::new(image::encode(conn)?);
    atomic_write(path, &image)?;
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

/// The unlocked `.rne` file behind an in-memory Folio.
pub struct Protected {
    path: PathBuf,
    session: Session,
    /// Which save is on disk, as far as this process knows.
    stamp: Option<[u8; 24]>,
    /// The key slots of that save.
    slots: Slots,
    /// Slots this process used before, so older than `slots`.
    replaced: Vec<Slots>,
}

impl Protected {
    fn new(path: &Path, session: Session, file: &[u8]) -> Self {
        Self {
            path: path.to_owned(),
            session,
            stamp: Some(stamp(file)),
            slots: slots(file),
            replaced: Vec::new(),
        }
    }

    /// Remember the save just written. Returns whether its slots are new.
    fn stored(&mut self, file: &[u8]) -> bool {
        self.stamp = Some(stamp(file));
        let previous = std::mem::replace(&mut self.slots, slots(file));
        let changed = previous != self.slots;
        if changed {
            self.replaced.push(previous);
        }
        changed
    }

    /// Decrypt `path` with an access code or either spelling of its recovery
    /// key. The image is validated before a connection is returned.
    pub fn open(path: &Path, text: &str) -> Result<(Connection, Self)> {
        let file = read_container(path)?;
        let credential = credential::parse(text)?;
        let (session, plain) = Session::open(&file, credential.unlock())?;
        let conn = image::decode(&plain)?;
        drop(plain);
        sweep(path);
        Ok((conn, Self::new(path, session, &file)))
    }

    /// Encrypt an in-memory Folio into a new file at `path`.
    pub fn create(path: &Path, pending: Pending, conn: &mut Connection) -> Result<Self> {
        let image = Zeroizing::new(image::encode(conn)?);
        let file = store(&pending.session, path, &image)?;
        Ok(Self::new(path, pending.session, &file))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Whether `path` leads to this Folio's own file.
    pub fn is_at(&self, path: &Path) -> bool {
        self.path == path || matches!((self.path.canonicalize(), path.canonicalize()),
            (Ok(a), Ok(b)) if a == b)
    }

    /// The identity of the file as this process last opened or stored it.
    pub fn identity(&self) -> Identity {
        Identity::of(&self.slots)
    }

    fn begin_save(&self) -> Result<File> {
        let guard = writer(&self.path)?;
        if stamp_on_disk(&self.path)? != self.stamp {
            return Err(ProtectedError::Conflict);
        }
        Ok(guard)
    }

    /// Save a complete image. Refuses if another program replaced the file.
    pub fn save(&mut self, image: &[u8]) -> Result<()> {
        let _guard = self.begin_save()?;
        let file = store(&self.session, &self.path, image)?;
        self.stored(&file);
        Ok(())
    }

    /// Take over an access code or recovery key that another window or
    /// device stored in the file, so a copy cannot bring back the old one.
    /// A file this process already moved on from is older, for example one
    /// restored by a sync service. A file that is gone, damaged or another
    /// Folio changes nothing: Save As must still rescue the edits.
    fn adopt_newer_slots(&mut self) {
        let Ok(file) = read_container(&self.path) else { return };
        if !self.replaced.contains(&slots(&file)) {
            let _ = self.session.adopt_slots(&file);
        }
    }

    /// Save to `path` and continue there. The old file is removed only if
    /// it still holds this process's last save, as a move would. Returns
    /// true if a credential was changed elsewhere, so that the new file
    /// opens with other credentials than this process used so far.
    pub fn save_as(&mut self, path: &Path, image: &[u8]) -> Result<bool> {
        if self.is_at(path) {
            return self.save(image).map(|()| false);
        }
        self.adopt_newer_slots();
        let file = store(&self.session, path, image)?;
        if let Ok(_guard) = self.begin_save() {
            let _ = fs::remove_file(&self.path);
        }
        self.path = path.to_owned();
        Ok(self.stored(&file))
    }

    /// A new Folio at `path` with the contents in `image`. `pending` is from
    /// [`new_credentials`], so it has a container ID and a data key of its
    /// own: nothing that opens this file, or any earlier copy of it, opens
    /// the new one. A new access code or recovery key can't do that, since
    /// they only wrap the same data key again. This file stays as it is.
    pub fn copy_with_new_keys(&self, path: &Path, pending: Pending, image: &[u8]) -> Result<(Connection, Self)> {
        if self.is_at(path) {
            return Err(ProtectedError::SameFile);
        }
        let conn = image::decode(image)?;
        let file = store(&pending.session, path, image)?;
        Ok((conn, Self::new(path, pending.session, &file)))
    }

    /// The same Folio with a new access code. Runs Argon2id.
    pub fn new_code(&self) -> Result<Pending> {
        let code = credential::access_code()?;
        let session = self.session.with_passphrase(&code)?;
        Ok(Pending { session, secrets: Secrets { code: Some(code), ..Default::default() } })
    }

    /// The same Folio with a new recovery key.
    pub fn new_recovery(&self) -> Result<Pending> {
        let (session, key) = self.session.with_new_recovery()?;
        Ok(Pending { session, secrets: Secrets::recovery(&key) })
    }

    /// Store a save made with new credentials, then use them from now on.
    pub fn apply(&mut self, pending: Pending, image: &[u8]) -> Result<()> {
        let _guard = self.begin_save()?;
        let file = store(&pending.session, &self.path, image)?;
        self.session = pending.session;
        self.stored(&file);
        Ok(())
    }
}

fn store(session: &Session, path: &Path, image: &[u8]) -> Result<Vec<u8>> {
    let file = session.save(image)?;
    atomic_write(path, &file)?;
    Ok(file)
}

#[cfg(test)]
mod tests;
