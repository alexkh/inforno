//! A Folio in an older format (version 2, or a development build's
//! version 3): the offer to convert it, the banner while no Folio is open,
//! and afterwards what the conversion did and the Realms that still link
//! the old path. Realm files are only shown here, never written.

use std::path::{Path, PathBuf};

use inforno_core::db::migrate::{
    backup_path, conversion_destination, convert_folio, same_file, ConversionReport, OldFormat,
};

use crate::state::State;

/// A Folio in an older format that was asked for, and isn't open.
pub struct LegacyFolioPrompt {
    pub path: PathBuf,
    pub format: OldFormat,
    /// It's the Home Folio (the one opened when no Folio is named).
    pub was_home: bool,
    /// Where "Move into folios" puts it; None when it stays where it is.
    pub move_dest: Option<PathBuf>,
    pub move_into_folios: bool,
    /// Where the original will be kept.
    pub backup: PathBuf,
    /// The window is showing. "Not now" hides it; the banner shows it again.
    pub open: bool,
}

impl LegacyFolioPrompt {
    /// An outdated version 3 Folio is always updated where it is.
    pub fn new(path: PathBuf, format: OldFormat, was_home: bool) -> Self {
        let move_dest = match format {
            OldFormat::Legacy(_) if !was_home => conversion_destination(&path),
            _ => None,
        };
        Self {
            backup: backup_path(&path, format),
            move_into_folios: move_dest.is_some(),
            move_dest,
            path,
            format,
            was_home,
            open: true,
        }
    }
}

/// What a finished conversion shows.
pub struct ConvertedFolioNotice {
    pub old_path: PathBuf,
    pub new_path: PathBuf,
    pub backup: PathBuf,
    /// (Realm, Folio key) entries that still link `old_path`.
    pub links: Vec<(String, String)>,
    /// What the conversion dropped or deleted, by the old ids.
    pub report: ConversionReport,
}

/// Strip under the menu bar while no Folio is open. A scratch Folio in
/// memory stands in, and nothing is saved.
pub fn ui_folio_banner(ui: &mut egui::Ui, state: &mut State) {
    let Some(reason) = state.folio_unavailable.clone() else { return };
    egui::Panel::top("folio_unavailable_banner").show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.colored_label(
                ui.visuals().error_fg_color,
                format!("{} Nothing you do now is saved.", reason),
            );
            if let Some(prompt) = state.protect_ui.unlock.as_mut() {
                if !prompt.open && ui.button(rust_i18n::t!("protect_unlock_btn")).clicked() {
                    prompt.open = true;
                    prompt.focus = true;
                }
            }
            if let Some(prompt) = state.legacy_folio.as_mut() {
                if !prompt.open && ui.button("Convert…").clicked() {
                    prompt.open = true;
                }
            }
        });
    });
}

/// The offer to convert a Folio in an older format. Modal while it's showing.
pub fn ui_legacy_folio_prompt(ctx: &egui::Context, state: &mut State) {
    if !state.legacy_folio.as_ref().is_some_and(|p| p.open) {
        return;
    }
    state.is_modal_open = true;

    let mut convert = false;
    let mut not_now = false;
    let Some(prompt) = state.legacy_folio.as_mut() else { return };

    egui::Window::new("Convert Folio")
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            ui.set_max_width(520.0);
            match prompt.format {
                OldFormat::Legacy(version) => ui.label(format!(
                    "This Folio is in the older format (version {}), so Inforno can't open it as it is:",
                    version
                )),
                OldFormat::OutdatedV3 => ui.label(
                    "A development build of this version wrote this Folio, before messages could be \
                     shared between chats, so Inforno can't open it as it is:",
                ),
            };
            ui.monospace(prompt.path.display().to_string());
            ui.add_space(8.0);
            ui.label("Converting works on a copy. Once the copy is converted, the original is kept, unchanged, as:");
            ui.monospace(prompt.backup.display().to_string());
            ui.add_space(8.0);

            match &prompt.move_dest {
                Some(dest) => {
                    ui.radio_value(&mut prompt.move_into_folios, true, "Move into folios (recommended)");
                    ui.indent("legacy_folio_dest", |ui| {
                        ui.monospace(dest.display().to_string());
                    });
                    ui.radio_value(&mut prompt.move_into_folios, false, "Convert where it is");
                    if prompt.move_into_folios {
                        ui.label(egui::RichText::new(
                            "Realms that link the old path are listed afterwards, for you to update by hand.",
                        ).weak());
                    }
                }
                None if prompt.format == OldFormat::OutdatedV3 => {
                    ui.label("It's updated where it is.");
                }
                None if prompt.was_home => {
                    ui.label("This is the Home Folio, so it's converted where it is.");
                }
                None => {
                    ui.label("It's already in the folios directory, so it's converted where it is.");
                }
            }

            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if ui.button("Convert").clicked() {
                    convert = true;
                }
                if ui.button("Not now").clicked() {
                    not_now = true;
                }
            });
        });

    if not_now {
        if let Some(prompt) = state.legacy_folio.as_mut() {
            prompt.open = false;
        }
        state.is_modal_open = state.show_realm_folio_init_modal;
    }
    if convert {
        convert_now(state);
    }
}

