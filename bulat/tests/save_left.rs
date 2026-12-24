//! "Save Left" belongs to the merge tool in a pane of its own. Embedded in a
//! chat, the host has its own Save and never sees that button's clicks.
#![cfg(feature = "gui")]
use bulat::DiffApp;

fn painted(app: &mut DiffApp) -> String {
    let ctx = egui::Context::default();
    let input = || egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 800.0))),
        ..Default::default()
    };
    let mut text = String::new();
    for _ in 0..3 {
        let output = ctx.run_ui(input(), |ui| { app.show(ui); });
        text = output.shapes.iter().filter_map(|s| match &s.shape {
            egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
            _ => None,
        }).collect::<Vec<_>>().join("\n");
    }
    text
}

#[test]
fn an_embedded_diff_has_no_save_left() {
    let mut app = DiffApp::new("one\n".into(), "two\n".into());
    app.left_filepath = Some("notes.txt".into());
    assert!(painted(&mut app).contains("Save Left"));
    app.embedded = true;
    let text = painted(&mut app);
    assert!(!text.contains("Save Left"));
    assert!(text.contains("notes.txt"), "the file is still named");
}
