//! Several files of one container on one device: which of them is an older or a
//! separate version, section 6 of the format.
use super::{saving::{numbers, reopened, three}, *};

/// A device as the apps build it: a state for each place, and the newest saves.
#[derive(Default)]
struct Device {
    places: std::collections::BTreeMap<&'static str, Seen>,
    newest: Vec<Seen>,
}

impl Device {
    /// Open the file at `place`. It is remembered unless there is a remark.
    fn open(&mut self, place: &'static str, session: &Session) -> Option<Older> {
        let older = session.judge(self.places.get(place), &self.newest);
        if older.is_none() {
            self.remember(place, session, false);
        }
        older
    }

    fn remember(&mut self, place: &'static str, session: &Session, saved: bool) {
        self.places.insert(place, session.seen());
        self.newest = session.newest(&self.newest, saved);
    }

    /// Open, save once and remember that. Each time is a sitting of its own.
    fn edit(&mut self, place: &'static str, file: &[u8], member: &Session, time: i64) -> Vec<u8> {
        let mut session = reopened(file, member);
        assert_eq!(self.open(place, &session), None, "{place}");
        let file = session.save(&vector("image"), time).unwrap();
        self.remember(place, &session, true);
        file
    }
}

const fn lacks(time: i64) -> Option<Older> {
    Some(Older { lacks: time, old_list: false })
}

#[test]
fn copies_that_go_different_ways_raise_no_alarm() {
    let (file, [_, me, _]) = three();
    let mut device = Device::default();
    let a = device.edit("a", &file, &me, 1);
    // Copied by the OS, so the device doesn't know the place. Then both go on.
    let mut b = device.edit("b", &a, &me, 2);
    let mut a2 = device.edit("a", &a, &me, 3);
    for time in 4..8 {
        (b, a2) = (device.edit("b", &b, &me, time), device.edit("a", &a2, &me, time));
    }
    assert_eq!(device.newest.len(), 2, "one for each version");
    // Moved: an unknown place, but the newest save of one of them.
    assert_eq!(device.open("moved a", &reopened(&a2, &me)), None);
    assert_eq!(device.open("moved b", &reopened(&b, &me)), None);
    assert_eq!(device.newest.len(), 2);
}

#[test]
fn an_older_copy_at_an_unknown_place_gets_a_remark() {
    let (file, [_, me, _]) = three();
    let mut device = Device::default();
    let old = device.edit("a", &file, &me, 1);
    let copy = device.edit("a", &old, &me, 2);
    let session = reopened(&copy, &me);
    device.places.insert("copy", session.seen()); // "Save a copy" in the app
    let new = device.edit("a", &copy, &me, 3);
    let backup = reopened(&old, &me);
    assert_eq!(device.open("backup", &backup), lacks(3));
    assert_eq!(device.open("backup", &backup), lacks(3), "looking isn't agreeing");
    // The app's own copy is known. It stays an older version, and isn't among
    // the newest only because it was opened.
    assert_eq!(device.open("copy", &session), None);
    assert_eq!(device.newest, [reopened(&new, &me).seen()]);
    assert_eq!(device.open("backup of the copy", &session), lacks(3));
    // Continue from the backup, then save: now both are newest.
    device.remember("backup", &backup, false);
    assert_eq!(device.newest.len(), 1);
    let branch = device.edit("backup", &old, &me, 4);
    assert_eq!(device.newest.len(), 2);
    assert_eq!(device.open("elsewhere", &reopened(&branch, &me)), None);
    // The middle one is still older than either. The highest save number is
    // named, and the branch began further back.
    assert_eq!(device.open("again", &session), lacks(3));
}

#[test]
fn an_old_file_in_place_of_a_newer_one_is_noticed() {
    let (file, [_, me, _]) = three();
    let mut device = Device::default();
    let old = device.edit("a", &file, &me, 1);
    let b = device.edit("b", &old, &me, 2);
    let a = device.edit("a", &old, &me, 3);
    // Even one that is known, or the newest, somewhere else
    for (other, known) in [(&old, 3), (&b, 3)] {
        assert_eq!(device.open("a", &reopened(other, &me)), lacks(known));
    }
    assert_eq!(device.open("b", &reopened(&a, &me)), lacks(2));
    // Continue, and then the newer one comes back.
    device.remember("a", &reopened(&old, &me), false);
    let next = device.edit("a", &old, &me, 5);
    assert_eq!(device.open("a", &reopened(&a, &me)), lacks(5));
    assert_eq!(device.open("a", &reopened(&next, &me)), None);
}

