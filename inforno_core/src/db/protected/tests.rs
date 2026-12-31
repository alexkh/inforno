use super::*;
use crate::db;
use crate::common::MyError;

fn folio() -> Connection {
    let mut conn = db::open_scratch_folio().unwrap();
    conn.execute_batch("CREATE TABLE private_data(v); INSERT INTO private_data VALUES ('secret note');").unwrap();
    memory_copy(&mut conn).unwrap()
}

fn value(conn: &Connection) -> String {
    conn.query_row("SELECT v FROM private_data", [], |r| r.get(0)).unwrap()
}

fn created(dir: &Path) -> (PathBuf, Connection, Protected, Secrets) {
    let path = dir.join("Notes.rni");
    let mut conn = folio();
    let pending = new_credentials().unwrap();
    let secrets = Secrets {
        code: pending.secrets.code.clone(),
        rnikey: pending.secrets.rnikey.clone(),
        words: pending.secrets.words.clone(),
    };
    let protected = Protected::create(&path, pending, &mut conn).unwrap();
    (path, conn, protected, secrets)
}

fn leftovers(dir: &Path) -> Vec<String> {
    fs::read_dir(dir).unwrap().flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(TEMPORARY)).collect()
}

#[test]
fn every_credential_opens_an_in_memory_folio() {
    let dir = tempfile::tempdir().unwrap();
    let (path, _, _, secrets) = created(dir.path());
    let file = fs::read(&path).unwrap();
    assert!(file.starts_with(MAGIC));
    assert!(!file.windows(11).any(|w| w == b"secret note"));
    for text in [secrets.code.unwrap(), secrets.rnikey.unwrap(), secrets.words.unwrap()] {
        let (conn, _) = Protected::open(&path, &text.to_lowercase()).unwrap();
        assert_eq!(value(&conn), "secret note");
        let store: i64 = conn.query_row("PRAGMA temp_store", [], |r| r.get(0)).unwrap();
        assert_eq!(store, 2, "temporary storage stays in memory");
        let journal: String = conn.query_row("PRAGMA journal_mode", [], |r| r.get(0)).unwrap();
        assert_eq!(journal, "memory");
        assert_eq!(conn.path(), Some(""), "no database file behind the connection");
    }
    assert!(leftovers(dir.path()).is_empty());
}

#[test]
fn rejects_wrong_input_before_touching_anything() {
    let dir = tempfile::tempdir().unwrap();
    let (path, _, _, secrets) = created(dir.path());
    let code = secrets.code.unwrap();
    let original = fs::read(&path).unwrap();
    assert!(matches!(Protected::open(&path, "AAAAAAAAAAAAAA"),
        Err(ProtectedError::Rni(RniError::Locked))));
    assert!(matches!(Protected::open(&path, "hello"),
        Err(ProtectedError::Rni(RniError::Credential))));
    let damaged = dir.path().join("damaged.rni");
    let mut bytes = original.clone();
    *bytes.last_mut().unwrap() ^= 1;
    fs::write(&damaged, &bytes).unwrap();
    assert!(matches!(Protected::open(&damaged, &code),
        Err(ProtectedError::Rni(RniError::Damaged))));
    let mut newer = original.clone();
    newer[4] = 2;
    fs::write(&damaged, &newer).unwrap();
    assert!(matches!(Protected::open(&damaged, &code),
        Err(ProtectedError::Rni(RniError::Unsupported))));
    fs::write(&damaged, &original[..original.len() - 1]).unwrap();
    assert!(matches!(Protected::open(&damaged, &code),
        Err(ProtectedError::Rni(RniError::Size))));
    // One that claims another length than it has is refused without reading
    // the rest: this one would never fit in memory.
    let huge = File::options().write(true).open(&damaged).unwrap();
    huge.set_len(1 << 42).unwrap();
    assert!(matches!(Protected::open(&damaged, &code),
        Err(ProtectedError::Rni(RniError::Size))));
    assert_eq!(fs::read(&path).unwrap(), original);
}

#[test]
fn saves_replace_atomically_and_detect_other_writers() {
    let dir = tempfile::tempdir().unwrap();
    let (path, _, _, secrets) = created(dir.path());
    let code = secrets.code.unwrap();
    let (mut first, mut a) = Protected::open(&path, &code).unwrap();
    let (mut second, mut b) = Protected::open(&path, &code).unwrap();
    first.execute("UPDATE private_data SET v='first'", []).unwrap();
    a.save(&image::encode(&mut first).unwrap()).unwrap();
    assert_eq!(value(&Protected::open(&path, &code).unwrap().0), "first");
    second.execute("UPDATE private_data SET v='second'", []).unwrap();
    let image = image::encode(&mut second).unwrap();
    assert!(matches!(b.save(&image), Err(ProtectedError::Conflict)));
    assert_eq!(value(&Protected::open(&path, &code).unwrap().0), "first");
    // The loser keeps its edits under another name; the other file stays.
    let copy = dir.path().join("Notes (mine).rni");
    b.save_as(&copy, &image).unwrap();
    assert!(path.exists());
    assert_eq!(value(&Protected::open(&copy, &code).unwrap().0), "second");
    b.save(&image).unwrap();
    // Save As never removes the old file, and later saves leave it alone.
    let next = dir.path().join("Next.rni");
    let before = fs::read(&path).unwrap();
    a.save_as(&next, &image::encode(&mut first).unwrap()).unwrap();
    first.execute("UPDATE private_data SET v='later'", []).unwrap();
    a.save(&image::encode(&mut first).unwrap()).unwrap();
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(value(&Protected::open(&next, &code).unwrap().0), "later");
    assert!(leftovers(dir.path()).is_empty());
}

#[test]
fn new_credentials_take_effect_only_when_stored() {
    let dir = tempfile::tempdir().unwrap();
    let (path, mut conn, mut protected, secrets) = created(dir.path());
    let old = secrets.code.unwrap();
    let words = secrets.words.unwrap();
    drop(protected.new_code().unwrap());
    protected.save(&image::encode(&mut conn).unwrap()).unwrap();
    assert!(Protected::open(&path, &old).is_ok(), "a cancelled code changes nothing");
    let pending = protected.new_code().unwrap();
    let new = pending.secrets.code.clone().unwrap();
    protected.apply(pending, &image::encode(&mut conn).unwrap()).unwrap();
    assert!(Protected::open(&path, &old).is_err());
    assert!(Protected::open(&path, &new).is_ok());
    assert!(Protected::open(&path, &words).is_ok());
    let pending = protected.new_recovery().unwrap();
    let rnikey = pending.secrets.rnikey.clone().unwrap();
    protected.apply(pending, &image::encode(&mut conn).unwrap()).unwrap();
    assert!(Protected::open(&path, &words).is_err());
    assert!(Protected::open(&path, &rnikey).is_ok());
    // Later saves keep the new slots.
    protected.save(&image::encode(&mut conn).unwrap()).unwrap();
    assert!(Protected::open(&path, &new).is_ok());
}

