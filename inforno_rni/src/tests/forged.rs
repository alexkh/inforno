//! Forgeries by people who have a code. A reader has the data key too, so
//! everything here is sealed correctly. Only the checks can refuse it.
use super::*;

struct Forger {
    file: Vec<u8>,
    alex: Session,
    boris: Session,
    vera: Session,
}

fn forger() -> Forger {
    let file = vector("many");
    let [alex, boris, vera] = [OWNER, BORIS, VERA].map(|c| code(&file, c).unwrap().0);
    Forger { file, alex, boris, vera }
}

/// A file with these records and contents, sealed with the real data key.
pub(super) fn build(by: &Session, records: &[Record], sealed: &[u8]) -> Vec<u8> {
    let mut plain = (records.len() as u16).to_le_bytes().to_vec();
    for record in records {
        plain.extend_from_slice(&record.0);
    }
    let saves = crypto::seal_with_nonce(
        &derive(&by.data_key, &by.start, &[b"RNI1/saves"]),
        &[b"RNI1/saves", &by.start.0, &hash(&[&by.access])],
        &plain,
    ).unwrap();
    let lengths = [
        &(by.access.len() as u32).to_le_bytes()[..], &(saves.len() as u32).to_le_bytes(),
        &(sealed.len() as u64).to_le_bytes(), &[0; 8],
    ].concat();
    [&by.start.0[..], &lengths, &by.access, &saves, sealed].concat()
}

pub(super) fn contents_of(file: &[u8]) -> &[u8] {
    let overview = inspect(file, file.len() as u64).unwrap();
    &file[START + overview.access + overview.saves..]
}

/// Change bytes of a record and sign it as `by`.
pub(super) fn alter(record: &Record, by: &Session, changes: &[(usize, &[u8])]) -> Record {
    let mut bytes = record.0;
    for (at, value) in changes {
        bytes[*at..at + value.len()].copy_from_slice(value);
    }
    let signature = sign(&by.secret, &by.start, &[b"RNI1/save", &by.start.0, &bytes[..192]]);
    bytes[192..].copy_from_slice(&signature);
    Record(bytes)
}

impl Forger {
    /// What Vera's program says if the newest record is changed like this.
    fn newest(&self, by: &Session, changes: &[(usize, &[u8])]) -> Result<()> {
        let mut records = self.alex.records.clone();
        let last = records.pop().unwrap();
        records.push(alter(&last, by, changes));
        reopen(&build(&self.vera, &records, contents_of(&self.file)), &self.vera).map(drop)
    }
}

#[test]
fn who_may_save() {
    let f = forger();
    let id = |s: &Session| s.me;
    let eva = f.alex.members[3].id;
    assert_eq!(f.newest(&f.boris, &[]), Ok(()));
    assert_eq!(f.newest(&f.alex, &[(24, &id(&f.alex))]), Ok(()));
    // A reader, in her own name and in another's.
    assert_eq!(f.newest(&f.vera, &[(24, &id(&f.vera))]), Err(Error::Author));
    assert_eq!(f.newest(&f.vera, &[]), Err(Error::Damaged));
    // An editor in the owner's name, someone unknown, and one who has left.
    assert_eq!(f.newest(&f.boris, &[(24, &id(&f.alex))]), Err(Error::Damaged));
    assert_eq!(f.newest(&f.boris, &[(24, &[9; 16])]), Err(Error::Author));
    assert_eq!(f.newest(&f.boris, &[(24, &eva)]), Err(Error::Author));
    // Whatever a clock says, the file opens.
    for time in [i64::MIN, 0, TIME, i64::MAX] {
        assert_eq!(f.newest(&f.boris, &[(40, &time.to_le_bytes())]), Ok(()));
    }
}

#[test]
fn what_a_record_claims() {
    let f = forger();
    for (at, bytes, expected) in [
        (0, &4u64.to_le_bytes()[..], Error::Damaged),
        (48, &1u32.to_le_bytes(), Error::Damaged),
        (48, &3u32.to_le_bytes(), Error::Damaged),
        (52, &[2], Error::Unsupported),
        (52, &[1], Error::Compression),
        (53, &[1], Error::Damaged),
        (56, &[0; 32], Error::Damaged),
        (88, &[0; 32], Error::Damaged),
        (120, &[0; 32], Error::Damaged),
        (152, &[0; 32], Error::Damaged),
        (184, &511u64.to_le_bytes(), Error::Compression),
        (184, &513u64.to_le_bytes(), Error::Compression),
        (184, &0u64.to_le_bytes(), Error::Compression),
        // Too much for the limit of the caller.
        (184, &u64::MAX.to_le_bytes(), Error::Size),
    ] {
        assert_eq!(f.newest(&f.boris, &[(at, bytes)]), Err(expected), "{at}: {bytes:?}");
    }
}

