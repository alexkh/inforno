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
         CREATE TRIGGER private_insert AFTER INSERT ON private_data
         BEGIN UPDATE private_data SET v=x'CAFE' WHERE k=NEW.k; END;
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
    // Exercise the trigger, keeping the compared image unchanged.
    actual.execute_batch("SAVEPOINT probe; INSERT INTO private_data VALUES (2, NULL);").unwrap();
    assert_eq!(rows(actual, "SELECT v FROM private_data WHERE k=2"),
               vec![vec![Value::Blob(vec![0xca, 0xfe])]]);
    actual.execute_batch("ROLLBACK TO probe; RELEASE probe;").unwrap();
}

#[test]
fn preserves_desktop_folio() {
    roundtrip(false);
}

/// In JavaScript, a second entry of the same name silently hides the first.
#[test]
fn web_messages_have_their_own_names() {
    let script = include_str!("../../inforno_web/static/folios.js");
    let (_, rest) = script.split_once("\nconst messages = {\n").unwrap();
    let (list, _) = rest.split_once("\n};").unwrap();
    let names: Vec<&str> = list.lines().map(|line| line.split_once(": [").expect(line).0.trim()).collect();
    assert!(names.len() > 40, "{names:?}");
    let twice: Vec<_> = names.iter().enumerate().filter(|(i, name)| names[..*i].contains(name)).collect();
    assert!(twice.is_empty(), "there twice: {twice:?}");
}

#[test]
#[ignore = "requires the web release build, Python Playwright and a browser"]
fn browser_desktop_folio() {
    roundtrip(true);
}

#[test]
#[ignore = "requires the release rni_interop wasm example, Playwright and a browser"]
fn rni_desktop_worker_roundtrip() {
    use inforno_rni::{Kind, Session, Unlock};
    // Disposable codes, for these synthetic Folios only.
    const DESKTOP: &str = "DESKTQPTEST123";
    const BROWSER: &str = "BRQWSERTEST123";
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name);
    let id = fixture(&path("original.rno"));
    let original = fs::read(path("original.rno")).unwrap();
    let (mut prepared, recovery) = Session::create(Kind::Folio, DESKTOP).unwrap();
    fs::write(path("native.rni"), prepared.save(&original, 0).unwrap()).unwrap();
    fs::write(path("recovery"), &*recovery).unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../inforno_web/rni_interop.py");
    assert!(std::process::Command::new("python3").arg(script)
        .arg(dir.path()).arg(id.to_string()).status().unwrap().success());

    let created = fs::read(path("created.rni")).unwrap();
    let (_, same) = Session::open(&created, Unlock::Code(BROWSER), usize::MAX).unwrap();
    assert_eq!(*same, original);
    let edited = fs::read(path("edited.rni")).unwrap();
    let (_, plain) = Session::open(&edited, Unlock::Recovery(&recovery), usize::MAX).unwrap();
    let (_, by_pass) = Session::open(&edited, Unlock::Code(DESKTOP), usize::MAX).unwrap();
    assert_eq!(*plain, *by_pass);
    image::decode(&plain).unwrap();
    fs::write(path("result.rno"), &*plain).unwrap();
    let expected = image::decode(&original).unwrap();
    db::mod_msg_content(&expected, id, "Revised").unwrap();
    let actual = db::connect_folio_db(&path("result.rno")).unwrap();
    compare(&expected, &actual);
}

/// Chats for `search_test.py`, which knows how often each word is in them.
fn search_fixture(path: &Path) {
    let conn = db::connect_folio_db(path).unwrap();
    let chat = |title: &str, notes: &[&str]| {
        let mut chat = Chat { title: title.into(), ..Default::default() };
        db::mk_chat(&conn, &mut chat).unwrap();
        for note in notes {
            let mut cell = ChatMsg { msg_role: MsgRole::Cell, content: (*note).into(), ..Default::default() };
            db::mk_msg(&conn, &mut cell).unwrap();
            db::add_msg(&conn, chat.id, cell.id, &[chat.talkers[0].id]).unwrap();
        }
        chat.id
    };
    chat("Discounts", &["Everything is 100% off", "100 off is something else"]);
    chat("Files", &["snake_case and C:\\temp"]);
    chat("Ёлочный базар", &["Адрес"]);
    let trip = chat("Trip", &["Tickets"]);
    let hotel = chat("Hotel", &["ПРИВЕТ от администратора. Hidden treasure."]);
    assert!(db::set_chat_parent(&conn, hotel, Some(trip)).unwrap());
    chat("Letters", &[&format!("{} needle", "İ".repeat(60))]);
    chat("Greetings", &["Hello World", "Привет, мир! И ещё раз: привет."]);
}

