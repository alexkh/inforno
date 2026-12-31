use super::*;
use std::fs;
use std::sync::Arc;

use vaultorno_client::time::FakeClock;
use vaultorno_client::{FakeSealer, LocalOptions};

use crate::api_keys::{APP, dev_statement};
use crate::db::protected::{Protected, new_credentials};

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
        self.save_as(vault, id, 1, &path, code, expires);
    }

    fn save_as(&self, vault: &Vault, id: u8, locator: u8, path: &str, text: &str, expires: Option<u64>) {
        save(vault, [id; 16], [locator; 32], Path::new(path), &credential(text), expires, &*self.clock).unwrap();
    }

    fn find(&self, vault: &Vault, id: u8, locator: u8) -> Saved {
        find(vault, &folio(id, &[locator]), &*self.clock).unwrap()
    }
}

/// A file of container `id` that these credentials open.
fn folio(id: u8, locators: &[u8]) -> Identity {
    Identity { id: [id; 16], locators: locators.iter().map(|n| [*n; 32]).collect() }
}

fn credential(text: &str) -> Credential {
    Credential::parse(text).unwrap()
}

fn saved(text: &str, expires: Option<u64>) -> Saved {
    Saved::Fits { credential: credential(text), expires }
}

/// A recovery key as its code and as words.
fn recovery_key() -> [Zeroizing<String>; 2] {
    let secrets = new_credentials().unwrap().secrets;
    [secrets.rnikey.unwrap(), secrets.words.unwrap()]
}

#[test]
fn a_saved_code_comes_back_for_exactly_its_file() {
    let device = Device::new();
    let vault = device.open();
    assert_eq!(device.find(&vault, 1, 1), Saved::Nothing);

    // As typed: lowercase, in groups. Kept in its canonical form.
    device.save(&vault, 1, "abcd efgh-jkmn pq", None);
    assert_eq!(device.find(&vault, 1, 1), saved(CODE, None));
    assert_eq!(device.find(&vault, 1, 2), Saved::OtherVersion, "a version with another access code");
    assert_eq!(device.find(&vault, 2, 1), Saved::Nothing, "another Folio");

    // Another window, and after a restart.
    assert_eq!(device.find(&device.open(), 1, 1), saved(CODE, None));

    // A list has the file's name only, never its folder.
    let expected = SavedFolio {
        id: [1; 16], locator: [1; 32], kind: Kind::Code, name: "folio 1.rni".into(), expires: None,
        times: Times { created: Some(NOW), modified: Some(NOW) },
    };
    assert_eq!(list(&vault, &*device.clock).unwrap(), [expected]);
    assert!(!format!("{:?}", device.find(&vault, 1, 1)).contains(CODE));
}

#[test]
fn versions_with_different_codes_are_saved_side_by_side() {
    let device = Device::new();
    let vault = device.open();
    device.save(&vault, 1, CODE, Some(NOW + 30 * DAY));
    device.save(&vault, 2, CODE, None);
    device.save_as(&vault, 1, 9, "folio 1.rni", OTHER, None);
    assert_eq!(device.find(&vault, 1, 9), saved(OTHER, None));
    assert_eq!(device.find(&vault, 1, 1), saved(CODE, Some(NOW + 30 * DAY)), "an older version");
    assert_eq!(device.find(&vault, 1, 5), Saved::OtherVersion);
    assert_eq!(device.find(&vault, 2, 1), saved(CODE, None));
    assert_eq!(device.find(&vault, 2, 9), Saved::OtherVersion, "the locator alone isn't enough");
    assert_eq!(list(&vault, &*device.clock).unwrap().len(), 3);
    // The same credential again: another limit, and no second entry.
    device.save(&vault, 1, CODE, None);
    assert_eq!(device.find(&vault, 1, 1), saved(CODE, None));
    assert_eq!(list(&vault, &*device.clock).unwrap().len(), 3);
}

