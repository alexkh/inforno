//! The reading mode in the real chat view, without a window: nothing in the Folio can
//! be changed, and no script runs. Each test first shows that the same thing works
//! while editing, so that it can't pass because nothing was found.

use egui::{Context, Event, Key, Modifiers, OutputCommand, PointerButton, Pos2, RawInput, Rect, Shape, vec2};

use inforno_folio::db::{add_msg, mk_chat, mk_msg, open_scratch_folio};
use inforno_folio::image;
use inforno_folio::search::{SearchScope, search_chats};
use inforno_folio::types::{Chat, ChatMsg, MsgRole};
use inforno_render::host::ChatHost;
use inforno_render::view::ChatView;

const NOTE: &str = "a *note*\n| a | b |\n|---|---|\n| 1 | 2 |";
const SCRIPT: &str = "```rhai\nlet x = 1;\n```";
const SCORE: &str = "```abc\nX:1\nK:C\nCDEF|\n```";
const ADD: &str = "Click to add a note or executable script...";

#[derive(Default)]
struct Host {
    errors: Vec<String>,
    runs: usize,
}

impl ChatHost for Host {
    fn welcome(&self) -> String {
        "welcome".into()
    }
    fn error(&mut self, message: String) {
        self.errors.push(message);
    }
    fn save_score(&mut self, _bytes: Vec<u8>) {}
    fn runs_scripts(&self) -> bool {
        true
    }
    fn run_script(&mut self, _code: &str) -> String {
        self.runs += 1;
        "ran".into()
    }
}

struct App {
    ctx: Context,
    view: ChatView,
    host: Host,
    chats: [i64; 2],
    time: f64,
    shapes: Vec<egui::epaint::ClippedShape>,
    copied: Option<String>,
}

impl App {
    /// A chat with these messages, and an empty one.
    fn new(messages: &[(MsgRole, &str)]) -> Self {
        let conn = open_scratch_folio().unwrap();
        let mut empty = Chat { title: "Empty".into(), ..Default::default() };
        mk_chat(&conn, &mut empty).unwrap();
        let mut chat = Chat { title: "Full".into(), ..Default::default() };
        mk_chat(&conn, &mut chat).unwrap();
        let talkers: Vec<i64> = chat.talkers.iter().map(|t| t.id).collect();
        for (role, text) in messages {
            let mut msg = ChatMsg { msg_role: role.clone(), content: (*text).into(), ..Default::default() };
            mk_msg(&conn, &mut msg).unwrap();
            add_msg(&conn, chat.id, msg.id, &talkers).unwrap();
        }
        let (mut view, error) = ChatView::new(conn);
        assert_eq!(error, None);
        view.load_chat(chat.id);
        inforno_render::panes::open_chat_in_tab(&mut view, chat.id);
        let mut app = Self { ctx: Context::default(), view, host: Host::default(), chats: [chat.id, empty.id], time: 0.0, shapes: vec![], copied: None };
        app.settle();
        app
    }

    fn frame(&mut self, events: Vec<Event>) {
        self.time += 0.1;
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1400.0, 1000.0))),
            time: Some(self.time),
            focused: true,
            events,
            ..Default::default()
        };
        let (view, host) = (&mut self.view, &mut self.host);
        let out = self.ctx.run_ui(input, |ui| view.ui(ui, host, true));
        self.shapes = out.shapes;
        for command in out.platform_output.commands {
            if let OutputCommand::CopyText(text) = command {
                self.copied = Some(text);
            }
        }
    }

    fn settle(&mut self) {
        for _ in 0..4 {
            self.frame(vec![]);
        }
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
        let pos = *self.all(text).first().unwrap_or_else(|| panic!("{text:?} isn't on screen"));
        self.click_at(pos);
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

    fn image(&mut self) -> Vec<u8> {
        image::encode(&mut self.view.db_conn).unwrap()
    }

    /// Every text of the open chat, in its order.
    fn texts(&self) -> Vec<String> {
        let chat = &self.view.open_chats[&self.chats[0]];
        chat.talkers[0].msg_ids.iter().map(|id| chat.msg_pool[id].source().to_owned()).collect()
    }
}

/// Everything that can change a message or run something, by its text on the screen.
const CHANGES: [&str; 4] = ["📝 Edit", "🔧", "▶ Run", ADD];

#[test]
fn nothing_that_changes_the_folio_is_there() {
    let mut app = App::new(&[(MsgRole::Cell, NOTE), (MsgRole::Cell, SCRIPT), (MsgRole::User, "question"), (MsgRole::Assistant, "answer")]);
    for text in CHANGES {
        assert!(app.sees(text), "{text} while editing");
    }
    assert_eq!(app.all("🔧").len(), 4, "one for each message");
    app.view.set_reading(true).unwrap();
    app.settle();
    for text in CHANGES {
        assert!(!app.sees(text), "{text} in the reading mode");
    }
    assert!(!app.sees("✔ Saved"));
    // Reading and copying stay.
    for text in ["🗐", "Raw", "question", "answer"] {
        assert!(app.sees(text), "{text}");
    }
    app.click("🗐");
    assert!(app.copied.is_some());
    app.view.set_reading(false).unwrap();
    app.settle();
    for text in CHANGES {
        assert!(app.sees(text), "{text} while editing again");
    }
}

#[test]
fn a_script_runs_only_while_editing() {
    let mut app = App::new(&[(MsgRole::Cell, SCRIPT)]);
    app.click("▶ Run");
    assert_eq!(app.host.runs, 1);
    app.view.set_reading(true).unwrap();
    app.settle();
    assert!(!app.sees("▶ Run"));
    assert!(app.sees("rhai") || app.sees("let x = 1;\n") || app.sees("let x = 1;"), "as code");
}

