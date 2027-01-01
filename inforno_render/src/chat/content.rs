//! Renders the body of a single chat message: markdown (with math and
//! emoji), ABC scores, executable Rhai blocks, and code blocks. What a code
//! block offers besides its text (files, merging) is the app's
//! (`ChatHost::code_block`).

use std::path::Path;

use bulat::editor::Syntax;
use egui::RichText;
use egui::emath::GuiRounding;
use egui_commonmark::CommonMarkViewer;

use inforno_folio::parsing::{ContentChunk, parse_chunks};
use inforno_folio::types::{ChatMsg, MsgRole};

use super::latex::MathLayout;
use super::table::{render_table, split_tables, MdBlock};
use super::{ChatActions, ChatMsgUi, MathCache, RenderCtx};
use crate::host::{ChatHost, CodeBlock};

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

pub(super) fn render_msg_content(
    ui: &mut egui::Ui,
    ctx: &mut RenderCtx,
    actions: &mut ChatActions,
    msg: &ChatMsg,
    msg_ui: &mut ChatMsgUi,
    max_image_width: usize,
) {
    if msg_ui.show_raw {
        ui.label(RichText::new(msg.content.as_str()).strong());
        return;
    }

    for (i, chunk) in parse_chunks(&msg.content).into_iter().enumerate() {
        match chunk {
            ContentChunk::Markdown(md_text) => {
                for (j, block) in split_tables(md_text).into_iter().enumerate() {
                    let id_salt = (msg.id, i, j);
                    match block {
                        MdBlock::Text(text) => {
                            render_markdown(ui, &mut *ctx.cache, id_salt, text, max_image_width, &ctx.math_cache);
                        }
                        MdBlock::Table(table) => {
                            render_table(ui, &table, id_salt, |ui, cell, cell_id| {
                                let cell_image_width = max_image_width.min(ui.available_width() as usize);
                                render_markdown(ui, &mut *ctx.cache, cell_id, cell, cell_image_width, &ctx.math_cache);
                            });
                        }
                    }
                }
            }
            ContentChunk::Code { lang, code, filepath } => {
                let mime_type = resolve_mime(lang, filepath.as_deref());
                let block = CodeBlock { msg_id: msg.id, chunk_idx: i, code, filepath: filepath.as_deref(), mime_type };
                if is_abc(lang) {
                    render_abc_block(ui, ctx, actions, &block);
                    continue;
                }
                // Only note cells may run scripts. Rhai anywhere else, model
                // replies above all, renders as plain code: one click must
                // never execute what a model wrote (Rhai can reach autorno_run).
                if mime_type == "application/x-rhai" && msg.msg_role == MsgRole::Cell
                    && ctx.host.runs_scripts() && !ctx.reading
                {
                    render_rhai_block(ui, ctx.host, msg, i, code, &mut actions.rhai_updates);
                } else {
                    ctx.host.code_block(ui, &block);
                }
            }
        }
    }
}

/// MIME type from the fence's language tag, falling back to the file
/// extension from the header when the tag is missing or unrecognized.
fn resolve_mime(lang: &str, filepath: Option<&str>) -> &'static str {
    let mime = Syntax::guess_mime_from_markdown_lang(lang);
    if mime == "text/plain" {
        if let Some(path) = filepath {
            return Syntax::guess_mime_from_path(Path::new(path));
        }
    }
    mime
}

// ---------------------------------------------------------------------------
// Markdown + math
// ---------------------------------------------------------------------------

fn render_markdown(
    ui: &mut egui::Ui,
    cache: &mut egui_commonmark::CommonMarkCache,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    md_text: &str,
    max_image_width: usize,
    math_cache: &MathCache,
) {
    if md_text.trim().is_empty() {
        return;
    }

    let local_math_cache = math_cache.clone();

    // Unique egui ID context per markdown block (or table cell)
    ui.push_id(id_salt, |ui| {
        // Keep every label's baseline one ascent below its row top, however
        // tall the row gets. Inline math raises a row's height to make room
        // below a formula, and relies on this to leave the text in place.
        ui.style_mut().override_text_valign = Some(egui::Align::TOP);

        CommonMarkViewer::new()
            .max_image_width(Some(max_image_width))
            .render_math_fn(Some(&mut move |ui, math, is_inline| {
                render_math(ui, &local_math_cache, math, is_inline);
            }))
            .show(ui, cache, md_text);
    });
}

