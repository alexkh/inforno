//! Which credential opens a file, known without having it. A device keeps the
//! locator beside a credential that it remembers, section 6 of the format.
use super::*;
use crate::layout::SLOT;

const NEW: &str = "NNNNNNNNNNNNNN";

/// The locator of a credential, worked out from the credential itself.
fn locator_of(unlock: Unlock<'_>, file: &[u8]) -> Locator {
    let start = start_of(file);
    let (_, x) = material(unlock, &start).unwrap();
    *derive(&x, &start, &[b"RNI1/locator"])
}

fn in_file(file: &[u8]) -> Vec<Locator> {
    inspect(file, file.len() as u64).unwrap().locators(file).unwrap()
}

fn store(mut change: Change, session: &Session) -> (Vec<u8>, Session) {
    let file = change.save(session, &vector("image"), TIME).unwrap();
    (file, change.stored())
}

#[test]
fn a_file_names_its_credentials_without_any() {
    let v = vectors();
    STRETCHED.set(0);
    let (one, many) = (in_file(&v["one"]), in_file(&v["many"]));
    assert_eq!(STRETCHED.get(), 0);
    // The one that Python wrote down
    assert_eq!((one.len(), &one[0][..]), (2, &v["one_locator"][..]));
    let key = |name: &str| -> [u8; 32] { v[name][..].try_into().unwrap() };
    assert_eq!(one[1], locator_of(Unlock::Recovery(&key("one_recovery")), &v["one"]));
    // Five slots. The one of an unknown kind has no locator that anyone here knows.
    let known = [
        Unlock::Code(OWNER),
        Unlock::Recovery(&key("many_recovery")),
        Unlock::Code(BORIS),
        Unlock::Code(VERA),
    ];
    let mut expected = known.map(|unlock| locator_of(unlock, &v["many"])).to_vec();
    let mut found = many.clone();
    (expected.sort_unstable(), found.sort_unstable());
    assert_eq!(found, expected);
    assert_eq!(code(&v["many"], VERA).unwrap().0.locators(), many);
}

#[test]
fn only_the_beginning_of_the_file_is_needed() {
    let file = vector("many");
    let overview = inspect(&file[..START], file.len() as u64).unwrap();
    assert_eq!(overview.head(), overview.stamp().start);
    assert_eq!(overview.locators(&file[..overview.head()]).unwrap(), in_file(&file));
    for length in 0..overview.head() {
        assert_eq!(overview.locators(&file[..length]), Err(Error::Size), "{length}");
    }
    // Counts and lengths are checked as when opening.
    let mut bad = file;
    bad[START + 8 + 4] = 136;
    assert_eq!(overview.locators(&bad), Err(Error::Size));
    bad[START + 8 + 4] = SLOT as u8;
    bad[START + 8 + 1] = 1;
    assert_eq!(overview.locators(&bad), Err(Error::Damaged));
}

#[test]
fn a_session_names_the_credential_that_was_used() {
    let v = vectors();
    let file = &v["many"];
    let key: [u8; 32] = v["many_recovery"][..].try_into().unwrap();
    for name in [OWNER, BORIS, VERA] {
        STRETCHED.set(0);
        let session = code(file, name).unwrap().0;
        let locator = session.locator();
        assert_eq!(STRETCHED.get(), 1, "never a second time");
        assert_eq!(locator, locator_of(Unlock::Code(name), file));
    }
    let owner = recovery(file, &key).unwrap().0;
    assert_eq!(owner.locator(), locator_of(Unlock::Recovery(&key), file));
}

#[test]
fn a_session_names_the_credential_that_was_made() {
    let (mut prepared, key) = Session::create(Kind::Folio, CODE).unwrap();
    let file = prepared.save(&vector("image"), TIME).unwrap();
    let session = prepared.stored();
    let first = locator_of(Unlock::Code(CODE), &file);
    let old_key = locator_of(Unlock::Recovery(&key), &file);
    assert_eq!(session.locator(), first);
    assert_eq!((in_file(&file), session.locators()), (vec![first, old_key], vec![first, old_key]));

    // A new code: the old one is gone from the file, and the recovery key stays.
    let (file, session) = store(session.replace_code(NEW).unwrap(), &session);
    let second = locator_of(Unlock::Code(NEW), &file);
    assert_eq!(session.locator(), second);
    assert_eq!((in_file(&file), session.locators()), (vec![old_key, second], vec![old_key, second]));

    let (change, new_key) = session.replace_recovery().unwrap();
    let (file, session) = store(change, &session);
    let new_key = locator_of(Unlock::Recovery(&new_key), &file);
    assert_eq!(session.locator(), new_key);
    assert_eq!(in_file(&file), [second, new_key]);

    // Someone else's code is none of the owner's.
    let (file, session) = store(session.add_member("nina", Role::Editor, VERA).unwrap(), &session);
    assert_eq!(session.locator(), new_key);
    assert_eq!(in_file(&file), [second, new_key, locator_of(Unlock::Code(VERA), &file)]);

    // New keys make another container, where the same code has another locator.
    let NewKeys { change, codes, .. } = session.new_keys().unwrap();
    let (other, session) = store(change, &session);
    assert_eq!(session.locator(), locator_of(Unlock::Code(&codes[0].1), &other));
    assert!(in_file(&other).iter().all(|locator| !in_file(&file).contains(locator)));
    assert_ne!(locator_of(Unlock::Code(CODE), &other), first);
}

#[test]
fn a_newer_file_may_not_have_the_credential_any_more() {
    let (mut prepared, _) = Session::create(Kind::Folio, CODE).unwrap();
    let old = prepared.save(&vector("image"), TIME).unwrap();
    let there = prepared.stored();
    let (mut here, _) = code(&old, CODE).unwrap();
    let used = here.locator();
    let (file, _) = store(there.replace_code(NEW).unwrap(), &there);
    // It goes on without a code, but the one that was used no longer fits.
    let next = here.take_over(&file, MAX).unwrap().0;
    assert_eq!(next.locator(), used);
    assert!(!next.locators().contains(&used));
    assert_eq!(here.take_members(&file, MAX), Ok(true));
    assert_eq!(here.locator(), used);
    assert_eq!(here.locators(), in_file(&file));
}
