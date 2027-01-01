//! The whole app without a window: real clicks and keys on what egui paints. Each of
//! these runs in a process of its own, with a home folder of its own, because the app
//! reads and writes there. `the_app_without_a_window` starts them all.
use std::{fs, path::{Path, PathBuf}, sync::Mutex, time::{Duration, Instant}};
use eframe::egui::{self, Context, Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape, vec2};
use inforno_core::common::{Chat, ChatMsg, FileOp, MsgRole};
use inforno_core::db::{self, connect_folio_db, protected::Protected};
use rust_i18n::t;
use crate::{protect, reading, state::{MyApp, MyAppPermanent, State}};

const ALONE: [&str; 12] = [
    "a_plain_folio_only_for_reading", "files_only_for_reading", "one_click_starts_editing", "typed_text_comes_first",
    "the_mode_belongs_to_the_file", "a_reader_starts_in_it", "a_reader_goes_on_in_an_own_copy",
    "an_editor_becomes_a_reader", "text_goes_into_the_copy", "a_reader_becomes_an_editor", "an_encrypted_folio_opens_for_reading",
    "nothing_is_created_for_reading",
];

#[test]
fn the_app_without_a_window() {
    let base = std::env::temp_dir().join(format!("inforno_app_{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let failed: Vec<_> = ALONE.into_iter().filter(|name| {
        let home = base.join(name);
        fs::create_dir_all(&home).unwrap();
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", &format!("tests::{name}")]).env("INFORNO_TEST_HOME", &home).env("HOME", &home)
            .env("XDG_DATA_HOME", home.join("data")).env("XDG_CONFIG_HOME", home.join("config"))
            .env("XDG_CACHE_HOME", home.join("cache")).env("XDG_RUNTIME_DIR", &home).current_dir(&home).output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        // A misspelled name runs nothing and still ends well.
        let passed = out.status.success() && text.contains("1 passed");
        if !passed { eprintln!("{name}:\n{text}\n{}", String::from_utf8_lossy(&out.stderr)); }
        !passed
    }).collect();
    let _ = fs::remove_dir_all(&base);
    assert_eq!(failed, [""; 0]);
}

fn home() -> PathBuf {
    std::env::var_os("INFORNO_TEST_HOME").expect("only `the_app_without_a_window` starts this").into()
}

struct App {
    ctx: Context,
    app: MyApp,
    time: f64,
    shapes: Vec<egui::epaint::ClippedShape>,
    _rt: tokio::runtime::Runtime,
}

impl App {
    fn new(folio: Option<&Path>, read_only: bool) -> Self {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let _enter = rt.enter();
        rust_i18n::set_locale("en");
        let ctx = Context::default();
        crate::configure_fonts(&ctx);
        let app = MyApp::new(&eframe::CreationContext::_new_kittest(ctx.clone()), MyAppPermanent {
            rt: rt.handle().clone(),
            keys: inforno_core::api_keys::KeyStore::open().0,
            vault_notices: Mutex::new(None),
            folio: folio.map(Path::to_owned),
            read_only,
            active_realm_name: Mutex::new(None),
            realm_awaiting_folio: Mutex::new(None),
            app_language: Mutex::new("en".into()),
        });
        drop(_enter);
        let mut app = Self { ctx, app, time: 0.0, shapes: vec![], _rt: rt };
        app.settle();
        app
    }

    fn state(&mut self) -> &mut State {
        &mut self.app.state
    }

