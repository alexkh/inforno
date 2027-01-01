use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::Sender;
use openrouter_rs::Message;
use openrouter_rs::types::Role;
use ollama_rs::generation::chat::{ChatMessage, MessageRole};
use ollama_rs::generation::images::Image;

// The Folio's own types live in `inforno_folio`, which the web app uses too.
pub use inforno_folio::types::*;

// when streaming a chat, this structure is passed to the GUI
pub enum ChatStreamEvent {
    Content(usize, String),
    Reasoning(usize, String),
    Finished(usize),
    Error(usize, String),
}

/// Sends one Content/Reasoning chunk to the GUI and wakes it up.
/// Empty chunks are skipped, same as every backend did before.
/// `event` is the variant constructor, e.g. `ChatStreamEvent::Content`.
pub(crate) fn emit_text(
    tx: &Sender<ChatStreamEvent>,
    wakeup: &(dyn Fn() + Send + Sync),
    event: fn(usize, String) -> ChatStreamEvent,
    talker_ind: usize,
    text: &str,
) {
    if text.is_empty() {
        return;
    }
    let _ = tx.send(event(talker_ind, text.to_string()));
    wakeup();
}

#[derive(Default, Clone)]
pub enum FileOp {
    #[default]
    Open,
    SaveAs,
    SaveCopy,
    Clear,
    Attach,
    OpenEditor,
    OpenEditorRight,
    OpenMerge,
    OpenMergeRight,
    ExportChat,
    ExportNotebook,
    /// An unencrypted .rno copy of an encrypted Folio, after confirmation.
    SavePlainCopy,
    /// An encrypted .rni copy of a plain Folio, which then opens.
    SaveEncryptedCopy,
    /// An unencrypted .rno copy for someone who can't change the shared .rni. It
    /// goes on there.
    OwnCopy,
    /// A folder for the "Folios" panel.
    AddFolder,
}

#[derive(Default, Clone)]
pub struct FileOpMsg {
    pub op: FileOp,
    pub cancelled: bool,
    pub path: Option<PathBuf>,
    pub attachments: Option<Vec<Attachment>>,
    pub left_content: Option<String>,
    pub right_content: Option<String>,
}

/// What a role is sent as over a backend's API, or None for a message
/// that's never sent: a notebook cell. The message builders
/// (`WireMessages`) leave out
/// whatever has no wire role, so a cell can't reach a model by any path.
pub trait WireRole<R> {
    fn wire_role(&self) -> Option<R>;
}

impl WireRole<Role> for MsgRole {
    fn wire_role(&self) -> Option<Role> {
        match self {
            MsgRole::System => Some(Role::System),
            MsgRole::Developer => Some(Role::Developer),
            MsgRole::User => Some(Role::User),
            MsgRole::Assistant => Some(Role::Assistant),
            MsgRole::Tool => Some(Role::Tool),
            MsgRole::Cell => None,
        }
    }
}

/// Ollama has no developer role, so a developer message goes as system.
impl WireRole<MessageRole> for MsgRole {
    fn wire_role(&self) -> Option<MessageRole> {
        match self {
            MsgRole::System => Some(MessageRole::System),
            MsgRole::Developer => Some(MessageRole::System),
            MsgRole::User => Some(MessageRole::User),
            MsgRole::Assistant => Some(MessageRole::Assistant),
            MsgRole::Tool => Some(MessageRole::Tool),
            MsgRole::Cell => None,
        }
    }
}

/// The attachments stored as JSON in `msg.details`; none if it doesn't parse.
fn attachments(msg: &ChatMsg) -> Vec<Attachment> {
    msg.details
        .as_deref()
        .and_then(|details| serde_json::from_str(details).ok())
        .unwrap_or_default()
}

/// `msg` as Ollama gets it: text attachments appended, images passed
/// separately. None for a message that's never sent (`WireRole`).
fn ollama_message(msg: &ChatMsg) -> Option<ChatMessage> {
    let role: MessageRole = msg.msg_role.wire_role()?;
    let mut full_content = msg.content.clone();
    let mut images = Vec::new();

    for att in attachments(msg) {
        if att.mime_type.starts_with("text/") {
            full_content.push_str(&format!("\n\n--- File: {} ---\n", att.filename));
            full_content.push_str(&att.content);
        } else if att.mime_type.starts_with("image/") {
            images.push(Image::from_base64(&att.content));
        }
    }

    Some(ChatMessage {
        role,
        content: full_content,
        tool_calls: vec![],
        images: if images.is_empty() { None } else { Some(images) },
        thinking: msg.reasoning.clone(),
    })
}

