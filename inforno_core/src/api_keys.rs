//! Inforno's API keys, kept in vaultorno's `api_keys` locker (vaultorno
//! design doc §15). The locker holds this module's versioned JSON, which
//! vaultorno_client encrypts inside Inforno's process: the daemon only sees
//! ciphertext. Without the daemon (Windows, or Linux without vaultorno
//! running), the `Local` backend seals it per user with the OS
//! (`systemd-creds --user`, DPAPI).
//!
//! Each key carries the hosts it may be sent to, so nothing outside the
//! locker (a config file, a variable) can send it elsewhere (§13). Whatever
//! sends a key checks the URL with [`check_host`] first.
//!
//! `api_keys` expires 90 days after it is filled. Adding or changing a key
//! keeps that expiry. Renewing ([`renew_key`]) empties the locker and fills
//! it with a key the user has just entered, which starts a new 90 days;
//! nothing carries old contents into a new period (§13).
//!
//! Inforno opens its vault once, at startup, and keeps it ([`KeyStore`]):
//! each open makes the daemon hash the executable, and each refused open is
//! counted against the vault and reported to the next successful one.
//!
//! The statement comes from `<binary>_statement.json` and its `.sig`, found
//! by vaultorno_client next to the executable or in the statement folders,
//! along with `inforno_succession.json` after a key rotation. If there is
//! none, Inforno builds an unsigned one at startup: the development daemon
//! (`--test-identity`) trusts it and `Local` never verifies signatures, but
//! a release daemon refuses it, and Inforno then falls back to keys entered
//! for the session only.

use std::collections::BTreeMap;
#[cfg(unix)]
use std::path::Path;
use std::sync::Mutex;

use secrecy::zeroize::Zeroizing;
use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
#[cfg(unix)]
use vaultorno_client::protocol::DEFAULT_SOCKET;
use vaultorno_client::startup::Startup;
use vaultorno_client::time::{Clock, DAY, SystemClock, format_rfc3339};
use vaultorno_client::{StatementFiles, Vault};

pub use vaultorno_client::time::format_date;

use crate::device_unlock;

/// The app's name in vaultorno.
pub const APP: &str = "inforno";
/// The locker holding the keys.
pub const LOCKER: &str = "api_keys";
/// The OpenRouter key's entry.
pub const OPENROUTER: &str = "openrouter";
/// The API every saved OpenRouter key is sent to; set explicitly on the
/// client, never left to a library's default.
pub const OPENROUTER_API: &str = "https://openrouter.ai/api/v1";
/// Days a filled `api_keys` lives (design doc §15). The key itself should
/// expire at its provider no later.
pub const LIFETIME_DAYS: u32 = 90;
/// Inforno asks for keys again once they expire within this many days.
pub const RENEW_DAYS: u64 = 3;
/// It warns when its statement expires within this many days (§13, §15).
pub const STATEMENT_WARN_DAYS: u64 = 14;
/// Version of the JSON inside the locker.
const FORMAT: u32 = 2;
/// How often a write retries after another process wrote meanwhile.
pub(crate) const ATTEMPTS: usize = 8;

/// Variables Inforno removes at startup, besides vaultorno_client's
/// network ones: wgpu's switches that make it ask the Vulkan loader for
/// validation layers, which the loader also looks for in the home folder,
/// and the two variables earlier versions took a key and endpoint tokens
/// from. Inforno no longer reads those, but a shell profile may still set
/// them, and every program Inforno starts would inherit them.
const REMOVE_ENV: &[&str] = &[
    "WGPU_VALIDATION",
    "WGPU_DEBUG",
    "WGPU_GPU_BASED_VALIDATION",
    "OPENROUTER_API_KEY",
    "OPENROUTER_API_URLS",
];

/// Inforno's startup steps (vaultorno design doc §13). Call it first thing
/// in `main`, before the Tokio runtime or anything else starts a thread.
pub fn startup() -> Result<(), String> {
    vaultorno_client::startup::startup(&Startup {
        non_dumpable: true,
        pin_vulkan: true,
        remove_network_env: true,
        remove_env: REMOVE_ENV,
    })
    .map_err(|e| e.to_string())
}