#[test]
fn records_cannot_be_dropped_or_swapped() {
    let f = forger();
    let records = &f.alex.records;
    let sealed = contents_of(&f.file);
    let open = |records: &[Record]| reopen(&build(&f.vera, records, sealed), &f.vera).map(drop);
    let pick = |order: &[usize]| order.iter().map(|n| records[*n].clone()).collect::<Vec<_>>();
    assert_eq!(open(records), Ok(()));
    assert_eq!(open(&pick(&[0, 2])), Err(Error::Damaged));
    assert_eq!(open(&pick(&[1, 0, 2])), Err(Error::Damaged));
    assert_eq!(open(&pick(&[0, 1, 2, 2])), Err(Error::Damaged));
    assert_eq!(open(&pick(&[0, 1])), Err(Error::Damaged));
    // Without the oldest, everything left still fits together.
    assert_eq!(open(&pick(&[1, 2])), Err(Error::Damaged));
    assert_eq!(open(&pick(&[2])), Err(Error::Damaged));
    // A list number never goes back, even in a chain that fits together.
    let chain = |numbers: [u32; 3]| {
        let mut chain: Vec<Record> = Vec::new();
        for (n, list_number) in numbers.iter().enumerate() {
            let previous = chain.last().map_or([0; 32], |r| hash(&[&r.0]));
            chain.push(alter(&records[n], &f.alex, &[
                (24, &f.alex.me), (48, &list_number.to_le_bytes()), (88, &previous)]));
        }
        open(&chain)
    };
    assert_eq!(chain([1, 1, 2]), Ok(()));
    assert_eq!(chain([2, 1, 2]), Err(Error::Damaged));
    // The count inside must be the real one.
    let mut plain = 2u16.to_le_bytes().to_vec();
    records.iter().for_each(|r| plain.extend_from_slice(&r.0));
    let by = &f.vera;
    let saves = crypto::seal_with_nonce(
        &derive(&by.data_key, &by.start, &[b"RNI1/saves"]), &[b"RNI1/saves", &by.start.0, &hash(&[&by.access])], &plain).unwrap();
    let mut file = f.file.clone();
    let at = START + by.access.len();
    file[at..at + saves.len()].copy_from_slice(&saves);
    assert_eq!(error(reopen(&file, by)), Error::Damaged);
}

#[test]
fn contents_belong_to_their_record() {
    let f = forger();
    let last = f.alex.records.last().unwrap();
    let key = &f.vera.data_key;
    // Vera has the key and the nonce, but can't sign new contents.
    let mut other = vector("image");
    other[511] = 1;
    let mut sealed = Vec::new();
    contents::seal_plain(key, &f.vera.start, &last.nonce(), &other, &mut sealed);
    assert_eq!(sealed.len(), contents_of(&f.file).len());
    assert_eq!(error(reopen(&build(&f.vera, &f.alex.records, &sealed), &f.vera)), Error::Damaged);
    // Boris can sign them, but they must be a database.
    let boris = |plain: &[u8]| {
        let mut sealed = Vec::new();
        contents::seal_plain(key, &f.vera.start, &last.nonce(), plain, &mut sealed);
        let mut records = f.alex.records.clone();
        let size = (plain.len() as u64).to_le_bytes();
        *records.last_mut().unwrap() = alter(last, &f.boris, &[(120, &hash(&[&sealed])), (184, &size)]);
        reopen(&build(&f.vera, &records, &sealed), &f.vera).map(drop)
    };
    assert_eq!(boris(&other), Ok(()));
    assert_eq!(boris(b"some other file"), Err(Error::Image));
}