    fn frame(&mut self, events: Vec<Event>) {
        self.time += 0.1;
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1500.0, 1100.0))),
            time: Some(self.time),
            focused: true,
            events,
            ..Default::default()
        };
        let _enter = self._rt.enter();
        let app = &mut self.app;
        let out = self.ctx.run_ui(input, |ui| eframe::App::ui(app, ui, &mut eframe::Frame::_new_kittest()));
        self.shapes = out.shapes;
    }

    fn settle(&mut self) {
        for _ in 0..4 {
            self.frame(vec![]);
        }
    }

    /// Frames until `done`, for what happens on another thread.
    fn until(&mut self, what: &str, done: impl Fn(&mut State) -> bool) {
        let began = Instant::now();
        while !done(self.state()) {
            assert!(began.elapsed() < Duration::from_secs(20), "{what}: {:?}", self.state().error_msg);
            std::thread::sleep(Duration::from_millis(20));
            self.frame(vec![]);
        }
        self.settle();
    }

    fn all(&self, text: &str) -> Vec<Pos2> {
        fn look(shape: &Shape, text: &str, found: &mut Vec<Pos2>) {
            match shape {
                Shape::Text(t) if t.galley.text() == text => found.push(t.visual_bounding_rect().center()),
                Shape::Vec(shapes) => shapes.iter().for_each(|s| look(s, text, found)),
                _ => {}
            }
        }
        let mut found = Vec::new();
        self.shapes.iter().for_each(|s| look(&s.shape, text, &mut found));
        found
    }

    fn sees(&self, text: &str) -> bool {
        !self.all(text).is_empty()
    }

    fn click(&mut self, text: &str) {
        let at = *self.all(text).last().unwrap_or_else(|| panic!("{text:?} isn't on screen"));
        self.click_at(at);
    }

    fn click_at(&mut self, pos: Pos2) {
        let button = |pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        self.frame(vec![Event::PointerMoved(pos)]);
        self.frame(vec![button(true)]);
        self.frame(vec![button(false)]);
        self.settle();
    }

    fn key(&mut self, key: Key, modifiers: Modifiers) {
        let event = |pressed| Event::Key { key, physical_key: None, pressed, repeat: false, modifiers };
        self.frame(vec![event(true)]);
        self.frame(vec![event(false)]);
        self.settle();
    }

    fn type_text(&mut self, text: &str) {
        self.frame(vec![Event::Text(text.into())]);
        self.settle();
    }

    /// The menu of a chat in the list. Its button is there only while the pointer is.
    fn chat_menu(&mut self, title: &str) {
        let row = self.all(title).into_iter().min_by(|a, b| a.x.total_cmp(&b.x)).expect("the chat in the list");
        self.frame(vec![Event::PointerMoved(row)]);
        self.settle();
        let tool = self.all("🔧").into_iter().find(|p| (p.y - row.y).abs() < 6.0 && p.x < 300.0).expect("its menu");
        self.click_at(tool);
    }

    fn no_error(&mut self) {
        assert_eq!(self.state().error_msg, None);
    }

    fn texts(&mut self) -> Vec<String> {
        let mut query = self.state().view.db_conn.prepare("SELECT content FROM rno_msg ORDER BY id").unwrap();
        query.query_map([], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap()
    }
}

const TITLE: &str = "Field notes";
const DIFF: &str = "```rust\n// --- File: src/a.rs ---\n<<<<\nlet a = 1;\n====\nlet a = 2;\n>>>>\n```";
const FLOW: &str = "```json\n{\"1\": {\"class_type\": \"KSampler\", \"inputs\": {}}}\n```";
const ADD: &str = "Click to add a note or executable script...";

