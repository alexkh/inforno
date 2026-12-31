//! Changing members, new keys, and taking over a newer file.
use super::{
    forged::{alter, build, contents_of},
    saving::{numbers, reopened, three},
    *,
};
use crate::layout::{MAX_ACCESS, MAX_SLOTS};

const NEW: &str = "NNNNNNNNNNNNNN";

/// Store the change that `session` made.
fn store(mut change: Change, session: &Session) -> (Vec<u8>, Session) {
    let file = change.save(session, &vector("image"), TIME).unwrap();
    (file, change.stored())
}

fn id(session: &Session, name: &str) -> [u8; 16] {
    session.members.iter().find(|m| m.name == name && m.left.is_none()).unwrap().id
}

/// Name, role, joined, left.
fn list(session: &Session) -> Vec<(&str, Role, u32, Option<u32>)> {
    session.members.iter().map(|m| (m.name.as_str(), m.role, m.joined, m.left)).collect()
}

/// The slots of a session's file with this session's tag.
fn slots(of: &Session, whose: &Session) -> Vec<Vec<u8>> {
    let tag = member_tag(&whose.secret, &whose.start);
    Access::walk(&of.access).unwrap().slots.iter().filter(|s| s.tag() == tag).map(|s| s.0.to_vec()).collect()
}

/// Whether the saves block of a file opens with the data key of a session.
fn data_key_fits(file: &[u8], session: &Session) -> bool {
    let overview = inspect(file, file.len() as u64).unwrap();
    let (access, rest) = file[START..].split_at(overview.access);
    let aad: [&[u8]; 3] = [b"RNI1/saves", &session.start.0, &hash(&[access])];
    unseal_with_nonce(&derive(&session.data_key, &session.start, &[b"RNI1/saves"]), &aad, &rest[..overview.saves]).is_ok()
}

/// The editors' key that a member finds in their entry.
fn editors_key(session: &Session) -> Vec<u8> {
    let access = Access::walk(&session.access).unwrap();
    let tag = member_tag(&session.secret, &session.start);
    let entry = access.entries.iter().find(|entry| entry[..16] == tag).unwrap();
    let key = derive(&session.secret, &session.start, &[b"RNI1/entry"]);
    unseal_with_nonce(&key, &[b"RNI1/entry", &session.start.0, access.head, &tag], &entry[16..]).unwrap()[32..64].to_vec()
}

#[test]
fn add_an_editor_and_a_reader() {
    let (old, [alex, boris, vera]) = three();
    STRETCHED.set(0);
    let change = alex.add_member("nina", Role::Editor, NEW).unwrap();
    assert_eq!(STRETCHED.take(), 1);
    let nina_id = change.members()[3].id;
    let (file, owner) = store(change, &alex);
    // Only the result has the new code.
    assert_eq!(error(code(&old, NEW)), Error::Locked);
    let (mut nina, image) = code(&file, NEW).unwrap();
    assert_eq!(*image, vector("image"));
    assert_eq!((nina.me, nina.me().name.as_str(), nina.list_number()), (nina_id, "nina", 3));
    assert_eq!(list(&nina), [
        ("owner", Role::Owner, 1, None),
        ("boris", Role::Editor, 1, None),
        ("vera", Role::Reader, 2, None),
        ("nina", Role::Editor, 3, None),
        ("eva", Role::Editor, 1, Some(2)),
    ]);
    // What the file says is what the session has.
    let opened = reopened(&file, &alex);
    assert_eq!((opened.members(), opened.list, opened.list_number), (owner.members(), owner.list, 3));
    assert_eq!(opened.saves(), owner.saves());
    // Nobody else's slots have changed, also not one of an unknown kind.
    for (member, how_many) in [(&alex, 2), (&boris, 2), (&vera, 1)] {
        assert_eq!(slots(&owner, member).len(), how_many);
        assert_eq!(slots(&owner, member), slots(&alex, member));
        assert!(reopen(&file, member).is_ok());
    }
    for old_code in [OWNER, BORIS, VERA] {
        assert!(code(&file, old_code).is_ok());
    }
    // New keys for the new version.
    assert!(data_key_fits(&old, &alex) && data_key_fits(&file, &owner));
    assert!(!data_key_fits(&file, &alex));
    assert_ne!(editors_key(&owner), editors_key(&alex));
    assert_eq!(editors_key(&nina), editors_key(&owner));
    let from_nina = nina.save(&noise(500), TIME).unwrap();
    assert_eq!(reopened(&from_nina, &vera).saves().last().unwrap().author(), nina_id);

    let (file, owner) = store(owner.add_member("oleg", Role::Reader, "PPPPPPPPPPPPPP").unwrap(), &owner);
    let mut oleg = code(&file, "PPPPPPPPPPPPPP").unwrap().0;
    assert_eq!((oleg.me().role, oleg.me().joined, owner.list_number()), (Role::Reader, 4, 4));
    assert_eq!(editors_key(&oleg), [0; 32]);
    assert_eq!(error(oleg.save(&vector("image"), TIME)), Error::ReadOnly);
}

