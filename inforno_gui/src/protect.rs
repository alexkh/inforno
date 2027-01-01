//! Encrypted Folios in the desktop app: unlocking, autosave, locking,
//! credentials and explicit plain or encrypted copies. The decrypted Folio is
//! an in-memory connection; `inforno_core::db::protected` writes the files.
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, atomic::{AtomicBool, Ordering}, mpsc::{Receiver, TryRecvError, channel}},
    time::{Duration, Instant},
};
use eframe::egui;
use inforno_core::common::FileOp;
use inforno_core::db::protected::{self, Identity, Newer, Older, OpenError, Pending, Protected, ProtectedError, Role, Standing, is_memory};
use inforno_core::db::{connect_folio_db, folios_dir, versions::Memory};
use inforno_core::device_unlock::{Credential, Kind};
use inforno_render::view::Changed;
use rusqlite::Connection;
use rust_i18n::t;
use zeroize::{Zeroize, Zeroizing};
use crate::device_unlock::{self, Action, Device, News, Remember, SavedList, Target};
use crate::state::State;

/// Save this long after the last change. Model replies and typing in quick
/// succession become one save.
const QUIET: Duration = Duration::from_secs(2);
const RETRY: Duration = Duration::from_secs(10);

type SaveResult = Result<(), (bool, String)>;

/// What a failure means to the person, in their language. Never contents.
pub fn describe(error: &ProtectedError) -> String {
    use protected::RniError as E;
    match error {
        ProtectedError::Conflict => t!("protect_err_conflict").into(),
        ProtectedError::SameFile => t!("protect_err_same_file").into(),
        ProtectedError::Collection => t!("protect_err_collection").into(),
        ProtectedError::Older => t!("older_unsaved").into(),
        ProtectedError::Coauthors => t!("protect_err_coauthors").into(),
        ProtectedError::Rni(E::NotOwner) => t!("protect_err_not_owner").into(),
        ProtectedError::Rni(E::Changed) => t!("protect_changed_meanwhile").into(),
        ProtectedError::Rni(E::Ended) => t!("protect_err_ended").into(),
        ProtectedError::Rni(E::Locked) => t!("protect_err_auth").into(),
        ProtectedError::Rni(E::Credential) => t!("protect_err_credential").into(),
        ProtectedError::Rni(E::Size | E::Damaged | E::Compression | E::Image) => t!("protect_err_damaged").into(),
        ProtectedError::Rni(E::Author) => t!("protect_err_author").into(),
        ProtectedError::Rni(E::ReadOnly) => t!("protect_err_read_only").into(),
        ProtectedError::Rni(E::Unsupported) => t!("protect_err_newer").into(),
        ProtectedError::Rni(E::Format) => t!("protect_err_format").into(),
        ProtectedError::Rni(_) => t!("protect_err_crypto").into(),
        ProtectedError::Folio(OpenError::Memory) => t!("protect_err_memory").into(),
        ProtectedError::Sqlite(e) if is_memory(e) => t!("protect_err_memory").into(),
        ProtectedError::Folio(e) => t!("protect_err_folio", detail = e.to_string()).into(),
        ProtectedError::Io(e) => t!("protect_err_io", detail = e.to_string()).into(),
        ProtectedError::Sqlite(e) => t!("protect_err_io", detail = e.to_string()).into(),
    }
}

fn failure(error: ProtectedError) -> (bool, String) {
    (matches!(error, ProtectedError::Conflict), describe(&error))
}

/// A Folio that was just opened or created, compared with what this device
/// remembers. Reads and writes a file, so not on the UI thread if possible.
pub fn known((conn, folio): (Connection, Protected)) -> (Connection, Protected) {
    (conn, folio.known_to(Memory::of_this_device()))
}

/// What is written on a thread of its own. The open Folio stays usable meanwhile.
enum Work {
    /// Autosave
    Save,
    /// Save As: the Folio goes on in this file.
    As(PathBuf),
    /// Save a Copy. What isn't saved yet goes into the Folio's own file first.
    Copy(PathBuf),
    /// A copy that isn't encrypted
    Plain(PathBuf),
    /// The same for someone who can't change the file. They go on in it.
    Own(PathBuf),
}

struct Job {
    work: Work,
    /// The generation that is written.
    generation: u64,
    /// The notes that it brings into the file, see `ChatView::changed`.
    notes: Changed,
    rx: Receiver<Outcome>,
}

struct Outcome {
    /// Whether the Folio's own file has it now, if that was tried.
    saved: Option<SaveResult>,
    /// What became of the copy: which container the open Folio is in now, the
    /// role there, and whether it has other credentials than before.
    copy: Result<Option<(Identity, Role, bool)>, String>,
}

impl Outcome {
    fn saved(result: SaveResult) -> Self {
        Self { saved: Some(result), copy: Ok(None) }
    }
}

/// Why what is open can't go on with its file, not even without changes here.
#[derive(Clone, Copy, PartialEq)]
enum Cut {
    /// The person isn't a coauthor there any more, or it looks like it.
    Ended,
    /// For a reader: the file isn't a later version of this one. For anyone else
    /// that is a conflict.
    Apart,
}

/// What the strip under the menu bar is about.
#[derive(Clone, Copy, PartialEq)]
struct Strip {
    cut: Option<Cut>,
    /// Something here is not in the file.
    changes: bool,
    outdated: bool,
}

/// The open encrypted Folio and its save state.
pub struct Protection {
    /// Whoever writes keeps this locked, so the UI thread must not wait for it while
    /// a job runs.
    folio: Arc<Mutex<Protected>>,
    path: PathBuf,
    identity: Identity,
    /// The connection's change counter when last looked at.
    seen: u64,
    /// Bumped on every change. `saved` is the generation on disk.
    generation: u64,
    saved: u64,
    changed: Instant,
    job: Option<Job>,
    /// Copies that wait for the job before them.
    asked: VecDeque<Work>,
    pub problem: Option<String>,
    /// Another program replaced the file. Autosave stops until Save As.
    conflict: bool,
    /// An older or separate version. Autosave waits until the person continues
    /// from it.
    older: Option<Older>,
    /// What the person may do in the container.
    role: Role,
    nickname: String,
    cut: Option<Cut>,
    /// For a reader with changes: the file has a newer version by now.
    outdated: bool,
    /// The generation that is in a plain copy, if nothing goes into the file.
    kept: Option<u64>,
    /// The strip for someone who can't change the file, if it is there.
    strip: Option<Strip>,
    /// With changes here: what a newer file says about the person.
    standing: Option<Receiver<Option<Standing>>>,
    /// The changes here are given up. `newer` brings what is in the file.
    dropping: bool,
    /// Someone else has saved, and what they saved, once it has been read.
    outside: Option<Arc<AtomicBool>>,
    newer: Option<Receiver<Result<Option<(Connection, Newer)>, ProtectedError>>>,
    retry: Option<Instant>,
    /// The window asked to close and waits for the last save.
    closing: bool,
    /// The person chose to quit without saving.
    discard: bool,
}

impl Protection {
    pub fn new(folio: Protected, conn: &Connection) -> Self {
        Self {
            older: folio.older(),
            role: folio.role(),
            nickname: folio.nickname().to_owned(),
            cut: None,
            outdated: false,
            kept: None,
            strip: None,
            standing: None,
            dropping: false,
            outside: None,
            newer: None,
            path: folio.path().to_owned(),
            identity: folio.identity(),
            folio: Arc::new(Mutex::new(folio)),
            seen: conn.total_changes(),
            generation: 0,
            saved: 0,
            changed: Instant::now(),
            job: None,
            asked: VecDeque::new(),
            problem: None,
            conflict: false,
            retry: None,
            closing: false,
            discard: false,
        }
    }

