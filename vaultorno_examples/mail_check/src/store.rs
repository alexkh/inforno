//! The accounts file: a list of mail accounts, encrypted under a key that
//! is itself encrypted under the user's passphrase.
//!
//! Two keys, so the passphrase never has to be kept anywhere:
//!
//! - the *data key*, 32 random bytes, encrypts the accounts. This is what
//!   `mail_unlock` caches in the vault, for 12 hours.
//! - the *passphrase key* is derived from the passphrase with Argon2id and
//!   encrypts ("wraps") the data key in the file's header.
//!
//! So a cached data key opens this file and nothing else, and reveals
//! nothing about the passphrase. Changing the passphrase rewraps the data
//! key; the accounts stay encrypted under the same data key.
//!
//! Layout (all integers big-endian):
//!
//! ```text
//! header  "MAILCHK1"                      8 bytes
//!         Argon2id memory (KiB), passes, lanes   3 × u32
//!         salt                            16 bytes
//!         nonce                           24 bytes
//!         wrapped data key + tag          48 bytes
//! body    nonce                           24 bytes
//!         accounts (JSON) + tag
//! ```
//!
//! Both are XChaCha20-Poly1305. The wrapped key is bound to the header's
//! fields before it, and the body to the whole header, so neither can be
//! moved or changed without its tag failing.

use std::fmt;

use argon2::{Algorithm, Argon2, Params, Version};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

const MAGIC: &[u8; 8] = b"MAILCHK1";
const SALT: usize = 16;
const NONCE: usize = 24;
const KEY: usize = 32;
const TAG: usize = 16;
/// Where the wrapped key starts: magic, three u32, salt, nonce.
const WRAPPED_AT: usize = 8 + 12 + SALT + NONCE;
pub const HEADER: usize = WRAPPED_AT + KEY + TAG;
/// The most a file may be, so a planted file can't exhaust memory.
pub const MAX_FILE: usize = 1 << 20;

/// Argon2id's cost: memory in KiB, passes, and lanes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Kdf {
    pub memory_kib: u32,
    pub passes: u32,
    pub lanes: u32,
}

/// What a new file uses: 64 MiB, 3 passes, 4 lanes, RFC 9106's second
/// recommended setting (§4) for when memory is limited.
pub const KDF: Kdf = Kdf {
    memory_kib: 64 * 1024,
    passes: 3,
    lanes: 4,
};

/// The most a file may ask for, so a damaged or planted header can't make
/// mail_unlock use gigabytes of memory or run for minutes.
const MAX_KDF: Kdf = Kdf {
    memory_kib: 1024 * 1024,
    passes: 10,
    lanes: 4,
};

/// The data key: what the vault caches.
pub struct DataKey(Zeroizing<[u8; KEY]>);

impl DataKey {
    pub fn new() -> Result<DataKey, StoreError> {
        let mut k = Zeroizing::new([0u8; KEY]);
        random(&mut k[..])?;
        Ok(DataKey(k))
    }

    /// From a locker's contents.
    pub fn from_bytes(b: &[u8]) -> Option<DataKey> {
        let mut k = Zeroizing::new([0u8; KEY]);
        (b.len() == KEY).then(|| {
            k.copy_from_slice(b);
            DataKey(k)
        })
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0[..]
    }
}

/// One mail account.
#[derive(Serialize, Deserialize)]
pub struct Account {
    /// What mail_check prints, e.g. "work".
    pub name: String,
    /// The IMAP server, reached over TLS (port 993 unless said otherwise).
    pub host: String,
    pub port: u16,
    pub user: String,
    /// Sent only to `host`, after its certificate checks out.
    pub password: Zeroizing<String>,
}

/// Why a file couldn't be read or written.
#[derive(Debug, PartialEq, Eq)]
pub enum StoreError {
    /// Not an accounts file, or cut short.
    NotOurs,
    /// The header asks for more memory or time than allowed.
    TooCostly(Kdf),
    /// The passphrase doesn't unwrap the data key.
    WrongPassphrase,
    /// The cached key doesn't open this file: it belongs to another one.
    WrongKey,
    /// The data key unwrapped, but the accounts don't decrypt: the file was
    /// changed after it was written.
    Damaged,
    /// The operating system's random source or Argon2 failed.
    Crypto(String),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StoreError::NotOurs => write!(f, "not an accounts file, or cut short"),
            StoreError::TooCostly(k) => write!(
                f,
                "its header asks Argon2id for {} MiB and {} passes, over the limit",
                k.memory_kib / 1024,
                k.passes
            ),
            StoreError::WrongPassphrase => write!(f, "the passphrase doesn't open it"),
            StoreError::WrongKey => write!(f, "the cached key doesn't open it"),
            StoreError::Damaged => write!(f, "it was changed after it was written"),
            StoreError::Crypto(e) => write!(f, "{e}"),
        }
    }
}

fn random(buf: &mut [u8]) -> Result<(), StoreError> {
    getrandom::fill(buf).map_err(|e| StoreError::Crypto(e.to_string()))
}

