//! Damaged, cut off and lying files, without anyone's key.
use super::*;

#[test]
fn every_changed_bit_is_refused() {
    for (name, key) in [("one", "one_recovery"), ("many", "many_recovery")] {
        let (file, key) = (vector(name), vector(key));
        let (session, _) = recovery(&file, &key).unwrap();
        for bit in 0..file.len() * 8 {
            let mut bad = file.clone();
            bad[bit / 8] ^= 1 << (bit % 8);
            assert!(recovery(&bad, &key).is_err(), "{name}, bit {bit}");
            assert!(reopen(&bad, &session).is_err(), "{name}, bit {bit}, already a member");
        }
    }
}

#[test]
fn cut_off_and_longer_files_are_refused_before_argon2() {
    STRETCHED.set(0);
    let file = vector("many");
    for length in 0..file.len() {
        let expected = if length < 4 { Error::Format } else { Error::Size };
        assert_eq!(error(code(&file[..length], VERA)), expected, "{length}");
    }
    assert_eq!(error(code(&[&file[..], &[0]].concat(), VERA)), Error::Size);
    assert_eq!(error(code(&vector("image"), VERA)), Error::Format);
    assert_eq!(STRETCHED.get(), 0);
}

#[test]
fn lies_in_the_start_are_refused_before_argon2() {
    STRETCHED.set(0);
    let file = vector("many");
    let with = |at: usize, bytes: &[u8]| {
        let mut bad = file.clone();
        bad[at..at + bytes.len()].copy_from_slice(bytes);
        error(code(&bad, VERA))
    };
    for (at, bytes, expected) in [
        (3, &[1][..], Error::Format),
        (4, &[2], Error::Unsupported),
        (5, &[0], Error::Unsupported),
        (5, &[3], Error::Unsupported),
        (6, &[2], Error::Unsupported),
        (7, &[2], Error::Unsupported),
        (63, &[1], Error::Unsupported),
        (40, &[255; 4], Error::Size),
        (44, &[255; 4], Error::Size),
        (48, &[255; 8], Error::Size),
        // 1 EiB, and lengths whose sum starts again at zero.
        (48, &(1u64 << 60).to_le_bytes(), Error::Size),
        (48, &(u64::MAX - 63).to_le_bytes(), Error::Size),
        (48, &[0; 8], Error::Size),
    ] {
        assert_eq!(with(at, bytes), expected, "{at}: {bytes:?}");
    }
    // Lengths that fit the file, but no container.
    let lengths = |access: u32, saves: u32, contents: u64| {
        let start = [&file[..40], &access.to_le_bytes(), &saves.to_le_bytes(), &contents.to_le_bytes(), &[0; 8]].concat();
        inspect(&start, 64 + u64::from(access) + u64::from(saves) + contents)
    };
    let saves = |n: u32| 42 + 256 * n;
    assert!(lengths(1 << 20, saves(512), 17).is_ok());
    assert!(lengths(660, saves(1), 1 << 40).is_ok());
    for (access, saves, contents) in [
        ((1 << 20) + 1, saves(1), 17),
        (660, saves(0), 17),
        (660, saves(513), 17),
        (660, saves(1) + 1, 17),
        (660, 0, 17),
        (660, saves(1), 0),
        (660, saves(1), 16),
        (660, saves(1), 65552 + 16),
    ] {
        assert_eq!(lengths(access, saves, contents), Err(Error::Size), "{access} {saves} {contents}");
    }
    // Shorter than the parts it names, with a sum that starts again at zero.
    let start = |contents: u64| [&file[..40], &660u32.to_le_bytes(), &saves(1).to_le_bytes(), &contents.to_le_bytes(), &[0; 8]].concat();
    for length in 64..1022u64 {
        assert_eq!(inspect(&start(length.wrapping_sub(1022)), length), Err(Error::Size), "{length}");
    }
    assert_eq!(STRETCHED.get(), 0);
}