    pub fn path(&self) -> PathBuf {
        self.path.clone()
    }

    fn identity(&self) -> Identity {
        self.identity.clone()
    }

    /// Something is being written, or is about to be.
    fn working(&self) -> bool {
        self.job.is_some() || !self.asked.is_empty()
    }

    /// Write down what the file has now, on a thread of its own.
    fn remember(&self) {
        let folio = self.folio.clone();
        std::thread::spawn(move || folio.lock().unwrap().remember());
    }

    fn dirty(&self) -> bool {
        self.generation != self.saved
    }

    /// Nothing goes from here into the file: the person may only read it, or their
    /// access has ended. What someone was typing by then stays in this window, and they
    /// can go on with it there. Everyone else is in the reading mode.
    pub fn local(&self) -> bool {
        self.role == Role::Reader || self.cut.is_some()
    }

    /// A reader with nothing of their own in this window.
    pub fn reads_only(&self) -> bool {
        self.role == Role::Reader && self.cut.is_none() && !self.dirty()
    }

    /// Whether `path` is in the folder of the shared file, or in one below it. Inforno's
    /// own folder is below a file that is right in the home folder, but nobody syncs it
    /// with that.
    fn is_beside(&self, path: &Path) -> bool {
        let folder = |path: &Path| std::path::absolute(path).ok().and_then(|p| {
            let folder = p.parent()?;
            Some(folder.canonicalize().unwrap_or_else(|_| folder.to_owned()))
        });
        let (Some(there), Some(shared)) = (folder(path), folder(&self.path)) else { return false };
        let own = folios_dir().map(|own| own.canonicalize().unwrap_or(own));
        there.starts_with(&shared) && !own.is_some_and(|own| there.starts_with(&own) && !shared.starts_with(&own))
    }

    /// Whether something would be lost with this window.
    fn unsaved(&self) -> bool {
        (self.dirty() || self.cut.is_some()) && !(self.local() && self.kept == Some(self.generation))
    }

    /// Why a Folio with local changes stays open.
    fn only_here(&self) -> String {
        if self.cut.is_some() { t!("cut_unsaved") } else { t!("reader_unsaved") }.into()
    }

    /// There are changes here, so what is open can't go on with the file. But the
    /// person can have another role there by now, or none.
    fn stand(&mut self, standing: Standing) {
        let was_local = self.local();
        self.cut = if standing.role.is_none() { Some(Cut::Ended) } else { None };
        self.role = standing.role.unwrap_or(self.role);
        self.outdated = standing.newer;
        if self.local() {
            // It was no ordinary conflict. Save As wouldn't help.
            (self.conflict, self.problem, self.retry) = (false, None, None);
        } else if was_local && standing.newer {
            // They may save again, but what was changed here follows an older version.
            (self.conflict, self.problem) = (true, Some(t!("protect_err_conflict").into()));
        }
    }

    fn observe(&mut self, conn: &Connection) {
        let changes = conn.total_changes();
        if changes != self.seen {
            self.seen = changes;
            self.touch();
        }
    }

    /// Mark a change the counter does not see, such as dropped tables.
    pub fn touch(&mut self) {
        self.generation += 1;
        self.changed = Instant::now();
    }

    fn finish(&mut self, generation: u64, result: SaveResult) {
        match result {
            Ok(()) => {
                self.saved = generation;
                self.problem = None;
                self.retry = None;
            }
            Err((conflict, message)) => {
                self.conflict |= conflict;
                self.problem = Some(message);
                self.retry = Some(Instant::now() + RETRY);
            }
        }
    }
}

/// Start `work` on a thread of its own. Only the image is copied here, because the
/// connection belongs to this thread. What can't be started is refused right away.
fn begin(state: &mut State, work: Work, ctx: Option<egui::Context>) -> Result<(), String> {
    let Some(p) = state.protection.as_mut() else { return Ok(()) };
    p.observe(&state.view.db_conn);
    let (generation, dirty) = (p.generation, p.dirty());
    let copy = matches!(work, Work::Copy(_));
    if copy && p.cut.is_some() {
        return Err(p.only_here());
    }
    // A reader gets the file as it is.
    let dirty = dirty && !p.local();
    if copy && dirty {
        if p.conflict {
            return Err(p.problem.clone().unwrap_or_else(|| t!("protect_err_conflict").into()));
        }
        if p.older.is_some() {
            return Err(t!("older_unsaved").into());
        }
    }
    let image = if copy && !dirty { None } else {
        match protected::image_of(&mut state.view.db_conn) {
            Ok(image) => Some(image),
            Err(e) if matches!(work, Work::Save) => {
                p.finish(generation, Err(failure(e)));
                return Ok(());
            }
            Err(e) => return Err(describe(&e)),
        }
    };
    let (tx, rx) = channel();
    let folio = p.folio.clone();
    let to = match &work {
        Work::Save => None,
        Work::As(path) | Work::Copy(path) | Work::Plain(path) | Work::Own(path) => Some(path.clone()),
    };
    let plain = matches!(work, Work::Plain(_) | Work::Own(_));
    std::thread::spawn(move || {
        let save = |folio: &mut Protected| image.as_ref().map(|image| folio.save(image).map_err(failure));
        let outcome = match (&to, &image) {
            (Some(path), Some(image)) if plain => Outcome {
                saved: None,
                copy: protected::store_plain(path, image).map(|()| None).map_err(|e| describe(&e)),
            },
            (Some(path), Some(image)) if !copy => {
                let mut folio = folio.lock().unwrap();
                let moved = folio.save_as(path, image).map(|changed| Some((folio.identity(), folio.role(), changed)));
                Outcome { saved: None, copy: moved.map_err(|e| describe(&e)) }
            }
            (Some(path), _) => {
                let mut folio = folio.lock().unwrap();
                match save(&mut folio) {
                    Some(Err(e)) => Outcome { copy: Err(e.1.clone()), saved: Some(Err(e)) },
                    saved => Outcome { saved, copy: folio.save_copy(path).map(|()| None).map_err(|e| describe(&e)) },
                }
            }
            (None, _) => Outcome::saved(save(&mut folio.lock().unwrap()).unwrap_or(Ok(()))),
        };
        let _ = tx.send(outcome);
        if let Some(ctx) = ctx {
            ctx.request_repaint();
        }
    });
    // A copy of the file as it is, or a plain one, brings nothing into the file.
    let notes = if plain || !dirty && copy { None } else { state.view.changed.replace(Changed::new()) };
    p.job = Some(Job { work, generation, notes: notes.unwrap_or_default(), rx });
    Ok(())
}

