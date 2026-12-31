//! One-click unlock on this device, as the unlock dialog and the Folio menu
//! show it. `inforno_core::device_unlock` keeps the credentials and has the
//! rules. Everything that asks the vault runs on a thread of its own, and a
//! saved credential never leaves it: the button's thread reads it, opens the
//! Folio, and hands back only that.
use std::{
    path::{Path, PathBuf},
    sync::{Arc, mpsc::{Receiver, TryRecvError, channel}},
    time::{Duration, Instant},
};
use eframe::egui::{self, RichText};
use inforno_core::api_keys::{KeyStore, KeysError, format_date};
use inforno_core::db::protected::{Identity, Locator, Protected, ProtectedError, RniError};
use inforno_core::device_unlock::{self as store, Credential, Kind, Saved, SavedFolio, Storage, SystemClock};
use rusqlite::Connection;
use rust_i18n::t;
use crate::protect::describe;
use crate::state::MyAppPermanent;

/// The limits offered, in days, besides none.
const LIMITS: [u32; 2] = [30, 90];
/// How long good news stays. Bad news stays until it's closed.
const NEWS: Duration = Duration::from_secs(5);

/// Whose credentials are meant.
pub enum Target {
    /// A locked Folio: whatever is in the file by then.
    File(PathBuf),
    /// The open Folio.
    Open(Identity),
}

pub enum Action {
    Look,
    /// `credential` opens the target, and has this locator there.
    Save { path: PathBuf, credential: Credential, locator: Locator, expires: Option<u64> },
    /// Everything saved for the target, for its other versions too.
    Forget,
    /// For a record that can't be read, so no single Folio can be taken out.
    ForgetAll,
}

/// [`Saved`] without the credential.
#[derive(Clone, Copy, PartialEq)]
enum Known {
    Nothing,
    Fits { kind: Kind, expires: Option<u64> },
    OtherVersion,
    Expired,
}

struct Offer {
    storage: Storage,
    /// Or why the record can't be read.
    known: Result<Known, String>,
}

struct Outcome {
    /// None: device unlock doesn't work here, so nothing about it is shown.
    offer: Option<Offer>,
    news: Option<News>,
}

/// A line at the edge of the window that needs no answer.
pub struct News {
    text: String,
    problem: bool,
    since: Instant,
}

impl News {
    pub fn new(text: impl Into<String>, problem: bool) -> Self {
        Self { text: text.into(), problem, since: Instant::now() }
    }

    /// Draws it. False once it's over.
    pub fn show(&self, ctx: &egui::Context) -> bool {
        let mut closed = false;
        egui::Area::new(egui::Id::unique("device_unlock_news"))
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::RIGHT_TOP, [-10.0, 50.0])
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_max_width(340.0);
                    let color = if self.problem { ui.visuals().error_fg_color } else { ui.visuals().text_color() };
                    ui.add(egui::Label::new(RichText::new(&self.text).color(color)).wrap());
                    if self.problem {
                        closed = ui.small_button("OK").clicked();
                    }
                });
            });
        if !self.problem {
            ctx.request_repaint_after(NEWS);
            closed = self.since.elapsed() >= NEWS;
        }
        !closed
    }
}

/// What this device has for one Folio, and the job finding out.
#[derive(Default)]
pub struct Device {
    /// None: not known yet.
    offer: Option<Option<Offer>>,
    job: Option<Receiver<Outcome>>,
}

impl Device {
    /// Runs `action` off the UI thread, then looks again.
    pub fn start(&mut self, ctx: &egui::Context, perma: &Arc<MyAppPermanent>, target: Target, action: Action) {
        let (tx, rx) = channel();
        let (ctx, perma) = (ctx.clone(), perma.clone());
        std::thread::spawn(move || {
            let _ = tx.send(work(&perma.keys, target, action));
            ctx.request_repaint();
        });
        self.offer = None;
        self.job = Some(rx);
    }

    /// Finds out what is saved, unless that is known or being done.
    pub fn look_once(&mut self, ctx: &egui::Context, perma: &Arc<MyAppPermanent>, target: impl FnOnce() -> Target) {
        if self.offer.is_none() && self.job.is_none() {
            self.start(ctx, perma, target(), Action::Look);
        }
    }

