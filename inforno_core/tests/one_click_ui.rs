//! One-click unlock in the desktop app. Run it like `desktop_ui`, on a
//! dedicated X11 display, where vaultorno or `systemd-creds --user` works:
//! `cargo test --release --locked -p inforno_core --test one_click_ui -- --ignored`
#![cfg(target_os = "linux")]
mod ui;
use inforno_core::db::protected::Protected;
use ui::{notes, run};

/// Saves an access code in this account's own store, and removes it again.
#[test]
#[ignore = "also requires vaultorno, or systemd 256 without it"]
fn one_click_ui() {
    let tmp = tempfile::tempdir().unwrap();
    let (path, code, key) = run(tmp.path(), "one-click");
    assert_eq!(notes(&path, &key), ["Typed", "One click", "One click, new code", "Forgotten"]);
    assert!(Protected::open(&path, &code).is_err(), "the first code was replaced");
}