/// What `job` has done. An error is about a copy. That the Folio itself couldn't be
/// saved is in `problem`.
fn collect(state: &mut State, job: Job, outcome: Option<Outcome>) -> Result<(), String> {
    let Some(p) = state.protection.as_mut() else { return Ok(()) };
    let filed = outcome.as_ref().is_some_and(|o| match o.saved {
        Some(ref saved) => saved.is_ok(),
        None => o.copy.is_ok(),
    });
    if !filed {
        state.view.not_filed(job.notes);
    }
    let Some(Outcome { saved, copy }) = outcome else {
        // The thread is gone. Autosave tries again by itself.
        return if matches!(job.work, Work::Save) { Ok(()) } else { Err(t!("save_stopped").into()) };
    };
    if let Some(saved) = saved {
        p.finish(job.generation, saved);
    }
    match (copy?, job.work) {
        (Some((identity, role, changed)), Work::As(path)) => {
            p.conflict = false;
            p.older = None;
            (p.role, p.cut, p.outdated) = (role, None, false);
            // They were about the old file.
            (p.newer, p.standing) = (None, None);
            p.identity = identity;
            p.path = path.clone();
            p.finish(job.generation, Ok(()));
            state.folio = path;
            // The reading mode was for the old file.
            if role != Role::Reader {
                state.view.set_reading(false).map_err(|e| state.view.why(&e))?;
            }
            // Other credentials may have come with it.
            state.protect_ui.device = Device::default();
            if changed {
                // Anything prepared earlier would bring the old ones back.
                state.protect_ui.preparing = None;
                state.protect_ui.credentials = None;
                // Only the owner can make new codes.
                state.protect_ui.notice = Some(if role == Role::Owner { t!("protect_save_as_changed") }
                    else { t!("save_as_newer_list") }.into());
            }
        }
        (_, Work::Plain(path)) => {
            p.kept = Some(job.generation);
            state.protect_ui.notice = Some(t!("protect_plain_saved", path = path.display().to_string()).into());
        }
        (_, Work::Own(path)) => {
            p.observe(&state.view.db_conn);
            if p.generation != job.generation {
                // Something was typed meanwhile, and the copy needs it.
                p.asked.push_front(Work::Own(path));
                return Ok(());
            }
            go_on_in(state, path)?;
        }
        _ => {}
    }
    Ok(())
}

/// Go on in `path`, an exact copy of the open Folio that isn't encrypted. Tabs and what
/// is being typed stay as they are, because every ID is the same.
fn go_on_in(state: &mut State, path: PathBuf) -> Result<(), String> {
    let conn = connect_folio_db(&path).map_err(|e| e.to_string())?;
    state.view.replace_conn(conn)
        .and_then(|()| state.view.set_reading(false))
        .map_err(|e| state.view.why(&e))?;
    (state.view.changed, state.view.only_here) = (None, false);
    state.protection = None;
    state.protect_ui = ProtectUi {
        news: Some(News::new(t!("own_plain_done", path = path.display().to_string()), false)),
        ..Default::default()
    };
    // The copy isn't one of the Realm's Folios.
    if let Some(realm) = state.perma.active_realm_name.lock().unwrap().take() {
        (state.active_realm, state.project_root, state.active_workspace_name) = (None, None, None);
        state.realm_legacy_keys.clear();
        state.error_msg = Some(t!("realm_closed_unlisted", realm = realm, duty = crate::chat_host::GUI_DUTY,
            path = path.display().to_string()).into());
    }
    state.folio = path;
    state.is_in_home_folio = false;
    Ok(())
}

/// Wait until everything is written that was begun or asked for. Only for moments that
/// must not race it. An error is about a copy that was asked for.
fn settle(state: &mut State) -> Result<(), String> {
    let mut result = Ok(());
    while let Some(p) = state.protection.as_mut() {
        let done = if let Some(job) = p.job.take() {
            let outcome = job.rx.recv().ok();
            collect(state, job, outcome)
        } else if let Some(work) = p.asked.pop_front() {
            begin(state, work, None)
        } else {
            break;
        };
        result = result.and(done);
    }
    result
}

/// A copy that failed. The window stays open, or nobody would see it.
fn copy_failed(state: &mut State, message: String) {
    if let Some(p) = state.protection.as_mut() {
        p.closing = false;
    }
    state.error_msg = Some(message);
}

/// The prompt for a locked Folio. The typed text is wiped when it is gone.
pub struct UnlockPrompt {
    pub path: PathBuf,
    pub open: bool,
    /// Put the cursor in the field once, when the prompt appears.
    pub focus: bool,
    text: String,
    show: bool,
    error: Option<String>,
    job: Option<UnlockJob>,
    /// What is saved on this device for this file, if anything.
    device: Device,
    /// Whether to save what is typed now.
    remember: Remember,
    /// Open it in the reading mode, whoever unlocks it.
    pub reading: bool,
}

struct UnlockJob {
    /// None: the file has got other credentials than the saved one.
    rx: Receiver<Result<(Connection, Protected), Option<String>>>,
    /// With what is saved, not with what was typed.
    one_click: bool,
    /// What to save on this device once the Folio is open, and until when.
    save: Option<(Credential, Option<u64>)>,
}

impl UnlockPrompt {
    pub fn new(path: PathBuf, reading: bool) -> Self {
        Self {
            path,
            reading,
            open: true,
            focus: true,
            text: String::new(),
            show: false,
            error: None,
            job: None,
            device: Device::default(),
            remember: Remember::default(),
        }
    }
}

impl Drop for UnlockPrompt {
    fn drop(&mut self) {
        self.text.zeroize();
    }
}

enum Purpose {
    /// Encrypt the open plain Folio into a new file and switch to it.
    Copy(PathBuf),
    /// Encrypt the open encrypted Folio into a new file with a data key of
    /// its own, and switch to it.
    NewKeys(PathBuf),
    Code,
    Recovery,
}

impl Purpose {
    /// What the open Folio gets a new one of, in place of the old one.
    fn replaces(&self) -> Option<Kind> {
        match self {
            Purpose::Code => Some(Kind::Code),
            Purpose::Recovery => Some(Kind::Recovery),
            Purpose::Copy(_) | Purpose::NewKeys(_) => None,
        }
    }
}

struct Credentials {
    purpose: Purpose,
    pending: Pending,
    shown: bool,
    stored: bool,
    /// Keep one-click unlock with the new access code or recovery key. Asked
    /// only where it uses the old one.
    keep_device: bool,
}

#[derive(Default)]
pub struct ProtectUi {
    pub unlock: Option<UnlockPrompt>,
    preparing: Option<(Purpose, Receiver<Result<Pending, String>>)>,
    credentials: Option<Credentials>,
    confirm_plain: bool,
    confirm_lock: bool,
    /// Someone's own copy would go beside the shared file, unencrypted.
    beside: Option<PathBuf>,
    pub notice: Option<String>,
    /// What is saved on this device for the open Folio, if anything.
    device: Device,
    saved_list: SavedList,
    news: Option<News>,
}

/// Once per frame: notice changes, autosave, collect results, guard closing.
pub fn tick(ctx: &egui::Context, state: &mut State) {
    poll_windows(ctx, state);
    let close_requested = ctx.input(|i| i.viewport().close_requested());
    let Some(p) = state.protection.as_mut() else { return };
    p.observe(&state.view.db_conn);
    let outcome = match p.job.as_ref().map(|job| job.rx.try_recv()) {
        None | Some(Err(TryRecvError::Empty)) => None,
        Some(result) => Some(result.ok()),
    };
    let closing = p.closing;
    if let Some(outcome) = outcome
        && let Some(job) = p.job.take()
        && let Err(message) = collect(state, job, outcome)
    {
        copy_failed(state, message);
    }
    if closing && state.protection.is_none() {
        ctx.send_viewport_cmd(egui::ViewportCommand::Close); // it waited for that copy
    }
    go_on(ctx, state);
    let Some(p) = state.protection.as_mut() else { return };
    if p.closing && p.local() {
        p.problem = p.unsaved().then(|| p.only_here());
    } else if p.closing && p.older.is_some() && p.dirty() {
        p.problem = Some(t!("older_unsaved").into());
    }
    let now = Instant::now();
    let due = p.closing || (p.changed + QUIET <= now && p.retry.is_none_or(|t| t <= now));
    let next = if p.job.is_some() {
        None
    } else if let Some(asked) = p.asked.pop_front() {
        Some(asked)
    } else {
        (p.dirty() && !p.local() && !p.conflict && p.older.is_none() && due && !(p.closing && p.problem.is_some())).then_some(Work::Save)
    };
    if let Some(work) = next
        && let Err(message) = begin(state, work, Some(ctx.clone()))
    {
        copy_failed(state, message);
    }
    let Some(p) = state.protection.as_mut() else { return };
    if close_requested && !p.discard && (p.unsaved() || p.working()) {
        ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        p.closing = true;
        // One more attempt, unless another program owns the file now: then
        // the close dialog offers Save As instead.
        if !p.conflict {
            p.problem = None;
            p.retry = None;
        }
    }
    if p.closing && !p.working() && (!p.unsaved() || p.discard) {
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }
    if p.dirty() && !p.local() || p.working() {
        ctx.request_repaint_after(Duration::from_millis(500));
    }
    // The notes say themselves which of them the file hasn't got.
    state.view.changed.get_or_insert_default();
    state.view.only_here = p.local();
    crate::reading::tick(state);
}

