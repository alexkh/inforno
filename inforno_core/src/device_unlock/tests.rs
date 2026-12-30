use super::*;
use std::fs;
use std::sync::Arc;

use vaultorno_client::time::FakeClock;
use vaultorno_client::{FakeSealer, LocalOptions};

use crate::api_keys::{APP, dev_statement};
use crate::db::protected::{Protected, ProtectedError, RniError, new_credentials};

const NOW: u64 = 1_792_108_800; // 2026-10-16
const CODE: &str = "ABCDEFGHJKMNPQ";
const OTHER: &str = "22222222222222";

/// One computer: a folder, its OS sealer and its clock. Every `open` is
/// another Inforno window.
struct Device {
    dir: tempfile::TempDir,
    sealer: Arc<FakeSealer>,
    clock: Arc<FakeClock>,
}

impl Device {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            sealer: Arc::new(FakeSealer::new()),
            clock: Arc::new(FakeClock::new(NOW)),
        }
    }

    fn base(&self) -> std::path::PathBuf {
        self.dir.path().join("vaultorno")
    }

    fn open(&self) -> Vault {
        self.open_with(self.sealer.clone(), dev_statement(self.clock.now()).statement)
    }

    fn open_with(&self, sealer: Arc<dyn OsSealer>, statement: String) -> Vault {
        Vault::local(LocalOptions {
            base: Some(self.base()),
            sealer,
            statement: Some(statement),
            clock: self.clock.clone(),
            ..LocalOptions::new(APP)
        })
        .unwrap()
    }

    fn file(&self) -> std::path::PathBuf {
        self.base().join("local_inforno/folio_unlock.cred")
    }

    fn save(&self, vault: &Vault, id: u8, code: &str, expires: Option<u64>) {
        let path = format!("/home/me/Drive/folio {id}.rni");
        save(vault, &folio(id, 1), Path::new(&path), &access(code), expires, &*self.clock).unwrap();
    }

    fn find(&self, vault: &Vault, id: u8, salt: u8) -> Saved {
        find(vault, &folio(id, salt), &*self.clock).unwrap()
    }
}

fn folio(id: u8, salt: u8) -> Identity {
    Identity { id: [id; 16], salt: [salt; 16] }
}

fn access(code: &str) -> AccessCode {
    AccessCode::parse(code).unwrap()
}

fn saved(code: &str, expires: Option<u64>) -> Saved {
    Saved::Code { code: access(code), expires }
}

#[test]
fn a_saved_code_comes_back_for_exactly_its_file() {
    let device = Device::new();
    let vault = device.open();
    assert_eq!(device.find(&vault, 1, 1), Saved::Nothing);

    // As typed: lowercase, in groups. Kept in its canonical form.
    device.save(&vault, 1, "abcd efgh-jkmn pq", None);
    assert_eq!(device.find(&vault, 1, 1), saved(CODE, None));
    assert_eq!(device.find(&vault, 1, 2), Saved::OtherCode, "a copy with another access code");
    assert_eq!(device.find(&vault, 2, 1), Saved::Nothing, "another Folio");

    // Another window, and after a restart.
    assert_eq!(device.find(&device.open(), 1, 1), saved(CODE, None));

    // A list has the file's name only, never its folder.
    let expected = SavedFolio { id: [1; 16], name: "folio 1.rni".into(), expires: None };
    assert_eq!(list(&vault, &*device.clock).unwrap(), [expected]);
    assert!(!format!("{:?}", device.find(&vault, 1, 1)).contains(CODE));
}

#[test]
fn a_new_code_replaces_the_old_one() {
    let device = Device::new();
    let vault = device.open();
    device.save(&vault, 1, CODE, Some(NOW + 30 * DAY));
    device.save(&vault, 2, CODE, None);
    save(&vault, &folio(1, 9), Path::new("folio 1.rni"), &access(OTHER), None, &*device.clock).unwrap();
    assert_eq!(device.find(&vault, 1, 9), saved(OTHER, None));
    assert_eq!(device.find(&vault, 1, 1), Saved::OtherCode, "a copy with the old code");
    assert_eq!(device.find(&vault, 2, 1), saved(CODE, None));
}

