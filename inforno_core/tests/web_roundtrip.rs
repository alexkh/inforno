//! A desktop-created file, the browser's image path, and a real desktop reopen.
use std::{fs, path::Path};
use inforno_core::db;
use inforno_folio::{image, types::{Chat, ChatMsg, ModelPreset, MsgRole, Talker}};
use rusqlite::{Connection, types::Value};

fn fixture(path: &Path) -> i64 {
    let conn = db::connect_folio_db(path).unwrap();
    let mut preset = ModelPreset { title: "Test model".into(), model: "demo".into(), ..Default::default() };
    db::save_model_preset(&conn, &mut preset).unwrap();
    let mut models = Chat { title: "Model history".into(), ..Default::default() };
    models.talkers[1] = Talker {
        name: "Reader".into(), talker_ind: 1, preset: Some(preset.clone()), ..Default::default()
    };
    models.talkers[1].preset_selection.id = preset.id;
    db::mk_chat(&conn, &mut models).unwrap();
    for role in [MsgRole::User, MsgRole::Assistant] {
        let mut msg = ChatMsg {
            msg_role: role, content: "Keep this transcript".into(),
            reasoning: Some("Reasoning".into()), details: Some("[]".into()),
            preset_id: preset.id, preset: Some(preset.clone()), ..Default::default()
        };
        db::mk_msg(&conn, &mut msg).unwrap();
        db::add_msg(&conn, models.id, msg.id, &[models.talkers[0].id, models.talkers[1].id]).unwrap();
    }
    let mut chat = Chat { title: "Notebook".into(), ..Default::default() };
    db::mk_chat(&conn, &mut chat).unwrap();
    let mut cell = ChatMsg { msg_role: MsgRole::Cell, content: "First draft".into(), ..Default::default() };
    db::mk_msg(&conn, &mut cell).unwrap();
    db::add_msg(&conn, chat.id, cell.id, &[chat.talkers[0].id]).unwrap();
    conn.execute_batch(
        "CREATE TABLE private_data(k INTEGER PRIMARY KEY, v BLOB);
         INSERT INTO private_data VALUES (1, x'007F80FF');
         CREATE VIEW private_view AS SELECT k FROM private_data;
         PRAGMA user_version=42;"
    ).unwrap();
    cell.id
}

fn rows(db: &Connection, sql: &str) -> Vec<Vec<Value>> {
    let mut stmt = db.prepare(sql).unwrap();
    let count = stmt.column_count();
    stmt.query_map([], |r| (0..count).map(|i| r.get(i)).collect::<rusqlite::Result<Vec<Value>>>())
        .unwrap().collect::<rusqlite::Result<_>>().unwrap()
}

fn roundtrip(browser: bool) {
    let dir = tempfile::tempdir().unwrap();
    let original = dir.path().join("Notebook.rno");
    let downloaded = dir.path().join("Downloaded.rno");
    let id = fixture(&original);
    let input = fs::read(&original).unwrap();
    if browser {
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../inforno_web/roundtrip.py");
        assert!(std::process::Command::new("python3").arg(script)
            .arg(&original).arg(&downloaded).status().unwrap().success());
    } else {
        let mut conn = image::decode(&input).unwrap();
        db::mod_msg_content(&conn, id, "Revised").unwrap();
        fs::write(&downloaded, image::encode(&mut conn).unwrap()).unwrap();
    }
    assert_eq!(fs::read(&original).unwrap(), input);
    let expected = image::decode(&input).unwrap();
    expected.execute("UPDATE rno_msg SET content='Revised' WHERE id=?1", [id]).unwrap();
    let actual = db::connect_folio_db(&downloaded).unwrap();
    compare(&expected, &actual);
}

fn compare(expected: &Connection, actual: &Connection) {
    for table in ["rno_chat", "rno_talker", "rno_msg", "rno_msg_map", "rno_model_preset",
                  "rno_schema_version", "private_data", "sqlite_schema"] {
        let sql = format!("SELECT * FROM {table} ORDER BY rowid");
        assert_eq!(rows(expected, &sql), rows(actual, &sql), "{table}");
    }
    for sql in ["SELECT * FROM private_view", "PRAGMA user_version", "PRAGMA integrity_check"] {
        assert_eq!(rows(expected, sql), rows(actual, sql));
    }
}

#[test]
fn preserves_desktop_folio() {
    roundtrip(false);
}

#[test]
#[ignore = "requires the web release build, Python Playwright and Chromium"]
fn chromium_desktop_folio() {
    roundtrip(true);
}