/// Another window, program or device has saved. While nothing here is unsaved,
/// show the new version, as `watch` does for a plain Folio. It needs no code. If
/// something is, find out whether the person has another role by now.
fn go_on(ctx: &egui::Context, state: &mut State) {
    let Some(p) = state.protection.as_mut() else { return };
    let working = p.working();
    let outside = p.outside.get_or_insert_with(|| {
        let ctx = ctx.clone();
        protected::watch(&p.folio, move || ctx.request_repaint())
    }).clone();
    match p.standing.as_ref().map(Receiver::try_recv) {
        None => {}
        Some(Err(TryRecvError::Empty)) => return,
        Some(result) => {
            p.standing = None;
            // None: gone, damaged, or a version that this one doesn't lead to.
            // Saving finds out, and a reader has only their own changes to lose.
            if let Ok(Some(standing)) = result {
                p.stand(standing);
            }
        }
    }
    // A reply that is being written exists only here. The rest is shown after it.
    let waits = working || state.chat_streaming_state.streaming;
    let busy = !p.dropping && (p.dirty() || p.conflict) || waits;
    let Some(rx) = &p.newer else {
        if !waits && (p.dropping || outside.swap(false, Ordering::Acquire)) {
            let (folio, ctx, dropping) = (p.folio.clone(), ctx.clone(), p.dropping);
            if busy {
                let (tx, rx) = channel();
                std::thread::spawn(move || {
                    let _ = tx.send(folio.lock().unwrap().standing());
                    ctx.request_repaint();
                });
                p.standing = Some(rx);
            } else {
                let (tx, rx) = channel();
                std::thread::spawn(move || {
                    let folio = folio.lock().unwrap();
                    let _ = tx.send(if dropping { folio.again().map(Some) } else { folio.newer() });
                    ctx.request_repaint();
                });
                p.newer = Some(rx);
            }
        }
        return;
    };
    let result = match rx.try_recv() {
        Err(TryRecvError::Empty) => return,
        Err(TryRecvError::Disconnected) => Ok(None),
        Ok(result) => result,
    };
    p.newer = None;
    match result {
        // Something was changed here meanwhile: look again, with that in mind.
        _ if busy => outside.store(true, Ordering::Release),
        // The save that is open here is in the file again.
        Ok(None) => p.cut = None,
        Ok(Some((conn, newer))) => {
            let changed = {
                let mut folio = p.folio.lock().unwrap();
                let changed = folio.go_on(newer);
                (p.identity, p.role, p.older) = (folio.identity(), folio.role(), folio.older());
                p.nickname = folio.nickname().to_owned();
                changed
            };
            (p.cut, p.outdated, p.kept) = (None, false, None);
            if std::mem::take(&mut p.dropping) {
                (p.saved, p.conflict, p.problem) = (p.generation, false, None);
                state.view.drop_typed();
            }
            state.view.changed = Some(Changed::new()); // all as in the file
            p.seen = conn.total_changes();
            p.remember();
            if let Err(e) = state.view.replace_conn(conn) {
                state.error_msg = Some(state.view.why(&e));
            }
            if changed {
                let windows = &mut state.protect_ui;
                windows.device = Device::default();
                // Prepared for the codes from before. They would come back.
                if windows.preparing.take().is_some() | windows.credentials.take().is_some() {
                    windows.notice = Some(t!("protect_changed_meanwhile").into());
                }
            }
            if let Err(e) = state.view.reload_changed() {
                state.error_msg = Some(t!("watch_failed", detail = e.to_string()).into());
            }
        }
        // It only looks as if their access has ended, so nothing is deleted.
        Err(ProtectedError::Rni(protected::RniError::Ended)) => (p.cut, p.dropping) = (Some(Cut::Ended), false),
        // Not a later version of this one. What is open is in no file any more,
        // so it counts as not saved.
        Err(ProtectedError::Conflict) if p.local() => (p.cut, p.dropping) = (Some(Cut::Apart), false),
        Err(e @ ProtectedError::Conflict) => {
            p.touch();
            p.conflict = true;
            p.problem = Some(describe(&e));
        }
        Err(e) if p.dropping => {
            p.dropping = false;
            state.error_msg = Some(describe(&e));
        }
        // Damaged, gone, or not complete yet. Saving finds out if it stays so.
        Err(_) => {}
    }
}

/// Strip under the menu bar for someone who can't change the file, because they may only
/// read it or aren't a coauthor any more. It leads to a copy of their own.
fn local_banner(ui: &mut egui::Ui, state: &mut State) {
    let typed = state.view.has_typed();
    let Some(p) = &mut state.protection else { return };
    // It moves everything below it, so not between pressing a button and releasing it.
    if !ui.input(|i| i.pointer.any_down()) {
        let strip = p.local().then(|| Strip { cut: p.cut, changes: p.dirty() || typed, outdated: p.outdated });
        if p.strip != strip {
            p.strip = strip;
            ui.ctx().request_repaint(); // it finds out its height only while it's drawn
        }
    }
    let Some(Strip { cut, changes, outdated }) = p.strip else { return };
    let ready = !p.working() && !p.dropping && !state.chat_streaming_state.streaming;
    let (mut go, mut own, mut leave) = (false, false, false);
    egui::Panel::top("local_banner").show(ui, |ui| {
        if state.is_modal_open {
            ui.disable();
        }
        ui.horizontal_wrapped(|ui| {
            match cut {
                Some(Cut::Ended) => { ui.label(t!("protect_err_ended")); }
                Some(Cut::Apart) => { ui.label(t!("reader_apart")); }
                None if changes => { ui.label(t!("reader_changes")); }
                None => {}
            }
            go = ui.add_enabled(ready, egui::Button::new(t!("own_plain_btn"))).on_hover_text(t!("own_plain_tooltip")).clicked();
            ui.weak(t!("own_plain_remark"));
            own = ui.button(t!("own_copy_btn")).on_hover_text(t!("own_copy_tooltip")).clicked();
            if cut.is_some() || changes {
                let label = if cut.is_some() { t!("cut_close") } else { t!("reader_drop") };
                leave = ui.add_enabled(ready, egui::Button::new(label)).clicked();
                ui.weak(t!("no_undo"));
            }
            // At the end, so that no button moves when it appears.
            if cut.is_none() && outdated {
                ui.label(t!("reader_outdated"));
            }
        });
    });
    if go {
        crate::save_folio::dialog(state, FileOp::OwnCopy);
    }
    if own {
        crate::save_folio::dialog(state, FileOp::SaveEncryptedCopy);
    }
    let Some(p) = state.protection.as_mut().filter(|_| leave) else { return };
    if cut.is_some() {
        p.observe(&state.view.db_conn);
        p.kept = Some(p.generation);
        lock(state);
    } else {
        p.dropping = true;
    }
}

