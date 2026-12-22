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

mod text {
    use super::*;
    use crate::credential::*;

    const CODE: &str = "rnekey1yqsjygeyy5nzw2pf9g4jctfw9ucrzv3nxs6nvdec8yark0pa8cls5r2mel";

    fn key(credential: Credential) -> [u8; 32] {
        match credential {
            Credential::Recovery(key) => *key,
            Credential::Code(_) => panic!("not a recovery key"),
        }
    }

    #[test]
    fn access_codes() {
        // Independent bit layout, computed with Python.
        let bytes = [0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0xff];
        assert_eq!(*credential::code_from_for_tests(&bytes), "AEUXM36KYSG899");
        let mut seen = [false; 32];
        for _ in 0..200 {
            let code = access_code().unwrap();
            assert_eq!(code.len(), CODE_LENGTH);
            for b in code.bytes() {
                seen[CODE_ALPHABET.iter().position(|a| *a == b).unwrap()] = true;
            }
            assert_eq!(*canonical_code(&code.to_lowercase()).unwrap(), *code);
        }
        assert!(seen.iter().all(|s| *s));
        assert_eq!(*canonical_code("aeux-m36k ysg8 99").unwrap(), "AEUXM36KYSG899");
        assert_eq!(*canonical_code("AEUXM36KYSG8LI").unwrap(), "AEUXM36KYSG811");
        for bad in ["AEUXM36KYSG89", "AEUXM36KYSG8990", "AEUXM36KYSG89O", "AEUXM36KYSG890", "AEUXM36KYSG89Й", ""] {
            assert!(canonical_code(bad).is_none(), "{bad}");
        }
        assert!(matches!(parse(" aeuxm36kysg899 ").unwrap(), Credential::Code(c) if *c == "AEUXM36KYSG899"));
    }

    #[test]
    fn recovery_bech32m() {
        assert_eq!(*recovery_code(&recovery()), CODE);
        assert_eq!(CODE.len(), 65);
        assert_eq!(key(parse(CODE).unwrap()), recovery());
        assert_eq!(key(parse(&CODE.to_uppercase()).unwrap()), recovery());
        let spaced: String = CODE.chars().enumerate()
            .flat_map(|(n, c)| (n > 0 && n % 5 == 0).then_some(' ').into_iter().chain([c])).collect();
        assert_eq!(key(parse(&spaced).unwrap()), recovery());
        let mixed = format!("RNEKEY{}", &CODE[6..]);
        assert!(matches!(parse(&mixed), Err(Error::Credential)));
        for n in 7..CODE.len() {
            let mut typo = CODE.as_bytes().to_vec();
            typo[n] = if typo[n] == b'q' { b'p' } else { b'q' };
            assert!(parse(std::str::from_utf8(&typo).unwrap()).is_err(), "{n}");
        }
        assert!(parse(&CODE[..64]).is_err());
    }

    #[test]
    fn recovery_words_bip39() {
        // Published BIP-39 vectors for 256-bit entropy.
        assert_eq!(*recovery_words(&[0; 32]), format!("{}art", "abandon ".repeat(23)));
        assert_eq!(*recovery_words(&[0xff; 32]), format!("{}vote", "zoo ".repeat(23)));
        let words = recovery_words(&recovery());
        assert_eq!(words.split(' ').count(), 24);
        assert_eq!(key(parse(&words).unwrap()), recovery());
        let short: Vec<String> = words.split(' ').map(|w| w.chars().take(4).collect()).collect();
        assert_eq!(key(parse(&short.join("  ").to_uppercase()).unwrap()), recovery());
        let mut swapped: Vec<&str> = words.split(' ').collect();
        swapped.swap(0, 1);
        assert!(parse(&swapped.join(" ")).is_err());
        assert!(parse(&words.replacen(' ', " zzzz ", 1)).is_err());
        assert!(parse(&format!("{}x", *words)).is_err());
        assert!(parse("пароль пароль").is_err());
    }

    #[test]
    fn credentials_open_containers() {
        let code = access_code().unwrap();
        let (session, backup) = Session::create(&code).unwrap();
        let (image, _) = vector();
        let file = session.save(&image).unwrap();
        for text in [code.to_lowercase(), (*recovery_code(&backup)).clone(), (*recovery_words(&backup)).clone()] {
            let credential = parse(&text).unwrap();
            assert_eq!(*Session::open(&file, credential.unlock()).unwrap().1, image);
        }
    }
}

#[test]
fn replaced_credentials_and_stale_sessions() {
    let (image, file) = vector();
    let (old, _) = Session::open(&file, Unlock::Passphrase(PASS)).unwrap();
    let (mut stale, _) = Session::open(&file, Unlock::Passphrase(PASS)).unwrap();
    let renewed = old.with_passphrase("NEWCODE1234567").unwrap();
    let (renewed, backup) = renewed.with_new_recovery().unwrap();
    let saved = renewed.save(&image).unwrap();
    assert_eq!(saved[8..24], file[8..24]);
    assert!(Session::open(&saved, Unlock::Passphrase(PASS)).is_err());
    assert!(Session::open(&saved, Unlock::Recovery(&recovery())).is_err());
    assert!(Session::open(&saved, Unlock::Recovery(&backup)).is_ok());
    // The old session still writes the old slots until it adopts newer ones.
    assert!(Session::open(&old.save(&image).unwrap(), Unlock::Passphrase(PASS)).is_ok());
    stale.adopt_slots(&saved).unwrap();
    let later = stale.save(&image).unwrap();
    assert!(Session::open(&later, Unlock::Passphrase(PASS)).is_err());
    assert_eq!(*Session::open(&later, Unlock::Passphrase("NEWCODE1234567")).unwrap().1, image);
    let (other, _) = Session::create(PASS).unwrap();
    assert!(matches!(stale.adopt_slots(&other.save(&image).unwrap()), Err(Error::Authentication)));
    let mut forged = saved.clone();
    forged[70] ^= 1;
    assert!(stale.adopt_slots(&forged).is_err());
    assert!(stale.adopt_slots(&saved[..200]).is_err());
}