/// `msg` as OpenRouter gets it: text attachments appended, images as
/// Markdown data URIs. None for a message that's never sent (`WireRole`).
fn openrouter_message(msg: &ChatMsg) -> Option<Message> {
    let role: Role = msg.msg_role.wire_role()?;
    let mut full_content = msg.content.clone();

    for att in attachments(msg) {
        if att.mime_type.starts_with("text/") {
            full_content.push_str(&format!("\n\n--- File: {} ---\n", att.filename));
            full_content.push_str(&att.content);
        } else if att.mime_type.starts_with("image/") {
            full_content.push_str(&format!(
                "\n\n![{}](data:{};base64,{})\n",
                att.filename, att.mime_type, att.content
            ));
        }
    }

    let mut out = Message::new(role, full_content);
    out.name = msg.name.clone();
    Some(out)
}

/// A talker's history as each backend gets it, leaving out whatever is never
/// sent (`WireRole`). Empty if there's no talker at `talker_ind`.
pub trait WireMessages {
    fn to_openrouter_messages(&self, talker_ind: usize) -> Vec<Message>;
    fn to_ollama_messages(&self, talker_ind: usize) -> Vec<ChatMessage>;
}

impl WireMessages for Chat {
    fn to_openrouter_messages(&self, talker_ind: usize) -> Vec<Message> {
        self.talker_msgs(talker_ind).filter_map(openrouter_message).collect()
    }

    fn to_ollama_messages(&self, talker_ind: usize) -> Vec<ChatMessage> {
        self.talker_msgs(talker_ind).filter_map(ollama_message).collect()
    }
}

#[derive(Debug, Default)]
pub struct DbOpenrModel {
    pub id: i64,
    pub provider: String,
    pub model_id: String,
    pub name: String,
    pub description: String,
    pub context_length: f64,
    pub price_prompt: Option<f64>,
    pub price_completion: Option<f64>,
    pub price_image: Option<f64>,
    pub details: Option<String>,
    pub ts_model: Option<String>,
}

#[derive(Debug, Default)]
pub struct DbOllamaModel {
    pub id: i64,
    pub name: String,
    pub size: i64,
    pub url: Option<String>,
    pub variants: Vec<(String, String)>, // (token size, size)
    pub category: Option<String>,
    pub summary: Option<String>,
    pub ts_model: Option<String>,
    pub ts_updated: Option<String>,
}

#[derive(Default, Clone)] // Clone allows easy passing to threads
pub struct OllamaDownloading {
    pub progress: f32,       // 0.0 to 1.0
    pub status_text: String, // e.g. "pulling sha256..."
    pub progress_text: String,
    pub is_downloading: bool,
    pub error_msg: Option<String>,
	pub abort_flag: Arc<AtomicBool>,
}

#[derive(Default, Clone, serde::Deserialize, serde::Serialize)]
pub struct ChatQue {
    pub talker_ind: usize,
    pub preset: ModelPreset,
    pub chat: Arc<Chat>,
}

#[derive(Default, serde::Deserialize, serde::Serialize)]
pub struct ChatResp {
    pub chat_msg: ChatMsg,
}

// helper function for displaying file sizes
pub fn format_bytes(bytes: u64) -> String {
    const GB: u64 = 1024 * 1024 * 1024;
    const MB: u64 = 1024 * 1024;

    if bytes >= GB {
        format!("{:.2} GB", bytes as f64 / GB as f64)
    } else {
        format!("{:.2} MB", bytes as f64 / MB as f64)
    }
}

pub async fn run_chat_stream_router(
    query: ChatQue,
    tx: Sender<ChatStreamEvent>,
    wakeup: Arc<dyn Fn() + Send + Sync>,
    abort_flag: Arc<AtomicBool>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    // Default to streaming unless explicitly set to false
    let use_streaming = query.preset.options.stream.unwrap_or(true);

    match query.preset.chat_router {
        ChatRouter::Openrouter => {
            if use_streaming {
                crate::openr::do_openr_chat_stream(query, tx, wakeup, abort_flag).await
            } else {
                crate::openr::do_openr_chat_sync(query, tx, wakeup, abort_flag).await
            }
        }
        ChatRouter::Ollama => {
            if use_streaming {
                crate::ollama::do_ollama_chat_stream(query, tx, wakeup, abort_flag).await
            } else {
                crate::ollama::do_ollama_chat_sync(query, tx, wakeup, abort_flag).await
            }
        }
        // Nothing to send: `submit_prompt` doesn't even start a stream for
        // a Manual talker.
        ChatRouter::Manual => Ok(()),
    }
}

pub fn core_test() {
    println!("Core is linked!");
}