#[test]
fn a_reader_gets_no_editors_key() {
    let start = start_of(&vector("one"));
    let holders = [Role::Owner, Role::Editor, Role::Reader].map(|role| {
        let secret = fresh_key().unwrap();
        let key = public_key(&secret, &start);
        let member = Member { id: fresh().unwrap(), role, joined: 1, left: None, name: String::new(), key };
        let slots = vec![seal_slot(Unlock::Recovery(&secret), &secret, &start).unwrap()];
        Holder { member, secret, slots }
    });
    let Sealed { block, data_key, .. } = seal_access(&start, 1, &holders, Vec::new()).unwrap();
    let access = Access::walk(&block).unwrap();
    let keys = [0, 1, 2].map(|n| {
        let (entry, Holder { member, secret, .. }) = (&access.entries[n], &holders[n]);
        let plain = unseal_with_nonce(
            &derive(secret, &start, &[b"RNI1/entry"]), &[b"RNI1/entry", &start.0, access.head, &entry[..16]], &entry[16..]).unwrap();
        assert_eq!(plain[..32], data_key[..]);
        assert_eq!(plain[96..], member.id);
        plain[32..64].to_vec()
    });
    assert_ne!(keys[0], [0; 32]);
    assert_eq!(keys[0], keys[1]);
    assert_eq!(keys[2], [0; 32]);
}

#[test]
fn only_the_owner_signs_the_list() {
    let f = forger();
    let access = Access::walk(&f.boris.access).unwrap();
    let start = &f.boris.start;
    let list_key = derive(&f.boris.data_key, start, &[b"RNI1/list"]);
    let mut members = f.alex.members.clone();
    // Seal this list with the genuine rest, signed by whoever tries it.
    let try_list = |members: &[Member], by: &Session| {
        let mut list = layout::write_list(members);
        list.extend(sign(&by.secret, start, &[b"RNI1/access", &start.0, &hash(&[access.signed]), &list]));
        let list = crypto::seal_with_nonce(&list_key, &[b"RNI1/list", &start.0, access.head], &list).unwrap();
        let block = [access.signed, &(list.len() as u32).to_le_bytes(), &list].concat();
        let fingerprint = hash(&[&block]);
        let forger = Session { access: block, ..code(&f.file, BORIS).unwrap().0 };
        // One save by Boris alone, so that no other signature fails first.
        let save = alter(f.alex.records.last().unwrap(), &f.boris, &[(56, &fingerprint), (88, &[0; 32])]);
        reopen(&build(&forger, &[save], contents_of(&f.file)), &f.vera).map(drop)
    };
    assert_eq!(try_list(&members, &f.alex), Ok(()));
    assert_eq!(try_list(&members, &f.boris), Err(Error::Damaged));
    members[2].role = Role::Editor;
    assert_eq!(try_list(&members, &f.boris), Err(Error::Damaged));
    // Even the owner can't give Vera or himself a key that isn't theirs.
    for n in [0, 2] {
        let mut wrong = f.alex.members.clone();
        wrong[n].key = wrong[1].key;
        assert_eq!(try_list(&wrong, &f.alex), Err(Error::Damaged));
    }
    // Boris as the owner of a list of his own. Vera trusts the key in her entry.
    (members[0].role, members[1].role) = (Role::Editor, Role::Owner);
    assert_eq!(try_list(&members, &f.boris), Err(Error::Damaged));
}

#[test]
fn impossible_member_lists() {
    let (session, _) = recovery(&vector("many"), &vector("many_recovery")).unwrap();
    let good = session.members;
    let read = |members: &[Member]| layout::read_list(&layout::write_list(members), 2, 3);
    assert_eq!(read(&good).unwrap(), good);
    let bad = |change: &dyn Fn(&mut Vec<Member>)| {
        let mut members = good.clone();
        change(&mut members);
        assert_eq!(read(&members), Err(Error::Damaged), "{members:?}");
    };
    bad(&|m| m[0].role = Role::Editor);
    bad(&|m| m[1].role = Role::Owner);
    bad(&|m| m[1].id = m[3].id);
    bad(&|m| m[1].joined = 0);
    bad(&|m| m[1].joined = 3);
    bad(&|m| m[3].left = Some(1));
    bad(&|m| m[3].left = Some(3));
    bad(&|m| m[3].left = None);
    bad(&|m| drop(m.remove(2)));
    bad(&|m| m[0].name = "alex".into());
    bad(&|m| m[1].name = "owner".into());
    bad(&|m| m[1].name = "vera".into());
    bad(&|m| m[3].name = "Eva".into());
    // A former member may have the nickname of an active one: it can be the
    // same person, before a new role or a new code.
    let mut twice = good.clone();
    twice[3].name = "boris".into();
    assert_eq!(read(&twice).unwrap(), twice);
    bad(&|m| for n in 0..1024u32 {
        let mut former = m[3].clone();
        former.id[..4].copy_from_slice(&n.to_le_bytes());
        m.push(former);
    });
    let bytes = layout::write_list(&good);
    let with = |at: usize, value: u8| {
        let mut bytes = bytes.clone();
        bytes[at] = value;
        layout::read_list(&bytes, 2, 3)
    };
    // Role, status, reserved bytes, and a name that isn't UTF-8.
    for (at, value) in [(18, 0), (18, 4), (19, 0), (19, 3), (20, 1), (21, 1), (64, 255)] {
        assert_eq!(with(at, value), Err(Error::Damaged), "{at}");
    }
    assert!(layout::read_list(&[&bytes[..], &[0]].concat(), 2, 3).is_err());
    for length in 0..bytes.len() {
        assert!(layout::read_list(&bytes[..length], 2, 3).is_err(), "{length}");
    }
}

