//! A vault deleted while an app is still connected (design doc §6, §9): the
//! daily sweep removes a vault with no filled locker for 90 days, daemon's
//! half included, and `vaultorno forget` empties one. The connection's key
//! was made with the old half, so a `Put` after that must be refused with
//! `VaultChanged` and write nothing, rather than store a locker no later
//! connection can decrypt.
//!
//! Speaks the protocol over a raw socket from this process, which is the
//! process the daemon inspects, so the confirmation (§7.7) passes. Needs the
//! development identity:
//!
//! ```sh
//! cargo test --release -p vaultorno --features test_identity --test vault_changed
//! ```

#![cfg(feature = "test_identity")]

use std::fs;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use vaultorno::identity::{InProcessInspector, ManifestIdentity, SignedIdentity};
use vaultorno::master_key::{MasterKey, Sealing};
use vaultorno::server::Server;
use vaultorno::store::Store;
use vaultorno_client::protocol::{
    ENVELOPE_MAGIC, ErrorCode, Frame, MIN_STORED, PROTOCOL, Request, Response, read_frame,
    write_frame,
};
use vaultorno_client::time::{Clock, DAY, SystemClock, format_rfc3339};

const APP: &str = "changed";
const VAULT: &str = "test_changed";

/// Starts a development daemon on a socket under `dir`; returns the socket
/// and the state folder.
fn start_daemon(dir: &Path) -> (PathBuf, PathBuf) {
    let socket = dir.join("vaultorno.sock");
    let state = dir.join("state");
    let store = Store::open(&state, MasterKey::new(&[7; 32], Sealing::Unsealed)).unwrap();
    let identity = SignedIdentity::new(
        ManifestIdentity::new(Arc::new(InProcessInspector), true).without_manifests(),
        store.root(),
    );
    let server = Server::new(store, Box::new(identity), Arc::new(SystemClock));
    let listener = vaultorno::activation::bind(&socket, 0o666).unwrap();
    thread::spawn(move || {
        let _ = server.listen(listener);
    });
    while !socket.exists() {
        thread::sleep(Duration::from_millis(5));
    }
    (socket, state)
}

fn statement() -> String {
    let now = SystemClock.now();
    serde_json::json!({
        "format": 1,
        "app": APP,
        "binary": "changed",
        "sha256": "0".repeat(64),
        "issued": format_rfc3339(now - 60),
        "expires": format_rfc3339(now + 7 * DAY),
        "lockers": { "api_keys": { "access": "write", "lifetime_days": 1 } },
    })
    .to_string()
}

fn ask(stream: &mut UnixStream, id: u32, body: Request) -> Response {
    write_frame(stream, &Frame { id, body }).unwrap();
    let reply: Frame<Response> = read_frame(stream).unwrap().unwrap();
    assert_eq!(reply.id, id);
    reply.body
}

/// Hello, challenge, confirm; returns the connection and the half.
fn open(socket: &Path) -> (UnixStream, Vec<u8>) {
    let mut stream = UnixStream::connect(socket).unwrap();
    let hello = Request::Hello {
        protocol: PROTOCOL,
        statement: Some(statement()),
        signature: None,
        succession: None,
        succession_signature: None,
        environment: Vec::new(),
    };
    let Response::Challenge { nonce } = ask(&mut stream, 1, hello) else {
        panic!("no challenge");
    };
    match ask(&mut stream, 2, Request::Confirm { nonce }) {
        Response::Welcome { vault, half, .. } => {
            assert_eq!(vault, VAULT);
            (stream, half)
        }
        other => panic!("{other:?}"),
    }
}

/// Data shaped like a client envelope; the daemon checks only its shape.
fn envelope() -> Vec<u8> {
    let mut data = vec![0x5a; MIN_STORED];
    data[..4].copy_from_slice(&ENVELOPE_MAGIC);
    data
}

fn put(stream: &mut UnixStream, id: u32) -> Response {
    ask(
        stream,
        id,
        Request::Put {
            locker: "api_keys".into(),
            data: envelope(),
            expected: 0,
        },
    )
}

#[test]
fn a_put_into_a_vault_deleted_since_welcome_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (socket, state) = start_daemon(dir.path());
    let vault_dir = state
        .join("users")
        .join(rustix::process::getuid().as_raw().to_string())
        .join(VAULT);

    let (mut stream, first_half) = open(&socket);
    // What the sweep does to a stale vault (sweep.rs): the whole folder,
    // daemon's half included.
    fs::remove_dir_all(&vault_dir).unwrap();

    match put(&mut stream, 3) {
        Response::Error {
            code: ErrorCode::VaultChanged,
            ..
        } => {}
        other => panic!("expected VaultChanged, got {other:?}"),
    }
    assert!(
        !vault_dir.join("lockers").join("api_keys").exists(),
        "nothing was written"
    );
    assert!(
        !vault_dir.join("daemon_half").exists(),
        "Put doesn't make a new half"
    );

    // Opened again, it's a new vault with a new half, and writes work.
    let (mut again, second_half) = open(&socket);
    assert_ne!(first_half, second_half);
    assert!(matches!(put(&mut again, 3), Response::Stored { .. }));
    // The old connection still can't write into the new vault.
    assert!(matches!(
        put(&mut stream, 4),
        Response::Error {
            code: ErrorCode::VaultChanged,
            ..
        }
    ));
}

#[test]
fn an_unchanged_vault_takes_puts_as_before() {
    let dir = tempfile::tempdir().unwrap();
    let (socket, _state) = start_daemon(dir.path());
    let (mut stream, _half) = open(&socket);
    assert!(matches!(put(&mut stream, 3), Response::Stored { .. }));
}