/// Math hook for CommonMarkViewer.
fn render_math(ui: &mut egui::Ui, math_cache: &MathCache, math: &str, is_inline: bool) {

    // `$x$` and `$$x$$` render differently, so the mode is part of the key
    // (both for our cache and for egui's texture cache, which keys by URI).
    let key = format!("{}:{}", if is_inline { "inline" } else { "display" }, math);

    let (svg_bytes, layout) = compiled_math(ui, math_cache, &key, math, is_inline);

    // Failed compilation: show the raw LaTeX in a warning color so it isn't lost.
    if svg_bytes.is_empty() {
        let raw_math = if is_inline { format!("${}$", math) } else { format!("$${}$$", math) };
        ui.label(RichText::new(raw_math).monospace().color(ui.visuals().warn_fg_color));
        return;
    }

    let uri = format!("bytes://math_{}.svg", egui::Id::unique(&key).value());
    let image = egui::Image::new(egui::ImageSource::Bytes {
        uri: uri.into(),
        bytes: egui::load::Bytes::Shared(svg_bytes),
    })
    .tint(math_ink(ui));

    // egui points per Typst pt. The body *row* height is the reference, the
    // same one EGUI_BASELINE_IN_ROW is measured against.
    let row_height = ui.text_style_height(&egui::TextStyle::Body);
    let pt_to_ui = row_height / 11.0 * OPTICAL_SCALE * SVG_PX_PER_PT;

    let actually_inline = is_inline && !math.contains("\\displaystyle");
    if actually_inline {
        paint_inline_math(ui, &image, &layout, pt_to_ui, row_height);
    } else {
        paint_display_math(ui, &image, layout.size_pt * pt_to_ui, row_height);
    }
}

/// Display math (`$$…$$`, or inline math using `\displaystyle`) gets a line
/// of its own, centered, with a little space above and below, like LaTeX.
/// The slot spans the whole line, so egui starts a new line for it when
/// needed and whatever follows continues below it. A formula wider than the
/// line shrinks to fit.
fn paint_display_math(ui: &mut egui::Ui, image: &egui::Image<'_>, size: egui::Vec2, row_height: f32) {
    // While a table measures its columns (sizing pass, unbounded width),
    // report the formula's own width rather than the whole line.
    let line_width = if ui.is_sizing_pass() { size.x } else { ui.max_rect().width() };
    let size = size * (line_width / size.x).min(1.0);
    // a whole number of pixels, on whole pixels: one texel to each pixel
    let ppp = ui.ctx().pixels_per_point();
    let size = (size * ppp).round().max(egui::Vec2::splat(1.0)) / ppp;
    let padding = 0.3 * row_height;
    let (slot, _) = ui.allocate_exact_size(egui::vec2(line_width, size.y + 2.0 * padding), egui::Sense::hover());
    let rect = egui::Rect::from_min_size((slot.center() - size / 2.0).round_to_pixels(ppp), size);
    image.paint_at(ui, rect);
}

/// Typst's 11pt text is drawn at this fraction of the egui body row height.
/// Tuned by eye: it matches the x-height of Typst's math font to egui's
/// Ubuntu-Light.
const OPTICAL_SCALE: f32 = 0.8;

/// egui's SVG loader (usvg) converts the `pt` sizes Typst writes into CSS
/// pixels: 96 px per 72 pt.
const SVG_PX_PER_PT: f32 = 96.0 / 72.0;

/// Where egui puts the text baseline inside a body text row, as a fraction
/// of the row height from its top: `ascent / (ascent - descent + line_gap)`.
/// Values for Ubuntu-Light, egui's default proportional font (932, -189, 28
/// per 1000 units). With a different body font, recompute from its metrics.
const EGUI_BASELINE_IN_ROW: f32 = 932.0 / 1149.0;

/// Full-contrast ink for math: white on a dark theme, black on a light one.
/// Sub- and superscripts are small, and grey ink lets them fade.
fn math_ink(ui: &egui::Ui) -> egui::Color32 {
    if ui.visuals().dark_mode {
        egui::Color32::WHITE
    } else {
        egui::Color32::BLACK
    }
}

