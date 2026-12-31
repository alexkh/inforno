use super::*;
use crate::db::{open_scratch_folio, protected::{Protected, ProtectedError, image_of, memory_copy, new_credentials}};
use rusqlite::Connection;

/// A folder with encrypted Folios, and a device that remembers them.
struct Desk {
    dir: tempfile::TempDir,
    code: String,
}

impl Desk {
    /// With "a.rni", which the device has made.
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let pending = new_credentials().unwrap();
        let desk = Self { dir, code: pending.secrets.code.as_deref().unwrap().clone() };
        let mut conn = open_scratch_folio().unwrap();
        conn.execute_batch("CREATE TABLE note(v); INSERT INTO note VALUES ('first')").unwrap();
        let mut conn = memory_copy(&mut conn).unwrap();
        let folio = Protected::create(&desk.at("a.rni"), pending, &mut conn).unwrap().known_to(desk.memory());
        assert_eq!(folio.older(), None);
        desk
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn memory(&self) -> Option<Memory> {
        Some(Memory::new(self.at("record.json")))
    }

    fn open(&self, name: &str) -> (Connection, Protected) {
        self.open_with(name, &self.code)
    }

    fn open_with(&self, name: &str, code: &str) -> (Connection, Protected) {
        let (conn, folio) = Protected::open(&self.at(name), code).unwrap();
        (conn, folio.known_to(self.memory()))
    }

    /// Whether a fresh look at the file gets a remark, and if so, about old codes.
    fn remark(&self, name: &str) -> Option<bool> {
        self.open(name).1.older().map(|older| older.old_list)
    }

    /// A sitting with one save.
    fn edit(&self, name: &str, text: &str) {
        let (mut conn, mut folio) = self.open(name);
        assert_eq!(folio.older(), None, "{name}");
        save(&mut conn, &mut folio, text).unwrap();
    }

    fn text(&self, name: &str) -> String {
        value(&Protected::open(&self.at(name), &self.code).unwrap().0)
    }

    /// As a file manager does it, without Inforno.
    fn copy(&self, from: &str, to: &str) {
        fs::copy(self.at(from), self.at(to)).unwrap();
    }
}

fn value(conn: &Connection) -> String {
    conn.query_row("SELECT v FROM note", [], |r| r.get(0)).unwrap()
}

fn save(conn: &mut Connection, folio: &mut Protected, text: &str) -> Result<(), ProtectedError> {
    conn.execute("UPDATE note SET v = ?1", [text]).unwrap();
    folio.save(&image_of(conn)?)
}

/// A new access code, stored in the file.
fn new_code(conn: &mut Connection, folio: &mut Protected) -> String {
    let pending = folio.new_code().unwrap();
    let code = pending.secrets.code.as_deref().unwrap().clone();
    folio.apply(pending, &image_of(conn).unwrap()).unwrap();
    code
}

#[test]
fn copies_go_different_ways_without_a_remark() {
    let desk = Desk::new();
    // By the OS, by "Save As" and by "Save a Copy"
    desk.copy("a.rni", "b.rni");
    let (mut conn, mut folio) = desk.open("a.rni");
    folio.save_copy(&desk.at("d.rni")).unwrap();
    save(&mut conn, &mut folio, "one").unwrap();
    folio.save_copy(&desk.at("e.rni")).unwrap();
    folio.save_as(&desk.at("c.rni"), &image_of(&mut conn).unwrap()).unwrap();
    save(&mut conn, &mut folio, "c").unwrap();
    // The copy by the OS was never opened while it was the newest.
    assert_eq!(desk.remark("b.rni"), Some(false));
    for round in 0..2 {
        for name in ["a.rni", "c.rni", "d.rni", "e.rni"] {
            desk.edit(name, &format!("{name} {round}"));
        }
    }
    assert_eq!(desk.text("d.rni"), "d.rni 1");
    // Moved to an unknown place
    fs::rename(desk.at("d.rni"), desk.at("moved.rni")).unwrap();
    desk.edit("moved.rni", "goes on");
}

