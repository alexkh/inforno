mod folio;
mod search;

use eframe::egui;
use inforno_folio::{db, types::{Chat, ChatMsg, MsgRole}};
use inforno_render::{chat_tree::{MoveChat, shown_title, title_button}, host::ChatHost, panes, view::ChatView, worker};
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_name = folioChanged)]
    fn folio_changed();
    #[wasm_bindgen(js_name = folioVisited)]
    fn folio_visited();
    /// A search needs the page: its list, another Folio, or to open one.
    #[wasm_bindgen(js_name = folioSearch)]
    fn folio_search();
    #[wasm_bindgen(catch)]
    async fn drawRequest(request: String) -> Result<JsValue, JsValue>;
}

/// Below this width, the chat list would leave too little for the notes.
const SMALL_SCREEN: f32 = 600.0;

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

/// How a file's name, without its ending, appears in the list of Folios.
#[wasm_bindgen]
pub fn shown(name: &str) -> String {
    inforno_folio::names::shown(name)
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
            let (view, error) = ChatView::new(inforno_folio::image::scratch()?);
            let mut app = App {
                view, host: Host { ru, error }, protected: Default::default(), tours: [None; 2], editing: None,
                name: String::new(), under: None, deleting: false, moving: None, list_open: false, chats_shown: true, visited: None, search: Default::default(), fonts: Default::default(), ctx: ctx.clone(),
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

    /// Whether the chats are shown beside the notes. The page's list of Folios
    /// takes their place.
    pub fn sidebar(&self, chats: bool) {
        if let Some(mut app) = self.0.app_mut::<App>() {
            app.chats_shown = chats;
            app.list_open = false;
            app.ctx.request_repaint();
        }
    }

    /// The tab "Chats" on a small screen.
    pub fn open_chats(&self) {
        if let Some(mut app) = self.0.app_mut::<App>() {
            app.list_open = true;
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
    /// The chat whose name and actions are shown, or 0 for a new one.
    editing: Option<i64>,
    name: String,
    /// The chat a new one goes under.
    under: Option<i64>,
    deleting: bool,
    moving: Option<MoveChat>,
    /// On a small screen: whether the chat list is open over the notes.
    list_open: bool,
    chats_shown: bool,
    /// The saved chat that was open last, as the page was told.
    visited: Option<i64>,
    search: search::Search,
    fonts: [Option<std::sync::Arc<egui::FontData>>; 2],
    ctx: egui::Context,
}

impl App {
    fn open(&mut self, id: i64) {
        self.view.load_chat(id);
        panes::open_chat_in_tab(&mut self.view, id);
        self.list_open = false;
        self.ctx.request_repaint();
    }

    fn create(&mut self, title: &str, parent: Option<i64>, notes: &[&str]) -> rusqlite::Result<i64> {
        let tx = self.view.db_conn.transaction()?;
        let mut chat = Chat { title: title.to_owned(), parent, ..Default::default() };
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
            let id = self.create(self.host.text("Quick tour", "Знакомство"), None, &notes)?;
            self.tours[ru as usize] = Some(id);
            // Replace the initial temporary chat once the tour is available.
            self.view.close_chats(&[0]);
        }
        Ok(())
    }

    fn delete(&mut self, id: i64) -> rusqlite::Result<()> {
        let report = db::delete_chat(&self.view.db_conn, id)?;
        for tour in &mut self.tours {
            if tour.is_some_and(|id| report.chats.contains(&id)) { *tour = None; }
        }
        for msg in report.deleted_msgs {
            self.view.chat_msg_ui.remove(&msg);
        }
        self.view.forget_deleted_chats(&report.chats);
        if self.view.active_chat_id == Some(0) {
            // Every chat here has a name from the start, so none stands in.
            self.view.close_chats(&[0]);
            self.view.active_tile_id = None;
            if let Some(chat) = self.view.db_chats.first() {
                self.open(chat.id);
            } else {
                self.create(self.host.text("New chat", "Новый чат"), None, &[])?;
            }
        }
        Ok(())
    }

    /// Moves a chat to the place chosen in "Move to…".
    fn move_chat(&mut self, id: i64, parent: Option<i64>) -> rusqlite::Result<()> {
        if self.view.move_chat(id, parent)? {
            // Other chats have the read-only history below them now.
            self.protected = folio::protected(&self.view.db_conn)?;
        } else {
            self.host.error = Some(self.host.text("A chat can't go under itself or under one of its own sub-chats.",
                "Чат нельзя поместить в него самого или в один из вложенных в него чатов.").into());
        }
        Ok(())
    }

    fn sidebar(&mut self, ui: &mut egui::Ui) -> rusqlite::Result<()> {
        let t = |en, ru| self.host.text(en, ru);
        ui.add_space(10.0);
        // While a chat is being moved, the places it can go replace the list.
        if let Some(moving) = &mut self.moving {
            let id = moving.id;
            let target = moving.ui(ui, &self.view, ui.available_height() - 110.0);
            ui.add_space(4.0);
            let cancel = ui.button(t("Cancel", "Отмена")).clicked();
            if cancel || target.is_some() { self.moving = None; }
            return target.map_or(Ok(()), |parent| self.move_chat(id, parent));
        }
        inforno_render::search::search_field(ui, &mut self.view)?;
        ui.add_space(4.0);
        let new = egui::Button::new(t("+ New chat", "+ Новый чат"));
        if ui.add_sized([ui.available_width(), 34.0], new).clicked() {
            self.editing = Some(0);
            self.name.clear();
            self.under = None;
            self.deleting = false;
        }
        ui.add_space(4.0);
        let mut open = None;
        let mut toggled = None;
        // Room for what is below: a chat's name and actions, or an error.
        let below = if self.editing.is_some() { 230.0 } else { 80.0 };
        let height = (ui.available_height() - below).max(90.0);
        egui::ScrollArea::vertical().max_height(height).show(ui, |ui| {
            for row in self.view.tree_rows() {
                let chat = &self.view.db_chats[row.index];
                let line = ui.push_id(chat.id, |ui| ui.horizontal(|ui| {
                    if row.toggle(ui, 29.0) { toggled = Some(chat.id); }
                    let selected = self.view.active_chat_id == Some(chat.id);
                    let size = [ui.available_width() - 38.0, 29.0];
                    if title_button(ui, selected, shown_title(&chat.title), size).clicked() {
                        open = Some(chat.id);
                    }
                    if ui.button("…").on_hover_text(t("Rename, move or delete", "Переименовать, переместить или удалить")).clicked() {
                        self.editing = Some(chat.id);
                        self.name = chat.title.clone();
                        self.under = None;
                        self.deleting = false;
                    }
                }));
                if row.reveal { line.response.scroll_to_me(None); }
            }
        });
        if let Some(id) = toggled { self.view.toggle_fold(id); }
        if let Some(id) = self.editing {
            ui.separator();
            let mut enter = false;
            if self.deleting {
                ui.label(format!("{} «{}»?", t("Delete", "Удалить"), self.name));
            } else {
                let parent = self.under.and_then(|id| self.view.db_chats.iter().find(|c| c.id == id));
                match parent {
                    Some(parent) => ui.add(egui::Label::new(format!("{} «{}»",
                        t("New chat under", "Новый чат внутри"), shown_title(&parent.title))).truncate()),
                    None => ui.label(t("Chat name", "Название чата")),
                };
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
            if id != 0 && !self.deleting {
                if ui.button(t("New chat under this one", "Новый чат внутри этого")).clicked() {
                    self.editing = Some(0);
                    self.name.clear();
                    self.under = Some(id);
                }
                if ui.button(t("Move to…", "Переместить…")).clicked() {
                    self.editing = None;
                    self.moving = Some(MoveChat::new(id));
                }
            }
            if self.protected.contains(&id) {
                ui.small(t("This chat contains read-only history.", "В чате есть история только для чтения."));
            } else if id != 0 {
                if !self.deleting && ui.button(t("Delete chat…", "Удалить чат…")).clicked() {
                    self.deleting = true;
                }
                ui.small(self.view.delete_remark(id));
            }
            if confirm || enter {
                if self.deleting {
                    self.delete(id)?;
                } else if id == 0 {
                    self.create(&self.name.clone(), self.under, &[])?;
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

    fn chat_list(&mut self, ui: &mut egui::Ui) {
        if let Err(e) = self.sidebar(ui) { self.host.error(e.to_string()); }
        self.error(ui);
    }

    fn error(&mut self, ui: &mut egui::Ui) {
        if let Some(error) = &self.host.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
            if ui.button("OK").clicked() { self.host.error = None; }
        }
    }

    /// On a small screen the notes get the whole width. The page's tab "Chats"
    /// opens the chat list over them. It closes when a chat or a search is opened, or
    /// with a tap beside it.
    fn small_screen(&mut self, ui: &mut egui::Ui) {
        if self.host.error.is_some() && !self.list_open {
            egui::Panel::top("error").show(ui, |ui| self.error(ui));
        }
        if !self.list_open { return; }
        let area = ui.max_rect().union(ui.ctx().content_rect());
        let width = (area.width() - 48.0).min(320.0);
        let id = egui::Id::unique("chats_over_notes");
        let tile = self.view.active_tile_id;
        let modal = egui::Modal::new(id)
            .area(egui::Modal::default_area(id).anchor(egui::Align2::LEFT_TOP, egui::Vec2::ZERO))
            .frame(egui::Frame::side_top_panel(ui.style()))
            .show(ui.ctx(), |ui| {
                let margin = egui::Frame::side_top_panel(ui.style()).total_margin().sum();
                let size = egui::vec2(width, area.height()) - margin;
                ui.set_min_size(size);
                ui.set_max_size(size);
                self.chat_list(ui);
            });
        if modal.should_close() || self.view.active_tile_id != tile { self.list_open = false; }
    }
}

impl eframe::App for App {
    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> { Some(self) }

    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        let before = self.view.db_conn.total_changes();
        self.view.update_tile_labels();
        if ui.available_width() < SMALL_SCREEN || !self.chats_shown {
            self.small_screen(ui);
        } else {
            self.list_open = false;
            egui::Panel::left("chats").default_size(218.0).min_size(190.0).show(ui, |ui| self.chat_list(ui));
        }
        self.view.ui(ui, &mut self.host, true);
        self.search_on();
        if self.view.db_conn.total_changes() != before { folio_changed(); }
        let open = self.view.active_chat_id.filter(|id| *id > 0);
        if open.is_some() && open != self.visited {
            self.visited = open;
            folio_visited();
        }
    }
}
