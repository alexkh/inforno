//! Editing a note through the real chat view, without a window: the buttons
//! are found by their text in what egui paints, and clicked.

use egui::{Context, Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape, vec2};

use inforno_folio::db::{add_msg, mk_chat, mk_msg, open_scratch_folio};
use inforno_folio::image;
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
    height: f32,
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
        let mut app = Self { ctx: Context::default(), view, host: Plain::default(), note: note.id, time: 0.0, height: 900.0, shapes: vec![] };
        app.settle();
        app
    }

    fn frame(&mut self, events: Vec<Event>) {
        self.time += 0.1;
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1200.0, self.height))),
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

// --- Another window on the same Folio ---

impl App {
    /// What another window did, and this one noticing it.
    fn elsewhere(&mut self, sql: &str) {
        self.view.db_conn.execute_batch(&sql.replace("NOTE", &self.note.to_string())).unwrap();
        self.view.reload_changed().unwrap();
        self.settle();
    }

    /// Every note of the open chat, in order, as the Folio has it.
    fn notes(&self) -> Vec<String> {
        let chat = &self.view.open_chats[&self.view.active_chat_id.unwrap()];
        chat.talkers[0].msg_ids.iter().map(|id| self.view.db_conn
            .query_row("select content from rno_msg where id = ?1", [id], |r| r.get(0)).unwrap()).collect()
    }
}

const CHANGE: &str = "update rno_msg set content = 'theirs' where id = NOTE";

#[test]
fn a_change_from_another_window_is_shown() {
    let mut app = App::new();
    app.elsewhere(CHANGE);
    assert!(app.find("theirs").is_some());
    app.elsewhere("update rno_chat set title = 'renamed there'");
    assert_eq!(app.view.db_chats[0].title, "renamed there");
    assert_eq!(app.view.open_chats[&app.view.active_chat_id.unwrap()].title, "renamed there");
}

#[test]
fn cancel_never_brings_back_what_another_window_replaced() {
    for leave in ["👁 View", "Escape"] {
        let mut app = App::new();
        app.click("📝 Edit"); // open, but nothing typed
        app.elsewhere(CHANGE);
        assert!(app.find("👁 View").is_some(), "still in Edit mode");
        if leave == "Escape" { app.key(Key::Escape, Modifiers::NONE) } else { app.click(leave) }
        assert!(app.find("📝 Edit").is_some());
        assert_eq!(app.stored(), "theirs", "{leave}");
    }
    // Typing starts from the new text, and Cancel goes back to it.
    let mut app = App::new();
    app.click("📝 Edit");
    app.elsewhere(CHANGE);
    app.type_text("My ");
    assert_eq!(app.msg().source(), "My theirs");
    app.click("Cancel");
    assert_eq!(app.stored(), "theirs");
}

#[test]
fn a_note_changed_in_both_windows_keeps_both_texts() {
    let mut app = App::new();
    app.click("📝 Edit");
    app.type_text("Mine ");
    let mine = format!("Mine {WRITTEN}");
    app.elsewhere(CHANGE);
    assert!(app.msg().is_unsaved && app.msg().source() == mine, "typing isn't disturbed");
    app.view.reload_changed().unwrap(); // the same change only counts once
    app.type_text("too ");
    app.key(Key::S, Modifiers::COMMAND);
    assert_eq!(app.notes(), [format!("Mine too {WRITTEN}"), "theirs".into()]);
    assert!(app.host.errors.is_empty());
}

#[test]
fn unsaved_text_survives_what_another_window_deletes() {
    // The note
    let mut app = App::new();
    app.click("📝 Edit");
    app.type_text("Mine ");
    app.elsewhere("delete from rno_msg_map where msg_id = NOTE; delete from rno_msg where id = NOTE");
    let id = app.view.active_chat_id.unwrap();
    assert_eq!(app.view.open_chats[&id].draft_note, format!("Mine {WRITTEN}"));
    // The whole chat
    let mut app = App::new();
    app.click("📝 Edit");
    app.type_text("Mine ");
    let id = app.view.active_chat_id.unwrap();
    app.view.open_chats.get_mut(&id).unwrap().draft_note = "a draft".into();
    inforno_folio::db::delete_chat(&app.view.db_conn, id).unwrap();
    app.elsewhere("");
    assert!(app.view.db_chats.is_empty() && !app.view.open_chats.contains_key(&id));
    let new = &app.view.open_chats[&app.view.active_chat_id.unwrap()];
    assert_eq!((new.id <= 0, new.draft_note.clone()), (true, format!("Mine {WRITTEN}\n\na draft")));
}