#[derive(Debug, thiserror::Error)]
pub enum KeysError {
    #[error("{0}")]
    Vault(#[from] vaultorno_client::Error),
    #[error("the saved keys are damaged: {0}")]
    Format(String),
    /// The record of [`device_unlock`](crate::device_unlock) can't be used.
    #[error("one-click unlock on this device: {0}")]
    DeviceUnlock(String),
    /// Opening the vault was refused earlier in this run; Inforno doesn't
    /// try again until it restarts, since every refusal is counted.
    #[error("{0}")]
    Unavailable(String),
}

impl KeysError {
    /// vaultorno's reason, when it refused because of the machine rather
    /// than this copy of Inforno: `ptrace_scope` too low, or no Yama
    /// (vaultorno design doc §9). Only an administrator can change that, so
    /// it's final for this run. Inforno never falls back to a weaker store;
    /// it keeps to what needs no key.
    pub fn platform_reason(&self) -> Option<&str> {
        match self {
            KeysError::Vault(vaultorno_client::Error::Unavailable(why)) => Some(why.as_str()),
            _ => None,
        }
    }

    /// Worth opening the vault again for, then retrying: the connection
    /// failed ([`is_transient`](Self::is_transient)), or the vault was
    /// deleted or emptied while Inforno held it open (vaultorno's daily sweep
    /// removes one with no filled locker for 90 days; `vaultorno forget`
    /// empties one). A write then says `VaultChanged` and wrote nothing; a
    /// read says `KeyMismatch` if another copy of Inforno has filled the new
    /// vault since. Opening again gives the vault's current key (vaultorno
    /// design doc §6, §9, §12).
    fn needs_reopen(&self) -> bool {
        self.is_transient()
            || matches!(
                self,
                KeysError::Vault(
                    vaultorno_client::Error::VaultChanged(_)
                        | vaultorno_client::Error::KeyMismatch
                )
            )
    }

    /// Worth reconnecting for: the daemon went away or was busy. Never a
    /// refusal, whether about the binary or about the machine.
    fn is_transient(&self) -> bool {
        matches!(
            self,
            KeysError::Vault(
                vaultorno_client::Error::Io(_)
                    | vaultorno_client::Error::Protocol(_)
                    | vaultorno_client::Error::Busy(_)
            )
        )
    }
}

/// One saved key and the hosts it may be sent to.
#[derive(Clone)]
pub struct SavedKey {
    pub key: SecretString,
    pub hosts: Vec<String>,
}

impl SavedKey {
    /// `key` for `provider`, allowed to that provider's hosts.
    pub fn new(provider: &str, key: SecretString) -> SavedKey {
        SavedKey {
            key,
            hosts: default_hosts(provider),
        }
    }
}

/// The hosts a provider's key goes to; none for a provider Inforno doesn't
/// know, so its key goes nowhere.
pub fn default_hosts(provider: &str) -> Vec<String> {
    match provider {
        OPENROUTER => vec!["openrouter.ai".to_owned()],
        _ => Vec::new(),
    }
}

/// A host a key may go to: a lowercase DNS name, without port or wildcard.
pub fn is_valid_host(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= 253
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
}

/// Whether a key allowed to `hosts` may be sent to `url`: only over HTTPS,
/// on the default port, to exactly one of its hosts. A URL with anything
/// unusual in its authority (user info, a port, an IP literal, uppercase)
/// is refused rather than interpreted.
pub fn check_host(hosts: &[String], url: &str) -> Result<(), String> {
    let rest = url
        .strip_prefix("https://")
        .ok_or_else(|| format!("{url} isn't an https:// URL; no key is sent to it"))?;
    let authority = rest.split(&['/', '?', '#'][..]).next().unwrap_or("");
    let host = authority.strip_suffix(":443").unwrap_or(authority);
    if !is_valid_host(host) {
        return Err(format!("can't tell which host {url} is; no key is sent to it"));
    }
    if hosts.iter().any(|h| h == host) {
        Ok(())
    } else if hosts.is_empty() {
        Err("this key isn't allowed to any host".to_owned())
    } else {
        Err(format!(
            "this key may only be sent to {}, not {host}",
            hosts.join(", ")
        ))
    }
}

/// Whether `expires` (Unix seconds) falls within `days` from now. 0 is no
/// expiry, which never does.
pub fn expires_within(expires: u64, days: u64) -> bool {
    expires != 0 && expires <= SystemClock.now().saturating_add(days * DAY)
}

/// What the vault said when it was opened, for the startup report (§15).
pub struct VaultStatus {
    /// Backend and level, from `describe()`.
    pub description: String,
    /// Refused opens since the last successful one.
    pub refused: u32,
    /// When this binary's statement expires (Unix seconds); 0 for none.
    pub statement_expires: u64,
}

pub fn status(vault: &Vault) -> VaultStatus {
    VaultStatus {
        description: vault.describe(),
        refused: vault.refused(),
        statement_expires: vault.statement_expires(),
    }
}

enum Slot {
    Open(Vault),
    /// Not open; the next use tries.
    Closed,
    /// Refused in this run; not tried again until Inforno restarts.
    Refused(String),
}

/// Inforno's vault, opened once and kept (see the module docs).
pub struct KeyStore {
    slot: Mutex<Slot>,
}

impl KeyStore {
    /// Opens the vault now. The store is usable whatever the result: after a
    /// transient failure, the next use tries again.
    pub fn open() -> (KeyStore, Result<(), KeysError>) {
        let store = KeyStore {
            slot: Mutex::new(Slot::Closed),
        };
        let opened = store.with_vault(|_| Ok(()));
        (store, opened)
    }