#[test]
fn remove_an_editor_and_a_reader() {
    let (_, [alex, boris, vera]) = three();
    STRETCHED.set(0);
    let (file, owner) = store(alex.remove_member(boris.me).unwrap(), &alex);
    assert_eq!(error(reopen(&file, &boris)), Error::Locked);
    assert_eq!(STRETCHED.get(), 0);
    assert_eq!(error(code(&file, BORIS)), Error::Locked);
    assert!(!data_key_fits(&file, &boris));
    // Both his slots are gone, also the one of an unknown kind.
    assert_eq!(slots(&owner, &boris), [[0; 0]; 0]);
    assert_eq!(Access::walk(&owner.access).unwrap().slots.len(), 3);
    // He saved, so the list keeps him to check that. The others notice nothing.
    let expected = [
        ("owner", Role::Owner, 1, None),
        ("vera", Role::Reader, 2, None),
        ("boris", Role::Editor, 1, Some(3)),
        ("eva", Role::Editor, 1, Some(2)),
    ];
    for name in [OWNER, VERA] {
        assert_eq!(list(&code(&file, name).unwrap().0), expected);
    }
    // Vera never saved, so nothing in the list remembers her.
    let (file, owner) = store(owner.remove_member(vera.me).unwrap(), &owner);
    assert_eq!(error(code(&file, VERA)), Error::Locked);
    assert_eq!(list(&reopened(&file, &alex)), [expected[0], expected[2], expected[3]]);
    // Nobody can remove them a second time.
    for gone in [boris.me, vera.me] {
        assert_eq!(error(owner.remove_member(gone)), Error::Member);
    }
    // Alone again, he goes on as before.
    let mut owner = owner;
    let file = owner.save(&vector("image"), TIME).unwrap();
    assert!(reopen(&file, &alex).is_ok());
}

#[test]
fn former_members_leave_the_list_with_their_last_save() {
    let (_, [alex, boris, _]) = three();
    // Only the newest two saves are left, by Alex and Boris. A list that
    // begins later than the first save needs 512, so the first is changed.
    let first = alter(&alex.records[1], &alex, &[(88, &[0; 32])]);
    let second = alter(&alex.records[2], &boris, &[(88, &hash(&[&first.0]))]);
    let session = Session { records: vec![first, second], ..code(&vector("many"), OWNER).unwrap().0 };
    assert_eq!(session.members.len(), 4);
    let (file, owner) = store(session.remove_member(boris.me).unwrap(), &session);
    assert_eq!(list(&reopened(&file, &alex)), [
        ("owner", Role::Owner, 1, None),
        ("vera", Role::Reader, 2, None),
        ("boris", Role::Editor, 1, Some(3)),
    ]);
    assert_eq!(owner.records.len(), 3);
}

#[test]
fn change_a_role_and_back() {
    let (_, [alex, boris, vera]) = three();
    STRETCHED.set(0);
    let (file, owner) = store(alex.set_role(boris.me, Role::Reader).unwrap(), &alex);
    assert_eq!(STRETCHED.get(), 0);
    let mut reader = code(&file, BORIS).unwrap().0;
    // The same person twice: the old entry checks his earlier save.
    assert_ne!(reader.me, boris.me);
    assert_eq!(list(&reader), [
        ("owner", Role::Owner, 1, None),
        ("boris", Role::Reader, 3, None),
        ("vera", Role::Reader, 2, None),
        ("boris", Role::Editor, 1, Some(3)),
        ("eva", Role::Editor, 1, Some(2)),
    ]);
    assert_eq!(slots(&owner, &boris), slots(&alex, &boris));
    assert_eq!(editors_key(&reader), [0; 32]);
    assert_eq!(error(reader.save(&vector("image"), TIME)), Error::ReadOnly);
    // His old signature key is the same, but it's of no use to him now: not
    // under his old ID, and not with the old list number either.
    let last = owner.records.last().unwrap();
    for (author, list_number, expected) in [
        (boris.me, 3u32, Error::Author),
        (boris.me, 2, Error::Damaged),
        (reader.me, 3, Error::Author),
    ] {
        let mut records = owner.records.clone();
        *records.last_mut().unwrap() = alter(last, &boris, &[(24, &author), (48, &list_number.to_le_bytes())]);
        assert_eq!(error(reopen(&build(&reader, &records, contents_of(&file)), &vera)), expected);
    }

    // And back. As a reader he never saved, so that entry disappears.
    let (file, owner) = store(owner.set_role(reader.me, Role::Editor).unwrap(), &owner);
    let mut editor = code(&file, BORIS).unwrap().0;
    assert_eq!(list(&editor)[1], ("boris", Role::Editor, 4, None));
    assert_eq!(editor.members.len(), 5);
    assert_ne!(editors_key(&editor), [0; 32]);
    let file = editor.save(&vector("image"), TIME).unwrap();
    assert_eq!(numbers(&reopened(&file, &vera)), [3, 4, 9, 11, 12]);
    // A reader becomes an editor.
    let (file, _) = store(owner.set_role(vera.me, Role::Editor).unwrap(), &owner);
    let mut vera = code(&file, VERA).unwrap().0;
    assert!(vera.save(&vector("image"), TIME).is_ok());
}

#[test]
fn change_a_name() {
    let (_, [alex, boris, vera]) = three();
    let (file, owner) = store(alex.rename_member(boris.me, "bob").unwrap(), &alex);
    let (file, owner) = {
        assert_eq!(list(&reopened(&file, &boris))[1], ("bob", Role::Editor, 1, None));
        store(owner.rename_member(vera.me, "vera_2").unwrap(), &owner)
    };
    let opened = reopened(&file, &vera);
    // The same people as before, with the same IDs.
    assert_eq!(opened.members().iter().map(|m| m.id).collect::<Vec<_>>(), alex.members().iter().map(|m| m.id).collect::<Vec<_>>());
    assert_eq!((opened.me().name.as_str(), opened.list_number()), ("vera_2", 4));
    assert_eq!(slots(&owner, &alex), slots(&alex, &alex));
}