#[test]
fn a_change_elsewhere_leaves_drafts_tabs_and_muted_talkers_alone() {
    let mut app = App::new();
    let id = app.view.active_chat_id.unwrap();
    app.view.open_new_chat(Chat { draft_note: "new chat".into(), ..Default::default() }, false);
    app.settle();
    let chat = app.view.open_chats.get_mut(&id).unwrap();
    chat.draft_note = "a draft".into();
    chat.talkers[1].muted = true;
    let tabs = app.view.pane_tree.tiles.len();
    app.elsewhere(CHANGE);
    let chat = &app.view.open_chats[&id];
    assert_eq!((chat.draft_note.as_str(), chat.talkers[1].muted), ("a draft", true));
    assert_eq!(app.view.open_chats[&0].draft_note, "new chat");
    assert_eq!((app.view.pane_tree.tiles.len(), app.view.active_chat_id), (tabs, Some(0)));
    assert_eq!(app.notes().len(), 0, "the new chat isn't saved");
}

#[test]
fn a_note_starts_with_what_is_typed_wherever_the_empty_field_was_clicked() {
    let mut app = App::new();
    for (i, below) in [0.0, 14.0].into_iter().enumerate() {
        let pos = app.find("Click to add a note or executable script...").unwrap() + vec2(0.0, below);
        let button = |pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        app.frame(vec![Event::PointerMoved(pos)]);
        app.frame(vec![button(true)]);
        app.frame(vec![button(false)]);
        app.settle();
        // As a keyboard does it: a letter per frame.
        for letter in ["n", "e", "w"] {
            app.frame(vec![Event::Text(letter.into())]);
        }
        app.key(Key::S, Modifiers::COMMAND);
        let notes: Vec<String> = app.view.db_conn.prepare("select content from rno_msg order by id").unwrap()
            .query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
        assert_eq!((notes.len(), notes.last().unwrap().as_str()), (i + 2, "new"), "clicked {below} px lower");
    }
}

/// SQLite can refuse to write, because a Folio in memory can't grow any more or memory
/// ran out. What was typed must not disappear.
#[test]
fn a_note_that_does_not_fit_stays_in_its_field() {
    let mut app = App::new();
    let limit = |app: &App, size: i64| {
        app.view.db_conn.file_control(Some("main"), rusqlite::FileControl::SizeLimit(&mut { size })).unwrap();
    };
    app.view = ChatView::new(image::snapshot(&mut app.view.db_conn).unwrap()).0;
    app.settle();
    let chat = app.view.active_chat_id.unwrap();
    app.height = 4000.0;
    limit(&app, 0); // which means as large as it is now
    let typed = "A long note. ".repeat(800);
    app.click("Click to add a note or executable script...");
    app.type_text(&typed);
    app.key(Key::S, Modifiers::COMMAND);
    assert_eq!(app.view.open_chats[&chat].draft_note, typed);
    let errors = std::mem::take(&mut app.host.errors);
    assert!(!errors.is_empty() && errors.iter().all(|e| e == "Couldn't save the note: Held in memory, it can't grow beyond 2 GiB."), "{errors:?}");
    let notes = |app: &App| app.view.db_conn.query_row("select count(*) from rno_msg", [], |r| r.get::<_, i64>(0)).unwrap();
    assert_eq!(notes(&app), 1, "nothing of it is left behind");
    assert!(app.view.db_conn.is_autocommit());
    // The one that is there already
    app.click("📝 Edit");
    app.type_text(&typed);
    app.key(Key::S, Modifiers::COMMAND);
    assert!(app.msg().is_unsaved && app.msg().source().contains(&typed));
    assert!(!std::mem::take(&mut app.host.errors).is_empty());

    limit(&app, image::MAX_SIZE);
    app.click("📝 Edit");
    app.key(Key::S, Modifiers::COMMAND);
    assert!(app.stored().contains(&typed) && !app.msg().is_unsaved);
    let draft = std::mem::take(&mut app.view.open_chats.get_mut(&chat).unwrap().draft_note);
    app.settle();
    app.click("Click to add a note or executable script...");
    app.type_text(&draft);
    app.key(Key::S, Modifiers::COMMAND);
    assert_eq!((notes(&app), app.host.errors.len()), (2, 0));
}

