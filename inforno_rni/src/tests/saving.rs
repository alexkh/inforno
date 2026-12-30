//! Saving, the list of saves, and what a device remembers.
use super::{forged::{alter, build, contents_of}, *};

pub(super) fn reopened(file: &[u8], as_member: &Session) -> Session {
    reopen(file, as_member).unwrap().0
}

pub(super) fn numbers(session: &Session) -> Vec<u64> {
    session.saves().iter().map(Record::number).collect()
}

/// A new container, saved once. Its use of Argon2id isn't counted.
fn new_container() -> (Session, Vec<u8>) {
    let (mut prepared, _) = Session::create(Kind::Folio, "Alex", CODE).unwrap();
    let file = prepared.save(&vector("image"), TIME).unwrap();
    STRETCHED.set(0);
    (prepared.stored(), file)
}

/// Alex, Boris and Vera, each on a device of their own, and their file.
pub(super) fn three() -> (Vec<u8>, [Session; 3]) {
    let file = vector("many");
    let sessions = [ROOT, BORIS, VERA].map(|c| code(&file, c).unwrap().0);
    (file, sessions)
}

#[test]
fn one_record_per_sitting() {
    let (mut first, _) = new_container();
    for n in 0..5usize {
        let file = first.save(&noise(1000 * n), TIME + n as i64).unwrap();
        let (opened, image) = reopen(&file, &first).unwrap();
        assert!(image[..] == noise(1000 * n)[..]);
        assert_eq!(numbers(&opened), [n as u64 + 2]);
        assert_eq!(opened.saves(), first.saves());
    }
    let file = first.save(&vector("image"), TIME).unwrap();
    let mut second = reopened(&file, &first);
    second.save(&vector("image"), TIME).unwrap();
    let file = second.save(&vector("image"), TIME).unwrap();
    assert_eq!(numbers(&second), [7, 9]);
    // The first sitting goes on after it has read the newer file: a new record,
    // because the newest one isn't its own.
    let mut third = Session { id: first.id, ..reopened(&file, &first) };
    let file = third.save(&vector("image"), TIME).unwrap();
    assert_eq!(numbers(&reopened(&file, &first)), [7, 9, 10]);
    assert_eq!(STRETCHED.get(), 0);
    // Nor does it replace what someone else saved under its session ID.
    let (_, [_, boris, vera]) = three();
    let mut same = Session { id: boris.saves()[2].session(), ..code(&vector("many"), ROOT).unwrap().0 };
    assert_ne!(same.me, boris.me);
    let file = same.save(&vector("image"), TIME).unwrap();
    assert_eq!(numbers(&reopened(&file, &vera)), [3, 4, 9, 10]);
}

#[test]
fn everyone_who_may_save_can() {
    let (_, [mut alex, mut boris, mut vera]) = three();
    let image = noise(100_000);
    for session in [&mut alex, &mut boris] {
        let me = session.me;
        let file = session.save(&image, TIME).unwrap();
        for reader in [&*session, &vera] {
            let (opened, plain) = reopen(&file, reader).unwrap();
            assert!(plain[..] == image[..]);
            assert_eq!(numbers(&opened), [3, 4, 9, 10]);
            assert_eq!(opened.saves()[3].author(), me);
        }
    }
    let before = vera.records.clone();
    assert_eq!(error(vera.save(&image, TIME)), Error::ReadOnly);
    assert_eq!(vera.records, before);
}

#[test]
fn a_failed_save_changes_nothing() {
    let (mut session, _) = new_container();
    let before = session.records.clone();
    assert_eq!(error(session.save(b"not a database", TIME)), Error::Image);
    assert_eq!(session.records, before);
    // A save that never reached the disk leaves only a gap in the numbers.
    let mut later = reopened(&session.save(&vector("image"), TIME).unwrap(), &session);
    later.save(&noise(50), TIME).unwrap();
    let file = later.save(&noise(60), TIME).unwrap();
    assert_eq!(numbers(&reopened(&file, &session)), [2, 4]);
    // Someone wrote the highest number there is.
    let last = alter(session.saves().last().unwrap(), &session, &[(0, &u64::MAX.to_le_bytes())]);
    session.records = vec![last.clone()];
    assert_eq!(error(session.save(&vector("image"), TIME)), Error::Size);
    assert_eq!(session.records, [last]);
}