fn add_note(conn: &rusqlite::Connection, text: &str) {
    let chat: i64 = conn.query_row("SELECT min(id) FROM rno_chat", [], |r| r.get(0)).unwrap();
    let talkers: Vec<i64> = conn.prepare("SELECT id FROM rno_talker WHERE chat_id=?1").unwrap()
        .query_map([chat], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap();
    let mut note = ChatMsg { msg_role: MsgRole::Cell, content: text.into(), ..Default::default() };
    db::mk_msg(conn, &mut note).unwrap();
    db::add_msg(conn, chat, note.id, &talkers).unwrap();
}

fn folio(name: &str, notes: &[&str]) -> PathBuf {
    let path = home().join(name);
    let conn = connect_folio_db(&path).unwrap();
    db::mk_chat(&conn, &mut Chat { title: TITLE.into(), ..Default::default() }).unwrap();
    notes.iter().for_each(|text| add_note(&conn, text));
    path
}

/// The names in a folder, and what is in each file.
fn files(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut all: Vec<_> = fs::read_dir(dir).unwrap().flatten().filter(|e| e.path().is_file())
        .map(|e| (e.path(), fs::read(e.path()).unwrap())).collect();
    all.sort();
    all
}

/// A project with the file that `DIFF` is about.
fn project(app: &mut App) -> PathBuf {
    let root = home().join("project");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/a.rs"), "let a = 1;\n").unwrap();
    app.state().project_root = Some(root.clone());
    app.settle();
    root.join("src/a.rs")
}

#[test]
#[ignore = "the_app_without_a_window starts it"]
fn a_plain_folio_only_for_reading() {
    let path = folio("plain.rno", &["first", "```rhai\nlet x = 1;\n```", DIFF, FLOW]);
    let changes = [t!("new_chat_btn").into_owned(), t!("send_prompt_btn").into_owned(), "+".into(), "▶ Run".into(),
        "⚡ Quick Merge".into(), "Open in Workflow Editor".into(), ADD.into()];
    let mut app = App::new(Some(&path), false);
    project(&mut app);
    for text in &changes {
        assert!(app.sees(text), "{text} while editing");
    }
    assert_eq!(app.all("📝 Edit").len(), 5, "one for each note, and the one for files in the top bar");
    app.chat_menu(TITLE);
    for key in ["rename_chat_btn", "new_sub_chat_btn", "move_chat_btn", "delete_chat_ask_btn", "delete_chat_silent_btn", "export_chat_btn"] {
        assert!(app.sees(&t!(key)), "{key} while editing");
    }
    drop(app);

    let before = files(&home());
    let mut app = App::new(Some(&path), true);
    let file = project(&mut app);
    assert!(app.state().view.is_reading() && app.state().view.db_conn.is_readonly("main").unwrap());
    for text in &changes {
        assert!(!app.sees(text), "{text} in the reading mode");
    }
    assert_eq!(app.all("📝 Edit").len(), 1);
    assert!(app.sees("first") && app.sees("Only for reading ✏"));
    app.chat_menu(TITLE);
    for key in ["rename_chat_btn", "new_sub_chat_btn", "move_chat_btn", "delete_chat_ask_btn", "delete_chat_silent_btn"] {
        assert!(!app.sees(&t!(key)), "{key} in the reading mode");
    }
    assert!(app.sees(&t!("export_chat_btn")));
    app.key(Key::Escape, Modifiers::NONE);

    // Presets can be looked at.
    app.state().show_preset_editor = true;
    app.settle();
    for key in ["preset_new_btn", "preset_edit_btn", "preset_duplicate_btn"] {
        app.click(&t!(key));
        assert!(!app.state().preset_editor_state.editing, "{key}");
    }
    app.state().show_preset_editor = false;
    app.click("🧩 Workflow");
    assert!(!app.state().show_workflow_editor);
    app.click(&t!("menu_folio"));
    app.click(&t!("menu_folio_clear"));
    app.key(Key::Escape, Modifiers::NONE);
    app.no_error();

    // Windows that were asked for from elsewhere don't come up, and nothing is sent.
    app.state().show_workflow_editor = true;
    app.state().talker_config_state.is_open = true;
    app.settle();
    assert!(!app.sees("🧩 Workflow Editor") && !app.sees(&t!("talker_config_window_title")));
    let ctx = app.ctx.clone();
    app.state().bottom_panel_state.prompt_edited = "hello".into();
    crate::bottom_panel::submit_prompt(app.state(), &ctx);
    app.no_error();
    assert_eq!(app.texts().len(), 4);
    drop(app);
    assert!(files(&home()) == before, "not a byte in the folder has changed");
    assert_eq!(fs::read_to_string(file).unwrap(), "let a = 1;\n");
}

#[test]
#[ignore = "the_app_without_a_window starts it"]
fn files_only_for_reading() {
    let path = folio("plain.rno", &[DIFF]);
    let mut app = App::new(Some(&path), true);
    let file = project(&mut app);
    let content = |app: &mut App| app.state().editor_apps.values().next().unwrap().content.clone();
    app.click("📄 src/a.rs");
    app.until("the file", |state| state.editor_apps.len() == 1);
    assert!(app.sees("let a = 1;\n") && !app.sees("💾 Save") && app.sees("Only for reading"));
    app.click("let a = 1;\n");
    app.type_text("typed");
    app.key(Key::S, Modifiers::COMMAND);
    assert_eq!(content(&mut app), "let a = 1;\n");

    // The same pane follows the mode.
    reading::stop(app.state());
    app.settle();
    app.click("let a = 1;\n");
    app.type_text("typed");
    assert!(app.sees("💾 Save") && content(&mut app).contains("typed"));
    // What was typed can still be saved, and then it's only for reading again.
    reading::start(app.state());
    app.settle();
    assert!(app.state().view.is_reading());
    app.click("💾 Save");
    assert!(fs::read_to_string(&file).unwrap().contains("typed") && !app.sees("💾 Save"));
    fs::write(&file, "let a = 1;\n").unwrap();

    let tab = *app.all(TITLE).last().unwrap();
    app.click_at(tab);
    app.click(&t!("open_in_merge_tool_btn"));
    app.until("the merge tool", |state| state.merge_apps.len() == 1);
    assert!(!app.sees("💾 Save Left") && !app.sees("⬅"));
    let left = |app: &mut App| app.state().merge_apps.values().next().unwrap().left_code_real.clone();
    let at = app.all("let a = 1;\n").into_iter().min_by(|a, b| a.x.total_cmp(&b.x)).expect("the left side");
    app.click_at(at);
    app.type_text("typed");
    assert_eq!(left(&mut app), "let a = 1;\n");
    reading::stop(app.state());
    app.settle();
    assert!(app.sees("💾 Save Left") && app.sees("⬅"));
    app.click("⬅");
    assert_eq!(left(&mut app), "let a = 2;\n");
    // What was merged can still be saved, too.
    reading::start(app.state());
    app.settle();
    assert!(app.state().view.is_reading());
    app.click("💾 Save Left");
    assert_eq!(fs::read_to_string(&file).unwrap(), "let a = 2;\n");
    assert!(!app.sees("💾 Save Left"));
    app.no_error();
}

#[test]
#[ignore = "the_app_without_a_window starts it"]
fn one_click_starts_editing() {
    let path = folio("plain.rno", &["first"]);
    let mut app = App::new(Some(&path), true);
    app.click("Only for reading ✏");
    assert!(!app.state().view.is_reading() && !app.state().view.db_conn.is_readonly("main").unwrap());
    app.click(ADD);
    app.type_text("second");
    app.key(Key::S, Modifiers::COMMAND);
    assert_eq!(app.texts(), ["first", "second"]);

    // The switch in the Folio menu, and what another window writes meanwhile.
    app.click(&t!("menu_folio"));
    app.click("Only for reading");
    assert!(app.state().view.is_reading() && app.state().view.db_conn.is_readonly("main").unwrap());
    assert!(!app.sees(ADD));
    add_note(&connect_folio_db(&path).unwrap(), "from elsewhere");
    app.until("their note", |state| state.view.open_chats.values().any(|c| c.msg_pool.values().any(|m| m.content == "from elsewhere")));
    app.click("Only for reading ✏");
    assert!(app.sees(ADD) && app.sees("from elsewhere"));

    // Clearing says so if it fails, and the Folio still protects its links.
    app.state().view.set_reading(true).unwrap();
    crate::top_panel::clear_folio(app.state());
    assert!(app.state().error_msg.take().is_some());
    app.state().is_modal_open = false;
    let keys: bool = app.state().view.db_conn.query_row("PRAGMA foreign_keys", [], |r| r.get(0)).unwrap();
    assert!(keys);
    assert_eq!(app.texts().len(), 3);

    // Nothing is created in place of a file that is gone.
    fs::remove_file(&path).unwrap();
    app.until("the file is gone", |state| crate::watch::place(state) == db::watch::Place::Gone);
    reading::stop(app.state());
    assert!(app.state().view.is_reading() && app.state().error_msg.is_some() && !path.exists());
}

#[test]
#[ignore = "the_app_without_a_window starts it"]
fn typed_text_comes_first() {
    let path = folio("plain.rno", &["first"]);
    let mut app = App::new(Some(&path), false);
    app.click(ADD);
    app.type_text("draft");
    reading::start(app.state());
    assert!(!app.state().view.is_reading());
    assert_eq!(app.state().error_msg.take().as_deref(), Some(&*t!("reading_unsaved")));
    app.state().is_modal_open = false;
    // A click elsewhere saves it, and then it works.
    app.settle();
    app.key(Key::S, Modifiers::COMMAND);
    app.state().chat_to_rename = Some(1);
    app.state().show_workflow_editor = true;
    reading::start(app.state());
    assert!(app.state().view.is_reading() && app.state().chat_to_rename.is_none() && !app.state().show_workflow_editor);
    assert_eq!(app.texts(), ["first", "draft"]);
    // Not while a model writes.
    reading::stop(app.state());
    app.state().chat_streaming_state.streaming = true;
    reading::start(app.state());
    assert!(!app.state().view.is_reading());
}

#[test]
#[ignore = "the_app_without_a_window starts it"]
fn the_mode_belongs_to_the_file() {
    let (one, two) = (folio("one.rno", &["one"]), folio("two.rno", &["two"]));
    let mut app = App::new(Some(&one), true);
    app.state().reload(Some(one.clone()));
    assert!(app.state().view.is_reading(), "the same file");
    app.state().reload(Some(two.clone()));
    assert!(!app.state().view.is_reading(), "another one");
    app.state().open_as(None, Some(one.clone()), true);
    app.settle();
    app.state().open(None, Some(one.clone()));
    assert!(!app.state().view.is_reading(), "opened as always");
    app.state().reload(Some(one.clone()));
    assert!(!app.state().view.is_reading(), "nobody asked for it");

    app.state().open(None, None);
    reading::start(app.state());
    app.state().reload(None);
    assert!(app.state().view.is_reading() && app.state().is_in_home_folio, "the Home Folio");
    app.state().reload(Some(one.clone()));
    assert!(!app.state().view.is_reading());

    // Save As goes on in a file that is one's own.
    app.state().open_as(None, Some(one.clone()), true);
    app.settle();
    let (ctx, copy, before) = (app.ctx.clone(), home().join("copy.rno"), fs::read(&one).unwrap());
    crate::save_folio::picked(&ctx, app.state(), true, &copy);
    app.until("the copy", |state| state.saving.is_none());
    app.no_error();
    assert!(app.state().folio == copy && !app.state().view.is_reading());
    app.click(ADD);
    app.type_text("mine");
    app.key(Key::S, Modifiers::COMMAND);
    assert_eq!(app.texts(), ["one", "mine"]);
    assert!(fs::read(&one).unwrap() == before);

    // From the list of Folios
    let own = db::folio_path_for("listed").unwrap();
    db::init_folio(&own, false).unwrap();
    app.state().folios_panel.shown = true;
    app.until("the list", |_| true);
    let began = Instant::now();
    while !app.sees("Listed") {
        assert!(began.elapsed() < Duration::from_secs(20));
        std::thread::sleep(Duration::from_millis(50));
        app.frame(vec![]);
    }
    app.chat_menu("Listed");
    app.click(&t!("folios_read"));
    assert!(app.state().folio == own && app.state().view.is_reading());
}

/// `shared.txt` has a Folio with an owner, boris who may edit, and vera who may read. It also
/// has the file after a change of the owner.
fn stored(name: &str) -> &'static str {
    include_str!("../../inforno_core/tests/shared.txt").lines()
        .find_map(|l| l.strip_prefix(name)?.strip_prefix(' ')).unwrap()
}

