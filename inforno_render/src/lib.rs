//! Inforno's chats as both apps draw them: notes and messages (Markdown,
//! tables, math, code, ABC scores), note editing, and the panes they're in.
//! The desktop app and the web app each implement `host::ChatHost` for what
//! only they can do.

rust_i18n::i18n!("locales");

pub mod chat;
pub mod chat_tree;
pub mod host;
pub mod panes;
pub mod reach;
pub mod score;
pub mod search;
pub mod search_highlight;
pub mod split_button;
pub mod view;

#[cfg(target_arch = "wasm32")]
pub mod worker;