// --- Someone who may only read the Folio ---

const LOCAL: &str = "✏ Only here";

fn reader() -> App {
    let mut app = App::new();
    (app.view.changed, app.view.only_here) = (Some(Default::default()), true);
    app.settle();
    app
}

#[test]
fn a_reader_sees_which_notes_the_file_has_not_got() {
    let mut app = reader();
    assert!(app.find(LOCAL).is_none() && app.find("✔ Saved").is_none(), "as in the file");
    app.click("📝 Edit");
    app.key(Key::Escape, Modifiers::NONE);
    assert!(app.find(LOCAL).is_none(), "only looked at");

    // Typing works as for anyone, and goes into the open Folio.
    app.click("📝 Edit");
    app.type_text("Mine ");
    app.key(Key::S, Modifiers::COMMAND);
    assert_eq!(app.stored(), format!("Mine {WRITTEN}"));
    assert!(app.find(LOCAL).is_some() && app.find("✔ Saved").is_none());

    // The same text as in the file again
    app.click("📝 Edit");
    for _ in 0..5 { app.key(Key::Delete, Modifiers::NONE); }
    app.key(Key::S, Modifiers::COMMAND);
    assert_eq!(app.stored(), WRITTEN);
    assert!(app.find(LOCAL).is_none());

    // Clicking elsewhere stores it too. Cancel puts it back.
    app.click("📝 Edit");
    app.type_text("Mine ");
    app.click("📝 Note Cell");
    assert_eq!(app.view.changed.as_ref().unwrap().len(), 1);
    app.click("Cancel");
    assert!(app.find(LOCAL).is_none() && app.view.changed.as_ref().unwrap().is_empty());

    // A new note
    app.click("Click to add a note or executable script...");
    app.type_text("new");
    app.key(Key::S, Modifiers::COMMAND);
    assert_eq!(app.notes(), [WRITTEN, "new"]);
    assert!(app.find(LOCAL).is_some());
    assert!(app.host.errors.is_empty());
}

#[test]
fn an_editor_never_sees_that_mark_until_they_may_only_read() {
    let mut app = reader();
    app.view.only_here = false;
    app.click("📝 Edit");
    app.type_text("Mine ");
    app.key(Key::S, Modifiers::COMMAND);
    assert!(app.find(LOCAL).is_none() && app.find("✔ Saved").is_some());
    // It is being saved, and that fails, because they may only read by now.
    let notes = app.view.changed.replace(Default::default()).unwrap();
    app.view.only_here = true;
    app.settle();
    assert!(app.find(LOCAL).is_none(), "nobody knows yet");
    app.view.not_filed(notes);
    app.settle();
    assert!(app.find(LOCAL).is_some());
    // What the file has is still the text from before.
    app.click("📝 Edit");
    for _ in 0..5 { app.key(Key::Delete, Modifiers::NONE); }
    app.key(Key::S, Modifiers::COMMAND);
    assert!(app.stored() == WRITTEN && app.find(LOCAL).is_none());
}

#[test]
fn dropped_changes_leave_nothing_behind() {
    let mut app = reader();
    let id = app.view.active_chat_id.unwrap();
    app.click("📝 Edit");
    app.type_text("Mine ");
    app.view.open_chats.get_mut(&id).unwrap().draft_note = "a draft".into();
    // The file's version takes the place of what is open.
    app.view.drop_typed();
    app.view.changed.as_mut().unwrap().clear();
    app.view.reload_changed().unwrap();
    app.settle();
    assert!(app.find("📝 Edit").is_some() && app.find("Cancel").is_none(), "not in Edit mode any more");
    assert_eq!((app.msg().source(), app.msg().is_unsaved), (WRITTEN, false));
    assert_eq!(app.view.open_chats[&id].draft_note, "");
    assert_eq!((app.notes(), app.writes()), (vec![WRITTEN.to_owned()], 0));
    assert!(app.find(LOCAL).is_none());
    // It can be edited again, and Cancel leads to the file's text.
    app.click("📝 Edit");
    app.type_text("Again ");
    app.click("Cancel");
    assert_eq!((app.stored().as_str(), app.msg().source()), (WRITTEN, WRITTEN));
}