#[test]
fn save_as_never_restores_a_credential_replaced_elsewhere() {
    let dir = tempfile::tempdir().unwrap();
    let (path, mut conn, mut a, secrets) = created(dir.path());
    let (old, old_words) = (secrets.code.unwrap(), secrets.words.unwrap());
    let (mut other, mut b) = Protected::open(&path, &old).unwrap();
    let image = image::encode(&mut conn).unwrap();
    let pending = a.new_code().unwrap();
    let code = pending.secrets.code.clone().unwrap();
    a.apply(pending, &image).unwrap();
    let pending = a.new_recovery().unwrap();
    let words = pending.secrets.words.clone().unwrap();
    a.apply(pending, &image).unwrap();

    other.execute("UPDATE private_data SET v='mine'", []).unwrap();
    let image = image::encode(&mut other).unwrap();
    assert!(matches!(b.save(&image), Err(ProtectedError::Conflict)));
    // A Save As that fails still reports the change when it is repeated.
    assert!(b.save_as(&dir.path().join("gone/Copy.rni"), &image).is_err());
    let copy = dir.path().join("Copy.rni");
    assert!(b.save_as(&copy, &image).unwrap(), "the credentials changed");
    b.save(&image).unwrap();
    for text in [&old, &old_words] {
        assert!(matches!(Protected::open(&copy, text),
            Err(ProtectedError::Rni(RniError::Locked))));
    }
    for text in [&code, &words] {
        assert_eq!(value(&Protected::open(&copy, text).unwrap().0), "mine");
    }
    assert!(path.exists(), "the other version stays");
    assert!(!b.save_as(&dir.path().join("Again.rni"), &image).unwrap());
}

#[test]
fn save_as_keeps_a_new_credential_when_an_older_file_comes_back() {
    // As when a sync service restores an earlier version.
    let dir = tempfile::tempdir().unwrap();
    let (path, mut conn, mut protected, secrets) = created(dir.path());
    let old = secrets.code.unwrap();
    let earlier = fs::read(&path).unwrap();
    let image = image::encode(&mut conn).unwrap();
    let pending = protected.new_code().unwrap();
    let new = pending.secrets.code.clone().unwrap();
    protected.apply(pending, &image).unwrap();
    protected.save(&image).unwrap();
    fs::write(&path, &earlier).unwrap();
    assert!(matches!(protected.save(&image), Err(ProtectedError::Conflict)));
    let copy = dir.path().join("Copy.rni");
    assert!(!protected.save_as(&copy, &image).unwrap());
    assert!(Protected::open(&copy, &new).is_ok());
    assert!(Protected::open(&copy, &old).is_err());
}

#[test]
fn save_as_works_when_the_file_is_gone_damaged_or_another_folio() {
    let dir = tempfile::tempdir().unwrap();
    let (path, mut conn, mut protected, secrets) = created(dir.path());
    let code = secrets.code.unwrap();
    let image = image::encode(&mut conn).unwrap();
    let original = fs::read(&path).unwrap();
    let mut forged = original.clone();
    forged[24] ^= 1;
    fs::create_dir(dir.path().join("other")).unwrap();
    let (other, ..) = created(&dir.path().join("other"));
    let copy = dir.path().join("Copy.rni");
    for replacement in [Some(forged), Some(fs::read(other).unwrap()), Some(b"short".to_vec()), None] {
        match replacement {
            Some(bytes) => fs::write(&path, bytes).unwrap(),
            None => fs::remove_file(&path).unwrap(),
        }
        assert!(!protected.save_as(&copy, &image).unwrap());
        assert!(Protected::open(&copy, &code).is_ok());
        // Continue from the first path for the next case.
        fs::write(&path, &original).unwrap();
        protected = Protected::open(&path, &code).unwrap().1;
    }
}

#[test]
fn interrupted_saves_leave_the_last_file_and_are_cleaned() {
    let dir = tempfile::tempdir().unwrap();
    let (path, mut conn, mut protected, secrets) = created(dir.path());
    let before = fs::read(&path).unwrap();
    let stray = dir.path().join(format!(".Notes.rni.abc123{TEMPORARY}"));
    fs::write(&stray, b"half a container").unwrap();
    let unrelated = dir.path().join(format!(".Other.rni.abc123{TEMPORARY}"));
    fs::write(&unrelated, b"not ours").unwrap();
    assert_eq!(fs::read(&path).unwrap(), before);
    Protected::open(&path, &secrets.code.clone().unwrap()).unwrap();
    assert!(!stray.exists() && unrelated.exists());
    // A save into a folder that is gone fails and changes nothing.
    let gone = dir.path().join("gone/Notes.rni");
    assert!(protected.save_as(&gone, &image::encode(&mut conn).unwrap()).is_err());
    assert_eq!(protected.path(), path);
    assert_eq!(fs::read(&path).unwrap(), before);
}

#[test]
fn plaintext_never_appears_at_an_encrypted_path() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("New.rni");
    assert!(matches!(db::connect_folio_db(&missing), Err(MyError::EncryptedFolio)));
    assert!(matches!(db::init_folio(&missing, false), Err(MyError::EncryptedFolio)));
    assert!(!missing.exists());
    let (path, _, _, _) = created(dir.path());
    let renamed = dir.path().join("Disguised.rno");
    fs::copy(&path, &renamed).unwrap();
    let bytes = fs::read(&renamed).unwrap();
    assert!(matches!(db::connect_folio_db(&renamed), Err(MyError::EncryptedFolio)));
    assert_eq!(fs::read(&renamed).unwrap(), bytes);
    assert!(is_encrypted(&renamed) && !is_encrypted(&dir.path().join("x.rno")));
    assert_eq!(with_extension(&dir.path().join("a"), "rni"), dir.path().join("a.rni"));
    assert_eq!(with_extension(&dir.path().join("a.RNI"), "rni"), dir.path().join("a.RNI"));
    // A plain copy is an ordinary Folio.
    let plain = dir.path().join("Plain.rno");
    store_plain(&plain, &image_of(&mut folio()).unwrap()).unwrap();
    assert_eq!(value(&db::connect_folio_db(&plain).unwrap()), "secret note");
}

