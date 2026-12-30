//! Test-only WASM module. The release site never packages examples.
use inforno_folio::{db, image};
use inforno_rni::{Kind, Session, Unlock};
use wasm_bindgen::prelude::*;

fn error(e: impl std::fmt::Display) -> JsValue {
    JsValue::from_str(&e.to_string())
}

#[wasm_bindgen]
pub fn edit(file: &[u8], code: &str, recovery: &[u8], cell: i64) -> Result<Vec<u8>, JsValue> {
    let key = recovery.try_into().map_err(error)?;
    let (mut session, plain) = Session::open(file, Unlock::Code(code), usize::MAX).map_err(error)?;
    let (_, backup) = Session::open(file, Unlock::Recovery(key), usize::MAX).map_err(error)?;
    if *plain != *backup {
        return Err("different unlock results".into());
    }
    let mut conn = image::decode(&plain).map_err(error)?;
    db::mod_msg_content(&conn, cell, "Revised").map_err(error)?;
    session.save(&image::encode(&mut conn).map_err(error)?, 0).map_err(error)
}

#[wasm_bindgen]
pub fn create(file: &[u8], code: &str) -> Result<Vec<u8>, JsValue> {
    image::decode(file).map_err(error)?;
    let (mut prepared, _) = Session::create(Kind::Folio, code).map_err(error)?;
    prepared.save(file, 0).map_err(error)
}
