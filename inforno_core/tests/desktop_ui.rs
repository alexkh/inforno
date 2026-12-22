//! Opt-in screenshot test on a dedicated X11 display. See BUILDING.md.
#![cfg(target_os = "linux")]
use inforno_core::db::{self, protected::{self, Protected}};
use inforno_folio::types::Chat;
use std::{fs, io::Write, path::Path, process::{Command, Stdio}};

#[test]
#[ignore = "requires a release desktop binary and an isolated X11 session"]
fn desktop_ui() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("Notebook.rne");
    let mut conn = db::open_scratch_folio().unwrap();
    let mut chat = Chat { title: "Field notes".into(), ..Default::default() };
    db::mk_chat(&conn, &mut chat).unwrap();
    let pending = protected::new_credentials().unwrap();
    let code = pending.secrets.code.clone().unwrap();
    let words = pending.secrets.words.clone().unwrap();
    let key = pending.secrets.rnekey.clone().unwrap();
    Protected::create(&path, pending, &mut conn).unwrap();
    let mut bad = fs::read(&path).unwrap();
    bad[4] = 2;
    fs::write(tmp.path().join("Newer.rne"), &bad).unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../inforno_gui/desktop_ui.py");
    let mut child = Command::new("python3").arg(script).arg(&path)
        .stdin(Stdio::piped()).spawn().unwrap();
    writeln!(child.stdin.take().unwrap(), "{}\n{}\n{}", *code, *key, *words).unwrap();
    assert!(child.wait().unwrap().success());
    let notes = |file: &Path| {
        let (conn, _) = Protected::open(file, &code).unwrap();
        assert_eq!(conn.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0)).unwrap(), "ok");
        let mut query = conn.prepare("SELECT content FROM rno_msg WHERE role='cell' ORDER BY id").unwrap();
        query.query_map([], |r| r.get::<_, String>(0)).unwrap()
            .collect::<rusqlite::Result<Vec<_>>>().unwrap()
    };
    assert_eq!(notes(&path), ["Saved in the desktop Folio", "Recovered after retry"]);
    assert_eq!(notes(&tmp.path().join("Separate.rne")), ["Concurrent edit"]);
}