#[cfg(unix)]
#[test]
fn replacing_keeps_permissions_and_new_files_are_private() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let (path, mut conn, mut protected, _) = created(dir.path());
    assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
    protected.save(&image::encode(&mut conn).unwrap()).unwrap();
    assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o640);
}

#[cfg(unix)]
#[test]
fn permission_denied_preserves_state_and_credentials() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let locked = dir.path().join("locked");
    fs::create_dir(&locked).unwrap();
    let (path, mut conn, mut file, secrets) = created(&locked);
    let original = fs::read(&path).unwrap();
    conn.execute("UPDATE private_data SET v='retry'", []).unwrap();
    let bytes = image_of(&mut conn).unwrap();
    let change = file.new_recovery().unwrap();
    let new = change.secrets.words.clone().unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o500)).unwrap();
    // A privileged test runner may bypass mode bits. Never report that as a pass.
    let denied = file.apply(change, &bytes);
    let retry = file.save(&bytes);
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();
    for result in [denied, retry] {
        assert!(matches!(result, Err(ProtectedError::Io(ref e)) if e.kind() == io::ErrorKind::PermissionDenied),
            "run this test as a non-privileged user: {result:?}");
    }
    assert_eq!(fs::read(&path).unwrap(), original);
    file.save(&bytes).unwrap();
    assert_eq!(value(&Protected::open(&path, &secrets.words.unwrap()).unwrap().0), "retry");
    assert!(Protected::open(&path, &new).is_err());
}

/// What a device that has seen the file `from` would say about the file `to`.
fn compared(to: &Path, from: &Path, text: &str) -> inforno_rni::Compared {
    let open = |path: &Path| {
        Session::open(&fs::read(path).unwrap(), credential::parse(text).unwrap().unlock(), usize::MAX).unwrap().0
    };
    open(to).compare(&open(from).seen())
}

#[test]
fn a_copy_after_a_conflict_never_claims_the_other_save() {
    use inforno_rni::Compared::{Fine, Missing};
    let dir = tempfile::tempdir().unwrap();
    let (path, mut conn, mut a, secrets) = created(dir.path());
    let code = secrets.code.unwrap();
    let (mut other, mut b) = Protected::open(&path, &code).unwrap();
    // Someone saves, and changes a credential too.
    let image = image_of(&mut conn).unwrap();
    let recovery = a.new_recovery().unwrap();
    a.apply(recovery, &image).unwrap();
    other.execute("UPDATE private_data SET v='mine'", []).unwrap();
    let image = image_of(&mut other).unwrap();
    let copy = dir.path().join("Copy.rni");
    assert!(matches!(b.save(&image), Err(ProtectedError::Conflict)));
    assert!(b.save_as(&copy, &image).unwrap());
    assert_eq!(compared(&copy, &path, &code), Missing);
    // Without a conflict, a copy goes on from the file.
    let next = dir.path().join("Next.rni");
    a.save_as(&next, &image).unwrap();
    assert_eq!(compared(&next, &path, &code), Fine);
}

#[test]
fn collections_are_told_apart_by_their_first_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let at = |name: &str| dir.path().join(name);
    let (path, _, _, secrets) = created(dir.path());
    let code = secrets.code.unwrap();
    assert!(!is_collection(&path) && !is_collection(&at("missing.rni")));
    // An encrypted one, whatever its name, before any code is tried.
    let (mut collection, _) = Session::create(Kind::Collection, &code).unwrap();
    let image = image_of(&mut folio()).unwrap();
    let bytes = collection.save(&image, 0).unwrap();
    for name in ["index.rni", "index.rno"] {
        fs::write(at(name), &bytes).unwrap();
        assert!(is_collection(&at(name)));
        assert!(matches!(Protected::open(&at(name), "no code"), Err(ProtectedError::Collection)));
        assert!(matches!(db::connect_folio_db(&at(name)), Err(MyError::EncryptedFolio)));
    }
    // A plain one. The same bytes in an .rno are a Folio.
    fs::write(at("plain.rni"), &*image).unwrap();
    fs::write(at("plain.rno"), &*image).unwrap();
    assert!(is_collection(&at("plain.rni")) && !is_collection(&at("plain.rno")));
    assert!(matches!(db::connect_folio_db(&at("plain.rni")), Err(MyError::EncryptedFolio)));
    assert!(db::connect_folio_db(&at("plain.rno")).is_ok());
    assert_eq!(fs::read(at("plain.rni")).unwrap(), *image);
}

#[test]
fn a_large_folio_is_no_problem() {
    // More than the 64 MiB of the format before, and nothing that compresses.
    let dir = tempfile::tempdir().unwrap();
    let (path, mut conn, mut protected, secrets) = created(dir.path());
    conn.execute_batch("CREATE TABLE large(v); INSERT INTO large VALUES (randomblob(70000000))").unwrap();
    protected.save(&image_of(&mut conn).unwrap()).unwrap();
    assert!(fs::metadata(&path).unwrap().len() > 70_000_000);
    let (opened, _) = Protected::open(&path, &secrets.code.unwrap()).unwrap();
    let blob = |conn: &Connection| conn.query_row("SELECT v FROM large", [], |r| r.get::<_, Vec<u8>>(0)).unwrap();
    assert!(blob(&opened) == blob(&conn));
}

fn wait_for(path: &Path) {
    let start = std::time::Instant::now();
    while !path.exists() {
        assert!(start.elapsed().as_secs() < 30, "timed out waiting for {path:?}");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

// Only the isolated child pauses here. The file is synced but not renamed.
pub(super) fn before_replace(path: &Path) {
    if std::env::var_os("INFORNO_TEST_PAUSE").as_deref() == Some(path.as_os_str()) {
        fs::write(path.with_extension("ready"), []).unwrap();
        wait_for(&path.with_extension("resume"));
    }
}

#[test]
#[ignore = "subprocess of the save tests"]
fn paused_writer() {
    use std::io::BufRead;
    let Some(path) = std::env::var_os("INFORNO_TEST_PAUSE") else { return };
    let mut key = String::new();
    io::stdin().lock().read_line(&mut key).unwrap();
    let (mut conn, mut file) = Protected::open(Path::new(&path), key.trim()).unwrap();
    conn.execute("UPDATE private_data SET v='child'", []).unwrap();
    file.save(&image_of(&mut conn).unwrap()).unwrap();
}

fn start_writer(path: &Path, key: &str) -> std::process::Child {
    use std::process::{Command, Stdio};
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "db::protected::tests::paused_writer"])
        .env("INFORNO_TEST_PAUSE", path)
        .stdin(Stdio::piped()).spawn().unwrap();
    writeln!(child.stdin.take().unwrap(), "{key}").unwrap();
    wait_for(&path.with_extension("ready"));
    child
}

