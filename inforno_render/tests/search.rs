//! Searching through the real search field, results tab and chat view, without
//! a window: texts are found in what egui paints, and clicked. Further down, in
//! several Folios: there the test lists them, looks into them and opens one, as
//! an app does.

use std::{collections::BTreeMap, path::{Path, PathBuf}, time::Duration};

use egui::{Color32, Context, Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape, vec2};

use inforno_folio::db::{add_msg, delete_chat, mk_chat, mk_msg, open_scratch_folio, set_chat_parent};
use inforno_folio::image;
use inforno_folio::types::{Chat, ChatMsg, MsgRole};
use inforno_render::host::ChatHost;
use inforno_render::reach::{Answer, Errand, Look, Place};
use inforno_render::search::search_field;
use inforno_render::view::ChatView;
use rusqlite::Connection;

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
            egui::Panel::left("side").default_size(218.0).show(ui, |ui| {
                ui.take_available_width(); // as the list of chats does
                search_field(ui, view).unwrap();
            });
            view.ui(ui, host, true);
        });
        self.shapes = out.shapes;
        let side = egui::PanelState::load(&self.ctx, egui::Id::new("side")).map(|panel| panel.outer_rect.width());
        assert!(side.is_none_or(|width| width < 219.0), "the panel grows: {side:?}");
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

fn folio(chats: &[(&str, &str)]) -> Connection {
    let conn = open_scratch_folio().unwrap();
    for (title, text) in chats {
        let mut chat = Chat { title: title.to_string(), ..Default::default() };
        mk_chat(&conn, &mut chat).unwrap();
        let mut note = ChatMsg { msg_role: MsgRole::Cell, content: text.to_string(), ..Default::default() };
        mk_msg(&conn, &mut note).unwrap();
        let talkers: Vec<i64> = chat.talkers.iter().map(|t| t.id).collect();
        add_msg(&conn, chat.id, note.id, &talkers).unwrap();
    }
    conn
}

fn chat_id(conn: &Connection, title: &str) -> i64 {
    conn.query_row("SELECT id FROM rno_chat WHERE title = ?1", [title], |r| r.get(0)).unwrap()
}

/// The app's Folios, `None` for one that is locked.
struct Shelf {
    folios: BTreeMap<PathBuf, Option<Connection>>,
    listed: Vec<Place>,
    /// The arrow of a result was clicked.
    right: bool,
}

impl Shelf {
    fn new() -> Self {
        let trips = folio(&[("Trips", "nothing here"), ("Riga", "a needle in Riga")]);
        set_chat_parent(&trips, chat_id(&trips, "Riga"), Some(chat_id(&trips, "Trips"))).unwrap();
        let folios: BTreeMap<PathBuf, Option<Connection>> = [
            ("/a/open.rno", Some(folio(&[("Here", "the first needle"), ("Other", "hay")]))),
            ("/a/trips.rno", Some(trips)),
            ("/b/secret.rne", None),
            ("/b/work.rno", Some(folio(&[("Tasks", "find the NEEDLE"), ("Needles", "title")]))),
        ].into_iter().map(|(k, c)| (k.into(), c)).collect();
        let listed = folios.keys().map(|key| Place {
            key: key.clone(),
            name: key.file_stem().unwrap().to_string_lossy().into(),
            group: key.parent().unwrap().file_name().unwrap().to_string_lossy().into(),
        }).collect();
        Self { folios, listed, right: false }
    }

    fn view(&mut self, key: &str) -> ChatView {
        let (mut view, error) = ChatView::new(image::snapshot(self.folios.get_mut(Path::new(key)).unwrap().as_mut().unwrap()).unwrap());
        assert_eq!(error, None);
        view.reach.here = self.listed.iter().find(|p| p.key == Path::new(key)).unwrap().clone();
        view
    }

    fn open(&mut self, key: &str) -> App {
        let (mut app, _) = App::new(&[]);
        app.view = self.view(key);
        app.settle();
        app
    }

    /// What an app does between frames.
    fn serve(&self, app: &mut App) -> Vec<Errand> {
        app.view.reach.listed = app.view.reach.listing.then(|| self.listed.clone());
        let mut done = Vec::new();
        while let Some(errand) = app.view.reach.next_errand() {
            for key in &errand.places {
                let answer = match &self.folios[key] {
                    None => Answer::Skipped,
                    Some(conn) => {
                        let mut look = Look::new(conn, &errand.query).unwrap();
                        while look.step(conn, Duration::MAX).unwrap() {}
                        Answer::Found { hits: look.hits(), done: true }
                    }
                };
                app.view.search_answer(errand.search, key, answer);
            }
            done.push(errand);
        }
        app.settle();
        done
    }

