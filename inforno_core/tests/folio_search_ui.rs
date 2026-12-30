//! A search in several Folios on the desktop. Run it like `desktop_ui`, on a
//! dedicated X11 display:
//! `cargo test --release --locked -p inforno_core --test folio_search_ui -- --ignored`
#![cfg(target_os = "linux")]
mod ui;
use inforno_core::db::{self, protected::{self, Protected}, shelf};
use inforno_folio::types::{Chat, ChatMsg, MsgRole};
use rusqlite::Connection;
use std::{fs, io::Write, process::Stdio};

fn chat(conn: &Connection, title: &str, parent: Option<i64>, text: &str) -> i64 {
    let mut chat = Chat { title: title.into(), parent, ..Default::default() };
    db::mk_chat(conn, &mut chat).unwrap();
    let mut note = ChatMsg { msg_role: MsgRole::Cell, content: text.into(), ..Default::default() };
    db::mk_msg(conn, &mut note).unwrap();
    let talkers: Vec<i64> = chat.talkers.iter().map(|t| t.id).collect();
    db::add_msg(conn, chat.id, note.id, &talkers).unwrap();
    chat.id
}

#[test]
#[ignore = "requires a release desktop binary and an isolated X11 session"]
fn folio_search_ui() {
    let tmp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(tmp.path()).unwrap();
    let (path, folder) = (base.join("notebook.rno"), base.join("shelf"));
    fs::create_dir(&folder).unwrap();
    let (travel, work, secret) = (folder.join("travel_plans.rno"), folder.join("work.rno"), folder.join("secret.rni"));
    let conn = db::connect_folio_db(&path).unwrap();
    chat(&conn, "Here", None, "the first needle");
    chat(&conn, "Other", None, "hay");
    let conn = db::connect_folio_db(&travel).unwrap();
    let trips = chat(&conn, "Trips", None, "nothing");
    chat(&conn, "Riga", Some(trips), "a needle in Riga");
    let conn = db::connect_folio_db(&work).unwrap();
    chat(&conn, "Tasks", None, "find the NEEDLE");
    drop(conn);
    let mut conn = db::open_scratch_folio().unwrap();
    chat(&conn, "Hidden", None, "a hidden needle");
    let pending = protected::new_credentials().unwrap();
    let (code, key) = (pending.secrets.code.clone().unwrap(), pending.secrets.rnikey.clone().unwrap());
    Protected::create(&secret, pending, &mut conn).unwrap();
    fs::write(folder.join("broken.rno"), vec![7; 5000]).unwrap();
    shelf::change(&base.join("home/data/inforno/folio_list.json"), |s| s.folders = vec![folder.clone()]).unwrap();
    let before = [&secret, &folder.join("broken.rno")].map(|file| fs::read(file).unwrap());

    let mut child = ui::script(&path, "folio-search").stdin(Stdio::piped()).spawn().unwrap();
    writeln!(child.stdin.take().unwrap(), "{}\n{}\n-", *code, *key).unwrap();
    assert!(child.wait().unwrap().success());

    assert_eq!(ui::plain_notes(&travel), ["nothing", "a needle in Riga", "From the results", "From the secret one"]);
    assert_eq!(ui::plain_notes(&work), ["find the NEEDLE", "On the right"]);
    assert_eq!(ui::plain_notes(&path), ["the first needle", "hay", "Back here"]);
    assert_eq!([&secret, &folder.join("broken.rno")].map(|file| fs::read(file).unwrap()), before);
    let mut files: Vec<_> = fs::read_dir(&folder).unwrap().flatten().map(|e| e.file_name()).collect();
    files.sort();
    assert_eq!(files, ["broken.rno", "secret.rni", "travel_plans.rno", "work.rno"], "nothing beside them");
}