#[test]
fn a_known_copy_with_an_older_list_stays_writable() {
    let (file, [alex, boris, vera]) = three();
    let mut device = Device::default();
    let old = device.edit("copy", &file, &alex, 1);
    let mut session = reopened(&old, &alex);
    assert_eq!(device.open("a", &session), None);
    let removed = session.saves()[0].clone();
    let mut change = session.remove_member(boris.me().id).unwrap();
    let new = change.save(&session, &vector("image"), 2).unwrap();
    session = change.stored();
    device.remember("a", &session, true);
    assert_eq!(session.saves()[0], removed);

    // The copy that the device knows goes on, for its members of that time.
    let copy = device.edit("copy", &old, &boris, 3);
    let older = Some(Older { lacks: 2, old_list: true });
    // Every other old one gets the remark about old codes.
    assert_eq!(device.open("backup", &reopened(&file, &alex)), older);
    assert_eq!(device.open("a", &reopened(&old, &alex)), older);
    // The newest of the copy is no surprise at another place.
    assert_eq!(device.open("moved", &reopened(&copy, &vera)), None);
    // An open session never goes on with any of them.
    assert_eq!(session.take_over(&copy, MAX).map(drop), Err(Error::OldList));
    // The newer list in place of the copy is a separate version, not an old one.
    assert_eq!(device.open("copy", &reopened(&new, &alex)), lacks(3));
}

#[test]
fn other_containers_have_nothing_to_compare() {
    let (file, [_, me, _]) = three();
    let mut device = Device::default();
    device.edit("a", &file, &me, 1);
    let (mut prepared, _) = Session::create(Kind::Folio, CODE).unwrap();
    prepared.save(&vector("image"), TIME).unwrap();
    let other = prepared.stored();
    assert_eq!(device.open("b", &other), None);
    // The apps keep the newest saves of each container apart. Here, one takes
    // the place of the other.
    assert_eq!(device.newest, [other.seen()]);
    // Another container at a known place is compared with its own newest, and
    // only with that.
    let older = reopened(&file, &me);
    let mut newer = reopened(&file, &me);
    newer.save(&vector("image"), 7).unwrap();
    let (other, newer) = (other.seen(), newer.seen());
    for (own, newest) in [(Some(&other), &[newer.clone()][..]), (None, &[other.clone(), newer.clone()])] {
        assert_eq!(older.judge(own, newest), lacks(7));
    }
    assert_eq!(older.judge(Some(&other), &[other.clone()]), None);
    assert_eq!(older.judge(None, &[]), None);
}

#[test]
fn a_lost_session_goes_back_to_its_own_save() {
    let (file, [_, me, _]) = three();
    let mut here = reopened(&file, &me);
    here.save(&vector("image"), 1).unwrap();
    let mine = here.save(&vector("image"), 2).unwrap();
    let seen = here.seen();
    let mut elsewhere = reopened(&mine, &me);
    let theirs = elsewhere.save(&vector("image"), 3).unwrap();
    // The keys are lost, and only the newer file can be opened.
    let mut again = reopened(&theirs, &me);
    again.back_to(&seen).unwrap();
    assert_eq!(numbers(&again), numbers(&here));
    let copy = again.save(&vector("image"), 4).unwrap();
    let copy = reopened(&copy, &me);
    assert_eq!(copy.compare(&elsewhere.seen()), Compared::Missing);
    assert_eq!(copy.compare(&seen), Compared::Fine);
    // Nobody saved: nothing changes.
    let mut same = reopened(&mine, &me);
    same.back_to(&seen).unwrap();
    assert_eq!(same.saves(), reopened(&mine, &me).saves());
    // A save that isn't in the file
    assert_eq!(reopened(&file, &me).back_to(&seen), Err(Error::Changed));
}

#[test]
fn a_shortened_list_must_still_have_its_beginning() {
    let (mut file, [_, me, _]) = three();
    let mut seen = None;
    for _ in 0..MAX_RECORDS {
        let mut session = reopened(&file, &me);
        file = session.save(&vector("image"), TIME).unwrap();
        seen = seen.or(Some(session.seen()));
    }
    let mut full = reopened(&file, &me);
    assert!(full.saves().len() == MAX_RECORDS && full.saves()[0].previous() != [0; 32]);
    let before = numbers(&full);
    assert_eq!(full.back_to(&seen.unwrap()), Err(Error::Changed));
    assert_eq!(numbers(&full), before);
    let last = full.seen();
    assert_eq!(full.back_to(&last), Ok(()));
}
