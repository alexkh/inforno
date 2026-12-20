//! Transport-independent bridge between two independent wasm instances.
//! The UI owns callbacks and egui handles. Only data crosses the boundary.
use std::cell::Cell;
use serde::{Deserialize, Serialize};
use crate::chat::latex;

pub type Reply = Box<dyn FnOnce(Vec<u8>)>;
pub type Dispatch = fn(String, Reply);

thread_local! {
    pub static DISPATCH: Cell<Option<Dispatch>> = const { Cell::new(None) };
}

#[derive(Serialize, Deserialize)]
pub(crate) enum Request {
    Math(String, bool),
    Score(String, f32, f32),
}

pub(crate) fn submit(request: Request, done: impl FnOnce(Vec<u8>) + 'static) {
    let send = DISPATCH.get().expect("install the worker before drawing");
    send(serde_json::to_string(&request).unwrap(), Box::new(done));
}

// A single transferable buffer: JSON header, newline, then SVG or alpha bytes.
pub(crate) fn pack(header: impl Serialize, data: &[u8]) -> Vec<u8> {
    let mut bytes = serde_json::to_vec(&header).unwrap();
    bytes.push(b'\n');
    bytes.extend_from_slice(data);
    bytes
}

pub(crate) fn unpack<T: for<'a> Deserialize<'a>>(bytes: &[u8]) -> Option<(T, &[u8])> {
    let n = bytes.iter().position(|b| *b == b'\n')?;
    Some((serde_json::from_slice(&bytes[..n]).ok()?, &bytes[n + 1..]))
}

/// Called exclusively inside the worker. Empty replies signal failure.
pub fn render(request: &str, math_font: &'static [u8]) -> Vec<u8> {
    match serde_json::from_str(request) {
        Ok(Request::Math(source, inline)) => {
            latex::MATH_FONT.get_or_init(|| math_font);
            let Some(m) = latex::compile_math_to_svg_embedded(&source, inline) else {
                return Vec::new();
            };
            let l = m.layout;
            pack((l.size_pt.x, l.size_pt.y, l.baseline_pt, l.breaks_pt), &m.svg)
        }
        Ok(Request::Score(source, width, ppp)) => crate::score::render_web(&source, width, ppp),
        Err(_) => Vec::new(),
    }
}
