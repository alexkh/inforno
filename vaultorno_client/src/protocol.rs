//! The wire protocol and statement types, shared by the client and the
//! daemon so they can't drift apart (design doc §5, §9).
//!
//! Framing: a 4-byte big-endian length, then UTF-8 JSON. Binary fields are
//! base64. Frames over [`MAX_FRAME`] close the connection.

use std::collections::BTreeMap;
use std::fmt;
use std::io::{self, Read, Write};
use std::marker::PhantomData;

use serde::de::{DeserializeOwned, Error as _, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use zeroize::Zeroizing;

use crate::names::is_valid_name;
use crate::time::{DAY, parse_rfc3339};

/// Protocol version this build speaks. Bumped to 2 for the `Hello`
/// confirmation step (§7, §9).
pub const PROTOCOL: u32 = 2;
/// Oldest protocol this build still serves. No released version predates 2,
/// so the range is `MIN_PROTOCOL..=PROTOCOL`; it exists so a later daemon can
/// keep serving apps built against an older client without a flag day (§9).
pub const MIN_PROTOCOL: u32 = 2;
/// Largest frame, in bytes of JSON.
pub const MAX_FRAME: usize = 512 * 1024;
/// Where the daemon listens on Linux.
pub const DEFAULT_SOCKET: &str = "/run/vaultorno.sock";

/// First four bytes of every client envelope (§6).
pub const ENVELOPE_MAGIC: [u8; 4] = *b"VLT1";
/// Smallest stored envelope.
pub const MIN_STORED: usize = 1024;
/// Largest stored envelope.
pub const MAX_STORED: usize = 256 * 1024;
/// Envelope bytes that aren't app data: magic, key id, nonce, length, tag.
pub const ENVELOPE_OVERHEAD: usize = 64;
/// Most app data one locker holds.
pub const MAX_DATA: usize = MAX_STORED - ENVELOPE_OVERHEAD;

/// Most locker names one app may use.
pub const MAX_LOCKERS_PER_APP: usize = 16;
/// Lifetime of a written locker when its statement doesn't say.
pub const DEFAULT_LIFETIME_DAYS: u32 = 30;
/// Longest lifetime a writer may declare, in days: the largest number a
/// 16-bit float holds, about 179 years. A locker meant to outlast that
/// declares 0. There is no shortest: any positive lifetime lasts at least
/// one second.
pub const MAX_LIFETIME_DAYS: f64 = 65504.0;
/// Longest a statement may be valid.
pub const MAX_STATEMENT_DAYS: u64 = 180;
/// Length of each half of an app key.
pub const HALF_LEN: usize = 32;
/// Most environment variable names a `Hello` may carry.
pub const MAX_ENVIRONMENT: usize = 4096;

// ---------------------------------------------------------------------------
// Messages

/// One message in either direction. Responses echo the request's `id`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Frame<T> {
    pub id: u32,
    pub body: T,
}

/// What a client asks.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    /// Always first. Identity is checked once, here.
    Hello {
        protocol: u32,
        /// The statement file (§5), as its exact text.
        #[serde(default)]
        statement: Option<String>,
        /// Its SSHSIG (checked from Milestone 3).
        #[serde(default)]
        signature: Option<String>,
        /// A succession statement (§8), as its exact text, sent with a
        /// statement signed by the new key after a key rotation.
        #[serde(default)]
        succession: Option<String>,
        /// The succession's SSHSIG by the old key, namespace
        /// `vaultorno/succession`.
        #[serde(default)]
        succession_signature: Option<String>,
        /// Names of the environment variables set when this program started
        /// (§7.5), which the inspector can't read for itself. The daemon
        /// trusts them only from a process holding no foreign code.
        environment: Vec<String>,
    },
    /// Returns the daemon's challenge nonce (§7), sent once right after
    /// `Hello`. Only a message from the very process the daemon inspected
    /// carries the credentials the daemon checks here, so a process that
    /// connected and then exec'd a genuine binary, while another process
    /// spoke on the socket, can't complete it.
    Confirm {
        #[serde(with = "b64")]
        nonce: Vec<u8>,
    },
    List,
    Get {
        locker: String,
    },
    /// `data` is a client envelope (§6); empty `data` empties the locker.
    Put {
        locker: String,
        #[serde(with = "b64")]
        data: Vec<u8>,
        expected: u64,
    },
}

