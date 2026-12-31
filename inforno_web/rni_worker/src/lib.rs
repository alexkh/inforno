//! The encryption worker's WASM module. Secrets stay in this instance.
//! Errors are short stable codes, never document contents.
use inforno_rni::{Change, Error, Kind, Prepared, Session, credential, inspect};
use js_sys::{Date, Object, Reflect, Uint8Array};
use std::cell::RefCell;
use wasm_bindgen::prelude::*;
use zeroize::Zeroizing;

/// The largest image that is opened. A browser module has at most 4 GiB, and
/// this one needs about three times the size of a Folio.
const MAX_IMAGE: usize = 1 << 30;

/// What waits for the page to install its Folio or store its first save.
enum Pending {
    Opened(Session),
    /// A container that is stored nowhere yet.
    New(Prepared),
    /// New credentials for the open Folio.
    Changed(Change),
}

thread_local! {
    /// The session of the open Folio.
    static ACTIVE: RefCell<Option<Session>> = const { RefCell::new(None) };
    /// It replaces ACTIVE only on commit.
    static PENDING: RefCell<Option<Pending>> = const { RefCell::new(None) };
}

fn code(error: Error) -> JsValue {
    JsValue::from_str(match error {
        Error::Format => "format",
        Error::Unsupported => "unsupported",
        Error::Size => "size",
        Error::Credential => "credential",
        Error::Locked => "wrongCode",
        Error::Damaged | Error::Compression | Error::Image => "damaged",
        Error::Author => "author",
        Error::ReadOnly => "readOnly",
        _ => "crypto",
    })
}

fn locked() -> JsValue {
    JsValue::from_str("locked")
}

/// Unix seconds, for the list of saves. Nothing is decided by them.
fn now() -> i64 {
    (Date::now() / 1000.0) as i64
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

/// A new container, access code and recovery key, held as pending.
#[wasm_bindgen]
pub fn create() -> Result<Object, JsValue> {
    let access = credential::access_code().map_err(code)?;
    let (prepared, key) = Session::create(Kind::Folio, &access).map_err(code)?;
    let (rnikey, words) = recovery(&key);
    PENDING.set(Some(Pending::New(prepared)));
    object(&[("code", &access), ("rnikey", &rnikey), ("words", &words)])
}

/// Decrypt a container. Its session stays pending until commit.
#[wasm_bindgen]
pub fn open(file: Vec<u8>, text: String) -> Result<Uint8Array, JsValue> {
    let text = Zeroizing::new(text);
    if inspect(&file, file.len() as u64).map_err(code)?.kind == Kind::Collection {
        return Err("collection".into());
    }
    let credential = credential::parse(&text).map_err(code)?;
    let (session, image) = Session::open(&file, credential.unlock(), MAX_IMAGE).map_err(code)?;
    PENDING.set(Some(Pending::Opened(session)));
    Ok(Uint8Array::from(&image[..]))
}

/// The page has installed the Folio, or stored the file.
#[wasm_bindgen]
pub fn commit() -> Result<(), JsValue> {
    ACTIVE.set(Some(match PENDING.take().ok_or_else(locked)? {
        Pending::Opened(session) => session,
        Pending::New(prepared) => prepared.stored(),
        Pending::Changed(change) => change.stored(),
    }));
    Ok(())
}

#[wasm_bindgen]
pub fn discard() {
    PENDING.take();
}

#[wasm_bindgen]
pub fn save(image: Vec<u8>) -> Result<Vec<u8>, JsValue> {
    let image = Zeroizing::new(image);
    ACTIVE.with_borrow_mut(|session| session.as_mut().ok_or_else(locked)?.save(&image, now()).map_err(code))
}

/// The first save of a new container, or one with new credentials.
#[wasm_bindgen]
pub fn save_pending(image: Vec<u8>) -> Result<Vec<u8>, JsValue> {
    let image = Zeroizing::new(image);
    PENDING.with_borrow_mut(|pending| match pending {
        Some(Pending::New(prepared)) => prepared.save(&image, now()).map_err(code),
        Some(Pending::Changed(change)) => ACTIVE.with_borrow(|session| {
            change.save(session.as_ref().ok_or_else(locked)?, &image, now()).map_err(code)
        }),
        Some(Pending::Opened(_)) | None => Err(locked()),
    })
}

/// Before a copy: take over the codes of a newer save of the same Folio, but
/// not its list of saves.
#[wasm_bindgen]
pub fn take_members(file: Vec<u8>) -> Result<(), JsValue> {
    ACTIVE.with_borrow_mut(|session| {
        session.as_mut().ok_or_else(locked)?.take_members(&file, MAX_IMAGE).map(drop).map_err(code)
    })
}

#[wasm_bindgen]
pub fn new_code() -> Result<Object, JsValue> {
    let access = credential::access_code().map_err(code)?;
    let change = ACTIVE.with_borrow(|session| {
        session.as_ref().ok_or_else(locked)?.replace_code(&access).map_err(code)
    })?;
    PENDING.set(Some(Pending::Changed(change)));
    object(&[("code", &access)])
}

#[wasm_bindgen]
pub fn new_recovery() -> Result<Object, JsValue> {
    let (change, key) = ACTIVE.with_borrow(|session| {
        session.as_ref().ok_or_else(locked)?.replace_recovery().map_err(code)
    })?;
    let (rnikey, words) = recovery(&key);
    PENDING.set(Some(Pending::Changed(change)));
    object(&[("rnikey", &rnikey), ("words", &words)])
}

/// Names the credential that opened the active Folio, or the one that replaced
/// another here last. The page may know it: everyone can read it in the file.
#[wasm_bindgen]
pub fn locator() -> Result<Vec<u8>, JsValue> {
    ACTIVE.with_borrow(|session| Ok(session.as_ref().ok_or_else(locked)?.locator().to_vec()))
}

/// Whether the credential with this locator opens the active Folio as it was
/// last saved here.
#[wasm_bindgen]
pub fn fits(locator: Vec<u8>) -> Result<bool, JsValue> {
    ACTIVE.with_borrow(|session| Ok(session.as_ref().ok_or_else(locked)?.locators().iter().any(|l| l[..] == locator)))
}

/// The same for a file, without any key. `head` is its beginning, up to
/// 1 MiB and 64 bytes, and `length` the length of the whole file.
#[wasm_bindgen]
pub fn fits_file(head: Vec<u8>, length: f64, locator: Vec<u8>) -> Result<bool, JsValue> {
    let locators = inspect(&head, length as u64).and_then(|overview| overview.locators(&head)).map_err(code)?;
    Ok(locators.iter().any(|l| l[..] == locator))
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
