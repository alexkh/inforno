use super::*;
use crate::contents::{NONE, ZSTANDARD};
use std::{cell::Cell, collections::HashMap};

mod damage;
mod forged;
mod members;
mod saving;
mod text;

thread_local! {
    /// How often Argon2id ran in this test.
    pub(crate) static STRETCHED: Cell<u32> = const { Cell::new(0) };
}

const TIME: i64 = 1_800_000_000;
const MAX: usize = 1 << 20;
const CODE: &str = "AEUXM36KYSG899";
const ROOT: &str = "RRRRRRRRRRRRRR";
const BORIS: &str = "BBBBBBBBBBBBBB";
const VERA: &str = "VVVVVVVVVVVVVV";

/// The values of tests/vector.py, by name.
fn vectors() -> HashMap<&'static str, Vec<u8>> {
    include_str!("../tests/vector.hex").lines().map(|line| {
        let (name, hex) = line.split_once(' ').unwrap();
        let bytes = (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap()).collect();
        (name, bytes)
    }).collect()
}

fn vector(name: &str) -> Vec<u8> {
    vectors().remove(name).unwrap()
}

fn start_of(file: &[u8]) -> Start {
    Start(array(&file[..40]))
}

fn code(file: &[u8], code: &str) -> Result<(Session, Bytes)> {
    Session::open(file, Unlock::Code(code), MAX)
}

fn recovery(file: &[u8], key: &[u8]) -> Result<(Session, Bytes)> {
    Session::open(file, Unlock::Recovery(key.try_into().unwrap()), MAX)
}

/// Open with a member secret, so without Argon2id.
fn reopen(file: &[u8], as_member: &Session) -> Result<(Session, Bytes)> {
    let overview = inspect(file, file.len() as u64)?;
    let access = Access::walk(&file[START..START + overview.access])?;
    Session::open_as(file, &overview, &access, start_of(file), as_member.secret.clone(), MAX)
}

fn error<T>(result: Result<T>) -> Error {
    result.err().expect("must be refused")
}

#[test]
fn independent_vector_with_one_member() {
    let v = vectors();
    let file = &v["one"];
    for opened in [code(file, CODE), recovery(file, &v["one_recovery"])] {
        let (session, image) = opened.unwrap();
        assert_eq!(*image, v["image"]);
        assert_eq!(session.container_id(), file[8..24]);
        assert_eq!((session.list_number(), session.members().len(), session.saves().len()), (1, 1, 1));
        let me = session.me();
        assert_eq!((me.name.as_str(), me.role, me.joined, me.left), ("Alex", Role::Root, 1, None));
        let save = &session.saves()[0];
        assert_eq!((save.number(), save.time(), save.author(), save.size()), (1, TIME, me.id, 512));
        // The steps between, for whoever writes another reader.
        assert_eq!(member_tag(&session.secret, &session.start), v["one_tag"][..]);
        assert_eq!(public_key(&session.secret, &session.start), v["one_public"][..]);
    }
    let start = start_of(file);
    let x = stretch(CODE, &start.salt()).unwrap();
    assert_eq!(x[..], v["one_stretched"]);
    assert_eq!(derive::<32>(&x, &start, &[b"RNI1/locator"])[..], v["one_locator"]);
}

#[test]
fn independent_vector_with_many_members() {
    let v = vectors();
    let file = &v["many"];
    assert_eq!(inspect(&file[..64], file.len() as u64).unwrap().kind, Kind::Collection);
    for (opened, name, role) in [
        (code(file, ROOT), "Alex", Role::Root),
        (recovery(file, &v["many_recovery"]), "Alex", Role::Root),
        (code(file, BORIS), "Борис", Role::Editor),
        // Her slot comes after one of an unknown kind.
        (code(file, VERA), "Vera", Role::Reader),
    ] {
        let (session, image) = opened.unwrap();
        assert_eq!(*image, v["image"]);
        assert_eq!((session.me().name.as_str(), session.me().role), (name, role));
        let members: Vec<_> = session.members().iter().map(|m| (m.name.as_str(), m.role, m.joined, m.left)).collect();
        assert_eq!(members, [
            ("Alex", Role::Root, 1, None),
            ("Борис", Role::Editor, 1, None),
            ("Vera", Role::Reader, 2, None),
            ("Eva", Role::Editor, 1, Some(2)),
        ]);
        let saves: Vec<_> = session.saves().iter().map(|s| (s.number(), s.time(), s.list_number())).collect();
        assert_eq!(saves, [(3, TIME + 9 * 31_536_000, 1), (4, TIME, 2), (9, -1, 2)]);
        assert_eq!(session.list, v["many_list"][..]);
    }
}