/// What the daemon answers.
#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Response {
    Welcome {
        protocol: u32,
        app: String,
        vault: String,
        binary: String,
        level: String,
        sealer: String,
        /// The daemon's half of this vault's app key (§6).
        #[serde(with = "b64")]
        half: Vec<u8>,
        /// Unix seconds; 0 for none: a package manifest has no statement.
        statement_expires: u64,
        /// Refused opens of this vault since its last successful open.
        refused: u32,
    },
    /// A nonce the caller must return in `Confirm` before the daemon sends
    /// `Welcome` (§7).
    Challenge {
        #[serde(with = "b64")]
        nonce: Vec<u8>,
    },
    Lockers {
        lockers: Vec<LockerInfo>,
    },
    /// An empty locker has no data, revision 0 and `expires` 0. A filled
    /// one that never expires also has `expires` 0.
    Locker {
        #[serde(with = "b64")]
        data: Vec<u8>,
        revision: u64,
        expires: u64,
    },
    /// `revision` 0 and `expires` 0 after emptying a locker; `expires` 0
    /// also for a locker that never expires.
    Stored {
        revision: u64,
        expires: u64,
    },
    Error {
        code: ErrorCode,
        message: String,
    },
}

impl fmt::Debug for Response {
    // Never prints the daemon's half.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Response::Welcome {
                app,
                vault,
                binary,
                level,
                refused,
                ..
            } => f
                .debug_struct("Welcome")
                .field("app", app)
                .field("vault", vault)
                .field("binary", binary)
                .field("level", level)
                .field("half", &"<redacted>")
                .field("refused", refused)
                .finish_non_exhaustive(),
            Response::Challenge { nonce } => f
                .debug_struct("Challenge")
                .field("nonce_len", &nonce.len())
                .finish(),
            Response::Lockers { lockers } => {
                f.debug_struct("Lockers").field("lockers", lockers).finish()
            }
            Response::Locker {
                data,
                revision,
                expires,
            } => f
                .debug_struct("Locker")
                .field("data_len", &data.len())
                .field("revision", revision)
                .field("expires", expires)
                .finish(),
            Response::Stored { revision, expires } => f
                .debug_struct("Stored")
                .field("revision", revision)
                .field("expires", expires)
                .finish(),
            Response::Error { code, message } => f
                .debug_struct("Error")
                .field("code", code)
                .field("message", message)
                .finish(),
        }
    }
}

/// One locker, as `List` reports it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LockerInfo {
    pub name: String,
    /// 0 when empty.
    pub revision: u64,
    /// Stored size class, in bytes; 0 when empty.
    pub size: u32,
    /// Unix seconds; 0 for none: empty, or never expires.
    pub expires: u64,
    pub read: bool,
    pub write: bool,
}

/// Why a request failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    ProtocolMismatch,
    NotAllowed,
    UnknownLocker,
    Conflict,
    TooLarge,
    NotSealed,
    Storage,
    Busy,
    /// The machine can't serve the caller's level, whoever asks:
    /// `ptrace_scope` too low, or no Yama (§9). Unlike `NotAllowed`, it is
    /// about the machine, not the caller, and retrying won't help.
    Unavailable,
    /// The vault's key changed since this connection opened it: the sweep
    /// deleted it as stale, or an administrator emptied it (§6). Nothing was
    /// written; open the vault again.
    VaultChanged,
}

mod b64 {
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;
    use serde::de::Error;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(bytes: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&STANDARD.encode(bytes))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let text = String::deserialize(d)?;
        STANDARD.decode(text.as_bytes()).map_err(D::Error::custom)
    }
}

// ---------------------------------------------------------------------------
// Framing

/// A frame couldn't be read or written.
#[derive(Debug, thiserror::Error)]
pub enum FrameError {
    #[error("i/o: {0}")]
    Io(#[from] io::Error),
    #[error("frame larger than {MAX_FRAME} bytes")]
    TooLarge,
    #[error("malformed frame: {0}")]
    Json(#[from] serde_json::Error),
}

/// Writes one frame.
pub fn write_frame<W: Write, T: Serialize>(w: &mut W, frame: &Frame<T>) -> Result<(), FrameError> {
    let body = Zeroizing::new(serde_json::to_vec(frame)?);
    if body.len() > MAX_FRAME {
        return Err(FrameError::TooLarge);
    }
    let mut out = Zeroizing::new(Vec::with_capacity(4 + body.len()));
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    out.extend_from_slice(&body);
    w.write_all(&out)?;
    w.flush()?;
    Ok(())
}

/// Reads one frame; `None` when the peer closed the connection cleanly
/// between frames.
pub fn read_frame<R: Read, T: DeserializeOwned>(r: &mut R) -> Result<Option<Frame<T>>, FrameError> {
    let mut len = [0u8; 4];
    let mut got = 0;
    while got < 4 {
        match r.read(&mut len[got..]) {
            Ok(0) if got == 0 => return Ok(None),
            Ok(0) => return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into()),
            Ok(n) => got += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e.into()),
        }
    }
    let len = u32::from_be_bytes(len) as usize;
    if len > MAX_FRAME {
        return Err(FrameError::TooLarge);
    }
    let mut body = Zeroizing::new(vec![0u8; len]);
    r.read_exact(&mut body)?;
    Ok(Some(serde_json::from_slice(&body)?))
}