#[test]
fn a_file_is_known_by_every_spelling_of_its_path() {
    let desk = Desk::new();
    desk.copy("a.rni", "b.rni");
    assert_eq!(desk.remark("b.rni"), None);
    desk.edit("a.rni", "newer");
    fs::create_dir(desk.at("folder")).unwrap();
    assert_eq!(desk.remark("folder/../b.rni"), None);
    // Looking into it doesn't make it one of the newest.
    desk.copy("b.rni", "c.rni");
    assert_eq!(desk.remark("c.rni"), Some(false));
}

#[test]
fn a_copy_of_a_file_that_was_replaced_is_known_for_what_it_is() {
    let desk = Desk::new();
    desk.copy("a.rni", "b.rni");
    let (mut conn, mut folio) = desk.open("a.rni");
    desk.edit("b.rni", "separate");
    save(&mut conn, &mut folio, "here").unwrap();
    desk.copy("b.rni", "a.rni");
    folio.save_copy(&desk.at("copy.rni")).unwrap();
    assert_eq!((desk.text("copy.rni").as_str(), desk.remark("copy.rni")), ("separate", None));
}

#[test]
fn nothing_is_saved_into_an_older_version_until_someone_continues() {
    let desk = Desk::new();
    desk.copy("a.rni", "backup.rni");
    desk.edit("a.rni", "newer");
    let before = fs::read(desk.at("backup.rni")).unwrap();
    let (mut conn, mut folio) = desk.open("backup.rni");
    let older = folio.older().unwrap();
    assert!(!older.old_list && older.lacks > 1_600_000_000);
    assert!(matches!(save(&mut conn, &mut folio, "x"), Err(ProtectedError::Older)));
    let pending = folio.new_code().unwrap();
    assert!(matches!(folio.apply(pending, &image_of(&mut conn).unwrap()), Err(ProtectedError::Older)));
    folio.remember();
    // A copy of it is as unknown as the file itself.
    folio.save_copy(&desk.at("second.rni")).unwrap();
    assert_eq!(desk.remark("second.rni"), Some(false));
    assert_eq!(fs::read(desk.at("backup.rni")).unwrap(), before);
    assert_eq!(desk.remark("backup.rni"), Some(false), "looking isn't agreeing");

    folio.continue_here();
    folio.remember();
    assert_eq!(desk.remark("backup.rni"), None);
    save(&mut conn, &mut folio, "goes on").unwrap();
    desk.edit("backup.rni", "again");
    desk.edit("a.rni", "still there");
    // Save As leaves the old file alone, and its own file is known.
    let (mut conn, mut folio) = desk.open("second.rni");
    folio.save_as(&desk.at("third.rni"), &image_of(&mut conn).unwrap()).unwrap();
    assert_eq!(folio.older(), None);
    save(&mut conn, &mut folio, "third").unwrap();
    assert_eq!((desk.remark("third.rni"), desk.remark("second.rni")), (None, Some(false)));
}

#[test]
fn an_old_file_in_place_of_a_newer_one_is_noticed() {
    let desk = Desk::new();
    desk.copy("a.rni", "old.rni");
    assert_eq!(desk.remark("old.rni"), None, "known from now on");
    desk.edit("a.rni", "newer");
    desk.copy("a.rni", "aside.rni");
    desk.copy("old.rni", "a.rni");
    assert_eq!(desk.remark("a.rni"), Some(false));
    assert_eq!(desk.remark("old.rni"), None);
    // Through another path too
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(desk.at("a.rni"), desk.at("link.rni")).unwrap();
        assert_eq!(desk.remark("link.rni"), Some(false));
    }
    desk.copy("aside.rni", "a.rni");
    assert_eq!(desk.remark("a.rni"), None);
}

#[test]
fn an_older_code_opens_older_versions_with_a_remark() {
    let mut desk = Desk::new();
    desk.copy("a.rni", "known.rni");
    desk.copy("a.rni", "unknown.rni");
    desk.edit("known.rni", "a copy");
    let (mut conn, mut folio) = desk.open("a.rni");
    let new = new_code(&mut conn, &mut folio);
    // The known copy stays as it was, with its own code.
    desk.edit("known.rni", "still writable");
    assert_eq!(desk.remark("unknown.rni"), Some(true));
    // In place of the newer file
    desk.copy("a.rni", "aside.rni");
    desk.copy("unknown.rni", "a.rni");
    assert_eq!(desk.remark("a.rni"), Some(true));
    let (mut conn, mut folio) = desk.open("a.rni");
    folio.continue_here();
    folio.remember();
    save(&mut conn, &mut folio, "goes on").unwrap();
    assert_eq!(desk.remark("a.rni"), None);
    // The newer one is known by its content, wherever it is.
    desk.code = new;
    assert_eq!(desk.remark("aside.rni"), None);
}