    /// Takes a finished job's result. True if there was one.
    pub fn poll(&mut self, news: &mut Option<News>) -> bool {
        let Some(job) = &self.job else { return false };
        let outcome = match job.try_recv() {
            Ok(outcome) => outcome,
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => Outcome { offer: None, news: None },
        };
        self.job = None;
        self.offer = Some(outcome.offer);
        if outcome.news.is_some() {
            *news = outcome.news;
        }
        true
    }

    fn known(&self) -> Option<&Result<Known, String>> {
        self.offer.as_ref()?.as_ref().map(|offer| &offer.known)
    }

    /// What is saved opens this very file. Its kind and its limit, if any.
    pub fn is_on(&self) -> Option<(Kind, Option<u64>)> {
        match self.known() {
            Some(Ok(Known::Fits { kind, expires })) => Some((*kind, *expires)),
            _ => None,
        }
    }

    /// "Forget", wherever there is something to forget.
    pub fn forget_button(&self, ui: &mut egui::Ui) -> Option<Action> {
        let (label, tooltip, action) = match self.known()? {
            Ok(Known::Fits { .. } | Known::OtherVersion) => {
                (t!("device_forget"), t!("device_forget_tooltip"), Action::Forget)
            }
            Err(_) => (t!("device_forget_all"), t!("device_forget_all_tooltip"), Action::ForgetAll),
            Ok(Known::Nothing | Known::Expired) => return None,
        };
        ui.button(label).on_hover_text(tooltip).clicked().then_some(action)
    }

    /// Above the field of the unlock dialog: the button, or why there is
    /// none. Returns whether it was clicked.
    pub fn unlock_button(&self, ui: &mut egui::Ui) -> bool {
        let mut clicked = false;
        match self.known() {
            Some(Ok(Known::Fits { expires, .. })) => {
                // Never the keyboard focus: a held Enter must not open it.
                let button = egui::Button::new(RichText::new(t!("device_button")).strong())
                    .min_size(egui::vec2(220.0, 30.0))
                    .sense(egui::Sense::CLICK);
                clicked = ui.add(button).clicked();
                if let Some(expires) = expires {
                    ui.label(t!("device_until", date = format_date(*expires)));
                }
            }
            Some(Ok(Known::OtherVersion)) => { ui.label(t!("device_other_version")); }
            Some(Ok(Known::Expired)) => { ui.label(t!("device_expired")); }
            Some(Err(detail)) => { ui.label(t!("device_unreadable", detail = detail)); }
            Some(Ok(Known::Nothing)) | None => return false,
        }
        ui.add_space(2.0);
        ui.separator();
        ui.add_space(2.0);
        clicked
    }

    /// The box under the field, and what ticking it means for the kind of
    /// credential that is typed so far. Not where something that fits is saved
    /// already, and not where saving can't work.
    pub fn remember_box(&self, ui: &mut egui::Ui, remember: &mut Remember, typed: Option<Kind>) -> bool {
        let Some(Some(Offer { storage, known: Ok(Known::Nothing | Known::OtherVersion | Known::Expired) })) = &self.offer else {
            remember.on = false;
            return false;
        };
        let mut changed = ui.checkbox(&mut remember.on, t!("device_checkbox")).changed();
        if !remember.on {
            return changed;
        }
        ui.indent("device_unlock_note", |ui| {
            ui.horizontal(|ui| {
                changed |= ui.selectable_value(&mut remember.days, None, t!("device_no_limit")).clicked();
                for days in LIMITS {
                    changed |= ui.selectable_value(&mut remember.days, Some(days), t!("device_days", days = days)).clicked();
                }
            });
            let what = match typed {
                Some(Kind::Recovery) => t!("device_note_recovery"),
                Some(Kind::Code) | None => t!("device_note_code"),
            };
            match storage {
                Storage::Vaultorno => { ui.label(format!("{what} {}", t!("device_note_vaultorno"))); }
                Storage::Local(name) => {
                    ui.colored_label(ui.visuals().warn_fg_color, format!("{what} {}", t!("device_note_local")));
                    ui.weak(t!("device_storage", name = name));
                }
            }
            ui.label(t!("device_note_both"));
        });
        changed
    }
}