// ---------------------------------------------------------------------------
// Envelope shape

/// Why the daemon refuses a `Put` without decrypting anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShapeError {
    TooLarge,
    NotSealed,
}

/// The daemon's shape check (§6): magic, and a size that is a power of two
/// between [`MIN_STORED`] and [`MAX_STORED`]. It catches a client that
/// forgot to encrypt; it can't prove the bytes are encrypted.
pub fn check_envelope_shape(data: &[u8]) -> Result<(), ShapeError> {
    if data.len() > MAX_STORED {
        return Err(ShapeError::TooLarge);
    }
    if data.len() < MIN_STORED || !data.len().is_power_of_two() || data[..4] != ENVELOPE_MAGIC {
        return Err(ShapeError::NotSealed);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Statements

/// A statement (§5): which executable it covers, which lockers that binary
/// may use, and until when. Parsed only after its signature checks out.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Statement {
    pub format: u32,
    pub app: String,
    pub binary: String,
    pub sha256: String,
    pub issued: String,
    pub expires: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reject_env: Vec<String>,
    #[serde(deserialize_with = "unique_keys")]
    pub lockers: BTreeMap<String, LockerGrant>,
}

/// One locker in a statement.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LockerGrant {
    pub access: Access,
    /// Days, fractions allowed: 0 for never, otherwise more than 0 and at
    /// most [`MAX_LIFETIME_DAYS`] ([`lifetime_secs`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifetime_days: Option<f64>,
}

/// Read, or write (which includes read).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Access {
    Read,
    Write,
}

/// A statement that passed every check.
#[derive(Debug, Clone)]
pub struct CheckedStatement {
    pub app: String,
    pub binary: String,
    pub sha256: String,
    pub issued: u64,
    pub expires: u64,
    pub reject_env: Vec<String>,
    pub lockers: BTreeMap<String, Grant>,
}

/// What one binary may do with one locker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Grant {
    pub write: bool,
    /// Seconds a locker this binary fills lives. For a writer, 0 means it
    /// never expires (`lifetime_days: 0`). A read-only grant has 0 as well,
    /// and never fills a locker.
    pub lifetime_secs: u64,
}

impl Grant {
    /// The expiry of a locker this grant fills at `now`, as stored: Unix
    /// seconds, or 0 for never (§6).
    pub fn expiry_from(&self, now: u64) -> u64 {
        if self.lifetime_secs == 0 {
            0
        } else {
            now.saturating_add(self.lifetime_secs)
        }
    }
}

/// A statement was refused; the message says why.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct StatementError(pub String);

fn refuse<T>(msg: impl Into<String>) -> Result<T, StatementError> {
    Err(StatementError(msg.into()))
}

impl Statement {
    /// Parses a statement's exact text. Unknown fields and duplicate keys are
    /// refused.
    pub fn parse(text: &str) -> Result<Statement, StatementError> {
        serde_json::from_str(text).map_err(|e| StatementError(format!("malformed statement: {e}")))
    }

    /// Checks everything that doesn't need a signature or a hash: format,
    /// names, times against `now`, variables and lockers.
    pub fn check(&self, now: u64) -> Result<CheckedStatement, StatementError> {
        if self.format != 1 {
            return refuse(format!("statement format {} isn't supported", self.format));
        }
        for (what, name) in [("app", &self.app), ("binary", &self.binary)] {
            if !is_valid_name(name) {
                return refuse(format!("{what} name {name:?} isn't [a-z0-9_]{{1,32}}"));
            }
        }
        if self.sha256.len() != 64
            || !self
                .sha256
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        {
            return refuse("sha256 must be 64 lowercase hex digits");
        }
        let Some(issued) = parse_rfc3339(&self.issued) else {
            return refuse("issued must be YYYY-MM-DDTHH:MM:SSZ");
        };
        let Some(expires) = parse_rfc3339(&self.expires) else {
            return refuse("expires must be YYYY-MM-DDTHH:MM:SSZ");
        };
        if expires <= issued {
            return refuse("statement expires before it is issued");
        }
        if expires - issued > MAX_STATEMENT_DAYS * DAY {
            return refuse(format!(
                "statement is valid for more than {MAX_STATEMENT_DAYS} days"
            ));
        }
        if now < issued {
            return refuse(format!("statement isn't valid until {}", self.issued));
        }
        if now >= expires {
            return refuse(format!("statement expired on {}", &self.expires[..10]));
        }
        for var in &self.reject_env {
            if !is_valid_env_pattern(var) {
                return refuse(format!("reject_env entry {var:?} isn't a variable name"));
            }
        }
        let lockers = check_locker_grants(&self.lockers)?;
        Ok(CheckedStatement {
            app: self.app.clone(),
            binary: self.binary.clone(),
            sha256: self.sha256.clone(),
            issued,
            expires,
            reject_env: self.reject_env.clone(),
            lockers,
        })
    }
}