#[test]
fn killed_writer_leaves_only_ciphertext_and_last_good_file() {
    let dir = tempfile::tempdir().unwrap();
    let (path, _, _, secrets) = created(dir.path());
    let key = secrets.rnikey.unwrap();
    let before = fs::read(&path).unwrap();
    let mut child = start_writer(&path, &key);
    child.kill().unwrap();
    assert!(!child.wait().unwrap().success());
    let temps = leftovers(dir.path());
    assert_eq!(temps.len(), 1);
    let file = fs::read(dir.path().join(&temps[0])).unwrap();
    let credential = credential::parse(&key).unwrap();
    let (_, plain) = Session::open(&file, credential.unlock(), usize::MAX).unwrap();
    assert_eq!(value(&image::decode(&plain).unwrap()), "child");
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(value(&Protected::open(&path, &key).unwrap().0), "secret note");
    assert!(leftovers(dir.path()).is_empty());
}

#[test]
fn overlapping_processes_keep_both_edits() {
    let dir = tempfile::tempdir().unwrap();
    let (path, mut conn, mut file, secrets) = created(dir.path());
    let key = secrets.rnikey.unwrap();
    let mut child = start_writer(&path, &key);
    conn.execute("UPDATE private_data SET v='parent'", []).unwrap();
    let bytes = image_of(&mut conn).unwrap();
    let result = file.save(&bytes);
    fs::write(path.with_extension("resume"), []).unwrap();
    assert!(child.wait().unwrap().success());
    assert!(matches!(result, Err(ProtectedError::Conflict)), "{result:?}");
    assert!(matches!(file.save_as(&path, &bytes), Err(ProtectedError::Conflict)));
    let copy = dir.path().join("Parent.rni");
    file.save_as(&copy, &bytes).unwrap();
    assert_eq!(value(&Protected::open(&path, &key).unwrap().0), "child");
    assert_eq!(value(&Protected::open(&copy, &key).unwrap().0), "parent");
}

#[test]
fn open_does_not_sweep_an_active_writer() {
    let dir = tempfile::tempdir().unwrap();
    let (path, _, _, secrets) = created(dir.path());
    let key = secrets.rnikey.unwrap();
    let mut child = start_writer(&path, &key);
    let opened = Protected::open(&path, &key);
    fs::write(path.with_extension("resume"), []).unwrap();
    assert!(child.wait().unwrap().success());
    assert_eq!(value(&opened.unwrap().0), "secret note");
    assert_eq!(value(&Protected::open(&path, &key).unwrap().0), "child");
}

#[test]
fn only_new_keys_change_the_container() {
    let dir = tempfile::tempdir().unwrap();
    let (path, mut conn, mut protected, _) = created(dir.path());
    let first = Identity::read(&path).unwrap();
    assert_eq!(first.id, fs::read(&path).unwrap()[8..24]);
    assert_eq!((protected.identity(), first.locators.len()), (first.clone(), 2));
    // The access code comes first, and is what a new Folio names.
    assert_eq!(protected.locator(), first.locators[0]);

    // A save leaves the credentials alone. A new one replaces one of the two.
    let image = image_of(&mut conn).unwrap();
    protected.save(&image).unwrap();
    assert_eq!((Identity::read(&path).unwrap(), protected.identity()), (first.clone(), first.clone()));
    let mut before = first.clone();
    for recovery in [true, false] {
        let pending = if recovery { protected.new_recovery() } else { protected.new_code() }.unwrap();
        assert_eq!(protected.identity(), before, "not stored yet");
        protected.apply(pending, &image).unwrap();
        let now = Identity::read(&path).unwrap();
        assert_eq!((protected.identity(), now.id), (now.clone(), first.id));
        assert!(now.locators.contains(&protected.locator()) && !before.locators.contains(&protected.locator()));
        assert_eq!(now.locators.iter().filter(|locator| before.locators.contains(locator)).count(), 1);
        before = now;
    }

    let next = dir.path().join("Next.rni");
    protected.save_as(&next, &image).unwrap();
    assert_eq!((protected.identity(), Identity::read(&next).unwrap()), (before.clone(), before), "Save As keeps the container");

    let other = dir.path().join("Other.rni");
    let (_, other) = protected.copy_with_new_keys(&other, new_credentials().unwrap(), &image).unwrap();
    let second = Identity::read(other.path()).unwrap();
    assert_eq!(other.identity(), second);
    assert!(second.id != first.id && second.locators.iter().all(|locator| !first.locators.contains(locator)));
}

#[test]
fn only_a_known_container_has_an_identity() {
    let dir = tempfile::tempdir().unwrap();
    let (good, ..) = created(dir.path());
    let good = fs::read(&good).unwrap();
    let path = dir.path().join("a.rni");
    assert!(matches!(Identity::read(&path), Err(ProtectedError::Io(_))));
    let read = |bytes: &[u8]| {
        fs::write(&path, bytes).unwrap();
        Identity::read(&path)
    };
    assert!(read(&good).is_ok());
    for (at, expected) in [(0, RniError::Format), (4, RniError::Unsupported), (6, RniError::Unsupported), (7, RniError::Unsupported)] {
        let mut bad = good.clone();
        bad[at] = 9;
        assert!(matches!(read(&bad), Err(ProtectedError::Rni(e)) if e == expected), "{at}");
    }
    // Cut off, or with a slot of another length than its kind has
    assert!(matches!(read(&good[..good.len() - 1]), Err(ProtectedError::Rni(RniError::Size))));
    let mut bad = good.clone();
    bad[64 + 8 + 4] = 136;
    assert!(matches!(read(&bad), Err(ProtectedError::Rni(RniError::Size))));
    // Nobody is asked for a code for a collection.
    let mut collection = good;
    collection[5] = 2;
    for bytes in [collection, [&b"SQLite format 3\0"[..], &[0; 48]].concat()] {
        assert!(matches!(read(&bytes), Err(ProtectedError::Collection)));
    }
}