fn convert_now(state: &mut State) {
    let Some(prompt) = state.legacy_folio.take() else { return };
    let dest = match (&prompt.move_dest, prompt.move_into_folios) {
        (Some(dest), true) => dest.clone(),
        _ => prompt.path.clone(),
    };
    let moved = !same_file(&dest, &prompt.path);
    // Looked up first: the old path is gone afterwards.
    let links = if moved { realms_linking(&prompt.path) } else { Vec::new() };

    match convert_folio(&prompt.path, &dest) {
        Ok(converted) => {
            state.reload(if prompt.was_home { None } else { Some(dest.clone()) });
            if let Some((realm, _)) = links.first() {
                open_realm_editor(state, realm);
            }
            state.converted_folio_notice = Some(ConvertedFolioNotice {
                old_path: prompt.path,
                new_path: dest,
                backup: converted.backup,
                links,
                report: converted.report,
            });
        }
        Err(e) => {
            state.error_msg = Some(format!("Couldn't convert {}: {}", prompt.path.display(), e));
            state.is_modal_open = true;
            state.legacy_folio = Some(LegacyFolioPrompt { open: false, ..prompt });
        }
    }
}

/// Where the converted Folio is, where the original was kept, and which
/// Realms still link the old path.
pub fn ui_converted_folio_notice(ctx: &egui::Context, state: &mut State) {
    let Some(notice) = &state.converted_folio_notice else { return };
    let mut open = true;
    let mut close = false;
    let mut edit_realm: Option<String> = None;

    egui::Window::new("Folio Converted")
        .collapsible(false)
        .open(&mut open)
        .show(ctx, |ui| {
            ui.label("The converted Folio is open:");
            ui.horizontal(|ui| {
                ui.monospace(notice.new_path.display().to_string());
                if ui.button("🗐").on_hover_text("Copy the path").clicked() {
                    ui.ctx().copy_text(notice.new_path.display().to_string());
                }
            });
            ui.label("The original is kept, unchanged, as:");
            ui.monospace(notice.backup.display().to_string());

            show_conversion_report(ui, &notice.report);

            if !notice.links.is_empty() {
                ui.add_space(10.0);
                ui.colored_label(ui.visuals().warn_fg_color, "These Realms still link the old path:");
                ui.monospace(notice.old_path.display().to_string());
                ui.label("Change that `path:` to the new one by hand in each realm2.yml. The Realm editor shows the file and changes it only when you save.");
                for (realm, folio_key) in &notice.links {
                    ui.horizontal(|ui| {
                        ui.label(format!("Realm '{}', Folio '{}'", realm, folio_key));
                        if ui.button("Open Realm editor").clicked() {
                            edit_realm = Some(realm.clone());
                        }
                    });
                }
            }

            ui.add_space(10.0);
            if ui.button("Close").clicked() {
                close = true;
            }
        });

    if let Some(realm) = edit_realm {
        open_realm_editor(state, &realm);
    }
    if close || !open {
        state.converted_folio_notice = None;
    }
}