#[test]
fn the_list_says_when_each_was_saved() {
    let device = Device::new();
    let vault = device.open();
    let times = || list(&vault, &*device.clock).unwrap().into_iter()
        .map(|e| (e.locator[0], e.times.created, e.times.modified)).collect::<Vec<_>>();
    // By file name, and the oldest first
    device.save_as(&vault, 1, 9, "b.rni", CODE, None);
    device.clock.set(NOW + 1);
    device.save_as(&vault, 1, 2, "b.rni", OTHER, None);
    device.save_as(&vault, 2, 5, "a.rni", CODE, None);
    assert_eq!(times(), [
        (5, Some(NOW + 1), Some(NOW + 1)),
        (9, Some(NOW), Some(NOW)),
        (2, Some(NOW + 1), Some(NOW + 1)),
    ]);
    // Saved again with a limit: changed, but not newer than the other one
    device.clock.set(NOW + 2);
    device.save_as(&vault, 1, 9, "b.rni", CODE, Some(NOW + 3));
    assert_eq!(times()[1], (9, Some(NOW), Some(NOW + 2)));
    // Once it has expired, it begins anew
    device.clock.set(NOW + 3);
    device.save_as(&vault, 1, 9, "b.rni", CODE, None);
    assert_eq!(times()[2], (9, Some(NOW + 3), Some(NOW + 3)));
    // One from before there were dates still opens its Folio.
    let bytes = vault.get(LOCKER).unwrap().data.expose_secret().to_vec();
    let mut record: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let id = hex::encode([1; 16]);
    let entry = record["folios"][&id][&hex::encode([9; 32])].as_object_mut().unwrap();
    assert!(entry.remove("created").is_some() && entry.remove("modified").is_some());
    vault.put(LOCKER, record.to_string().as_bytes(), locker_revision(&vault, LOCKER).unwrap()).unwrap();
    assert_eq!(device.find(&vault, 1, 9), saved(CODE, None));
    device.save_as(&vault, 1, 9, "b.rni", CODE, None);
    assert_eq!(times()[1], (9, None, Some(NOW + 3)), "nobody knows how old it is");
}

#[test]
fn a_recovery_key_is_saved_like_a_code() {
    let device = Device::new();
    let vault = device.open();
    let [key, words] = recovery_key();
    assert_eq!((credential(&key).kind(), credential(CODE).kind()), (Kind::Recovery, Kind::Code));
    // However it was typed, one spelling is kept, and nothing else.
    assert_eq!(credential(&words.to_uppercase()), credential(&key));
    assert_eq!(credential(&key).as_str(), *key);
    device.save_as(&vault, 1, 7, "a.rni", &words, None);
    let Saved::Fits { credential: found, .. } = device.find(&vault, 1, 7) else { panic!("not saved") };
    assert_eq!((found.kind(), found.as_str()), (Kind::Recovery, key.as_str()));
    assert_eq!(format!("{found:?}"), "Recovery(…)");
    assert_eq!(list(&vault, &*device.clock).unwrap()[0].kind, Kind::Recovery);
    for text in ["", "ABCD", &key[..64], &words[..40]] {
        assert!(Credential::parse(text).is_none());
    }
}

#[test]
fn of_two_that_fit_the_one_that_lasts_is_used() {
    let device = Device::new();
    let vault = device.open();
    let [key, _] = recovery_key();
    let both = folio(1, &[1, 7]);
    let found = || find(&vault, &both, &*device.clock).unwrap();
    device.save_as(&vault, 1, 1, "a.rni", CODE, Some(NOW + DAY));
    device.save_as(&vault, 1, 7, "a.rni", &key, Some(NOW + 2 * DAY));
    assert_eq!(found(), saved(&key, Some(NOW + 2 * DAY)));
    device.save_as(&vault, 1, 7, "a.rni", &key, None);
    assert_eq!(found(), saved(&key, None));
    device.save_as(&vault, 1, 1, "a.rni", CODE, None);
    assert_eq!(found(), saved(CODE, None), "either would do");
    // One that has expired doesn't stand in the way of the other.
    device.save_as(&vault, 1, 1, "a.rni", CODE, Some(NOW + DAY));
    device.clock.set(NOW + DAY);
    assert_eq!(found(), saved(&key, None));
}

