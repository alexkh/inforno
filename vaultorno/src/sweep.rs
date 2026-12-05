//! `vaultorno sweep` (design doc §6): deletes expired lockers even if no app
//! asks, and vaults with no filled locker for 90 days. It needs no key: it
//! reads expiries from the files' headers.

use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::time::UNIX_EPOCH;

use rustix::process::{Gid, Uid, geteuid, getuid};
use rustix::thread::{set_thread_groups, set_thread_res_gid, set_thread_res_uid};
use vaultorno_client::names::{is_valid_name, is_valid_vault_name};
use vaultorno_client::time::DAY;

use crate::log;
use crate::store::{Store, entries, read_header, running_as_root};

/// A vault with no filled locker for this long is deleted.
pub const STALE_VAULT_SECS: u64 = 90 * DAY;
/// Temp files older than this are leftovers of a crash.
pub const TEMP_FILE_SECS: u64 = 3600;

/// What a sweep did.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SweepReport {
    pub expired_lockers: usize,
    pub stale_vaults: usize,
    pub temp_files: usize,
}

/// Root runs the sweep as the state folder's owner (§12). The folder is the
/// `vaultorno` user's and the sweep reaches its files by path, so run as
/// root a link planted there could steer it elsewhere. As the folder's
/// owner, a link reaches only what that user could reach anyway.
///
/// Call it before anything else, while the process has one thread: Linux
/// changes these IDs per thread. It does nothing for anyone but root, or
/// while the folder is still root's (before the daemon first starts) or
/// isn't there yet.
pub fn become_state_owner(state_dir: &Path) -> Result<(), String> {
    if !running_as_root() {
        return Ok(());
    }
    let meta = match fs::symlink_metadata(state_dir) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("can't check {}: {e}", state_dir.display())),
    };
    if !meta.file_type().is_dir() {
        return Err(format!("{} isn't a folder", state_dir.display()));
    }
    if meta.uid() == 0 {
        return Ok(());
    }
    let (uid, gid) = (Uid::from_raw(meta.uid()), Gid::from_raw(meta.gid()));
    // Groups first: once the user ID is given up, they can't be changed.
    set_thread_groups(&[])
        .and_then(|()| set_thread_res_gid(gid, gid, gid))
        .and_then(|()| set_thread_res_uid(uid, uid, uid))
        .map_err(|e| {
            format!(
                "can't become uid {}, the owner of {}: {e}",
                meta.uid(),
                state_dir.display()
            )
        })?;
    if getuid().is_root() || geteuid().is_root() {
        return Err("still root after becoming the state folder's owner".into());
    }
    Ok(())
}

/// Sweeps every user's vaults as of `now`.
pub fn sweep(store: &Store, now: u64) -> io::Result<SweepReport> {
    let mut report = SweepReport::default();
    for user in entries(&store.users_dir())? {
        let Some(uid) = user
            .file_name()
            .to_str()
            .and_then(|s| s.parse::<u32>().ok())
        else {
            continue;
        };
        if !user.path().is_dir() {
            continue;
        }
        for vault in entries(&user.path())? {
            let Some(name) = vault.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if !is_valid_vault_name(&name) || !vault.path().is_dir() {
                continue;
            }
            sweep_vault(store, uid, &name, now, &mut report)?;
        }
    }
    Ok(report)
}

fn sweep_vault(
    store: &Store,
    uid: u32,
    vault: &str,
    now: u64,
    report: &mut SweepReport,
) -> io::Result<()> {
    let _lock = store.lock_vault(uid, vault)?;
    let lockers_dir = store.lockers_dir(uid, vault);
    let mut filled = 0;
    for entry in entries(&lockers_dir)? {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if name.ends_with(".tmp") {
            if modified(&entry.path())? + TEMP_FILE_SECS <= now {
                fs::remove_file(entry.path())?;
                report.temp_files += 1;
            }
            continue;
        }
        if !is_valid_name(&name) {
            continue;
        }
        match read_header(&entry.path()) {
            Ok(Some((h, _))) if h.is_expired(now) => {
                fs::remove_file(entry.path())?;
                report.expired_lockers += 1;
                log::record(
                    store.root(),
                    uid,
                    now,
                    &[
                        ("vault", log::vault_label(None, vault).as_str()),
                        ("request", "expire"),
                        ("locker", name.as_str()),
                        ("result", "deleted"),
                        ("by", "sweep"),
                    ],
                );
            }
            // Live, or damaged: leave damaged files for the daemon to report.
            _ => filled += 1,
        }
    }
    if filled == 0 {
        let vault_dir = store.vault_dir(uid, vault);
        let since = if lockers_dir.is_dir() {
            modified(&lockers_dir)?
        } else {
            modified(&vault_dir)?
        };
        if since + STALE_VAULT_SECS <= now {
            fs::remove_dir_all(&vault_dir)?;
            report.stale_vaults += 1;
            log::record(
                store.root(),
                uid,
                now,
                &[
                    ("vault", log::vault_label(None, vault).as_str()),
                    ("request", "sweep"),
                    ("result", "stale_vault_deleted"),
                ],
            );
        }
    }
    Ok(())
}

fn modified(path: &Path) -> io::Result<u64> {
    Ok(fs::metadata(path)?
        .modified()?
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs()))
}
