//! Device unlock: the access codes and recovery keys of the encrypted Folios
//! the user chose to open with one click on this computer. They're in a
//! vaultorno locker of their own, `folio_unlock`, which only Inforno may open.
//! Without the daemon the `Local` backend seals it for the user's account, and
//! any program running as the user can then read it.
//!
//! This is a convenience, not a backup: a Folio's access code and recovery
//! key always work without it, and nothing about it goes into the file. Only
//! what was typed is saved, never the other credential too.
//!
//! The locker holds one versioned JSON record for all Folios. An entry belongs
//! to a container ID and a locator, which names one credential and is readable
//! in every file that it opens. So a saved credential is never tried on a file
//! that it doesn't open, and versions of a Folio with different codes each have
//! an entry of their own. See section 6 of `inforno_rni/FORMAT_RNI.md`.
//!
//! The locker itself never expires. A limit the user chose is kept with the
//! entry, and this module enforces it: an entry past its limit is never
//! returned, and the next use of the record deletes it.
//!
//! Every function here may take long (the daemon, or `systemd-creds`): never
//! call one on the UI thread. Run them through `KeyStore::with_vault`.

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;

use inforno_rni::{Locator, credential};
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
const FORMAT: u32 = 2;
/// Had no locators. Its codes belong to a file format that is gone, so a
/// record of this version is deleted.
const OLD_FORMAT: u32 = 1;

/// Where the credentials are kept, to be named when the user opts in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Storage {
    /// The daemon: only Inforno gets them.
    Vaultorno,
    /// The OS seals them for the user's account (the sealer's name). Any
    /// program running as the user can read them.
    Local(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Recovery,
    Code,
}

/// An access code in its canonical form, or a recovery key as its `rnikey1…`
/// code. `Protected::open` takes either.
#[derive(Clone, PartialEq, Eq)]
pub struct Credential {
    kind: Kind,
    text: Zeroizing<String>,
}

impl Credential {
    /// None if `typed` is neither. The 24 words are a recovery key too.
    pub fn parse(typed: &str) -> Option<Self> {
        Some(match credential::parse(typed).ok()? {
            credential::Credential::Code(text) => Self { kind: Kind::Code, text },
            credential::Credential::Recovery(key) => {
                Self { kind: Kind::Recovery, text: credential::recovery_code(&key) }
            }
        })
    }

    pub fn kind(&self) -> Kind {
        self.kind
    }

    pub fn as_str(&self) -> &str {
        &self.text
    }
}

impl fmt::Debug for Credential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}(…)", self.kind)
    }
}

/// What this device has for one Folio.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Saved {
    Nothing,
    /// It opens exactly this file, until it expires (Unix seconds).
    Fits { credential: Credential, expires: Option<u64> },
    /// Something for another version of this Folio, which had other
    /// credentials. Ask for the ones of this file.
    OtherVersion,
    /// The user's limit has passed. The credential is gone.
    Expired,
}

/// An entry without its credential, for showing a list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedFolio {
    pub id: [u8; 16],
    pub locator: Locator,
    pub kind: Kind,
    /// The file's name when it was saved, without its folder.
    pub name: String,
    pub expires: Option<u64>,
    pub times: Times,
}

/// Unix seconds, to tell entries of the same Folio apart. Nothing is decided by
/// them. None in an entry from before they were kept.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Times {
    pub created: Option<u64>,
    /// When the same credential was saved again, for example with another limit.
    pub modified: Option<u64>,
}

/// When a limit of `days` from now ends (Unix seconds).
pub fn expires_in(days: u32, clock: &dyn Clock) -> u64 {
    clock.now().saturating_add(u64::from(days) * DAY)
}

/// Whether device unlock can be offered with this vault, and where the
/// credentials would go. An open vault doesn't prove that saving works: with systemd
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

/// The whole record, with what has expired. One of the old format is deleted.
fn read(vault: &Vault, clock: &dyn Clock) -> Result<Folios, KeysError> {
    let folios = decode(vault.get(LOCKER)?.data.expose_secret())?;
    if folios.is_none() {
        // Nothing of it is returned, so this may fail.
        let _ = change(vault, clock, |_| {});
    }
    Ok(folios.unwrap_or_default())
}

