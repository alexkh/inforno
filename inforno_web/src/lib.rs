mod folio;

use eframe::egui;
use inforno_folio::{db, types::{Chat, ChatMsg, MsgRole}};
use inforno_render::{host::ChatHost, panes::{self, Pane}, view::ChatView, worker};
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_name = folioChanged)]
    fn folio_changed();
    #[wasm_bindgen(catch)]
    async fn drawRequest(request: String) -> Result<JsValue, JsValue>;
}

#[wasm_bindgen]
pub fn render(request: &str) -> Vec<u8> {
    worker::render(request, include_bytes!(concat!(env!("OUT_DIR"), "/math.otf")))
}

fn send(request: String, done: worker::Reply) {
    wasm_bindgen_futures::spawn_local(async move {
        let bytes = drawRequest(request).await
            .map(|value| js_sys::Uint8Array::new(&value).to_vec())
            .unwrap_or_default();
        done(bytes);
    });
}

#[wasm_bindgen]
pub struct Demo(eframe::WebRunner);

#[wasm_bindgen]
impl Demo {
    #[wasm_bindgen(js_name = start)]
    pub async fn start(canvas: web_sys::HtmlCanvasElement, ru: bool, dark: bool) -> Result<Demo, JsValue> {
        worker::DISPATCH.set(Some(send));
        let runner = eframe::WebRunner::new();
        runner.start(canvas, Default::default(), Box::new(move |cc| {
            let ctx = &cc.egui_ctx;
            egui_extras::install_image_loaders(ctx);
            ctx.set_theme(theme(dark));
            ctx.all_styles_mut(|style| {
                // Keep small labels legible on both the panel and the note background.
                let (text, muted) = if style.visuals.dark_mode { (200, 160) } else { (60, 105) };
                style.visuals.widgets.noninteractive.fg_stroke.color = egui::Color32::from_gray(text);
                style.visuals.weak_text_color = Some(egui::Color32::from_gray(muted));
                style.spacing.button_padding = egui::vec2(7.0, 4.0);
                style.spacing.item_spacing = egui::vec2(7.0, 5.0);
                style.text_styles.insert(egui::TextStyle::Small, egui::FontId::proportional(11.5));
                for font in style.text_styles.values_mut() {
                    font.size *= 1.13;
                }
            });
            let (view, error) = ChatView::new(db::open_scratch_folio()?);
            let mut app = App {
                view, host: Host { ru, error }, protected: Default::default(), tours: [None; 2], editing: None,
                name: String::new(), deleting: false, fonts: Default::default(), ctx: ctx.clone(),
            };
            app.show_tour(ru)?;
            Ok(Box::new(app))
        })).await?;
        Ok(Demo(runner))
    }

    pub fn set_dark(&self, dark: bool) {
        if let Some(app) = self.0.app_mut::<App>() {
            app.ctx.set_theme(theme(dark));
            app.ctx.request_repaint();
        }
    }

    pub fn language(&self, ru: bool) {
        if let Some(mut app) = self.0.app_mut::<App>() {
            let before = app.view.db_conn.total_changes();
            if let Err(e) = app.language(ru) {
                app.host.error(e.to_string());
            }
            if app.view.db_conn.total_changes() != before { folio_changed(); }
            app.ctx.request_repaint();
        }
    }

    pub fn font(&self, emoji: bool, data: Vec<u8>) {
        if let Some(mut app) = self.0.app_mut::<App>() {
            app.fonts[emoji as usize] = (!data.is_empty()).then(|| egui::FontData::from_owned(data).into());
            let mut defs = egui::FontDefinitions::default();
            for (name, data) in ["Asian", "Colour"].into_iter().zip(&app.fonts) {
                if let Some(font) = data {
                    defs.font_data.insert(name.into(), font.clone());
                    for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
                        let list = defs.families.get_mut(&family).unwrap();
                        let at = list.iter().position(|n| n == "NotoEmoji-Regular").unwrap_or(list.len());
                        list.insert(at, name.into());
                    }
                }
            }
            app.ctx.set_fonts(defs);
            app.ctx.request_repaint();
        }
    }
}