/// Strip under the menu bar while an older or separate version is open.
pub fn banner(ui: &mut egui::Ui, state: &mut State) {
    local_banner(ui, state);
    let Some(p) = state.protection.as_mut() else { return };
    let Some(older) = p.older else { return };
    let mut go = false;
    // A copy that is being written keeps the Folio locked.
    let ready = !p.working();
    egui::Panel::top("older_version_banner").show(ui, |ui| {
        if state.is_modal_open {
            ui.disable();
        }
        ui.horizontal_wrapped(|ui| {
            ui.label(t!("older_what", date = device_unlock::local_time(older.lacks)));
            if older.old_list {
                ui.label(t!("older_codes"));
            }
            go = ui.add_enabled(ready, egui::Button::new(t!("older_continue"))).clicked();
            // A reader saves nothing here anyway.
            if !p.local() {
                ui.weak(t!("older_note"));
            }
        });
    });
    if go {
        p.folio.lock().unwrap().continue_here();
        p.older = None;
        p.problem = None;
        p.remember();
    }
}

/// Save now and wait. Before anything replaces or reopens the Folio. A copy that was
/// asked for and failed is an error too.
pub fn flush(state: &mut State) -> Result<(), String> {
    settle(state)?;
    let Some(p) = state.protection.as_mut() else { return Ok(()) };
    p.observe(&state.view.db_conn);
    if p.local() {
        return if p.unsaved() { Err(p.only_here()) } else { Ok(()) };
    }
    if p.conflict {
        return Err(p.problem.clone().unwrap_or_else(|| t!("protect_err_conflict").into()));
    }
    if !p.dirty() {
        return Ok(());
    }
    if p.older.is_some() {
        return Err(t!("older_unsaved").into());
    }
    let generation = p.generation;
    let result = protected::image_of(&mut state.view.db_conn)
        .and_then(|image| p.folio.lock().unwrap().save(&image))
        .map_err(failure);
    if result.is_ok() {
        state.view.changed = Some(Changed::new());
    }
    p.finish(generation, result.clone());
    result.map_err(|(_, message)| message)
}

/// After Clear Folio: save, then rebuild the view on the same connection.
pub fn cleared(state: &mut State) {
    if let Some(p) = state.protection.as_mut() {
        p.touch();
    }
    if state.protection.as_ref().is_some_and(|p| !p.local())
        && let Err(message) = flush(state)
    {
        state.error_msg = Some(message);
    }
    rebuild(state);
}

/// What to say when `flush` refused to let the open Folio go.
pub fn stays(state: &State, message: String) -> String {
    if state.protection.as_ref().is_some_and(Protection::local) {
        message
    } else {
        t!("protect_reload_failed", detail = message).into()
    }
}

/// Save As goes on in the same container, so it's nothing for a reader. A copy of
/// the file as it is can be made by anyone whom it still opens for.
pub fn may_save_as(state: &State) -> bool {
    state.protection.as_ref().is_none_or(|p| !p.local())
}

pub fn may_copy(state: &State) -> bool {
    state.protection.as_ref().is_none_or(|p| p.cut.is_none())
}

fn rebuild(state: &mut State) {
    let Some(protection) = state.protection.take() else { return };
    let conn = std::mem::replace(
        &mut state.view.db_conn,
        inforno_core::db::open_scratch_folio().expect("an empty Folio in memory always opens"),
    );
    let error = state.error_msg.take();
    let path = protection.path();
    *state = State::unlocked(state.perma.clone(), path, conn, protection, state.op_tx.clone(), false);
    state.error_msg = error;
    state.is_modal_open = state.error_msg.is_some();
}

/// Save As for an encrypted Folio: write the current state to the new path
/// and continue there. The old file stays. The credentials stay the same,
/// unless they were changed elsewhere: then the new file has the changed ones.
/// `tick` starts it. Whatever is typed meanwhile goes into the new file.
pub fn save_as(state: &mut State, path: &Path) {
    ask(state, Work::As(path.to_owned()));
}

/// Save a Copy for an encrypted Folio: the current container, same credentials.
pub fn save_copy(state: &mut State, path: &Path) {
    ask(state, Work::Copy(path.to_owned()));
}

fn ask(state: &mut State, work: Work) {
    if let Some(p) = state.protection.as_mut() {
        p.asked.push_back(work);
    }
}

/// The name that is suggested for someone's own copy: then it's clear whose it is.
pub fn own_name(state: &State, folio: String) -> String {
    match &state.protection {
        Some(p) => format!("{folio}_{}", p.nickname),
        None => folio,
    }
}

/// The path picked for a plain copy or a new encrypted copy.
pub fn picked(state: &mut State, op: FileOp, path: &Path) {
    let extension = if matches!(op, FileOp::SavePlainCopy | FileOp::OwnCopy) { "rno" } else { protected::EXTENSION };
    let path = match crate::save_folio::with_ending(path, extension) {
        Ok(path) => path,
        Err(message) => {
            state.error_msg = Some(message);
            return;
        }
    };
    match op {
        FileOp::SavePlainCopy => ask(state, Work::Plain(path)),
        // The provider and everyone with access to a synced folder could read it. Once it
        // is there, nobody can take that back, so say it before.
        FileOp::OwnCopy if state.protection.as_ref().is_some_and(|p| p.is_beside(&path)) => {
            state.protect_ui.beside = Some(path);
        }
        FileOp::OwnCopy => ask(state, Work::Own(path)),
        FileOp::SaveEncryptedCopy => {
            let purpose = match &state.protection {
                None => Purpose::Copy(path),
                // Say so now, before anyone writes down new keys.
                Some(p) if protected::is_same_file(&p.path, &path) => {
                    state.error_msg = Some(describe(&ProtectedError::SameFile));
                    return;
                }
                Some(_) => Purpose::NewKeys(path),
            };
            prepare(state, purpose, protected::new_credentials);
        }
        _ => {}
    }
}

/// Argon2id takes about a second. Prepare credentials off the UI thread.
fn prepare(state: &mut State, purpose: Purpose, work: impl FnOnce() -> Result<Pending, ProtectedError> + Send + 'static) {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let _ = tx.send(work().map_err(|e| describe(&e)));
    });
    state.protect_ui.preparing = Some((purpose, rx));
}

fn prepare_from_folio(state: &mut State, purpose: Purpose) {
    let Some(p) = state.protection.as_ref() else { return };
    let folio = p.folio.clone();
    let recovery = matches!(purpose, Purpose::Recovery);
    prepare(state, purpose, move || {
        let folio = folio.lock().unwrap();
        if recovery { folio.new_recovery() } else { folio.new_code() }
    });
}

/// File > Open is provisional. Flush before reading (the selected path
/// could be our own), then check again when the background job finishes.
pub fn open_candidate(state: &mut State, path: PathBuf, reading: bool) {
    if protected::is_collection(&path) {
        state.error_msg = Some(describe(&ProtectedError::Collection));
        return;
    }
    match flush(state) {
        Ok(()) => state.protect_ui.unlock = Some(UnlockPrompt::new(path, reading)),
        Err(message) => state.error_msg = Some(stays(state, message)),
    }
}

