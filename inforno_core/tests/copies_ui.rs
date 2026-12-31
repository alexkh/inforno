//! Copies of a large encrypted Folio in the desktop app, while someone types, locks and
//! closes the window. It needs about 3 GiB of memory and of disk. Run it like
//! `desktop_ui`, on a dedicated X11 display:
//! `cargo test --release --locked -p inforno_core --test copies_ui -- --ignored`
#![cfg(target_os = "linux")]
mod ui;
use inforno_core::db::protected::Protected;
use ui::{notes, plain_notes, run_with};

#[test]
#[ignore = "requires a release desktop binary and an isolated X11 session"]
fn copies_ui() {
    let tmp = tempfile::tempdir().unwrap();
    let noise = "CREATE TABLE noise(x);
        WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 400)
        INSERT INTO noise SELECT randomblob(1048576) FROM n;";
    let (path, code, _) = run_with(tmp.path(), "copies", noise);
    let file = |name: &str| tmp.path().join(name);
    assert_eq!(notes(&path, &code), ["One"], "the old file stays");
    assert_eq!(notes(&file("then.rni"), &code), ["One", "Two"], "typed while it was saved");
    // "Four" is in it only if autosave was faster than the last Save As.
    assert_eq!(notes(&file("next.rni"), &code)[..3], ["One", "Two", "Three"]);
    assert_eq!(notes(&file("copy.rni"), &code), ["One", "Two", "Three"]);
    assert_eq!(plain_notes(&file("plain.rno")), ["One", "Two", "Three", "Four"]);
    assert_eq!(notes(&file("last.rni"), &code), ["One", "Two", "Three", "Four"]);
    assert_eq!(notes(&file("final.rni"), &code), ["One", "Two", "Three", "Four"], "written although the window was closed");
    let (conn, _) = Protected::open(&file("final.rni"), &code).unwrap();
    let noise: i64 = conn.query_row("SELECT sum(length(x)) FROM noise", [], |r| r.get(0)).unwrap();
    assert_eq!(noise, 400 << 20);
    let left: Vec<_> = std::fs::read_dir(tmp.path()).unwrap().flatten().map(|e| e.file_name())
        .filter(|name| name.to_string_lossy().ends_with("-tmp")).collect();
    assert!(left.is_empty(), "{left:?}");
}
