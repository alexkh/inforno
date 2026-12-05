use std::io;

use crate::protocol::{ErrorCode, FrameError, StatementError};

/// Everything that can go wrong for an app using a vault. New kinds may be
/// added in any release, so a `match` on it needs a `_` arm.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("i/o error: {0}")]
    Io(#[from] io::Error),
    #[error("protocol error: {0}")]
    Protocol(String),
    #[error("protocol mismatch: {0}")]
    ProtocolMismatch(String),
    #[error("not allowed: {0}")]
    NotAllowed(String),
    #[error("unknown locker: {0}")]
    UnknownLocker(String),
    #[error("conflict: the locker changed since it was read")]
    Conflict,
    #[error("too large: {0}")]
    TooLarge(String),
    #[error("not sealed: {0}")]
    NotSealed(String),
    #[error("storage error: {0}")]
    Storage(String),
    #[error("busy: {0}")]
    Busy(String),
    /// The machine can't serve this vault, whoever asks: `ptrace_scope` too
    /// low, or no Yama (§9). Only an administrator can change that.
    #[error("unavailable on this machine: {0}")]
    Unavailable(String),
    /// The vault was deleted or emptied since this `Vault` opened it (§6):
    /// the daily sweep removes a vault with no filled locker for 90 days,
    /// and `vaultorno forget` empties one. Nothing was written. Open the
    /// vault again (a new, empty one) and retry.
    #[error("the vault changed since it was opened, and nothing was written: {0}")]
    VaultChanged(String),
    /// No valid statement was found for this executable (§5).
    #[error("no valid statement: {0}")]
    NoStatement(String),
    /// The user's half is missing while lockers aren't empty (§6).
    #[error(
        "the user's half of this vault's key is missing, but the vault isn't empty, so its \
         lockers can't be read; an administrator can empty it with `vaultorno forget`"
    )]
    KeyUnavailable,
    /// An envelope was sealed under a different app key: one of the halves
    /// changed (§6).
    #[error("this locker was sealed under a different app key")]
    KeyMismatch,
    /// An envelope or sealed file fails to decrypt.
    #[error("a locker failed to decrypt")]
    Corrupt,
    #[error("invalid name {0:?}: names are [a-z0-9_]{{1,32}}")]
    InvalidName(String),
    /// The user's half, or a private folder, has the wrong owner, mode or size.
    #[error("refused a private file: {0}")]
    Private(String),
    /// The OS sealer of the `Local` backend failed.
    #[error("sealer failed: {0}")]
    Sealer(String),
    /// `startup` couldn't do what an app must do first (§13).
    #[error("startup: {0}")]
    Startup(String),
}

impl Error {
    pub(crate) fn from_daemon(code: ErrorCode, message: String) -> Error {
        match code {
            ErrorCode::ProtocolMismatch => Error::ProtocolMismatch(message),
            ErrorCode::NotAllowed => Error::NotAllowed(message),
            ErrorCode::UnknownLocker => Error::UnknownLocker(message),
            ErrorCode::Conflict => Error::Conflict,
            ErrorCode::TooLarge => Error::TooLarge(message),
            ErrorCode::NotSealed => Error::NotSealed(message),
            ErrorCode::Storage => Error::Storage(message),
            ErrorCode::Busy => Error::Busy(message),
            ErrorCode::Unavailable => Error::Unavailable(message),
            ErrorCode::VaultChanged => Error::VaultChanged(message),
        }
    }
}

impl From<FrameError> for Error {
    fn from(e: FrameError) -> Error {
        match e {
            FrameError::Io(e) => Error::Io(e),
            other => Error::Protocol(other.to_string()),
        }
    }
}

impl From<StatementError> for Error {
    fn from(e: StatementError) -> Error {
        Error::NoStatement(e.0)
    }
}