fn theme(dark: bool) -> egui::Theme {
    if dark { egui::Theme::Dark } else { egui::Theme::Light }
}

struct Host {
    ru: bool,
    error: Option<String>,
}

impl Host {
    fn text(&self, en: &'static str, ru: &'static str) -> &'static str {
        if self.ru { ru } else { en }
    }
}

impl ChatHost for Host {
    fn welcome(&self) -> String {
        self.text("Write your first note below. Press **Ctrl+S** to finish.",
                  "Введите первую заметку внизу и нажмите **Ctrl+S**.").into()
    }
    fn error(&mut self, message: String) { self.error = Some(message); }
    fn draft_changed(&mut self) { folio_changed(); }
    fn save_score(&mut self, _: Vec<u8>) {}
}

struct App {
    view: ChatView,
    host: Host,
    protected: std::collections::HashSet<i64>,
    tours: [Option<i64>; 2],
    editing: Option<i64>,
    name: String,
    deleting: bool,
    fonts: [Option<std::sync::Arc<egui::FontData>>; 2],
    ctx: egui::Context,
}

impl App {
    fn open(&mut self, id: i64) {
        self.view.load_chat(id);
        panes::open_chat_in_tab(&mut self.view, id);
        self.ctx.request_repaint();
    }

    fn create(&mut self, title: &str, notes: &[&str]) -> rusqlite::Result<i64> {
        let tx = self.view.db_conn.transaction()?;
        let mut chat = Chat { title: title.to_owned(), ..Default::default() };
        db::mk_chat(&tx, &mut chat)?;
        let talkers: Vec<_> = chat.talkers.iter().map(|t| t.id).collect();
        for source in notes {
            let mut note = ChatMsg { msg_role: MsgRole::Cell, ..Default::default() };
            note.content = source.trim().to_owned();
            db::mk_msg(&tx, &mut note)?;
            db::add_msg(&tx, chat.id, note.id, &talkers)?;
        }
        tx.commit()?;
        self.view.reload_db_chats();
        self.open(chat.id);
        Ok(chat.id)
    }

    fn language(&mut self, ru: bool) -> rusqlite::Result<()> {
        self.host.ru = ru;
        rust_i18n::set_locale(if ru { "ru" } else { "en" });
        // A language switch must never add tutorial chats to a user's file.
        if self.tours == [None; 2] {
            return Ok(());
        }
        self.show_tour(ru)
    }

    fn show_tour(&mut self, ru: bool) -> rusqlite::Result<()> {
        rust_i18n::set_locale(if ru { "ru" } else { "en" });
        if let Some(id) = self.tours[ru as usize] {
            self.open(id);
        } else {
            let md = if ru { include_str!("ru.md") } else { include_str!("en.md") };
            let notes = md.split("\n---\n").collect::<Vec<_>>();
            let id = self.create(self.host.text("Quick tour", "Знакомство"), &notes)?;
            self.tours[ru as usize] = Some(id);
            // Replace the initial temporary chat once the tour is available.
            self.close_tabs(0);
            self.view.open_chats.remove(&0);
        }
        Ok(())
    }

    fn close_tabs(&mut self, id: i64) {
        let view = &mut self.view;
        let ids: Vec<_> = view.pane_tree.tiles.iter().filter_map(|(tile, item)| {
            matches!(item, egui_tiles::Tile::Pane(Pane::Chat { chat_id }) if *chat_id == id)
                .then_some(*tile)
        }).collect();
        for tile in ids {
            view.pane_tree.remove_recursively(tile);
        }
        view.floating_panes.retain(|f| !matches!(f.pane, Pane::Chat { chat_id } if chat_id == id));
    }

