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
    let path = dir.join("Notes.rne");
    let mut conn = folio();
    let pending = new_credentials().unwrap();
    let secrets = Secrets {
        code: pending.secrets.code.clone(),
        rnekey: pending.secrets.rnekey.clone(),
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
    for text in [secrets.code.unwrap(), secrets.rnekey.unwrap(), secrets.words.unwrap()] {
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
    let (path, _, _, _) = created(dir.path());
    let original = fs::read(&path).unwrap();
    assert!(matches!(Protected::open(&path, "AAAAAAAAAAAAAA"),
        Err(ProtectedError::Rne(inforno_rne::Error::Authentication))));
    assert!(matches!(Protected::open(&path, "hello"),
        Err(ProtectedError::Rne(inforno_rne::Error::Credential))));
    let damaged = dir.path().join("damaged.rne");
    let mut bytes = original.clone();
    *bytes.last_mut().unwrap() ^= 1;
    fs::write(&damaged, &bytes).unwrap();
    assert!(Protected::open(&damaged, "AAAAAAAAAAAAAA").is_err());
    fs::write(&damaged, &original[..original.len() - 1]).unwrap();
    assert!(matches!(Protected::open(&damaged, "AAAAAAAAAAAAAA"),
        Err(ProtectedError::Rne(inforno_rne::Error::Size))));
    // An oversized file is refused from its length alone.
    let huge = File::create(&damaged).unwrap();
    huge.set_len(MAX_FILE as u64 + 1).unwrap();
    assert!(matches!(Protected::open(&damaged, "AAAAAAAAAAAAAA"),
        Err(ProtectedError::Rne(inforno_rne::Error::Size))));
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
    let copy = dir.path().join("Notes (mine).rne");
    b.save_as(&copy, &image).unwrap();
    assert!(path.exists());
    assert_eq!(value(&Protected::open(&copy, &code).unwrap().0), "second");
    b.save(&image).unwrap();
    // An unchanged file moves.
    let moved = dir.path().join("Moved.rne");
    a.save_as(&moved, &image::encode(&mut first).unwrap()).unwrap();
    assert!(!path.exists() && moved.exists());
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
    let rnekey = pending.secrets.rnekey.clone().unwrap();
    protected.apply(pending, &image::encode(&mut conn).unwrap()).unwrap();
    assert!(Protected::open(&path, &words).is_err());
    assert!(Protected::open(&path, &rnekey).is_ok());
    // Later saves keep the new slots.
    protected.save(&image::encode(&mut conn).unwrap()).unwrap();
    assert!(Protected::open(&path, &new).is_ok());
}

#[test]
fn interrupted_saves_leave_the_last_file_and_are_cleaned() {
    let dir = tempfile::tempdir().unwrap();
    let (path, mut conn, mut protected, secrets) = created(dir.path());
    let before = fs::read(&path).unwrap();
    let stray = dir.path().join(format!(".Notes.rne.abc123{TEMPORARY}"));
    fs::write(&stray, b"half a container").unwrap();
    let unrelated = dir.path().join(format!(".Other.rne.abc123{TEMPORARY}"));
    fs::write(&unrelated, b"not ours").unwrap();
    assert_eq!(fs::read(&path).unwrap(), before);
    Protected::open(&path, &secrets.code.clone().unwrap()).unwrap();
    assert!(!stray.exists() && unrelated.exists());
    // A save into a folder that is gone fails and changes nothing.
    let gone = dir.path().join("gone/Notes.rne");
    assert!(protected.save_as(&gone, &image::encode(&mut conn).unwrap()).is_err());
    assert_eq!(protected.path(), path);
    assert_eq!(fs::read(&path).unwrap(), before);
}

#[test]
fn plaintext_never_appears_at_an_encrypted_path() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("New.rne");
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
    assert_eq!(with_extension(&dir.path().join("a"), "rne"), dir.path().join("a.rne"));
    assert_eq!(with_extension(&dir.path().join("a.RNE"), "rne"), dir.path().join("a.RNE"));
    // A plain copy is an ordinary Folio.
    let plain = dir.path().join("Plain.rno");
    write_plain(&plain, &mut folio()).unwrap();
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
