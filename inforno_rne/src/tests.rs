use super::*;

fn vector() -> (Vec<u8>, Vec<u8>) {
    let mut lines = include_str!("../tests/vector.hex").lines().map(|line| {
        (0..line.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&line[i..i + 2], 16).unwrap())
            .collect()
    });
    (lines.next().unwrap(), lines.next().unwrap())
}

const PASS: &str = "test пароль";

fn recovery() -> [u8; 32] {
    std::array::from_fn(|n| 32 + n as u8)
}

#[test]
fn independent_vector() {
    let (expected, file) = vector();
    for method in [Unlock::Recovery(&recovery()), Unlock::Passphrase(PASS)] {
        let (session, plain) = Session::open(&file, method).unwrap();
        assert_eq!(*plain, expected);
        let saved = session.save(&expected).unwrap();
        assert_eq!(saved[..SLOTS], file[..SLOTS]);
        assert_ne!(saved[192..216], file[192..216]);
        assert_ne!(saved[216..240], file[216..240]);
        assert_eq!(
            *Session::open(&saved, Unlock::Recovery(&recovery()))
                .unwrap()
                .1,
            expected
        );
    }
}

#[test]
fn rewrap_preserves_payload_and_recovery() {
    let (image, file) = vector();
    let (_, updated) =
        Session::change_passphrase(&file, Unlock::Recovery(&recovery()), "replacement").unwrap();
    assert_ne!(file[24..112], updated[24..112]);
    assert_eq!(file[112..216], updated[112..216]);
    assert_eq!(file[HEADER..], updated[HEADER..]);
    assert!(matches!(
        Session::open(&updated, Unlock::Passphrase(PASS)),
        Err(Error::Authentication)
    ));
    for method in [
        Unlock::Passphrase("replacement"),
        Unlock::Recovery(&recovery()),
    ] {
        assert_eq!(*Session::open(&updated, method).unwrap().1, image);
    }
}

#[test]
fn both_slots_are_authenticated() {
    let (_, file) = vector();
    assert!(matches!(
        Session::open(&file, Unlock::Recovery(&[0; 32])),
        Err(Error::Authentication)
    ));
    for index in 0..file.len() {
        let mut bad = file.clone();
        bad[index] ^= 1;
        assert!(
            Session::open(&bad, Unlock::Recovery(&recovery())).is_err(),
            "{index}"
        );
    }
    let mut bad = file.clone();
    bad[144] ^= 1;
    assert!(matches!(
        Session::open(&bad, Unlock::Passphrase(PASS)),
        Err(Error::Authentication)
    ));
    for n in 0..file.len() {
        assert!(Session::open(&file[..n], Unlock::Recovery(&recovery())).is_err());
    }
}

#[test]
fn reject_before_kdf() {
    let (_, mut file) = vector();
    assert!(matches!(Session::create(""), Err(Error::Passphrase)));
    assert!(matches!(
        Session::create(&"x".repeat(1025)),
        Err(Error::Passphrase)
    ));
    file[4] = 2;
    assert!(matches!(
        Session::open(&file, Unlock::Passphrase("")),
        Err(Error::Unsupported)
    ));
    file[4] = 1;
    for offset in [188, 184] {
        file[offset..offset + 4].fill(255);
        assert!(matches!(
            Session::open(&file, Unlock::Passphrase("")),
            Err(Error::Size)
        ));
        file[offset..offset + 4].copy_from_slice(&vector().1[offset..offset + 4]);
    }
    file.push(0);
    assert!(matches!(
        Session::open(&file, Unlock::Passphrase("")),
        Err(Error::Size)
    ));
}

#[test]
fn enforce_one_frame_and_exact_output() {
    let (image, _) = vector();
    let packed = zstd::bulk::compress(&image, 3).unwrap();
    assert!(matches!(unpack(&packed, 513), Err(Error::Compression)));
    assert!(matches!(
        unpack(&[packed.clone(), packed].concat(), 512),
        Err(Error::Compression)
    ));
    assert!(matches!(
        unpack(&zstd::bulk::compress(&[0; 512], 3).unwrap(), 512),
        Err(Error::Image)
    ));
}

#[test]
fn fresh_sessions_and_saves() {
    let (image, _) = vector();
    let (first, backup) = Session::create(PASS).unwrap();
    let (second, other) = Session::create(PASS).unwrap();
    assert_ne!(first.slots, second.slots);
    let a = first.save(&image).unwrap();
    let b = first.save(&image).unwrap();
    assert_ne!(&a[HEADER..], &b[HEADER..]);
    assert!(Session::open(&a, Unlock::Recovery(&other)).is_err());
    let mut swapped = a.clone();
    swapped[HEADER..].copy_from_slice(&b[HEADER..]);
    assert!(Session::open(&swapped, Unlock::Recovery(&backup)).is_err());
}