#[test]
fn a_copy_with_new_keys_shares_nothing_with_the_old_file() {
    let dir = tempfile::tempdir().unwrap();
    let (path, mut conn, mut old, secrets) = created(dir.path());
    // A lost device has this copy and its credentials.
    let lost = fs::read(&path).unwrap();
    let old_texts = [secrets.code.unwrap(), secrets.rnikey.unwrap(), secrets.words.unwrap()];

    // Why a new access code isn't enough: a session of the lost copy still
    // opens what is saved after the change.
    let (session, _) = Session::open(&lost, credential::parse(&old_texts[0]).unwrap().unlock(), usize::MAX).unwrap();
    let code = old.new_code().unwrap();
    old.apply(code, &image_of(&mut conn).unwrap()).unwrap();
    let before = fs::read(&path).unwrap();
    assert!(session.take_over(&before, usize::MAX).is_ok());

    let new_path = dir.path().join("New.rni");
    let pending = new_credentials().unwrap();
    let new_code = pending.secrets.code.clone().unwrap();
    let new_key = pending.secrets.rnikey.clone().unwrap();
    conn.execute("UPDATE private_data SET v = 'secret note 2'", []).unwrap();
    let image = image_of(&mut conn).unwrap();
    let (new_conn, mut new) = old.copy_with_new_keys(&new_path, pending, &image).unwrap();
    assert_eq!(value(&new_conn), "secret note 2");
    assert_eq!(new_conn.path(), Some(""), "in memory");
    assert_eq!((new.path(), fs::read(&path).unwrap()), (&*new_path, before.clone()), "the old file is untouched");

    // Another ID, salt and locators.
    let (a, b) = (Identity::read(&path).unwrap(), Identity::read(&new_path).unwrap());
    assert!(a.id != b.id && before[24..40] != fs::read(&new_path).unwrap()[24..40]);
    assert!(a.locators.iter().all(|locator| !b.locators.contains(locator)));
    let file = fs::read(&new_path).unwrap();
    for text in &old_texts {
        assert!(matches!(Protected::open(&new_path, text), Err(ProtectedError::Rni(RniError::Locked))));
    }
    assert!(session.take_over(&file, usize::MAX).is_err(), "and neither does the old session");
    for text in [&new_code, &new_key] {
        assert_eq!(value(&Protected::open(&new_path, text).unwrap().0), "secret note 2");
        assert!(Protected::open(&path, text).is_err());
    }

    // The new one goes on by itself.
    new.save(&image).unwrap();
    assert!(Protected::open(&new_path, &new_code).is_ok());

    // Nothing readable was left anywhere in the folder.
    for entry in fs::read_dir(dir.path()).unwrap().flatten() {
        let bytes = fs::read(entry.path()).unwrap();
        assert!(bytes.starts_with(MAGIC), "{:?}", entry.path());
        assert!(!bytes.windows(11).any(|w| w == b"secret note"), "{:?}", entry.path());
    }
}

#[test]
fn a_copy_with_new_keys_never_replaces_its_own_source() {
    let dir = tempfile::tempdir().unwrap();
    let (path, mut conn, old, secrets) = created(dir.path());
    let before = fs::read(&path).unwrap();
    let image = image_of(&mut conn).unwrap();
    let mut places = vec![path.clone(), dir.path().join(".").join("Notes.rni")];
    #[cfg(unix)]
    {
        let link = dir.path().join("Link.rni");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        places.push(link);
    }
    for place in places {
        let result = old.copy_with_new_keys(&place, new_credentials().unwrap(), &image);
        assert!(matches!(result, Err(ProtectedError::SameFile)), "{place:?}");
    }
    assert_eq!(fs::read(&path).unwrap(), before);
    assert!(Protected::open(&path, &secrets.code.unwrap()).is_ok());
}

#[test]
fn a_copy_of_an_encrypted_folio_never_replaces_its_own_source() {
    let dir = tempfile::tempdir().unwrap();
    let (path, _, protected, secrets) = created(dir.path());
    let before = fs::read(&path).unwrap();
    assert!(matches!(protected.save_copy(&path), Err(ProtectedError::SameFile)));
    let copy = dir.path().join("Copy.rni");
    protected.save_copy(&copy).unwrap();
    assert_eq!((fs::read(&path).unwrap(), fs::read(&copy).unwrap()), (before.clone(), before));
    assert_eq!(protected.path(), path);
    assert!(Protected::open(&copy, &secrets.code.unwrap()).is_ok());
}

/// A plain Folio on disk, open as in the app.
fn plain(dir: &Path) -> (PathBuf, Connection) {
    let path = dir.join("Notes.rno");
    store_plain(&path, &image_of(&mut folio()).unwrap()).unwrap();
    let conn = db::connect_folio_db(&path).unwrap();
    (path, conn)
}

#[test]
fn a_plain_copy_has_everything_and_leaves_the_open_folio_alone() {
    let dir = tempfile::tempdir().unwrap();
    let (path, conn) = plain(dir.path());
    conn.execute_batch("CREATE VIEW mine AS SELECT v FROM private_data; PRAGMA user_version=7").unwrap();
    let copy = dir.path().join("Copy.rno");
    copy_plain(&path, &copy).unwrap();
    // The open Folio goes on, and the copy doesn't change with it.
    conn.execute("UPDATE private_data SET v='later'", []).unwrap();
    let opened = db::connect_folio_db(&copy).unwrap();
    assert_eq!(opened.query_row("SELECT v FROM mine", [], |r| r.get::<_, String>(0)).unwrap(), "secret note");
    assert_eq!(opened.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0)).unwrap(), 7);
    assert_eq!(opened.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0)).unwrap(), "ok");
    assert_eq!(value(&conn), "later");
    // Again, over the first copy
    copy_plain(&path, &copy).unwrap();
    assert_eq!(value(&db::connect_folio_db(&copy).unwrap()), "later");
    assert!(leftovers(dir.path()).is_empty());
}

#[test]
fn a_plain_copy_never_empties_its_own_source() {
    let dir = tempfile::tempdir().unwrap();
    let (path, conn) = plain(dir.path());
    let before = fs::read(&path).unwrap();
    let mut names = vec![path.clone(), dir.path().join("./Notes.rno")];
    #[cfg(unix)]
    {
        names.push(dir.path().join("link.rno"));
        std::os::unix::fs::symlink(&path, &names[2]).unwrap();
    }
    for name in names {
        assert!(matches!(copy_plain(&path, &name), Err(ProtectedError::SameFile)), "{name:?}");
    }
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(value(&conn), "secret note");
}

