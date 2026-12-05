//! The protocol range (design doc §9), against a real daemon on a Unix
//! socket: a client outside `MIN_PROTOCOL..=PROTOCOL` is turned away before
//! any challenge. The confirmation's rejection branches are unit-tested in
//! `server.rs` (`check_confirmation`); the end-to-end round trip, which now
//! goes through the challenge and confirmation, is in `end_to_end.rs`.
//!
//! Needs the development identity, so run:
//!
//! ```sh
//! cargo test --release -p vaultorno --features test_identity --test handshake
//! ```

#![cfg(feature = "test_identity")]

use std::path::Path;
use std::sync::Arc;
use std::thread;

use vaultorno::identity::{InProcessInspector, ManifestIdentity, SignedIdentity};
use vaultorno::master_key::{MasterKey, Sealing};
use vaultorno::server::Server;
use vaultorno::store::Store;
use vaultorno_client::time::{Clock, DAY, SystemClock, format_rfc3339};

const APP: &str = "handshake";

fn unsigned_statement() -> String {
    let now = SystemClock.now();
    serde_json::json!({
        "format": 1,
        "app": APP,
        "binary": "handshake",
        "sha256": "0".repeat(64),
        "issued": format_rfc3339(now - 60),
        "expires": format_rfc3339(now + 7 * DAY),
        "lockers": { "api_keys": { "access": "write", "lifetime_days": 1 } },
    })
    .to_string()
}

/// Starts a development daemon (test identity, in-process inspector) on a
/// socket under `dir`, and returns the socket path.
fn start_daemon(dir: &Path) -> std::path::PathBuf {
    let socket = dir.join("vaultorno.sock");
    let state = dir.join("state");
    let store = Store::open(&state, MasterKey::new(&[7; 32], Sealing::Unsealed)).unwrap();
    let identity = SignedIdentity::new(
        // Trusts no real file: test fallback opens `test_<app>` for an
        // unsigned statement, and the in-process inspector inspects the
        // caller (ourselves) without a separate service.
        ManifestIdentity::new(Arc::new(InProcessInspector), true).without_manifests(),
        store.root(),
    );
    let server = Server::new(store, Box::new(identity), Arc::new(SystemClock));
    let listener = vaultorno::activation::bind(&socket, 0o666).unwrap();
    thread::spawn(move || {
        let _ = server.listen(listener);
    });
    while !socket.exists() {
        thread::sleep(std::time::Duration::from_millis(5));
    }
    socket
}

/// A client that speaks an unsupported protocol is turned away before any
/// challenge (§9).
#[test]
fn an_unsupported_protocol_is_refused() {
    use std::os::unix::net::UnixStream;
    use vaultorno_client::protocol::{
        Frame, Request, Response, read_frame, write_frame,
    };
    let dir = tempfile::tempdir().unwrap();
    let socket = start_daemon(dir.path());
    let mut stream = UnixStream::connect(&socket).unwrap();
    write_frame(
        &mut stream,
        &Frame {
            id: 1,
            body: Request::Hello {
                protocol: 99,
                statement: Some(unsigned_statement()),
                signature: None,
                succession: None,
                succession_signature: None,
                environment: Vec::new(),
            },
        },
    )
    .unwrap();
    let reply: Frame<Response> = read_frame(&mut stream).unwrap().unwrap();
    assert!(
        matches!(reply.body, Response::Error { .. }),
        "{:?}",
        reply.body
    );
}
