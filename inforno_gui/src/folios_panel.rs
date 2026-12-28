//! The "Folios" tab of the side panel. It lists files by name and never opens
//! one to look inside. So it shows no locks, no endings and no damage: a
//! screenshot doesn't tell where secrets are. In a Realm it lists only what
//! `realm2.yml` does, and every opening is checked there again.
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::mpsc::{Receiver, TryRecvError, channel},
    time::{Duration, Instant},
};
use eframe::egui;
use egui::collapsing_header::CollapsingState;
use inforno_core::common::FileOp;
use inforno_core::db::{self, shelf::{self, Shelf}};
use inforno_core::names;
use inforno_render::split_button::SplitButton;
use rust_i18n::t;
use crate::state::State;

const EVERY: Duration = Duration::from_secs(3);
const INDENT: f32 = 18.0;

/// Work on a thread of its own, now and then: a folder on a network that is
/// gone can take minutes to say so.
struct Look<T> {
    rx: Option<Receiver<T>>,
    began: Option<Instant>,
    found: Option<T>,
}

impl<T> Default for Look<T> {
    fn default() -> Self {
        Self { rx: None, began: None, found: None }
    }
}

impl<T: Send + 'static> Look<T> {
    fn refresh(&mut self, ctx: &egui::Context, look: impl FnOnce() -> T + Send + 'static) {
        if let Some(rx) = &self.rx {
            match rx.try_recv() {
                Ok(found) => self.found = Some(found),
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => {}
            }
            self.rx = None;
        }
        if self.began.is_none_or(|began| began.elapsed() >= EVERY) {
            self.began = Some(Instant::now());
            let (tx, rx) = channel();
            self.rx = Some(rx);
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                let _ = tx.send(look());
                ctx.request_repaint();
            });
        }
    }
}

/// A Folio to open on the next frame, after an editor that lost the focus has
/// saved its note.
struct Opening {
    realm: Option<String>,
    /// None is the Home Folio.
    folio: Option<PathBuf>,
}

#[derive(Default)]
pub struct FoliosPanel {
    /// The tab "Folios" is in front. A Folio that opens shows its chats again.
    pub shown: bool,
    shelf: Shelf,
    read: Option<Instant>,
    folders: HashMap<PathBuf, Look<Option<Vec<PathBuf>>>>,
    /// Which of the Folios outside those folders are there.
    present: Look<HashSet<PathBuf>>,
    /// The name being typed for a new Folio.
    new: Option<String>,
    remark: Option<String>,
    opening: Option<Opening>,
    /// The Folio that was last noted as opened.
    noted: Option<PathBuf>,
}

/// "Chats" and "Folios", at the top of the side panel.
pub fn tabs(ui: &mut egui::Ui, state: &mut State) {
    ui.horizontal(|ui| {
        ui.selectable_value(&mut state.folios_panel.shown, false, t!("chats_tab"));
        ui.selectable_value(&mut state.folios_panel.shown, true, t!("folios_tab"));
    });
}

/// Once per frame, before anything is drawn.
pub fn tick(state: &mut State) {
    if let Some(Opening { realm, folio }) = state.folios_panel.opening.take() {
        open(state, realm, folio);
    }
    let elsewhere = state.folio_unavailable.is_none() && !state.is_in_home_folio
        && state.perma.active_realm_name.lock().unwrap().is_none();
    if elsewhere && state.folios_panel.noted.as_ref() != Some(&state.folio) {
        state.folios_panel.noted = Some(state.folio.clone());
        let Ok(folio) = std::path::absolute(&state.folio) else { return };
        std::thread::spawn(move || {
            if db::home_folio_file().is_some_and(|home| db::protected::is_same_file(&home, &folio)) {
                return;
            }
            let own = db::folios_dir();
            if let Some(file) = shelf::file()
                && let Err(e) = shelf::change(&file, |shelf| shelf.opened(&folio, own.as_deref()))
            {
                eprintln!("The list of Folios wasn't saved: {e}");
            }
        });
    }
}

fn open(state: &mut State, realm: Option<String>, folio: Option<PathBuf>) {
    // SQLite would create an empty Folio in its place.
    if let Some(path) = folio.as_ref().filter(|path| !path.is_file()) {
        state.error_msg = Some(t!("folios_gone", path = path.display().to_string()).into());
        return;
    }
    match folio {
        // The open Folio stays until the code of the other one is right.
        Some(path) if realm.is_none() && state.folio_unavailable.is_none() && db::protected::is_encrypted(&path) => {
            crate::protect::open_candidate(state, path);
        }
        folio => {
            let prompt = take_prompt(state);
            state.open(realm, folio);
            state.bottom_panel_state.prompt_edited = prompt;
        }
    }
}