#[test]
fn the_oldest_of_512_sittings_is_dropped() {
    let (mut session, file) = new_container();
    let image = vector("image");
    let long_ago = session.seen();
    let mut file_of_511 = file;
    let mut middle = None;
    for n in 2..=520u64 {
        // Another sitting, without opening the file again.
        session.id = fresh().unwrap();
        let file = session.save(&image, TIME).unwrap();
        assert_eq!(session.saves().len() as u64, n.min(512));
        assert_eq!(session.saves()[0].number(), n.saturating_sub(511).max(1));
        match n {
            300 => middle = Some(session.seen()),
            511 => file_of_511 = file,
            512 | 513 | 520 => {
                let opened = reopened(&file, &session);
                assert_eq!(opened.saves(), session.saves());
                assert_eq!(opened.compare(middle.as_ref().unwrap()), Compared::Fine);
                // The first save is forgotten in time, and that is no alarm.
                assert_eq!(opened.compare(&long_ago), Compared::Fine);
                // Autosave in a full list.
                let mut again = Session { id: session.id, ..reopened(&file, &session) };
                let file = again.save(&image, TIME).unwrap();
                assert_eq!(numbers(&reopened(&file, &session))[..511], numbers(&session)[..511]);
            }
            _ => {}
        }
    }
    // Forgotten is only what is older than the whole list. A save from the
    // time in between is on another branch.
    let unknown = |number: u64| {
        let save = alter(&session.saves()[100], &session, &[(0, &number.to_le_bytes()), (8, &[7; 16])]);
        session.compare(&Seen::from_bytes(&[&session.seen().to_bytes()[..53], &save.0].concat()).unwrap())
    };
    assert_eq!([unknown(8), unknown(9), unknown(200)], [Compared::Fine, Compared::Missing, Compared::Missing]);
    // With fewer than 512, a list without its beginning is refused.
    let sealed = contents_of(&file_of_511);
    let whole = reopened(&file_of_511, &session);
    for cut in [1, 2, 510] {
        assert_eq!(error(reopen(&build(&whole, &whole.records[cut..], sealed), &session)), Error::Damaged, "{cut}");
    }
    let file = session.save(&image, TIME).unwrap();
    assert!(reopen(&build(&session, &session.records, contents_of(&file)), &session).is_ok());
    assert_eq!(error(reopen(&build(&session, &session.records[1..], contents_of(&file)), &session)), Error::Damaged);
}

#[test]
fn a_device_notices_an_older_file_and_a_branch() {
    let (old, [alex, boris, vera]) = three();
    let image = vector("image");
    let [mut alex, mut boris] = [alex, boris];
    let start = vera.seen();
    assert_eq!(vera.compare(&start), Compared::Fine);
    // Boris saves, and Vera sees it. Then someone puts back the old file.
    let from_boris = boris.save(&image, TIME).unwrap();
    let newer = reopened(&from_boris, &vera);
    assert_eq!(newer.compare(&start), Compared::Fine);
    assert_eq!(reopened(&old, &vera).compare(&newer.seen()), Compared::Missing);
    // Alex saved at the same time as Boris, so each lacks the other's save.
    let from_alex = alex.save(&image, TIME).unwrap();
    let other = reopened(&from_alex, &vera);
    assert_eq!(other.compare(&start), Compared::Fine);
    assert_eq!(other.compare(&newer.seen()), Compared::Missing);
    assert_eq!(newer.compare(&other.seen()), Compared::Missing);
    // Alex goes on from his own version. His device is content after that,
    // and hers still misses what Boris wrote.
    let mut goes_on = reopened(&from_alex, &alex);
    let file = goes_on.save(&image, TIME).unwrap();
    assert_eq!(reopened(&file, &alex).compare(&alex.seen()), Compared::Fine);
    assert_eq!(reopened(&file, &vera).compare(&newer.seen()), Compared::Missing);
}