    fn delete(&mut self, id: i64) -> rusqlite::Result<()> {
        let report = db::delete_chat(&self.view.db_conn, id)?;
        self.close_tabs(id);
        for tour in &mut self.tours {
            if *tour == Some(id) { *tour = None; }
        }
        for msg in report.deleted_msgs {
            self.view.chat_msg_ui.remove(&msg);
        }
        self.view.forget_deleted_chats(&report.chats);
        if self.view.active_chat_id == Some(0) {
            self.view.active_tile_id = None;
            if let Some(chat) = self.view.db_chats.first() {
                self.open(chat.id);
            } else {
                self.create(self.host.text("New chat", "Новый чат"), &[])?;
            }
        }
        Ok(())
    }

    fn sidebar(&mut self, ui: &mut egui::Ui) -> rusqlite::Result<()> {
        let t = |en, ru| self.host.text(en, ru);
        ui.add_space(10.0);
        ui.heading(t("Chats", "Чаты"));
        ui.add_space(5.0);
        inforno_render::search::search_field(ui, &mut self.view)?;
        ui.add_space(4.0);
        let new = egui::Button::new(t("+ New chat", "+ Новый чат"));
        if ui.add_sized([ui.available_width(), 34.0], new).clicked() {
            self.editing = Some(0);
            self.name.clear();
            self.deleting = false;
        }
        ui.add_space(4.0);
        let mut open = None;
        egui::ScrollArea::vertical().max_height(ui.available_height() * 0.55).show(ui, |ui| {
            for chat in &self.view.db_chats {
                ui.push_id(chat.id, |ui| ui.horizontal(|ui| {
                    let selected = self.view.active_chat_id == Some(chat.id);
                    if ui.add_sized([ui.available_width() - 38.0, 29.0],
                        egui::Button::selectable(selected, &chat.title).truncate()).clicked() {
                        open = Some(chat.id);
                    }
                    if ui.button("…").on_hover_text(t("Rename or delete", "Переименовать или удалить")).clicked() {
                        self.editing = Some(chat.id);
                        self.name = chat.title.clone();
                        self.deleting = false;
                    }
                }));
            }
        });
        if let Some(id) = self.editing {
            ui.separator();
            let mut enter = false;
            if self.deleting {
                ui.label(format!("{} «{}»?", t("Delete", "Удалить"), self.name));
            } else {
                ui.label(t("Chat name", "Название чата"));
                let field = ui.text_edit_singleline(&mut self.name);
                enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))
                    && !self.name.trim().is_empty();
                if !field.has_focus() && !field.lost_focus() && self.name.is_empty() {
                    field.request_focus();
                }
            }
            let apply = if self.deleting { t("Delete", "Удалить") }
                else if id == 0 { t("Create", "Создать") } else { t("Rename", "Переименовать") };
            let confirm = ui.horizontal(|ui| {
                let ok = ui.add_enabled(self.deleting || !self.name.trim().is_empty(), egui::Button::new(apply)).clicked();
                if ui.button(t("Cancel", "Отмена")).clicked() { self.editing = None; }
                ok
            }).inner;
            if self.protected.contains(&id) {
                ui.small(t("This chat contains read-only history.", "В чате есть история только для чтения."));
            } else if id != 0 && !self.deleting && ui.button(t("Delete chat…", "Удалить чат…")).clicked() {
                self.deleting = true;
            }
            if confirm || enter {
                if self.deleting {
                    self.delete(id)?;
                } else if id == 0 {
                    self.create(&self.name.clone(), &[])?;
                } else {
                    self.view.rename_chat(id, &self.name)?;
                }
                self.editing = None;
            }
        }
        if let Some(id) = open {
            self.open(id);
        }
        Ok(())
    }
}

impl eframe::App for App {
    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> { Some(self) }

    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        let before = self.view.db_conn.total_changes();
        self.view.update_tile_labels();
        egui::Panel::left("chats").default_size(218.0).min_size(190.0).show(ui, |ui| {
            if let Err(e) = self.sidebar(ui) { self.host.error(e.to_string()); }
            if let Some(error) = &self.host.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
                if ui.button("OK").clicked() { self.host.error = None; }
            }
        });
        self.view.ui(ui, &mut self.host, true);
        if self.view.db_conn.total_changes() != before { folio_changed(); }
    }
}