/// The prompt being typed, to go on with it in another Folio. One that was
/// typed in an encrypted Folio doesn't leave it.
pub fn take_prompt(state: &mut State) -> String {
    if state.protection.is_some() {
        return String::new();
    }
    std::mem::take(&mut state.bottom_panel_state.prompt_edited)
}

/// `folder` was picked in the dialog of "Folder…".
pub fn add_folder(state: &mut State, folder: &Path) {
    change(state, |shelf| shelf.add_folder(folder));
    state.folios_panel.shown = true;
}

fn change(state: &mut State, change: impl FnOnce(&mut Shelf)) {
    let result = shelf::file().ok_or_else(|| std::io::Error::from(std::io::ErrorKind::NotFound))
        .and_then(|file| shelf::change(&file, change));
    if let Err(e) = result {
        state.error_msg = Some(t!("folios_list_error", detail = e.to_string()).into());
    }
    state.folios_panel.read = None;
}

fn shown_name(folio: &Path) -> String {
    names::shown(&folio.file_stem().unwrap_or_default().to_string_lossy())
}

/// What was clicked in the list. It needs all of `state`, so it waits until
/// the list is drawn.
enum Action {
    Open(Option<PathBuf>),
    SecondWindow(Option<PathBuf>),
    RemoveFolder(PathBuf),
    RemoveRecent(PathBuf),
}

/// The full location, one click away.
fn location(ui: &mut egui::Ui, path: &Path) {
    let path = path.display().to_string();
    ui.set_max_width(320.0);
    ui.add(egui::Label::new(&path).wrap());
    if ui.button(t!("folios_copy_location")).clicked() {
        ui.ctx().copy_text(path);
    }
}

/// The menu of a group or of a Folio that is missing.
fn tool(ui: &mut egui::Ui, content: impl FnOnce(&mut egui::Ui)) {
    egui::containers::menu::MenuButton::from_button(egui::Button::new("🔧").frame(false)).ui(ui, content)
        .0.on_hover_text(t!("folios_options"));
}

/// A line of a group, below its name.
fn indented(ui: &mut egui::Ui, content: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.add_space(INDENT);
        content(ui);
    });
}

/// One Folio. `path` is None for the Home Folio.
fn row(ui: &mut egui::Ui, name: &str, path: Option<&Path>, selected: bool, recent: bool, action: &mut Option<Action>) {
    ui.push_id((path, recent), |ui| {
        let mut button = SplitButton::new(name)
            .id_salt("folio")
            .selected(selected)
            .transparent(true)
            .arrow_tooltip(t!("folios_second_window"))
            .left_tool("🔧")
            .left_tooltip(t!("folios_options"))
            .left_reveal_on_hover(true)
            .desired_width(ui.available_width())
            .arrow_width(35.0);
        if name.chars().count() > 20 {
            button = button.main_tooltip(name); // it may be cut off
        }
        let button = button.show(ui);
        if button.main_clicked {
            *action = Some(Action::Open(path.map(Path::to_owned)));
        }
        if button.arrow_clicked {
            *action = Some(Action::SecondWindow(path.map(Path::to_owned)));
        }
        let Some(tool) = button.left_response else { return };
        egui::Popup::from_toggle_button_response(&tool)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClick)
            .show(|ui: &mut egui::Ui| {
                if let Some(place) = path.map(Path::to_owned).or_else(db::home_folio_file) {
                    location(ui, &place);
                }
                if ui.button(t!("folios_second_window")).clicked() {
                    *action = Some(Action::SecondWindow(path.map(Path::to_owned)));
                }
                if recent && let Some(path) = path {
                    remove(ui, action, Action::RemoveRecent(path.to_owned()));
                }
            });
    });
}

fn remove(ui: &mut egui::Ui, action: &mut Option<Action>, what: Action) {
    ui.separator();
    ui.horizontal(|ui| {
        if ui.button(t!("folios_remove")).clicked() {
            *action = Some(what);
        }
        ui.weak(t!("folios_remove_remark"));
    });
}

/// A Folio that isn't where it was, or a drive that isn't connected.
fn missing_row(ui: &mut egui::Ui, name: &str, path: &Path, recent: bool, action: &mut Option<Action>) {
    ui.push_id((path, recent), |ui| beside_tool(ui, egui::RichText::new(name).weak(), Some(&t!("folios_missing")), |ui| {
        location(ui, path);
        if recent {
            remove(ui, action, Action::RemoveRecent(path.to_owned()));
        }
    }));
}

/// A name, and its menu at the right edge.
fn beside_tool(ui: &mut egui::Ui, name: egui::RichText, hint: Option<&str>, menu: impl FnOnce(&mut egui::Ui)) {
    let size = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
    ui.allocate_ui_with_layout(size, egui::Layout::right_to_left(egui::Align::Center), |ui| {
        ui.add_space(12.0); // the scroll bar's
        tool(ui, menu);
        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
            let label = ui.add(egui::Label::new(name).truncate());
            if let Some(hint) = hint {
                label.on_hover_text(hint);
            }
        });
    });
}

