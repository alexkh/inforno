//! The security report's window: what vaultorno said about the saved keys
//! at startup, and what Inforno found on this machine that puts API keys at
//! risk (`inforno_core::security_report`). The top panel's marker opens it;
//! it never opens by itself.

use egui::{RichText, Vec2b};

use inforno_core::security_report::{Item, Level};

use crate::state::State;

/// How many things in the report the user should look at. The top panel's
/// marker stands out while this isn't 0.
pub fn attention(state: &State) -> usize {
    state.vault_notices.len() + state.security_report.attention()
}

/// The marker's tooltip.
pub fn summary(attention: usize) -> String {
    match attention {
        0 => "Security report: nothing to look at".into(),
        1 => "Security report: 1 thing to look at".into(),
        n => format!("Security report: {n} things to look at"),
    }
}

pub fn ui_security_report(ctx: &egui::Context, state: &mut State) {
    egui::Window::new("Security report")
        .collapsible(false)
        .scroll(Vec2b { x: false, y: true })
        .open(&mut state.show_security_report)
        .default_width(520.)
        .show(ctx, |ui| {
            if state.is_modal_open {
                ui.disable();
            }

            ui.weak(
                "What can put your API keys at risk on this machine. Inforno checks each \
                 time it starts or opens a Folio.",
            );

            if !state.vault_notices.is_empty() {
                ui.add_space(10.0);
                ui.label(RichText::new("Saved keys").strong());
                for notice in &state.vault_notices {
                    ui.add_space(6.0);
                    ui.colored_label(ui.visuals().warn_fg_color, notice);
                }
            }

            for item in &state.security_report.items {
                ui.add_space(10.0);
                ui.separator();
                ui_item(ui, item);
            }

            if state.vault_notices.is_empty() && state.security_report.items.is_empty() {
                ui.add_space(10.0);
                ui.label("Nothing to report.");
            }
        });
}

/// One finding: what was found, what it means, and what to do.
fn ui_item(ui: &mut egui::Ui, item: &Item) {
    let warn = ui.visuals().warn_fg_color;
    // "monochrome": the marks take the text color (see configure_fonts).
    let title = match item.level {
        Level::Warning => RichText::new(format!("⚠ {}", item.title)).color(warn),
        Level::Unsure => RichText::new(format!("? {}", item.title)).color(warn),
        Level::Fine => RichText::new(format!("✔ {}", item.title)),
    };
    ui.label(
        title
            .family(egui::FontFamily::Name("monochrome".into()))
            .strong(),
    );
    if !item.meaning.is_empty() {
        ui.add_space(4.0);
        ui.label(item.meaning.as_str());
    }
    if !item.advice.is_empty() {
        ui.add_space(6.0);
        ui.label(RichText::new("What to do").strong());
        ui.label(item.advice.as_str());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_markers_tooltip_counts() {
        assert_eq!(summary(0), "Security report: nothing to look at");
        assert_eq!(summary(1), "Security report: 1 thing to look at");
        assert_eq!(summary(3), "Security report: 3 things to look at");
    }
}