    /// Runs `f` on the vault, opening it again and retrying once if the
    /// connection was lost or the vault changed since it was opened
    /// ([`KeysError::needs_reopen`]).
    pub fn with_vault<T>(
        &self,
        f: impl FnMut(&Vault) -> Result<T, KeysError>,
    ) -> Result<T, KeysError> {
        self.with_vault_from(open_vault, f)
    }

    /// [`with_vault`](Self::with_vault), opening with `open`; tests pass their own.
    fn with_vault_from<T>(
        &self,
        open: impl FnOnce() -> Result<Vault, KeysError>,
        mut f: impl FnMut(&Vault) -> Result<T, KeysError>,
    ) -> Result<T, KeysError> {
        let mut slot = self.slot.lock().unwrap_or_else(|p| p.into_inner());
        let first = match &*slot {
            Slot::Open(vault) => Some(f(vault)),
            Slot::Refused(why) => return Err(KeysError::Unavailable(why.clone())),
            Slot::Closed => None,
        };
        match first {
            Some(Err(e)) if e.needs_reopen() => *slot = Slot::Closed,
            Some(result) => return result,
            None => {}
        }
        match open() {
            Ok(vault) => {
                let result = f(&vault);
                *slot = Slot::Open(vault);
                result
            }
            Err(e) => {
                if !e.is_transient() {
                    *slot = Slot::Refused(e.to_string());
                }
                Err(e)
            }
        }
    }
}

#[derive(Deserialize)]
struct Version {
    format: u32,
}

#[derive(Serialize)]
struct SavedOut<'a> {
    format: u32,
    keys: BTreeMap<&'a str, KeyOut<'a>>,
}

