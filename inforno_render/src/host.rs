//! What the chat view asks of the app it's in. The defaults are an app that
//! only shows and edits notes: no scripts, no files.

use std::path::Path;

use crate::chat::content::simple_code_block;
use crate::panes::Pane;

/// A fenced code block of a message.
#[derive(Clone, Copy)]
pub struct CodeBlock<'a> {
    pub msg_id: i64,
    /// Its place among the message's chunks: with `msg_id`, it names the block.
    pub chunk_idx: usize,
    pub code: &'a str,
    /// The file the message says this is, as written there.
    pub filepath: Option<&'a str>,
    pub mime_type: &'static str,
}

pub trait ChatHost {
    /// The note shown in an empty chat (Markdown).
    fn welcome(&self) -> String;

    /// Tells the user that something went wrong.
    fn error(&mut self, message: String);

    /// A note or the appender changed before the edit reached SQLite.
    fn draft_changed(&mut self) {}

    /// Saves a score picture (SVG or PNG) wherever the user wants it.
    fn save_score(&mut self, bytes: Vec<u8>);

    /// Whether note cells can run Rhai scripts. If not, they're shown as code.
    fn runs_scripts(&self) -> bool {
        false
    }

    /// Runs the Rhai script of a note cell and returns its output.
    fn run_script(&mut self, _code: &str) -> String {
        String::new()
    }

    /// Draws a code block, with whatever this app can do with it.
    fn code_block(&mut self, ui: &mut egui::Ui, block: &CodeBlock) {
        simple_code_block(ui, block);
    }

    /// The tooltip of a file pane's tab.
    fn file_tooltip(&self, _path: &Path) -> Option<String> {
        None
    }

    /// The contents of a file pane (`Pane::Editor`, `Pane::Merge`). An app
    /// that never opens one draws nothing.
    fn file_pane(&mut self, _ui: &mut egui::Ui, _tile_id: egui_tiles::TileId, _is_active: bool, _pane: &mut Pane) {}

    /// A pane was closed for good.
    fn pane_closed(&mut self, _tile_id: egui_tiles::TileId) {}
}
