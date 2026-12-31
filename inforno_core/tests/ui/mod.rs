//! What the desktop UI tests share. Each has a file of its own, since both
//! need the display to themselves.
#![allow(dead_code)] // each uses a part
use inforno_core::db::{self, protected::{self, Protected}};
use inforno_folio::types::Chat;
use std::{fs, io::Write, path::{Path, PathBuf}, process::{Command, Stdio}};

pub fn script(folio: &Path, mode: &str) -> Command {
    let mut command = Command::new("python3");
    command.arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../inforno_gui/desktop_ui.py")).arg(folio).arg(mode);
    command
}

/// Every message of a plain Folio, the oldest first.
pub fn plain_notes(file: &Path) -> Vec<String> {
    let conn = db::connect_folio_db(file).unwrap();
    assert_eq!(conn.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0)).unwrap(), "ok");
    let mut query = conn.prepare("SELECT content FROM rno_msg ORDER BY id").unwrap();
    query.query_map([], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap()
}

/// A new, empty encrypted Folio: its access code and recovery key.
pub fn encrypted(path: &Path) -> (String, String) {
    let pending = protected::new_credentials().unwrap();
    let code = pending.secrets.code.as_ref().unwrap().to_string();
    let key = pending.secrets.rnikey.as_ref().unwrap().to_string();
    Protected::create(path, pending, &mut db::open_scratch_folio().unwrap()).unwrap();
    (code, key)
}

/// Runs the script on a new encrypted Folio in `dir`, and gives back its
/// path, access code and recovery key.
pub fn run(dir: &Path, mode: &str) -> (PathBuf, String, String) {
    run_with(dir, mode, "")
}

/// The same, with what `sql` adds to the Folio.
pub fn run_with(dir: &Path, mode: &str, sql: &str) -> (PathBuf, String, String) {
    let path = dir.join("Notebook.rni");
    let mut conn = db::open_scratch_folio().unwrap();
    conn.execute_batch(sql).unwrap();
    let mut chat = Chat { title: "Field notes".into(), ..Default::default() };
    db::mk_chat(&conn, &mut chat).unwrap();
    let pending = protected::new_credentials().unwrap();
    let code = pending.secrets.code.clone().unwrap();
    let words = pending.secrets.words.clone().unwrap();
    let key = pending.secrets.rnikey.clone().unwrap();
    Protected::create(&path, pending, &mut conn).unwrap();
    let mut bad = fs::read(&path).unwrap();
    bad[4] = 2;
    fs::write(dir.join("Newer.rni"), &bad).unwrap();
    let mut child = script(&path, mode).stdin(Stdio::piped()).spawn().unwrap();
    writeln!(child.stdin.take().unwrap(), "{}\n{}\n{}", *code, *key, *words).unwrap();
    assert!(child.wait().unwrap().success());
    (path, code.to_string(), key.to_string())
}

pub fn notes(file: &Path, credential: &str) -> Vec<String> {
    let (conn, _) = Protected::open(file, credential).unwrap();
    assert_eq!(conn.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0)).unwrap(), "ok");
    let mut query = conn.prepare("SELECT content FROM rno_msg WHERE role='cell' ORDER BY id").unwrap();
    query.query_map([], |r| r.get::<_, String>(0)).unwrap()
        .collect::<rusqlite::Result<Vec<_>>>().unwrap()
}
