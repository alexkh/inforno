//! Only for reading: nothing can be typed, merged or saved, but text can be copied. Each
//! test does the same while editing, so that it can't pass because a click went nowhere.
#![cfg(feature = "gui")]
use bulat::{BulatEditorApp, DiffApp};
use egui::{Context, Event, Key, Modifiers, OutputCommand, PointerButton, Pos2, RawInput, Rect, Shape, vec2};

struct Screen {
    ctx: Context,
    shapes: Vec<egui::epaint::ClippedShape>,
    copied: Option<String>,
}

impl Screen {
    fn new() -> Self {
        Self { ctx: Context::default(), shapes: vec![], copied: None }
    }

    fn frame(&mut self, events: Vec<Event>, show: &mut dyn FnMut(&mut egui::Ui)) {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 800.0))),
            focused: true,
            events,
            ..Default::default()
        };
        let out = self.ctx.run_ui(input, |ui| show(ui));
        self.shapes = out.shapes;
        for command in out.platform_output.commands {
            if let OutputCommand::CopyText(text) = command {
                self.copied = Some(text);
            }
        }
    }

    fn find(&self, text: &str) -> Option<Pos2> {
        self.shapes.iter().find_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.text() == text => Some(t.visual_bounding_rect().center()),
            _ => None,
        })
    }

    fn click(&mut self, text: &str, show: &mut dyn FnMut(&mut egui::Ui)) {
        for _ in 0..4 { self.frame(vec![], show); }
        let pos = self.find(text).unwrap_or_else(|| panic!("{text:?} isn't on screen"));
        let button = |pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        self.frame(vec![Event::PointerMoved(pos)], show);
        self.frame(vec![button(true)], show);
        self.frame(vec![button(false)], show);
        self.frame(vec![], show);
    }

    fn key(&mut self, key: Key, show: &mut dyn FnMut(&mut egui::Ui)) {
        for pressed in [true, false] {
            self.frame(vec![Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: Modifiers::COMMAND }], show);
        }
    }

    /// Clicks into `text`, types, and presses Ctrl+S.
    fn type_into(&mut self, text: &str, show: &mut dyn FnMut(&mut egui::Ui)) {
        self.click(text, show);
        self.frame(vec![Event::Text("typed".into())], show);
        self.frame(vec![Event::Paste("pasted".into())], show);
        self.key(Key::S, show);
        for _ in 0..3 { self.frame(vec![], show); }
    }
}

#[test]
fn a_file_can_be_read_and_copied() {
    for read_only in [false, true] {
        let mut app = BulatEditorApp::new(Some("notes.txt".into()), "one\ntwo".into());
        app.read_only = read_only;
        let mut screen = Screen::new();
        let mut asked = 0;
        screen.type_into("one\ntwo", &mut |ui| asked += usize::from(app.show(ui).is_some()));
        assert_eq!((app.content == "one\ntwo", asked == 0, screen.find("💾 Save").is_none()), (read_only, read_only, read_only));
        assert!(!app.is_dirty);
        if read_only {
            screen.key(Key::A, &mut |ui| { app.show(ui); });
            screen.frame(vec![Event::Copy], &mut |ui| { app.show(ui); });
            assert_eq!(screen.copied.as_deref(), Some("one\ntwo"));
        }
    }
}

#[test]
fn a_merge_can_be_looked_at() {
    for read_only in [false, true] {
        let mut app = DiffApp::new("same\nold\n".into(), "same\nnew\n".into());
        app.left_filepath = Some("notes.txt".into());
        app.read_only = read_only;
        let mut screen = Screen::new();
        for side in ["same\nold\n", "same\nnew\n"] {
            screen.click(side, &mut |ui| { app.show(ui); });
            screen.frame(vec![Event::Text("typed".into())], &mut |ui| { app.show(ui); });
            screen.frame(vec![], &mut |ui| { app.show(ui); });
            assert_eq!(screen.find(side).is_some(), read_only, "what is on the screen, too");
        }
        assert_eq!((!app.left_code_real.contains("typed"), !app.right_code_real.contains("typed")), (read_only, read_only));
        assert_eq!(app.changed, !read_only);
        for button in ["💾 Save Left", "⬅"] {
            assert_eq!(screen.find(button).is_none(), read_only, "{button}");
        }
    }
}

#[test]
fn a_merged_change_counts_as_changed() {
    let mut app = DiffApp::new("same\nold\n".into(), "same\nnew\n".into());
    let mut screen = Screen::new();
    screen.click("⬅", &mut |ui| { app.show(ui); });
    assert_eq!((app.left_code_real.as_str(), app.changed), ("same\nnew\n", true));
}
