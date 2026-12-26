//! The chat tree without a window: folding, opening, moving and deleting. Each
//! app draws rows of its own, so the rows here are only a simple version.

use egui::{Context, Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape, pos2, vec2};
use egui_tiles::Tile;

use inforno_folio::db::{add_msg, delete_chat, fetch_chat_titles, mk_chat, mk_msg, open_scratch_folio, set_chat_parent};
use inforno_folio::search::{Search, SearchScope};
use inforno_folio::types::{Chat, ChatMsg, MsgRole};
use inforno_render::chat_tree::{MoveChat, chat_path, shown_title, title_button};
use inforno_render::host::ChatHost;
use inforno_render::panes::{self, Pane};
use inforno_render::view::ChatView;

struct Plain;

impl ChatHost for Plain {
    fn welcome(&self) -> String {
        "welcome to a new chat, with more words than fit on one line of a phone".into()
    }
    fn error(&mut self, message: String) {
        panic!("{message}");
    }
    fn save_score(&mut self, _bytes: Vec<u8>) {}
}

struct App {
    ctx: Context,
    view: ChatView,
    moving: Option<MoveChat>,
    size: egui::Vec2,
    panel: f32,
    time: f64,
    shapes: Vec<egui::epaint::ClippedShape>,
}

impl App {
    /// Chats named `0`, `1`…, each under the given one. The newest is the last.
    fn new(parents: &[Option<usize>]) -> (Self, Vec<i64>) {
        let conn = open_scratch_folio().unwrap();
        let mut ids: Vec<i64> = Vec::new();
        for (i, parent) in parents.iter().enumerate() {
            let mut chat = Chat { title: format!("chat {i}"), parent: parent.map(|p| ids[p]), ..Default::default() };
            mk_chat(&conn, &mut chat).unwrap();
            let mut note = ChatMsg { msg_role: MsgRole::Cell, content: format!("note {i}."), ..Default::default() };
            mk_msg(&conn, &mut note).unwrap();
            add_msg(&conn, chat.id, note.id, &chat.talkers.iter().map(|t| t.id).collect::<Vec<_>>()).unwrap();
            ids.push(chat.id);
        }
        let (view, error) = ChatView::new(conn);
        assert_eq!(error, None);
        let mut app = Self {
            ctx: Context::default(), view, moving: None, size: vec2(1100.0, 700.0), panel: 218.0,
            time: 0.0, shapes: vec![],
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
        let (view, moving, panel) = (&mut self.view, &mut self.moving, self.panel);
        let out = self.ctx.run_ui(input, |ui| {
            egui::Panel::left("side").exact_size(panel).show(ui, |ui| {
                if let Some(chat) = moving {
                    if let Some(parent) = chat.ui(ui, view, 400.0) {
                        assert!(view.move_chat(chat.id, parent).unwrap());
                        *moving = None;
                    }
                    return;
                }
                let (mut toggled, mut open) = (None, None);
                egui::ScrollArea::vertical().show(ui, |ui| {
                    for row in view.tree_rows() {
                        let chat = &view.db_chats[row.index];
                        let line = ui.push_id(chat.id, |ui| ui.horizontal(|ui| {
                            if row.toggle(ui, 20.0) {
                                toggled = Some(chat.id);
                            }
                            let selected = view.active_chat_id == Some(chat.id);
                            let size = [ui.available_width(), 20.0];
                            if title_button(ui, selected, shown_title(&chat.title), size).clicked() {
                                open = Some(chat.id);
                            }
                        }));
                        if row.reveal {
                            line.response.scroll_to_me(None);
                        }
                    }
                });
                if let Some(id) = toggled {
                    view.toggle_fold(id);
                }
                if let Some(id) = open {
                    view.load_chat(id);
                    panes::open_chat_in_tab(view, id);
                }
            });
            view.update_tile_labels();
            view.ui(ui, &mut Plain, true);
        });
        self.shapes = out.shapes;
    }

    fn settle(&mut self) {
        for _ in 0..12 {
            self.frame(vec![]);
        }
    }

    /// Every text that can be seen, with its place.
    fn texts(&self) -> Vec<(String, Rect)> {
        fn collect(shape: &Shape, clip: Rect, texts: &mut Vec<(String, Rect)>) {
            match shape {
                Shape::Text(t) if clip.contains(t.visual_bounding_rect().center()) => {
                    texts.push((t.galley.text().to_string(), t.visual_bounding_rect()));
                }
                Shape::Vec(shapes) => shapes.iter().for_each(|s| collect(s, clip, texts)),
                _ => {}
            }
        }
        let mut texts = Vec::new();
        self.shapes.iter().for_each(|s| collect(&s.shape, s.clip_rect, &mut texts));
        texts
    }

    /// The texts in the side panel, from the top.
    fn listed(&self) -> Vec<String> {
        let mut texts = self.texts();
        texts.retain(|(_, rect)| rect.left() < self.panel);
        texts.sort_by(|a, b| a.1.top().total_cmp(&b.1.top()));
        texts.into_iter().map(|(text, _)| text).collect()
    }

    fn place(&self, text: &str) -> Rect {
        let found = self.texts().into_iter().find(|(t, _)| t == text);
        found.unwrap_or_else(|| panic!("{text:?} isn't on screen: {:?}", self.texts())).1
    }

    fn click_at(&mut self, pos: Pos2) {
        let button = |pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        self.frame(vec![Event::PointerMoved(pos)]);
        self.frame(vec![button(true)]);
        self.frame(vec![button(false)]);
        self.settle();
    }

    fn click(&mut self, text: &str) {
        self.click_at(self.place(text).center());
    }

    /// Clicks the triangle before a title.
    fn fold(&mut self, text: &str) {
        let row = self.place(text);
        self.click_at(pos2(row.left() - 22.0, row.center().y));
    }

    fn tree(&self) -> Vec<(i64, usize)> {
        let chats = fetch_chat_titles(&self.view.db_conn).unwrap();
        assert_eq!(chats.iter().map(|c| c.id).collect::<Vec<_>>(),
                   self.view.db_chats.iter().map(|c| c.id).collect::<Vec<_>>(), "the panel shows what is stored");
        chats.iter().map(|c| (c.id, c.depth)).collect()
    }

    fn chat_tabs(&self) -> Vec<i64> {
        let mut ids: Vec<i64> = self.view.pane_tree.tiles.iter().filter_map(|(_, tile)| match tile {
            Tile::Pane(Pane::Chat { chat_id }) => Some(*chat_id),
            _ => None,
        }).collect();
        ids.sort();
        ids
    }
}

/// 0 ─ 1 ─ 2, 0 ─ 3, and 4 on its own.
const THREE_LEVELS: [Option<usize>; 5] = [None, Some(0), Some(1), Some(0), None];

#[test]
fn everything_starts_folded_and_unfolds_level_by_level() {
    let (mut app, _) = App::new(&THREE_LEVELS);
    assert_eq!(app.listed(), ["chat 4", "chat 0"]);
    app.fold("chat 0");
    assert_eq!(app.listed(), ["chat 4", "chat 0", "chat 3", "chat 1"]);
    app.fold("chat 1");
    assert_eq!(app.listed(), ["chat 4", "chat 0", "chat 3", "chat 1", "chat 2"]);
    let left = |app: &App, title: &str| app.place(title).left();
    assert_eq!(left(&app, "chat 4"), left(&app, "chat 0"));
    assert!(left(&app, "chat 0") + 8.0 < left(&app, "chat 1") && left(&app, "chat 1") + 8.0 < left(&app, "chat 2"));
    // A click next to a chat without sub-chats does nothing.
    app.fold("chat 3");
    app.fold("chat 0");
    assert_eq!(app.listed(), ["chat 4", "chat 0"]);
    app.fold("chat 0");
    assert_eq!(app.listed().len(), 5, "what was unfolded inside stays so");
}

#[test]
fn without_sub_chats_the_list_has_no_indentation() {
    let (mut app, ids) = App::new(&[None, None]);
    let plain = app.place("chat 0").left();
    set_chat_parent(&app.view.db_conn, ids[1], Some(ids[0])).unwrap();
    app.view.reload_db_chats();
    app.settle();
    assert!(plain + 20.0 < app.place("chat 0").left());
}

#[test]
fn an_opened_sub_chat_is_shown_in_the_list() {
    // A deep one, below 400 others, so the list must scroll to it.
    let mut parents = THREE_LEVELS.to_vec();
    parents.extend([None; 400]);
    let (mut app, ids) = App::new(&parents);
    assert!(!app.listed().contains(&"chat 0".into()));

    let mut search = Search::start(&app.view.db_conn, "NOTE 2.", SearchScope::User).unwrap();
    search.step(&app.view.db_conn, std::time::Duration::from_secs(60)).unwrap();
    panes::open_search_in_tab(&mut app.view, search);
    app.settle();
    app.place("chat 0 › chat 1"); // the path, above the result
    app.click("chat 2");
    assert_eq!(app.view.active_chat_id, Some(ids[2]));
    let listed = app.listed();
    let at = listed.iter().position(|t| t == "chat 2").expect("scrolled to it");
    assert_eq!(listed[at - 1], "chat 1");

    // Folding it away is allowed, and stays that way.
    app.fold("chat 1");
    app.settle();
    assert!(!app.listed().contains(&"chat 2".into()));
    // Opening it once more shows it again, although it was active all along.
    panes::open_chat_in_tab(&mut app.view, ids[2]);
    app.settle();
    assert!(app.listed().contains(&"chat 2".into()));
}

#[test]
fn branches_move_down_and_up() {
    let (mut app, ids) = App::new(&THREE_LEVELS);
    // Chat 1 with chat 2 below it: under chat 4.
    app.moving = Some(MoveChat::new(ids[1]));
    app.settle();
    let offered = app.listed();
    assert!(offered.contains(&"Top level".into()) && offered.contains(&"chat 3".into()));
    assert!(!offered.iter().any(|t| t == "chat 1" || t == "chat 2"), "never under itself: {offered:?}");
    app.click("chat 0");
    assert!(app.moving.is_some(), "it is there already");
    app.click("chat 4");
    assert_eq!(app.tree(), [(ids[4], 0), (ids[1], 1), (ids[2], 2), (ids[0], 0), (ids[3], 1)]);
    assert_eq!(app.listed(), ["chat 4", "chat 1", "chat 0"], "and it can be seen there");

    // Back up, all the way.
    app.moving = Some(MoveChat::new(ids[1]));
    app.settle();
    app.click("Top level");
    assert_eq!(app.tree(), [(ids[4], 0), (ids[1], 0), (ids[2], 1), (ids[0], 0), (ids[3], 1)]);
    app.moving = Some(MoveChat::new(ids[1]));
    app.settle();
    app.click("Top level");
    assert!(app.moving.is_some());

    // Asked for directly, it is refused too, and nothing changes.
    let before = app.tree();
    for parent in [ids[1], ids[2]] {
        assert!(!app.view.move_chat(ids[1], Some(parent)).unwrap());
    }
    assert_eq!(app.tree(), before);
}

#[test]
fn a_place_can_be_typed() {
    let mut parents = vec![None, Some(0)];
    parents.extend([None; 300]);
    let (mut app, ids) = App::new(&parents);
    app.view.rename_chat(ids[0], "Поездки").unwrap();
    app.view.rename_chat(ids[1], "Ёлки").unwrap();
    app.moving = Some(MoveChat::new(ids[200]));
    app.settle();
    assert!(app.listed().len() < 40, "only what fits is drawn");
    app.click("Find a chat…");
    app.frame(vec![Event::Text("елк".into())]);
    app.settle();
    app.click("Ёлки  (Поездки)");
    assert_eq!(app.view.chats_above(ids[200]).iter().map(|c| c.id).collect::<Vec<_>>(), [ids[0], ids[1]]);

    app.moving = Some(MoveChat::new(ids[200]));
    app.settle();
    app.click("Find a chat…");
    app.frame(vec![Event::Text("nowhere".into())]);
    app.settle();
    assert!(app.listed().contains(&"Nothing found.".into()));
}

#[test]
fn deleting_a_branch_closes_its_tabs() {
    let (mut app, ids) = App::new(&THREE_LEVELS);
    assert_eq!(app.view.delete_remark(ids[0]), "Sub-chats go too: 3. No Undo!");
    assert_eq!(app.view.delete_remark(ids[1]), "Sub-chats go too: 1. No Undo!");
    assert_eq!(app.view.delete_remark(ids[4]), "No Undo!");

    // A tab, a second pane with the same chat, and a floating window.
    for id in [ids[1], ids[2], ids[3]] {
        app.view.load_chat(id);
        panes::open_chat_in_tab(&mut app.view, id);
    }
    panes::open_chat_in_right_pane(&mut app.view, ids[2]);
    app.settle();
    let tile = app.view.pane_tree.tiles.iter()
        .find_map(|(id, t)| matches!(t, Tile::Pane(Pane::Chat { chat_id }) if *chat_id == ids[3]).then_some(*id)).unwrap();
    let floating = panes::float_pane(&mut app.view.pane_tree, tile).unwrap();
    app.view.floating_panes.push(floating);
    app.settle();
    assert_eq!(app.chat_tabs(), [ids[1], ids[2], ids[2], ids[4]]);

    // An active chat of the branch goes, the other tab and a draft stay.
    app.view.open_chats.insert(0, Chat { draft_note: "typed".into(), ..Default::default() });
    let report = delete_chat(&app.view.db_conn, ids[0]).unwrap();
    app.view.forget_deleted_chats(&report.chats);
    app.settle();
    assert_eq!((app.chat_tabs(), app.view.floating_panes.len()), (vec![0, ids[4]], 0));
    assert_eq!((app.view.active_chat_id, app.tree()), (Some(0), vec![(ids[4], 0)]));
    assert_eq!(app.view.open_chats[&0].draft_note, "typed");

    // The last chat and the last tab.
    app.view.close_chats(&[0]);
    app.view.active_chat_id = Some(ids[4]);
    let report = delete_chat(&app.view.db_conn, ids[4]).unwrap();
    app.view.forget_deleted_chats(&report.chats);
    app.settle();
    assert_eq!((app.chat_tabs(), app.view.active_chat_id), (vec![0], Some(0)));
    assert!(app.listed().is_empty());
}

#[test]
fn a_chat_that_isnt_active_goes_without_changing_the_active_one() {
    let (mut app, ids) = App::new(&THREE_LEVELS);
    app.view.load_chat(ids[2]);
    panes::open_chat_in_tab(&mut app.view, ids[2]);
    app.click("chat 4");
    let report = delete_chat(&app.view.db_conn, ids[1]).unwrap();
    app.view.forget_deleted_chats(&report.chats);
    app.settle();
    assert_eq!((app.chat_tabs(), app.view.active_chat_id), (vec![ids[4]], Some(ids[4])));
    app.place("note 4.");
}

#[test]
fn a_new_sub_chat_is_saved_with_its_first_note() {
    let (mut app, ids) = App::new(&THREE_LEVELS);
    for parent_goes in [false, true] {
        app.view.open_new_sub_chat(ids[2]);
        app.settle();
        assert_eq!(app.tree().len(), if parent_goes { 6 } else { 5 }, "nothing is saved yet");
        assert!(app.texts().iter().any(|(t, _)| t.contains("New chat under “chat 2”")), "its tab says where it goes");
        if parent_goes {
            let report = delete_chat(&app.view.db_conn, ids[2]).unwrap();
            app.view.forget_deleted_chats(&report.chats);
            app.settle();
        }
        app.click("Click to add a note or executable script...");
        app.frame(vec![Event::Text("Hotel in Riga".into())]);
        app.settle();
        app.click("📝 Note Cell"); // clicking elsewhere saves it
        let id = app.view.active_chat_id.unwrap();
        let above: Vec<i64> = app.view.chats_above(id).iter().map(|c| c.id).collect();
        assert!(id > 0);
        assert_eq!(above, if parent_goes { vec![] } else { vec![ids[0], ids[1], ids[2]] });
        assert!(app.listed().contains(&"Hotel in Riga".into()), "unfolded: {:?}", app.listed());
    }
}

#[test]
fn long_titles_stay_inside_a_narrow_list() {
    let parents: Vec<Option<usize>> = (0..12).map(|i: usize| i.checked_sub(1)).collect();
    let (mut app, ids) = App::new(&parents);
    let title = "Очень длинное название чата, которое никак не помещается на экране телефона";
    ids.iter().for_each(|&id| app.view.rename_chat(id, title).unwrap());
    app.size = vec2(360.0, 640.0);
    app.panel = 190.0;
    panes::open_chat_in_tab(&mut app.view, ids[11]);
    app.settle();
    let inside = |app: &App| {
        let mut list = app.texts();
        list.retain(|(text, rect)| rect.left() < app.panel && text.contains("Очень"));
        assert!(list.iter().all(|(_, r)| r.right() <= app.panel && r.width() > 70.0), "{list:?}");
        list.len()
    };
    assert_eq!(inside(&app), 12);
    app.moving = Some(MoveChat::new(ids[11]));
    app.settle();
    assert_eq!(inside(&app), 12); // the question, and every chat but this one
    let path = chat_path(&app.view.db_chats, 2);
    assert_eq!(path, ["Очень длинное название чата, к…"; 2].join(" › "));
}

#[test]
fn a_long_note_fits_on_a_phone() {
    let (mut app, ids) = App::new(&[None]);
    let text = "Длинная заметка, которая должна переноситься на экране телефона. ".repeat(5);
    app.view.db_conn.execute("UPDATE rno_msg SET content = ?1", [&text]).unwrap();
    app.view.open_chats.clear();
    app.view.load_chat(ids[0]);
    app.size = vec2(app.panel + 360.0, 700.0);
    app.settle();
    let check = |app: &App, words: &str| {
        let texts = app.texts();
        assert!(texts.iter().any(|(t, _)| t.contains(words)), "{texts:?}");
        for (text, rect) in texts {
            // The tab bar scrolls sideways, and the Web's own hint is shorter.
            let exempt = rect.top() < 40.0 || text.starts_with("Click to add a note");
            assert!(exempt || rect.right() <= app.size.x, "{text:?} ends at {}", rect.right());
        }
    };
    check(&app, "Длинная заметка");
    app.click("📝 Edit");
    check(&app, "👁 View"); // the editor itself scrolls sideways, as always
    app.view.open_new_chat(Chat::default(), false);
    app.settle();
    check(&app, "welcome");
}

#[test]
fn many_chats_are_drawn_quickly() {
    // 3,000 chats with three each, all of them unfolded.
    let conn = open_scratch_folio().unwrap();
    let tx = conn.unchecked_transaction().unwrap();
    for id in 1..=12_000i64 {
        let parent = (id > 3_000).then_some((id - 1) % 3_000 + 1);
        tx.execute("INSERT INTO rno_chat (id, parent, title) VALUES (?1, ?2, 'chat ' || ?1)", rusqlite::params![id, parent]).unwrap();
    }
    tx.commit().unwrap();
    let (mut app, _) = App::new(&[None]);
    app.view = ChatView::new(conn).0;
    app.settle();
    let start = std::time::Instant::now();
    (0..20).for_each(|_| app.frame(vec![]));
    let folded = start.elapsed() / 20;
    (1..=3_000).for_each(|id| app.view.toggle_fold(id));
    app.settle();
    let start = std::time::Instant::now();
    (0..20).for_each(|_| app.frame(vec![]));
    let unfolded = start.elapsed() / 20;
    println!("a frame with 3,000 rows takes {folded:?}, with 12,000 {unfolded:?}");
    assert_eq!(app.view.tree_rows().len(), 12_000);
}
