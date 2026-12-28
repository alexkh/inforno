//! Two desktop windows on one plain Folio, and a sync program that replaces the
//! file. Run it like `desktop_ui`, on a dedicated X11 display:
//! `cargo test --release --locked -p inforno_core --test two_windows_ui -- --ignored`
#![cfg(target_os = "linux")]
mod ui;
use inforno_core::db;
use std::{io::Write, process::Stdio};

#[test]
#[ignore = "requires a release desktop binary and an isolated X11 session"]
fn two_windows_ui() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("notebook.rno");
    drop(db::connect_folio_db(&path).unwrap());
    let mut child = ui::script(&path, "two-windows").stdin(Stdio::piped()).spawn().unwrap();
    writeln!(child.stdin.take().unwrap(), "-\n-\n-").unwrap(); // there are no credentials
    assert!(child.wait().unwrap().success());
    // Each window wrote into the chat that the other one had changed.
    assert_eq!(ui::plain_notes(&path), ["One", "Two", "Three"]);
    assert_eq!(ui::plain_notes(&tmp.path().join("moved.rno")), ["One", "Two", "Three", "Four"]);
    let chats = db::fetch_chat_titles(&db::connect_folio_db(&path).unwrap()).unwrap();
    assert_eq!(chats.len(), 1, "both wrote into the same chat");
}
