//! Device unlock: the access codes of the encrypted Folios the user chose to
//! open with one click on this computer. They're in a vaultorno locker of
//! their own, `folio_unlock`, which only Inforno may open. Without the daemon
//! the `Local` backend seals it for the user's account, and any program
//! running as the user can then read it.
//!
//! This is a convenience, not a backup: a Folio's access code and recovery
//! key always work without it, and nothing about it goes into the file. It
//! never holds a recovery key ([`AccessCode`] can't be made from one).
//!
//! The locker holds one versioned JSON record for all Folios, keyed by
//! container ID. The locker itself never expires. A limit the user chose is
//! kept with the Folio's entry, and this module enforces it: an entry past
//! its limit is never returned, and the next use of the record deletes it.
//!
//! An `.rni` keeps its salt when its access code changes. So this record can't
//! tell yet that a saved code is out of date: that shows when it is tried, and
//! the interface asks for the code then. Record format 2 ends that, see
//! section 6 of `inforno_rni/FORMAT_RNI.md`.
//!
//! Every function here may take long (the daemon, or `systemd-creds`): never
//! call one on the UI thread. Run them through `KeyStore::with_vault`.

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;

use inforno_rni::credential;
use secrecy::ExposeSecret;
use serde::{Deserialize, Serialize};
use vaultorno_client::protocol::MAX_DATA;
use vaultorno_client::time::{Clock, DAY};
use vaultorno_client::{Error, OsSealer, Vault, default_sealer};
pub use vaultorno_client::time::SystemClock;
use zeroize::Zeroizing;

use crate::api_keys::{ATTEMPTS, KeysError, locker_revision};
use crate::db::protected::Identity;

/// The locker holding the record.
pub const LOCKER: &str = "folio_unlock";
/// 0: the locker never expires. Folios aren't disposable, unlike API keys.
pub const LIFETIME_DAYS: u32 = 0;
/// Version of the JSON inside the locker.
const FORMAT: u32 = 1;

/// Where the codes are kept, to be named when the user opts in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Storage {
    /// The daemon: only Inforno gets them.
    Vaultorno,
    /// The OS seals them for the user's account (the sealer's name). Any
    /// program running as the user can read them.
    Local(String),
}

/// An access code in its canonical form. A recovery key isn't one.
#[derive(Clone, PartialEq, Eq)]
pub struct AccessCode(Zeroizing<String>);

impl AccessCode {
    /// None if `typed` is a recovery key, or no credential at all.
    pub fn parse(typed: &str) -> Option<Self> {
        credential::canonical_code(typed).map(Self)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for AccessCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AccessCode(…)")
    }
}

/// Whether `typed` is a complete recovery key, in either spelling.
pub fn is_recovery_key(typed: &str) -> bool {
    matches!(credential::parse(typed), Ok(credential::Credential::Recovery(_)))
}

/// What this device has for one Folio.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Saved {
    Nothing,
    /// The code for exactly this file, and when it expires (Unix seconds).
    Code { code: AccessCode, expires: Option<u64> },
    /// The same container ID with another salt, so not a Folio that this
    /// code belongs to. Ask for the code, and never try the saved one.
    OtherCode,
    /// The user's limit has passed. The code is gone.
    Expired,
}

/// A saved Folio without its code, for showing a list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedFolio {
    pub id: [u8; 16],
    /// The file's name when it was saved, without its folder.
    pub name: String,
    pub expires: Option<u64>,
}

/// When a limit of `days` from now ends (Unix seconds).
pub fn expires_in(days: u32, clock: &dyn Clock) -> u64 {
    clock.now().saturating_add(u64::from(days) * DAY)
}

/// Whether device unlock can be offered with this vault, and where the codes
/// would go. An open vault doesn't prove that saving works: with systemd
/// older than 256 `Local` opens and every write fails. So without the daemon
/// this seals and unseals something first.
pub fn check(vault: &Vault) -> Result<Storage, KeysError> {
    check_with(vault, default_sealer().as_ref())
}