#[test]
fn nicknames() {
    for good in ["a", "7", "boris", "boris_2", "work_laptop_3", "own_wer", &"x".repeat(60)] {
        assert!(layout::is_nickname(good), "{good}");
    }
    for bad in [
        "", "_", "_boris", "boris_", "boris__2", "Boris", "boris 2", "boris-2", "boris.", "борис", "bоris", "boris\n",
        &"x".repeat(61),
        // What could be taken for the owner
        "owner", "owner2", "co_owner", "own_er", "0wner", "own3r", "0vvn3r_1",
    ] {
        assert!(!layout::is_nickname(bad), "{bad}");
    }
}

#[test]
fn a_member_saves_only_while_a_member() {
    let mut member = vector_member(1);
    (member.joined, member.left) = (3, Some(5));
    assert_eq!([2, 3, 4, 5].map(|n| member.may_save(n)), [false, true, true, false]);
    member.left = None;
    assert!(member.may_save(5));
    member.role = Role::Reader;
    assert!(!member.may_save(3));
}

fn vector_member(n: usize) -> Member {
    recovery(&vector("many"), &vector("many_recovery")).unwrap().0.members.swap_remove(n)
}

#[test]
fn only_one_ordinary_frame() {
    let start = start_of(&vector("one"));
    let (key, nonce) = (Zeroizing::new([1; 32]), [2; 32]);
    let image = noise(200_000);
    let frame = zstd::bulk::compress(&image, 3).unwrap();
    let read = |packed: &[u8], size: usize| {
        let mut sealed = Vec::new();
        contents::seal_plain(&key, &start, &nonce, packed, &mut sealed);
        contents::read(&key, &start, &nonce, ZSTANDARD, size, &sealed)
    };
    assert!(read(&frame, image.len()).unwrap()[..] == image[..]);
    let small = zstd::bulk::compress(&image[..500], 3).unwrap();
    let skippable = [&[0x50, 0x2a, 0x4d, 0x18, 1, 0, 0, 0, 9][..], &small].concat();
    for (packed, size, why) in [
        (&frame[..], image.len() - 1, "longer than claimed"),
        (&frame, image.len() + 1, "shorter than claimed"),
        (&frame, 1 << 40, "a huge claim reserves nothing"),
        (&frame[..frame.len() - 1], image.len(), "cut off"),
        (&frame[..65536], image.len(), "cut off after a block"),
        (&[&frame[..], &[0]].concat(), image.len(), "a byte more"),
        (&[&frame[..], &frame].concat(), image.len(), "two frames"),
        (&[&frame[..], &frame].concat(), 2 * image.len(), "two frames, both claimed"),
        (&skippable, 500, "a frame to skip"),
        (&small[1..], 500, "no frame"),
    ] {
        assert_eq!(error(read(packed, size)), Error::Compression, "{why}");
    }
    // Two frames that meet exactly between two blocks.
    let first = (65500..65540).map(noise).find(|image| zstd::bulk::compress(image, 3).unwrap().len() == 65536).unwrap();
    let full = zstd::bulk::compress(&first, 3).unwrap();
    assert!(read(&full, first.len()).is_ok());
    assert_eq!(error(read(&[&full[..], &small].concat(), first.len() + 500)), Error::Compression);
    // The image is complete, but the frame has no end: its checksum is missing.
    let mut checked = zstd::bulk::Compressor::new(3).unwrap();
    checked.include_checksum(true).unwrap();
    let checked = checked.compress(&image).unwrap();
    assert!(read(&checked, image.len()).is_ok());
    assert_eq!(error(read(&checked[..checked.len() - 4], image.len())), Error::Compression);
    // A frame header with a dictionary ID, and one that asks for 16 MiB.
    let mut named = small.clone();
    named[4] |= 1;
    named.insert(5 + usize::from(small[4] & 0x20 == 0), 5);
    assert_eq!(error(read(&named, 500)), Error::Compression);
    let mut wide = zstd::bulk::Compressor::new(3).unwrap();
    wide.set_parameter(zstd::zstd_safe::CParameter::WindowLog(24)).unwrap();
    wide.set_parameter(zstd::zstd_safe::CParameter::ContentSizeFlag(false)).unwrap();
    let zeros = vec![0; 20 << 20];
    assert_eq!(error(read(&wide.compress(&zeros).unwrap(), zeros.len())), Error::Compression);
    wide.set_parameter(zstd::zstd_safe::CParameter::WindowLog(23)).unwrap();
    assert!(read(&wide.compress(&zeros).unwrap(), zeros.len()).unwrap()[..] == zeros[..]);
}