#[test]
fn a_recovery_key_is_never_an_access_code() {
    let secrets = new_credentials().unwrap().secrets;
    let code = secrets.code.unwrap();
    assert!(AccessCode::parse(&code).is_some() && !is_recovery_key(&code));
    for key in [secrets.rnikey.unwrap(), secrets.words.unwrap()] {
        assert!(AccessCode::parse(&key).is_none() && is_recovery_key(&key));
    }
    for text in ["", "ABCD"] {
        assert!(AccessCode::parse(text).is_none() && !is_recovery_key(text));
    }
}

#[test]
fn nothing_expires_unless_the_user_chose_a_limit() {
    let device = Device::new();
    let vault = device.open();
    device.save(&vault, 1, CODE, None);
    device.save(&vault, 2, CODE, Some(expires_in(30, &*device.clock)));
    assert_eq!(device.find(&vault, 2, 1), saved(CODE, Some(NOW + 30 * DAY)));

    device.clock.set(NOW + 30 * DAY - 1);
    assert_eq!(device.find(&vault, 2, 1), saved(CODE, Some(NOW + 30 * DAY)));
    device.clock.set(NOW + 30 * DAY);
    assert_eq!(list(&vault, &*device.clock).unwrap().len(), 1, "not listed any more");
    assert_eq!(device.find(&vault, 2, 1), Saved::Expired);
    // That look deleted it, so a clock set back doesn't bring it back.
    device.clock.set(NOW);
    assert_eq!(device.find(&vault, 2, 1), Saved::Nothing);

    // Without a limit it's there ten years later, in a new window too.
    device.clock.set(NOW + 3650 * DAY);
    assert_eq!(device.find(&device.open(), 1, 1), saved(CODE, None));
}

#[test]
fn looking_at_one_folio_deletes_another_that_expired() {
    let device = Device::new();
    let vault = device.open();
    device.save(&vault, 1, CODE, None);
    device.save(&vault, 2, CODE, Some(NOW + DAY));
    device.clock.set(NOW + DAY);
    assert_eq!(device.find(&vault, 1, 1), saved(CODE, None));
    device.clock.set(NOW);
    assert_eq!(device.find(&vault, 2, 1), Saved::Nothing);
}

#[test]
fn forgetting_needs_no_code_and_leaves_the_others() {
    let device = Device::new();
    let vault = device.open();
    device.save(&vault, 1, CODE, None);
    device.save(&vault, 2, OTHER, None);
    forget(&vault, &[1; 16], &*device.clock).unwrap();
    forget(&vault, &[7; 16], &*device.clock).unwrap(); // never saved
    assert_eq!(device.find(&vault, 1, 1), Saved::Nothing);
    assert_eq!(device.find(&vault, 2, 1), saved(OTHER, None));
    assert!(device.file().exists());
    // The last one takes the file with it.
    forget(&vault, &[2; 16], &*device.clock).unwrap();
    assert!(!device.file().exists());
}

#[test]
fn windows_saving_at_once_lose_nothing() {
    let device = Device::new();
    std::thread::scope(|scope| {
        for id in 1..=4 {
            let device = &device;
            scope.spawn(move || device.save(&device.open(), id, CODE, None));
        }
    });
    assert_eq!(list(&device.open(), &*device.clock).unwrap().len(), 4);
}

#[test]
fn nothing_readable_reaches_the_disk() {
    let device = Device::new();
    let vault = device.open();
    device.save(&vault, 1, CODE, None);
    let bytes = fs::read(device.file()).unwrap();
    for secret in [CODE, "folio 1", &hex::encode([1; 16])] {
        assert!(!bytes.windows(secret.len()).any(|w| w == secret.as_bytes()), "{secret}");
    }
}

#[test]
fn a_record_from_a_newer_inforno_is_left_alone() {
    let device = Device::new();
    let vault = device.open();
    let newer = br#"{"format":2,"folios":[]}"#;
    vault.put(LOCKER, newer, 0).unwrap();
    let clock = &*device.clock;
    assert!(find(&vault, &folio(1, 1), clock).is_err());
    assert!(save(&vault, &folio(1, 1), Path::new("a.rni"), &access(CODE), None, clock).is_err());
    assert!(forget(&vault, &[1; 16], clock).is_err());
    assert_eq!(vault.get(LOCKER).unwrap().data.expose_secret(), newer);
    // Except when the user asks to forget everything.
    forget_all(&vault).unwrap();
    assert!(!device.file().exists());
    forget_all(&vault).unwrap();
}

