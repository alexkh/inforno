//! The encryption worker's WASM module. Secrets stay in this instance.
//! Errors are short stable codes, never document contents.
use inforno_rne::{Error, Session, credential};
use js_sys::{Object, Reflect, Uint8Array};
use std::cell::RefCell;
use wasm_bindgen::prelude::*;
use zeroize::Zeroizing;

thread_local! {
    /// The session of the open Folio.
    static ACTIVE: RefCell<Option<Session>> = const { RefCell::new(None) };
    /// A session waiting for the page to install its Folio or store its
    /// first save. It replaces ACTIVE only on commit.
    static PENDING: RefCell<Option<Session>> = const { RefCell::new(None) };
}

fn code(error: Error) -> JsValue {
    JsValue::from_str(match error {
        Error::Format => "format",
        Error::Unsupported => "unsupported",
        Error::Size => "size",
        Error::Passphrase | Error::Credential => "credential",
        Error::Authentication => "authentication",
        Error::Compression | Error::Image => "damaged",
        Error::Random | Error::Derivation => "crypto",
    })
}

fn locked() -> JsValue {
    JsValue::from_str("locked")
}

fn object(fields: &[(&str, &str)]) -> Result<Object, JsValue> {
    let result = Object::new();
    for (name, value) in fields {
        Reflect::set(&result, &(*name).into(), &(*value).into())?;
    }
    Ok(result)
}

fn recovery(key: &[u8; 32]) -> (Zeroizing<String>, Zeroizing<String>) {
    (credential::recovery_code(key), credential::recovery_words(key))
}

/// A new document key, access code and recovery key, held as pending.
#[wasm_bindgen]
pub fn create() -> Result<Object, JsValue> {
    let access = credential::access_code().map_err(code)?;
    let (session, key) = Session::create(&access).map_err(code)?;
    let (rnekey, words) = recovery(&key);
    PENDING.set(Some(session));
    object(&[("code", &access), ("rnekey", &rnekey), ("words", &words)])
}

/// Decrypt a container. Its session stays pending until commit.
#[wasm_bindgen]
pub fn open(file: Vec<u8>, text: String) -> Result<Uint8Array, JsValue> {
    let text = Zeroizing::new(text);
    let credential = credential::parse(&text).map_err(code)?;
    let (session, image) = Session::open(&file, credential.unlock()).map_err(code)?;
    PENDING.set(Some(session));
    Ok(Uint8Array::from(&image[..]))
}

#[wasm_bindgen]
pub fn commit() -> Result<(), JsValue> {
    let session = PENDING.take().ok_or_else(locked)?;
    ACTIVE.set(Some(session));
    Ok(())
}

#[wasm_bindgen]
pub fn discard() {
    PENDING.take();
}

fn seal(slot: &'static std::thread::LocalKey<RefCell<Option<Session>>>, image: Vec<u8>)
    -> Result<Vec<u8>, JsValue> {
    let image = Zeroizing::new(image);
    slot.with_borrow(|session| session.as_ref().ok_or_else(locked)?.save(&image).map_err(code))
}

#[wasm_bindgen]
pub fn save(image: Vec<u8>) -> Result<Vec<u8>, JsValue> {
    seal(&ACTIVE, image)
}

/// Save with the pending session, for a first save or replaced credentials.
#[wasm_bindgen]
pub fn save_pending(image: Vec<u8>) -> Result<Vec<u8>, JsValue> {
    seal(&PENDING, image)
}

/// Take the key slots of a newer save of the same Folio.
#[wasm_bindgen]
pub fn adopt(file: Vec<u8>) -> Result<(), JsValue> {
    ACTIVE.with_borrow_mut(|session| session.as_mut().ok_or_else(locked)?.adopt_slots(&file).map_err(code))
}

#[wasm_bindgen]
pub fn new_code() -> Result<Object, JsValue> {
    let access = credential::access_code().map_err(code)?;
    let next = ACTIVE.with_borrow(|session| {
        session.as_ref().ok_or_else(locked)?.with_passphrase(&access).map_err(code)
    })?;
    PENDING.set(Some(next));
    object(&[("code", &access)])
}

#[wasm_bindgen]
pub fn new_recovery() -> Result<Object, JsValue> {
    let (next, key) = ACTIVE.with_borrow(|session| {
        session.as_ref().ok_or_else(locked)?.with_new_recovery().map_err(code)
    })?;
    let (rnekey, words) = recovery(&key);
    PENDING.set(Some(next));
    object(&[("rnekey", &rnekey), ("words", &words)])
}

/// Recognize typed text without deriving a key: "code" or "recovery".
#[wasm_bindgen]
pub fn kind(text: String) -> Result<String, JsValue> {
    let text = Zeroizing::new(text);
    Ok(match credential::parse(&text).map_err(code)? {
        credential::Credential::Code(_) => "code",
        credential::Credential::Recovery(_) => "recovery",
    }.into())
}
