//! The list of Folios saved for one-click unlock, in the API Keys window.
//! Run it like `one_click_ui`:
//! `cargo test --release --locked -p inforno_core --test saved_list_ui -- --ignored`
#![cfg(target_os = "linux")]
mod ui;
use ui::{notes, run};

/// Saves an access code in this account's own store, and removes it again.
#[test]
#[ignore = "also requires vaultorno, or systemd 256 without it"]
fn saved_list_ui() {
    let tmp = tempfile::tempdir().unwrap();
    let (path, code, _) = run(tmp.path(), "saved-list");
    assert!(notes(&path, &code).is_empty(), "only the saved code is gone, not the Folio");
}
