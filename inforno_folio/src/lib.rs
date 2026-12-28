//! What the desktop app and the web app share about a Folio: its types, its
//! database, and how a message is split into Markdown and code. No GUI, no
//! files, no network, no threads: it builds for wasm32-unknown-unknown too.

pub mod db;
pub mod image;
pub mod names;
pub mod parsing;
pub mod rhai_check;
pub mod search;
pub mod types;
