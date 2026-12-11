//! The handshake against a real daemon on a Unix socket (design doc §7.7,
//! §9): a client outside `MIN_PROTOCOL..=PROTOCOL` is turned away before any
//! challenge, and only the process that connected may answer the challenge;
//! another process sharing the connection is refused, as the kernel stamps
//! its own pid on what it sends. The confirmation's other rejection branches
//! are unit-tested in `server.rs` (`check_confirmation`).
//!
//! Needs the development identity, so run:
//!
//! ```sh
//! cargo test --release -p vaultorno --features test_identity --test handshake
//! ```

#![cfg(feature = "test_identity")]

use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::thread;

use vaultorno_client::protocol::{
    ErrorCode, Frame, PROTOCOL, Request, Response, read_frame, write_frame,
};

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

/// Connects, says `Hello`, and returns the connection with the challenge's
/// bytes.
fn hello_and_challenge(socket: &Path) -> (UnixStream, Vec<u8>) {
    let mut stream = UnixStream::connect(socket).unwrap();
    write_frame(
        &mut stream,
        &Frame {
            id: 1,
            body: Request::Hello {
                protocol: PROTOCOL,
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
    match reply.body {
        Response::Challenge { nonce } => (stream, nonce),
        other => panic!("expected a challenge, got {other:?}"),
    }
}

fn confirm(nonce: Vec<u8>) -> Frame<Request> {
    Frame {
        id: 2,
        body: Request::Confirm { nonce },
    }
}

/// A process that shares the connection, here `cat` with it as its standard
/// output, sends exactly the bytes the process that connected would. The
/// kernel stamps its own pid on them, so the daemon refuses and sends no
/// half (§7.7, §13).
#[test]
fn only_the_process_that_connected_may_confirm() {
    let dir = tempfile::tempdir().unwrap();
    let socket = start_daemon(dir.path());

    // The process that connected answers: the daemon welcomes it.
    let (mut stream, nonce) = hello_and_challenge(&socket);
    write_frame(&mut stream, &confirm(nonce)).unwrap();
    let reply: Frame<Response> = read_frame(&mut stream).unwrap().unwrap();
    assert!(
        matches!(reply.body, Response::Welcome { .. }),
        "{:?}",
        reply.body
    );

    // The same answer, printed by another process onto the connection.
    let (mut stream, nonce) = hello_and_challenge(&socket);
    let mut bytes = Vec::new();
    write_frame(&mut bytes, &confirm(nonce)).unwrap();
    let frame_file = dir.path().join("confirm.frame");
    std::fs::write(&frame_file, &bytes).unwrap();
    let shared: OwnedFd = stream.try_clone().unwrap().into();
    let status = Command::new("cat")
        .arg(&frame_file)
        .stdout(Stdio::from(shared))
        .status()
        .unwrap();
    assert!(status.success());
    let reply: Frame<Response> = read_frame(&mut stream).unwrap().unwrap();
    match reply.body {
        Response::Error { code, .. } => assert_eq!(code, ErrorCode::NotAllowed),
        other => panic!("another process confirmed: {other:?}"),
    }
}