#[test]
fn create_save_and_open() {
    let image = vector("image");
    let access = credential::access_code().unwrap();
    let (mut prepared, key) = Session::create(Kind::Folio, "Alex", &access).unwrap();
    let file = prepared.save(&image, TIME).unwrap();
    // Storing it may fail, so it can be made again. No nonce comes twice.
    let again = prepared.save(&image, TIME).unwrap();
    let session = prepared.stored();
    let access_end = START + session.access.len();
    assert_eq!(session.access.len(), 652);
    assert_eq!(file[..access_end], again[..access_end]);
    assert_ne!(file[access_end..access_end + 24], again[access_end..access_end + 24]);
    let numbers = [&file, &again].map(|file| reopen(file, &session).unwrap().0.saves()[0].number());
    assert_eq!(numbers, [1, 2]);
    for file in [&file, &again] {
        for opened in [code(file, &access), recovery(file, &*key)] {
            let (opened, plain) = opened.unwrap();
            assert_eq!(*plain, image);
            assert_eq!(opened.members(), session.members());
            assert_ne!(opened.id, session.id);
        }
    }
    assert_eq!(reopen(&again, &session).unwrap().0.saves(), session.saves());
    // Another container shares nothing with it.
    let (mut other, other_key) = Session::create(Kind::Folio, "Alex", &access).unwrap();
    let other = other.save(&image, TIME).unwrap();
    assert_ne!(file[8..24], other[8..24]);
    assert_ne!(file[24..40], other[24..40]);
    assert_eq!(error(recovery(&file, &*other_key)), Error::Locked);
    assert_eq!(error(reopen(&other, &session)), Error::Locked);
}

#[test]
fn argon2_runs_once_or_never() {
    let v = vectors();
    STRETCHED.set(0);
    code(&v["many"], VERA).unwrap();
    assert_eq!(STRETCHED.take(), 1);
    assert_eq!(error(code(&v["many"], CODE)), Error::Locked);
    assert_eq!(STRETCHED.take(), 1);
    recovery(&v["many"], &v["many_recovery"]).unwrap();
    assert_eq!(error(recovery(&v["many"], &[7; 32])), Error::Locked);
    assert_eq!(STRETCHED.get(), 0);
}

#[test]
fn refuse_what_cannot_be_written() {
    let image = vector("image");
    for name in ["", &"x".repeat(201)] {
        assert_eq!(error(Session::create(Kind::Folio, name, CODE)), Error::Name);
    }
    for code in ["", "aeuxm36kysg899", "AEUXM36KYSG89", "AEUXM36KYSG89O"] {
        assert_eq!(error(Session::create(Kind::Folio, "Alex", code)), Error::Credential);
    }
    let longest = "я".repeat(100);
    let (mut prepared, key) = Session::create(Kind::Collection, &longest, CODE).unwrap();
    assert_eq!(error(prepared.save(b"not a database", TIME)), Error::Image);
    let file = prepared.save(&image, TIME).unwrap();
    assert_eq!(recovery(&file, &*key).unwrap().0.me().name, longest);
}

/// Bytes that compress badly, after the marker of SQLite.
fn noise(size: usize) -> Vec<u8> {
    let mut state = 1u64;
    let mut image = b"SQLite format 3\0".to_vec();
    image.resize_with(size.max(16), || {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (state >> 56) as u8
    });
    image
}

#[test]
fn contents_of_many_sizes() {
    let v = vectors();
    let start = Start::new(Kind::Folio, std::array::from_fn(|n| n as u8), std::array::from_fn(|n| 16 + n as u8));
    let key: Key = Zeroizing::new(std::array::from_fn(|n| n as u8));
    let nonce = std::array::from_fn(|n| 32 + n as u8);
    // The edges of a block, against the fingerprints from Python.
    for size in [1, 65535, 65536, 65537, 131072, 131073] {
        let plain: Vec<u8> = (0..size).map(|n| (n % 251) as u8).collect();
        let mut sealed = Vec::new();
        contents::seal_plain(&key, &start, &nonce, &plain, &mut sealed);
        assert_eq!(hash(&[&sealed]), v[format!("blocks_{size}").as_str()][..], "{size}");
        assert_eq!(*contents::read(&key, &start, &nonce, NONE, size, &sealed).unwrap(), plain);
    }
    // Zstandard adds a few bytes to noise, so some of these end exactly with a block.
    for image in (65500..65540).map(noise).chain([noise(16), noise(3_000_000), vec![0; 5_000_000]]) {
        let mut sealed = Vec::new();
        contents::write(&key, &start, &nonce, &image, &mut sealed).unwrap();
        assert!(contents::read(&key, &start, &nonce, ZSTANDARD, image.len(), &sealed).unwrap()[..] == image[..]);
    }
}