#[test]
fn a_folio_is_forgotten_with_all_its_versions() {
    let device = Device::new();
    let (vault, clock) = (device.open(), &*device.clock);
    for locator in [1, 2, 3] {
        device.save_as(&vault, 1, locator, "a.rni", CODE, None);
        device.save_as(&vault, 2, locator, "b.rni", CODE, None);
    }
    // One line of the list
    forget_one(&vault, [1; 16], [2; 32], clock).unwrap();
    assert_eq!(device.find(&vault, 1, 2), Saved::OtherVersion);
    assert_eq!(device.find(&vault, 1, 3), saved(CODE, None));
    // The button of the Folio. Nothing is left that leads to it.
    forget(&vault, &[1; 16], clock).unwrap();
    for locator in [1, 2, 3] {
        assert_eq!(device.find(&vault, 1, locator), Saved::Nothing);
        assert_eq!(device.find(&vault, 2, locator), saved(CODE, None));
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
    assert_eq!(device.find(&vault, 2, 9), Saved::Nothing, "what has expired isn't there for another version either");
    device.clock.set(NOW);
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
    for secret in [CODE, "folio 1", &hex::encode([1; 16]), "locator", "credential"] {
        assert!(!bytes.windows(secret.len()).any(|w| w == secret.as_bytes()), "{secret}");
    }
}

#[test]
fn a_record_from_a_newer_inforno_is_left_alone() {
    let device = Device::new();
    let vault = device.open();
    let newer = br#"{"format":3,"folios":[]}"#;
    vault.put(LOCKER, newer, 0).unwrap();
    let clock = &*device.clock;
    assert!(find(&vault, &folio(1, &[1]), clock).is_err());
    assert!(save(&vault, [1; 16], [1; 32], Path::new("a.rni"), &credential(CODE), None, clock).is_err());
    assert!(forget(&vault, &[1; 16], clock).is_err());
    assert!(list(&vault, clock).is_err());
    assert_eq!(vault.get(LOCKER).unwrap().data.expose_secret(), newer);
    // Except when the user asks to forget everything.
    forget_all(&vault).unwrap();
    assert!(!device.file().exists());
    forget_all(&vault).unwrap();
}

/// What the last version wrote: one entry for each container, with its salt.
#[test]
fn a_record_of_the_old_format_is_deleted() {
    let old = format!(
        r#"{{"format":1,"folios":{{"{}":{{"salt":"{}","code":"{CODE}","name":"a.rni","expires":null}}}}}}"#,
        hex::encode([1; 16]), hex::encode([1; 16]),
    );
    let device = Device::new();
    let (vault, clock) = (device.open(), &*device.clock);
    let put = || vault.put(LOCKER, old.as_bytes(), locker_revision(&vault, LOCKER).unwrap()).map(drop).unwrap();
    // Looking is enough. Nothing in it counts as saved.
    put();
    assert!(device.file().exists());
    assert_eq!(device.find(&vault, 1, 1), Saved::Nothing);
    assert!(!device.file().exists());
    put();
    assert!(list(&vault, clock).unwrap().is_empty());
    assert!(!device.file().exists());
    put();
    forget(&vault, &[5; 16], clock).unwrap();
    assert!(!device.file().exists());
    // A new entry takes its place.
    put();
    device.save(&vault, 2, OTHER, None);
    assert_eq!(device.find(&vault, 2, 1), saved(OTHER, None));
    assert_eq!(list(&vault, clock).unwrap().len(), 1);
}

#[test]
fn a_record_nobody_can_read_is_replaced() {
    let device = Device::new();
    device.save(&device.open(), 1, CODE, None);
    // Another key, as after the OS account's keys were reset.
    let vault = device.open_with(Arc::new(FakeSealer::new()), dev_statement(NOW).statement);
    assert!(find(&vault, &folio(1, &[1]), &*device.clock).is_err());
    device.save(&vault, 2, OTHER, None);
    assert_eq!(device.find(&vault, 2, 1), saved(OTHER, None));
    assert_eq!(device.find(&vault, 1, 1), Saved::Nothing);
}

#[test]
fn a_damaged_record_is_refused_without_quoting_it() {
    let (id, locator) = (hex::encode([1; 16]), hex::encode([2; 32]));
    let record = |id: &str, locator: &str, kind: &str, text: &str, rest: &str| {
        format!(
            r#"{{"format":2,"folios":{{"{id}":{{"{locator}":{{"kind":"{kind}","credential":{text},"name":"a.rni"{rest}}}}}}}}}"#
        )
    };
    let code = format!("{CODE:?}");
    let [key, _] = recovery_key();
    let key = format!("{:?}", *key);
    assert!(decode(record(&id, &locator, "code", &code, "").as_bytes()).is_ok());
    assert!(decode(record(&id, &locator, "recovery", &key, "").as_bytes()).is_ok());
    for bad in [
        record("01", &locator, "code", &code, ""),
        record(&id, "zz", "code", &code, ""),
        record(&id, &id, "code", &code, ""),
        record(&id, &locator, "code", r#""ABCD""#, ""),
        record(&id, &locator, "recovery", &code, ""),
        record(&id, &locator, "code", &key, ""),
        record(&id, &locator, "password", &code, ""),
        record(&id, &locator, "code", &code, r#","extra":1"#),
        record(&id, &locator, "code", &code, &format!(r#","expires":{code}"#)),
        "not JSON".into(),
    ] {
        let Err(error) = decode(bad.as_bytes()) else { panic!("{bad}") };
        assert!(!error.to_string().contains("ABCD") && !error.to_string().contains("rnikey"), "{error}");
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
        find(&old, &folio(1, &[1]), &*device.clock),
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
fn a_real_folio_opens_with_what_is_saved_for_it() {
    let device = Device::new();
    let (vault, clock) = (device.open(), &*device.clock);
    let path = device.dir.path().join("Notes.rni");
    let mut conn = crate::db::open_scratch_folio().unwrap();
    let pending = new_credentials().unwrap();
    let typed = credential(pending.secrets.code.as_deref().unwrap());
    let key = credential(pending.secrets.words.as_deref().unwrap());
    Protected::create(&path, pending, &mut conn).unwrap();
    // As the app does it: open, then save what was typed.
    let remember = |folio: &Protected, typed: &Credential| {
        save(&vault, folio.identity().id, folio.locator(), folio.path(), typed, None, clock).unwrap();
    };
    let look = |path: &Path| find(&vault, &Identity::read(path).unwrap(), clock).unwrap();
    let opens = |path: &Path| match look(path) {
        Saved::Fits { credential, .. } => {
            Protected::open(path, credential.as_str()).unwrap();
            credential
        }
        other => panic!("{other:?}"),
    };
    let (_, mut folio) = Protected::open(&path, typed.as_str()).unwrap();
    assert_eq!(look(&path), Saved::Nothing);
    remember(&folio, &typed);
    assert_eq!(opens(&path), typed);
    let old_copy = device.dir.path().join("Copy.rni");
    fs::copy(&path, &old_copy).unwrap();

    // A new code: the file first, then the record.
    let image = crate::db::protected::image_of(&mut conn).unwrap();
    let pending = folio.new_code().unwrap();
    let new = credential(pending.secrets.code.as_deref().unwrap());
    assert_eq!(folio.identity(), Identity::read(&path).unwrap(), "nothing changed yet");
    folio.apply(pending, &image).unwrap();
    assert_eq!(folio.identity(), Identity::read(&path).unwrap());
    // Between the two, nobody has to try the old code to find out.
    assert_eq!(look(&path), Saved::OtherVersion);
    remember(&folio, &new);
    assert_eq!(opens(&path), new);
    assert_eq!(opens(&old_copy), typed, "each version with its own code");

    // The recovery key opens both, so saving it once is enough for both.
    forget(&vault, &folio.identity().id, clock).unwrap();
    assert_eq!([&path, &old_copy].map(|path| look(path)), [Saved::Nothing, Saved::Nothing]);
    remember(&Protected::open(&path, key.as_str()).unwrap().1, &key);
    assert_eq!([&path, &old_copy].map(|path| opens(path)), [key.clone(), key]);

    // A new recovery key, saved like a new code.
    let pending = folio.new_recovery().unwrap();
    let new_key = credential(pending.secrets.rnikey.as_deref().unwrap());
    folio.apply(pending, &image).unwrap();
    assert_eq!(look(&path), Saved::OtherVersion);
    remember(&folio, &new_key);
    assert_eq!(opens(&path), new_key);
    // Another container has nothing to do with it.
    let other = device.dir.path().join("Other.rni");
    folio.copy_with_new_keys(&other, new_credentials().unwrap(), &image).unwrap();
    assert_eq!(look(&other), Saved::Nothing);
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