fn shared() -> PathBuf {
    let path = home().join("cloud/notebook.rni");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    becomes(&path, "start");
    path
}

/// The file is now the one called `name`, as after a sync.
fn becomes(path: &Path, name: &str) {
    let hex = stored(name);
    let bytes: Vec<u8> = (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap()).collect();
    db::protected::atomic_write(path, &bytes).unwrap();
}

/// A note in the field at the end, which gets into the open Folio with Ctrl+S.
fn write(app: &mut App, text: &str) {
    app.click(ADD);
    app.type_text(text);
    app.key(Key::S, Modifiers::COMMAND);
}

fn unlock(app: &mut App, path: &Path, code: &str, reading: bool) {
    let (conn, folio) = Protected::open(path, code).unwrap();
    let protection = protect::Protection::new(folio, &conn);
    let state = app.state();
    *state = State::unlocked(state.perma.clone(), path.to_owned(), conn, protection, state.op_tx.clone(), reading);
    // From the first moment, before anything is drawn
    assert_eq!(state.view.is_reading(), reading || code == stored("vera"));
    app.settle();
}

fn owner_saves(path: &Path, code: &str, text: &str) {
    let (mut conn, mut folio) = Protected::open(path, code).unwrap();
    add_note(&conn, text);
    folio.save(&db::protected::image_of(&mut conn).unwrap()).unwrap();
}