// Succession statements (§8)

/// A succession statement (§8): the old key hands its vault to a new one.
/// Signed by the old key; parsed only after its signature checks out.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SuccessionStatement {
    pub format: u32,
    pub succession: SuccessionLink,
    pub issued: String,
}

/// Which key hands over to which.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SuccessionLink {
    /// The old key's fingerprint, `SHA256:<base64>`.
    pub from: String,
    /// The new key, as one line of a `.pub` file.
    pub to: String,
}

/// A succession whose format, time and shape checked out. The daemon still
/// parses both keys and checks the signature against `from`.
#[derive(Debug, Clone)]
pub struct CheckedSuccession {
    pub from: String,
    pub to: String,
    pub issued: u64,
}

/// Longest `to` line accepted: an Ed25519 key line with a generous comment.
const MAX_KEY_LINE: usize = 1024;

impl SuccessionStatement {
    /// Parses a succession's exact text. Unknown fields are refused.
    pub fn parse(text: &str) -> Result<SuccessionStatement, StatementError> {
        serde_json::from_str(text).map_err(|e| StatementError(format!("malformed: {e}")))
    }

    /// Checks what needs no signature or key parsing: the format, `issued`
    /// against `now`, and that `to` is a single line, so it can only ever be
    /// written to `successions` as one. A succession doesn't expire.
    pub fn check(&self, now: u64) -> Result<CheckedSuccession, StatementError> {
        if self.format != 1 {
            return refuse(format!("format {} isn't supported", self.format));
        }
        let Some(issued) = parse_rfc3339(&self.issued) else {
            return refuse("issued must be YYYY-MM-DDTHH:MM:SSZ");
        };
        if now < issued {
            return refuse(format!("isn't valid until {}", self.issued));
        }
        let SuccessionLink { from, to } = &self.succession;
        if !from.starts_with("SHA256:") {
            return refuse("from must be a SHA256: fingerprint");
        }
        if to.is_empty() || to.len() > MAX_KEY_LINE || to.chars().any(char::is_control) {
            return refuse("to must be one OpenSSH public key line");
        }
        Ok(CheckedSuccession {
            from: from.clone(),
            to: to.clone(),
            issued,
        })
    }
}

// Package manifests (§5)

/// Where root-owned package manifests live on Linux (§5).
pub const DEFAULT_MANIFESTS_DIR: &str = "/usr/share/vaultorno/manifests";

/// Built-in environment variable patterns refused at every level (§7).
pub const BUILTIN_REJECT_ENV: &[&str] = &[
    "LD_*",
    "VK_*",
    "__EGL_VENDOR_LIBRARY_DIRS",
    "__EGL_VENDOR_LIBRARY_FILENAMES",
    "LIBGL_DRIVERS_PATH",
    "GBM_BACKENDS_PATH",
    "GTK_MODULES",
    "GTK_PATH",
    "GIO_MODULE_DIR",
    "GIO_EXTRA_MODULES",
    "QT_PLUGIN_PATH",
    "QT_QPA_PLATFORM_PLUGIN_PATH",
];

/// A root-owned package manifest (`/usr/share/vaultorno/manifests/<app>.json`, §5).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub format: u32,
    pub app: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reject_env: Vec<String>,
    #[serde(deserialize_with = "unique_keys")]
    pub binaries: BTreeMap<String, ManifestBinary>,
}

/// One binary entry inside a [`Manifest`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManifestBinary {
    pub path: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reject_env: Vec<String>,
    #[serde(deserialize_with = "unique_keys")]
    pub lockers: BTreeMap<String, LockerGrant>,
}

/// A manifest that passed format, name, locker and path checks.
#[derive(Debug, Clone)]
pub struct CheckedManifest {
    pub app: String,
    pub reject_env: Vec<String>,
    pub binaries: BTreeMap<String, CheckedManifestBinary>,
}

/// One checked binary inside a [`CheckedManifest`].
#[derive(Debug, Clone)]
pub struct CheckedManifestBinary {
    pub path: String,
    pub reject_env: Vec<String>,
    pub lockers: BTreeMap<String, Grant>,
}