    fn menu(&self, app: &mut App) {
        app.click("▼");
        self.serve(app);
    }

    fn search(&self, app: &mut App, text: &str) -> Vec<Errand> {
        app.search(text);
        self.serve(app)
    }

    /// Clicks a result in another Folio and opens it, as an app does.
    fn follow(&mut self, app: &mut App, result: &str, encrypted: bool) -> bool {
        app.click(result);
        let mut target = app.view.reach.take_clicked().expect("a result in another Folio");
        target.right = self.right;
        let mut view = self.view(target.key.to_str().unwrap());
        let found = view.go_on(app.view.carry_searches(target, encrypted));
        app.view = view;
        app.settle();
        found
    }
}

fn count(app: &App, text: &str) -> usize {
    app.texts().iter().filter(|(t, _)| t == text).count()
}

#[test]
fn only_the_open_folio_is_searched_at_first() {
    let mut shelf = Shelf::new();
    let mut app = shelf.open("/a/open.rno");
    assert!(shelf.search(&mut app, "needle").is_empty(), "the app has nothing to look for");
    assert!(app.shows("the first needle"));
    assert!(!app.shows("open") && !app.shows("In Folios"), "no names are needed");
}

#[test]
fn folios_and_folders_are_chosen_in_the_menu() {
    let mut shelf = Shelf::new();
    let mut app = shelf.open("/a/open.rno");
    shelf.menu(&mut app);
    for shown in ["This Folio", "a", "trips", "b", "secret", "work"] {
        assert_eq!(count(&app, shown), 1, "{shown}");
    }
    assert_eq!(count(&app, "open"), 0, "it is there as this Folio already");
    app.click("trips");
    assert!(app.shows("In Folios: 2"), "the menu stays open for more");
    app.click("b"); // the whole folder
    assert!(app.shows("In Folios: 4"));
    app.click("work");
    assert!(app.shows("In Folios: 3"));
    app.click("This Folio");
    assert!(app.shows("In Folios: 2"), "the open one can be left out");
    app.click("Only this Folio");
    assert!(!app.shows("In Folios"));
    app.click("This Folio");
    assert!(!app.shows("In Folios"), "nowhere at all isn't possible");
    app.click("All");
    assert!(app.shows("In Folios: 4"));
    let errands = shelf.search(&mut app, "needle");
    let places: Vec<_> = errands[0].places.iter().map(|p| p.to_str().unwrap()).collect();
    assert_eq!(places, ["/a/trips.rno", "/b/secret.rne", "/b/work.rno"], "as they are listed");
}

fn everywhere(shelf: &mut Shelf, key: &str) -> App {
    let mut app = shelf.open(key);
    shelf.menu(&mut app);
    app.click("All");
    shelf.search(&mut app, "needle");
    app
}

#[test]
fn results_are_grouped_and_nothing_says_which_folio_was_skipped() {
    let mut shelf = Shelf::new();
    let app = everywhere(&mut shelf, "/a/open.rno");
    for shown in ["open", "Here", "trips", "Trips", "Riga", "work", "Tasks", "Needles"] {
        assert!(count(&app, shown) >= 1, "{shown}: {:?}", app.texts());
    }
    assert!(app.shows("Folios that couldn't be searched: 1"));
    assert!(!app.shows("secret") && !app.shows("Searching…"));
    let y = |text: &str| app.texts().iter().find(|(t, _)| t == text).unwrap().1.y;
    assert!(y("Here") < y("Riga") && y("Riga") < y("Tasks"));
}

#[test]
fn a_result_in_another_folio_opens_it_and_the_results_stay() {
    let mut shelf = Shelf::new();
    let mut app = everywhere(&mut shelf, "/a/open.rno");
    assert!(shelf.follow(&mut app, "Riga", false));
    let riga = chat_id(&app.view.db_conn, "Riga");
    assert_eq!((app.view.active_chat_id, app.marks()), (Some(riga), 1));
    assert_eq!(app.view.search_query, "needle");
    assert!(app.shows("🔍 Search: needle"), "the results have a tab still");
    assert!(app.shows("In Folios: 4"), "the choice stays");
    assert_eq!(app.view.open_chats.len(), 1, "no other chat was opened");
    assert!(shelf.serve(&mut app).is_empty(), "nothing is looked for twice");

    // From there into a third one, and back into the first.
    app.click("  🔍 Search: needle ✖");
    assert!(shelf.follow(&mut app, "Tasks", false));
    app.click("  🔍 Search: needle ✖");
    app.click("Tasks");
    assert!(app.view.reach.take_clicked().is_none(), "it is open");
    app.click("  🔍 Search: needle ✖");
    assert!(shelf.follow(&mut app, "Here", false));
    assert_eq!(app.marks(), 1);
}