/// Returns the formula's SVG bytes and layout numbers, compiling on first
/// use. The bytes live in `math_cache`; the layout lives in egui's temp
/// memory under the same key, so the cache type (shared with image
/// attachments) is unchanged.
fn compiled_math(
    ui: &egui::Ui,
    math_cache: &MathCache,
    key: &str,
    math: &str,
    is_inline: bool,
) -> (std::sync::Arc<[u8]>, MathLayout) {
    let layout_id = egui::Id::unique(("math_layout", key));
    let cached_bytes = math_cache.borrow().get(key).cloned();
    let cached_layout = ui.data(|d| d.get_temp::<MathLayout>(layout_id));

    if let (Some(bytes), Some(layout)) = (cached_bytes, cached_layout) {
        return (bytes, layout);
    }

    #[cfg(not(target_arch = "wasm32"))]
    {
        let (bytes, layout): (std::sync::Arc<[u8]>, MathLayout) =
            match super::latex::compile_math_to_svg_embedded(math, is_inline) {
                Some(m) => (m.svg.into(), m.layout),
                None => (std::sync::Arc::from([]), MathLayout::default()),
            };
        math_cache.borrow_mut().insert(key.to_string(), bytes.clone());
        ui.data_mut(|d| d.insert_temp(layout_id, layout.clone()));
        (bytes, layout)
    }

    #[cfg(target_arch = "wasm32")]
    {
        use crate::worker;
        // Reserve the cache entry until the reply arrives. A second pane
        // showing the same expression must not enqueue another job.
        let cache = math_cache.clone();
        let key = key.to_owned();
        let ctx = ui.ctx().clone();
        cache.borrow_mut().insert(key.clone(), std::sync::Arc::from([]));
        ui.data_mut(|d| d.insert_temp(layout_id, MathLayout::default()));
        worker::submit(worker::Request::Math(math.to_owned(), is_inline), move |bytes| {
            if let Some(((x, y, baseline_pt, breaks_pt), svg)) = worker::unpack(&bytes) {
                let layout = MathLayout { size_pt: egui::vec2(x, y), baseline_pt, breaks_pt };
                cache.borrow_mut().insert(key, svg.into());
                ctx.data_mut(|d| d.insert_temp(layout_id, layout));
            }
            ctx.request_repaint();
        });
        (std::sync::Arc::from([]), MathLayout::default())
    }
}

/// Draws an inline formula. A formula that fits on a line is drawn whole,
/// and egui moves it to the next line when it doesn't fit where it starts.
/// Only a formula wider than a whole line is split, at the TeX-style break
/// points `latex.rs` found, into pieces that egui wraps like words. If a
/// piece is still wider than the line, the whole formula shrinks to fit, so
/// it never needs a horizontal scrollbar.
fn paint_inline_math(ui: &mut egui::Ui, image: &egui::Image<'_>, layout: &MathLayout, pt_to_ui: f32, row_height: f32) {
    let size = layout.size_pt * pt_to_ui;
    let wraps = ui.layout().main_wrap();
    let line_width = ui.max_rect().width();

    let mut cuts = vec![0.0];
    if wraps && size.x > line_width {
        cuts.extend(layout.breaks_pt.iter().map(|b| b * pt_to_ui));
    }
    cuts.push(size.x);

    let widest = cuts.windows(2).map(|w| w[1] - w[0]).fold(0.0, f32::max);
    let shrink = if wraps && widest > line_width { line_width / widest } else { 1.0 };

    // Rasterize once, a whole number of pixels in size; each piece paints its
    // slice of it, cut at whole pixels and placed on whole pixels, so every
    // texel lands on one pixel of the screen.
    let ppp = ui.ctx().pixels_per_point();
    let full_px = (size * shrink * ppp).round().max(egui::Vec2::splat(1.0));
    let full_size = full_px / ppp;
    let texture = image.clone().fit_to_exact_size(full_size).load_for_size(ui.ctx(), full_size);
    let tint = math_ink(ui);
    let cuts_px: Vec<f32> = cuts.iter().map(|c| (c / size.x * full_px.x).round()).collect();

    for w in cuts_px.windows(2) {
        if w[1] <= w[0] {
            continue;
        }
        let piece_size = egui::vec2((w[1] - w[0]) / ppp, full_size.y);
        let rect = place_inline_piece(ui, piece_size, layout.baseline_pt * pt_to_ui * shrink, row_height);
        let rect = egui::Rect::from_min_size(rect.min.round_to_pixels(ppp), piece_size);
        if let Ok(egui::load::TexturePoll::Ready { texture }) = &texture {
            let uv = egui::Rect::from_min_max(egui::pos2(w[0] / full_px.x, 0.0), egui::pos2(w[1] / full_px.x, 1.0));
            ui.painter().image(texture.id, rect, uv, tint);
        }
    }
}

