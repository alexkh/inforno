//! What a person types, section 3.6.
use super::*;
use crate::credential::*;

const CODE: &str = "rnikey1yqsjygeyy5nzw2pf9g4jctfw9ucrzv3nxs6nvdec8yark0pa8cls7nq00c";

fn bytes() -> [u8; 32] {
    std::array::from_fn(|n| 32 + n as u8)
}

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
    assert_eq!(*code_from_for_tests(&bytes), "AEUXM36KYSG899");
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
    assert_eq!(*recovery_code(&bytes()), CODE);
    assert_eq!(CODE.len(), 65);
    assert_eq!(key(parse(CODE).unwrap()), bytes());
    assert_eq!(key(parse(&CODE.to_uppercase()).unwrap()), bytes());
    let spaced: String = CODE.chars().enumerate()
        .flat_map(|(n, c)| (n > 0 && n % 5 == 0).then_some(' ').into_iter().chain([c])).collect();
    assert_eq!(key(parse(&spaced).unwrap()), bytes());
    let mixed = format!("RNIKEY{}", &CODE[6..]);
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
    let words = recovery_words(&bytes());
    assert_eq!(words.split(' ').count(), 24);
    assert_eq!(key(parse(&words).unwrap()), bytes());
    let short: Vec<String> = words.split(' ').map(|w| w.chars().take(4).collect()).collect();
    assert_eq!(key(parse(&short.join("  ").to_uppercase()).unwrap()), bytes());
    let mut swapped: Vec<&str> = words.split(' ').collect();
    swapped.swap(0, 1);
    assert!(parse(&swapped.join(" ")).is_err());
    assert!(parse(&words.replacen(' ', " zzzz ", 1)).is_err());
    assert!(parse(&format!("{}x", *words)).is_err());
    assert!(parse("пароль пароль").is_err());
}

#[test]
fn the_old_prefix_is_not_a_recovery_key() {
    let old = "rnekey1yqsjygeyy5nzw2pf9g4jctfw9ucrzv3nxs6nvdec8yark0pa8cls5r2mel";
    assert!(matches!(parse(old), Err(Error::Credential)));
}

#[test]
fn typed_text_opens_a_container() {
    let v = vectors();
    let key: [u8; 32] = v["one_recovery"][..].try_into().unwrap();
    for text in ["aeux-m36k-ysg8-99".to_owned(), recovery_code(&key).to_string(), recovery_words(&key).to_string()] {
        let credential = parse(&text).unwrap();
        assert_eq!(*Session::open(&v["one"], credential.unlock(), NOW, MAX).unwrap().1, v["image"]);
    }
}