fn poll_device(ctx: &egui::Context, state: &mut State) {
    let windows = &mut state.protect_ui;
    let mut done = false;
    if let Some(p) = &state.protection {
        windows.device.look_once(ctx, &state.perma, || Target::Open(p.identity()));
        done |= windows.device.poll(&mut windows.news);
    }
    if let Some(prompt) = &mut windows.unlock {
        prompt.device.look_once(ctx, &state.perma, || Target::File(prompt.path.clone()));
        done |= prompt.device.poll(&mut windows.news);
    }
    if done {
        windows.saved_list = SavedList::default(); // it may have changed
    }
}

/// The credentials saved on this device, in the key manager.
pub fn saved_list(ui: &mut egui::Ui, state: &mut State) {
    let windows = &mut state.protect_ui;
    if let Some(news) = windows.saved_list.show(ui, &state.perma) {
        windows.news = Some(news);
        // The open Folio, or the one in the dialog, may be the forgotten one.
        windows.device = Device::default();
        if let Some(prompt) = &mut windows.unlock {
            prompt.device = Device::default();
        }
    }
}

/// So that the key manager looks again the next time it opens.
pub fn reset_saved_list(state: &mut State) {
    state.protect_ui.saved_list = SavedList::default();
}

fn poll_windows(ctx: &egui::Context, state: &mut State) {
    poll_device(ctx, state);
    if let Some((_, rx)) = &state.protect_ui.preparing {
        match rx.try_recv() {
            Ok(result) => {
                let (purpose, _) = state.protect_ui.preparing.take().unwrap();
                match result {
                    Ok(pending) => state.protect_ui.credentials = Some(Credentials { purpose, pending, shown: false, stored: false, keep_device: true }),
                    Err(message) => state.error_msg = Some(message),
                }
            }
            Err(TryRecvError::Disconnected) => state.protect_ui.preparing = None,
            Err(TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(100)),
        }
    }
    let Some(prompt) = state.protect_ui.unlock.as_mut() else { return };
    let Some(job) = &prompt.job else { return };
    let opened = match job.rx.try_recv() {
        Ok(Ok(opened)) => opened,
        Ok(Err(message)) => {
            if job.one_click {
                // Look again: it may have expired or been forgotten, or the
                // file has got other credentials.
                prompt.device = Device::default();
            }
            prompt.job = None;
            prompt.error = message;
            prompt.focus = true;
            return;
        }
        Err(TryRecvError::Disconnected) => {
            prompt.job = None;
            return;
        }
        Err(TryRecvError::Empty) => {
            ctx.request_repaint_after(Duration::from_millis(100));
            return;
        }
    };
    let (conn, folio) = opened;
    let (path, reading) = (prompt.path.clone(), prompt.reading);
    let save = prompt.job.take().and_then(|job| job.save);
    if let Err(message) = flush(state) {
        state.protect_ui.unlock = None;
        state.error_msg = Some(stays(state, message));
        return;
    }
    let locator = folio.locator();
    let protection = Protection::new(folio, &conn);
    let target = Target::Open(protection.identity());
    // Opened on its own, like any Folio from the Open dialog.
    *state.perma.active_realm_name.lock().unwrap() = None;
    let prompt_text = crate::folios_panel::take_prompt(state);
    *state = State::unlocked(state.perma.clone(), path.clone(), conn, protection, state.op_tx.clone(), reading);
    state.bottom_panel_state.prompt_edited = prompt_text;
    // Only now that it has opened the Folio
    if let Some((credential, expires)) = save {
        state.protect_ui.device.start(ctx, &state.perma, target, Action::Save { path, credential, locator, expires });
    }
}

fn lock(state: &mut State) {
    match flush(state) {
        Ok(()) => {
            let path = state.protection.as_ref().map(Protection::path).unwrap_or_else(|| state.folio.clone());
            state.reload(Some(path));
        }
        Err(message) if state.protection.as_ref().is_some_and(Protection::local) => state.error_msg = Some(message),
        Err(message) => state.error_msg = Some(t!("protect_lock_failed", detail = message).into()),
    }
}

/// The status next to the Folio menu.
pub fn status(ui: &mut egui::Ui, state: &mut State) {
    if state.view.is_reading() && state.protection.as_ref().is_none_or(|p| p.cut != Some(Cut::Ended)) {
        crate::reading::status(ui, state);
    } else if let Some(p) = &state.protection {
        // Without a lock: it says nothing about encryption.
        if p.cut == Some(Cut::Ended) {
            ui.colored_label(ui.visuals().warn_fg_color, t!("ended_status")).on_hover_text(t!("protect_err_ended"));
            return;
        }
        if p.local() {
            ui.label(t!("reader_status")).on_hover_text(t!("reader_changes"));
            return;
        }
        if p.older.is_some() && p.problem.is_none() {
            ui.label(format!("🔒 {}", t!("older_status"))).on_hover_text(t!("older_unsaved"));
            return;
        }
        let (text, color) = match (&p.problem, p.working() || p.dirty()) {
            (Some(problem), _) => (format!("🔒 {}", t!("protect_status_failed")), Some((ui.visuals().error_fg_color, problem.clone()))),
            (None, true) => (format!("🔒 {}", t!("protect_status_saving")), None),
            (None, false) => (format!("🔒 {}", t!("protect_status_saved")), None),
        };
        match color {
            Some((color, problem)) => { ui.colored_label(color, text).on_hover_text(problem); }
            None => { ui.label(text).on_hover_text(t!("protect_status_tooltip")); }
        }
    } else if state.folio_unavailable.is_some() && state.protect_ui.unlock.is_some() {
        ui.label(format!("🔒 {}", t!("protect_status_locked")));
    }
}

/// Entries for the Folio menu.
pub fn menu(ui: &mut egui::Ui, state: &mut State) {
    if state.protection.is_some() {
        let one_click = state.protect_ui.device.is_on().is_some();
        let tooltip = if one_click { t!("device_lock_tooltip") } else { t!("protect_lock_tooltip") };
        if ui.button(t!("protect_lock_btn")).on_hover_text(tooltip).clicked() {
            if state.view.has_typed() { state.protect_ui.confirm_lock = true } else { lock(state) }
            ui.close();
        }
        let owner = state.protection.as_ref().is_some_and(|p| p.role == Role::Owner);
        if owner {
            // They are saved in the file, so they wait like any other change.
            let writable = state.protection.as_ref().is_some_and(|p| p.older.is_none()) && !state.view.is_reading();
            if ui.add_enabled(writable, egui::Button::new(t!("protect_new_code_btn"))).clicked() {
                prepare_from_folio(state, Purpose::Code);
                ui.close();
            }
            if ui.add_enabled(writable, egui::Button::new(t!("protect_new_recovery_btn"))).clicked() {
                prepare_from_folio(state, Purpose::Recovery);
                ui.close();
            }
        }
        // For anyone else, the same thing is a Folio of their own.
        let (label, tooltip) = if owner { (t!("protect_new_keys_btn"), t!("protect_new_keys_tooltip")) }
            else { (t!("own_copy_btn"), t!("own_copy_tooltip")) };
        if ui.button(label).on_hover_text(tooltip).clicked() {
            crate::save_folio::dialog(state, FileOp::SaveEncryptedCopy);
            ui.close();
        }
        if ui.button(t!("protect_plain_copy_btn")).clicked() {
            state.protect_ui.confirm_plain = true;
            ui.close();
        }
        // Without saving the Folio first: it works while saving fails, too.
        if let (Some(action), Some(p)) = (state.protect_ui.device.forget_button(ui), &state.protection) {
            state.protect_ui.device.start(ui.ctx(), &state.perma, Target::Open(p.identity()), action);
            ui.close();
        }
    } else if state.folio_unavailable.is_some() && state.protect_ui.unlock.is_some() {
        if ui.button(t!("protect_unlock_btn")).clicked() {
            if let Some(prompt) = state.protect_ui.unlock.as_mut() { prompt.open = true; prompt.focus = true; }
            ui.close();
        }
        if let Some(prompt) = state.protect_ui.unlock.as_mut()
            && let Some(action) = prompt.device.forget_button(ui)
        {
            prompt.device.start(ui.ctx(), &state.perma, Target::File(prompt.path.clone()), action);
            ui.close();
        }
    } else if ui.button(t!("protect_encrypted_copy_btn")).on_hover_text(t!("protect_encrypted_copy_tooltip")).clicked() {
        crate::save_folio::dialog(state, FileOp::SaveEncryptedCopy);
        ui.close();
    }
}