/// Places one inline piece like a word of text and returns where to paint
/// it: the slot fills the current row, so it starts at the row top in every
/// layout, and the image is offset so its baseline lands on the text
/// baseline. If the piece hangs below the row (denominators, lower limits),
/// the row grows to cover it, so labels after it on this line start their
/// second line below the formula (their baseline stays put, see the TOP
/// alignment in `render_markdown`), and the ui grows so the next row does
/// too. Anything rising above the row is painted into the line gap; the row
/// above is already laid out.
fn place_inline_piece(ui: &mut egui::Ui, size: egui::Vec2, baseline: f32, row_height: f32) -> egui::Rect {
    let wraps = ui.layout().main_wrap();

    if wraps {
        let at_line_start = |ui: &egui::Ui| ui.cursor().left() <= ui.max_rect().left() + 0.5;

        // About to wrap: start the new line ourselves, one text row tall
        // (not as tall as this line may have grown).
        if !at_line_start(ui) && ui.available_size_before_wrap().x < size.x {
            ui.end_row();
            ui.set_row_height(row_height);
        }

        // Nothing is on this line yet, so if the piece rises above it (tall
        // superscripts, \overbrace labels, \big delimiters) the whole line
        // can still move down to clear the line above. Mid-line that isn't
        // possible: the text before it is already placed.
        let rise = baseline - EGUI_BASELINE_IN_ROW * row_height - ui.spacing().item_spacing.y;
        if rise > 0.5 && at_line_start(ui) {
            ui.set_row_height(rise);
            ui.allocate_exact_size(egui::vec2(0.0, rise), egui::Sense::hover());
            ui.end_row();
            ui.set_row_height(row_height);
        }
    }

    let slot_height = if wraps { ui.cursor().height().max(row_height) } else { row_height };
    let (slot, _) = ui.allocate_exact_size(egui::vec2(size.x, slot_height), egui::Sense::hover());

    let text_baseline_y = slot.top() + EGUI_BASELINE_IN_ROW * row_height;
    let rect = egui::Rect::from_min_size(egui::pos2(slot.left(), text_baseline_y - baseline), size);

    if rect.bottom() > slot.bottom() {
        ui.expand_to_include_rect(egui::Rect::from_min_max(
            slot.left_bottom(),
            egui::pos2(slot.left(), rect.bottom()),
        ));
        if wraps {
            ui.set_row_height(rect.bottom() - ui.cursor().top());
        }
    }

    rect
}

// ---------------------------------------------------------------------------
// Rhai script blocks
// ---------------------------------------------------------------------------

fn render_rhai_block(
    ui: &mut egui::Ui,
    host: &mut dyn ChatHost,
    msg: &ChatMsg,
    chunk_idx: usize,
    code: &str,
    rhai_updates: &mut Vec<(i64, String)>,
) {
    ui.add_space(6.0);
    egui::Frame::default()
        .inner_margin(8.0)
        .corner_radius(5.0)
        .stroke(egui::Stroke::new(1.0, ui.visuals().widgets.noninteractive.bg_stroke.color))
        .fill(ui.visuals().extreme_bg_color)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label("📜 Rhai Script");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("🗐").on_hover_text(rust_i18n::t!("copy_text")).clicked() {
                        ui.ctx().copy_text(code.to_string());
                    }
                    if ui.button("▶ Run").on_hover_text("Execute this Rhai script").clicked() {
                        rhai_updates.push((msg.id, host.run_script(code)));
                    }
                });
            });

            let mut display_buffer = code.to_string();
            display_buffer.push('\n');

            crate::chat::editor(ui)
                .id_source(format!("rhai_code_{}_{}", msg.id, chunk_idx))
                .with_syntax(Syntax::rhai())
                .with_numlines(false)
                .with_rows(display_buffer.lines().count().max(1))
                .vscroll(false)
                .v_auto_shrink(true)
                .show(ui, &mut display_buffer);

            if let Some(vol_out) = &msg.volatile_output {
                ui.separator();
                ui.label(RichText::new("Output:").weak().small());
                // `&str` makes it read-only while still selectable/copyable
                let mut out_str = vol_out.as_str();
                ui.add(
                    egui::TextEdit::multiline(&mut out_str)
                        .font(egui::FontId::monospace(10.0))
                        .frame(egui::Frame::new())
                        .desired_width(f32::INFINITY),
                );
            }
        });
    ui.add_space(6.0);
}

// ---------------------------------------------------------------------------
// ABC music blocks
// ---------------------------------------------------------------------------