/// The passphrase key, from the passphrase.
fn passphrase_key(
    passphrase: &str,
    salt: &[u8],
    kdf: Kdf,
) -> Result<Zeroizing<[u8; KEY]>, StoreError> {
    let params = Params::new(kdf.memory_kib, kdf.passes, kdf.lanes, Some(KEY))
        .map_err(|e| StoreError::Crypto(e.to_string()))?;
    let mut out = Zeroizing::new([0u8; KEY]);
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(passphrase.as_bytes(), salt, &mut out[..])
        .map_err(|e| StoreError::Crypto(e.to_string()))?;
    Ok(out)
}

fn cipher(key: &[u8]) -> XChaCha20Poly1305 {
    XChaCha20Poly1305::new(key.into())
}

/// A header, parsed but not yet opened.
struct Header<'a> {
    bytes: &'a [u8],
    kdf: Kdf,
}

impl<'a> Header<'a> {
    fn parse(file: &'a [u8]) -> Result<Header<'a>, StoreError> {
        if file.len() < HEADER + NONCE + TAG || file.len() > MAX_FILE || &file[..8] != MAGIC {
            return Err(StoreError::NotOurs);
        }
        let kdf = kdf_of(file);
        if kdf.memory_kib > MAX_KDF.memory_kib
            || kdf.passes > MAX_KDF.passes
            || kdf.lanes > MAX_KDF.lanes
        {
            return Err(StoreError::TooCostly(kdf));
        }
        Ok(Header {
            bytes: &file[..HEADER],
            kdf,
        })
    }

    fn salt(&self) -> &[u8] {
        &self.bytes[20..20 + SALT]
    }

    fn unwrap_key(&self, passphrase: &str) -> Result<DataKey, StoreError> {
        let pk = passphrase_key(passphrase, self.salt(), self.kdf)?;
        let nonce = XNonce::from_slice(&self.bytes[20 + SALT..WRAPPED_AT]);
        let key = cipher(&pk[..])
            .decrypt(
                nonce,
                Payload {
                    msg: &self.bytes[WRAPPED_AT..],
                    aad: &self.bytes[..WRAPPED_AT],
                },
            )
            .map_err(|_| StoreError::WrongPassphrase)?;
        let key = Zeroizing::new(key);
        DataKey::from_bytes(&key).ok_or(StoreError::NotOurs)
    }
}

/// A new header wrapping `key` under `passphrase`.
fn new_header(passphrase: &str, key: &DataKey) -> Result<Vec<u8>, StoreError> {
    let mut h = Vec::with_capacity(HEADER);
    h.extend_from_slice(MAGIC);
    for n in [KDF.memory_kib, KDF.passes, KDF.lanes] {
        h.extend_from_slice(&n.to_be_bytes());
    }
    let mut salt = [0u8; SALT];
    random(&mut salt)?;
    h.extend_from_slice(&salt);
    let mut nonce = [0u8; NONCE];
    random(&mut nonce)?;
    h.extend_from_slice(&nonce);
    let pk = passphrase_key(passphrase, &salt, KDF)?;
    let wrapped = cipher(&pk[..])
        .encrypt(
            XNonce::from_slice(&nonce),
            Payload {
                msg: key.as_bytes(),
                aad: &h[..],
            },
        )
        .map_err(|e| StoreError::Crypto(e.to_string()))?;
    h.extend_from_slice(&wrapped);
    debug_assert_eq!(h.len(), HEADER);
    Ok(h)
}

/// The file: `header`, then `accounts` encrypted under `key`.
fn seal(header: &[u8], key: &DataKey, accounts: &[Account]) -> Result<Vec<u8>, StoreError> {
    let json = Zeroizing::new(serde_json::to_vec(accounts).expect("accounts serialize"));
    let mut nonce = [0u8; NONCE];
    random(&mut nonce)?;
    let body = cipher(key.as_bytes())
        .encrypt(
            XNonce::from_slice(&nonce),
            Payload {
                msg: &json,
                aad: header,
            },
        )
        .map_err(|e| StoreError::Crypto(e.to_string()))?;
    let mut file = Vec::with_capacity(header.len() + NONCE + body.len());
    file.extend_from_slice(header);
    file.extend_from_slice(&nonce);
    file.extend_from_slice(&body);
    if file.len() > MAX_FILE {
        return Err(StoreError::Crypto("too many accounts for one file".into()));
    }
    Ok(file)
}

fn open_body(file: &[u8], header: &Header<'_>, key: &DataKey) -> Option<Vec<Account>> {
    let nonce = XNonce::from_slice(&file[HEADER..HEADER + NONCE]);
    let json = cipher(key.as_bytes())
        .decrypt(
            nonce,
            Payload {
                msg: &file[HEADER + NONCE..],
                aad: header.bytes,
            },
        )
        .ok()?;
    let json = Zeroizing::new(json);
    serde_json::from_slice(&json).ok()
}

/// An opened file: its data key and accounts, and its header, so it can be
/// written back under the same key.
pub struct Opened {
    pub key: DataKey,
    pub accounts: Vec<Account>,
    header: Vec<u8>,
}

impl Opened {
    /// A new, empty file under a new data key.
    pub fn create(passphrase: &str) -> Result<Opened, StoreError> {
        let key = DataKey::new()?;
        let header = new_header(passphrase, &key)?;
        Ok(Opened {
            key,
            accounts: Vec::new(),
            header,
        })
    }

