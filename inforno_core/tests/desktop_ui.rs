//! Opt-in screenshot test on a dedicated X11 display. See BUILDING.md.
#![cfg(target_os = "linux")]
mod ui;
use ui::{notes, run};

#[test]
#[ignore = "requires a release desktop binary and an isolated X11 session"]
fn desktop_ui() {
    let tmp = tempfile::tempdir().unwrap();
    let (path, code, _) = run(tmp.path(), "all");
    assert_eq!(notes(&path, &code), ["Saved in the desktop Folio", "Recovered after retry"]);
    assert_eq!(notes(&tmp.path().join("Separate.rni"), &code),
        ["Saved in the desktop Folio", "Recovered after retry", "Concurrent edit"], "it had gone on");
}