#[test]
#[ignore = "the_app_without_a_window starts it"]
fn a_reader_starts_in_it() {
    let path = shared();
    let (owner, reader) = (stored("owner"), stored("vera"));
    let mut app = App::new(None, false);
    unlock(&mut app, &path, reader, false);
    let before = fs::read(&path).unwrap();
    assert!(app.state().view.is_reading());
    assert!(app.sees("Only for reading") && !app.sees("Only for reading ✏") && app.sees("from the owner"));
    assert!(app.sees(&t!("own_plain_btn")) && app.sees(&t!("own_plain_remark")) && app.sees(&t!("own_copy_btn")));
    for key in ["reader_drop", "no_undo", "reader_changes", "send_prompt_btn"] {
        assert!(!app.sees(&t!(key)), "{key}");
    }
    assert!(!app.sees(ADD));
    reading::stop(app.state());
    assert!(app.state().view.is_reading(), "it isn't theirs to choose");
    app.click(&t!("menu_folio"));
    assert_eq!(app.all("Only for reading").len(), 1, "no switch in the menu");
    app.key(Key::Escape, Modifiers::NONE);
    // They see what the owner saves, and stay in the mode.
    owner_saves(&path, owner, "newer");
    app.until("the newer version", |state| state.view.open_chats.values().any(|c| c.msg_pool.values().any(|m| m.content == "newer")));
    assert!(app.state().view.is_reading() && app.state().view.db_conn.execute("DELETE FROM rno_msg", []).is_err());
    assert!(fs::read(&path).unwrap() != before);

    // The owner can choose it, with one click back. New codes would go into the file.
    unlock(&mut app, &path, owner, true);
    assert!(app.state().view.is_reading() && app.sees("Only for reading ✏") && !app.sees(&t!("own_plain_btn")));
    let before = fs::read(&path).unwrap();
    app.click(&t!("menu_folio"));
    app.click(&t!("protect_new_code_btn"));
    app.key(Key::Escape, Modifiers::NONE);
    assert!(!app.sees(&t!("protect_preparing_title")) && fs::read(&path).unwrap() == before);
    app.click("Only for reading ✏");
    assert!(app.sees(ADD));
    // Locking keeps what they chose.
    reading::start(app.state());
    app.settle();
    app.click(&t!("menu_folio"));
    app.click(&t!("protect_lock_btn"));
    assert!(app.state().protect_ui.unlock.as_ref().unwrap().reading);
}