fn modal(title: impl Into<egui::WidgetText>) -> egui::Window<'static> {
    egui::Window::new(title)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
}

fn secret(ui: &mut egui::Ui, value: &str, shown: bool, copy: impl Into<egui::WidgetText>) {
    ui.horizontal_wrapped(|ui| {
        let text = if shown { value.to_owned() } else { "•".repeat(value.len().min(24)) };
        ui.add(egui::Label::new(egui::RichText::new(text).monospace().size(15.0)).wrap());
    });
    if ui.button(copy).clicked() {
        ui.ctx().copy_text(value.to_owned());
    }
    ui.add_space(6.0);
}

/// Every window of this module. Called after the panels.
pub fn ui_windows(ctx: &egui::Context, state: &mut State) {
    unlock_window(ctx, state);
    if state.protect_ui.preparing.is_some() {
        modal(t!("protect_preparing_title")).show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(t!("protect_preparing"));
            });
        });
    }
    credentials_window(ctx, state);
    if state.protect_ui.confirm_plain {
        modal(t!("protect_plain_copy_title")).show(ctx, |ui| {
            ui.set_max_width(420.0);
            ui.label(t!("protect_plain_copy_warning"));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button(t!("protect_cancel")).clicked() {
                    state.protect_ui.confirm_plain = false;
                }
                if ui.button(t!("protect_plain_copy_confirm")).clicked() {
                    state.protect_ui.confirm_plain = false;
                    crate::save_folio::dialog(state, FileOp::SavePlainCopy);
                }
            });
        });
    }
    if let Some(path) = state.protect_ui.beside.clone() {
        modal(t!("own_plain_btn")).show(ctx, |ui| {
            ui.set_max_width(460.0);
            ui.label(t!("own_beside"));
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                if ui.button(t!("own_beside_other")).clicked() {
                    state.protect_ui.beside = None;
                    crate::save_folio::dialog(state, FileOp::OwnCopy);
                }
                if ui.button(t!("own_beside_save")).clicked() {
                    state.protect_ui.beside = None;
                    ask(state, Work::Own(path));
                }
                if ui.button(t!("protect_cancel")).clicked() {
                    state.protect_ui.beside = None;
                }
            });
        });
    }
    if state.protect_ui.confirm_lock {
        modal(t!("protect_lock_btn")).show(ctx, |ui| {
            ui.set_max_width(420.0);
            ui.label(t!("protect_lock_unsaved"));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button(t!("protect_keep_editing")).clicked() {
                    state.protect_ui.confirm_lock = false;
                }
                if ui.button(t!("protect_lock_anyway")).clicked() {
                    state.protect_ui.confirm_lock = false;
                    lock(state);
                }
            });
        });
    }
    close_window(ctx, state);
    if state.protect_ui.news.as_ref().is_some_and(|news| !news.show(ctx)) {
        state.protect_ui.news = None;
    }
    if let Some(notice) = state.protect_ui.notice.clone() {
        modal(t!("protect_notice_title")).show(ctx, |ui| {
            ui.set_max_width(460.0);
            ui.label(notice);
            if ui.button("OK").clicked() {
                state.protect_ui.notice = None;
            }
        });
    }
}

fn unlock_window(ctx: &egui::Context, state: &mut State) {
    let Some(prompt) = state.protect_ui.unlock.as_mut() else { return };
    if !prompt.open {
        return;
    }
    let busy = prompt.job.is_some();
    let mut submit = false;
    let mut one_click = false;
    let mut forget = None;
    modal(t!("protect_unlock_title")).show(ctx, |ui| {
        ui.set_max_width(460.0);
        let name = prompt.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        ui.label(egui::RichText::new(name).strong());
        ui.add_space(6.0);
        one_click = ui.add_enabled_ui(!busy, |ui| prompt.device.unlock_button(ui)).inner;
        ui.label(t!("protect_credential_label"));
        let field = ui.add_enabled(!busy, egui::TextEdit::singleline(&mut prompt.text)
            .password(!prompt.show)
            .hint_text(t!("protect_credential_hint"))
            .desired_width(420.0));
        if std::mem::take(&mut prompt.focus) {
            field.request_focus();
        }
        submit = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        ui.checkbox(&mut prompt.show, t!("protect_show"));
        let typed = if prompt.remember.on { Credential::parse(&prompt.text) } else { None }.map(|typed| typed.kind());
        let changed = ui.add_enabled_ui(!busy, |ui| {
            let changed = prompt.device.remember_box(ui, &mut prompt.remember, typed);
            // Away from the button that opens the Folio
            forget = prompt.device.forget_button(ui);
            changed
        }).inner;
        if changed || forget.is_some() {
            prompt.focus = true; // typing and Enter go on working
        }
        if let Some(error) = &prompt.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.add_enabled(!busy, egui::Button::new(t!("protect_cancel"))).clicked() {
                prompt.open = false;
                prompt.text.zeroize();
                prompt.error = None;
            }
            if busy {
                ui.spinner();
                ui.label(t!("protect_unlocking"));
            } else if ui.button(t!("protect_unlock_submit")).clicked() {
                submit = true;
            }
        });
    });
    if !prompt.open && state.folio_unavailable.is_none() {
        state.protect_ui.unlock = None;
        return;
    }
    if let Some(action) = forget {
        prompt.device.start(ctx, &state.perma, Target::File(prompt.path.clone()), action);
        return;
    }
    let typed = submit && !prompt.text.trim().is_empty();
    if !busy && (one_click || typed) {
        let text = Zeroizing::new(std::mem::take(&mut prompt.text));
        let save = if one_click { None } else { prompt.remember.after(&text) };
        let path = prompt.path.clone();
        let perma = state.perma.clone();
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(if one_click {
                device_unlock::open(&perma.keys, &path)
            } else {
                Protected::open(&path, &text).map(known).map_err(|e| Some(describe(&e)))
            });
            ctx.request_repaint();
        });
        prompt.error = None;
        prompt.job = Some(UnlockJob { rx, one_click, save });
    }
}