#[test]
fn give_a_member_a_new_code() {
    let (_, [alex, boris, vera]) = three();
    let (file, owner) = store(alex.renew_member(boris.me, NEW).unwrap(), &alex);
    // Neither the old code, nor the secret from an old copy.
    assert_eq!(error(code(&file, BORIS)), Error::Locked);
    assert_eq!(error(reopen(&file, &boris)), Error::Locked);
    assert_eq!(slots(&owner, &boris), [[0; 0]; 0]);
    let mut renewed = code(&file, NEW).unwrap().0;
    assert_ne!((renewed.me, &renewed.secret), (boris.me, &boris.secret));
    assert_ne!(renewed.me().key, boris.me().key);
    assert_eq!(list(&renewed), [
        ("owner", Role::Owner, 1, None),
        ("boris", Role::Editor, 3, None),
        ("vera", Role::Reader, 2, None),
        ("boris", Role::Editor, 1, Some(3)),
        ("eva", Role::Editor, 1, Some(2)),
    ]);
    let file = renewed.save(&vector("image"), TIME).unwrap();
    assert!(code(&file, VERA).is_ok());
    // A reader stays a reader.
    let (file, _) = store(owner.renew_member(vera.me, "WWWWWWWWWWWWWW").unwrap(), &owner);
    assert_eq!(code(&file, "WWWWWWWWWWWWWW").unwrap().0.me().role, Role::Reader);
}

#[test]
fn the_owner_replaces_one_credential() {
    let (_, [alex, boris, vera]) = three();
    let old_recovery = vector("many_recovery");
    let forgotten = recovery(&vector("many"), &old_recovery).unwrap().0;
    let (file, owner) = store(forgotten.replace_code(NEW).unwrap(), &forgotten);
    assert_eq!(error(code(&file, OWNER)), Error::Locked);
    assert_eq!(code(&file, NEW).unwrap().0.me, alex.me);
    assert!(recovery(&file, &old_recovery).is_ok());
    let kinds = |session: &Session| slots(session, &alex).iter().map(|slot| slot[0]).collect::<Vec<_>>();
    assert_eq!(kinds(&owner), [2, 1]);
    // Only the slot. Same person, same list.
    assert_eq!(owner.members(), alex.members());
    for member in [&boris, &vera] {
        assert_eq!(slots(&owner, member), slots(&alex, member));
    }

    STRETCHED.set(0);
    let (change, new_recovery) = owner.replace_recovery().unwrap();
    let (file, owner) = store(change, &owner);
    assert_eq!(error(recovery(&file, &old_recovery)), Error::Locked);
    assert_eq!(recovery(&file, &*new_recovery).unwrap().0.me, alex.me);
    assert_eq!(STRETCHED.get(), 0);
    assert!(code(&file, NEW).is_ok());
    assert_eq!(kinds(&owner), [1, 2]);
    // Known limit, section 5.4: the secret from an old copy still fits. That
    // is why someone who may have seen the code makes new keys necessary.
    assert!(reopen(&file, &alex).is_ok());
}

#[test]
fn new_keys_for_everyone() {
    let (old, [alex, boris, vera]) = three();
    let mut alex = alex;
    let NewKeys { change, recovery: key, codes } = alex.new_keys().unwrap();
    // Autosave goes on while the codes are on the screen.
    alex.save(&vector("image"), TIME).unwrap();
    let (file, owner) = store(change, &alex);
    assert_eq!(inspect(&file, file.len() as u64).unwrap().kind, Kind::Collection);
    for part in [8..24, 24..40] {
        assert_ne!(file[part.clone()], old[part]);
    }
    let people: Vec<_> = codes.iter().map(|(m, _)| (m.name.as_str(), m.role)).collect();
    assert_eq!(people, [("owner", Role::Owner), ("boris", Role::Editor), ("vera", Role::Reader)]);
    for (n, (member, code_)) in codes.iter().enumerate() {
        let opened = code(&file, code_).unwrap().0;
        assert_eq!((opened.me(), &opened.members), (member, &owner.members));
        assert_eq!((opened.list_number(), numbers(&opened)), (1, vec![1]));
        assert_eq!((member.joined, member.left, opened.members.len()), (1, None, 3));
        // Only the owner has a recovery key.
        let kinds: Vec<_> = slots(&owner, &opened).iter().map(|slot| slot[0]).collect();
        assert_eq!(kinds, if n == 0 { vec![1, 2] } else { vec![1] });
        // Nobody can be recognized by an ID, a key or a secret.
        for before in [&alex, &boris, &vera] {
            assert!(before.members.iter().all(|m| m.id != member.id && m.key != member.key));
            assert_ne!(opened.secret, before.secret);
        }
        assert_eq!(codes.iter().filter(|(_, other)| other == code_).count(), 1, "{n}");
    }
    assert_eq!(recovery(&file, &*key).unwrap().0.me, codes[0].0.id);
    // Whoever has something from the old container gets nothing.
    for old_code in [OWNER, BORIS, VERA] {
        assert_eq!(error(code(&file, old_code)), Error::Locked);
        assert!(code(&old, old_code).is_ok());
    }
    assert_eq!(error(recovery(&file, &vector("many_recovery"))), Error::Locked);
    for session in [&alex, &boris, &vera] {
        assert_eq!(error(reopen(&file, session)), Error::Locked);
        assert_eq!(error(session.take_over(&file, MAX)), Error::Other);
        assert_eq!(owner.compare(&session.seen()), Compared::Other);
    }
    // The change is made for one list. Another one needs other codes.
    let NewKeys { mut change, .. } = alex.new_keys().unwrap();
    let (_, later) = store(alex.remove_member(vera.me).unwrap(), &alex);
    assert_eq!(error(change.save(&later, &vector("image"), TIME)), Error::Changed);
}