/// What is saved for the file with this identity. If both its access code and
/// its recovery key are, the one that lasts longer.
pub fn find(vault: &Vault, folio: &Identity, clock: &dyn Clock) -> Result<Saved, KeysError> {
    let folios = read(vault, clock)?;
    let now = clock.now();
    if folios.values().any(|e| e.expired(now)) {
        // Nothing expired is returned, so this may fail.
        let _ = change(vault, clock, |_| {});
    }
    let fitting = folio.locators.iter().filter_map(|locator| folios.get(&(folio.id, *locator)));
    let (expired, valid): (Vec<_>, Vec<_>) = fitting.partition(|e| e.expired(now));
    let lasts = |e: &&Entry| (e.expires.unwrap_or(u64::MAX), e.credential.kind);
    Ok(match valid.into_iter().max_by_key(lasts) {
        Some(e) => Saved::Fits { credential: e.credential.clone(), expires: e.expires },
        None if !expired.is_empty() => Saved::Expired,
        None if folios.iter().any(|((id, _), e)| *id == folio.id && !e.expired(now)) => Saved::OtherVersion,
        None => Saved::Nothing,
    })
}

/// Everything that is saved, by file name and age. A Folio is in it once for
/// each credential.
pub fn list(vault: &Vault, clock: &dyn Clock) -> Result<Vec<SavedFolio>, KeysError> {
    let now = clock.now();
    let mut list: Vec<_> = read(vault, clock)?
        .into_iter()
        .filter(|(_, e)| !e.expired(now))
        .map(|((id, locator), Entry { credential, name, expires, times })| {
            SavedFolio { id, locator, kind: credential.kind, name, expires, times }
        })
        .collect();
    list.sort_by(|a, b| (&a.name, a.times.created).cmp(&(&b.name, b.times.created)));
    Ok(list)
}

/// Saves the credential with this locator, for every file that it opens. The
/// Folio at `path` is one of them. Call it only once the credential has opened
/// that file, or, for a new one, once the file has been stored with it. Other
/// credentials of the same container stay, because older versions need them.
pub fn save(
    vault: &Vault,
    id: [u8; 16],
    locator: Locator,
    path: &Path,
    credential: &Credential,
    expires: Option<u64>,
    clock: &dyn Clock,
) -> Result<(), KeysError> {
    let now = clock.now();
    let entry = Entry {
        credential: credential.clone(),
        name: path.file_name().unwrap_or_default().to_string_lossy().into_owned(),
        expires,
        times: Times { created: Some(now), modified: Some(now) },
    };
    change(vault, clock, |folios| {
        let mut entry = entry.clone();
        if let Some(before) = folios.get(&(id, locator)).filter(|e| !e.expired(now)) {
            entry.times.created = before.times.created;
        }
        folios.insert((id, locator), entry);
    })
}

/// Removes everything saved for a Folio, for every version of it: with an old
/// copy, an old access code leads to the later versions too. Needs only the
/// container ID, so it works for a locked Folio.
pub fn forget(vault: &Vault, id: &[u8; 16], clock: &dyn Clock) -> Result<(), KeysError> {
    change(vault, clock, |folios| folios.retain(|(saved, _), _| saved != id))
}

/// Removes one entry of the list.
pub fn forget_one(vault: &Vault, id: [u8; 16], locator: Locator, clock: &dyn Clock) -> Result<(), KeysError> {
    change(vault, clock, |folios| {
        folios.remove(&(id, locator));
    })
}

/// Removes every saved credential, without reading the record, so it also works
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
    credential: Credential,
    name: String,
    expires: Option<u64>,
    times: Times,
}

impl Entry {
    fn expired(&self, now: u64) -> bool {
        self.expires.is_some_and(|t| now >= t)
    }
}

/// By container ID and locator.
type Folios = BTreeMap<([u8; 16], Locator), Entry>;

