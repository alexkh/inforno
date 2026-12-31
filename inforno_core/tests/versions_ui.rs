//! Older versions of an encrypted Folio in the desktop app. Run it like
//! `desktop_ui`, on a dedicated X11 display:
//! `cargo test --release --locked -p inforno_core --test versions_ui -- --ignored`
#![cfg(target_os = "linux")]
mod ui;
use ui::{notes, run};

#[test]
#[ignore = "requires a release desktop binary and an isolated X11 session"]
fn versions_ui() {
    let tmp = tempfile::tempdir().unwrap();
    let (path, code, _) = run(tmp.path(), "versions");
    assert_eq!(notes(&path, &code), ["First", "In the older one"]);
}