#[test]
#[ignore = "requires the web release build, Python Playwright and a browser"]
fn browser_search() {
    use db::protected::{self, Protected};
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name);
    search_fixture(&path("Search.rno"));
    let pending = protected::new_credentials().unwrap();
    fs::write(path("code.txt"), &**pending.secrets.code.as_ref().unwrap()).unwrap();
    let mut conn = protected::memory_copy(&mut db::connect_folio_db(&path("Search.rno")).unwrap()).unwrap();
    Protected::create(&path("Secret.rni"), pending, &mut conn).unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../inforno_web/search_test.py");
    assert!(std::process::Command::new("python3").arg(script).arg(dir.path()).status().unwrap().success());
}

#[test]
#[ignore = "requires the web release build, Python Playwright and a browser"]
fn browser_folders() {
    use db::protected::{self, Protected};
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name);
    let mut conn = db::connect_folio_db(&path("Notes.rno")).unwrap();
    let mut chat = Chat { title: "Notes".into(), ..Default::default() };
    db::mk_chat(&conn, &mut chat).unwrap();
    let mut cell = ChatMsg { msg_role: MsgRole::Cell, content: "First".into(), ..Default::default() };
    db::mk_msg(&conn, &mut cell).unwrap();
    db::add_msg(&conn, chat.id, cell.id, &[chat.talkers[0].id]).unwrap();
    let pending = protected::new_credentials().unwrap();
    let code = pending.secrets.code.as_ref().unwrap().to_string();
    fs::write(path("code.txt"), &code).unwrap();
    Protected::create(&path("Secret.rni"), pending, &mut protected::memory_copy(&mut conn).unwrap()).unwrap();
    drop(conn);
    // The same Folio with another code
    fs::copy(path("Secret.rni"), path("Newer.rni")).unwrap();
    let (mut conn, mut newer) = Protected::open(&path("Newer.rni"), &code).unwrap();
    let change = newer.new_code().unwrap();
    fs::write(path("newer.txt"), &**change.secrets.code.as_ref().unwrap()).unwrap();
    newer.apply(change, &protected::image_of(&mut conn).unwrap()).unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../inforno_web/folder_test.py");
    assert!(std::process::Command::new("python3").arg(script).arg(dir.path()).status().unwrap().success());
    // What the browser wrote into the folder's encrypted file
    let (written, _) = Protected::open(&path("from_browser.rni"), &code).unwrap();
    assert_eq!(rows(&written, "SELECT content FROM rno_msg ORDER BY id"),
               ["First", "Hidden"].map(|text| vec![Value::Text(text.into())]));
}

/// Folios for `opening_test.py`. The large ones are made here and never kept.
#[test]
#[ignore = "requires the web release build, Python Playwright and Chromium"]
fn browser_opening() {
    use db::protected::{self, Protected};
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name);
    let conn = db::connect_folio_db(&path("Notes.rno")).unwrap();
    let mut chat = Chat { title: "Notes".into(), ..Default::default() };
    db::mk_chat(&conn, &mut chat).unwrap();
    let mut cell = ChatMsg { msg_role: MsgRole::Cell, content: "First".into(), ..Default::default() };
    db::mk_msg(&conn, &mut cell).unwrap();
    db::add_msg(&conn, chat.id, cell.id, &[chat.talkers[0].id]).unwrap();
    conn.close().unwrap();
    fs::copy(path("Notes.rno"), path("Large.rno")).unwrap();
    let mut large = db::connect_folio_db(&path("Large.rno")).unwrap();
    large.execute_batch("CREATE TABLE noise(x);
        WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 66)
        INSERT INTO noise SELECT randomblob(1048576) FROM n;").unwrap();
    let pending = protected::new_credentials().unwrap();
    fs::write(path("code.txt"), &**pending.secrets.code.as_ref().unwrap()).unwrap();
    Protected::create(&path("Large.rni"), pending, &mut protected::memory_copy(&mut large).unwrap()).unwrap();
    drop(large);
    // `folder_test.py`, whose helpers it uses, reads this one.
    fs::copy(path("Large.rni"), path("Secret.rni")).unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../inforno_web/opening_test.py");
    assert!(std::process::Command::new("python3").arg(script).arg(dir.path()).status().unwrap().success());
}