#[derive(Serialize)]
struct KeyOut<'a> {
    key: &'a str,
    hosts: &'a [String],
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SavedInV1 {
    #[allow(dead_code)]
    format: u32,
    keys: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SavedInV2 {
    #[allow(dead_code)]
    format: u32,
    keys: BTreeMap<String, KeyIn>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct KeyIn {
    key: String,
    hosts: Vec<String>,
}

/// Opens Inforno's vault: the daemon if it's running, otherwise `Local`.
/// With a statement on disk, `Vault::open` finds it again, together with the
/// succession beside it after a key rotation (design doc §8); without one,
/// Inforno sends its unsigned development statement.
///
/// With a daemon installed, whether or not it serves this copy of Inforno,
/// the access codes `Local` had saved for one-click unlock go first.
pub fn open_vault() -> Result<Vault, KeysError> {
    #[cfg(unix)]
    if let Ok(base) = vaultorno_client::user_data_dir()
        && let Err(e) = device_unlock::drop_local_copy(Path::new(DEFAULT_SOCKET), &base)
    {
        eprintln!("Couldn't delete the access codes saved before vaultorno was installed: {e}");
    }
    match vaultorno_client::find_statement(APP, &SystemClock) {
        Ok(_) => Ok(Vault::open(APP)?),
        Err(vaultorno_client::Error::NoStatement(_)) => Ok(Vault::open_with(
            APP,
            Some(dev_statement(SystemClock.now())),
        )?),
        Err(e) => Err(e.into()),
    }
}

/// All saved keys, and when they expire (0 if nothing is saved).
pub fn read_keys(vault: &Vault) -> Result<(BTreeMap<String, SavedKey>, u64), KeysError> {
    let locker = vault.get(LOCKER)?;
    Ok((decode(locker.data.expose_secret())?, locker.expires))
}

/// Saves `provider`'s key, or removes it (`None`), and returns when the saved
/// keys expire, which this never changes. Removing the last key empties the
/// locker. Keys that no longer decode are replaced rather than kept: they're
/// disposable. So are keys that can't be read at all: sealed under an app
/// key this vault no longer has (the user's half changed), or damaged.
pub fn set_key(
    vault: &Vault,
    provider: &str,
    key: Option<&SavedKey>,
) -> Result<u64, KeysError> {
    for _ in 0..ATTEMPTS {
        let (mut keys, revision) = match vault.get(LOCKER) {
            Ok(current) => (
                decode(current.data.expose_secret()).unwrap_or_default(),
                current.revision,
            ),
            Err(vaultorno_client::Error::KeyMismatch | vaultorno_client::Error::Corrupt) => {
                (BTreeMap::new(), locker_revision(vault, LOCKER)?)
            }
            Err(e) => return Err(e.into()),
        };
        match key {
            Some(key) => {
                keys.insert(provider.to_owned(), key.clone());
            }
            None => {
                keys.remove(provider);
            }
        }
        let bytes = encode(&keys);
        match vault.put(LOCKER, &bytes, revision) {
            Ok(stored) => return Ok(stored.expires),
            Err(vaultorno_client::Error::Conflict) => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Err(vaultorno_client::Error::Conflict.into())
}

/// A locker's revision, from its header alone; 0 if it's empty.
pub(crate) fn locker_revision(vault: &Vault, locker: &str) -> Result<u64, KeysError> {
    Ok(vault
        .list()?
        .into_iter()
        .find(|l| l.name == locker)
        .map_or(0, |l| l.revision))
}

/// Replaces every saved key with `key` alone, in a locker emptied and filled
/// again, so it lives a full 90 days. Only for a key the user has just
/// entered (design doc §13).
pub fn renew_key(vault: &Vault, provider: &str, key: &SavedKey) -> Result<u64, KeysError> {
    let mut keys = BTreeMap::new();
    keys.insert(provider.to_owned(), key.clone());
    let bytes = encode(&keys);
    for _ in 0..ATTEMPTS {
        let revision = vault
            .list()?
            .into_iter()
            .find(|l| l.name == LOCKER)
            .map_or(0, |l| l.revision);
        if revision != 0 {
            match vault.put(LOCKER, &[], revision) {
                Ok(_) => {}
                Err(vaultorno_client::Error::Conflict) => continue,
                Err(e) => return Err(e.into()),
            }
        }
        match vault.put(LOCKER, &bytes, 0) {
            Ok(stored) => return Ok(stored.expires),
            Err(vaultorno_client::Error::Conflict) => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Err(vaultorno_client::Error::Conflict.into())
}

fn encode(keys: &BTreeMap<String, SavedKey>) -> Zeroizing<Vec<u8>> {
    if keys.is_empty() {
        return Zeroizing::new(Vec::new());
    }
    let keys = keys
        .iter()
        .map(|(provider, saved)| {
            let key: &str = saved.key.expose_secret();
            (
                provider.as_str(),
                KeyOut {
                    key,
                    hosts: &saved.hosts,
                },
            )
        })
        .collect();
    Zeroizing::new(
        serde_json::to_vec(&SavedOut { format: FORMAT, keys })
            .expect("strings always serialize"),
    )
}

fn decode(bytes: &[u8]) -> Result<BTreeMap<String, SavedKey>, KeysError> {
    if bytes.is_empty() {
        return Ok(BTreeMap::new());
    }
    let bad = |e: serde_json::Error| KeysError::Format(e.to_string());
    let version: Version = serde_json::from_slice(bytes).map_err(bad)?;
    // Each String moves, buffer and all, into a SecretString that wipes it.
    let keys: BTreeMap<String, SavedKey> = match version.format {
        1 => serde_json::from_slice::<SavedInV1>(bytes)
            .map_err(bad)?
            .keys
            .into_iter()
            .map(|(provider, key)| {
                let hosts = default_hosts(&provider);
                (
                    provider,
                    SavedKey {
                        key: SecretString::from(key),
                        hosts,
                    },
                )
            })
            .collect(),
        2 => serde_json::from_slice::<SavedInV2>(bytes)
            .map_err(bad)?
            .keys
            .into_iter()
            .map(|(provider, k)| {
                (
                    provider,
                    SavedKey {
                        key: SecretString::from(k.key),
                        hosts: k.hosts,
                    },
                )
            })
            .collect(),
        other => {
            return Err(KeysError::Format(format!(
                "format {other} isn't supported"
            )));
        }
    };
    for (provider, saved) in &keys {
        if let Some(host) = saved.hosts.iter().find(|h| !is_valid_host(h)) {
            return Err(KeysError::Format(format!(
                "{provider}'s key names an invalid host {host:?}"
            )));
        }
    }
    Ok(keys)
}

/// Milestone 1 only: an unsigned statement for this executable, valid for 7
/// days, naming `api_keys` and `folio_unlock` for writing.
pub(crate) fn dev_statement(now: u64) -> StatementFiles {
    let mut lockers = serde_json::Map::new();
    lockers.insert(
        LOCKER.to_owned(),
        serde_json::json!({ "access": "write", "lifetime_days": LIFETIME_DAYS }),
    );
    lockers.insert(
        device_unlock::LOCKER.to_owned(),
        serde_json::json!({ "access": "write", "lifetime_days": device_unlock::LIFETIME_DAYS }),
    );
    let statement = serde_json::json!({
        "format": 1,
        "app": APP,
        "binary": binary_name(),
        "sha256": "0".repeat(64),
        "issued": format_rfc3339(now.saturating_sub(60)),
        "expires": format_rfc3339(now + 7 * DAY),
        "lockers": lockers,
    })
    .to_string();
    StatementFiles {
        statement,
        signature: None,
    }
}

/// This executable's name in vaultorno's naming rule (`inforno-gui.exe` →
/// `inforno_gui`), or the app's name.
fn binary_name() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|p| {
            p.file_stem()
                .and_then(|s| s.to_str())
                .map(|s| s.to_ascii_lowercase().replace('-', "_"))
        })
        .filter(|s| vaultorno_client::names::is_valid_name(s))
        .unwrap_or_else(|| APP.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_go_only_to_their_hosts() {
        let hosts = default_hosts(OPENROUTER);
        assert!(check_host(&hosts, OPENROUTER_API).is_ok());
        assert!(check_host(&hosts, "https://openrouter.ai:443/api/v1").is_ok());
        for bad in [
            "http://openrouter.ai/api/v1",
            "https://evil.example/api/v1",
            "https://openrouter.ai.evil.example/",
            "https://user@openrouter.ai/",
            "https://openrouter.ai:8443/",
            "https://OPENROUTER.AI/",
            "https://[::1]/",
            "openrouter.ai",
        ] {
            assert!(check_host(&hosts, bad).is_err(), "{bad}");
        }
        assert!(check_host(&[], OPENROUTER_API).is_err());
        assert!(default_hosts("someone_else").is_empty());
    }

    #[test]
    fn refusals_about_the_machine_are_final() {
        use vaultorno_client::Error;
        let why = "ptrace_scope is 1, airtight needs 2";
        let machine = KeysError::Vault(Error::Unavailable(why.into()));
        assert_eq!(machine.platform_reason(), Some(why));
        assert!(!machine.is_transient());
        let caller = KeysError::Vault(Error::NotAllowed("VK_LAYER_PATH set".into()));
        assert_eq!(caller.platform_reason(), None);
        assert!(!caller.is_transient());
        assert!(KeysError::Vault(Error::Busy("x".into())).is_transient());
        // A vault deleted or emptied since it was opened: open it again, but
        // it's no reason to stop trying, and nothing about the machine.
        let changed = KeysError::Vault(Error::VaultChanged("swept".into()));
        assert!(changed.needs_reopen());
        assert!(!changed.is_transient());
        assert_eq!(changed.platform_reason(), None);
        assert!(!caller.needs_reopen());
        assert!(!machine.needs_reopen());
        // A locker sealed under another app key: the vault may have been
        // forgotten and filled again by another copy of Inforno.
        let mismatch = KeysError::Vault(Error::KeyMismatch);
        assert!(mismatch.needs_reopen());
        assert!(!mismatch.is_transient());
        assert!(!KeysError::Vault(Error::Corrupt).needs_reopen());
    }

    /// `with_vault` opens the vault again and retries once when the vault
    /// changed under it, and keeps the new one; a refusal isn't retried.
    #[test]
    fn a_changed_vault_is_opened_again_once() {
        use std::cell::Cell;
        use std::sync::Arc;
        use vaultorno_client::time::FakeClock;
        use vaultorno_client::{Error, FakeSealer, LocalOptions};

        const NOW: u64 = 1_792_108_800; // 2026-10-16
        let dir = tempfile::tempdir().unwrap();
        let opens = Cell::new(0);
        let open = || {
            opens.set(opens.get() + 1);
            Ok(Vault::local(LocalOptions {
                base: Some(dir.path().join("vaultorno")),
                sealer: Arc::new(FakeSealer::new()),
                statement: Some(dev_statement(NOW).statement),
                clock: Arc::new(FakeClock::new(NOW)),
                ..LocalOptions::new(APP)
            })?)
        };
        let store = KeyStore {
            slot: Mutex::new(Slot::Closed),
        };
        store.with_vault_from(open, |_| Ok(())).unwrap();
        assert_eq!(opens.get(), 1);

        // The vault changed: one more open, and `f` runs again on it.
        let calls = Cell::new(0);
        let changed_once = |_: &Vault| {
            calls.set(calls.get() + 1);
            if calls.get() == 1 {
                Err(Error::VaultChanged("swept".into()).into())
            } else {
                Ok(calls.get())
            }
        };
        assert_eq!(store.with_vault_from(open, changed_once).unwrap(), 2);
        assert_eq!(opens.get(), 2);
        // The new vault is kept: the next use doesn't open.
        store.with_vault_from(open, |_| Ok(())).unwrap();
        assert_eq!(opens.get(), 2);

        // A refusal comes back as it is, without opening again.
        let refused = store.with_vault_from(open, |_| -> Result<(), KeysError> {
            Err(Error::NotAllowed("no".into()).into())
        });
        assert!(matches!(refused, Err(KeysError::Vault(Error::NotAllowed(_)))));
        assert_eq!(opens.get(), 2);
    }

    /// Saved keys nobody can read any more don't stop new ones being saved.
    #[test]
    fn keys_that_cant_be_read_are_replaced() {
        use std::sync::Arc;
        use vaultorno_client::time::FakeClock;
        use vaultorno_client::{Error, FakeSealer, LocalOptions};

        const NOW: u64 = 1_792_108_800; // 2026-10-16
        let dir = tempfile::tempdir().unwrap();
        let clock = Arc::new(FakeClock::new(NOW));
        // Each sealer has its own key, as after the user's half changed.
        let open = || {
            Vault::local(LocalOptions {
                base: Some(dir.path().join("vaultorno")),
                sealer: Arc::new(FakeSealer::new()),
                statement: Some(dev_statement(clock.now()).statement),
                clock: clock.clone(),
                ..LocalOptions::new(APP)
            })
            .unwrap()
        };
        let key = |k: &str| SavedKey::new(OPENROUTER, SecretString::from(k.to_owned()));

        let first = set_key(&open(), OPENROUTER, Some(&key("sk-1"))).unwrap();
        let vault = open();
        assert!(matches!(
            read_keys(&vault),
            Err(KeysError::Vault(Error::Corrupt))
        ));
        // Saving replaces them, in the same 90 days.
        clock.advance(10 * DAY);
        assert_eq!(set_key(&vault, OPENROUTER, Some(&key("sk-2"))).unwrap(), first);
        let (keys, _) = read_keys(&vault).unwrap();
        assert_eq!(keys.len(), 1);
        assert_eq!(keys[OPENROUTER].key.expose_secret(), "sk-2");
        // Removing one that can't be read empties the locker.
        let other = open();
        assert_eq!(set_key(&other, OPENROUTER, None).unwrap(), 0);
        assert!(read_keys(&other).unwrap().0.is_empty());
    }

    #[test]
    fn formats_read_and_write() {
        let keys = decode(br#"{"format":1,"keys":{"openrouter":"sk-1"}}"#).unwrap();
        assert_eq!(keys["openrouter"].key.expose_secret(), "sk-1");
        assert_eq!(keys["openrouter"].hosts, ["openrouter.ai"]);
        let again = decode(&encode(&keys)).unwrap();
        assert_eq!(again["openrouter"].key.expose_secret(), "sk-1");
        assert_eq!(again["openrouter"].hosts, ["openrouter.ai"]);
        assert!(encode(&BTreeMap::new()).is_empty());
        assert!(decode(br#"{"format":2,"keys":{"x":{"key":"k","hosts":["Bad Host"]}}}"#).is_err());
        assert!(decode(br#"{"format":2,"keys":{"x":{"key":"k"}}}"#).is_err());
        assert!(decode(br#"{"format":2,"keys":{},"extra":1}"#).is_err());
        assert!(decode(br#"{"format":3,"keys":{}}"#).is_err());
    }

    /// The expiry rules the key manager relies on, on the `Local` backend
    /// with a clock the test moves (vaultorno design doc §6, §15).
    #[test]
    fn keys_expire_and_only_renewal_extends_them() {
        use std::sync::Arc;
        use vaultorno_client::time::FakeClock;
        use vaultorno_client::{FakeSealer, LocalOptions};

        const NOW: u64 = 1_792_108_800; // 2026-10-16
        let dir = tempfile::tempdir().unwrap();
        let clock = Arc::new(FakeClock::new(NOW));
        let vault = Vault::local(LocalOptions {
            base: Some(dir.path().join("vaultorno")),
            sealer: Arc::new(FakeSealer::new()),
            statement: Some(dev_statement(NOW).statement),
            clock: clock.clone(),
            ..LocalOptions::new(APP)
        })
        .unwrap();
        let key = |k: &str| SavedKey::new(OPENROUTER, SecretString::from(k.to_owned()));

        // The first key fills the locker: 90 days from now.
        let first = set_key(&vault, OPENROUTER, Some(&key("sk-1"))).unwrap();
        assert_eq!(first, NOW + 90 * DAY);

        // Changing it, or adding another, keeps that expiry.
        clock.advance(10 * DAY);
        assert_eq!(set_key(&vault, OPENROUTER, Some(&key("sk-2"))).unwrap(), first);
        assert_eq!(set_key(&vault, "other", Some(&key("sk-x"))).unwrap(), first);
        let (keys, expires) = read_keys(&vault).unwrap();
        assert_eq!(keys[OPENROUTER].key.expose_secret(), "sk-2");
        assert_eq!(keys.len(), 2);
        assert_eq!(expires, first);

        // Renewing starts a new 90 days, with only the key just entered.
        clock.advance(18 * DAY);
        let renewed = renew_key(&vault, OPENROUTER, &key("sk-3")).unwrap();
        assert_eq!(renewed, NOW + 118 * DAY);
        let (keys, _) = read_keys(&vault).unwrap();
        assert_eq!(keys.len(), 1);
        assert_eq!(keys[OPENROUTER].key.expose_secret(), "sk-3");
        assert_eq!(keys[OPENROUTER].hosts, ["openrouter.ai"]);

        // Still there a second before it expires; gone once it has, which is
        // when Inforno asks for keys again.
        clock.set(NOW + 118 * DAY - 1);
        assert_eq!(read_keys(&vault).unwrap().0.len(), 1);
        clock.set(NOW + 118 * DAY);
        let (keys, expires) = read_keys(&vault).unwrap();
        assert!(keys.is_empty());
        assert_eq!(expires, 0);

        // Removing the last key empties the locker.
        set_key(&vault, OPENROUTER, Some(&key("sk-4"))).unwrap();
        assert_eq!(set_key(&vault, OPENROUTER, None).unwrap(), 0);
        assert!(read_keys(&vault).unwrap().0.is_empty());
    }
}
