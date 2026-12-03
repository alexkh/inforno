//! What `mail_unlock` and `mail_check` share: the app's name, its locker,
//! where the accounts file lives, the file's format (`store`) and the IMAP
//! client (`imap`). See ../README.md.

pub mod imap;
pub mod store;

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::PathBuf;

use vaultorno_client::{Error, user_data_dir};

/// Both binaries belong to one app: one signing key, one vault.
pub const APP: &str = "mail_check";
/// Holds the accounts file's data key. mail_unlock writes it, with a
/// lifetime of 12 hours (sign.sh); mail_check only reads it.
pub const LOCKER: &str = "mail_key";
pub const LIFETIME_SECS: u64 = 12 * 3600;

/// `~/.local/share/mail_check/accounts.enc`. The home folder comes from the
/// system's user database, like vaultorno's own files, never from `$HOME`.
pub fn accounts_file() -> Result<PathBuf, Error> {
    let vaultorno = user_data_dir()?;
    let share = vaultorno
        .parent()
        .ok_or_else(|| Error::Io(io::Error::other("no data folder")))?;
    Ok(share.join(APP).join("accounts.enc"))
}

/// Reads the accounts file, if there is one.
pub fn read_accounts() -> io::Result<Option<Vec<u8>>> {
    let path = accounts_file().map_err(io::Error::other)?;
    match fs::metadata(&path) {
        Ok(m) if m.len() > store::MAX_FILE as u64 => Err(io::Error::other(format!(
            "{} is larger than an accounts file can be",
            path.display()
        ))),
        Ok(_) => fs::read(&path).map(Some),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Writes the accounts file whole, or not at all: to a new file readable
/// only by you, synced, then renamed over the old one.
pub fn write_accounts(bytes: &[u8]) -> io::Result<PathBuf> {
    let path = accounts_file().map_err(io::Error::other)?;
    let dir = path.parent().expect("the file is in a folder");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    let tmp = dir.join(format!(".accounts.enc.{}", std::process::id()));
    let _ = fs::remove_file(&tmp);
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    fs::rename(&tmp, &path)?;
    fs::File::open(dir)?.sync_all()?;
    Ok(path)
}