#[test]
fn only_the_owner_changes_members() {
    let (_, [alex, boris, vera]) = three();
    for session in [&boris, &vera] {
        STRETCHED.set(0);
        for result in [
            session.add_member("oleg", Role::Reader, NEW),
            session.remove_member(vera.me),
            session.set_role(vera.me, Role::Editor),
            session.rename_member(session.me, "oleg"),
            session.renew_member(session.me, NEW),
            session.replace_code(NEW),
            session.replace_recovery().map(|(change, _)| change),
            session.new_keys().map(|new| new.change),
        ] {
            assert_eq!(error(result), Error::NotOwner);
        }
        assert_eq!(STRETCHED.get(), 0);
    }
    // Nor can an editor who says that he is the owner.
    let mut liar = code(&vector("many"), BORIS).unwrap().0;
    liar.members.iter_mut().find(|m| m.id == boris.me).unwrap().role = Role::Owner;
    assert_eq!(error(liar.remove_member(alex.me)), Error::Damaged);
}

#[test]
fn what_the_owner_cannot_do() {
    let (_, [alex, boris, vera]) = three();
    let eva = alex.members[3].id;
    for who in [alex.me, eva, [9; 16]] {
        assert_eq!(error(alex.remove_member(who)), Error::Member);
        assert_eq!(error(alex.set_role(who, Role::Reader)), Error::Member);
        assert_eq!(error(alex.renew_member(who, NEW)), Error::Member);
    }
    for who in [alex.me, eva, [9; 16]] {
        assert_eq!(error(alex.rename_member(who, "oleg")), Error::Member);
    }
    // There is one owner, and a change changes something.
    assert_eq!(error(alex.set_role(boris.me, Role::Owner)), Error::Member);
    assert_eq!(error(alex.set_role(boris.me, Role::Editor)), Error::Member);
    assert_eq!(error(alex.add_member("oleg", Role::Owner, NEW)), Error::Member);
    // Taken, or not a nickname. The other rules are in `nicknames`.
    for name in ["vera", "Oleg", "owner", ""] {
        assert_eq!(error(alex.add_member(name, Role::Reader, NEW)), Error::Name);
        assert_eq!(error(alex.rename_member(vera.me, name)), Error::Name);
    }
    // A code that already opens the container, anyone's, and no code at all.
    for used in [OWNER, BORIS, VERA, "nnnnnnnnnnnnnn", ""] {
        assert_eq!(error(alex.add_member("oleg", Role::Reader, used)), Error::Credential);
        assert_eq!(error(alex.renew_member(boris.me, used)), Error::Credential);
        assert_eq!(error(alex.replace_code(used)), Error::Credential);
    }
}

/// A container with these holders after the owner, whose slots are only filler.
fn crowd(owner_slots: Vec<Vec<u8>>, others: u32, list_number: u32) -> Session {
    let start = Start::new(Kind::Folio, [1; 16], [2; 16]);
    let holder = |n: u32| {
        let secret = fresh_key().unwrap();
        let slots = if n == 0 { &owner_slots[..] } else { &[vec![0; 24]] };
        let slots = slots.iter().map(|slot| {
            let mut slot = slot.clone();
            let length = (slot.len() as u32).to_le_bytes();
            slot[0] = 77;
            slot[4..8].copy_from_slice(&length);
            slot[8..24].copy_from_slice(&member_tag(&secret, &start));
            slot
        }).collect();
        let role = if n == 0 { Role::Owner } else { Role::Reader };
        let name = if n == 0 { "owner".into() } else { format!("member_{n}") };
        Holder::new(&name, role, 1, secret, slots, &start).unwrap()
    };
    let holders: Vec<_> = (0..=others).map(holder).collect();
    let mut session = Session::begin(start, list_number, &holders, Vec::new(), [0; 32]).unwrap();
    let file = session.save(&vector("image"), TIME).unwrap();
    assert_eq!(reopened(&file, &session).members, session.members);
    session
}

#[test]
fn limits_of_the_list() {
    // The 64th member fits, the 65th doesn't.
    let session = crowd(vec![vec![0; 24]], 62, 1);
    let (file, full) = store(session.add_member("oleg", Role::Reader, NEW).unwrap(), &session);
    assert_eq!(code(&file, NEW).unwrap().0.members.len(), 64);
    STRETCHED.set(0);
    assert_eq!(error(full.add_member("olga", Role::Reader, VERA)), Error::Full);
    assert_eq!(STRETCHED.get(), 0);
    // Another program may allow 256. Then the owner can still remove and rename.
    let session = crowd(vec![vec![0; 24]], 255, 1);
    assert_eq!(error(session.add_member("oleg", Role::Reader, NEW)), Error::Full);
    let someone = id(&session, "member_200");
    let (file, session) = store(session.rename_member(someone, "oleg").unwrap(), &session);
    assert_eq!(id(&reopened(&file, &session), "oleg"), someone);
    let (file, session) = store(session.remove_member(someone).unwrap(), &session);
    assert_eq!(reopened(&file, &session).members.len(), 255);

    // Slots, with one place left and with none.
    let session = crowd(vec![vec![0; 24]; MAX_SLOTS - 1], 0, 1);
    let (file, session) = store(session.add_member("oleg", Role::Reader, NEW).unwrap(), &session);
    assert!(code(&file, NEW).is_ok());
    assert_eq!(error(session.add_member("olga", Role::Reader, VERA)), Error::Size);
    // The access block itself.
    let mut slots = vec![vec![0; 4096]; 255];
    slots.push(vec![0; 3400]);
    let session = crowd(slots, 0, 1);
    assert!((MAX_ACCESS - 400..MAX_ACCESS).contains(&session.access.len()), "{}", session.access.len());
    assert_eq!(error(session.add_member("oleg", Role::Reader, NEW)), Error::Size);
    // What takes no more room still works.
    assert!(session.replace_recovery().is_ok());

    // The last list number there is.
    let session = crowd(vec![vec![0; 24]], 1, u32::MAX - 1);
    let someone = id(&session, "member_1");
    let (_, session) = store(session.rename_member(someone, "oleg").unwrap(), &session);
    assert_eq!(session.list_number(), u32::MAX);
    assert_eq!(error(session.rename_member(someone, "olga")), Error::Size);
}