/// Everything that is saved, whether or not the file still exists. The only
/// place to forget a deleted file, or a single code or key.
#[derive(Default)]
pub struct SavedList {
    /// None: not looked yet. Or why the record can't be read.
    folios: Option<Result<Vec<SavedFolio>, String>>,
    job: Option<Receiver<(Result<Vec<SavedFolio>, String>, Option<News>)>>,
}

impl SavedList {
    /// Runs `forget`, if any, then reads the list. Off the UI thread.
    fn start(&mut self, ctx: &egui::Context, perma: &Arc<MyAppPermanent>, forget: Option<Which>) {
        let (tx, rx) = channel();
        let (ctx, perma) = (ctx.clone(), perma.clone());
        std::thread::spawn(move || {
            let news = forget.map(|which| forgotten(perma.keys.with_vault(|vault| match which {
                Which::One(id, locator) => store::forget_one(vault, id, locator, &SystemClock),
                Which::All => store::forget_all(vault),
            })));
            let folios = match perma.keys.with_vault(|vault| store::list(vault, &SystemClock)) {
                Err(KeysError::DeviceUnlock(detail)) => Err(detail),
                // The window says already when the vault can't be opened.
                result => Ok(result.unwrap_or_default()),
            };
            let _ = tx.send((folios, news));
            ctx.request_repaint();
        });
        self.job = Some(rx);
    }

    /// Draws the list if there is anything in it. Returns news once
    /// something was forgotten.
    pub fn show(&mut self, ui: &mut egui::Ui, perma: &Arc<MyAppPermanent>) -> Option<News> {
        let mut news = None;
        match self.job.as_ref().map(Receiver::try_recv) {
            Some(Ok((folios, said))) => {
                (self.folios, self.job) = (Some(folios), None);
                news = said;
            }
            Some(Err(TryRecvError::Disconnected)) => (self.folios, self.job) = (Some(Ok(Vec::new())), None),
            Some(Err(TryRecvError::Empty)) => {}
            None if self.folios.is_none() => self.start(ui.ctx(), perma, None),
            None => {}
        }
        let mut forget = None;
        match &self.folios {
            None => return news,
            Some(Ok(folios)) if folios.is_empty() => return news,
            Some(folios) => {
                ui.add_space(20.0);
                ui.separator();
                ui.label(RichText::new(t!("device_list_title")).strong());
                ui.add_enabled_ui(self.job.is_none(), |ui| match folios {
                    Ok(folios) => {
                        ui.label(t!("device_list_note"));
                        egui::Grid::new("device_unlock_list").num_columns(3).show(ui, |ui| {
                            for folio in folios {
                                ui.label(&folio.name);
                                let kind = match folio.kind {
                                    Kind::Code => t!("device_kind_code"),
                                    Kind::Recovery => t!("device_kind_recovery"),
                                };
                                let limit = folio.expires.map_or_else(
                                    || t!("device_no_limit"),
                                    |at| t!("device_until", date = format_date(at)),
                                );
                                ui.vertical(|ui| {
                                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                                    ui.weak(format!("{kind} · {limit}"));
                                    if let Some(created) = folio.times.created {
                                        let changed = folio.times.modified.filter(|at| *at != created);
                                        let created = t!("device_saved_at", date = local_time(created as i64));
                                        ui.weak(changed.map_or(created.to_string(), |at| {
                                            format!("{created}, {}", t!("device_changed_at", date = local_time(at as i64)))
                                        }));
                                    }
                                });
                                if ui.button(t!("device_list_forget")).on_hover_text(t!("device_list_forget_tooltip")).clicked() {
                                    forget = Some(Which::One(folio.id, folio.locator));
                                }
                                ui.end_row();
                            }
                        });
                    }
                    Err(detail) => {
                        ui.label(t!("device_unreadable", detail = detail));
                        if ui.button(t!("device_forget_all")).on_hover_text(t!("device_forget_all_tooltip")).clicked() {
                            forget = Some(Which::All);
                        }
                    }
                });
            }
        }
        if forget.is_some() {
            self.start(ui.ctx(), perma, forget);
        }
        news
    }
}

