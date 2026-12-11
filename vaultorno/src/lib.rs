//! vaultorno: a locker room for disposable secrets.
//!
//! One executable, run in modes (design doc §3). The daemon is blind: it
//! stores and serves the client's envelopes, sealed again under its master
//! key, and never sees a key to them.
//!
//! This library exists for the `vaultorno` executable and its tests. It is
//! not a stable API and may change in any release: apps use
//! `vaultorno_client`, and build tools that sign statements use
//! `vaultorno_client`'s `verify` feature.

#![forbid(unsafe_code)]

#[cfg(not(target_os = "linux"))]
compile_error!(
    "vaultorno (the daemon, the inspector and the admin commands) runs on Linux only \
     (design doc §7). Apps on other platforms use vaultorno_client, which seals lockers \
     with the OS instead."
);

pub mod activation;
pub mod admin;
pub mod check;
pub mod identity;
pub mod init;
pub mod log;
pub mod master_key;
pub mod memory;
pub mod server;
pub mod signing;
pub mod store;
pub mod sweep;

// Shared with apps' security reports (§12).
pub use vaultorno_client::swap;
pub use vaultorno_client::time;