#[test]
fn a_failed_plain_copy_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (path, _conn) = plain(dir.path());
    let before = fs::read(&path).unwrap();
    assert!(copy_plain(&path, &dir.path().join("gone/Copy.rno")).is_err());
    let copy = dir.path().join("Copy.rno");
    fs::write(&copy, b"an older file").unwrap();
    assert!(copy_plain(&dir.path().join("Missing.rno"), &copy).is_err());
    let damaged = dir.path().join("Damaged.rno");
    fs::write(&damaged, vec![7; 4096]).unwrap();
    assert!(copy_plain(&damaged, &copy).is_err());
    assert_eq!((fs::read(&path).unwrap(), fs::read(&copy).unwrap()), (before, b"an older file".to_vec()));
    assert!(leftovers(dir.path()).is_empty());
}

#[test]
fn a_plain_copy_is_one_state_while_another_window_writes() {
    let dir = tempfile::tempdir().unwrap();
    let (path, conn) = plain(dir.path());
    // Both tables always change together. Large enough for several steps.
    conn.execute_batch("CREATE TABLE a(n, x); CREATE TABLE b(n, x);
        WITH RECURSIVE c(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM c WHERE i < 4000)
        INSERT INTO a SELECT 0, zeroblob(3000) FROM c;
        INSERT INTO b SELECT * FROM a").unwrap();
    let stop = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|scope| {
        let writer = scope.spawn(|| {
            let other = db::connect_folio_db(&path).unwrap();
            let mut n = 0;
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                n += 1;
                other.execute_batch(&format!("BEGIN IMMEDIATE; UPDATE a SET n={n}; UPDATE b SET n={n}; COMMIT")).unwrap();
                std::thread::sleep(Duration::from_millis(150));
            }
            n
        });
        for i in 0..5 {
            let copy = dir.path().join(format!("Copy{i}.rno"));
            let result = copy_plain(&path, &copy);
            if i == 4 { stop.store(true, std::sync::atomic::Ordering::Relaxed); }
            result.unwrap();
            let states: i64 = db::connect_folio_db(&copy).unwrap().query_row(
                "SELECT count(DISTINCT n) FROM (SELECT n FROM a UNION ALL SELECT n FROM b)", [], |r| r.get(0)).unwrap();
            assert_eq!(states, 1);
        }
        assert!(writer.join().unwrap() > 1, "nothing was written meanwhile");
    });
}

#[test]
fn a_plain_copy_has_changes_that_are_still_in_a_journal() {
    let dir = tempfile::tempdir().unwrap();
    let (path, conn) = plain(dir.path());
    // Someone switched their Folio to WAL: the change isn't in the file yet.
    conn.execute_batch("PRAGMA journal_mode=WAL; UPDATE private_data SET v='in the journal'").unwrap();
    let copy = dir.path().join("Copy.rno");
    // Left behind by a file of that name that wasn't closed properly
    let stale = dir.path().join("Copy.rno-wal");
    fs::write(&copy, b"").unwrap();
    fs::write(&stale, b"not for the new file").unwrap();
    copy_plain(&path, &copy).unwrap();
    assert!(!stale.exists());
    assert_eq!(value(&db::connect_folio_db(&copy).unwrap()), "in the journal");
}

#[cfg(unix)]
#[test]
fn a_plain_copy_takes_over_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let (path, _conn) = plain(dir.path());
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    let set = |path: &Path, mode| fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    set(&path, 0o640);
    let copy = dir.path().join("Copy.rno");
    copy_plain(&path, &copy).unwrap();
    assert_eq!(mode(&copy), 0o640, "as the source");
    set(&copy, 0o600);
    copy_plain(&path, &copy).unwrap();
    assert_eq!(mode(&copy), 0o600, "a replaced file keeps its own");
}

#[test]
fn a_watch_notices_what_others_store_and_ends_with_the_folio() {
    use std::sync::mpsc::{TryRecvError, channel};
    let dir = tempfile::tempdir().unwrap();
    let (path, mut conn, folio, secrets) = created(dir.path());
    let image = image_of(&mut conn).unwrap();
    let folio = Arc::new(Mutex::new(folio));
    let (tx, woken) = channel();
    const SOON: Duration = Duration::from_millis(10);
    let news = watch_every(SOON, &folio, move || { let _ = tx.send(()); });
    let quiet = || (0..20).all(|_| { std::thread::sleep(SOON); !news.swap(false, Ordering::Acquire) });
    folio.lock().unwrap().save(&image).unwrap();
    assert!(quiet(), "its own save");
    let ours = fs::read(&path).unwrap();
    let (_, mut other) = Protected::open(&path, &secrets.code.unwrap()).unwrap();
    for _ in 0..2 {
        other.save(&image).unwrap();
        woken.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(news.swap(false, Ordering::Acquire));
        assert!(quiet() && woken.try_recv().is_err(), "once for each save");
    }
    // The open one comes back, and then the other one again.
    let theirs = fs::read(&path).unwrap();
    fs::write(&path, &ours).unwrap();
    woken.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(news.swap(false, Ordering::Acquire) && quiet(), "once, although it is no other save");
    fs::write(&path, &theirs).unwrap();
    woken.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(news.swap(false, Ordering::Acquire) && quiet());
    // A file that isn't complete yet, or is gone, is no news.
    fs::write(&path, &fs::read(&path).unwrap()[..500]).unwrap();
    assert!(quiet());
    fs::remove_file(&path).unwrap();
    assert!(quiet());
    drop(folio);
    std::thread::sleep(SOON * 20);
    assert_eq!(woken.try_recv(), Err(TryRecvError::Disconnected));
}

// --- Roles. The apps can't add anyone yet, so the codec does it here ---

const BORIS: &str = "BBBBBBBBBBBBBB";
const VERA: &str = "VVVVVVVVVVVVVV";

/// The owner changes the members in the file.
fn change(owner: &mut Protected, image: &[u8], make: impl FnOnce(&Session) -> std::result::Result<Change, RniError>) {
    let keys = Keys::Changed(make(&owner.session).unwrap());
    owner.apply(Pending { keys, secrets: Secrets::default() }, image).unwrap();
}

fn id(owner: &Protected, name: &str) -> [u8; 16] {
    owner.session.members().iter().find(|m| m.name == name && m.left.is_none()).unwrap().id
}