#[test]
fn an_open_folio_goes_on_with_what_others_save() {
    let desk = Desk::new();
    let (mut first, mut a) = desk.open("a.rni");
    let (mut second, mut b) = desk.open("a.rni");
    assert!(b.newer().unwrap().is_none());
    save(&mut first, &mut a, "from a").unwrap();
    let (conn, newer) = b.newer().unwrap().unwrap();
    assert_eq!(value(&conn), "from a");
    // Nothing has changed yet, so edits made meanwhile are a conflict.
    assert!(matches!(save(&mut second, &mut b, "x"), Err(ProtectedError::Conflict)));
    assert!(!b.go_on(newer));
    b.remember();
    (second, _) = (conn, second);
    assert!(b.newer().unwrap().is_none());
    save(&mut second, &mut b, "from b").unwrap();

    // Without the new code, and both go on with it.
    let (_, newer) = a.newer().unwrap().unwrap();
    assert!(!a.go_on(newer));
    let code = new_code(&mut first, &mut a);
    let (conn, newer) = b.newer().unwrap().unwrap();
    let old = b.identity();
    assert!(b.go_on(newer));
    second = conn;
    assert!(b.identity() == a.identity() && b.identity() != old);
    save(&mut second, &mut b, "with the new code").unwrap();
    assert_eq!(value(&desk.open_with("a.rni", &code).0), "with the new code");
    assert!(Protected::open(&desk.at("a.rni"), &desk.code).is_err(), "nobody brings back the old code");
}

#[test]
fn an_open_folio_never_goes_on_with_another_version() {
    let desk = Desk::new();
    desk.copy("a.rni", "old.rni");
    let (mut conn, mut folio) = desk.open("a.rni");
    save(&mut conn, &mut folio, "newer").unwrap();
    desk.copy("a.rni", "newest.rni");
    let conflict = |folio: &Protected| matches!(folio.newer(), Err(ProtectedError::Conflict));
    // Older, separate, of an older member list, and another container
    desk.copy("old.rni", "a.rni");
    assert!(conflict(&folio));
    let (mut other, mut separate) = Protected::open(&desk.at("old.rni"), &desk.code).unwrap();
    save(&mut other, &mut separate, "separate").unwrap();
    desk.copy("old.rni", "a.rni");
    assert!(conflict(&folio));
    desk.copy("newest.rni", "a.rni");
    assert!(folio.newer().unwrap().is_none());
    new_code(&mut conn, &mut folio);
    desk.copy("newest.rni", "a.rni");
    assert!(conflict(&folio));
    folio.copy_with_new_keys(&desk.at("other.rni"), new_credentials().unwrap(), &image_of(&mut conn).unwrap()).unwrap();
    desk.copy("other.rni", "a.rni");
    assert!(conflict(&folio));
    // Gone, or not complete yet: no news.
    fs::write(desk.at("a.rni"), &fs::read(desk.at("newest.rni")).unwrap()[..900]).unwrap();
    assert!(matches!(folio.newer(), Err(ProtectedError::Rni(_))));
    fs::remove_file(desk.at("a.rni")).unwrap();
    assert!(matches!(folio.newer(), Err(ProtectedError::Io(_))));
}

#[test]
fn an_older_version_goes_on_when_the_newest_comes_back() {
    let desk = Desk::new();
    desk.copy("a.rni", "old.rni");
    desk.edit("a.rni", "middle");
    desk.copy("a.rni", "middle.rni");
    desk.edit("a.rni", "newest");
    desk.copy("a.rni", "newest.rni");
    desk.copy("old.rni", "a.rni");
    let (_, mut folio) = desk.open("a.rni");
    // Newer than the one that is open, but still not what the device knows
    desk.copy("middle.rni", "a.rni");
    let (_, newer) = folio.newer().unwrap().unwrap();
    folio.go_on(newer);
    folio.remember();
    assert!(folio.older().is_some() && desk.remark("a.rni").is_some());
    desk.copy("newest.rni", "a.rni");
    let (mut conn, newer) = folio.newer().unwrap().unwrap();
    folio.go_on(newer);
    assert_eq!(folio.older(), None);
    save(&mut conn, &mut folio, "goes on").unwrap();
    assert_eq!(desk.remark("a.rni"), None);
}