fn check_with(vault: &Vault, sealer: &dyn OsSealer) -> Result<Storage, KeysError> {
    // A statement signed before this locker existed doesn't name it.
    if !vault.list()?.iter().any(|l| l.name == LOCKER && l.write) {
        return Err(Error::UnknownLocker(format!(
            "{LOCKER} isn't in this binary's statement, or is read-only"
        ))
        .into());
    }
    // Only the daemon identifies the binary.
    if vault.binary().is_some() {
        return Ok(Storage::Vaultorno);
    }
    let label = "vaultorno_inforno_folio_unlock_check";
    let mut probe = [0u8; 32];
    getrandom::fill(&mut probe).map_err(|_| Error::Sealer("no secure randomness".into()))?;
    let sealed = sealer.seal(label, &probe)?;
    if sealer.unseal(label, &sealed)?[..] != probe {
        return Err(Error::Sealer(format!("{} doesn't work", sealer.name())).into());
    }
    Ok(Storage::Local(sealer.name().to_owned()))
}

/// What is saved for the Folio in a file with this identity.
pub fn find(vault: &Vault, folio: &Identity, clock: &dyn Clock) -> Result<Saved, KeysError> {
    let folios = decode(vault.get(LOCKER)?.data.expose_secret())?;
    let now = clock.now();
    if folios.values().any(|e| e.expired(now)) {
        // Nothing expired is returned, so this may fail.
        let _ = change(vault, clock, |_| {});
    }
    Ok(match folios.get(&folio.id) {
        None => Saved::Nothing,
        Some(e) if e.expired(now) => Saved::Expired,
        Some(e) if e.salt != folio.salt => Saved::OtherCode,
        Some(e) => Saved::Code { code: e.code.clone(), expires: e.expires },
    })
}

/// Every Folio with a saved code.
pub fn list(vault: &Vault, clock: &dyn Clock) -> Result<Vec<SavedFolio>, KeysError> {
    let now = clock.now();
    Ok(decode(vault.get(LOCKER)?.data.expose_secret())?
        .into_iter()
        .filter(|(_, e)| !e.expired(now))
        .map(|(id, e)| SavedFolio { id, name: e.name, expires: e.expires })
        .collect())
}

/// Saves the code of the Folio at `path`, replacing the one saved before.
/// Call it only once the code has opened the file, or, for a new code, once
/// the file has been stored with it. `folio` is the identity of that file.
pub fn save(
    vault: &Vault,
    folio: &Identity,
    path: &Path,
    code: &AccessCode,
    expires: Option<u64>,
    clock: &dyn Clock,
) -> Result<(), KeysError> {
    let entry = Entry {
        salt: folio.salt,
        code: code.clone(),
        name: path.file_name().unwrap_or_default().to_string_lossy().into_owned(),
        expires,
    };
    change(vault, clock, |folios| {
        folios.insert(folio.id, entry.clone());
    })
}

/// Removes a Folio's code from this device. Needs only its container ID, so
/// it works for a locked Folio, and for a copy with another access code.
pub fn forget(vault: &Vault, id: &[u8; 16], clock: &dyn Clock) -> Result<(), KeysError> {
    change(vault, clock, |folios| {
        folios.remove(id);
    })
}

/// Removes every saved code, without reading the record, so it also works
/// when the record can't be read.
pub fn forget_all(vault: &Vault) -> Result<(), KeysError> {
    for _ in 0..ATTEMPTS {
        match vault.put(LOCKER, &[], locker_revision(vault, LOCKER)?) {
            Err(Error::Conflict) => continue,
            result => return result.map(|_| ()).map_err(Into::into),
        }
    }
    Err(Error::Conflict.into())
}