/// A Folio of its owner with an editor, `boris`, and a reader, `vera`.
struct Team {
    dir: tempfile::TempDir,
    path: PathBuf,
    owner: Protected,
    code: String,
    image: Zeroizing<Vec<u8>>,
}

fn team() -> Team {
    let dir = tempfile::tempdir().unwrap();
    let (path, mut conn, mut owner, secrets) = created(dir.path());
    let image = image_of(&mut conn).unwrap();
    change(&mut owner, &image, |s| s.add_member("boris", Role::Editor, BORIS));
    change(&mut owner, &image, |s| s.add_member("vera", Role::Reader, VERA));
    Team { dir, path, owner, code: secrets.code.unwrap().to_string(), image }
}

fn edited(conn: &mut Connection, text: &str) -> Zeroizing<Vec<u8>> {
    conn.execute("UPDATE private_data SET v=?1", [text]).unwrap();
    image_of(conn).unwrap()
}

impl Team {
    fn open(&self, code: &str) -> (Connection, Protected) {
        Protected::open(&self.path, code).unwrap()
    }

    /// The owner goes on with what others have saved, and then changes the members.
    fn change(&mut self, make: impl FnOnce(&Session) -> std::result::Result<Change, RniError>) {
        if let Some((mut conn, newer)) = self.owner.newer().unwrap() {
            self.image = image_of(&mut conn).unwrap();
            self.owner.go_on(newer);
        }
        change(&mut self.owner, &self.image, make);
    }

    fn set_role(&mut self, name: &str, role: Role) {
        let id = id(&self.owner, name);
        self.change(|s| s.set_role(id, role));
    }

    fn remove(&mut self, name: &str) {
        let id = id(&self.owner, name);
        self.change(|s| s.remove_member(id));
    }

    /// A path for a copy that must not be made.
    fn never(&self) -> PathBuf {
        self.dir.path().join("Never.rni")
    }
}

/// An encrypted copy in a container of its own, which only its new code opens.
fn own_copy(folio: &Protected, image: &[u8], to: &Path, not: &[&str]) {
    let pending = new_credentials().unwrap();
    let new = pending.secrets.code.clone().unwrap();
    let (_, copy) = folio.copy_with_new_keys(to, pending, image).unwrap();
    assert_eq!(copy.role(), Role::Owner);
    assert_eq!(image_of(&mut Protected::open(to, &new).unwrap().0).unwrap()[..], *image);
    for code in not {
        assert!(matches!(Protected::open(to, code), Err(ProtectedError::Rni(RniError::Locked))));
    }
}

#[test]
fn a_reader_reads_and_never_writes_into_the_container() {
    let mut team = team();
    let before = fs::read(&team.path).unwrap();
    let (mut conn, mut vera) = team.open(VERA);
    assert_eq!((value(&conn), vera.role()), ("secret note".into(), Role::Reader));
    let image = edited(&mut conn, "only here");
    assert!(matches!(vera.save(&image), Err(ProtectedError::Rni(RniError::ReadOnly))));
    assert!(matches!(vera.save_as(&team.never(), &image), Err(ProtectedError::Rni(RniError::ReadOnly))));
    assert!(matches!(vera.new_code(), Err(ProtectedError::Rni(RniError::NotOwner))));
    assert!(matches!(vera.new_recovery(), Err(ProtectedError::Rni(RniError::NotOwner))));
    assert!(!team.never().exists() && fs::read(&team.path).unwrap() == before);
    // The file as it is, and copies that belong to nobody else, are fine.
    let copy = team.dir.path().join("Copy.rni");
    vera.save_copy(&copy).unwrap();
    assert_eq!(fs::read(&copy).unwrap(), before);
    own_copy(&vera, &image, &team.dir.path().join("Mine.rni"), &[VERA, BORIS, &team.code]);
    // Dropping the changes here brings back what is in the file.
    let (conn, newer) = vera.again().unwrap();
    assert!(!vera.go_on(newer));
    assert_eq!(value(&conn), "secret note");
    assert!(vera.newer().unwrap().is_none());
    // If someone else has saved too, that isn't the reason: Save As wouldn't help.
    team.owner.save(&team.image).unwrap();
    assert!(matches!(vera.save(&image), Err(ProtectedError::Rni(RniError::ReadOnly))));
}

#[test]
fn an_editor_saves_and_changes_no_credentials() {
    let team = team();
    let (mut conn, mut boris) = team.open(BORIS);
    assert_eq!(boris.role(), Role::Editor);
    let image = edited(&mut conn, "by boris");
    boris.save(&image).unwrap();
    assert_eq!(value(&team.open(&team.code).0), "by boris");
    assert!(matches!(boris.new_code(), Err(ProtectedError::Rni(RniError::NotOwner))));
    assert!(matches!(boris.new_recovery(), Err(ProtectedError::Rni(RniError::NotOwner))));
    // Save As stays in the same container, with everyone.
    let copy = team.dir.path().join("Copy.rni");
    assert!(!boris.save_as(&copy, &image).unwrap());
    for code in [&team.code, BORIS, VERA] {
        assert_eq!(value(&Protected::open(&copy, code).unwrap().0), "by boris");
    }
}

#[test]
fn a_role_changes_while_it_is_open() {
    let mut team = team();
    let (mut conn, mut boris) = team.open(BORIS);
    boris.save(&edited(&mut conn, "as an editor")).unwrap();
    assert_eq!(boris.standing(), Some(Standing { role: Some(Role::Editor), newer: false }));
    team.set_role("boris", Role::Reader);

    // With unsaved text, the file only says so. Nothing goes into the container.
    let (mut late, mut other) = (memory_copy(&mut conn).unwrap(), team.open(BORIS).1);
    let image = edited(&mut late, "typed meanwhile");
    assert_eq!(boris.standing(), Some(Standing { role: Some(Role::Reader), newer: true }));
    assert_eq!(boris.role(), Role::Editor, "asking changes nothing");
    assert!(matches!(boris.save(&image), Err(ProtectedError::Conflict)));
    assert!(matches!(other.save(&image), Err(ProtectedError::Rni(RniError::ReadOnly))));
    assert!(matches!(boris.save_as(&team.never(), &image), Err(ProtectedError::Rni(RniError::ReadOnly))));
    assert!(!team.never().exists());

    // Without, it goes on as a reader, and later as an editor again.
    let (_, newer) = boris.newer().unwrap().unwrap();
    boris.go_on(newer);
    assert_eq!(boris.role(), Role::Reader);
    assert!(matches!(boris.save(&image), Err(ProtectedError::Rni(RniError::ReadOnly))));
    let as_reader = fs::read(&team.path).unwrap();
    team.set_role("boris", Role::Editor);
    assert_eq!(boris.standing(), Some(Standing { role: Some(Role::Editor), newer: true }));
    let (_, newer) = boris.newer().unwrap().unwrap();
    boris.go_on(newer);
    assert_eq!(boris.role(), Role::Editor);
    let earlier = fs::read(&team.path).unwrap();
    boris.save(&edited(&mut conn, "an editor again")).unwrap();
    assert_eq!(value(&team.open(&team.code).0), "an editor again");

    // An older version, or an older list, never replaces what is open, and says
    // nothing about anyone.
    for file in [&earlier, &as_reader] {
        fs::write(&team.path, file).unwrap();
        assert!(matches!(boris.newer(), Err(ProtectedError::Conflict)));
        assert_eq!(boris.standing(), None);
    }
}

