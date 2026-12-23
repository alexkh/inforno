//! Editing a note through the real chat view, without a window: the buttons
//! are found by their text in what egui paints, and clicked.

use egui::{Context, Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape, vec2};

use inforno_folio::db::{add_msg, mk_chat, mk_msg, open_scratch_folio};
use inforno_folio::types::{Chat, ChatMsg, MsgRole};
use inforno_render::host::ChatHost;
use inforno_render::view::ChatView;

/// A note whose text is adjusted for drawing: the table gets empty lines
/// around it, and `\(x\)` becomes `$x$`.
const WRITTEN: &str = "text\n| a | b |\n|---|---|\n| 1 | 2 |\nafter \\(x\\)";

/// An app with nothing of its own to add, like the web app.
#[derive(Default)]
struct Plain {
    errors: Vec<String>,
}

impl ChatHost for Plain {
    fn welcome(&self) -> String {
        "welcome".into()
    }
    fn error(&mut self, message: String) {
        self.errors.push(message);
    }
    fn save_score(&mut self, _bytes: Vec<u8>) {}
}

struct App {
    ctx: Context,
    view: ChatView,
    host: Plain,
    note: i64,
    time: f64,
    shapes: Vec<egui::epaint::ClippedShape>,
}

impl App {
    fn new() -> Self {
        let conn = open_scratch_folio().unwrap();
        let mut chat = Chat::default();
        mk_chat(&conn, &mut chat).unwrap();
        let mut note = ChatMsg { msg_role: MsgRole::Cell, content: WRITTEN.into(), ..Default::default() };
        mk_msg(&conn, &mut note).unwrap();
        let talkers: Vec<i64> = chat.talkers.iter().map(|t| t.id).collect();
        add_msg(&conn, chat.id, note.id, &talkers).unwrap();
        // Counts every write to a message.
        conn.execute_batch(
            "create table writes (n); create trigger count_writes after update on rno_msg
             begin insert into writes values (1); end;",
        )
        .unwrap();
        let (view, error) = ChatView::new(conn);
        assert_eq!(error, None);
        let mut app = Self { ctx: Context::default(), view, host: Plain::default(), note: note.id, time: 0.0, shapes: vec![] };
        app.settle();
        app
    }

    fn frame(&mut self, events: Vec<Event>) {
        self.time += 0.1;
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 900.0))),
            time: Some(self.time),
            focused: true,
            events,
            ..Default::default()
        };
        let (view, host) = (&mut self.view, &mut self.host);
        let out = self.ctx.run_ui(input, |ui| view.ui(ui, host, true));
        self.shapes = out.shapes;
    }

    fn settle(&mut self) {
        for _ in 0..4 {
            self.frame(vec![]);
        }
    }

    fn find(&self, text: &str) -> Option<Pos2> {
        fn look(shape: &Shape, text: &str) -> Option<Pos2> {
            match shape {
                Shape::Text(t) if t.galley.text() == text => Some(t.visual_bounding_rect().center()),
                Shape::Vec(shapes) => shapes.iter().find_map(|s| look(s, text)),
                _ => None,
            }
        }
        self.shapes.iter().find_map(|s| look(&s.shape, text))
    }

    fn click(&mut self, text: &str) {
        let pos = self.find(text).unwrap_or_else(|| panic!("{text:?} isn't on screen"));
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

    fn stored(&self) -> String {
        self.view.db_conn.query_row("select content from rno_msg where id = ?1", [self.note], |r| r.get(0)).unwrap()
    }

    fn writes(&self) -> i64 {
        self.view.db_conn.query_row("select count(*) from writes", [], |r| r.get(0)).unwrap()
    }

    fn msg(&self) -> &ChatMsg {
        let chat = &self.view.open_chats[&self.view.active_chat_id.unwrap()];
        &chat.msg_pool[&self.note]
    }
}

#[test]
fn looking_at_a_note_in_edit_mode_writes_nothing() {
    let mut app = App::new();
    app.click("📝 Edit");
    assert!(app.find("👁 View").is_some(), "in Edit mode");
    app.click("👁 View");
    assert!(app.find("📝 Edit").is_some(), "back in View mode");
    app.click("📝 Edit");
    app.key(Key::Escape, Modifiers::NONE);
    assert!(app.find("📝 Edit").is_some(), "Esc leaves Edit mode");
    app.click("📝 Edit");
    app.key(Key::S, Modifiers::COMMAND);
    assert!(app.find("📝 Edit").is_some(), "Ctrl+S leaves Edit mode");
    assert_eq!((app.stored().as_str(), app.writes()), (WRITTEN, 0));
    assert!(app.host.errors.is_empty());
}