#[test]
fn the_source_of_a_note_can_be_read_but_not_changed() {
    let mut app = App::new(&[(MsgRole::Cell, NOTE)]);
    app.view.set_reading(true).unwrap();
    app.settle();
    let before = app.image();
    app.click("Raw");
    let at = *app.all(NOTE).first().expect("as it was written");
    app.click_at(at);
    app.type_text("typed");
    app.key(Key::Backspace, Modifiers::NONE);
    app.key(Key::S, Modifiers::COMMAND);
    app.frame(vec![Event::Paste("pasted".into())]);
    app.settle();
    assert_eq!(app.texts(), [NOTE]);
    assert!(app.sees(NOTE));
    app.key(Key::A, Modifiers::COMMAND);
    app.frame(vec![Event::Copy]);
    assert_eq!(app.copied.as_deref(), Some(NOTE));
    app.frame(vec![Event::Cut]);
    app.settle();
    assert_eq!(app.texts(), [NOTE]);
    assert!(!app.view.has_typed());
    assert!(app.image() == before);
    assert_eq!(app.host.errors, Vec::<String>::new(), "nothing even tried to write");
    app.click("Raw");
    assert!(!app.sees(NOTE), "drawn again");
    // While editing it's the editor's turn again.
    app.click("Raw");
    app.view.set_reading(false).unwrap();
    app.settle();
    assert!(!app.sees(NOTE) && app.sees("📝 Edit"));
}

#[test]
fn a_note_that_was_being_edited_goes_back_to_view() {
    let mut app = App::new(&[(MsgRole::Cell, NOTE)]);
    app.click("📝 Edit");
    assert!(app.sees("👁 View"));
    app.view.set_reading(true).unwrap();
    app.settle();
    assert!(!app.sees("👁 View") && !app.sees(NOTE), "drawn, not as it was written");
    app.type_text("typed");
    assert!(!app.view.has_typed());
    app.key(Key::S, Modifiers::COMMAND);
    assert_eq!((app.texts(), app.host.errors.len()), (vec![NOTE.to_owned()], 0));
    app.view.set_reading(false).unwrap();
    app.settle();
    assert!(app.sees("📝 Edit"), "and stays there");
}

#[test]
fn typed_text_is_noticed_before_reading_starts() {
    let mut app = App::new(&[(MsgRole::Cell, NOTE)]);
    assert!(!app.view.has_typed());
    app.click("📝 Edit");
    app.type_text("more ");
    assert!(app.view.has_typed(), "in a note");
    app.key(Key::S, Modifiers::COMMAND);
    assert!(!app.view.has_typed());
    app.click(ADD);
    app.type_text("draft");
    assert!(app.view.has_typed(), "in the field for a new note");
    app.key(Key::S, Modifiers::COMMAND);
    assert!(!app.view.has_typed());
    assert_eq!(app.texts().last().unwrap(), "draft");
}

#[test]
fn an_empty_chat_has_no_field_for_a_note() {
    let mut app = App::new(&[]);
    assert!(app.sees(ADD));
    app.view.set_reading(true).unwrap();
    app.settle();
    assert!(!app.sees(ADD) && app.sees("welcome"));
}

/// If a place were forgotten, SQLite would still refuse it, and what is on the screen
/// would stay as in the Folio.
#[test]
fn sqlite_refuses_to_write() {
    let mut app = App::new(&[(MsgRole::Cell, NOTE)]);
    let [chat, empty] = app.chats;
    app.view.set_reading(true).unwrap();
    let before = app.image();
    assert!(app.view.rename_chat(chat, "Another").is_err());
    assert!(app.view.move_chat(chat, Some(empty)).is_err());
    assert!(app.view.db_chats.iter().all(|c| c.title != "Another" && c.parent.is_none()));
    assert_eq!(app.view.open_chats[&chat].title, "Full");
    for sql in ["DELETE FROM rno_msg", "CREATE TABLE mine (a)", "VACUUM"] {
        assert!(app.view.db_conn.execute_batch(sql).is_err(), "{sql}");
    }
    assert!(app.image() == before, "a whole image can still be taken");

    // A newer version of the file comes on another connection.
    let newer = image::decode(&before).unwrap();
    newer.execute("UPDATE rno_msg SET content = 'newer'", []).unwrap();
    app.view.replace_conn(newer).unwrap();
    app.view.reload_changed().unwrap();
    assert_eq!(app.texts(), ["newer"]);
    assert!(app.view.is_reading() && app.view.rename_chat(chat, "Another").is_err());
    assert_eq!(search_chats(&app.view.db_conn, "newer", SearchScope::User).unwrap().len(), 1);

    app.view.set_reading(false).unwrap();
    app.view.rename_chat(chat, "Another").unwrap();
    assert!(app.view.move_chat(chat, Some(empty)).unwrap());
}

#[test]
fn the_text_beside_a_score_can_only_be_selected() {
    let mut app = App::new(&[(MsgRole::Cell, SCORE)]);
    let source = "X:1\nK:C\nCDEF|\n";
    app.view.pending_score_panes.push((source.into(), None, inforno_render::panes::ScorePlace::Tab));
    app.settle();
    let typed = |app: &mut App| {
        let at = *app.all(source).first().or(app.all(source.trim_end()).first()).expect("the text of the score");
        app.click_at(at);
        app.type_text("z");
        app.view.pane_tree.tiles.iter().any(|(_, tile)| {
            matches!(tile, egui_tiles::Tile::Pane(inforno_render::panes::Pane::Score { source }) if source.contains('z'))
        })
    };
    app.view.set_reading(true).unwrap();
    app.settle();
    assert!(!typed(&mut app));
    app.view.set_reading(false).unwrap();
    app.settle();
    assert!(typed(&mut app));
}