/// Deletes what `Local` saved in this locker under `base`, if there is a
/// daemon at `socket`. From then on Inforno never reads that file, but any
/// program running as the user still could.
#[cfg(unix)]
pub(crate) fn drop_local_copy(socket: &Path, base: &Path) -> std::io::Result<()> {
    if !socket.exists() {
        return Ok(());
    }
    let file = base.join(format!("local_{}", crate::api_keys::APP)).join(format!("{LOCKER}.cred"));
    match std::fs::remove_file(file) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

#[derive(Clone, PartialEq, Eq)]
struct Entry {
    salt: [u8; 16],
    code: AccessCode,
    name: String,
    expires: Option<u64>,
}

impl Entry {
    fn expired(&self, now: u64) -> bool {
        self.expires.is_some_and(|t| now >= t)
    }
}

type Folios = BTreeMap<[u8; 16], Entry>;

/// Edits the record with compare-and-swap, starting over if another window
/// wrote meanwhile, and drops expired entries. Not `Vault::update`, which
/// can't replace a record nobody can read any more (sealed under a key this
/// vault no longer has, or damaged). A record that decrypts but isn't
/// understood is an error, and stays: a newer Inforno may have written it.
fn change(vault: &Vault, clock: &dyn Clock, edit: impl Fn(&mut Folios)) -> Result<(), KeysError> {
    for _ in 0..ATTEMPTS {
        let (before, revision) = match vault.get(LOCKER) {
            Ok(current) => (Some(decode(current.data.expose_secret())?), current.revision),
            Err(Error::KeyMismatch | Error::Corrupt) => (None, locker_revision(vault, LOCKER)?),
            Err(e) => return Err(e.into()),
        };
        let mut folios = before.clone().unwrap_or_default();
        edit(&mut folios);
        let now = clock.now();
        folios.retain(|_, e| !e.expired(now));
        if before.as_ref() == Some(&folios) {
            return Ok(());
        }
        match vault.put(LOCKER, &encode(&folios)?, revision) {
            Err(Error::Conflict) => continue,
            result => return result.map(|_| ()).map_err(Into::into),
        }
    }
    Err(Error::Conflict.into())
}

#[derive(Deserialize)]
struct Version {
    format: u32,
}

#[derive(Serialize)]
struct RecordOut<'a> {
    format: u32,
    folios: BTreeMap<String, EntryOut<'a>>,
}

#[derive(Serialize)]
struct EntryOut<'a> {
    salt: String,
    code: &'a str,
    name: &'a str,
    expires: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RecordIn {
    #[allow(dead_code)]
    format: u32,
    folios: BTreeMap<String, EntryIn>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EntryIn {
    salt: String,
    code: String,
    name: String,
    expires: Option<u64>,
}

/// Empty for no Folios, which empties the locker.
fn encode(folios: &Folios) -> Result<Zeroizing<Vec<u8>>, KeysError> {
    if folios.is_empty() {
        return Ok(Zeroizing::new(Vec::new()));
    }
    let folios = folios
        .iter()
        .map(|(id, e)| {
            let entry = EntryOut {
                salt: hex::encode(e.salt),
                code: e.code.as_str(),
                name: &e.name,
                expires: e.expires,
            };
            (hex::encode(id), entry)
        })
        .collect();
    // As large as a locker gets, so that it never grows and leaves codes in
    // memory it gave back.
    let mut bytes = Zeroizing::new(Vec::with_capacity(MAX_DATA));
    serde_json::to_writer(&mut *bytes, &RecordOut { format: FORMAT, folios })
        .map_err(|_| KeysError::DeviceUnlock("the record can't be written".into()))?;
    Ok(bytes)
}

fn decode(bytes: &[u8]) -> Result<Folios, KeysError> {
    if bytes.is_empty() {
        return Ok(Folios::new());
    }
    let damaged = |what: &str| KeysError::DeviceUnlock(format!("the record is damaged: {what}"));
    // Only the place: serde_json's own message can quote what it found there.
    let bad = |e: serde_json::Error| damaged(&format!("line {}, column {}", e.line(), e.column()));
    let version: Version = serde_json::from_slice(bytes).map_err(bad)?;
    if version.format != FORMAT {
        return Err(KeysError::DeviceUnlock(format!(
            "the record has format {}, from another version of Inforno",
            version.format
        )));
    }
    let bytes16 = |text: &str| {
        let mut out = [0u8; 16];
        hex::decode_to_slice(text, &mut out).map(|()| out).map_err(|_| damaged("not an ID or salt"))
    };
    serde_json::from_slice::<RecordIn>(bytes)
        .map_err(bad)?
        .folios
        .into_iter()
        .map(|(id, e)| {
            let code = Zeroizing::new(e.code);
            let entry = Entry {
                salt: bytes16(&e.salt)?,
                code: AccessCode::parse(&code).ok_or_else(|| damaged("not an access code"))?,
                name: e.name,
                expires: e.expires,
            };
            Ok((bytes16(&id)?, entry))
        })
        .collect()
}

#[cfg(test)]
mod tests;