/// Date and time on this computer, for a note. Clocks can be wrong.
pub fn local_time(seconds: i64) -> String {
    chrono::DateTime::from_timestamp(seconds, 0).map_or_else(String::new, |time| {
        time.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string()
    })
}

enum Which {
    One([u8; 16], Locator),
    All,
}

fn forgotten(result: Result<(), KeysError>) -> News {
    match result {
        Ok(()) => News::new(t!("device_forgotten"), false),
        Err(e) => News::new(t!("device_forget_failed", detail = e.to_string()), true),
    }
}

/// The box in the unlock dialog. Off by default.
#[derive(Default)]
pub struct Remember {
    pub on: bool,
    days: Option<u32>,
}

impl Remember {
    /// What to save once `typed` has opened the Folio, and until when.
    pub fn after(&self, typed: &str) -> Option<(Credential, Option<u64>)> {
        let credential = Credential::parse(typed).filter(|_| self.on)?;
        Some((credential, self.days.map(|days| store::expires_in(days, &SystemClock))))
    }
}

/// Opens the Folio at `path` with what is saved for it. The error is a message,
/// or None if the file has got other credentials since the dialog looked. Then
/// the next look says so.
pub fn open(keys: &KeyStore, path: &Path) -> Result<(Connection, Protected), Option<String>> {
    let folio = Identity::read(path).map_err(|e| Some(describe(&e)))?;
    Err(Some(match keys.with_vault(|vault| store::find(vault, &folio, &SystemClock)) {
        Ok(Saved::Fits { credential, .. }) => match Protected::open(path, credential.as_str()) {
            Ok(opened) => return Ok(crate::protect::known(opened)),
            // Replaced in the moment after its locators were read
            Err(ProtectedError::Rni(RniError::Locked)) => return Err(None),
            Err(e) => describe(&e),
        },
        Ok(Saved::OtherVersion) => return Err(None),
        Ok(Saved::Expired) => t!("device_expired").into(),
        Ok(Saved::Nothing) => t!("device_gone").into(),
        Err(e) => t!("device_unreadable", detail = e.to_string()).into(),
    }))
}

fn work(keys: &KeyStore, target: Target, action: Action) -> Outcome {
    let folio = match target {
        Target::Open(folio) => folio,
        Target::File(path) => match Identity::read(&path) {
            Ok(folio) => folio,
            // The dialog says what's wrong with the file once it's opened.
            Err(_) => return Outcome { offer: None, news: None },
        },
    };
    let news = match action {
        Action::Look => None,
        Action::Save { path, credential, locator, expires } => keys
            .with_vault(|vault| store::save(vault, folio.id, locator, &path, &credential, expires, &SystemClock))
            .err()
            .map(|e| News::new(t!("device_save_failed", detail = e.to_string()), true)),
        Action::Forget | Action::ForgetAll => Some(forgotten(keys.with_vault(|vault| match action {
            Action::ForgetAll => store::forget_all(vault),
            _ => store::forget(vault, &folio.id, &SystemClock),
        }))),
    };
    let offer = match keys.with_vault(store::check) {
        Ok(storage) => {
            let known = keys.with_vault(|vault| store::find(vault, &folio, &SystemClock));
            Some(Offer { storage, known: known.map(Known::from).map_err(|e| e.to_string()) })
        }
        Err(e) => {
            eprintln!("One-click unlock isn't available on this device: {e}");
            None
        }
    };
    Outcome { offer, news }
}

impl From<Saved> for Known {
    fn from(saved: Saved) -> Self {
        match saved {
            Saved::Nothing => Known::Nothing,
            Saved::Fits { credential, expires } => Known::Fits { kind: credential.kind(), expires },
            Saved::OtherVersion => Known::OtherVersion,
            Saved::Expired => Known::Expired,
        }
    }
}