    /// Opens `file` with the passphrase.
    pub fn with_passphrase(file: &[u8], passphrase: &str) -> Result<Opened, StoreError> {
        let header = Header::parse(file)?;
        let key = header.unwrap_key(passphrase)?;
        let accounts = open_body(file, &header, &key).ok_or(StoreError::Damaged)?;
        Ok(Opened {
            key,
            accounts,
            header: header.bytes.to_vec(),
        })
    }

    /// The file's bytes, with the accounts as they are now.
    pub fn to_file(&self) -> Result<Vec<u8>, StoreError> {
        seal(&self.header, &self.key, &self.accounts)
    }

    /// Wraps the same data key under a new passphrase.
    pub fn change_passphrase(&mut self, passphrase: &str) -> Result<(), StoreError> {
        self.header = new_header(passphrase, &self.key)?;
        Ok(())
    }

    /// The Argon2id cost this file's header asks for.
    pub fn kdf(&self) -> Kdf {
        kdf_of(&self.header)
    }
}

/// The Argon2id cost in a header of at least 20 bytes.
fn kdf_of(header: &[u8]) -> Kdf {
    let u32_at = |i: usize| u32::from_be_bytes(header[i..i + 4].try_into().unwrap());
    Kdf {
        memory_kib: u32_at(8),
        passes: u32_at(12),
        lanes: u32_at(16),
    }
}

/// Opens `file` with a cached data key: no passphrase, read only.
pub fn open_with_key(file: &[u8], key: &DataKey) -> Result<Vec<Account>, StoreError> {
    let header = Header::parse(file)?;
    open_body(file, &header, key).ok_or(StoreError::WrongKey)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account(name: &str) -> Account {
        Account {
            name: name.into(),
            host: "imap.example.com".into(),
            port: 993,
            user: "me".into(),
            password: Zeroizing::new("hunter2".into()),
        }
    }

    #[test]
    fn opens_with_the_passphrase_or_the_data_key() {
        let mut o = Opened::create("correct horse").unwrap();
        o.accounts.push(account("work"));
        let file = o.to_file().unwrap();
        assert_eq!(o.kdf(), KDF);

        let back = Opened::with_passphrase(&file, "correct horse").unwrap();
        assert_eq!(back.key.as_bytes(), o.key.as_bytes());
        assert_eq!(back.accounts[0].password.as_str(), "hunter2");
        let read = open_with_key(&file, &o.key).unwrap();
        assert_eq!(read[0].name, "work");

        assert_eq!(
            Opened::with_passphrase(&file, "wrong").err(),
            Some(StoreError::WrongPassphrase)
        );
        let other = DataKey::new().unwrap();
        assert_eq!(
            open_with_key(&file, &other).err(),
            Some(StoreError::WrongKey)
        );
    }

    #[test]
    fn a_new_passphrase_keeps_the_data_key() {
        let mut o = Opened::create("old").unwrap();
        o.change_passphrase("new").unwrap();
        let file = o.to_file().unwrap();
        assert_eq!(
            Opened::with_passphrase(&file, "old").err(),
            Some(StoreError::WrongPassphrase)
        );
        let back = Opened::with_passphrase(&file, "new").unwrap();
        assert_eq!(back.key.as_bytes(), o.key.as_bytes());
        // So a key cached before the change still opens the file.
        assert!(open_with_key(&file, &o.key).is_ok());
    }

    #[test]
    fn any_changed_byte_is_noticed() {
        let mut o = Opened::create("pw").unwrap();
        o.accounts.push(account("home"));
        let file = o.to_file().unwrap();
        for i in [0, 9, 25, 50, HEADER - 1, HEADER + 3, file.len() - 1] {
            let mut bad = file.clone();
            bad[i] ^= 1;
            let by_key = open_with_key(&bad, &o.key).err();
            assert!(by_key.is_some(), "byte {i}");
            if i >= WRAPPED_AT {
                // The header's start still parses: the passphrase fails or
                // the body does.
                assert!(Opened::with_passphrase(&bad, "pw").is_err(), "byte {i}");
            }
        }
        assert_eq!(
            open_with_key(&file[..HEADER], &o.key).err(),
            Some(StoreError::NotOurs)
        );
    }

    #[test]
    fn refuses_a_costly_header() {
        let mut file = Opened::create("pw").unwrap().to_file().unwrap();
        file[8..12].copy_from_slice(&(4u32 << 20).to_be_bytes()); // 4 GiB
        assert!(matches!(
            Opened::with_passphrase(&file, "pw").err(),
            Some(StoreError::TooCostly(_))
        ));
    }
}