/// An access block with slots of an unknown kind and these lengths. Nothing
/// in it is sealed.
fn hollow(slots: &[u32], members: usize) -> Vec<u8> {
    let mut block = [&1u32.to_le_bytes()[..], &(slots.len() as u16).to_le_bytes(), &(members as u16).to_le_bytes()].concat();
    for length in slots {
        block.extend_from_slice(&[77, 0, 0, 0]);
        block.extend_from_slice(&length.to_le_bytes());
        block.resize(block.len() + (*length as usize).saturating_sub(8), 0);
    }
    block.resize(block.len() + members * 168, 0);
    for length in [40 + 48 * (members.max(1) - 1), 50] {
        block.extend_from_slice(&(length as u32).to_le_bytes());
        block.resize(block.len() + length, 0);
    }
    block
}

#[test]
fn counts_and_slot_lengths_at_their_limits() {
    for (slots, members) in [(&[24][..], 1), (&[4096], 1), (&[24; 1024], 256)] {
        assert!(Access::walk(&hollow(slots, members)).is_ok(), "{} {members}", slots.len());
    }
    for (slots, members) in [(&[24; 1025][..], 1), (&[24], 257), (&[], 1), (&[24], 0), (&[16], 1), (&[25], 1), (&[4104], 1)] {
        assert_eq!(Access::walk(&hollow(slots, members)).err(), Some(Error::Size), "{} {members}", slots.len());
    }
    // The kinds that this version knows have one length, even if everything
    // else in the block fits another one.
    for kind in [1, 2, 3] {
        for length in [24, 120, 128, 136] {
            let mut block = hollow(&[length], 1);
            block[8] = kind;
            assert_eq!(Access::walk(&block).is_ok(), length == 128 || kind == 3, "{kind} {length}");
        }
    }
}

#[test]
fn lies_in_the_access_block_are_refused_before_argon2() {
    let file = vector("many");
    let block = &file[START..START + inspect(&file, file.len() as u64).unwrap().access];
    let good = Access::walk(block).unwrap();
    assert_eq!((good.list_number, good.slots.len(), good.entries.len()), (2, 5, 3));
    let with = |at: usize, bytes: &[u8]| {
        let mut bad = block.to_vec();
        bad[at..at + bytes.len()].copy_from_slice(bytes);
        Access::walk(&bad).err()
    };
    let unknown = 8 + 3 * 128;
    let entries = 8 + 4 * 128 + 160;
    let store = entries + 3 * 168;
    let list = store + 4 + 40 + 2 * 48;
    for (at, bytes) in [
        (0, &[0; 4][..]),
        (4, &[0, 0]),
        (4, &[1, 4]),
        (4, &[255, 255]),
        (6, &[0, 0]),
        (6, &[2, 0]),
        (6, &[1, 1]),
        (6, &[255, 255]),
        // The length of a slot: wrong for its kind, too short, too long, uneven.
        (12, &[136]),
        (unknown + 4, &[16]),
        (unknown + 4, &[161]),
        (unknown + 4, &[255; 4]),
        (unknown + 4, &4104u32.to_le_bytes()),
        (store, &[0; 4]),
        (store, &[137]),
        (store, &[255; 4]),
        (list, &[0; 4]),
        (list, &[255; 4]),
    ] {
        assert_eq!(with(at, bytes), Some(Error::Size), "{at}: {bytes:?}");
    }
    assert_eq!(with(9, &[1]), Some(Error::Damaged));
    // A kind that this version doesn't know may use these bytes.
    assert_eq!(with(unknown + 1, &[9, 9, 9]), None);
    for length in 0..block.len() {
        assert_eq!(Access::walk(&block[..length]).err(), Some(Error::Size), "{length}");
    }
    // Whatever stands there, reading it ends with an answer and not a panic.
    let mut state = 7u64;
    let mut next = |n: usize| {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (state >> 33) as usize % n
    };
    for _ in 0..200_000 {
        let mut bad = block.to_vec();
        for _ in 0..1 + next(3) {
            let at = [next(16), unknown + next(8), store + next(4), list + next(4), next(block.len())][next(5)];
            bad[at] = next(256) as u8;
        }
        let _ = Access::walk(&bad);
    }
}

#[test]
fn an_image_over_the_limit_is_refused() {
    let v = vectors();
    let key = v["one_recovery"][..].try_into().unwrap();
    assert!(Session::open(&v["one"], Unlock::Recovery(&key), 512).is_ok());
    assert_eq!(error(Session::open(&v["one"], Unlock::Recovery(&key), 511)), Error::Size);
}