/// What the conversion dropped or deleted, by the old ids (as in the
/// backup). Nothing when it had nothing to say.
fn show_conversion_report(ui: &mut egui::Ui, report: &ConversionReport) {
    if *report == ConversionReport::default() {
        return;
    }
    ui.add_space(10.0);
    ui.label("While converting (ids as in the backup):");

    if !report.orphans_deleted.is_empty() {
        let ids = joined(&report.orphans_deleted);
        id_list(ui, "orphans", &format!(
            "{} messages no chat used were deleted (left behind by deleted chats):",
            report.orphans_deleted.len()
        ), &ids);
    }
    if !report.dangling.is_empty() {
        let entries = joined(report.dangling.iter().map(|(chat, talker, msg)| {
            format!("chat {} talker {} message {}", chat, talker, msg)
        }));
        id_list(ui, "dangling", &format!(
            "{} list entries pointed at messages that no longer existed, and were dropped:",
            report.dangling.len()
        ), &entries);
    }
    if !report.talkers_without_chat.is_empty() {
        let ids = joined(&report.talkers_without_chat);
        id_list(ui, "talkers", &format!(
            "{} talkers belonged to no chat, and were deleted:", report.talkers_without_chat.len()
        ), &ids);
    }
    if !report.added_to_omnis.is_empty() {
        let entries = joined(report.added_to_omnis.iter().map(|(chat, msg)| {
            format!("chat {} message {}", chat, msg)
        }));
        id_list(ui, "added", &format!(
            "{} messages a talker saw but Omnis didn't were added to Omnis, at the end of their chat:",
            report.added_to_omnis.len()
        ), &entries);
    }
}

/// `items`, comma-separated.
pub(crate) fn joined<T: ToString>(items: impl IntoIterator<Item = T>) -> String {
    items.into_iter().map(|item| item.to_string()).collect::<Vec<_>>().join(", ")
}

/// A label, then `text` in a small read-only box you can select from, with
/// a copy button.
pub(crate) fn id_list(ui: &mut egui::Ui, salt: &str, label: &str, text: &str) {
    ui.horizontal(|ui| {
        ui.label(label);
        if ui.button("🗐").on_hover_text("Copy").clicked() {
            ui.ctx().copy_text(text.to_string());
        }
    });
    egui::ScrollArea::vertical()
        .id_salt(("id_list", salt))
        .max_height(80.0)
        .show(ui, |ui| {
            // `&str` makes it read-only while still selectable/copyable
            let mut shown = text;
            ui.add(egui::TextEdit::multiline(&mut shown).desired_width(f32::INFINITY));
        });
}

/// (Realm, Folio key) for every Realm whose `folios:` links `folio`. A
/// realm2.yml that doesn't parse is skipped.
fn realms_linking(folio: &Path) -> Vec<(String, String)> {
    let Some(realms_dir) = directories::ProjectDirs::from("", "", "inforno")
        .map(|d| d.config_dir().join("realms"))
    else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(&realms_dir) else { return Vec::new() };

    let mut links = Vec::new();
    for entry in entries.flatten() {
        let realm = entry.file_name().to_string_lossy().into_owned();
        let Ok(yaml) = std::fs::read_to_string(entry.path().join("realm2.yml")) else { continue };
        let Ok(config) = serde_saphyr::from_str::<inforno_core::realm::RealmConfig>(&yaml) else { continue };
        for (key, folio_ref) in &config.folios {
            if same_file(&folio_ref.0.path, folio) {
                links.push((realm.clone(), key.clone()));
            }
        }
    }
    links.sort();
    links
}

/// Opens the Realm editor on `realm`'s realm2.yml. The editor writes the
/// file only when the user saves.
pub fn open_realm_editor(state: &mut State, realm: &str) {
    let Some(path) = directories::ProjectDirs::from("", "", "inforno")
        .map(|d| d.config_dir().join("realms").join(realm).join("realm2.yml"))
    else {
        return;
    };
    match std::fs::read_to_string(&path) {
        Ok(yaml) => {
            let editor = &mut state.realm_config_state;
            editor.yaml_buffer = yaml.clone();
            editor.original_yaml = yaml;
            editor.cached_config = None;
            editor.parse_error = None;
            editor.realm_name = Some(realm.to_string());
            state.show_realm_config = true;
        }
        Err(e) => {
            state.error_msg = Some(format!("Couldn't read {}: {}", path.display(), e));
        }
    }
}