#[test]
#[ignore = "requires the release rne_interop wasm example, Playwright and Chromium"]
fn rne_desktop_worker_roundtrip() {
    use inforno_rne::{Session, Unlock};
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name);
    let id = fixture(&path("original.rno"));
    let original = fs::read(path("original.rno")).unwrap();
    let (session, recovery) = Session::create("test пароль").unwrap();
    fs::write(path("native.rne"), session.save(&original).unwrap()).unwrap();
    fs::write(path("recovery"), &*recovery).unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../inforno_web/rne_interop.py");
    assert!(std::process::Command::new("python3").arg(script)
        .arg(dir.path()).arg(id.to_string()).status().unwrap().success());

    let created = fs::read(path("created.rne")).unwrap();
    let (_, same) = Session::open(&created, Unlock::Passphrase("browser test")).unwrap();
    assert_eq!(*same, original);
    let edited = fs::read(path("edited.rne")).unwrap();
    let (_, plain) = Session::open(&edited, Unlock::Recovery(&recovery)).unwrap();
    let (_, by_pass) = Session::open(&edited, Unlock::Passphrase("test пароль")).unwrap();
    assert_eq!(*plain, *by_pass);
    image::decode(&plain).unwrap();
    fs::write(path("result.rno"), &*plain).unwrap();
    let expected = image::decode(&original).unwrap();
    db::mod_msg_content(&expected, id, "Revised").unwrap();
    let actual = db::connect_folio_db(&path("result.rno")).unwrap();
    compare(&expected, &actual);
}

#[test]
#[ignore = "requires the web release build, Python Playwright and Chromium"]
fn chromium_encrypted_folios() {
    use inforno_rne::{Session, Unlock, credential};
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name);
    let id = fixture(&path("original.rno"));
    let original = fs::read(path("original.rno")).unwrap();
    // Disposable credentials for this synthetic Folio only.
    let code = credential::access_code().unwrap();
    let (session, recovery) = Session::create(&code).unwrap();
    fs::write(path("Desktop.rne"), session.save(&original).unwrap()).unwrap();
    let rnekey = credential::recovery_code(&recovery);
    let words = credential::recovery_words(&recovery);
    fs::write(path("credentials.txt"), format!("{}\n{}\n{}\n", *code, *rnekey, *words)).unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../inforno_web/encrypted.py");
    assert!(std::process::Command::new("python3").arg(script).arg(dir.path())
        .status().unwrap().success());

    let open = |name: &str, text: &str| {
        let file = fs::read(path(name)).unwrap();
        let credential = credential::parse(text).unwrap();
        Session::open(&file, credential.unlock()).map(|(_, image)| image.to_vec())
    };
    let read = |name: &str| fs::read_to_string(path(name)).unwrap().trim().to_owned();
    let expect = |text: &str| {
        let expected = image::decode(&original).unwrap();
        db::mod_msg_content(&expected, id, text).unwrap();
        expected
    };
    let check = |image: Vec<u8>, text: &str| {
        image::decode(&image).unwrap();
        fs::write(path("check.rno"), &image).unwrap();
        compare(&expect(text), &db::connect_folio_db(&path("check.rno")).unwrap());
    };

    // Edited in the browser: every original credential still opens it.
    for text in [&*code, &*rnekey, &*words] {
        check(open("edited.rne", text).unwrap(), "Revised");
    }
    check(fs::read(path("plain.rno")).unwrap(), "Revised");
    // A new access code replaces the old one. The recovery key stays.
    let second = read("second.txt");
    assert!(matches!(open("second.rne", &code), Err(inforno_rne::Error::Authentication)));
    check(open("second.rne", &second).unwrap(), "Revised");
    check(open("second.rne", &words).unwrap(), "Revised");
    // The stale tab's copy adopted the third code instead of restoring the second.
    let third = read("third.txt");
    assert!(open("copy.rne", &second).is_err());
    check(open("copy.rne", &third).unwrap(), "My copy");
    check(open("resumed.rne", &third).unwrap(), "After restart");
    // Created in the browser: its saved text file and dialog agree.
    let created = read("created-secrets.txt");
    let file = read("created.txt");
    let lines: Vec<&str> = created.lines().collect();
    for text in &lines {
        assert!(file.contains(text), "credentials file lacks a line");
        let image = open("created.rne", text).unwrap();
        image::decode(&image).unwrap();
    }
    assert!(Session::open(&fs::read(path("created.rne")).unwrap(), Unlock::Passphrase("wrong")).is_err());
    // Converted from the plain fixture, unchanged.
    let converted = fs::read(path("converted.rne")).unwrap();
    assert_ne!(converted[8..24], fs::read(path("Desktop.rne")).unwrap()[8..24]);
    for text in read("converted-secrets.txt").lines() {
        check(open("converted.rne", text).unwrap(), "First draft");
    }
    for text in &lines {
        assert!(open("converted.rne", text).is_err(), "each Folio has its own credentials");
    }
}