#[test]
fn the_owner_finds_a_wrong_store() {
    let (_, [alex, boris, vera]) = three();
    // Only the owner's own secret can write one, so this is damage by a program
    // with an error. Going on would lock somebody out.
    let access = Access::walk(&alex.access).unwrap();
    let key = derive(&alex.secret, &alex.start, &[b"RNI1/store"]);
    let aad: [&[u8]; 3] = [b"RNI1/store", &alex.start.0, access.head];
    let with = |lines: [(&[u8; 16], &Key); 2]| {
        let plain: Vec<u8> = lines.iter().flat_map(|(id, secret)| [&id[..], &secret[..]].concat()).collect();
        let store = crypto::seal_with_nonce(&key, &aad, &plain).unwrap();
        let at = access.signed.len() - store.len();
        let mut block = alex.access.clone();
        block[at..at + store.len()].copy_from_slice(&store);
        let session = Session { access: block, ..code(&vector("many"), OWNER).unwrap().0 };
        session.replace_recovery().map(drop)
    };
    assert_eq!(with([(&boris.me, &boris.secret), (&vera.me, &vera.secret)]), Ok(()));
    assert_eq!(with([(&vera.me, &vera.secret), (&boris.me, &boris.secret)]), Ok(()));
    assert_eq!(with([(&boris.me, &vera.secret), (&vera.me, &boris.secret)]), Err(Error::Damaged));
    assert_eq!(with([(&boris.me, &boris.secret), (&[9; 16], &vera.secret)]), Err(Error::Damaged));
}

#[test]
fn autosave_goes_on_while_a_code_is_shown() {
    let (_, [mut alex, _, vera]) = three();
    let mut change = alex.add_member("nina", Role::Editor, NEW).unwrap();
    for n in 1..=3 {
        alex.save(&noise(100 * n), TIME).unwrap();
    }
    let on_disk = reopened(&alex.save(&noise(400), TIME).unwrap(), &vera).seen();
    // The first try isn't stored, and autosave goes on after that too.
    let first = change.save(&alex, &noise(400), TIME).unwrap();
    let again = change.save(&alex, &noise(400), TIME).unwrap();
    for (file, number) in [(&first, 14), (&again, 15)] {
        let opened = reopened(file, &vera);
        assert_eq!(numbers(&opened), [3, 4, 9, number]);
        assert_eq!(opened.compare(&on_disk), Compared::Fine);
    }
    alex.save(&noise(500), TIME).unwrap();
    let file = change.save(&alex, &noise(500), TIME).unwrap();
    let (nina, image) = code(&file, NEW).unwrap();
    assert!(image[..] == noise(500)[..]);
    // Still the same sitting, before the change and after it.
    let mut after = change.stored();
    assert_eq!((numbers(&nina), after.id), (vec![3, 4, 9, 16], alex.id));
    let file = after.save(&noise(600), TIME).unwrap();
    assert_eq!(numbers(&reopened(&file, &vera)), [3, 4, 9, 17]);
}

#[test]
fn someone_else_saves_while_the_owner_changes_members() {
    let (_, [alex, mut boris, vera]) = three();
    let mut change = alex.add_member("nina", Role::Reader, NEW).unwrap();
    // Boris saves. The owner's program reads his file and makes the same change.
    let from_boris = boris.save(&noise(300), TIME).unwrap();
    let (newer, image) = alex.take_over(&from_boris, MAX).unwrap();
    let file = change.save(&newer, &image, TIME).unwrap();
    let nina = code(&file, NEW).unwrap();
    assert!(nina.1[..] == noise(300)[..]);
    assert_eq!(numbers(&nina.0), [3, 4, 9, 10, 11]);
    assert_eq!(reopened(&file, &vera).compare(&boris.seen()), Compared::Fine);

    // Vera becomes an editor and saves for the first time, while the owner removes
    // her. Her save needs an entry in the list, so this must be done again.
    let (file, owner) = store(alex.set_role(vera.me, Role::Editor).unwrap(), &alex);
    let mut vera = reopened(&file, &vera);
    let mut change = owner.remove_member(vera.me).unwrap();
    assert!(change.members().iter().all(|m| m.id != vera.me));
    let from_vera = vera.save(&noise(300), TIME).unwrap();
    let (newer, image) = owner.take_over(&from_vera, MAX).unwrap();
    assert_eq!(error(change.save(&newer, &image, TIME)), Error::Changed);
    let (file, _) = store(newer.remove_member(vera.me).unwrap(), &newer);
    assert_eq!(list(&reopened(&file, &alex))[2], ("vera", Role::Editor, 3, Some(4)));

    // The owner changed something else on another device.
    let mut change = alex.rename_member(boris.me, "bob").unwrap();
    assert_eq!(error(change.save(&newer, &image, TIME)), Error::Changed);
}