/// The fence tags drawn as scores. `abci` is ABC with sharp notation.
fn is_abc(lang: &str) -> bool {
    lang.eq_ignore_ascii_case("abc") || lang.eq_ignore_ascii_case("abci")
}

/// An ABC block: the score, then its source as an ordinary code block (copy
/// and file buttons included), folded away below it. Clicking a mark of the
/// score opens the score pane with the mark's text selected.
fn render_abc_block(ui: &mut egui::Ui, ctx: &mut RenderCtx, actions: &mut ChatActions, block: &CodeBlock) {
    let CodeBlock { msg_id, chunk_idx, code, .. } = *block;
    ui.add_space(6.0);
    let id = egui::Id::unique(("abc_score", msg_id, chunk_idx));
    // Two web panes with different widths must not keep replacing one
    // another's picture and scheduling the worker again.
    #[cfg(target_arch = "wasm32")]
    let id = ui.scope_id().with(id);
    let response = crate::score::show_score(ui, id, code);
    if let Some(span) = response.clicked {
        actions.score_pane_request = Some((code.to_string(), Some(span), crate::panes::ScorePlace::Window));
    }
    if let Some(right) = response.open_pane {
        let place = if right { crate::panes::ScorePlace::Right } else { crate::panes::ScorePlace::Tab };
        actions.score_pane_request = Some((code.to_string(), None, place));
    }
    if let Some(bytes) = response.save {
        ctx.host.save_score(bytes);
    }
    egui::CollapsingHeader::new(RichText::new(rust_i18n::t!("abc_source")).weak())
        .id_salt(("abc_source", msg_id, chunk_idx))
        .show(ui, |ui| ctx.host.code_block(ui, block));
    ui.add_space(6.0);
}

// ---------------------------------------------------------------------------
// Code blocks
// ---------------------------------------------------------------------------

/// A code block's header: `title` on the left; copy, then `tools`, on the
/// right.
pub fn code_header(
    ui: &mut egui::Ui,
    code: &str,
    title: impl FnOnce(&mut egui::Ui),
    tools: impl FnOnce(&mut egui::Ui),
) {
    ui.horizontal(|ui| {
        title(ui);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button("🗐").on_hover_text(rust_i18n::t!("copy_text")).clicked() {
                ui.ctx().copy_text(code.to_string());
            }
            tools(ui);
        });
    });
}

/// A code block with nothing to do but copy it: what `ChatHost::code_block`
/// draws unless the app has more to offer.
pub fn simple_code_block(ui: &mut egui::Ui, block: &CodeBlock) {
    ui.add_space(6.0);
    code_header(
        ui,
        block.code,
        |ui| {
            let title = match block.filepath {
                Some(path) => format!("📄 {}", path),
                None => language_label(block.mime_type).to_string(),
            };
            ui.label(RichText::new(title).weak());
        },
        |_| {},
    );
    plain_code(ui, block);
    ui.add_space(6.0);
}

/// The block's text, highlighted.
pub fn plain_code(ui: &mut egui::Ui, block: &CodeBlock) {
    let CodeBlock { msg_id, chunk_idx, code, mime_type, .. } = *block;
    let mut display_buffer = code.to_string();
    display_buffer.push('\n');
    let display_lines = display_buffer.lines().count().max(1);

    crate::chat::editor(ui)
        .id_source(format!("code_block_{}_{}", msg_id, chunk_idx))
        .with_syntax(Syntax::from_mime(mime_type))
        .with_numlines(false)
        .with_rows(display_lines)
        // The parent chat window handles scrolling natively
        .vscroll(false)
        .v_auto_shrink(true)
        .show(ui, &mut display_buffer);
}

/// What a code block without a file name is called.
pub fn language_label(mime_type: &str) -> &'static str {
    match mime_type {
        "text/rust" => "🦀 Rust",
        "text/x-c" | "text/x-c++" => "⚙️ C/C++",
        "application/x-rhai" => "📜 Rhai",
        "text/x-python" => "🐍 Python",
        "text/javascript" | "text/typescript" => "🌐 JS/TS",
        "text/html" => "🌐 HTML",
        "text/markdown" => "📝 Markdown",
        "application/json" => "📦 JSON",
        "application/toml" | "application/yaml" => "⚙️ Config",
        "application/x-sh" => "🐚 Shell",
        "text/vnd.abc" => "♫ ABC",
        _ => "📄 Text",
    }
}