#[test]
#[ignore = "the_app_without_a_window starts it"]
fn an_encrypted_folio_opens_for_reading() {
    let (path, plain) = (shared(), folio("plain.rno", &["plain"]));
    let mut app = App::new(Some(&plain), false);
    let before = fs::read(&path).unwrap();
    for reading in [true, false] {
        app.state().open(None, Some(plain.clone()));
        protect::open_candidate(app.state(), path.clone(), reading);
        app.settle(); // the cursor is in the field
        app.type_text(stored("boris"));
        app.key(Key::Enter, Modifiers::NONE);
        app.until("the Folio", |state| state.protection.is_some());
        assert_eq!((app.state().view.is_reading(), app.sees(ADD)), (reading, !reading), "boris may edit");
        assert!(app.sees("from the owner"));
    }
    assert!(fs::read(&path).unwrap() == before);
}

fn go_on_in(app: &mut App, path: &Path) {
    app.settle(); // the pointer isn't down
    protect::picked(app.state(), FileOp::OwnCopy, path);
}

#[test]
#[ignore = "the_app_without_a_window starts it"]
fn a_reader_goes_on_in_an_own_copy() {
    let (path, reader) = (shared(), stored("vera"));
    let mut app = App::new(None, false);
    unlock(&mut app, &path, reader, false);
    let before = files(&home().join("cloud"));
    let name = protect::own_name(app.state(), "notebook".into());
    assert_eq!(name, "notebook_vera");
    app.click(&t!("own_plain_btn"));
    assert!(matches!(app.state().pending_file_dialog_op, Some(FileOp::OwnCopy)));
    assert!(db::folios_dir().unwrap().is_dir(), "the folder that is suggested");
    app.state().file_dialog = Default::default();
    app.state().pending_file_dialog_op = None;

    // Beside the shared file, and below it, only after saying so
    for beside in ["cloud/mine.rno", "cloud/below/mine.rno"] {
        fs::create_dir_all(home().join("cloud/below")).unwrap();
        go_on_in(&mut app, &home().join(beside));
        app.settle();
        assert!(app.sees(&t!("own_beside_save")), "{beside}");
        app.click(&t!("protect_cancel"));
        assert!(!home().join(beside).exists() && app.state().protection.is_some());
    }
    // The home folder has the shared file, and Inforno's own folder is below that.
    let (inside, outside) = (home().join("notebook.rni"), db::folio_path_for("mine").unwrap());
    fs::copy(&path, &inside).unwrap();
    unlock(&mut app, &inside, reader, false);
    go_on_in(&mut app, &outside);
    app.until("the copy", |state| state.protection.is_none());
    assert!(app.state().folio == outside);
    fs::copy(&path, outside.with_file_name("shared.rni")).unwrap();
    unlock(&mut app, &outside.with_file_name("shared.rni"), reader, false);
    go_on_in(&mut app, &outside.with_file_name("other.rno"));
    app.settle();
    assert!(app.sees(&t!("own_beside_save")) && !outside.with_file_name("other.rno").exists());
    unlock(&mut app, &path, reader, false);

    go_on_in(&mut app, &home().join("mine")); // gets its ending
    app.until("the copy", |state| state.protection.is_none());
    let mine = home().join("mine.rno");
    assert!(app.state().folio == mine && !app.state().view.is_reading() && app.sees("from the owner"));
    assert!(!app.sees(&t!("own_plain_btn")) && !app.sees("Only for reading"));
    app.click(ADD);
    app.type_text("my own");
    app.key(Key::S, Modifiers::COMMAND);
    app.no_error();
    assert_eq!(app.texts().last().unwrap(), "my own");
    drop(app);
    let conn = connect_folio_db(&mine).unwrap();
    assert_eq!(conn.query_row("SELECT count(*) FROM rno_msg WHERE content = 'my own'", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
    assert!(files(&home().join("cloud")) == before, "the shared file is as it was");

    // Whoever trusts the folder can save it there.
    let mut app = App::new(None, false);
    unlock(&mut app, &path, reader, false);
    let there = home().join("cloud/trusted.rno");
    go_on_in(&mut app, &there);
    app.settle();
    app.click(&t!("own_beside_save"));
    app.until("the copy", |state| state.protection.is_none());
    assert!(app.state().folio == there && there.is_file());
}

#[test]
#[ignore = "the_app_without_a_window starts it"]
fn an_editor_becomes_a_reader() {
    let path = shared();
    let mut app = App::new(None, false);
    // Nothing unsaved: the reading mode, by itself
    unlock(&mut app, &path, stored("boris"), false);
    assert!(app.sees(ADD) && !app.sees(&t!("own_plain_btn")));
    becomes(&path, "boris_reader");
    app.until("the reading mode", |state| state.view.is_reading());
    assert!(!app.sees(ADD) && app.sees(&t!("own_plain_btn")) && !app.sees(&t!("reader_drop")));

    // Something that isn't saved yet stays, and they can go on typing.
    becomes(&path, "start");
    unlock(&mut app, &path, stored("boris"), false);
    write(&mut app, "too late");
    becomes(&path, "boris_reader");
    let file = fs::read(&path).unwrap();
    app.until("the role", |state| !reading::may_edit(state));
    std::thread::sleep(Duration::from_secs(3)); // longer than the rest before an autosave
    app.settle();
    assert!(!app.state().view.is_reading() && app.sees(&t!("reader_changes")) && app.sees("✏ Only here"));
    write(&mut app, "and more");
    assert_eq!(app.texts(), ["from the owner", "too late", "and more"]);
    // Neither locking nor another Folio drops it silently.
    app.click(&t!("menu_folio"));
    app.click(&t!("protect_lock_btn"));
    assert_eq!(app.state().error_msg.take().as_deref(), Some(&*t!("reader_unsaved")));
    app.state().is_modal_open = false;
    let other = folio("other.rno", &["other"]);
    app.state().open(None, Some(other.clone()));
    assert_eq!(app.state().error_msg.take().as_deref(), Some(&*t!("reader_unsaved")));
    app.state().is_modal_open = false;
    protect::open_candidate(app.state(), path.clone(), false);
    assert!(app.state().error_msg.take().is_some() && app.state().protect_ui.unlock.is_none());
    app.settle();
    assert_eq!(app.texts().len(), 3);
    assert!(fs::read(&path).unwrap() == file, "nothing of it is in the file");
    // They drop it, and only read from then on.
    app.click(&t!("reader_drop"));
    app.until("the file", |state| state.view.is_reading());
    assert_eq!(app.texts(), ["from the owner"]);
    app.state().open(None, Some(other));
    app.no_error();
    assert_eq!(app.texts(), ["other"]);
}

#[test]
#[ignore = "the_app_without_a_window starts it"]
fn text_goes_into_the_copy() {
    let path = shared();
    let mut app = App::new(None, false);
    // While they type, their access ends. One text is a note already, one isn't.
    unlock(&mut app, &path, stored("boris"), false);
    write(&mut app, "a note");
    app.click(ADD);
    app.type_text("not a note yet");
    becomes(&path, "boris_removed");
    let file = fs::read(&path).unwrap();
    app.until("the end", |state| !reading::may_edit(state));
    app.settle();
    assert!(app.sees(&t!("protect_err_ended")) && app.sees(&t!("cut_close")) && !app.state().view.is_reading());
    app.type_text(", more");
    let mine = home().join("mine.rno");
    go_on_in(&mut app, &mine);
    app.frame(vec![]); // now it's being written
    assert!(app.state().protection.is_some());
    add_note(&app.state().view.db_conn, "meanwhile");
    app.until("the copy", |state| state.protection.is_none());
    app.no_error();
    assert!(app.state().view.changed.is_none() && !app.state().view.only_here);
    assert!(app.state().view.has_typed(), "it's still being typed");
    app.key(Key::S, Modifiers::COMMAND);
    assert_eq!(app.texts(), ["from the owner", "a note", "meanwhile", "not a note yet, more"]);
    drop(app);
    let conn = connect_folio_db(&mine).unwrap();
    assert_eq!(conn.query_row("SELECT count(*) FROM rno_msg", [], |r| r.get::<_, i64>(0)).unwrap(), 4);
    assert!(fs::read(&path).unwrap() == file);

    // Only a draft, and the file has a newer version: that isn't dropped either.
    becomes(&path, "start");
    let mut app = App::new(None, false);
    unlock(&mut app, &path, stored("boris"), false);
    app.click(ADD);
    app.type_text("a draft");
    becomes(&path, "boris_reader");
    app.until("the role", |state| !reading::may_edit(state));
    app.settle();
    assert!(!app.state().view.is_reading() && app.state().view.has_typed() && app.sees(&t!("reader_drop")));
    app.click(&t!("reader_drop"));
    app.until("the reading mode", |state| state.view.is_reading());
    assert!(!app.state().view.has_typed());
}

#[test]
#[ignore = "the_app_without_a_window starts it"]
fn a_reader_becomes_an_editor() {
    let path = shared();
    let mut app = App::new(None, false);
    unlock(&mut app, &path, stored("vera"), false);
    becomes(&path, "vera_editor");
    app.until("the role", |state| reading::may_edit(state));
    app.settle();
    // Nothing starts to be changeable by itself.
    assert!(app.state().view.is_reading() && !app.sees(ADD) && !app.sees(&t!("own_plain_btn")));
    let before = fs::read(&path).unwrap();
    app.click("Only for reading ✏");
    write(&mut app, "vera may edit");
    app.until("the save", |_| fs::read(&path).unwrap() != before);
    let (conn, _) = Protected::open(&path, stored("owner")).unwrap();
    assert_eq!(conn.query_row("SELECT count(*) FROM rno_msg WHERE content = 'vera may edit'", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
}

#[test]
#[ignore = "the_app_without_a_window starts it"]
fn nothing_is_created_for_reading() {
    // The Home Folio doesn't exist yet.
    let mut app = App::new(None, true);
    assert!(app.state().folio_unavailable.is_some() && !db::home_folio_file().unwrap().exists());
    let empty = home().join("empty.rno");
    fs::write(&empty, b"").unwrap();
    for path in [empty.clone(), home().join("gone.rno")] {
        app.state().open_as(None, Some(path.clone()), true);
        app.settle();
        assert!(app.state().folio_unavailable.is_some(), "{path:?}");
    }
    assert!(!home().join("gone.rno").exists() && fs::read(&empty).unwrap().is_empty());
}