#[test]
fn autosave_is_no_missing_version() {
    let (_, [mut alex, mut boris, vera]) = three();
    let image = vector("image");
    let seen = reopened(&boris.save(&image, TIME).unwrap(), &vera).seen();
    let file = boris.save(&image, TIME).unwrap();
    let opened = reopened(&file, &vera);
    assert!(!opened.saves().contains(seen.save()));
    assert_eq!(opened.compare(&seen), Compared::Fine);
    // Also when Alex has saved after that.
    let mut later = reopened(&file, &alex);
    let file = later.save(&image, TIME).unwrap();
    assert_eq!(reopened(&file, &vera).compare(&seen), Compared::Fine);
    // The numbers of this list begin at 3, but it is complete, so nothing in it
    // was forgotten.
    let stranger = alter(seen.save(), &boris, &[(0, &1u64.to_le_bytes()), (8, &[7; 16])]);
    let stranger = Seen::from_bytes(&[&seen.to_bytes()[..53], &stranger.0].concat()).unwrap();
    assert_eq!(opened.compare(&stranger), Compared::Missing);
    // The earlier of the two is an older version, though.
    let newest = opened.seen();
    let mut before = opened.records.clone();
    *before.last_mut().unwrap() = seen.save().clone();
    assert_eq!(Session { records: before, ..reopened(&file, &vera) }.compare(&newest), Compared::Missing);

    // Boris can't replace what Alex saved by claiming to be the same sitting.
    let from_alex = alex.save(&image, TIME).unwrap();
    let seen = reopened(&from_alex, &vera).seen();
    let last = seen.save();
    let number = (last.number() + 1).to_le_bytes();
    let claim = |changes: &[(usize, &[u8])], by: &Session| {
        let mut records = alex.records.clone();
        *records.last_mut().unwrap() = alter(last, by, changes);
        reopened(&build(&vera, &records, contents_of(&from_alex)), &vera).compare(&seen)
    };
    assert_eq!(claim(&[(0, &number)], &alex), Compared::Fine);
    assert_eq!(claim(&[(0, &number), (24, &boris.me)], &boris), Compared::Missing);
    // Another sitting, or other contents under the same number.
    assert_eq!(claim(&[(0, &number), (8, &[7; 16])], &alex), Compared::Missing);
    assert_eq!(claim(&[(40, &[7])], &alex), Compared::Missing);
}

#[test]
fn a_replaced_save_must_follow_the_same_one() {
    let (file, [alex, boris, vera]) = three();
    let seen = vera.seen();
    // The same sitting of Boris, but after another save of Alex than before.
    let second = alter(&alex.records[1], &alex, &[(40, &[1])]);
    let third = alter(&alex.records[2], &boris, &[(0, &10u64.to_le_bytes()), (88, &hash(&[&second.0]))]);
    let records = [alex.records[0].clone(), second, third];
    assert_eq!(reopened(&build(&vera, &records, contents_of(&file)), &vera).compare(&seen), Compared::Missing);
}

#[test]
fn a_device_compares_what_root_signed() {
    let (file, [_, boris, vera]) = three();
    let seen = vera.seen();
    // Boris can seal the same list again. Its bytes differ, and it's the same list.
    let access = Access::walk(&boris.access).unwrap();
    let aad: [&[u8]; 3] = [b"RNI1/list", &boris.start.0, access.head];
    let key = derive(&boris.data_key, &boris.start, &[b"RNI1/list"]);
    let list = unseal_with_nonce(&key, &aad, access.list).unwrap();
    let list = crypto::seal_with_nonce(&key, &aad, &list).unwrap();
    let block = [access.signed, &(list.len() as u32).to_le_bytes(), &list].concat();
    assert_ne!(block, boris.access);
    let mut resealed = Session { access: block, ..code(&file, BORIS).unwrap().0 };
    let file = resealed.save(&vector("image"), TIME).unwrap();
    assert_eq!(reopened(&file, &vera).compare(&seen), Compared::Fine);
    // An older list, a newer one, and another one with the same number.
    let with = |list_number: u32, change: u8| {
        let mut bytes = seen.to_bytes();
        bytes[17..21].copy_from_slice(&list_number.to_le_bytes());
        bytes[21] ^= change;
        vera.compare(&Seen::from_bytes(&bytes).unwrap())
    };
    assert_eq!(with(2, 0), Compared::Fine);
    assert_eq!(with(2, 1), Compared::OldList);
    assert_eq!(with(3, 0), Compared::OldList);
    assert_eq!(with(3, 1), Compared::OldList);
    assert_eq!(with(1, 1), Compared::Fine);
}

#[test]
fn what_a_device_stores() {
    let (_, [alex, ..]) = three();
    let seen = alex.seen();
    let bytes = seen.to_bytes();
    assert_eq!(bytes.len(), 309);
    assert_eq!(Seen::from_bytes(&bytes).unwrap(), seen);
    assert_eq!(seen.container_id(), alex.container_id());
    assert_eq!(seen.save(), &alex.saves()[2]);
    for secret in [&alex.data_key, &alex.secret] {
        assert!(!bytes.windows(32).any(|part| part == &secret[..]));
    }
    for bad in [&bytes[..308], &[], &[&bytes[..], &[0]].concat(), &[&[2], &bytes[1..]].concat()] {
        assert_eq!(Seen::from_bytes(bad), Err(Error::Unsupported));
    }
    let (other, _) = new_container();
    assert_eq!(other.compare(&seen), Compared::Other);
}
