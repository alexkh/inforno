//! "Save a copy with new keys" in the desktop app. Run it like `desktop_ui`,
//! on a dedicated X11 display:
//! `cargo test --release --locked -p inforno_core --test new_keys_ui -- --ignored`
#![cfg(target_os = "linux")]
mod ui;
use inforno_core::db::protected::{Identity, Protected};
use std::fs;
use ui::{notes, run};

#[test]
#[ignore = "requires a release desktop binary and an isolated X11 session"]
fn new_keys_ui() {
    let tmp = tempfile::tempdir().unwrap();
    let (path, code, key) = run(tmp.path(), "new-keys");
    let copy = path.with_file_name("Notebook-new.rne");
    assert_eq!(notes(&path, &code), ["Before"], "the old file stays as it was");
    for old in [&code, &key] {
        assert!(Protected::open(&copy, old).is_err());
    }
    assert_ne!(Identity::read(&path).unwrap().id, Identity::read(&copy).unwrap().id);
    // The script opened the copy with its new code and saw both notes. Here:
    // nothing readable is left beside it, in either file or a third one.
    for entry in fs::read_dir(tmp.path()).unwrap().flatten().filter(|e| e.path().is_file()) {
        let bytes = fs::read(entry.path()).unwrap();
        assert!(bytes.starts_with(b"RNE\0"), "{:?}", entry.path());
        assert!(!bytes.windows(6).any(|w| w == b"Before"), "{:?}", entry.path());
    }
}
