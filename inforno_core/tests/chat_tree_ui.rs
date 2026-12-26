//! The chat tree in the desktop app. Run it like `desktop_ui`, on a dedicated
//! X11 display:
//! `cargo test --release --locked -p inforno_core --test chat_tree_ui -- --ignored`
#![cfg(target_os = "linux")]
mod ui;
use inforno_core::db::{fetch_chat_titles, protected::Protected};
use ui::{notes, run};

#[test]
#[ignore = "requires a release desktop binary and an isolated X11 session"]
fn chat_tree_ui() {
    let tmp = tempfile::tempdir().unwrap();
    let (path, code, _) = run(tmp.path(), "chat-tree");
    assert_eq!(notes(&path, &code), ["Deeper"], "only the chat that was moved to the top is left");
    let (conn, _) = Protected::open(&path, &code).unwrap();
    let chats = fetch_chat_titles(&conn).unwrap();
    assert_eq!((chats.len(), chats[0].parent), (1, None));
}
