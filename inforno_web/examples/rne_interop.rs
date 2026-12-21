//! Test-only WASM module. The release site never packages examples.
use inforno_folio::{db, image};
use inforno_rne::{Session, Unlock};
use wasm_bindgen::prelude::*;

fn error(e: impl std::fmt::Display) -> JsValue {
    JsValue::from_str(&e.to_string())
}

#[wasm_bindgen]
pub fn edit(file: &[u8], pass: &str, recovery: &[u8], cell: i64) -> Result<Vec<u8>, JsValue> {
    let key = recovery.try_into().map_err(error)?;
    let (session, plain) = Session::open(file, Unlock::Passphrase(pass)).map_err(error)?;
    let (_, backup) = Session::open(file, Unlock::Recovery(key)).map_err(error)?;
    if *plain != *backup {
        return Err("different unlock results".into());
    }
    let mut conn = image::decode(&plain).map_err(error)?;
    db::mod_msg_content(&conn, cell, "Revised").map_err(error)?;
    session
        .save(&image::encode(&mut conn).map_err(error)?)
        .map_err(error)
}

#[wasm_bindgen]
pub fn create(file: &[u8], pass: &str) -> Result<Vec<u8>, JsValue> {
    image::decode(file).map_err(error)?;
    let (session, _) = Session::create(pass).map_err(error)?;
    session.save(file).map_err(error)
}