#[test]
fn whoever_was_removed_never_brings_the_old_list_back() {
    for name in ["boris", "vera"] {
        let mut team = team();
        let code = if name == "boris" { BORIS } else { VERA };
        let (mut conn, mut folio) = team.open(code);
        let before = fs::read(&team.path).unwrap();
        if name == "boris" {
            folio.save(&edited(&mut conn, "saved in time")).unwrap();
        }
        let theirs = fs::read(&team.path).unwrap();
        team.remove(name);
        assert!(matches!(folio.newer(), Err(ProtectedError::Rni(RniError::Ended))));
        assert_eq!(folio.standing(), Some(Standing { role: None, newer: true }));
        let image = edited(&mut conn, "typed meanwhile");
        assert!(folio.save(&image).is_err());
        assert!(matches!(folio.save_as(&team.never(), &image), Err(ProtectedError::Rni(RniError::Ended))));
        assert!(!team.never().exists(), "it would open with the code of {name}");
        assert!(matches!(Protected::open(&team.path, code), Err(ProtectedError::Rni(RniError::Locked))));
        own_copy(&folio, &image, &team.dir.path().join("Mine.rni"), &[code, &team.code]);
        // It only looked like it: the file from before comes back.
        fs::write(&team.path, theirs).unwrap();
        let role = if name == "boris" { Role::Editor } else { Role::Reader };
        assert_eq!(folio.standing(), Some(Standing { role: Some(role), newer: false }));
        assert!(folio.newer().unwrap().is_none());
        assert_eq!(folio.save(&image).is_ok(), name == "boris");
        fs::write(&team.path, before).unwrap();
    }
}

#[test]
fn the_owner_never_brings_someone_back_who_was_removed_elsewhere() {
    let mut team = team();
    let before = fs::read(&team.path).unwrap();
    let (mut conn, mut boris) = team.open(BORIS);
    boris.save(&edited(&mut conn, "by boris")).unwrap();
    let saved = fs::read(&team.path).unwrap();
    // This device of the owner has the save of boris. On the other one the owner
    // removes him before that save arrives.
    let mut here = team.open(&team.code).1;
    fs::write(&team.path, before).unwrap();
    team.remove("boris");
    assert_ne!(fs::read(&team.path).unwrap(), saved);
    let image = edited(&mut conn, "typed here");
    assert!(matches!(here.save_as(&team.never(), &image), Err(ProtectedError::Coauthors)));
    assert!(!team.never().exists(), "it would open with the code of boris");
    own_copy(&here, &image, &team.dir.path().join("New.rni"), &[BORIS, &team.code]);
}

/// Without any key: a higher list number, and nobody in the list any more.
fn forge(file: &[u8]) -> Vec<u8> {
    let mut file = file.to_vec();
    file[START] += 1;
    let slots = usize::from(u16::from_le_bytes([file[START + 4], file[START + 5]]));
    let members = usize::from(u16::from_le_bytes([file[START + 6], file[START + 7]]));
    for entry in 0..members {
        file[START + 8 + 128 * slots + 168 * entry] ^= 1;
    }
    // Otherwise it looks like the save that is open, and nobody looks further.
    let stamp = inspect(&file, file.len() as u64).unwrap().stamp().start;
    file[stamp] ^= 1;
    file
}

#[test]
fn a_forged_removal_costs_nobody_anything() {
    let mut team = team();
    let good = fs::read(&team.path).unwrap();
    let (mut conn, mut boris) = team.open(BORIS);
    let image = edited(&mut conn, "typed meanwhile");
    fs::write(&team.path, forge(&good)).unwrap();
    // The owner can't be removed, so for them the file is damaged. The edits can
    // go on in a copy, as with any other damaged file.
    assert!(matches!(team.owner.newer(), Err(ProtectedError::Rni(RniError::Damaged))));
    assert_eq!(team.owner.standing(), None);
    let copy = team.dir.path().join("Copy.rni");
    assert!(!team.owner.save_as(&copy, &image).unwrap());
    assert_eq!(value(&Protected::open(&copy, BORIS).unwrap().0), "typed meanwhile");
    // An editor can't tell it from a real one.
    assert_eq!(boris.standing(), Some(Standing { role: None, newer: true }));
    fs::write(&team.path, &good).unwrap();
    boris.save(&image).unwrap();
    assert_eq!(value(&team.open(&team.code).0), "typed meanwhile");
}

#[test]
fn a_save_by_a_reader_is_refused() {
    let text = include_str!("../../../tests/reader_saved.txt");
    let part = |name: &str| text.lines().find_map(|l| l.strip_prefix(name)?.strip_prefix(' ')).unwrap();
    let bytes = |name| -> Vec<u8> {
        part(name).as_bytes().as_chunks::<2>().0.iter()
            .map(|two| u8::from_str_radix(std::str::from_utf8(two).unwrap(), 16).unwrap()).collect()
    };
    let (before, after) = (bytes("before"), bytes("after"));
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Notes.rni");
    fs::write(&path, &after).unwrap();
    for name in ["owner", "reader"] {
        let code = part(name);
        assert!(matches!(Protected::open(&path, code), Err(ProtectedError::Rni(RniError::Author))));
        // While the version before it is open, nobody goes on with it either.
        let session = Session::open(&before, credential::parse(code).unwrap().unlock(), usize::MAX).unwrap().0;
        let folio = Protected::new(&path, session, &before);
        assert!(matches!(folio.newer(), Err(ProtectedError::Rni(RniError::Author))));
        assert_eq!(folio.standing(), None);
    }
}