#[test]
fn a_record_nobody_can_read_is_replaced() {
    let device = Device::new();
    device.save(&device.open(), 1, CODE, None);
    // Another key, as after the OS account's keys were reset.
    let vault = device.open_with(Arc::new(FakeSealer::new()), dev_statement(NOW).statement);
    assert!(find(&vault, &folio(1, 1), &*device.clock).is_err());
    device.save(&vault, 2, OTHER, None);
    assert_eq!(device.find(&vault, 2, 1), saved(OTHER, None));
    assert_eq!(device.find(&vault, 1, 1), Saved::Nothing);
}

#[test]
fn a_damaged_record_is_refused_without_quoting_it() {
    let (id, salt) = (hex::encode([1; 16]), hex::encode([2; 16]));
    let record = |id: &str, salt: &str, code: &str, rest: &str| {
        format!(r#"{{"format":1,"folios":{{"{id}":{{"salt":"{salt}","code":{code},"name":"a.rni"{rest}}}}}}}"#)
    };
    let code = format!("{CODE:?}");
    assert!(decode(record(&id, &salt, &code, "").as_bytes()).is_ok());
    for bad in [
        record("01", &salt, &code, ""),
        record(&id, "zz", &code, ""),
        record(&id, &salt, r#""ABCD""#, ""),
        record(&id, &salt, &code, r#","extra":1"#),
        record(&id, &salt, &code, &format!(r#","expires":{code}"#)),
        "not JSON".into(),
    ] {
        let Err(error) = decode(bad.as_bytes()) else { panic!("{bad}") };
        assert!(!error.to_string().contains("ABCD"), "{error}");
    }
}

/// A sealer that fails, or gives back something else.
struct Broken {
    fails: bool,
}

impl OsSealer for Broken {
    fn name(&self) -> &str {
        "broken"
    }
    fn seal(&self, _label: &str, plain: &[u8]) -> Result<Vec<u8>, Error> {
        if self.fails { Err(Error::Sealer("needs systemd 256".into())) } else { Ok(plain.to_vec()) }
    }
    fn unseal(&self, _label: &str, _blob: &[u8]) -> Result<Zeroizing<Vec<u8>>, Error> {
        Ok(Zeroizing::new(vec![0; 32]))
    }
}

#[test]
fn it_is_offered_only_where_sealing_works() {
    let device = Device::new();
    let vault = device.open();
    assert_eq!(check_with(&vault, &*device.sealer).unwrap(), Storage::Local("fake sealer (tests only)".into()));
    for fails in [true, false] {
        // The vault opens all the same.
        let vault = device.open_with(Arc::new(Broken { fails }), dev_statement(NOW).statement);
        assert!(matches!(check_with(&vault, &Broken { fails }), Err(KeysError::Vault(Error::Sealer(_)))));
    }
    // The check leaves nothing behind.
    assert!(!device.file().exists());
}

#[test]
fn it_is_not_offered_under_a_statement_without_the_locker() {
    let device = Device::new();
    let mut statement: serde_json::Value = serde_json::from_str(&dev_statement(NOW).statement).unwrap();
    let locker = statement["lockers"].as_object_mut().unwrap();
    locker.remove(LOCKER).unwrap();
    let old = device.open_with(device.sealer.clone(), statement.to_string());
    assert!(matches!(check_with(&old, &*device.sealer), Err(KeysError::Vault(Error::UnknownLocker(_)))));
    assert!(matches!(
        find(&old, &folio(1, 1), &*device.clock),
        Err(KeysError::Vault(Error::UnknownLocker(_)))
    ));

    statement["lockers"][LOCKER] = serde_json::json!({ "access": "read" });
    let reader = device.open_with(device.sealer.clone(), statement.to_string());
    assert!(matches!(check_with(&reader, &*device.sealer), Err(KeysError::Vault(Error::UnknownLocker(_)))));
}

/// The package's manifest and the unsigned statement Inforno makes for
/// itself name the same lockers. xtask's tests compare its `MEMBERS` with
/// the manifest.
#[test]
fn the_locker_is_declared_for_inforno_alone() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../packaging/inforno/inforno.json");
    let manifest: serde_json::Value = serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
    let own: serde_json::Value = serde_json::from_str(&dev_statement(NOW).statement).unwrap();
    assert_eq!(manifest["binaries"]["inforno"]["lockers"], own["lockers"]);
    assert_eq!(own["lockers"][LOCKER], serde_json::json!({ "access": "write", "lifetime_days": 0 }));
    assert!(manifest["binaries"]["autorno"]["lockers"].get(LOCKER).is_none());
}

#[cfg(unix)]
#[test]
fn the_local_copy_goes_once_there_is_a_daemon() {
    let device = Device::new();
    let vault = device.open();
    device.save(&vault, 1, CODE, None);
    vault.put(crate::api_keys::LOCKER, b"{}", 0).unwrap();
    let socket = device.dir.path().join("vaultorno.sock");
    drop_local_copy(&socket, &device.base()).unwrap();
    assert_eq!(device.find(&vault, 1, 1), saved(CODE, None), "no daemon, nothing changes");

    fs::write(&socket, b"").unwrap();
    drop_local_copy(&socket, &device.base()).unwrap();
    assert!(!device.file().exists());
    assert!(device.base().join("local_inforno/api_keys.cred").exists(), "only this locker");
    drop_local_copy(&socket, &device.base()).unwrap();
}

/// The whole way with a real container, without any UI.
#[test]
fn a_real_folio_opens_with_its_saved_code() {
    let device = Device::new();
    let (vault, clock) = (device.open(), &*device.clock);
    let path = device.dir.path().join("Notes.rni");
    let mut conn = crate::db::open_scratch_folio().unwrap();
    let mut pending = new_credentials().unwrap();
    let typed = AccessCode::parse(&pending.secrets.code.take().unwrap()).unwrap();
    let mut folio = Protected::create(&path, pending, &mut conn).unwrap();
    let old_copy = device.dir.path().join("Copy.rni");
    fs::copy(&path, &old_copy).unwrap();

    save(&vault, &Identity::read(&path).unwrap(), &path, &typed, None, clock).unwrap();
    let Saved::Code { code, .. } = find(&vault, &Identity::read(&path).unwrap(), clock).unwrap() else {
        panic!("nothing saved");
    };
    assert!(Protected::open(&path, code.as_str()).is_ok());

    // A new code: the file first, then the record.
    let mut pending = folio.new_code().unwrap();
    let new = AccessCode::parse(&pending.secrets.code.take().unwrap()).unwrap();
    let image = crate::db::protected::image_of(&mut conn).unwrap();
    folio.apply(pending, &image).unwrap();
    // Between the two, and in another copy, the saved code just doesn't open it.
    let tried = |path: &Path, code: &AccessCode| Protected::open(path, code.as_str()).err();
    assert!(matches!(tried(&path, &typed), Some(ProtectedError::Rni(RniError::Locked))));
    save(&vault, &folio.identity(), &path, &new, None, clock).unwrap();
    let Saved::Code { code, .. } = find(&vault, &Identity::read(&path).unwrap(), clock).unwrap() else {
        panic!("nothing saved");
    };
    assert!(Protected::open(&path, code.as_str()).is_ok());
    assert!(matches!(tried(&old_copy, &code), Some(ProtectedError::Rni(RniError::Locked))));
}

/// This computer's own sealer, in a temporary folder. Run it by hand, as the
/// user who will use Inforno:
/// `cargo test --release --locked -p inforno_core --lib this_computers_sealer -- --ignored`
#[test]
#[ignore = "needs systemd 256 or newer, or Windows"]
fn this_computers_sealer_works() {
    let device = Device::new();
    let vault = device.open_with(default_sealer(), dev_statement(NOW).statement);
    println!("{:?}", check(&vault).unwrap());
    device.save(&vault, 1, CODE, None);
    let again = device.open_with(default_sealer(), dev_statement(NOW).statement);
    assert_eq!(device.find(&again, 1, 1), saved(CODE, None));
    forget(&again, &[1; 16], &*device.clock).unwrap();
    assert!(!device.file().exists());
}