impl Manifest {
    /// Parses a manifest's exact text. Unknown fields and duplicate keys are
    /// refused.
    pub fn parse(text: &str) -> Result<Manifest, StatementError> {
        serde_json::from_str(text).map_err(|e| StatementError(format!("malformed manifest: {e}")))
    }

    /// Checks format, names, paths, `reject_env`, and locker grants.
    pub fn check(&self) -> Result<CheckedManifest, StatementError> {
        if self.format != 1 {
            return refuse(format!("manifest format {} isn't supported", self.format));
        }
        if !is_valid_name(&self.app) {
            return refuse(format!("app name {:?} isn't [a-z0-9_]{{1,32}}", self.app));
        }
        for var in &self.reject_env {
            if !is_valid_env_pattern(var) {
                return refuse(format!("reject_env entry {var:?} isn't a variable name"));
            }
        }
        if self.binaries.is_empty() {
            return refuse("manifest names no binaries");
        }
        let mut all_lockers = std::collections::BTreeSet::new();
        let mut binaries = BTreeMap::new();
        for (bin_name, bin) in &self.binaries {
            if !is_valid_name(bin_name) {
                return refuse(format!(
                    "binary name {bin_name:?} isn't [a-z0-9_]{{1,32}}"
                ));
            }
            if !bin.path.starts_with('/') || bin.path.len() < 2 || bin.path.ends_with('/') {
                return refuse(format!(
                    "binary {bin_name}: path {:?} must be an absolute file path",
                    bin.path
                ));
            }
            for var in &bin.reject_env {
                if !is_valid_env_pattern(var) {
                    return refuse(format!("reject_env entry {var:?} isn't a variable name"));
                }
            }
            let lockers = check_locker_grants(&bin.lockers)?;
            all_lockers.extend(lockers.keys().cloned());
            if all_lockers.len() > MAX_LOCKERS_PER_APP {
                return refuse(format!(
                    "manifest names more than {MAX_LOCKERS_PER_APP} lockers"
                ));
            }
            binaries.insert(
                bin_name.clone(),
                CheckedManifestBinary {
                    path: bin.path.clone(),
                    reject_env: bin.reject_env.clone(),
                    lockers,
                },
            );
        }
        Ok(CheckedManifest {
            app: self.app.clone(),
            reject_env: self.reject_env.clone(),
            binaries,
        })
    }
}

/// Seconds a locker lives when its writer declares `days` (§6). An exact 0
/// means never, and stays 0. Any other value must be more than 0 and at
/// most [`MAX_LIFETIME_DAYS`]; it is rounded up to the next whole second,
/// so the shortest lifetime is one second and it never rounds down to 0.
/// `None` for everything else: a negative number, `-0.0`, NaN, or a value
/// over the limit.
pub fn lifetime_secs(days: f64) -> Option<u64> {
    if days == 0.0 && days.is_sign_positive() {
        return Some(0);
    }
    // `-0.0` and NaN fail both comparisons.
    if days > 0.0 && days <= MAX_LIFETIME_DAYS {
        // Multiplying by a day can't shrink a positive value to 0, so the
        // ceiling is at least 1. At most 65504 × 86400 seconds, far below
        // 2^53, so the product is exact enough and the cast can't overflow.
        Some((days * DAY as f64).ceil() as u64)
    } else {
        None
    }
}

fn check_locker_grants(
    raw: &BTreeMap<String, LockerGrant>,
) -> Result<BTreeMap<String, Grant>, StatementError> {
    if raw.is_empty() {
        return refuse("statement names no lockers");
    }
    if raw.len() > MAX_LOCKERS_PER_APP {
        return refuse(format!(
            "statement names more than {MAX_LOCKERS_PER_APP} lockers"
        ));
    }
    let mut lockers = BTreeMap::new();
    for (name, grant) in raw {
        if !is_valid_name(name) {
            return refuse(format!("locker name {name:?} isn't [a-z0-9_]{{1,32}}"));
        }
        let checked = match (grant.access, grant.lifetime_days) {
            (Access::Read, None) => Grant {
                write: false,
                lifetime_secs: 0,
            },
            (Access::Read, Some(_)) => {
                return refuse(format!(
                    "{name}: lifetime_days only applies to write access"
                ));
            }
            (Access::Write, days) => {
                // 0 means the locker never expires; any other lifetime is
                // rounded up to a whole second (§6).
                let days = days.unwrap_or(f64::from(DEFAULT_LIFETIME_DAYS));
                let Some(secs) = lifetime_secs(days) else {
                    return refuse(format!(
                        "{name}: lifetime_days must be 0 for never, or more \
                         than 0 and at most {MAX_LIFETIME_DAYS}"
                    ));
                };
                Grant {
                    write: true,
                    lifetime_secs: secs,
                }
            }
        };
        lockers.insert(name.clone(), checked);
    }
    Ok(lockers)
}

