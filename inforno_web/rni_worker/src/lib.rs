//! The encryption worker's WASM module. Secrets stay in this instance.
//! Errors are short stable codes, never document contents.
use inforno_rni::{Change, Compared, Error, Kind, Prepared, Seen, Session, credential, inspect};
use js_sys::{Array, Date, Object, Reflect, Uint8Array};
use std::cell::RefCell;
use wasm_bindgen::prelude::*;
use zeroize::Zeroizing;

/// The largest image that is opened: no block of memory can be larger here. The worker
/// needs about three times the size of a Folio, and it is up to the browser how much of
/// its 4 GiB a module gets. If there isn't enough, this module may end, and the page
/// starts another one.
const MAX_IMAGE: usize = isize::MAX as usize;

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
        Error::OldList | Error::Other | Error::Changed => "separate",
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

/// States of a container that the page has stored, section 6 of the format. They
/// have no secrets. Bytes of another version count as nothing.
fn states(bytes: &Array) -> Vec<Seen> {
    bytes.iter().filter_map(|bytes| Seen::from_bytes(&Uint8Array::new(&bytes).to_vec()).ok()).collect()
}

fn with_active<T>(work: impl FnOnce(&Session) -> T) -> Result<T, JsValue> {
    ACTIVE.with_borrow(|session| Ok(work(session.as_ref().ok_or_else(locked)?)))
}

/// The state to remember, or undefined for a new container that has no save yet.
/// Ask right after `commit`, or once a save is stored.
#[wasm_bindgen]
pub fn seen() -> Result<Option<Vec<u8>>, JsValue> {
    with_active(|session| (!session.saves().is_empty()).then(|| session.seen().to_bytes()))
}

/// Whether the active Folio is an older or a separate version for this device:
/// `{lacks, oldList}`, or undefined. `own` is empty for an unknown place.
#[wasm_bindgen]
pub fn judge(own: Vec<u8>, newest: Array) -> Result<JsValue, JsValue> {
    let older = with_active(|session| session.judge(Seen::from_bytes(&own).ok().as_ref(), &states(&newest)))?;
    let Some(older) = older else { return Ok(JsValue::UNDEFINED) };
    let result = Object::new();
    Reflect::set(&result, &"lacks".into(), &(older.lacks as f64).into())?;
    Reflect::set(&result, &"oldList".into(), &older.old_list.into())?;
    Ok(result.into())
}

/// The newest saves of the container, now that the active Folio is one of the
/// files that this device has seen.
#[wasm_bindgen]
pub fn newest(known: Array, saved: bool) -> Result<Array, JsValue> {
    with_active(|session| {
        session.newest(&states(&known), saved).iter().map(|seen| Uint8Array::from(&seen.to_bytes()[..])).collect()
    })
}

/// Go on with a newer file of the active Folio, without a code. Its session
/// stays pending until commit. `seen` is the state that is open. A file that
/// doesn't follow it is refused.
#[wasm_bindgen]
pub fn take_over(file: Vec<u8>, seen: Vec<u8>) -> Result<Uint8Array, JsValue> {
    let seen = Seen::from_bytes(&seen).map_err(code)?;
    let (session, image) = with_active(|session| session.take_over(&file, MAX_IMAGE))?.map_err(code)?;
    if session.compare(&seen) != Compared::Fine {
        return Err("separate".into());
    }
    PENDING.set(Some(Pending::Opened(session)));
    Ok(Uint8Array::from(&image[..]))
}

/// The keys were lost and came back with a newer file, but the open document is
/// from the save `seen`.
#[wasm_bindgen]
pub fn back_to(seen: Vec<u8>) -> Result<(), JsValue> {
    let seen = Seen::from_bytes(&seen).map_err(code)?;
    ACTIVE.with_borrow_mut(|session| session.as_mut().ok_or_else(locked)?.back_to(&seen).map_err(code))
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