/// The name of a group: the folder's own, and the one above it if two are
/// called the same.
fn group_name(folder: &Path, all: &[PathBuf]) -> String {
    let name = |path: &Path| path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
    let own = name(folder);
    match folder.parent() {
        Some(above) if all.iter().any(|f| f != folder && name(f) == own) => format!("{own} ({})", name(above)),
        _ => own,
    }
}

pub fn ui(ui: &mut egui::Ui, state: &mut State) {
    let ctx = ui.ctx().clone();
    ctx.request_repaint_after(EVERY);
    let current = std::path::absolute(&state.folio).ok();
    let realm = state.active_realm.as_ref().map(|realm| realm.name.clone());
    let mut action = None;

    if let Some(realm) = &realm {
        ui.label(egui::RichText::new(realm).strong());
    }
    // Leaving now would lose what the model hasn't written yet.
    let busy = state.chat_streaming_state.streaming;
    if busy {
        ui.weak(t!("folios_busy"));
    }

    if let Some(active) = &state.active_realm {
        let listed: Vec<(String, PathBuf)> = active.raw_config.folios.iter()
            .filter(|(_, folio)| folio.0.duties.iter().any(|duty| duty == crate::chat_host::GUI_DUTY))
            .map(|(key, folio)| (key.clone(), folio.0.path.clone()))
            .collect();
        let panel = &mut state.folios_panel;
        look_for(&ctx, &mut panel.present, listed.iter().map(|(_, path)| path.clone()).collect());
        for (key, path) in &listed {
            if panel.present.found.as_ref().is_some_and(|found| !found.contains(path)) {
                missing_row(ui, key, path, false, &mut action);
            } else {
                row(ui, key, Some(path), current.as_ref() == Some(path), false, &mut action);
            }
        }
    } else {
        buttons(ui, state, busy);
        let home = db::home_folio_file();
        let at_home = state.is_in_home_folio || (current.is_some() && current == home);
        row(ui, &t!("folios_home"), None, at_home, false, &mut action);
        let own = db::folios_dir();
        let panel = &mut state.folios_panel;
        if panel.read.is_none_or(|read| read.elapsed() >= EVERY) {
            panel.read = Some(Instant::now());
            panel.shelf = shelf::file().map(|file| shelf::load(&file)).unwrap_or_default();
        }
        let added = panel.shelf.folders.clone();
        let folders = own.iter().filter(|own| !added.contains(own)).chain(&added);
        for folder in folders {
            let look = panel.folders.entry(folder.clone()).or_default();
            let place = folder.clone();
            look.refresh(&ctx, move || shelf::folios_in(&place).ok());
            let is_own = Some(folder) == own.as_ref();
            let name = if is_own { t!("folios_own").into_owned() } else { group_name(folder, &added) };
            ui.add_space(4.0);
            let id = egui::Id::unique(("folio_group", folder));
            CollapsingState::load_with_default_open(&ctx, id, true).show_header(ui, |ui| {
                beside_tool(ui, egui::RichText::new(name).strong(), None, |ui| {
                    location(ui, folder);
                    if added.contains(folder) {
                        remove(ui, &mut action, Action::RemoveFolder(folder.clone()));
                    }
                });
            }).body_unindented(|ui| match &look.found {
                None => indented(ui, |ui| { ui.weak("…"); }),
                // Inforno makes its own folder with the first Folio.
                Some(None) if !is_own => indented(ui, |ui| { ui.weak(t!("folios_folder_missing")); }),
                Some(found) => {
                    let mut empty = true;
                    for path in found.iter().flatten().filter(|path| Some(*path) != home.as_ref()) {
                        empty = false;
                        indented(ui, |ui| {
                            row(ui, &shown_name(path), Some(path), current.as_ref() == Some(path), false, &mut action);
                        });
                    }
                    if empty {
                        indented(ui, |ui| { ui.weak(t!("folios_folder_empty")); });
                    }
                }
            });
        }
        let recent: Vec<PathBuf> = panel.shelf.recent.iter()
            .filter(|folio| !folio.parent().is_some_and(|f| added.iter().chain(own.iter()).any(|a| a == f)))
            .cloned().collect();
        if !recent.is_empty() {
            look_for(&ctx, &mut panel.present, recent.clone());
            ui.add_space(4.0);
            ui.label(egui::RichText::new(t!("folios_recent")).strong());
            for path in &recent {
                indented(ui, |ui| {
                    if panel.present.found.as_ref().is_some_and(|found| !found.contains(path)) {
                        missing_row(ui, &shown_name(path), path, true, &mut action);
                    } else {
                        row(ui, &shown_name(path), Some(path), current.as_ref() == Some(path), true, &mut action);
                    }
                });
            }
        }
    }

    match action {
        None => {}
        Some(Action::Open(path)) => {
            let here = match &path {
                Some(path) => current.as_ref() == Some(path),
                None => state.is_in_home_folio,
            };
            if here && state.folio_unavailable.is_none() {
                state.folios_panel.shown = false;
            } else if !busy {
                state.folios_panel.opening = Some(Opening { realm, folio: path });
                ctx.request_repaint();
            }
        }
        Some(Action::SecondWindow(path)) => {
            if let Err(e) = second_window(realm.as_deref(), path.as_deref()) {
                state.error_msg = Some(e.to_string());
            }
        }
        Some(Action::RemoveFolder(folder)) => change(state, |shelf| shelf.folders.retain(|f| *f != folder)),
        Some(Action::RemoveRecent(folio)) => change(state, |shelf| shelf.recent.retain(|f| *f != folio)),
    }
}