/// Edits the record with compare-and-swap, starting over if another window
/// wrote meanwhile, and drops expired entries. Not `Vault::update`, which
/// can't replace a record nobody can read any more (sealed under a key this
/// vault no longer has, or damaged), or one of the old format. Any other that
/// decrypts but isn't understood is an error, and stays: a newer Inforno may
/// have written it.
fn change(vault: &Vault, clock: &dyn Clock, edit: impl Fn(&mut Folios)) -> Result<(), KeysError> {
    for _ in 0..ATTEMPTS {
        let (before, revision) = match vault.get(LOCKER) {
            Ok(current) => (decode(current.data.expose_secret())?, current.revision),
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
    /// By container ID, then by locator.
    folios: BTreeMap<String, BTreeMap<String, EntryOut<'a>>>,
}

#[derive(Serialize)]
struct EntryOut<'a> {
    kind: Kind,
    credential: &'a str,
    name: &'a str,
    expires: Option<u64>,
    created: Option<u64>,
    modified: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RecordIn {
    #[allow(dead_code)]
    format: u32,
    folios: BTreeMap<String, BTreeMap<String, EntryIn>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EntryIn {
    kind: Kind,
    credential: String,
    name: String,
    expires: Option<u64>,
    // Not in the first records of this format
    created: Option<u64>,
    modified: Option<u64>,
}

/// Empty for no Folios, which empties the locker.
fn encode(folios: &Folios) -> Result<Zeroizing<Vec<u8>>, KeysError> {
    if folios.is_empty() {
        return Ok(Zeroizing::new(Vec::new()));
    }
    let mut out = RecordOut { format: FORMAT, folios: BTreeMap::new() };
    for ((id, locator), Entry { credential, name, expires, times }) in folios {
        let entry = EntryOut {
            kind: credential.kind,
            credential: credential.as_str(),
            name,
            expires: *expires,
            created: times.created,
            modified: times.modified,
        };
        out.folios.entry(hex::encode(id)).or_default().insert(hex::encode(locator), entry);
    }
    // As large as a locker gets, so that it never grows and leaves credentials
    // in memory it gave back.
    let mut bytes = Zeroizing::new(Vec::with_capacity(MAX_DATA));
    serde_json::to_writer(&mut *bytes, &out)
        .map_err(|_| KeysError::DeviceUnlock("the record can't be written".into()))?;
    Ok(bytes)
}

/// None for a record of the old format, which nothing is taken from.
fn decode(bytes: &[u8]) -> Result<Option<Folios>, KeysError> {
    if bytes.is_empty() {
        return Ok(Some(Folios::new()));
    }
    let damaged = |what: &str| KeysError::DeviceUnlock(format!("the record is damaged: {what}"));
    // Only the place: serde_json's own message can quote what it found there.
    let bad = |e: serde_json::Error| damaged(&format!("line {}, column {}", e.line(), e.column()));
    match serde_json::from_slice::<Version>(bytes).map_err(bad)?.format {
        FORMAT => {}
        OLD_FORMAT => return Ok(None),
        format => {
            return Err(KeysError::DeviceUnlock(format!(
                "the record has format {format}, from another version of Inforno"
            )));
        }
    }
    fn array<const N: usize>(text: &str) -> Option<[u8; N]> {
        let mut out = [0; N];
        hex::decode_to_slice(text, &mut out).ok().map(|()| out)
    }
    let mut folios = Folios::new();
    for (id, entries) in serde_json::from_slice::<RecordIn>(bytes).map_err(bad)?.folios {
        let id = array(&id).ok_or_else(|| damaged("not a container ID"))?;
        for (locator, EntryIn { kind, credential, name, expires, created, modified }) in entries {
            let text = Zeroizing::new(credential);
            let locator = array(&locator).ok_or_else(|| damaged("not a locator"))?;
            let credential = Credential::parse(&text)
                .filter(|credential| credential.kind == kind)
                .ok_or_else(|| damaged("not a credential of its kind"))?;
            folios.insert((id, locator), Entry { credential, name, expires, times: Times { created, modified } });
        }
    }
    Ok(Some(folios))
}

#[cfg(test)]
mod tests;
