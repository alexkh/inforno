//! Searching through the real search field, results tab and chat view, without
//! a window: texts are found in what egui paints, and clicked.

use egui::{Color32, Context, Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape, vec2};

use inforno_folio::db::{add_msg, delete_chat, mk_chat, mk_msg, open_scratch_folio, set_chat_parent};
use inforno_folio::types::{Chat, ChatMsg, MsgRole};
use inforno_render::host::ChatHost;
use inforno_render::search::search_field;
use inforno_render::view::ChatView;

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
    size: egui::Vec2,
    time: f64,
    shapes: Vec<egui::epaint::ClippedShape>,
    /// The search field's own text, first thing in the side panel.
    field: Pos2,
}

fn note(view: &ChatView, chat: &Chat, text: &str) {
    let mut note = ChatMsg { msg_role: MsgRole::Cell, content: text.into(), ..Default::default() };
    mk_msg(&view.db_conn, &mut note).unwrap();
    let talkers: Vec<i64> = chat.talkers.iter().map(|t| t.id).collect();
    add_msg(&view.db_conn, chat.id, note.id, &talkers).unwrap();
}

impl App {
    /// A Folio with these chats, and the ids of the chats.
    fn new(chats: &[(&str, &[&str])]) -> (Self, Vec<i64>) {
        let (view, _) = ChatView::new(open_scratch_folio().unwrap());
        let mut ids = Vec::new();
        for (title, notes) in chats {
            let mut chat = Chat { title: title.to_string(), ..Default::default() };
            mk_chat(&view.db_conn, &mut chat).unwrap();
            notes.iter().for_each(|text| note(&view, &chat, text));
            ids.push(chat.id);
        }
        let mut app = Self {
            ctx: Context::default(), view, host: Plain::default(), size: vec2(1200.0, 900.0),
            time: 0.0, shapes: vec![], field: Pos2::new(60.0, 18.0),
        };
        app.settle();
        (app, ids)
    }

    fn frame(&mut self, events: Vec<Event>) {
        self.time += 0.1;
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
            time: Some(self.time),
            focused: true,
            events,
            ..Default::default()
        };
        let (view, host) = (&mut self.view, &mut self.host);
        let out = self.ctx.run_ui(input, |ui| {
            egui::Panel::left("side").exact_size(218.0).show(ui, |ui| search_field(ui, view).unwrap());
            view.ui(ui, host, true);
        });
        self.shapes = out.shapes;
    }

    fn settle(&mut self) {
        for _ in 0..6 {
            self.frame(vec![]);
        }
    }

    /// Every text on screen, with where it is.
    fn texts(&self) -> Vec<(String, Pos2)> {
        fn collect(shape: &Shape, clip: Rect, texts: &mut Vec<(String, Pos2)>) {
            match shape {
                Shape::Text(t) if clip.intersects(t.visual_bounding_rect()) => {
                    texts.push((t.galley.text().to_string(), t.visual_bounding_rect().center()));
                }
                Shape::Vec(shapes) => shapes.iter().for_each(|s| collect(s, clip, texts)),
                _ => {}
            }
        }
        let mut texts = Vec::new();
        self.shapes.iter().for_each(|s| collect(&s.shape, s.clip_rect, &mut texts));
        texts
    }

    fn shows(&self, text: &str) -> bool {
        self.texts().iter().any(|(t, _)| t.contains(text))
    }

    /// How many occurrences are marked: filled in the highlight's colour.
    fn marks(&self) -> usize {
        fn count(shape: &Shape, fill: Color32) -> usize {
            match shape {
                Shape::Rect(r) => (r.fill == fill) as usize,
                Shape::Vec(shapes) => shapes.iter().map(|s| count(s, fill)).sum(),
                _ => 0,
            }
        }
        let dark = self.ctx.global_style().visuals.dark_mode;
        let fill = if dark { Color32::from_rgb(110, 85, 0) } else { Color32::from_rgb(255, 225, 120) };
        self.shapes.iter().map(|s| count(&s.shape, fill)).sum()
    }

    fn click_at(&mut self, pos: Pos2) {
        let button = |pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        self.frame(vec![Event::PointerMoved(pos)]);
        self.frame(vec![button(true)]);
        self.frame(vec![button(false)]);
        self.settle();
    }

    fn click(&mut self, text: &str) {
        let found = self.texts().into_iter().find(|(t, _)| t == text);
        self.click_at(found.unwrap_or_else(|| panic!("{text:?} isn't on screen: {:?}", self.texts())).1);
    }

    fn key(&mut self, key: Key, modifiers: Modifiers) {
        let event = |pressed| Event::Key { key, physical_key: None, pressed, repeat: false, modifiers };
        self.frame(vec![event(true)]);
        self.frame(vec![event(false)]);
        self.settle();
    }

    /// Replaces what is in the search field.
    fn fill(&mut self, text: &str) {
        self.click_at(self.field);
        self.key(Key::A, Modifiers::COMMAND);
        if text.is_empty() {
            self.key(Key::Backspace, Modifiers::NONE);
        } else {
            self.frame(vec![Event::Text(text.into())]);
        }
        self.settle();
        assert_eq!(self.view.search_query, text);
    }

    fn search(&mut self, text: &str) {
        self.fill(text);
        self.key(Key::Enter, Modifiers::NONE);
    }
}