#[test]
fn the_owner_changes_the_list_on_two_devices() {
    let (old, [alex, boris, vera]) = three();
    let other = reopened(&old, &alex);
    let (one, _) = store(alex.remove_member(boris.me).unwrap(), &alex);
    let (two, second) = store(other.remove_member(vera.me).unwrap(), &other);
    // Whichever a device has seen, it refuses the other.
    let vera_one = vera.take_over(&one, MAX).unwrap().0;
    assert_eq!(error(vera_one.take_over(&two, MAX)), Error::OldList);
    let alex_one = alex.take_over(&one, MAX).unwrap().0;
    assert_eq!(error(alex_one.take_over(&two, MAX)), Error::OldList);
    assert_eq!(second.compare(&alex_one.seen()), Compared::OldList);
    // One step further, the other list is just older.
    let (three, _) = store(alex_one.rename_member(vera.me, "vera_2").unwrap(), &alex_one);
    let alex_three = alex_one.take_over(&three, MAX).unwrap().0;
    assert_eq!(error(alex_three.take_over(&two, MAX)), Error::OldList);
}

#[test]
fn a_session_goes_on_with_a_newer_file() {
    let (old, [mut alex, mut boris, vera]) = three();
    STRETCHED.set(0);
    // The same file again, and one with a newer save.
    assert_eq!(vera.take_over(&old, MAX).unwrap().0.saves(), vera.saves());
    let file = boris.save(&noise(700), TIME).unwrap();
    let (newer, image) = vera.take_over(&file, MAX).unwrap();
    assert!(image[..] == noise(700)[..]);
    assert_eq!((newer.saves(), newer.id, newer.list_number()), (boris.saves(), vera.id, 2));
    // The owner changes the members. Everyone who stays gets the new data key.
    alex = alex.take_over(&file, MAX).unwrap().0;
    let (file, _) = store(alex.set_role(vera.me, Role::Editor).unwrap(), &alex);
    let mut editor = vera.take_over(&file, MAX).unwrap().0;
    assert_eq!((editor.list_number(), editor.me().role), (3, Role::Editor));
    // She has skipped a version, and that is no reason to complain.
    assert_eq!(editor.compare(&vera.seen()), Compared::Fine);
    let from_vera = editor.save(&noise(800), TIME).unwrap();
    // Boris still has a record of this sitting in the file, under one more save.
    let mut later = boris.take_over(&from_vera, MAX).unwrap().0;
    let file = later.save(&noise(900), TIME).unwrap();
    assert_eq!(numbers(&reopened(&file, &alex)), [3, 4, 9, 10, 11, 12, 13]);
    assert_eq!(STRETCHED.get(), 0);
    // A version without Boris' save. The session can tell, and the app asks.
    let (branch, _) = vera.take_over(&old, MAX).unwrap();
    assert_eq!(branch.compare(&later.seen()), Compared::OldList);
    assert_eq!(branch.compare(&newer.seen()), Compared::Missing);
    // The limit of the caller, and a damaged file.
    assert_eq!(error(boris.take_over(&file, 100)), Error::Size);
    for cut in 0..file.len() {
        assert!(boris.take_over(&file[..cut], MAX).is_err());
    }
}

#[test]
fn a_copy_gets_new_codes_but_no_foreign_saves() {
    // The same person has the Folio open twice, and replaces both credentials.
    let (mut prepared, key) = Session::create(Kind::Folio, CODE).unwrap();
    let old = prepared.save(&vector("image"), TIME).unwrap();
    let there = prepared.stored();
    let mut here = reopened(&old, &there);
    here.save(&noise(100), TIME).unwrap();
    let mine = here.records.clone();
    let (_, there) = store(there.replace_code(NEW).unwrap(), &there);
    let (change, new_key) = there.replace_recovery().unwrap();
    let (file, there) = store(change, &there);

    let id = here.id;
    assert_eq!(here.take_members(&file, MAX), Ok(true));
    assert_eq!((&here.records, here.id, here.list_number()), (&mine, id, 3));
    let copy = here.save(&noise(200), TIME).unwrap();
    for gone in [code(&copy, CODE), recovery(&copy, &*key)] {
        assert_eq!(error(gone), Error::Locked);
    }
    let (opened, image) = code(&copy, NEW).unwrap();
    assert!(image[..] == noise(200)[..] && recovery(&copy, &*new_key).is_ok());
    // Still the same sitting, and a device that knows the other saves notices
    // that they aren't in here. After `take_over` it couldn't.
    assert_eq!(numbers(&opened), [1, 3]);
    assert_eq!(opened.compare(&there.seen()), Compared::Missing);
    // A second time there is nothing new.
    assert_eq!(here.take_members(&file, MAX), Ok(false));

    // Nothing older, no other container, and nothing damaged.
    let before = (here.access.clone(), here.records.clone());
    assert_eq!(here.take_members(&old, MAX), Ok(false));
    assert_eq!(here.take_members(&vector("one"), MAX), Err(Error::Other));
    let mut later = store(there.replace_code(CODE).unwrap(), &there).0;
    assert_eq!(here.take_members(&later, 100), Err(Error::Size));
    *later.last_mut().unwrap() ^= 1;
    assert_eq!(here.take_members(&later, MAX), Err(Error::Damaged));
    assert!(before == (here.access, here.records));
}