#[test]
fn a_result_opens_beside_the_results_once() {
    let mut shelf = Shelf::new();
    shelf.right = true;
    for (result, first) in [("Tasks", false), ("Needles", true)] {
        let mut app = everywhere(&mut shelf, "/a/open.rno");
        assert!(shelf.follow(&mut app, result, false));
        let id = chat_id(&app.view.db_conn, result);
        assert_eq!(app.view.db_chats[0].id == id, first, "it is what the Folio would show anyway");
        app.view.update_tile_labels();
        assert_eq!(app.view.chat_locations[&id].len(), 1);
        assert!(app.shows("Search results for “needle”") && app.view.active_chat_id == Some(id));
    }
}

#[test]
fn an_unfinished_search_goes_on_after_opening_a_result() {
    let mut shelf = Shelf::new();
    let mut app = shelf.open("/a/open.rno");
    shelf.menu(&mut app);
    app.click("All");
    app.search("needle");
    let errand = app.view.reach.next_errand().unwrap();
    let conn = shelf.folios[Path::new("/a/trips.rno")].as_ref().unwrap();
    let mut look = Look::new(conn, "needle").unwrap();
    look.step(conn, Duration::MAX).unwrap();
    app.view.search_answer(errand.search, &errand.places[0], Answer::Found { hits: look.hits(), done: true });
    app.settle();
    assert!(app.shows("Searching…"));
    shelf.follow(&mut app, "Riga", false);
    assert!(!app.view.search_answer(errand.search, &errand.places[1], Answer::Skipped), "the old one ends");
    let again = shelf.serve(&mut app);
    assert_eq!(again[0].places, errand.places[1..], "only what is missing");
    app.click("  🔍 Search: needle ✖");
    assert!(app.shows("Tasks") && app.shows("Folios that couldn't be searched: 1") && !app.shows("Searching…"));
}

#[test]
fn nothing_found_in_an_encrypted_folio_leaves_it() {
    let mut shelf = Shelf::new();
    let mut app = everywhere(&mut shelf, "/a/open.rno"); // as if this one were encrypted
    shelf.follow(&mut app, "Riga", true);
    app.click("  🔍 Search: needle ✖");
    assert!(app.shows("Tasks") && app.shows("trips"));
    for secret in ["Here", "the first needle", "open"] {
        assert_eq!(count(&app, secret), 0, "{secret}");
    }
    assert!(app.shows("Folios that couldn't be searched: 2"));
}

#[test]
fn a_chat_that_is_gone_says_so() {
    let mut shelf = Shelf::new();
    let mut app = everywhere(&mut shelf, "/a/open.rno");
    let work = shelf.folios[Path::new("/b/work.rno")].as_ref().unwrap();
    delete_chat(work, chat_id(work, "Tasks")).unwrap();
    assert!(!shelf.follow(&mut app, "Tasks", false));
    // Deleting a chat of the open Folio removes it from the results too.
    app.click("  🔍 Search: needle ✖");
    let report = delete_chat(&app.view.db_conn, chat_id(&app.view.db_conn, "Needles")).unwrap();
    app.view.forget_deleted_chats(&report.chats);
    app.settle();
    assert!(count(&app, "Needles") == 0 && app.shows("Riga"));
    assert!(app.host.errors.is_empty());
    app.click("Tasks");
    assert_eq!(app.host.errors, ["This chat isn't there any more."]);
}

#[test]
fn the_menu_fits_on_a_phone() {
    let mut shelf = Shelf::new();
    shelf.listed[3].name = "A very long name of a Folio that doesn't fit on a phone's screen at all".into();
    let mut app = shelf.open("/a/open.rno");
    app.size = vec2(360.0, 640.0);
    shelf.menu(&mut app);
    let (_, pos) = app.texts().into_iter().find(|(t, _)| t.starts_with("A very long")).unwrap();
    assert!(pos.x < 220.0, "its middle is at {pos:?}");
    app.click("All");
    assert!(app.shows("In Folios: 4"));
}