/// Whether environment variable `name` matches `pattern` (`NAME` or `PREFIX*`, §7).
pub fn env_matches(pattern: &str, name: &str) -> bool {
    match pattern.strip_suffix('*') {
        Some(prefix) => name.starts_with(prefix),
        None => name == pattern,
    }
}

/// First rejected variable in `env_names` matching [`BUILTIN_REJECT_ENV`] or
/// `extra_patterns`, if any.
pub fn find_rejected_env<'a>(
    env_names: &'a [String],
    extra_patterns: &[String],
) -> Option<&'a str> {
    for var in env_names {
        if BUILTIN_REJECT_ENV.iter().any(|p| env_matches(p, var))
            || extra_patterns.iter().any(|p| env_matches(p, var))
        {
            return Some(var.as_str());
        }
    }
    None
}

/// `NAME` or `PREFIX*`, as in the built-in reject list (§7).
pub fn is_valid_env_pattern(var: &str) -> bool {
    let name = var.strip_suffix('*').unwrap_or(var);
    !name.is_empty()
        && name.len() <= 128
        && !name.as_bytes()[0].is_ascii_digit()
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// A map that refuses duplicate keys, which `serde_json` would otherwise
/// accept with the last one winning.
fn unique_keys<'de, D, V>(d: D) -> Result<BTreeMap<String, V>, D::Error>
where
    D: Deserializer<'de>,
    V: Deserialize<'de>,
{
    struct UniqueKeys<V>(PhantomData<V>);

    impl<'de, V: Deserialize<'de>> Visitor<'de> for UniqueKeys<V> {
        type Value = BTreeMap<String, V>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a map with unique keys")
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut out = BTreeMap::new();
            while let Some((key, value)) = map.next_entry::<String, V>()? {
                if out.contains_key(&key) {
                    return Err(A::Error::custom(format!("duplicate locker {key:?}")));
                }
                out.insert(key, value);
            }
            Ok(out)
        }
    }

    d.deserialize_map(UniqueKeys(PhantomData))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time::format_rfc3339;

    const NOW: u64 = 1_792_108_800; // 2026-10-16

    fn text(extra: &str, lockers: &str) -> String {
        format!(
            r#"{{"format":1,"app":"inforno","binary":"autorno","sha256":"{}","issued":"{}","expires":"{}"{extra},"lockers":{lockers}}}"#,
            "ab".repeat(32),
            format_rfc3339(NOW),
            format_rfc3339(NOW + 90 * DAY),
        )
    }

    fn check(extra: &str, lockers: &str) -> Result<CheckedStatement, StatementError> {
        Statement::parse(&text(extra, lockers))?.check(NOW)
    }

    #[test]
    fn accepts_a_good_statement() {
        let c = check(
            "",
            r#"{"api_keys":{"access":"read"},"short":{"access":"write","lifetime_days":7}}"#,
        )
        .unwrap();
        assert_eq!(
            c.lockers["api_keys"],
            Grant {
                write: false,
                lifetime_secs: 0
            }
        );
        assert_eq!(
            c.lockers["short"],
            Grant {
                write: true,
                lifetime_secs: 7 * DAY
            }
        );
        let c = check("", r#"{"api_keys":{"access":"write"}}"#).unwrap();
        assert_eq!(c.lockers["api_keys"].lifetime_secs, 30 * DAY);
        assert_eq!(c.lockers["api_keys"].expiry_from(NOW), NOW + 30 * DAY);

        // 0 means never.
        let c = check("", r#"{"a":{"access":"write","lifetime_days":0}}"#).unwrap();
        assert_eq!(
            c.lockers["a"],
            Grant {
                write: true,
                lifetime_secs: 0
            }
        );
        assert_eq!(c.lockers["a"].expiry_from(NOW), 0);
        // The longest lifetime there is.
        let c = check("", r#"{"a":{"access":"write","lifetime_days":65504}}"#).unwrap();
        assert_eq!(c.lockers["a"].expiry_from(NOW), NOW + 65504 * DAY);
    }

    /// The lifetime, in seconds, of a locker whose writer declares `days`.
    fn lifetime(days: &str) -> Result<u64, StatementError> {
        let lockers = format!(r#"{{"a":{{"access":"write","lifetime_days":{days}}}}}"#);
        check("", &lockers).map(|c| c.lockers["a"].lifetime_secs)
    }

    #[test]
    fn lifetimes_are_days_rounded_up_to_a_second() {
        // Whole and fractional days; part of a second counts as a second.
        assert_eq!(lifetime("90"), Ok(90 * DAY));
        assert_eq!(lifetime("90.0"), Ok(90 * DAY));
        assert_eq!(lifetime("0.5"), Ok(DAY / 2));
        assert_eq!(lifetime("0.012"), Ok(1037)); // 1036.8 seconds
        assert_eq!(lifetime("1e-3"), Ok(87)); // 86.4 seconds
        // Only an exact 0 means never.
        assert_eq!(lifetime("0"), Ok(0));
        assert_eq!(lifetime("0.0"), Ok(0));
        // No lower limit: any positive value lasts at least one second.
        assert_eq!(lifetime("0.00006103515625"), Ok(6)); // 5.27 seconds
        assert_eq!(lifetime("1e-9"), Ok(1));
        assert_eq!(lifetime("5e-324"), Ok(1)); // the smallest positive f64
        // The upper limit: 65504 days, the largest 16-bit float.
        assert_eq!(lifetime("65504"), Ok(65504 * DAY));
        // Everything else is refused.
        for bad in [
            "65504.5", "65505", "1e300", "1e999", "-0", "-0.0", "-1", "-0.5", "-1e-9",
            "\"7\"", "true", "[1]",
        ] {
            assert!(lifetime(bad).is_err(), "{bad}");
        }
        assert_eq!(lifetime_secs(f64::NAN), None);
        assert_eq!(lifetime_secs(f64::INFINITY), None);
    }

    #[test]
    fn refuses_unknown_fields_and_duplicates() {
        assert!(check(r#","extra":1"#, r#"{"a":{"access":"read"}}"#).is_err());
        assert!(check("", r#"{"a":{"access":"read","why":1}}"#).is_err());
        assert!(check("", r#"{"a":{"access":"read"},"a":{"access":"write"}}"#).is_err());
        assert!(check(r#","app":"other""#, r#"{"a":{"access":"read"}}"#).is_err());
    }

    #[test]
    fn refuses_bad_values() {
        assert!(check("", r#"{}"#).is_err());
        assert!(check("", r#"{"Api-Keys":{"access":"read"}}"#).is_err());
        assert!(check("", r#"{"a":{"access":"read","lifetime_days":3}}"#).is_err());
        assert!(check("", r#"{"a":{"access":"write","lifetime_days":-1}}"#).is_err());
        assert!(check("", r#"{"a":{"access":"admin"}}"#).is_err());
        // The identity decides the level; a statement can't ask for one.
        assert!(check(r#","level":"airtight""#, r#"{"a":{"access":"read"}}"#).is_err());
        assert!(
            check(
                r#","reject_env":["BAD-NAME"]"#,
                r#"{"a":{"access":"read"}}"#
            )
            .is_err()
        );
        assert!(
            check(
                r#","reject_env":["MY_PLUGIN_*"]"#,
                r#"{"a":{"access":"read"}}"#
            )
            .is_ok()
        );
        let seventeen: Vec<String> = (0..17)
            .map(|i| format!(r#""l{i}":{{"access":"read"}}"#))
            .collect();
        assert!(check("", &format!("{{{}}}", seventeen.join(","))).is_err());
    }

    #[test]
    fn refuses_bad_windows() {
        let st = Statement::parse(&text("", r#"{"a":{"access":"read"}}"#)).unwrap();
        assert!(st.check(NOW - 1).is_err(), "not yet valid");
        assert!(st.check(NOW + 90 * DAY).is_err(), "expired");
        assert!(st.check(NOW + 90 * DAY - 1).is_ok());
        let mut long = st.clone();
        long.expires = format_rfc3339(NOW + 181 * DAY);
        assert!(long.check(NOW).is_err(), "valid over 180 days");
    }

    #[test]
    fn messages_round_trip() {
        let put = Frame {
            id: 7,
            body: Request::Put {
                locker: "a".into(),
                data: vec![1, 2, 255],
                expected: u64::MAX,
            },
        };
        let mut buf = Vec::new();
        write_frame(&mut buf, &put).unwrap();
        let back: Frame<Request> = read_frame(&mut buf.as_slice()).unwrap().unwrap();
        match back.body {
            Request::Put { data, expected, .. } => {
                assert_eq!(data, vec![1, 2, 255]);
                assert_eq!(expected, u64::MAX);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn error_codes_on_the_wire() {
        for (code, name) in [
            (ErrorCode::NotAllowed, "not_allowed"),
            (ErrorCode::Unavailable, "unavailable"),
            (ErrorCode::VaultChanged, "vault_changed"),
        ] {
            let json = serde_json::to_string(&code).unwrap();
            assert_eq!(json, format!("\"{name}\""));
            assert_eq!(serde_json::from_str::<ErrorCode>(&json).unwrap(), code);
        }
    }

    #[test]
    fn refuses_unknown_message_fields_and_big_frames() {
        let json = br#"{"id":1,"body":{"type":"get","locker":"a","sneaky":true}}"#;
        let mut buf = (json.len() as u32).to_be_bytes().to_vec();
        buf.extend_from_slice(json);
        assert!(read_frame::<_, Request>(&mut buf.as_slice()).is_err());

        let huge = ((MAX_FRAME + 1) as u32).to_be_bytes();
        assert!(matches!(
            read_frame::<_, Request>(&mut huge.as_slice()),
            Err(FrameError::TooLarge)
        ));
        assert!(
            read_frame::<_, Request>(&mut [].as_slice())
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn shape_check() {
        let mut env = vec![0u8; 1024];
        env[..4].copy_from_slice(&ENVELOPE_MAGIC);
        assert_eq!(check_envelope_shape(&env), Ok(()));
        assert_eq!(
            check_envelope_shape(&env[..1000]),
            Err(ShapeError::NotSealed)
        );
        let mut odd = env.clone();
        odd.push(0);
        assert_eq!(check_envelope_shape(&odd), Err(ShapeError::NotSealed));
        env[0] = b'X';
        assert_eq!(check_envelope_shape(&env), Err(ShapeError::NotSealed));
        assert_eq!(
            check_envelope_shape(&vec![0u8; MAX_STORED + 1]),
            Err(ShapeError::TooLarge)
        );
        assert_eq!(
            check_envelope_shape(b"plain text"),
            Err(ShapeError::NotSealed)
        );
    }

    #[test]
    fn manifest_checks_and_refusals() {
        let good = r#"{
            "format": 1,
            "app": "inforno",
            "reject_env": ["INFORNO_PLUGIN_*"],
            "binaries": {
                "inforno": {
                    "path": "/usr/bin/inforno",
                    "lockers": { "api_keys": { "access": "write", "lifetime_days": 30 } }
                },
                "autorno": {
                    "path": "/usr/bin/autorno",
                    "lockers": { "api_keys": { "access": "read" } }
                }
            }
        }"#;
        let m = Manifest::parse(good).unwrap().check().unwrap();
        assert_eq!(m.app, "inforno");
        assert!(m.binaries["inforno"].lockers["api_keys"].write);
        assert!(!m.binaries["autorno"].lockers["api_keys"].write);

        // Relative path refused.
        let rel = r#"{"format":1,"app":"a","binaries":{"b":{"path":"bin/b","lockers":{"k":{"access":"read"}}}}}"#;
        assert!(Manifest::parse(rel).unwrap().check().is_err());

        // Duplicate binary refused.
        let dup = r#"{"format":1,"app":"a","binaries":{"b":{"path":"/bin/b","lockers":{"k":{"access":"read"}}},"b":{"path":"/bin/b2","lockers":{"k":{"access":"read"}}}}}"#;
        assert!(Manifest::parse(dup).is_err());
    }

    #[test]
    fn env_rejection_patterns() {
        let vars = vec![
            "PATH".to_owned(),
            "HOME".to_owned(),
            "VK_LAYER_PATH".to_owned(),
        ];
        assert_eq!(find_rejected_env(&vars, &[]), Some("VK_LAYER_PATH"));

        let clean = vec!["PATH".to_owned(), "CUSTOM_PLUGINS".to_owned()];
        assert_eq!(find_rejected_env(&clean, &[]), None);
        assert_eq!(
            find_rejected_env(&clean, &["CUSTOM_*".to_owned()]),
            Some("CUSTOM_PLUGINS")
        );
    }

    #[test]
    fn succession_checks() {
        let text = |issued: &str, to: &str| {
            format!(
                r#"{{"format":1,"succession":{{"from":"SHA256:abc","to":"{to}"}},"issued":"{issued}"}}"#
            )
        };
        let now = format_rfc3339(NOW);
        let good = SuccessionStatement::parse(&text(&now, "ssh-ed25519 AAAA x")).unwrap();
        assert_eq!(good.check(NOW).unwrap().issued, NOW);
        assert!(good.check(NOW - 1).is_err(), "not yet valid");
        let injected = SuccessionStatement::parse(&text(&now, r"a\nSHA256:x b")).unwrap();
        assert!(injected.check(NOW).is_err(), "one line only");
        let extra = text(&now, "x").replace(r#""issued""#, r#""expires":"x","issued""#);
        assert!(SuccessionStatement::parse(&extra).is_err());
    }
}