#[test]
fn a_copy_needs_everyone_who_saved_in_the_list() {
    let (_, [alex, boris, vera]) = three();
    let (file, owner) = store(alex.set_role(vera.me, Role::Editor).unwrap(), &alex);
    // Boris has Vera's first save. The owner hasn't, and removes her. The new
    // list doesn't have her at all, so nobody could check a copy with her save.
    let from_vera = reopened(&file, &vera).save(&noise(100), TIME).unwrap();
    let mut boris = reopened(&from_vera, &boris);
    let vera = reopened(&file, &vera).me;
    let (newer, _) = store(owner.remove_member(vera).unwrap(), &owner);
    let before = (boris.access.clone(), boris.records.clone());
    assert_eq!(boris.take_members(&newer, MAX), Err(Error::Changed));
    assert!(before == (boris.access.clone(), boris.records.clone()));
    // A former member whose save is in the list is no problem.
    let mut boris = reopened(&file, &boris);
    assert_eq!(boris.take_members(&newer, MAX), Ok(true));
}

#[test]
fn a_role_changes_in_the_middle_of_a_sitting() {
    let (_, [alex, mut boris, vera]) = three();
    let file = boris.save(&noise(100), TIME).unwrap();
    let owner = alex.take_over(&file, MAX).unwrap().0;
    let (file, owner) = store(owner.set_role(boris.me, Role::Reader).unwrap(), &owner);
    let mut reader = boris.take_over(&file, MAX).unwrap().0;
    assert_eq!(error(reader.save(&noise(100), TIME)), Error::ReadOnly);
    // An editor again. His new saves stand beside the old ones, under a new ID.
    let (file, _) = store(owner.set_role(reader.me, Role::Editor).unwrap(), &owner);
    let mut editor = reader.take_over(&file, MAX).unwrap().0;
    let file = editor.save(&noise(100), TIME).unwrap();
    let opened = reopened(&file, &vera);
    assert_eq!(numbers(&opened), [3, 4, 9, 10, 12, 13]);
    assert_eq!([3, 5].map(|n| opened.saves()[n].session()), [boris.id; 2]);
    assert_eq!([3, 5].map(|n| opened.saves()[n].author()), [boris.me, editor.me]);
}

#[test]
fn a_removed_member_still_has_the_folio_open() {
    let (old, [alex, mut boris, vera]) = three();
    let (file, owner) = store(alex.remove_member(boris.me).unwrap(), &alex);
    let before = boris.seen();
    assert_eq!(error(boris.take_over(&file, MAX)), Error::Ended);
    assert_eq!(boris.seen(), before);
    // Later versions don't open for him either.
    let (later, _) = store(owner.rename_member(vera.me, "vera_2").unwrap(), &owner);
    assert_eq!(error(boris.take_over(&later, MAX)), Error::Ended);
    // A file with an older list says nothing about him, nor does another one
    // with his own number.
    let (one, _) = store(alex.renew_member(boris.me, NEW).unwrap(), &alex);
    let one = code(&one, NEW).unwrap().0;
    assert_eq!(error(one.take_over(&old, MAX)), Error::OldList);
    assert_eq!(error(one.take_over(&file, MAX)), Error::OldList);
    // He can still write into an old copy. Whoever has seen the removal
    // refuses it. Whoever hasn't can't tell, which section 2 says.
    let forged = boris.save(&noise(200), TIME).unwrap();
    for session in [&owner, &vera.take_over(&file, MAX).unwrap().0] {
        assert_eq!(error(session.take_over(&forged, MAX)), Error::OldList);
        assert_eq!(reopened(&forged, session).compare(&session.seen()), Compared::OldList);
    }
    assert!(vera.take_over(&forged, MAX).is_ok());
    // The new list with his own save and text doesn't work: he can't seal it.
    let mix = Session { access: owner.access.clone(), list_number: 3, ..reopened(&old, &boris) }.save(&noise(200), TIME).unwrap();
    assert_eq!(error(vera.take_over(&mix, MAX)), Error::Damaged);
}

#[test]
fn an_interrupted_removal_changes_nothing() {
    let (old, [mut alex, boris, vera]) = three();
    // Nothing was stored: the change is dropped, before or after its bytes
    // were made.
    let before = (alex.access.clone(), alex.records.clone(), alex.members.clone(), alex.data_key.clone());
    drop(alex.remove_member(boris.me).unwrap());
    let mut change = alex.remove_member(boris.me).unwrap();
    let file = change.save(&alex, &vector("image"), TIME).unwrap();
    drop(change);
    assert_eq!(before, (alex.access.clone(), alex.records.clone(), alex.members.clone(), alex.data_key.clone()));
    let next = alex.save(&vector("image"), TIME).unwrap();
    for file in [&old, &next] {
        assert!([&alex, &boris, &vera].iter().all(|session| reopen(file, session).is_ok()));
    }
    // A file that was only partly written opens for nobody, and says nothing
    // about anyone's access.
    for length in 0..file.len() {
        for session in [&alex, &boris, &vera] {
            assert!(!matches!(session.take_over(&file[..length], MAX), Ok(_) | Err(Error::Ended)), "{length}");
        }
    }
}

