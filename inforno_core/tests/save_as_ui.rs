//! Save As and Save a Copy of a plain Folio, to another drive. Run it like
//! `desktop_ui`, on a dedicated X11 display:
//! `cargo test --release --locked -p inforno_core --test save_as_ui -- --ignored`
#![cfg(target_os = "linux")]
mod ui;
use inforno_core::db;
use ui::plain_notes;
use std::{fs, io::Write, os::unix::fs::MetadataExt, path::Path, process::Stdio};

#[test]
#[ignore = "requires a release desktop binary and an isolated X11 session"]
fn save_as_ui() {
    let (tmp, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir_in("/dev/shm").unwrap());
    let device = |path: &Path| fs::metadata(path).unwrap().dev();
    assert_ne!(device(tmp.path()), device(other.path()), "needs another file system");
    let path = tmp.path().join("notebook.rno");
    drop(db::connect_folio_db(&path).unwrap());
    let mut child = ui::script(&path, "save-as").arg(other.path()).stdin(Stdio::piped()).spawn().unwrap();
    writeln!(child.stdin.take().unwrap(), "-\n-\n-").unwrap(); // there are no credentials
    assert!(child.wait().unwrap().success());
    // The old file stays as it was. Everything later is in the new one.
    assert_eq!(plain_notes(&path), ["One"]);
    assert_eq!(plain_notes(&other.path().join("copy.rno")), ["One"]);
    assert_eq!(plain_notes(&other.path().join("next.rno")), ["One", "Two", "Three", "Four"]);
    let mut names: Vec<_> = fs::read_dir(other.path()).unwrap().flatten().map(|e| e.file_name()).collect();
    names.sort();
    assert_eq!(names, ["copy.rno", "next.rno"], "nothing else is left behind");
}