fn credentials_window(ctx: &egui::Context, state: &mut State) {
    let saved = state.protect_ui.device.is_on().map(|(kind, _)| kind);
    let owner = state.protection.as_ref().is_none_or(|p| p.role == Role::Owner);
    let Some(window) = state.protect_ui.credentials.as_mut() else { return };
    let one_click = saved.is_some() && saved == window.purpose.replaces();
    let title = match window.purpose {
        Purpose::Copy(_) => t!("protect_new_folio_title"),
        Purpose::NewKeys(_) if owner => t!("protect_new_keys_title"),
        Purpose::NewKeys(_) => t!("own_copy_title"),
        Purpose::Code => t!("protect_new_code_title"),
        Purpose::Recovery => t!("protect_new_recovery_title"),
    };
    let mut decision = None;
    modal(title).show(ctx, |ui| {
        ui.set_max_width(520.0);
        if matches!(window.purpose, Purpose::Copy(_)) {
            ui.label(t!("protect_what_it_protects"));
            ui.add_space(4.0);
        }
        if matches!(window.purpose, Purpose::NewKeys(_)) {
            ui.label(t!("protect_new_keys_what"));
            ui.add_space(4.0);
        }
        ui.label(t!("protect_not_kept"));
        ui.add_space(8.0);
        let secrets = &window.pending.secrets;
        if let Some(code) = &secrets.code {
            ui.strong(t!("protect_code_heading"));
            secret(ui, code, window.shown, t!("protect_copy_code"));
        }
        if let (Some(rnikey), Some(words)) = (&secrets.rnikey, &secrets.words) {
            ui.strong(t!("protect_recovery_heading"));
            ui.small(t!("protect_recovery_note"));
            secret(ui, rnikey, window.shown, t!("protect_copy_key"));
            secret(ui, words, window.shown, t!("protect_copy_words"));
            ui.small(t!("protect_not_wallet"));
        }
        ui.add_space(6.0);
        let toggle = if window.shown { t!("protect_hide") } else { t!("protect_show") };
        if ui.button(toggle).clicked() {
            window.shown = !window.shown;
        }
        let stored = match window.purpose {
            Purpose::Copy(_) | Purpose::NewKeys(_) => t!("protect_stored_both"),
            Purpose::Code => t!("protect_stored_code"),
            Purpose::Recovery => t!("protect_stored_recovery"),
        };
        ui.checkbox(&mut window.stored, stored);
        if one_click {
            ui.checkbox(&mut window.keep_device, t!("device_keep"));
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.button(t!("protect_cancel")).clicked() {
                decision = Some(false);
            }
            if ui.add_enabled(window.stored, egui::Button::new(t!("protect_continue"))).clicked() {
                decision = Some(true);
            }
        });
    });
    match decision {
        Some(false) => state.protect_ui.credentials = None,
        Some(true) => {
            let window = state.protect_ui.credentials.take().unwrap();
            apply(ctx, state, window.purpose, window.pending, window.keep_device);
        }
        None => {}
    }
}

fn apply(ctx: &egui::Context, state: &mut State, purpose: Purpose, pending: Pending, keep_device: bool) {
    match purpose {
        Purpose::Copy(path) => {
            let plain = state.folio.clone();
            let result = protected::memory_copy(&mut state.view.db_conn).and_then(|mut conn| {
                let folio = Protected::create(&path, pending, &mut conn)?;
                Ok(known((conn, folio)))
            });
            match result {
                Ok((conn, folio)) => {
                    let protection = Protection::new(folio, &conn);
                    *state = State::unlocked(state.perma.clone(), path, conn, protection, state.op_tx.clone(), false);
                    state.protect_ui.notice = Some(t!("protect_copy_done", path = plain.display().to_string()).into());
                }
                Err(e) => state.error_msg = Some(describe(&e)),
            }
        }
        Purpose::NewKeys(path) => {
            // The old file gets the last changes too, if it can be saved.
            // If not, the new one has them all the same.
            let failed = settle(state).err();
            let _ = flush(state);
            let Some(p) = &state.protection else { return };
            let (old, owner) = (p.path(), p.role == Role::Owner);
            let result = protected::image_of(&mut state.view.db_conn)
                .and_then(|image| p.folio.lock().unwrap().copy_with_new_keys(&path, pending, &image));
            match result {
                Ok((conn, folio)) => {
                    let protection = Protection::new(folio, &conn);
                    *state = State::unlocked(state.perma.clone(), path, conn, protection, state.op_tx.clone(), false);
                    let old = old.display().to_string();
                    state.protect_ui.notice = Some(if owner { t!("protect_new_keys_done", path = old) }
                        else { t!("own_copy_done", path = old) }.into());
                }
                Err(e) => state.error_msg = Some(describe(&e)),
            }
            if state.error_msg.is_none() {
                state.error_msg = failed;
            }
        }
        Purpose::Code | Purpose::Recovery => {
            if let Err(message) = settle(state) {
                state.error_msg = Some(message);
            }
            let Some(p) = state.protection.as_mut() else { return };
            p.observe(&state.view.db_conn);
            let generation = p.generation;
            let secrets = &pending.secrets;
            let new = secrets.code.as_ref().or(secrets.rnikey.as_ref()).and_then(|text| Credential::parse(text));
            let result = protected::image_of(&mut state.view.db_conn)
                .and_then(|image| p.folio.lock().unwrap().apply(pending, &image));
            match result {
                Ok(()) => {
                    p.finish(generation, Ok(()));
                    p.identity = p.folio.lock().unwrap().identity();
                    // The file has the new one. Now this device's record, if
                    // it has the old one. That stays for older versions, unless
                    // one-click unlock isn't wanted any more.
                    if let (Some(credential), Some((kind, expires))) = (new, state.protect_ui.device.is_on())
                        && credential.kind() == kind
                    {
                        let action = if keep_device {
                            let locator = p.folio.lock().unwrap().locator();
                            Action::Save { path: p.path(), credential, locator, expires }
                        } else {
                            Action::Forget
                        };
                        state.protect_ui.device.start(ctx, &state.perma, Target::Open(p.identity()), action);
                    }
                    state.protect_ui.notice = Some(t!("protect_credentials_saved").into());
                }
                Err(e) => state.error_msg = Some(describe(&e)),
            }
        }
    }
}

/// The window is closing but the last save failed or conflicts.
fn close_window(ctx: &egui::Context, state: &mut State) {
    let Some(p) = state.protection.as_mut() else { return };
    if !p.closing || p.working() || p.problem.is_none() {
        return;
    }
    let problem = p.problem.clone().unwrap_or_default();
    let mut action = None;
    modal(t!("protect_close_title")).show(ctx, |ui| {
        ui.set_max_width(460.0);
        ui.label(problem);
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            if ui.button(t!("protect_keep_editing")).clicked() { action = Some(0); }
            if p.local() {
                if ui.button(t!("own_plain_btn")).on_hover_text(t!("own_plain_tooltip")).clicked() { action = Some(4); }
                if ui.button(t!("own_copy_btn")).clicked() { action = Some(5); }
            } else {
                if p.older.is_none() && ui.button(t!("protect_try_again")).clicked() { action = Some(1); }
                if ui.button(t!("menu_folio_save_as_btn")).clicked() { action = Some(2); }
            }
            if ui.button(egui::RichText::new(t!("protect_quit_discard")).color(ui.visuals().error_fg_color)).clicked() { action = Some(3); }
        });
    });
    match action {
        Some(0) => {
            p.closing = false;
            if p.older.is_some() || p.local() { p.problem = None; }
        }
        // A conflict stays a conflict: the core refuses to overwrite.
        Some(1) => { p.conflict = false; p.problem = None; p.retry = None; }
        Some(2) => {
            p.closing = false;
            crate::save_folio::dialog(state, FileOp::SaveAs);
        }
        Some(4) => {
            (p.closing, p.problem) = (false, None);
            crate::save_folio::dialog(state, FileOp::OwnCopy);
        }
        Some(5) => {
            (p.closing, p.problem) = (false, None);
            crate::save_folio::dialog(state, FileOp::SaveEncryptedCopy);
        }
        Some(3) => { p.discard = true; ctx.send_viewport_cmd(egui::ViewportCommand::Close); }
        _ => {}
    }
}