#[cfg(unix)]
#[test]
fn a_save_that_was_not_stored_is_not_remembered() {
    let desk = Desk::new();
    // The name is so long that no temporary file fits beside it. So the session
    // makes a save, but the file can't be written.
    let name = format!("{}.rni", "a".repeat(245));
    desk.copy("a.rni", &name);
    let (mut conn, mut folio) = desk.open(&name);
    assert!(matches!(save(&mut conn, &mut folio, "one"), Err(ProtectedError::Io(_))));
    folio.save_copy(&desk.at("copy.rni")).unwrap();
    assert_eq!((desk.remark(&name), desk.remark("copy.rni")), (None, None));
    // What someone else saves then follows what the file has.
    desk.edit("copy.rni", "from b");
    desk.copy("copy.rni", &name);
    let (conn, _) = folio.newer().unwrap().unwrap();
    assert_eq!(value(&conn), "from b");
}

#[test]
fn the_record_has_no_secrets_and_survives_others() {
    let desk = Desk::new();
    let file = desk.at("record.json");
    let read = || fs::read_to_string(&file).unwrap();
    let (mut conn, mut folio) = desk.open("a.rni");
    save(&mut conn, &mut folio, "SECRET TEXT").unwrap();
    assert!(!read().contains(&desk.code) && !read().contains("SECRET"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    }
    // Another container at the same place takes over the place.
    let id = |name: &str| hex::encode(&fs::read(desk.at(name)).unwrap()[8..24]);
    let first = id("a.rni");
    folio.copy_with_new_keys(&desk.at("b.rni"), new_credentials().unwrap(), &image_of(&mut conn).unwrap()).unwrap();
    let record = || Memory::new(file.clone()).read().unwrap().unwrap();
    assert_eq!(record().containers.len(), 2);
    desk.copy("a.rni", "b.rni");
    assert_eq!(desk.remark("b.rni"), None);
    assert_eq!(record().containers[&first].files.len(), 2);
    assert!(record().containers.iter().all(|(id, c)| *id == first || c.files.is_empty()));

    // From a newer Inforno: nothing is compared, and it stays.
    desk.copy("a.rni", "old.rni");
    desk.edit("a.rni", "newer");
    let newer = r#"{"format":2,"anything":[]}"#;
    let good = read();
    fs::write(&file, newer).unwrap();
    assert_eq!(desk.remark("old.rni"), None);
    desk.edit("a.rni", "again");
    assert_eq!(read(), newer);
    // Damaged: as if there were none. An entry nobody understands does no harm.
    for bad in ["", "no JSON", r#"{"format":1,"containers":3}"#, &good.replace("01", "zz")] {
        fs::write(&file, bad).unwrap();
        assert_eq!(desk.remark("old.rni"), None, "{bad}");
        assert_eq!(record().format, 1);
    }
    fs::write(&file, &good).unwrap();
    assert_eq!(Memory::new(desk.at("old.json")).judge(&desk.at("a.rni"), &folio_session(&desk, "a.rni")), None);
}

fn folio_session(desk: &Desk, name: &str) -> Session {
    use inforno_rni::Unlock;
    Session::open(&fs::read(desk.at(name)).unwrap(), Unlock::Code(&desk.code), usize::MAX).unwrap().0
}

#[test]
fn windows_that_remember_at_once_lose_nothing() {
    let desk = Desk::new();
    let session = folio_session(&desk, "a.rni");
    let memory = desk.memory().unwrap();
    std::thread::scope(|scope| {
        for n in 0..8 {
            let (memory, session, desk) = (&memory, &session, &desk);
            scope.spawn(move || memory.remember(&desk.at(&format!("{n}.rni")), session, false).unwrap());
        }
    });
    let record = memory.read().unwrap().unwrap();
    assert_eq!(record.containers.values().next().unwrap().files.len(), 9);
}