/// Folios for `folio_search_test.py`, with a needle in each. The names of the
/// first three are those that `folder_test.py` knows.
#[test]
#[ignore = "requires the web release build, Python Playwright and a browser"]
fn browser_folio_search() {
    use db::protected::{self, Protected};
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name);
    let folio = |name: &str, chats: &[(&str, &str)]| {
        let conn = db::connect_folio_db(&path(name)).unwrap();
        let mut parent = None;
        for (title, text) in chats {
            let mut chat = Chat { title: title.to_string(), parent, ..Default::default() };
            db::mk_chat(&conn, &mut chat).unwrap();
            let mut cell = ChatMsg { msg_role: MsgRole::Cell, content: text.to_string(), ..Default::default() };
            db::mk_msg(&conn, &mut cell).unwrap();
            db::add_msg(&conn, chat.id, cell.id, &[chat.talkers[0].id]).unwrap();
            parent = Some(chat.id);
        }
        conn
    };
    folio("Notes.rno", &[("Here", "the first needle")]);
    folio("Travel.rno", &[("Trips", "nothing"), ("Riga", "a needle in Riga")]);
    folio("Work.rno", &[("Tasks", "find the Needle")]);
    let mut conn = folio("plain.rno", &[("Hidden", "a hidden needle")]);
    let pending = protected::new_credentials().unwrap();
    fs::write(path("code.txt"), &**pending.secrets.code.as_ref().unwrap()).unwrap();
    Protected::create(&path("Secret.rni"), pending, &mut protected::memory_copy(&mut conn).unwrap()).unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../inforno_web/folio_search_test.py");
    assert!(std::process::Command::new("python3").arg(script).arg(dir.path()).status().unwrap().success());
}

/// Chats for `tree_test.py`: three levels, many under one, long titles, and a
/// model's answer in a sub-chat.
fn tree_fixture(path: &Path) {
    let conn = db::connect_folio_db(path).unwrap();
    let chat = |title: &str, parent: Option<i64>, role: MsgRole| {
        let mut chat = Chat { title: title.into(), parent, ..Default::default() };
        db::mk_chat(&conn, &mut chat).unwrap();
        let mut msg = ChatMsg { msg_role: role, content: format!("In {title}."), ..Default::default() };
        db::mk_msg(&conn, &mut msg).unwrap();
        db::add_msg(&conn, chat.id, msg.id, &[chat.talkers[0].id, chat.talkers[1].id]).unwrap();
        chat.id
    };
    let archive = chat("Archive", None, MsgRole::Cell);
    chat("Old answers", Some(archive), MsgRole::Assistant);
    let many = chat("Many", None, MsgRole::Cell);
    (1..=60).for_each(|n| { chat(&format!("Number {n:02}"), Some(many), MsgRole::Cell); });
    let long = "Очень длинное название чата, которое не помещается на экране телефона";
    (0..6).fold(None, |above, _| Some(chat(long, above, MsgRole::Cell)));
    chat("Work", None, MsgRole::Cell);
    let trips = chat("Trips", None, MsgRole::Cell);
    let riga = chat("Riga", Some(trips), MsgRole::Cell);
    chat("Hotel", Some(riga), MsgRole::Cell);
}

#[test]
#[ignore = "requires the web release build, Python Playwright and a browser"]
fn browser_chat_tree() {
    use db::protected::{self, Protected};
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name);
    tree_fixture(&path("Tree.rno"));
    let pending = protected::new_credentials().unwrap();
    fs::write(path("code.txt"), &**pending.secrets.code.as_ref().unwrap()).unwrap();
    let mut conn = protected::memory_copy(&mut db::connect_folio_db(&path("Tree.rno")).unwrap()).unwrap();
    Protected::create(&path("Secret.rni"), pending, &mut conn).unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../inforno_web/tree_test.py");
    assert!(std::process::Command::new("python3").arg(script).arg(dir.path()).status().unwrap().success());
    let code = fs::read_to_string(path("code.txt")).unwrap();
    let (moved, _) = Protected::open(&path("moved.rni"), &code).unwrap();
    let above = rows(&moved, "SELECT p.title FROM rno_chat c JOIN rno_chat p ON c.parent = p.id WHERE c.title = 'Work'");
    assert_eq!(above, vec![vec![Value::Text("Trips".into())]]);
}

