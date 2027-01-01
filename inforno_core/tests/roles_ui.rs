//! Coauthors who aren't the owner, in the desktop app: what they see, what gets into the
//! file, how they go on in a copy of their own, and what happens when the owner changes their role or removes them. The apps
//! can't add anyone yet, so the test is the owner, with the codec alone. Run it like
//! `desktop_ui`, on a dedicated X11 display:
//! `cargo test --release --locked -p inforno_core --test roles_ui -- --ignored`
#![cfg(target_os = "linux")]
mod ui;
use inforno_core::db::{self, protected::{Identity, Protected, atomic_write}};
use inforno_folio::{image, types::{Chat, ChatMsg, MsgRole}};
use inforno_rni::{Kind, Role, Session, Unlock, credential};
use std::{fs, io::Write, path::{Path, PathBuf}, process::Stdio, thread::sleep, time::Duration};
use ui::{notes, plain_notes, script};

struct Owner {
    path: PathBuf,
    code: String,
    boris: String,
}

impl Owner {
    /// What the script asks for: `save TEXT`, `role NAME ROLE`, `remove NAME` or `add boris`.
    fn does(&self, what: &str) {
        let file = fs::read(&self.path).unwrap();
        let (mut session, plain) = Session::open(&file, Unlock::Code(&self.code), usize::MAX).unwrap();
        let id = |name: &str| session.members().iter().find(|m| m.name == name && m.left.is_none()).unwrap().id;
        let words: Vec<&str> = what.split(' ').collect();
        let change = match words[..] {
            ["save", ..] => None,
            ["role", name, "reader"] => Some(session.set_role(id(name), Role::Reader)),
            ["role", name, "editor"] => Some(session.set_role(id(name), Role::Editor)),
            ["remove", name] => Some(session.remove_member(id(name))),
            ["add", name] => Some(session.add_member(name, Role::Editor, &self.boris)),
            _ => panic!("{what}"),
        };
        let bytes = match change {
            Some(change) => change.unwrap().save(&session, &plain, 0).unwrap(),
            None => {
                let mut conn = image::decode(&plain).unwrap();
                add_note(&conn, what.strip_prefix("save ").unwrap());
                session.save(&image::encode(&mut conn).unwrap(), 0).unwrap()
            }
        };
        atomic_write(&self.path, &bytes).unwrap();
    }
}

/// A note at the end of the only chat.
fn add_note(conn: &rusqlite::Connection, text: &str) {
    let chat: i64 = conn.query_row("SELECT id FROM rno_chat", [], |r| r.get(0)).unwrap();
    let talkers: Vec<i64> = conn.prepare("SELECT id FROM rno_talker WHERE chat_id=?1").unwrap()
        .query_map([chat], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap();
    let mut note = ChatMsg { msg_role: MsgRole::Cell, content: text.into(), ..Default::default() };
    db::mk_msg(conn, &mut note).unwrap();
    db::add_msg(conn, chat, note.id, &talkers).unwrap();
}

fn made(dir: &Path) -> (Owner, String) {
    let path = dir.join("Notebook.rni");
    let mut conn = db::open_scratch_folio().unwrap();
    db::mk_chat(&conn, &mut Chat { title: "Field notes".into(), ..Default::default() }).unwrap();
    add_note(&conn, "From the owner");
    let plain = image::encode(&mut conn).unwrap();
    let [code, boris, vera] = [(); 3].map(|()| credential::access_code().unwrap().to_string());
    let (mut prepared, _) = Session::create(Kind::Folio, &code).unwrap();
    prepared.save(&plain, 0).unwrap();
    let mut session = prepared.stored();
    let mut file = Vec::new();
    for (name, role, code) in [("boris", Role::Editor, &boris), ("vera", Role::Reader, &vera)] {
        let mut change = session.add_member(name, role, code).unwrap();
        file = change.save(&session, &plain, 0).unwrap();
        session = change.stored();
    }
    fs::write(&path, file).unwrap();
    (Owner { path, code, boris }, vera)
}

#[test]
#[ignore = "requires a release desktop binary and an isolated X11 session"]
fn roles_ui() {
    let tmp = tempfile::tempdir().unwrap();
    let (owner, vera) = made(tmp.path());
    let ask = tmp.path().join("ask");
    let mut child = script(&owner.path, "roles").stdin(Stdio::piped()).spawn().unwrap();
    writeln!(child.stdin.take().unwrap(), "{}\n{}\n-", owner.boris, vera).unwrap();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() { break status; }
        if let Ok(what) = fs::read_to_string(&ask) && what.ends_with('\n') {
            owner.does(what.trim_end());
            fs::remove_file(&ask).unwrap();
        }
        sleep(Duration::from_millis(20));
    };
    assert!(status.success());
    // What a reader or someone who was removed has typed never got into the file.
    assert_eq!(notes(&owner.path, &owner.code), ["From the owner", "Owner two", "Vera may edit", "Boris in time"]);
    // Their copies have it, and nobody else's code opens the encrypted one.
    let own = tmp.path().join("Notebook_new.rni");
    assert_ne!(Identity::read(&own).unwrap().id, Identity::read(&owner.path).unwrap().id);
    for code in [&owner.code, &owner.boris, &vera] {
        assert!(Protected::open(&own, code).is_err());
    }
    let plain = plain_notes(&tmp.path().join("boris.rno"));
    assert!(plain.ends_with(&["Boris too late".into(), "Boris goes on".into()]), "{plain:?}");
    let vera = plain_notes(&tmp.path().join("home/data/inforno/folios/Notebook_vera.rno"));
    assert_eq!(vera, ["From the owner", "Owner two", "Only in Vera's copy"]);
}