fn look_for(ctx: &egui::Context, look: &mut Look<HashSet<PathBuf>>, paths: Vec<PathBuf>) {
    look.refresh(ctx, move || paths.into_iter().filter(|path| path.is_file()).collect());
}

/// "New Folio", with its name typed right here, and "Folder…".
fn buttons(ui: &mut egui::Ui, state: &mut State, busy: bool) {
    let mut create = false;
    let id = egui::Id::unique("new_folio_name");
    if let Some(name) = &mut state.folios_panel.new {
        ui.horizontal(|ui| {
            let button = ui.spacing().interact_size.x + 30.0;
            let field = ui.add(egui::TextEdit::singleline(name).id(id).hint_text(t!("folios_new_hint"))
                .desired_width(ui.available_width() - button));
            if field.changed() {
                state.folios_panel.remark = None;
            }
            create = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            create |= ui.add_enabled(!busy, egui::Button::new(t!("folios_create"))).clicked();
        });
        if let Some(remark) = &state.folios_panel.remark {
            ui.colored_label(ui.visuals().error_fg_color, remark);
        }
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            state.folios_panel.new = None;
            state.folios_panel.remark = None;
        }
    } else {
        ui.horizontal(|ui| {
            if ui.button(t!("folios_new")).clicked() {
                state.folios_panel.new = Some(String::new());
                ui.memory_mut(|m| m.request_focus(id));
            }
            if ui.button(t!("folios_add_folder")).on_hover_text(t!("folios_add_folder_tooltip")).clicked() {
                state.pending_file_dialog_op = Some(FileOp::AddFolder);
                state.file_dialog = egui_file_dialog::FileDialog::new();
                state.file_dialog.pick_directory();
            }
        });
    }
    if create && !busy {
        match new_folio(state.folios_panel.new.as_deref().unwrap_or_default()) {
            Ok(path) => state.folios_panel.opening = Some(Opening { realm: None, folio: Some(path) }),
            Err(remark) => {
                state.folios_panel.remark = Some(remark);
                ui.memory_mut(|m| m.request_focus(id));
            }
        }
        ui.ctx().request_repaint();
    }
}

/// Creates a Folio in Inforno's own folder. The name stays as it was typed.
/// Without one, Inforno makes it up.
fn new_folio(typed: &str) -> Result<PathBuf, String> {
    let typed = typed.trim();
    // What Windows doesn't allow, so that the file can go anywhere. A dot at
    // the start would hide it.
    if typed.starts_with('.') || typed.ends_with('.') || typed.contains(|c: char| c.is_control() || r#"<>:"/\|?*"#.contains(c)) {
        return Err(t!("folios_bad_name").into());
    }
    let taken = |name: &str| db::folio_path_for(name).is_ok_and(|path| path.exists());
    let name = if typed.is_empty() { names::free_name(&names::file_name(""), taken) } else { typed.to_owned() };
    let path = db::folio_path_for(&name).map_err(|e| e.to_string())?;
    if path.exists() {
        return Err(t!("folios_taken").into());
    }
    db::init_folio(&path, true).map_err(|e| e.to_string())?;
    Ok(path)
}

/// Another Inforno, with this Folio.
fn second_window(realm: Option<&str>, folio: Option<&Path>) -> std::io::Result<()> {
    let mut command = std::process::Command::new(std::env::current_exe()?);
    if let Some(realm) = realm {
        command.arg(format!("--realm={realm}"));
    }
    if let Some(folio) = folio {
        // One argument, so that a name can never be taken for an option.
        let mut argument = std::ffi::OsString::from("--folio=");
        argument.push(folio);
        command.arg(argument);
    }
    let mut child = command.stdin(std::process::Stdio::null()).spawn()?;
    std::thread::spawn(move || child.wait());
    Ok(())
}