#[test]
#[ignore = "requires the web release build, Python Playwright and a browser"]
fn browser_encrypted_folios() {
    use db::protected::{self, Protected, ProtectedError, RniError};
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name);
    let id = fixture(&path("original.rno"));
    let original = fs::read(path("original.rno")).unwrap();
    // Disposable credentials for this synthetic Folio only.
    let pending = protected::new_credentials().unwrap();
    let code = pending.secrets.code.clone().unwrap();
    let rnikey = pending.secrets.rnikey.clone().unwrap();
    let words = pending.secrets.words.clone().unwrap();
    let mut conn = protected::memory_copy(&mut db::connect_folio_db(&path("original.rno")).unwrap()).unwrap();
    let mut desktop = Protected::create(&path("Recovery.rni"), pending, &mut conn).unwrap();
    fs::write(path("credentials.txt"), format!("{}\n{}\n{}\n", *code, *rnikey, *words)).unwrap();

    // Keep snapshots for browser checks after each independent desktop change.
    fs::copy(path("Recovery.rni"), path("Desktop.rni")).unwrap();
    let change = desktop.new_code().unwrap();
    let rotated = change.secrets.code.clone().unwrap();
    desktop.apply(change, &protected::image_of(&mut conn).unwrap()).unwrap();
    fs::copy(path("Recovery.rni"), path("Access.rni")).unwrap();
    let change = desktop.new_recovery().unwrap();
    fs::write(path("rotated.txt"), format!("{}\n{}\n{}\n", *rotated,
        **change.secrets.rnikey.as_ref().unwrap(), **change.secrets.words.as_ref().unwrap())).unwrap();
    desktop.apply(change, &protected::image_of(&mut conn).unwrap()).unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../inforno_web/encrypted.py");
    assert!(std::process::Command::new("python3").arg(script).arg(dir.path())
        .status().unwrap().success());

    let open = |name: &str, text: &str| Protected::open(&path(name), text).map(|(conn, _)| conn);
    let read = |name: &str| fs::read_to_string(path(name)).unwrap().trim().to_owned();
    let expect = |text: &str| {
        let expected = image::decode(&original).unwrap();
        db::mod_msg_content(&expected, id, text).unwrap();
        expected
    };
    let check = |conn: Connection, text: &str| compare(&expect(text), &conn);
    assert_eq!(original, fs::read(path("original.rno")).unwrap());
    check(open("Access.rni", &rotated).unwrap(), "First draft");
    check(open("Recovery.rni", &rotated).unwrap(), "First draft");
    // Edited in the browser: every original credential still opens it.
    for text in [&*code, &*rnikey, &*words] {
        check(open("edited.rni", text).unwrap(), "Revised");
    }
    check(db::connect_folio_db(&path("plain.rno")).unwrap(), "Revised");
    check(db::connect_folio_db(&path("plain-again.rno")).unwrap(), "Plain edit");
    let (mut edited, mut file) = Protected::open(&path("edited.rni"), &words).unwrap();
    db::mod_msg_content(&edited, id, "Back on desktop").unwrap();
    file.save(&protected::image_of(&mut edited).unwrap()).unwrap();
    check(open("edited.rni", &code).unwrap(), "Back on desktop");
    // A new access code replaces the old one. The recovery key stays.
    let second = read("second.txt");
    assert!(matches!(open("second.rni", &code), Err(ProtectedError::Rni(RniError::Locked))));
    check(open("second.rni", &second).unwrap(), "Revised");
    check(open("second.rni", &words).unwrap(), "Revised");
    // The stale tab's copy adopted the third code instead of restoring the second.
    let third = read("third.txt");
    assert!(open("copy.rni", &second).is_err());
    check(open("copy.rni", &third).unwrap(), "My copy");
    check(open("resumed.rni", &third).unwrap(), "After restart");
    check(open("committed.rni", &third).unwrap(), "Revised");
    check(open("kept.rni", &third).unwrap(), "After restart");
    let replacement = read("recovery.txt");
    for old in [&*rnikey, &*words] {
        for name in ["rekeyed.rni", "copy.rni"] {
            assert!(matches!(open(name, old), Err(ProtectedError::Rni(RniError::Locked))));
        }
    }
    for new in replacement.lines().chain([third.as_str()]) {
        check(open("rekeyed.rni", new).unwrap(), "Revised");
        check(open("copy.rni", new).unwrap(), "My copy");
    }
    // It has the new codes, but doesn't claim to follow the other tab's save.
    let session = |name: &str| {
        let file = fs::read(path(name)).unwrap();
        inforno_rni::Session::open(&file, inforno_rni::Unlock::Code(&third), usize::MAX).unwrap().0
    };
    assert_eq!(session("copy.rni").compare(&session("rekeyed.rni").seen()), inforno_rni::Compared::Missing);
    assert_eq!(session("resumed.rni").compare(&session("rekeyed.rni").seen()), inforno_rni::Compared::Fine);
    // An older version that went on is a version of its own.
    let session = |name: &str| {
        let file = fs::read(path(name)).unwrap();
        inforno_rni::Session::open(&file, inforno_rni::Unlock::Code(&code), usize::MAX).unwrap().0
    };
    use inforno_rni::Compared::{Fine, Missing};
    check(open("continued.rni", &code).unwrap(), "It goes on");
    assert_eq!(session("continued.rni").compare(&session("Desktop.rni").seen()), Fine);
    // Keys that came back with another tab's save: the copy follows only what
    // was open in its own tab.
    check(open("after_stop.rni", &code).unwrap(), "Edits here");
    check(open("other_tab.rni", &code).unwrap(), "From the other tab");
    for (from, expected) in [("before.rni", Fine), ("other_tab.rni", Missing)] {
        assert_eq!(session("after_stop.rni").compare(&session(from).seen()), expected, "{from}");
    }
    assert_eq!(session("other_tab.rni").compare(&session("before.rni").seen()), Fine);
    // Created in the browser: its saved text file and dialog agree.
    let created = read("created-secrets.txt");
    let file = read("created.txt");
    let lines: Vec<&str> = created.lines().collect();
    assert_eq!(lines.len(), 3);
    let [access, key, mnemonic] = lines[..] else { unreachable!() };
    let short = mnemonic.split_whitespace().map(|w| &w[..w.len().min(4)])
        .collect::<Vec<_>>().join("  ").to_uppercase();
    let grouped = |s: &str| format!("{} - {}", &s[..5], &s[5..]);
    for text in &lines {
        assert!(file.contains(text), "credentials file lacks a line");
        open("created.rni", text).unwrap();
    }
    for text in [grouped(&access.to_lowercase().replace('1', "l")),
                 grouped(&key.to_uppercase()), short, mnemonic.to_uppercase()] {
        let draft = open("draft.rni", &text).unwrap();
        assert_eq!(rows(&draft, "SELECT content FROM rno_msg WHERE role='cell'"),
                   vec![vec![Value::Text("Draft kept".into())]]);
    }
    assert!(open("created.rni", &code).is_err());
    assert!(matches!(open("created.rni", &format!("R{}", &key[1..])),
        Err(ProtectedError::Rni(RniError::Credential))));
    let stored = open("stored-draft.rni", access).unwrap();
    assert_eq!(rows(&stored, "SELECT content FROM rno_msg WHERE role='cell'"),
               vec![vec![Value::Text("Draft kept".into())]]);
    // Converted from the plain fixture, unchanged.
    let converted = fs::read(path("converted.rni")).unwrap();
    assert_ne!(converted[8..24], fs::read(path("Desktop.rni")).unwrap()[8..24]);
    for text in read("converted-secrets.txt").lines() {
        check(open("converted.rni", text).unwrap(), "First draft");
    }
    for text in &lines {
        assert!(open("converted.rni", text).is_err(), "each Folio has its own credentials");
    }
    // Created and downloaded through the small-screen menu.
    for text in read("compact-secrets.txt").lines() {
        open("compact.rni", text).unwrap();
    }
}