#[test]
fn sealed_blocks_keep_their_order() {
    let start = start_of(&vector("one"));
    let (key, nonce) = (Zeroizing::new([1; 32]), [2; 32]);
    let image = noise(3 * 65536);
    let mut sealed = Vec::new();
    contents::seal_plain(&key, &start, &nonce, &image, &mut sealed);
    let read = |sealed: &[u8], size: usize| contents::read(&key, &start, &nonce, NONE, size, sealed);
    assert!(read(&sealed, image.len()).is_ok());
    let blocks: Vec<_> = sealed.chunks(65552).collect();
    for order in [&[1, 0, 2][..], &[0, 2], &[0, 1], &[0], &[0, 1, 1, 2]] {
        let mixed: Vec<u8> = order.iter().flat_map(|n| blocks[*n].iter().copied()).collect();
        assert_eq!(error(read(&mixed, order.len() * 65536)), Error::Damaged, "{order:?}");
    }
}

#[test]
fn only_strict_keys_and_signatures() {
    let start = start_of(&vector("one"));
    let secret = Zeroizing::new([5; 32]);
    let key = public_key(&secret, &start);
    let signature = sign(&secret, &start, &[b"a", b"b"]);
    assert_eq!(verify(&key, &[b"ab"], &signature), Ok(()));
    assert_eq!(verify(&key, &[b"abc"], &signature), Err(Error::Damaged));
    // S + L is the same number modulo the order of the group.
    let order = [
        0xed, 0xd3, 0xf5, 0x5c, 0x1a, 0x63, 0x12, 0x58, 0xd6, 0x9c, 0xf7, 0xa2, 0xde, 0xf9, 0xde, 0x14,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x10,
    ];
    let mut second = signature;
    let mut carry = 0;
    for n in 0..32 {
        let sum = u16::from(second[32 + n]) + order[n] + carry;
        second[32 + n] = sum as u8;
        carry = sum >> 8;
    }
    assert_eq!(verify(&key, &[b"ab"], &second), Err(Error::Damaged));
    // Small order: with these, R = A and S = 0 fits many messages.
    for weak in [[0; 32], { let mut one = [0; 32]; one[0] = 1; one }] {
        let mut signature = [0; 64];
        signature[..32].copy_from_slice(&weak);
        for n in 0..16u8 {
            assert_eq!(verify(&weak, &[&[n]], &signature), Err(Error::Damaged));
        }
    }
    // y = p + 4 and p + 5 are points, but written in a second way. The
    // library alone would take them as keys.
    assert!(crypto::verifying_key(&key).is_ok());
    let mut refused = 0;
    for low in 0xed..=0xff {
        for high in [0x7f, 0xff] {
            let mut odd = [0xff; 32];
            (odd[0], odd[31]) = (low, high);
            refused += u32::from(ed25519_dalek::VerifyingKey::from_bytes(&odd).is_ok());
            assert!(crypto::verifying_key(&odd).is_err());
        }
    }
    assert_eq!(refused, 24);
}