#[test]
fn enter_or_the_button_searches_and_a_result_opens_highlighted() {
    let (mut app, ids) = App::new(&[
        ("Кухня", &["Ёлочный пирог", "ничего"]),
        ("Праздник", &["Купить ЕЛОЧНЫЕ игрушки и ёлочный дождик"]),
        ("Ёлочный базар", &["адрес"]),
    ]);
    assert!(app.shows("Search chats…"));
    app.fill("елочны");
    assert!(!app.shows("Search results"), "typing alone doesn't search");
    app.key(Key::Enter, Modifiers::NONE);
    assert!(app.shows("Search results for “елочны”") && app.shows("🔍 Search: елочны"));
    assert_eq!(app.texts().iter().filter(|(t, _)| t == "In the chat title").count(), 1);
    assert!(app.shows("Ёлочный пирог") && !app.shows("ничего"));

    app.click("Праздник");
    assert_eq!(app.view.active_chat_id, Some(ids[1]));
    assert_eq!(app.marks(), 2, "both spellings, whatever the case");

    // The button does the same as Enter.
    app.fill("пирог");
    app.click("🔍");
    assert!(app.shows("Search results for “пирог”"));
    assert!(app.host.errors.is_empty());
}

#[test]
fn emptying_the_field_removes_the_highlights() {
    let (mut app, _) = App::new(&[("one", &["a needle"])]);
    app.search("NEEDLE");
    app.click("one");
    assert_eq!(app.marks(), 1);
    app.fill("need");
    assert_eq!(app.marks(), 1, "only an empty field removes them");
    app.fill("");
    assert_eq!(app.marks(), 0);
    let tabs = app.view.pane_tree.tiles.len();
    for nothing in ["", "   "] {
        app.search(nothing);
        app.click("🔍");
    }
    assert_eq!(app.view.pane_tree.tiles.len(), tabs, "an empty query opens no tab");
}

#[test]
fn wildcards_find_only_themselves() {
    let (mut app, _) = App::new(&[("discount", &["100% off"]), ("other", &["100 off"])]);
    app.search("%");
    assert!(app.shows("100% off") && !app.shows("100 off"));
    app.search("_");
    assert!(app.shows("Nothing found."));
}

#[test]
fn a_sub_chat_opens_from_the_results() {
    let (mut app, ids) = App::new(&[("parent", &["top"]), ("child", &["hidden treasure"])]);
    set_chat_parent(&app.view.db_conn, ids[1], Some(ids[0])).unwrap();
    app.view.reload_db_chats();
    app.search("treasure");
    app.click("child");
    assert_eq!((app.view.active_chat_id, app.marks()), (Some(ids[1]), 1));
}

#[test]
fn a_deleted_chat_leaves_the_results() {
    let (mut app, ids) = App::new(&[("first", &["a needle"]), ("second", &["a needle"])]);
    app.search("needle");
    assert!(app.shows("first") && app.shows("second"));
    let report = delete_chat(&app.view.db_conn, ids[0]).unwrap();
    app.view.forget_deleted_chats(&report.chats);
    app.settle();
    assert!(!app.shows("first") && app.shows("second"));
}

#[test]
fn long_titles_and_queries_stay_inside_a_narrow_tab() {
    let title = "A very long chat title that doesn't fit on the screen of a phone";
    let (mut app, _) = App::new(&[(title, &["needle ".repeat(40).as_str()]), ("", &["untitled needle"])]);
    app.size = vec2(390.0, 700.0);
    app.search("needle");
    app.settle();
    for clipped in &app.shapes {
        // Below the bar with the tabs, which scrolls sideways.
        if let Shape::Rect(r) = &clipped.shape && r.rect.top() > 40.0 {
            assert!(r.rect.right() <= 390.5, "{:?}", r.rect);
        }
    }
    app.click("…"); // the chat without a title
    assert!(app.shows("untitled needle"));
}

#[test]
fn a_large_folio_is_searched_over_several_frames() {
    let (mut app, _) = App::new(&[("last", &["the end"])]);
    let mut chat = Chat { title: "large".into(), ..Default::default() };
    mk_chat(&app.view.db_conn, &mut chat).unwrap();
    let text = "Много слов, но не то самое. ".repeat(40_000);
    (0..30).for_each(|_| note(&app.view, &chat, &text));

    app.fill("THE END");
    app.frame(vec![Event::Key { key: Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }]);
    let mut frames = 0;
    while !app.shows("the end") {
        assert!(app.shows("Searching…") || frames < 2, "it says so");
        assert!(!app.shows("Nothing found."), "not before it's sure");
        app.frame(vec![]);
        frames += 1;
        assert!(frames < 1000);
    }
    assert!(frames > 3, "60 MB in {frames} frames");
    app.settle();
    assert!(!app.shows("Searching…"));
}

#[test]
fn a_search_that_fails_says_so_once() {
    let (mut app, _) = App::new(&[("one", &["a needle"])]);
    app.fill("needle");
    app.view.db_conn.execute_batch("PRAGMA foreign_keys = OFF; DROP TABLE rno_msg_map").unwrap();
    app.key(Key::Enter, Modifiers::NONE);
    assert_eq!(app.host.errors.len(), 1, "{:?}", app.host.errors);
}