#[test]
fn an_edit_changes_only_what_was_typed() {
    let mut app = App::new();
    app.click("📝 Edit"); // the cursor starts at the top
    app.type_text("New ");
    assert!(app.msg().is_unsaved);
    assert_eq!(app.writes(), 0, "typing alone isn't saved");
    app.key(Key::S, Modifiers::COMMAND);

    let edited = format!("New {WRITTEN}");
    assert_eq!(app.stored(), edited);
    assert!(!app.msg().is_unsaved);
    assert_eq!(app.msg().source(), edited);
    // Drawn as it will be after reopening the Folio, not as typed.
    assert_eq!(app.msg().content, inforno_folio::db::normalize_code_blocks(&edited));
    assert_eq!(app.writes(), 1);
}

#[test]
fn escape_puts_the_written_text_back() {
    let mut app = App::new();
    app.click("📝 Edit");
    app.type_text("New ");
    app.key(Key::Escape, Modifiers::NONE);
    assert_eq!(app.stored(), WRITTEN);
    assert_eq!(app.msg().source(), WRITTEN);
    assert!(!app.msg().is_unsaved);
}

#[test]
fn cancel_puts_the_written_text_back() {
    let mut app = App::new();
    app.click("📝 Edit");
    assert!(app.find("Save").is_none() && app.find("Cancel").is_none(), "nothing to save or cancel yet");
    app.type_text("New ");
    assert!(app.find("✏ Unsaved").is_none(), "the buttons say it");
    app.click("Cancel");
    assert!(app.find("📝 Edit").is_some(), "Cancel leaves Edit mode");
    assert!(app.find("Cancel").is_none());
    assert_eq!(app.stored(), WRITTEN);
    assert_eq!(app.msg().source(), WRITTEN);
    assert!(!app.msg().is_unsaved);
}

#[test]
fn save_keeps_editing_and_cancel_goes_back_to_it() {
    let mut app = App::new();
    app.click("📝 Edit");
    app.type_text("One ");
    app.click("Save");
    let saved = format!("One {WRITTEN}");
    assert_eq!((app.stored(), app.writes()), (saved.clone(), 1));
    assert!(app.find("👁 View").is_some(), "Save stays in Edit mode");
    assert!(app.find("Save").is_none() && app.find("Cancel").is_none(), "nothing changed since");

    app.type_text("two "); // no click needed, and the cursor hasn't moved
    assert_eq!(app.msg().source(), format!("One two {WRITTEN}"));
    app.click("Cancel");
    assert_eq!(app.stored(), saved);
    assert_eq!(app.msg().source(), saved);
}

#[test]
fn cancel_is_still_there_after_the_editor_loses_focus() {
    let mut app = App::new();
    app.click("📝 Edit");
    app.type_text("New ");
    app.click("📝 Note Cell"); // clicking elsewhere saves the draft, as before
    assert_eq!(app.stored(), format!("New {WRITTEN}"));
    app.click("Cancel");
    assert_eq!(app.stored(), WRITTEN);
}

#[test]
fn view_saves_and_leaves_edit_mode() {
    let mut app = App::new();
    app.click("📝 Edit");
    app.type_text("New ");
    app.click("👁 View");
    assert!(app.find("📝 Edit").is_some());
    assert!(app.find("Save").is_none() && app.find("Cancel").is_none());
    assert_eq!((app.stored(), app.writes()), (format!("New {WRITTEN}"), 1));
}

#[test]
fn a_failed_save_keeps_the_text_and_the_way_back() {
    let mut app = App::new();
    app.click("📝 Edit");
    app.type_text("New ");
    app.view.db_conn.execute_batch(
        "create trigger refuse before update on rno_msg begin select raise(abort, 'disk full'); end;",
    ).unwrap();
    app.click("Save");
    assert!(!app.host.errors.is_empty());
    assert!(app.msg().is_unsaved);
    assert_eq!(app.msg().source(), format!("New {WRITTEN}"));
    app.view.db_conn.execute_batch("drop trigger refuse;").unwrap();
    app.click("Cancel");
    assert_eq!(app.stored(), WRITTEN);
    assert!(!app.msg().is_unsaved);
}