#[test]
fn nobody_becomes_the_owner_later() {
    let (_, [alex, boris, vera]) = three();
    // Boris makes himself the owner of the same container, with Vera's real secret.
    // That needs a secret only the owner and Vera have, so it can't really happen.
    let holder = |session: &Session, role: Role| {
        let name = if role == Role::Owner { "owner" } else { "vera" }.into();
        let member = Member { role, name, ..session.me().clone() };
        Holder { member, secret: session.secret.clone(), slots: slots(&alex, session) }
    };
    let make = |owner: &Session| {
        let holders = [holder(owner, Role::Owner), holder(&vera, Role::Reader)];
        Session::begin(vera.start, 3, &holders, Vec::new(), vera.locator).unwrap().save(&vector("image"), TIME).unwrap()
    };
    assert!(vera.take_over(&make(&alex), MAX).is_ok());
    let file = make(&boris);
    assert!(reopen(&file, &vera).is_ok());
    assert_eq!(error(vera.take_over(&file, MAX)), Error::Damaged);
}

#[test]
fn the_same_list_sealed_again_is_no_other_list() {
    let (_, [alex, boris, vera]) = three();
    let access = Access::walk(&boris.access).unwrap();
    let key = derive(&boris.data_key, &boris.start, &[b"RNI1/list"]);
    let aad: [&[u8]; 3] = [b"RNI1/list", &boris.start.0, access.head];
    let list = crypto::seal_with_nonce(&key, &aad, &unseal_with_nonce(&key, &aad, access.list).unwrap()).unwrap();
    let block = [access.signed, &(list.len() as u32).to_le_bytes(), &list].concat();
    let file = Session { access: block, ..code(&vector("many"), BORIS).unwrap().0 }.save(&vector("image"), TIME).unwrap();
    assert!(vera.take_over(&file, MAX).is_ok());
    // The owner's change still fits it.
    let mut change = alex.remove_member(boris.me).unwrap();
    let newer = alex.take_over(&file, MAX).unwrap().0;
    let file = change.save(&newer, &vector("image"), TIME).unwrap();
    assert!(reopen(&file, &vera).is_ok());
}

#[test]
fn the_order_of_a_list_means_nothing() {
    // Another program may write the owner last, and a former owner before that.
    let (_, [mut alex, boris, vera]) = three();
    alex.members.reverse();
    alex.members[0].role = Role::Owner;
    assert_eq!((alex.members[0].name.as_str(), alex.owner().name.as_str()), ("eva", "owner"));
    alex.members[0].name = "owner".into();
    let (file, _) = store(alex.remove_member(vera.me).unwrap(), &alex);
    let opened = reopened(&file, &boris);
    assert_eq!(list(&opened)[..2], [("owner", Role::Owner, 1, None), ("boris", Role::Editor, 1, None)]);
    assert!(opened.take_over(&file, MAX).is_ok());
}

/// Many changes in a row, against a simple list of who should be in.
#[test]
fn many_changes_in_a_row() {
    let (mut prepared, _) = Session::create(Kind::Folio, CODE).unwrap();
    let mut file = prepared.save(&vector("image"), TIME).unwrap();
    let mut owner = prepared.stored();
    let mut state = 5u64;
    let mut next = |n: usize| {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (state >> 33) as usize % n
    };
    let mut people: Vec<Session> = Vec::new();
    let mut gone: Vec<Session> = Vec::new();
    let roles = [Role::Editor, Role::Reader];
    for step in 0..150u32 {
        let who = next(people.len().max(1));
        let before = owner.list_number();
        match next(10) {
            0..=2 if people.len() < 6 => {
                let code_ = credential::access_code().unwrap();
                let role = roles[next(2)];
                (file, owner) = store(owner.add_member(&format!("member_{step}"), role, &code_).unwrap(), &owner);
                people.push(code(&file, &code_).unwrap().0);
            }
            3 if !people.is_empty() => {
                (file, owner) = store(owner.remove_member(people[who].me).unwrap(), &owner);
                gone.push(people.remove(who));
            }
            4 | 5 if !people.is_empty() => {
                let role = roles[usize::from(people[who].me().role == Role::Editor)];
                (file, owner) = store(owner.set_role(people[who].me, role).unwrap(), &owner);
            }
            6 if !people.is_empty() => {
                (file, owner) = store(owner.rename_member(people[who].me, &format!("renamed_{step}")).unwrap(), &owner);
            }
            7 if !people.is_empty() => {
                let code_ = credential::access_code().unwrap();
                (file, owner) = store(owner.renew_member(people[who].me, &code_).unwrap(), &owner);
                gone.push(std::mem::replace(&mut people[who], code(&file, &code_).unwrap().0));
            }
            _ => if let Some(editor) = people.iter_mut().find(|p| p.me().role == Role::Editor) {
                file = editor.save(&vector("image"), TIME).unwrap();
                owner = owner.take_over(&file, MAX).unwrap().0;
            }
        }
        for person in &mut people {
            let next = person.take_over(&file, MAX).unwrap().0;
            assert_eq!(next.compare(&person.seen()), Compared::Fine);
            assert_eq!((next.members(), next.saves()), (owner.members(), owner.saves()));
            *person = next;
        }
        for person in &gone {
            assert_eq!(error(person.take_over(&file, MAX)), Error::Ended);
        }
        let active = owner.members().iter().filter(|m| m.left.is_none()).count();
        assert_eq!(active, people.len() + 1);
        if owner.list_number() > before {
            let saved = |m: &Member| owner.saves().iter().any(|save| save.author() == m.id);
            assert!(owner.members().iter().all(|m| m.left.is_none() || saved(m)));
        }
    }
    assert!(gone.len() > 10 && owner.list_number() > 60 && owner.members().len() > people.len() + 1);
}
