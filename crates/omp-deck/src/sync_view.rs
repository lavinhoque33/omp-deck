//! Project sync UI (pure: state in, actions out; the logic lives in `app/project_sync.rs` and
//! `deck_core::backup`): the Settings "Sync" page, the restore dialog, the sidebar's backup dialog
//! and the typed-path prompt.

use deck_core::backup::ConflictChoice;
use deck_core::config::SyncInterval;
use egui::{Button, Context, Frame, Id, Margin, RichText, ScrollArea, Stroke, Ui, vec2};

use crate::backup_view::{BackupAction, BackupCard, DriveAccount};
use crate::badge::{self, Hue};
use crate::card as deck_card;
use crate::confirm::{Dialog, show_dialog, show_dialog_labeled};
use crate::icons::{
    ICON_ARCHIVE_RESTORE, ICON_CIRCLE_CHECK, ICON_CLOUD, ICON_CLOUD_UPLOAD, ICON_FOLDER,
    ICON_FOLDER_OPEN, ICON_FOLDER_PLUS, ICON_LIST_CHECKS, ICON_LOG_IN, ICON_PENCIL,
    ICON_REFRESH_CW, ICON_SETTINGS, ICON_TRASH_2, ICON_TRIANGLE_ALERT, ICON_X,
};
use crate::theme::{self, Palette};
use crate::widgets::{DraftButton, DraftKind, Spin, card, icon_text, setting_row, toggle};
use deck_core::backup::Destination;

/// The confirmation lists at most this many skipped files.
pub const PLAN_LIST_MAX: usize = 8;

/// Where project backups are stored and what to mind (the page and the backup dialog).
pub fn note(destination: Destination) -> &'static str {
    match destination {
        Destination::Drive => {
            "Stored in OmpDeck's private Google Drive app folder and counted toward your Drive \
             storage. A project's .omp folder may contain secrets (API tokens in config.yml, \
             mcp.json, secrets.yml)."
        }
        Destination::Server => {
            "Stored in the folder you chose on your server, readable by whoever can read that \
             folder. A project's .omp folder may contain secrets (API tokens in config.yml, \
             mcp.json, secrets.yml)."
        }
    }
}

// ------------------------------------------------------------------ shared cells

/// What measuring a project's `.omp` found.
#[derive(Clone, Debug, PartialEq)]
pub enum OmpCell {
    Loading,
    Missing,
    /// The folder is `$HOME`: its `.omp` is omp's global directory, not a project one.
    Global,
    /// The project's `.omp` is a symlink: never followed or backed up.
    Symlink,
    Present(String),
    Failed(String),
}

/// What measuring a project's sessions found.
#[derive(Clone, Debug, PartialEq)]
pub enum SessionsCell {
    Loading,
    /// `0` sessions = nothing to back up.
    Ready {
        count: u64,
        /// Sessions not opted out (`count` minus the exclusions).
        included: u64,
        text: String,
    },
    Failed(String),
}

/// What measuring a project's omp memory bank found.
#[derive(Clone, Debug, PartialEq)]
pub enum MemoryCell {
    Loading,
    Missing,
    /// `text` is "size · N files"; `dir` is the bank folder (tooltip).
    Present {
        text: String,
        dir: String,
    },
    Failed(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Cells {
    pub omp: OmpCell,
    pub sessions: SessionsCell,
    pub memory: MemoryCell,
}

impl Cells {
    pub fn omp_usable(&self) -> bool {
        matches!(self.omp, OmpCell::Present(_))
    }

    /// At least one session is left to back up.
    pub fn sessions_usable(&self) -> bool {
        matches!(self.sessions, SessionsCell::Ready { included, .. } if included > 0)
    }

    /// The folder has sessions to choose from.
    pub fn sessions_choosable(&self) -> bool {
        matches!(self.sessions, SessionsCell::Ready { count, .. } if count > 0)
    }

    pub fn memory_usable(&self) -> bool {
        matches!(self.memory, MemoryCell::Present { .. })
    }

    pub fn omp_text(&self) -> (String, Option<&'static str>) {
        match &self.omp {
            OmpCell::Loading => ("measuring…".into(), None),
            OmpCell::Missing => (
                "no .omp folder".into(),
                Some("This folder has no .omp directory"),
            ),
            OmpCell::Global => (
                "global config".into(),
                Some(
                    "This is your home folder: its .omp is omp's global directory, not a project's",
                ),
            ),
            OmpCell::Present(t) => (t.clone(), None),
            OmpCell::Failed(e) => (
                format!("unreadable: {e}"),
                Some("The size could not be read"),
            ),
            OmpCell::Symlink => (
                "symlink".into(),
                Some(
                    "This project's .omp is a symlink; OmpDeck does not follow or back up symlinks",
                ),
            ),
        }
    }

    pub fn sessions_text(&self) -> (String, Option<&'static str>) {
        match &self.sessions {
            SessionsCell::Loading => ("measuring…".into(), None),
            SessionsCell::Ready { count: 0, .. } => (
                "no sessions".into(),
                Some("omp has no sessions for this folder"),
            ),
            SessionsCell::Ready {
                included: 0, text, ..
            } => (
                text.clone(),
                Some("Every session is opted out; use Choose… to include some"),
            ),
            SessionsCell::Ready { text, .. } => (text.clone(), None),
            SessionsCell::Failed(e) => (
                format!("unreadable: {e}"),
                Some("The sessions could not be read"),
            ),
        }
    }

    pub fn memory_text(&self) -> (String, Option<&str>) {
        match &self.memory {
            MemoryCell::Loading => ("measuring…".into(), None),
            MemoryCell::Missing => (
                "no memory".into(),
                Some("No omp memory for this folder yet"),
            ),
            MemoryCell::Present { text, dir } => (text.clone(), Some(dir.as_str())),
            MemoryCell::Failed(e) => (
                format!("unreadable: {e}"),
                Some("The size could not be read"),
            ),
        }
    }
}

/// A running job's label and fraction.
#[derive(Clone, Debug, PartialEq)]
pub struct ProgView {
    pub label: String,
    pub fraction: Option<f32>,
}

fn weak_note(ui: &mut Ui, text: &str) {
    let pal = Palette::of_ui(ui);
    ui.add(
        egui::Label::new(RichText::new(text).small().color(pal.weak))
            .wrap_mode(egui::TextWrapMode::Wrap),
    );
}

fn button(
    ui: &mut Ui,
    enabled: bool,
    kind: DraftKind,
    icon: crate::icons::Icon,
    label: &str,
) -> egui::Response {
    ui.add_enabled(
        enabled,
        DraftButton::new(label)
            .kind(kind)
            .icon(icon)
            .enabled(enabled),
    )
}

fn progress(ui: &mut Ui, p: &ProgView) {
    let pal = Palette::of_ui(ui);
    ui.horizontal(|ui| {
        ui.add(Spin::new(16.0, pal.accent_b));
        ui.label(RichText::new(&p.label).color(pal.weak));
    });
    if let Some(f) = p.fraction {
        ui.add(
            egui::ProgressBar::new(f.clamp(0.0, 1.0))
                .desired_height(6.0)
                .desired_width(ui.available_width()),
        );
    }
}

// ------------------------------------------------------------------ the page

/// The last backup of a row.
#[derive(Clone, Debug, PartialEq)]
pub enum LastView {
    Never,
    /// "2h ago", tooltip with the exact time and host.
    At {
        text: String,
        tip: String,
        /// ".omp entries left out of the last backup" ("<path>: <reason>").
        skipped: Vec<String>,
    },
    Failed(String),
}

pub struct RowView {
    pub display: String,
    pub full: String,
    pub omp_on: bool,
    pub sessions_on: bool,
    pub memory_on: bool,
    pub cells: Cells,
    pub last: LastView,
    /// This row's job is running.
    pub busy: Option<ProgView>,
}

pub struct SyncPage<'a> {
    pub account: &'a BackupCard,
    pub rows: &'a [RowView],
    pub interval: SyncInterval,
    /// A project job (any row, a restore) is running: starting another is disabled.
    pub lane_busy: bool,
    /// The native dialog is open.
    pub picking: bool,
}

#[derive(Debug, PartialEq)]
pub enum SyncAction {
    /// The page was drawn this frame (the app measures sizes when it newly appears).
    Visible,
    /// The destination strip (sign-in, or opening Settings → Backup).
    Backup(BackupAction),
    Add,
    Change(usize),
    Remove(usize),
    SetOmp(usize, bool),
    SetSessions(usize, bool),
    SetMemory(usize, bool),
    BackUp(usize),
    SetInterval(SyncInterval),
    OpenRestore,
    ChooseSessions(usize),
    OpenManager,
}

/// The active destination: the Google account (with sign-in) or the saved server.
fn account_strip(ui: &mut Ui, account: &BackupCard, actions: &mut Vec<SyncAction>) {
    let pal = Palette::of_ui(ui);
    let settings = |ui: &mut Ui, actions: &mut Vec<SyncAction>, primary: bool| {
        let kind = if primary {
            DraftKind::Primary
        } else {
            DraftKind::Secondary
        };
        if button(ui, true, kind, ICON_SETTINGS, "Backup settings…").clicked() {
            actions.push(SyncAction::Backup(BackupAction::OpenBackupSettings));
        }
    };
    if account.destination == Destination::Server {
        match &account.server {
            Some(s) => setting_row(
                ui,
                &s.label,
                &format!(
                    "Project backups go to the folder {} on this server",
                    s.folder
                ),
                |ui| settings(ui, actions, false),
            ),
            None => setting_row(
                ui,
                "No backup server yet",
                "Set up your FTP, FTPS or SFTP server in Settings → Backup",
                |ui| settings(ui, actions, true),
            ),
        }
        return;
    }
    match &account.drive {
        DriveAccount::Unavailable => setting_row(
            ui,
            "Google Drive is not available in this build",
            "Back up to your own FTP or SFTP server instead (Settings → Backup)",
            |ui| settings(ui, actions, true),
        ),
        DriveAccount::SignedOut => setting_row(
            ui,
            "Sign in to back up projects",
            "Uses the same Google account as the config backup",
            |ui| {
                if button(
                    ui,
                    true,
                    DraftKind::Primary,
                    ICON_LOG_IN,
                    "Sign in with Google",
                )
                .clicked()
                {
                    actions.push(SyncAction::Backup(BackupAction::SignIn));
                }
            },
        ),
        DriveAccount::Waiting => setting_row(
            ui,
            "Waiting for the browser…",
            "Finish signing in on the Google page that just opened.",
            |ui| {
                if button(ui, true, DraftKind::Secondary, ICON_X, "Cancel").clicked() {
                    actions.push(SyncAction::Backup(BackupAction::CancelSignIn));
                }
                ui.add(Spin::new(18.0, pal.accent_b));
            },
        ),
        DriveAccount::SignedIn { email } => {
            let who = email
                .as_deref()
                .map_or_else(|| "Signed in".to_owned(), |e| format!("Signed in as {e}"));
            setting_row(
                ui,
                &who,
                "Project backups live in OmpDeck's private app folder on your Drive",
                |_| {},
            );
        }
    }
}

/// The Sync page body (inside the settings scroll area).
pub fn page(ui: &mut Ui, page: &SyncPage<'_>) -> Vec<SyncAction> {
    let pal = Palette::of_ui(ui);
    let mut actions = vec![SyncAction::Visible];
    let place = page.account.place.as_str();
    ui.label(theme::strong("Sync").size(22.0).color(pal.text_strong));
    ui.label(
        RichText::new(format!(
            "Back up a project's .omp folder, its omp sessions and omp's project memory to {place}"
        ))
        .color(pal.weak),
    );
    ui.add_space(16.0);

    let linked = page.account.linked();
    let title = match page.account.destination {
        Destination::Drive => "Google account",
        Destination::Server => "Backup server",
    };
    card(ui, title, |ui| {
        account_strip(ui, page.account, &mut actions);
    });

    let idle = linked && !page.lane_busy;
    let why_not = if linked {
        "Another backup or restore is running"
    } else {
        page.account.unlinked_reason()
    };
    card(ui, "Projects", |ui| {
        if page.rows.is_empty() {
            ui.add_space(4.0);
            ui.label(
                RichText::new("No project folders yet. Add one to back it up.").color(pal.weak),
            );
            ui.add_space(8.0);
        }
        for (i, row) in page.rows.iter().enumerate() {
            project_row(ui, i, row, idle, why_not, &mut actions);
            ui.add_space(8.0);
        }
        ui.horizontal(|ui| {
            let label = if page.picking {
                "Waiting…"
            } else {
                "Add folder…"
            };
            if button(
                ui,
                !page.picking,
                DraftKind::Secondary,
                ICON_FOLDER_PLUS,
                label,
            )
            .clicked()
            {
                actions.push(SyncAction::Add);
            }
        });
    });

    card(ui, "Automatic backup", |ui| {
        setting_row(
            ui,
            "Back up listed projects automatically",
            "Only projects whose files changed since their last backup are uploaded",
            |ui| {
                egui::ComboBox::from_id_salt("sync-interval")
                    .selected_text(page.interval.label())
                    .show_ui(ui, |ui| {
                        for v in SyncInterval::ALL {
                            if ui.selectable_label(page.interval == v, v.label()).clicked()
                                && page.interval != v
                            {
                                actions.push(SyncAction::SetInterval(v));
                            }
                        }
                    });
            },
        );
    });

    card(ui, "Restore", |ui| {
        setting_row(
            ui,
            &format!("Restore a project from {place}"),
            "Pick a backup, a folder on this computer and what to bring back",
            |ui| {
                let resp = button(
                    ui,
                    idle,
                    DraftKind::Primary,
                    ICON_ARCHIVE_RESTORE,
                    "Restore…",
                );
                if resp.clicked() {
                    actions.push(SyncAction::OpenRestore);
                }
                resp.on_disabled_hover_text(why_not);
                let resp = button(
                    ui,
                    idle,
                    DraftKind::Secondary,
                    ICON_LIST_CHECKS,
                    "Manage project backups…",
                );
                if resp.clicked() {
                    actions.push(SyncAction::OpenManager);
                }
                resp.on_disabled_hover_text(why_not);
            },
        );
        weak_note(ui, note(page.account.destination));
    });
    actions
}

fn project_row(
    ui: &mut Ui,
    i: usize,
    row: &RowView,
    idle: bool,
    why_not: &str,
    actions: &mut Vec<SyncAction>,
) {
    let pal = Palette::of_ui(ui);
    Frame::NONE
        .fill(
            pal.surface
                .gamma_multiply(if theme::flat() { 0.6 } else { 0.9 }),
        )
        .stroke(Stroke::new(1.0, pal.stroke))
        .corner_radius(theme::rad(6, 12))
        .inner_margin(Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            egui::Sides::new().shrink_left().show(
                ui,
                |ui| {
                    ui.add(icon_label(ICON_FOLDER, pal.glyph));
                    ui.add(
                        egui::Label::new(RichText::new(&row.display).color(pal.text_strong))
                            .truncate(),
                    )
                    .on_hover_text(&row.full);
                },
                |ui| {
                    let rm = ui.add_enabled(
                        row.busy.is_none(),
                        Button::new(icon_text(ICON_TRASH_2, 16.0, pal.danger))
                            .min_size(vec2(0.0, theme::dens(28.0, 30.0))),
                    );
                    if rm
                        .on_hover_text("Remove from Sync (its backups stay)")
                        .clicked()
                    {
                        actions.push(SyncAction::Remove(i));
                    }
                    match &row.busy {
                        Some(p) => {
                            ui.label(RichText::new(&p.label).small().color(pal.weak));
                            ui.add(Spin::new(16.0, pal.accent_b));
                        }
                        None => {
                            let any = (row.omp_on && row.cells.omp_usable())
                                || (row.sessions_on && row.cells.sessions_usable())
                                || (row.memory_on && row.cells.memory_usable());
                            let resp = button(
                                ui,
                                idle && any,
                                DraftKind::Primary,
                                ICON_CLOUD_UPLOAD,
                                "Back up now",
                            );
                            if resp.clicked() {
                                actions.push(SyncAction::BackUp(i));
                            }
                            resp.on_disabled_hover_text(if idle {
                                "Turn on .omp, Sessions or Memory first"
                            } else {
                                why_not
                            });
                        }
                    }
                    if button(
                        ui,
                        row.busy.is_none(),
                        DraftKind::Secondary,
                        ICON_PENCIL,
                        "Change…",
                    )
                    .clicked()
                    {
                        actions.push(SyncAction::Change(i));
                    }
                },
            );
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let (omp_text, omp_why) = row.cells.omp_text();
                part_switch(
                    ui,
                    ".omp folder",
                    row.omp_on,
                    row.cells.omp_usable(),
                    &omp_text,
                    omp_why,
                    |on| {
                        actions.push(SyncAction::SetOmp(i, on));
                    },
                );
                let (s_text, s_why) = row.cells.sessions_text();
                let sessions_choose = row.cells.sessions_choosable() && row.busy.is_none();
                let mut choose = false;
                let flipped = part_cell(
                    ui,
                    "Sessions",
                    row.sessions_on,
                    row.cells.sessions_usable(),
                    &s_text,
                    s_why,
                    Some(CHOOSE_W),
                    |ui| {
                        choose = ui
                            .add_enabled(
                                sessions_choose,
                                DraftButton::new("Choose…")
                                    .enabled(sessions_choose)
                                    .min_width(CHOOSE_W),
                            )
                            .on_hover_text(
                                "Pick which sessions are backed up (new ones are included)",
                            )
                            .clicked();
                    },
                );
                if let Some(on) = flipped {
                    actions.push(SyncAction::SetSessions(i, on));
                }
                if choose {
                    actions.push(SyncAction::ChooseSessions(i));
                }
                let (m_text, m_why) = row.cells.memory_text();
                part_switch(
                    ui,
                    "Memory",
                    row.memory_on,
                    row.cells.memory_usable(),
                    &m_text,
                    m_why,
                    |on| {
                        actions.push(SyncAction::SetMemory(i, on));
                    },
                );
            });
            ui.add_space(2.0);
            match &row.last {
                LastView::Never => {
                    deck_card::kv(ui, 84.0, "Last backup", |ui| {
                        ui.label(RichText::new("never").small().color(pal.weak));
                    });
                }
                LastView::At { text, tip, skipped } => {
                    let mut hover = tip.clone();
                    if !skipped.is_empty() {
                        hover += &format!("\nSkipped:\n{}", skipped.join("\n"));
                    }
                    deck_card::kv(ui, 84.0, "Last backup", |ui| {
                        let hue = if skipped.is_empty() {
                            Hue::Green
                        } else {
                            Hue::Amber
                        };
                        badge::show(ui, None, text, hue, 10.5).on_hover_text(hover);
                        if !skipped.is_empty() {
                            badge::show(
                                ui,
                                None,
                                &format!(
                                    "{} file{} skipped",
                                    skipped.len(),
                                    if skipped.len() == 1 { "" } else { "s" }
                                ),
                                Hue::Amber,
                                10.5,
                            );
                        }
                    });
                }
                LastView::Failed(e) => {
                    ui.horizontal(|ui| {
                        ui.label(icon_text(ICON_TRIANGLE_ALERT, 14.0, pal.danger));
                        ui.add(
                            egui::Label::new(
                                RichText::new(format!("Last backup failed: {e}"))
                                    .small()
                                    .color(pal.danger),
                            )
                            .truncate(),
                        )
                        .on_hover_text(e);
                    });
                }
            }
            if let Some(f) = row.busy.as_ref().and_then(|p| p.fraction) {
                ui.add_space(4.0);
                ui.add(
                    egui::ProgressBar::new(f.clamp(0.0, 1.0))
                        .desired_height(5.0)
                        .desired_width(ui.available_width()),
                );
            }
        });
}

fn icon_label(icon: crate::icons::Icon, color: egui::Color32) -> egui::Label {
    egui::Label::new(icon_text(icon, 16.0, color))
}

/// `[switch] label  size`; the switch keeps showing the stored state but is disabled when `usable`
/// is false (nothing to back up), with `why` as its tooltip.
fn part_switch(
    ui: &mut Ui,
    label: &str,
    on: bool,
    usable: bool,
    size: &str,
    why: Option<&str>,
    mut changed: impl FnMut(bool),
) {
    if let Some(v) = part_cell(ui, label, on, usable, size, why, None, |_| {}) {
        changed(v);
    }
}

/// Width reserved for (and minimum width of) the "Choose…" button in a part cell.
const CHOOSE_W: f32 = 104.0;

/// A part cell (`[switch] label size` plus an optional trailing widget of known width) that is
/// never split: when it does not fit on the current line of a wrapped row, the whole cell moves
/// to the next line; its labels never wrap internally.
#[allow(clippy::too_many_arguments)]
fn part_cell(
    ui: &mut Ui,
    label: &str,
    on: bool,
    usable: bool,
    size: &str,
    why: Option<&str>,
    trailing_width: Option<f32>,
    trailing: impl FnOnce(&mut Ui),
) -> Option<bool> {
    let pal = Palette::of_ui(ui);
    let gap = ui.spacing().item_spacing.x;
    let layout = |ui: &Ui, text: RichText| {
        egui::WidgetText::from(text).into_galley(
            ui,
            Some(egui::TextWrapMode::Extend),
            f32::INFINITY,
            egui::TextStyle::Body,
        )
    };
    let label_galley = layout(ui, RichText::new(label).color(pal.text));
    let size_galley = layout(ui, RichText::new(size).small().color(pal.weak));
    let mut width = crate::widgets::toggle_size(ui).x
        + gap
        + label_galley.size().x
        + gap
        + size_galley.size().x;
    if let Some(w) = trailing_width {
        width += gap + w;
    }
    let at_start = ui.cursor().min.x <= ui.max_rect().min.x + 0.5;
    if !at_start {
        if width + 14.0 + gap > ui.available_size_before_wrap().x {
            ui.end_row();
        } else {
            ui.add_space(14.0);
        }
    }
    let mut shown = on;
    let resp = ui.add_enabled_ui(usable, |ui| toggle(ui, &mut shown)).inner;
    let flipped = resp.changed().then_some(shown);
    ui.add(egui::Label::new(label_galley).wrap_mode(egui::TextWrapMode::Extend));
    let sz = ui.add(egui::Label::new(size_galley).wrap_mode(egui::TextWrapMode::Extend));
    if let Some(why) = why {
        resp.on_disabled_hover_text(why);
        sz.on_hover_text(why);
    }
    trailing(ui);
    flipped
}

// ------------------------------------------------------------------ typed-path prompt

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathPurpose {
    Add,
    Change(usize),
}

pub struct PathPrompt {
    pub purpose: PathPurpose,
    pub text: String,
    pub error: Option<String>,
    pub checking: bool,
    focus_first: bool,
}

impl PathPrompt {
    pub fn new(purpose: PathPurpose) -> PathPrompt {
        PathPrompt {
            purpose,
            text: String::new(),
            error: None,
            checking: false,
            focus_first: true,
        }
    }
}

pub enum PathAnswer {
    Open,
    Cancel,
    Confirm(String),
}

/// Folder prompt for machines without kdialog / zenity.
pub fn path_dialog(ctx: &Context, p: &mut PathPrompt) -> PathAnswer {
    let pal = Palette::of_ctx(ctx);
    let title = match p.purpose {
        PathPurpose::Add => "Add project folder",
        PathPurpose::Change(_) => "Change project folder",
    };
    let ok = !p.text.trim().is_empty() && !p.checking;
    let answer = show_dialog(
        ctx,
        &Dialog {
            id: "sync-path",
            title,
            width: 460.0,
            confirm_label: match p.purpose {
                PathPurpose::Add => "Add",
                PathPurpose::Change(_) => "Change",
            },
            confirm_enabled: ok,
            danger: false,
            enter_confirms: true,
            icon: Some(match p.purpose {
                PathPurpose::Add => ICON_FOLDER_PLUS,
                PathPurpose::Change(_) => ICON_PENCIL,
            }),
            subtitle: Some("No folder picker found: type the path"),
            ..Default::default()
        },
        |ui| {
            ui.add(
                egui::Label::new(
                    RichText::new("Type the project folder (absolute, or starting with ~/).")
                        .color(pal.weak),
                )
                .wrap_mode(egui::TextWrapMode::Wrap),
            );
            ui.add_space(10.0);
            let resp = deck_card::kv(ui, 70.0, "Folder", |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut p.text)
                        .id(Id::unique("omp-deck-sync-path"))
                        .hint_text("~/projects/app")
                        .font(egui::TextStyle::Monospace)
                        .desired_width(ui.available_width())
                        .margin(Margin::symmetric(10, 8)),
                )
            });
            if p.focus_first {
                resp.request_focus();
                p.focus_first = false;
            }
            if resp.changed() {
                p.error = None;
            }
            if p.checking {
                ui.add_space(6.0);
                ui.label(RichText::new("Checking folder…").small().color(pal.weak));
            } else if let Some(e) = &p.error {
                ui.add_space(6.0);
                ui.label(RichText::new(e).small().color(pal.danger));
            }
        },
    );
    match answer {
        Some(true) => PathAnswer::Confirm(p.text.clone()),
        Some(false) => PathAnswer::Cancel,
        None => PathAnswer::Open,
    }
}

// ------------------------------------------------------------------ sidebar backup dialog

pub struct BackupDialog {
    pub path: std::path::PathBuf,
    pub display: String,
    pub omp: bool,
    pub sessions: bool,
    pub memory: bool,
    pub keep: bool,
    /// Sessions this backup leaves out; local to the dialog (seeded from the folder's Sync row).
    pub excluded_ids: std::collections::BTreeSet<String>,
    /// How many of the folder's sessions `excluded_ids` leaves out (derived each frame).
    pub excluded: usize,
}

pub enum BackupAnswer {
    Open,
    Cancel,
    Run,
    /// Open the session chooser for this backup (the dialog stays open).
    ChooseSessions,
}

/// "Back up to {place}": the parts with their sizes, "Keep this folder in Sync", Back up now.
pub fn backup_dialog(
    ctx: &Context,
    d: &mut BackupDialog,
    cells: &Cells,
    busy: bool,
    account: &BackupCard,
) -> BackupAnswer {
    let pal = Palette::of_ctx(ctx);
    let mut choose = false;
    let any = (d.omp && cells.omp_usable())
        || (d.sessions && cells.sessions_usable())
        || (d.memory && cells.memory_usable());
    let answer = show_dialog(
        ctx,
        &Dialog {
            id: "sync-backup",
            title: &format!("Back up to {}", account.place),
            width: 480.0,
            confirm_label: "Back up now",
            confirm_enabled: any && !busy,
            danger: false,
            enter_confirms: false,
            icon: Some(ICON_CLOUD_UPLOAD),
            subtitle: Some(match account.destination {
                Destination::Drive => "Project folder to OmpDeck's private Drive folder",
                Destination::Server => "Project folder to the backup folder on your server",
            }),
            ..Default::default()
        },
        |ui| {
            deck_card::kv(ui, 84.0, "Folder", |ui| {
                ui.add(
                    egui::Label::new(RichText::new(&d.display).color(pal.text_strong)).truncate(),
                );
            });
            ui.add_space(8.0);
            deck_card::section(ui, "WHAT TO BACK UP");
            ui.horizontal_wrapped(|ui| {
                let (t, why) = cells.omp_text();
                part_switch(
                    ui,
                    ".omp folder",
                    d.omp,
                    cells.omp_usable(),
                    &t,
                    why,
                    |on| d.omp = on,
                );
            });
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                let (t, why) = cells.sessions_text();
                let flipped = part_cell(
                    ui,
                    "Sessions",
                    d.sessions,
                    cells.sessions_usable(),
                    &t,
                    why,
                    Some(CHOOSE_W),
                    |ui| {
                        if ui
                            .add_enabled(
                                cells.sessions_choosable() && !busy,
                                DraftButton::new("Choose…")
                                    .enabled(cells.sessions_choosable() && !busy)
                                    .min_width(CHOOSE_W),
                            )
                            .on_hover_text(
                                "Pick which sessions are backed up (new ones are included)",
                            )
                            .clicked()
                        {
                            choose = true;
                        }
                    },
                );
                if let Some(on) = flipped {
                    d.sessions = on;
                }
            });
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                let (t, why) = cells.memory_text();
                part_switch(
                    ui,
                    "Memory",
                    d.memory,
                    cells.memory_usable(),
                    &t,
                    why,
                    |on| d.memory = on,
                );
            });
            if d.excluded > 0 {
                ui.add_space(4.0);
                deck_card::kv(ui, 84.0, "Left out", |ui| {
                    badge::show(
                        ui,
                        None,
                        &format!(
                            "{} session{}",
                            d.excluded,
                            if d.excluded == 1 { "" } else { "s" }
                        ),
                        Hue::Amber,
                        10.5,
                    );
                });
            }
            ui.add_space(10.0);
            ui.checkbox(&mut d.keep, "Keep this folder in Sync")
                .on_hover_text("Adds the folder to the Sync page so it is backed up automatically");
            ui.add_space(6.0);
            weak_note(ui, note(account.destination));
            if busy {
                ui.add_space(6.0);
                weak_note(
                    ui,
                    "Another project backup or restore is running; wait for it to finish.",
                );
            }
        },
    );
    if choose && answer.is_none() {
        return BackupAnswer::ChooseSessions;
    }
    match answer {
        Some(true) => BackupAnswer::Run,
        Some(false) => BackupAnswer::Cancel,
        None => BackupAnswer::Open,
    }
}

// ------------------------------------------------------------------ restore dialog

/// One uploaded version of a project.
pub struct VersionRow {
    /// Index into the app's backup list.
    pub backup: usize,
    pub when: String,
    /// ".omp 24 KiB · 3 sessions 1.2 MB".
    pub summary: String,
    /// The uploaded file's size.
    pub bytes: u64,
    pub has_omp: bool,
    pub has_sessions: bool,
    pub has_memory: bool,
}

/// A project at the backup destination: every version of one (host, path).
pub struct CloudProject {
    pub name: String,
    pub path: String,
    pub host: String,
    pub this_pc: bool,
    /// Newest first.
    pub versions: Vec<VersionRow>,
}

pub enum ListState {
    Loading,
    Failed(String),
    Ready(Vec<CloudProject>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetStatus {
    Unknown,
    Exists,
    Missing,
}

/// What the confirmation step shows.
pub struct PlanView {
    pub target: String,
    pub create_target: bool,
    pub omp_exists: bool,
    pub omp_overwritten_total: usize,
    /// The first few overwritten paths.
    pub omp_overwritten: Vec<String>,
    pub omp_added: usize,
    /// ".omp files that will NOT be written" ("<path>: <reason>").
    pub omp_skipped: Vec<String>,
    /// The target already has omp memory files.
    pub memory_exists: bool,
    /// Names of the memory files that will be overwritten.
    pub memory_overwritten: Vec<String>,
    pub memory_added: usize,
    /// Memory files that will NOT be written ("<name>: <reason>").
    pub memory_skipped: Vec<String>,
    /// Sessions that cannot be restored: (id, "<title>: <reason>").
    pub session_problems: Vec<(String, String)>,
    /// How many sessions the backup holds (`None` = the backup has none).
    pub sessions: Option<usize>,
    /// Backed-up sessions the user left out of this restore (ids of the plan's sessions).
    pub excluded: std::collections::BTreeSet<String>,
    /// Backed-up sessions whose id already exists in the sessions root, with the user's choice.
    pub conflicts: Vec<ConflictRow>,
    pub safety: String,
}

/// One backed-up session that already exists locally.
pub struct ConflictRow {
    pub id: String,
    pub title: String,
    pub backup_unix: i64,
    /// The newest local copy's mtime.
    pub local_unix: i64,
    /// The local copy's folder, `~`-abbreviated; `None` when it is the restore target.
    pub local_dir: Option<String>,
    pub running: bool,
    /// Every local copy's file (to stop the sessions that run them).
    pub paths: Vec<std::path::PathBuf>,
    pub choice: ConflictChoice,
}

impl PlanView {
    pub fn danger(&self) -> bool {
        self.omp_danger() || self.memory_danger() || self.sessions_overwritten() > 0
    }

    /// Something would be written: Restore is offered.
    pub fn any_work(&self) -> bool {
        self.sessions.is_none()
            || self.included() > 0
            || self.omp_overwritten_total + self.omp_added > 0
            || !self.memory_overwritten.is_empty()
            || self.memory_added > 0
    }

    /// Sessions of the backup that are restored (not left out).
    pub fn included(&self) -> usize {
        self.sessions
            .unwrap_or(0)
            .saturating_sub(self.excluded.len())
    }

    /// The conflicts of the sessions that are restored.
    pub fn included_conflicts(&self) -> impl Iterator<Item = &ConflictRow> {
        self.conflicts
            .iter()
            .filter(|c| !self.excluded.contains(&c.id))
    }

    pub fn sessions_overwritten(&self) -> usize {
        self.included_conflicts()
            .filter(|c| c.choice == ConflictChoice::Overwrite)
            .count()
    }

    pub fn omp_danger(&self) -> bool {
        self.omp_exists && self.omp_overwritten_total > 0
    }

    pub fn memory_danger(&self) -> bool {
        self.memory_exists && !self.memory_overwritten.is_empty()
    }

    /// Sets the choice of the conflict of session `id` (`None` = every conflict of a session that
    /// is restored, the "All" pills).
    #[cfg(feature = "gpui-host")]
    pub fn set_choice(&mut self, id: Option<&str>, choice: ConflictChoice) {
        let excluded = &self.excluded;
        for row in &mut self.conflicts {
            if id.is_none_or(|id| row.id == id) && !excluded.contains(&row.id) {
                row.choice = choice;
            }
        }
    }
}

pub struct ReportView {
    pub summary: String,
    pub failures: Vec<(String, String)>,
    /// ".omp files that were not written" ("<path>: <reason>").
    pub notes: Vec<String>,
    /// Memory files that were not written ("<name>: <reason>").
    pub memory_notes: Vec<String>,
    /// Why memory was not restored at all (the other parts were).
    pub memory_error: Option<String>,
}

pub enum Step {
    Pick,
    /// Downloading and checking.
    Preparing,
    Confirm(PlanView),
    Applying,
    Report(ReportView),
}

pub struct RestoreDialog {
    pub step: Step,
    pub list: ListState,
    /// (project, version) within `list`.
    pub sel: Option<(usize, usize)>,
    pub target: String,
    /// Restoring from the sidebar: the target folder is the project's and cannot change.
    pub target_fixed: bool,
    pub target_status: TargetStatus,
    pub omp: bool,
    pub sessions: bool,
    pub memory: bool,
    /// omp was found (sessions are restored through it).
    pub omp_available: bool,
    pub picker: bool,
    pub picking: bool,
    /// The user pressed Cancel during the apply step.
    pub cancelling: bool,
    /// Why the last prepare failed (shown in the dialog before any confirmation).
    pub error: Option<String>,
    focus_target: bool,
}

impl RestoreDialog {
    pub fn new(
        target_fixed: bool,
        target: String,
        omp_available: bool,
        picker: bool,
    ) -> RestoreDialog {
        RestoreDialog {
            step: Step::Pick,
            list: ListState::Loading,
            sel: None,
            target,
            target_fixed,
            target_status: TargetStatus::Unknown,
            omp: false,
            sessions: false,
            memory: false,
            omp_available,
            picker,
            picking: false,
            cancelling: false,
            error: None,
            focus_target: true,
        }
    }

    pub fn version(&self) -> Option<&VersionRow> {
        let ListState::Ready(projects) = &self.list else {
            return None;
        };
        let (p, v) = self.sel?;
        projects.get(p)?.versions.get(v)
    }

    pub fn can_continue(&self, lane_busy: bool) -> bool {
        !lane_busy
            && self.version().is_some()
            && (self.omp || self.sessions || self.memory)
            && !self.target.trim().is_empty()
    }
}

#[derive(Debug, PartialEq)]
pub enum RestoreAction {
    Cancel,
    Retry,
    Browse,
    /// The target text was edited.
    TargetEdited,
    Select(usize, usize),
    /// Delete the version (project, version) from the destination (asks first).
    Delete(usize, usize),
    Continue,
    /// Open the chooser of the sessions this restore brings back (confirm step).
    ChooseSessions,
    Confirm,
    Close,
}

/// The restore dialog; `progress` is the running prepare/apply job, `lane_busy` another project job.
pub fn restore_dialog(
    ctx: &Context,
    d: &mut RestoreDialog,
    progress: Option<&ProgView>,
    lane_busy: bool,
    place: &str,
) -> Option<RestoreAction> {
    let pal = Palette::of_ctx(ctx);
    let mut act = None;
    let (label, enabled, danger) = match &d.step {
        Step::Pick => ("Continue", d.can_continue(lane_busy), false),
        Step::Preparing => ("Continue", false, false),
        Step::Confirm(p) => ("Restore", p.any_work(), p.danger()),
        Step::Applying => ("Restore", false, false),
        Step::Report(_) => ("Close", true, false),
    };
    let answer = show_dialog(
        ctx,
        &Dialog {
            id: "sync-restore",
            title: &format!("Restore a project from {place}"),
            width: 560.0,
            confirm_label: label,
            confirm_enabled: enabled,
            danger,
            enter_confirms: false,
            ctrl_enter_confirms: false,
            icon: match &d.step {
                Step::Confirm(p) if p.danger() => None,
                Step::Report(r) if report_has_problems(r) => Some(ICON_TRIANGLE_ALERT),
                Step::Report(_) => Some(ICON_CIRCLE_CHECK),
                _ => Some(ICON_ARCHIVE_RESTORE),
            },
            subtitle: Some(match &d.step {
                Step::Pick => "Pick a backup, a folder and what to bring back",
                Step::Preparing => "Downloading and checking the backup",
                Step::Confirm(p) if p.danger() => "Existing files will be overwritten",
                Step::Confirm(_) => "Review before anything is written",
                Step::Applying => "Writing files to the target folder",
                Step::Report(r) if report_has_problems(r) => "Restored with problems",
                Step::Report(_) => "Restore finished",
            }),
            tone: match &d.step {
                Step::Report(r) if report_has_problems(r) => Some(pal.warn),
                _ => None,
            },
            esc_hint: None,
        },
        |ui| {
            if let Step::Confirm(plan) = &mut d.step {
                confirm_body(ui, plan, &mut act);
                return;
            }
            match &d.step {
                Step::Pick => pick_body(ui, d, lane_busy, place, &mut act),
                Step::Preparing => {
                    progress_or_wait(ui, progress, "Downloading and checking the backup…");
                }
                Step::Confirm(_) => {}
                Step::Applying => {
                    progress_or_wait(
                        ui,
                        progress,
                        if d.cancelling {
                            "Stopping after the current item…"
                        } else {
                            "Restoring…"
                        },
                    );
                }
                Step::Report(r) => {
                    ui.label(RichText::new(&r.summary).color(pal.text));
                    if !r.failures.is_empty() {
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new("These sessions could not be restored:")
                                .color(pal.danger),
                        );
                        ScrollArea::vertical().max_height(160.0).show(ui, |ui| {
                            for (name, why) in &r.failures {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(format!("• {name}: {why}"))
                                            .small()
                                            .color(pal.text),
                                    )
                                    .wrap_mode(egui::TextWrapMode::Wrap),
                                );
                            }
                        });
                    }
                    if !r.notes.is_empty() {
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new("These .omp files were not written:").color(pal.warn),
                        );
                        ScrollArea::vertical().max_height(120.0).show(ui, |ui| {
                            for n in &r.notes {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(format!("• {n}")).small().color(pal.text),
                                    )
                                    .wrap_mode(egui::TextWrapMode::Wrap),
                                );
                            }
                        });
                    }
                    if let Some(e) = &r.memory_error {
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            ui.label(icon_text(ICON_TRIANGLE_ALERT, 16.0, pal.warn));
                            ui.add(
                                egui::Label::new(
                                    RichText::new(format!("Memory was not restored: {e}"))
                                        .color(pal.warn),
                                )
                                .wrap_mode(egui::TextWrapMode::Wrap),
                            );
                        });
                    }
                    if !r.memory_notes.is_empty() {
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new("These memory files were not written:").color(pal.warn),
                        );
                        for n in &r.memory_notes {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(format!("• {n}")).small().color(pal.text),
                                )
                                .wrap_mode(egui::TextWrapMode::Wrap),
                            );
                        }
                    }
                }
            }
        },
    );
    if act.is_some() {
        return act;
    }
    match (answer, &d.step) {
        (Some(true), Step::Pick) => Some(RestoreAction::Continue),
        (Some(true), Step::Confirm(_)) => Some(RestoreAction::Confirm),
        (Some(true), Step::Report(_)) | (Some(false), Step::Report(_)) => {
            Some(RestoreAction::Close)
        }
        (Some(false), _) => Some(RestoreAction::Cancel),
        _ => None,
    }
}

pub fn report_has_problems(r: &ReportView) -> bool {
    !r.failures.is_empty()
        || !r.notes.is_empty()
        || !r.memory_notes.is_empty()
        || r.memory_error.is_some()
}

fn progress_or_wait(ui: &mut Ui, p: Option<&ProgView>, fallback: &str) {
    match p {
        Some(p) => progress(ui, p),
        None => progress(
            ui,
            &ProgView {
                label: fallback.to_owned(),
                fraction: None,
            },
        ),
    }
}

fn pick_body(
    ui: &mut Ui,
    d: &mut RestoreDialog,
    lane_busy: bool,
    place: &str,
    act: &mut Option<RestoreAction>,
) {
    let pal = Palette::of_ui(ui);
    if let Some(e) = &d.error {
        ui.horizontal(|ui| {
            ui.label(icon_text(ICON_TRIANGLE_ALERT, 16.0, pal.danger));
            ui.add(
                egui::Label::new(RichText::new(e).small().color(pal.danger))
                    .wrap_mode(egui::TextWrapMode::Wrap),
            );
        });
        ui.add_space(6.0);
    }
    match &d.list {
        ListState::Loading => {
            ui.horizontal(|ui| {
                ui.add(Spin::new(18.0, pal.accent_b));
                ui.label(RichText::new("Loading project backups…").color(pal.weak));
            });
            return;
        }
        ListState::Failed(e) => {
            ui.add(
                egui::Label::new(RichText::new(e).color(pal.danger))
                    .wrap_mode(egui::TextWrapMode::Wrap),
            );
            ui.add_space(8.0);
            if button(ui, true, DraftKind::Secondary, ICON_REFRESH_CW, "Retry").clicked() {
                *act = Some(RestoreAction::Retry);
            }
            return;
        }
        ListState::Ready(p) if p.is_empty() => {
            let msg = if d.target_fixed {
                format!("No backups of this folder on {place} yet.")
            } else {
                format!("No project backups on {place} yet.")
            };
            ui.label(RichText::new(msg).color(pal.weak));
            return;
        }
        ListState::Ready(_) => {}
    }
    let ListState::Ready(projects) = &d.list else {
        return;
    };
    ui.label(RichText::new("Pick a project backup.").color(pal.weak));
    ui.add_space(6.0);
    ScrollArea::vertical().max_height(230.0).show(ui, |ui| {
        for (pi, p) in projects.iter().enumerate() {
            let open = d.sel.is_some_and(|(s, _)| s == pi);
            let host = if p.this_pc {
                "this PC".to_owned()
            } else {
                p.host.clone()
            };
            let newest = p.versions.first().map_or("", |v| v.when.as_str());
            let text = RichText::new(format!("{newest}    {host}    {}", p.name)).color(pal.text);
            let resp = ui.add(
                Button::selectable(open, text)
                    .truncate()
                    .min_size(vec2(ui.available_width(), 28.0)),
            );
            resp.clone()
                .on_hover_text(format!("{}\n{}", p.name, p.path));
            if resp.clicked() && !open {
                *act = Some(RestoreAction::Select(pi, 0));
            }
            if open {
                ui.indent(("sync-versions", pi), |ui| {
                    ui.add(
                        egui::Label::new(RichText::new(&p.path).small().color(pal.weak)).truncate(),
                    );
                    for (vi, v) in p.versions.iter().enumerate() {
                        let sel = d.sel == Some((pi, vi));
                        let text = RichText::new(format!("{}   {}", v.when, v.summary))
                            .small()
                            .color(pal.text);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            let del = ui
                                .add_enabled(
                                    !lane_busy,
                                    Button::new(icon_text(ICON_TRASH_2, 14.0, pal.danger))
                                        .min_size(vec2(26.0, 24.0)),
                                )
                                .on_hover_text(format!("Delete this backup from {place}"))
                                .on_disabled_hover_text("Another project job is running");
                            if del.clicked() {
                                *act = Some(RestoreAction::Delete(pi, vi));
                            }
                            if ui
                                .add(
                                    Button::selectable(sel, text)
                                        .truncate()
                                        .min_size(vec2(ui.available_width(), 24.0)),
                                )
                                .clicked()
                                && !sel
                            {
                                *act = Some(RestoreAction::Select(pi, vi));
                            }
                        });
                    }
                });
            }
        }
    });
    ui.add_space(8.0);
    if let Some(v) = d.version() {
        deck_card::section(ui, "SELECTED BACKUP");
        deck_card::kv(ui, 84.0, "Version", |ui| {
            ui.label(RichText::new(&v.when).color(pal.text_strong));
        });
        deck_card::kv(ui, 84.0, "Size", |ui| {
            badge::show(ui, None, &crate::app::human_size(v.bytes), Hue::Teal, 11.0);
        });
        deck_card::kv(ui, 84.0, "Contents", |ui| {
            ui.add(egui::Label::new(RichText::new(&v.summary).small().color(pal.weak)).truncate());
        });
        ui.add_space(8.0);
    }
    deck_card::section(ui, "RESTORE INTO");
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let browse_w = if d.picker && !d.target_fixed {
            124.0
        } else {
            0.0
        };
        let resp = ui.add_enabled(
            !d.target_fixed,
            egui::TextEdit::singleline(&mut d.target)
                .id(Id::unique("omp-deck-sync-restore-target"))
                .hint_text("~/projects/app")
                .font(egui::TextStyle::Monospace)
                .desired_width(ui.available_width() - browse_w - 8.0)
                .margin(Margin::symmetric(10, 8)),
        );
        if d.focus_target && !d.target_fixed {
            resp.request_focus();
            d.focus_target = false;
        }
        if resp.changed() {
            *act = Some(RestoreAction::TargetEdited);
        }
        if browse_w > 0.0 {
            let label = if d.picking { "Waiting…" } else { "Browse…" };
            let btn = DraftButton::new(label)
                .icon(ICON_FOLDER_OPEN)
                .enabled(!d.picking)
                .min_width(browse_w);
            if ui.add_enabled(!d.picking, btn).clicked() {
                *act = Some(RestoreAction::Browse);
            }
        }
    });
    if d.target_status == TargetStatus::Missing && !d.target.trim().is_empty() {
        ui.add_space(4.0);
        ui.label(
            RichText::new("This folder does not exist yet: it will be created.")
                .small()
                .color(pal.warn),
        );
    }
    ui.add_space(10.0);
    let (has_omp, has_sessions, has_memory) = d.version().map_or((false, false, false), |v| {
        (v.has_omp, v.has_sessions, v.has_memory)
    });
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 16.0;
        ui.add_enabled(has_omp, egui::Checkbox::new(&mut d.omp, ".omp folder"));
        let sess = ui.add_enabled(
            has_sessions && d.omp_available,
            egui::Checkbox::new(&mut d.sessions, "Sessions"),
        );
        if has_sessions && !d.omp_available {
            sess.on_disabled_hover_text("omp was not found: sessions are restored through it");
        }
        ui.add_enabled(has_memory, egui::Checkbox::new(&mut d.memory, "Memory"));
    });
    if has_sessions && !d.omp_available {
        weak_note(
            ui,
            "Sessions need omp, which was not found on this computer.",
        );
    }
}

fn confirm_body(ui: &mut Ui, plan: &mut PlanView, act: &mut Option<RestoreAction>) {
    let pal = Palette::of_ui(ui);
    let wrap = |ui: &mut Ui, text: RichText| {
        ui.add(egui::Label::new(text).wrap_mode(egui::TextWrapMode::Wrap));
    };
    deck_card::kv(ui, 84.0, "Target", |ui| {
        wrap(
            ui,
            RichText::new(&plan.target)
                .monospace()
                .color(pal.text_strong),
        );
    });
    if plan.create_target {
        deck_card::kv(ui, 84.0, "Folder", |ui| {
            badge::show(ui, None, "will be created", Hue::Amber, 11.0);
        });
    }
    if plan.omp_danger() {
        overwrite_warning(
            ui,
            &format!(
                "{} file{} in the existing .omp will be overwritten",
                plan.omp_overwritten_total,
                if plan.omp_overwritten_total == 1 {
                    ""
                } else {
                    "s"
                }
            ),
            &plan.omp_overwritten,
            plan.omp_overwritten_total,
            &format!(
                "Other files are kept. Overwritten files are first copied to {}.",
                plan.safety
            ),
        );
    } else if plan.omp_added > 0 {
        deck_card::kv(ui, 84.0, ".omp", |ui| {
            badge::show(
                ui,
                None,
                &format!(
                    "{} file{} added",
                    plan.omp_added,
                    if plan.omp_added == 1 { "" } else { "s" }
                ),
                Hue::Green,
                11.0,
            );
        });
    }
    if plan.omp_danger() && plan.omp_added > 0 {
        ui.add_space(4.0);
        wrap(
            ui,
            RichText::new(format!(
                "{} more .omp file(s) will be added.",
                plan.omp_added
            ))
            .small()
            .color(pal.text),
        );
    }
    if plan.memory_danger() {
        let n = plan.memory_overwritten.len();
        overwrite_warning(
            ui,
            &format!(
                "This folder already has omp memory: {n} file{} will be overwritten (copies saved first)",
                if n == 1 { "" } else { "s" }
            ),
            &plan.memory_overwritten,
            n,
            &format!("Overwritten files are first copied to {}.", plan.safety),
        );
    } else if plan.memory_added > 0 {
        deck_card::kv(ui, 84.0, "Memory", |ui| {
            badge::show(
                ui,
                None,
                &format!(
                    "{} file{} added",
                    plan.memory_added,
                    if plan.memory_added == 1 { "" } else { "s" }
                ),
                Hue::Green,
                11.0,
            );
        });
    }
    if let Some(n) = plan.sessions {
        let included = plan.included();
        let s = |n: usize| if n == 1 { "" } else { "s" };
        ui.add_space(6.0);
        deck_card::kv(ui, 84.0, "Sessions", |ui| {
            let (text, hue) = if included == 0 {
                ("none selected".to_owned(), Hue::Amber)
            } else if included < n {
                (format!("{included} of {n} sessions"), Hue::Teal)
            } else {
                (format!("{n} session{}", s(n)), Hue::Teal)
            };
            badge::show(ui, None, &text, hue, 11.0);
            ui.add_space(6.0);
            if DraftButton::new("Choose…")
                .min_width(CHOOSE_W)
                .show(ui)
                .on_hover_text("Pick which sessions are restored")
                .clicked()
            {
                *act = Some(RestoreAction::ChooseSessions);
            }
        });
        let fresh = included.saturating_sub(plan.included_conflicts().count());
        if fresh > 0 {
            deck_card::kv(ui, 84.0, "Added", |ui| {
                badge::show(
                    ui,
                    None,
                    &format!("{fresh} session{}", s(fresh)),
                    Hue::Teal,
                    11.0,
                );
                ui.add_space(6.0);
                ui.label(
                    RichText::new("alongside the existing ones")
                        .small()
                        .color(pal.weak),
                );
            });
        }
    }
    conflicts_section(ui, plan);
    warn_list(
        ui,
        ".omp files that will NOT be written:",
        &plan.omp_skipped,
    );
    warn_list(
        ui,
        "Memory files that will NOT be written:",
        &plan.memory_skipped,
    );
    let problems: Vec<String> = plan
        .session_problems
        .iter()
        .filter(|(id, _)| !plan.excluded.contains(id))
        .map(|(_, text)| text.clone())
        .collect();
    warn_list(ui, "Sessions that cannot be restored:", &problems);
}

pub const CONFLICT_CHOICES: [(ConflictChoice, &str, &str); 3] = [
    (
        ConflictChoice::KeepLocal,
        "Keep current",
        "Leave the local session as it is; nothing is written",
    ),
    (
        ConflictChoice::Overwrite,
        "Overwrite",
        "Replace the local session with the backup",
    ),
    (
        ConflictChoice::KeepBoth,
        "Keep both",
        "Restore the backup as a separate session with a new id",
    ),
];

/// Three compact pills; returns the newly clicked choice.
fn choice_pills(ui: &mut Ui, current: Option<ConflictChoice>) -> Option<ConflictChoice> {
    let mut picked = None;
    ui.spacing_mut().item_spacing.x = 4.0;
    for (choice, label, tip) in CONFLICT_CHOICES {
        let on = current == Some(choice);
        if ui
            .selectable_label(on, RichText::new(label).small())
            .on_hover_text(tip)
            .clicked()
            && !on
        {
            picked = Some(choice);
        }
    }
    picked
}

fn unix_time(secs: i64) -> std::time::SystemTime {
    std::time::UNIX_EPOCH + std::time::Duration::from_secs(u64::try_from(secs).unwrap_or(0))
}

/// "Sessions already here": an All selector and one row per restored session whose id exists
/// locally (left-out sessions are not listed).
fn conflicts_section(ui: &mut Ui, plan: &mut PlanView) {
    let PlanView {
        conflicts,
        excluded,
        ..
    } = plan;
    let mut rows: Vec<&mut ConflictRow> = conflicts
        .iter_mut()
        .filter(|c| !excluded.contains(&c.id))
        .collect();
    let Some(all) = rows.first().map(|c| c.choice) else {
        return;
    };
    let pal = Palette::of_ui(ui);
    let now = std::time::SystemTime::now();
    ui.add_space(8.0);
    Frame::NONE
        .fill(pal.panel)
        .stroke(Stroke::new(1.0, pal.stroke))
        .corner_radius(theme::rad(6, 10))
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(theme::strong("Sessions already here").color(pal.text_strong));
                badge::show(ui, None, &rows.len().to_string(), Hue::Amber, 10.5);
            });
            ui.label(
                RichText::new("These backed-up sessions have the same id as a local one.")
                    .small()
                    .color(pal.weak),
            );
            ui.add_space(4.0);
            let uniform = rows.iter().all(|c| c.choice == all);
            ui.horizontal(|ui| {
                ui.label(RichText::new("All:").small().color(pal.weak));
                if let Some(c) = choice_pills(ui, uniform.then_some(all)) {
                    for row in &mut rows {
                        row.choice = c;
                    }
                }
            });
            ui.add_space(4.0);
            ScrollArea::vertical()
                .id_salt("restore-conflicts")
                .max_height(220.0)
                .show(ui, |ui| {
                    for row in &mut rows {
                        conflict_row(ui, pal, now, row);
                    }
                });
        });
    let n = plan.sessions_overwritten();
    if n > 0 {
        overwrite_warning(
            ui,
            &format!(
                "{n} local session{} will be replaced by the backup",
                if n == 1 { "" } else { "s" }
            ),
            &[],
            0,
            "Copies are saved to OmpDeck's restore-safety folder first; running ones are stopped and their tabs closed.",
        );
    }
}

fn conflict_row(ui: &mut Ui, pal: &Palette, now: std::time::SystemTime, row: &mut ConflictRow) {
    Frame::NONE
        .stroke(Stroke::new(1.0, pal.stroke))
        .corner_radius(theme::rad(5, 8))
        .inner_margin(Margin::symmetric(8, 6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.add(
                    egui::Label::new(theme::strong(&row.title).color(pal.text_strong)).truncate(),
                )
                .on_hover_text(&row.id);
                if row.running {
                    badge::show(ui, None, "Running", Hue::Green, 10.5);
                }
            });
            ui.horizontal_wrapped(|ui| {
                let newer_backup = row.backup_unix > row.local_unix;
                let newer_local = row.local_unix > row.backup_unix;
                for (label, unix, newer) in [
                    ("Backup", row.backup_unix, newer_backup),
                    ("Local", row.local_unix, newer_local),
                ] {
                    ui.label(RichText::new(label).small().color(pal.weak));
                    ui.label(
                        RichText::new(crate::sidebar::format_age(now, unix_time(unix)))
                            .small()
                            .color(pal.text),
                    );
                    if newer {
                        badge::show(ui, None, "Newer", Hue::Teal, 10.0);
                    }
                    ui.add_space(6.0);
                }
                if let Some(dir) = &row.local_dir {
                    ui.label(RichText::new("in").small().color(pal.weak));
                    ui.label(RichText::new(dir).small().monospace().color(pal.text));
                }
            });
            ui.horizontal(|ui| {
                if let Some(c) = choice_pills(ui, Some(row.choice)) {
                    row.choice = c;
                }
            });
        });
    ui.add_space(4.0);
}

/// The danger box of the confirm step: `title`, the first `names`, "… and N more" up to `total`, `note`.
fn overwrite_warning(ui: &mut Ui, title: &str, names: &[String], total: usize, note: &str) {
    let pal = Palette::of_ui(ui);
    ui.add_space(8.0);
    Frame::NONE
        .fill(pal.danger.gamma_multiply(0.12))
        .stroke(Stroke::new(1.0, pal.danger.gamma_multiply(0.6)))
        .corner_radius(theme::rad(6, 10))
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(icon_text(ICON_TRIANGLE_ALERT, 16.0, pal.danger));
                ui.add(
                    egui::Label::new(theme::strong(title).color(pal.danger))
                        .wrap_mode(egui::TextWrapMode::Wrap),
                );
            });
            for rel in names {
                ui.label(RichText::new(format!("• {rel}")).small().color(pal.text));
            }
            let more = total.saturating_sub(names.len());
            if more > 0 {
                ui.label(
                    RichText::new(format!("… and {more} more"))
                        .small()
                        .color(pal.weak),
                );
            }
            ui.label(RichText::new(note).small().color(pal.weak));
        });
}

fn warn_list(ui: &mut Ui, title: &str, items: &[String]) {
    if items.is_empty() {
        return;
    }
    let pal = Palette::of_ui(ui);
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.label(icon_text(ICON_TRIANGLE_ALERT, 16.0, pal.warn));
        ui.label(theme::strong(title).color(pal.warn));
    });
    for it in items.iter().take(PLAN_LIST_MAX) {
        ui.add(
            egui::Label::new(RichText::new(format!("• {it}")).small().color(pal.text))
                .wrap_mode(egui::TextWrapMode::Wrap),
        );
    }
    if items.len() > PLAN_LIST_MAX {
        ui.label(
            RichText::new(format!("… and {} more", items.len() - PLAN_LIST_MAX))
                .small()
                .color(pal.weak),
        );
    }
}

// ------------------------------------------------------------------ sessions to back up

/// One session in the "Sessions to back up" / "Sessions to restore" list.
pub struct SessionItem {
    pub id: String,
    pub title: String,
    /// Lower-cased title and id, for the filter box.
    pub haystack: String,
    pub age: String,
    pub size: String,
    pub bytes: u64,
    /// Checked = backed up.
    pub on: bool,
}

/// Whose exclusion set the chooser edits on Save.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SessionsTarget {
    /// The folder's row in the Sync table.
    Row,
    /// The open sidebar backup dialog (this one backup only).
    Backup,
    /// The confirm step of the open restore dialog (checked = restored).
    Restore,
}

impl SessionsTarget {
    /// (title, subtitle, folder label, closing note).
    pub fn wording(self) -> (&'static str, &'static str, &'static str, &'static str) {
        match self {
            SessionsTarget::Row | SessionsTarget::Backup => (
                "Sessions to back up",
                "New sessions are included automatically",
                "Folder",
                "New sessions are backed up automatically.",
            ),
            SessionsTarget::Restore => (
                "Sessions to restore",
                "Only the checked sessions are restored",
                "Into",
                "Sessions left out stay in the backup; nothing local is touched for them.",
            ),
        }
    }
}

pub struct SessionsDialog {
    pub path: std::path::PathBuf,
    pub display: String,
    pub items: Vec<SessionItem>,
    pub target: SessionsTarget,
    filter: String,
    focus_filter: bool,
}

pub enum SessionsAnswer {
    Open,
    Cancel,
    Save,
}

impl SessionsDialog {
    pub fn new(
        path: std::path::PathBuf,
        display: String,
        items: Vec<SessionItem>,
        target: SessionsTarget,
    ) -> Self {
        SessionsDialog {
            path,
            display,
            items,
            target,
            filter: String::new(),
            focus_filter: true,
        }
    }

    /// Ids of the unchecked sessions: what the row stores.
    pub fn excluded_ids(&self) -> std::collections::BTreeSet<String> {
        self.items
            .iter()
            .filter(|s| !s.on)
            .map(|s| s.id.clone())
            .collect()
    }

    /// (checked sessions, their bytes).
    pub fn selected(&self) -> (usize, u64) {
        self.items
            .iter()
            .filter(|s| s.on)
            .fold((0, 0), |(n, b), s| (n + 1, b + s.bytes))
    }

    /// The text the list is filtered by (case-insensitive, trimmed).
    #[cfg(feature = "gpui-host")]
    pub fn set_filter(&mut self, text: &str) {
        self.filter = text.to_owned();
    }

    #[cfg(feature = "gpui-host")]
    pub fn filter(&self) -> &str {
        &self.filter
    }

    /// The sessions the filter shows, with their index in `items`.
    #[cfg(feature = "gpui-host")]
    pub fn visible(&self) -> impl Iterator<Item = (usize, &SessionItem)> {
        let needle = self.filter.trim().to_lowercase();
        self.items
            .iter()
            .enumerate()
            .filter(move |(_, s)| needle.is_empty() || s.haystack.contains(&needle))
    }

    /// All / None apply to the sessions the filter shows.
    pub fn set_visible(&mut self, on: bool) {
        let needle = self.filter.trim().to_lowercase();
        for s in &mut self.items {
            if needle.is_empty() || s.haystack.contains(&needle) {
                s.on = on;
            }
        }
    }
}

/// "Sessions to back up" / "Sessions to restore": checkbox list, checked = included.
pub fn sessions_dialog(ctx: &Context, d: &mut SessionsDialog) -> SessionsAnswer {
    let pal = Palette::of_ctx(ctx);
    let (title, subtitle, folder, note) = d.target.wording();
    let answer = show_dialog(
        ctx,
        &Dialog {
            id: "sync-sessions",
            title,
            width: 560.0,
            confirm_label: "Save",
            confirm_enabled: true,
            danger: false,
            enter_confirms: false,
            icon: Some(ICON_LIST_CHECKS),
            subtitle: Some(subtitle),
            ..Default::default()
        },
        |ui| {
            deck_card::kv(ui, 84.0, folder, |ui| {
                ui.add(
                    egui::Label::new(RichText::new(&d.display).color(pal.text_strong)).truncate(),
                );
            });
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut d.filter)
                        .id(Id::unique("omp-deck-sync-sessions-filter"))
                        .hint_text("Filter sessions")
                        .desired_width(ui.available_width() - 168.0)
                        .margin(Margin::symmetric(10, 6)),
                );
                if d.focus_filter {
                    resp.request_focus();
                    d.focus_filter = false;
                }
                if DraftButton::new("All").min_width(60.0).show(ui).clicked() {
                    d.set_visible(true);
                }
                if DraftButton::new("None").min_width(60.0).show(ui).clicked() {
                    d.set_visible(false);
                }
            });
            ui.add_space(6.0);
            let needle = d.filter.trim().to_lowercase();
            let mut shown = 0usize;
            ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                ui.set_width(ui.available_width());
                for it in &mut d.items {
                    if !(needle.is_empty() || it.haystack.contains(&needle)) {
                        continue;
                    }
                    shown += 1;
                    egui::Sides::new().shrink_left().show(
                        ui,
                        |ui| {
                            ui.add(egui::Checkbox::new(
                                &mut it.on,
                                RichText::new(&it.title).color(pal.text),
                            ))
                            .on_hover_text(&it.id);
                        },
                        |ui| {
                            ui.label(RichText::new(&it.size).small().color(pal.weak));
                            ui.label(RichText::new(&it.age).small().color(pal.weak));
                        },
                    );
                }
                if shown == 0 {
                    ui.label(RichText::new("No session matches the filter.").color(pal.weak));
                }
            });
            ui.add_space(8.0);
            let (n, bytes) = d.selected();
            deck_card::kv(ui, 84.0, "Selected", |ui| {
                badge::show(
                    ui,
                    None,
                    &format!("{n} of {}", d.items.len()),
                    Hue::Teal,
                    11.0,
                );
                badge::show(ui, None, &crate::app::human_size(bytes), Hue::Amber, 11.0);
            });
            weak_note(ui, note);
        },
    );
    match answer {
        Some(true) => SessionsAnswer::Save,
        Some(false) => SessionsAnswer::Cancel,
        None => SessionsAnswer::Open,
    }
}

// ------------------------------------------------------------------ cloud backup manager

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ManagerStep {
    Browse,
    /// "Delete permanently?" with the totals.
    Confirm,
    Deleting,
}

pub struct ManagerDialog {
    pub step: ManagerStep,
    pub list: ListState,
    /// Checked versions, by index into the app's backup list.
    pub checked: std::collections::HashSet<usize>,
    /// The user pressed Cancel while deleting.
    pub cancelling: bool,
}

#[derive(Debug, PartialEq)]
pub enum ManagerAction {
    /// Close (browse), stop deleting (deleting).
    Cancel,
    Refresh,
    Toggle(usize, bool),
    ToggleGroup(usize, bool),
    /// Go to the confirmation.
    AskDelete,
    /// Back from the confirmation to the list.
    Back,
    Delete,
}

impl ManagerDialog {
    pub fn new() -> ManagerDialog {
        ManagerDialog {
            step: ManagerStep::Browse,
            list: ListState::Loading,
            checked: std::collections::HashSet::new(),
            cancelling: false,
        }
    }

    /// (checked versions, their total size).
    pub fn totals(&self) -> (usize, u64) {
        let ListState::Ready(groups) = &self.list else {
            return (0, 0);
        };
        groups
            .iter()
            .flat_map(|g| &g.versions)
            .filter(|v| self.checked.contains(&v.backup))
            .fold((0, 0), |(n, b), v| (n + 1, b + v.bytes))
    }

    pub fn set_version(&mut self, backup: usize, on: bool) {
        if on {
            self.checked.insert(backup);
        } else {
            self.checked.remove(&backup);
        }
    }

    pub fn set_group(&mut self, group: usize, on: bool) {
        let ListState::Ready(groups) = &self.list else {
            return;
        };
        let Some(g) = groups.get(group) else {
            return;
        };
        for v in &g.versions {
            if on {
                self.checked.insert(v.backup);
            } else {
                self.checked.remove(&v.backup);
            }
        }
    }

    /// Replaces the list. Selections are indices into the app's list, which a refresh renumbers,
    /// so they are dropped.
    pub fn set_list(&mut self, list: ListState) {
        self.checked.clear();
        self.list = list;
    }
}

impl Default for ManagerDialog {
    fn default() -> Self {
        Self::new()
    }
}

/// "Manage cloud backups": every project backup, project → PC → versions, with checkboxes.
pub fn manager_dialog(
    ctx: &Context,
    d: &mut ManagerDialog,
    progress: Option<&ProgView>,
    lane_busy: bool,
    place: &str,
) -> Option<ManagerAction> {
    let pal = Palette::of_ctx(ctx);
    let mut act = None;
    let (selected, bytes) = d.totals();
    let (label, enabled, danger) = match d.step {
        ManagerStep::Browse => (
            "Delete permanently…",
            selected > 0 && !lane_busy && matches!(d.list, ListState::Ready(_)),
            false,
        ),
        ManagerStep::Confirm => ("Delete permanently", true, true),
        ManagerStep::Deleting => ("Delete permanently", false, true),
    };
    let cancel_label = match (&d.step, &d.list) {
        (ManagerStep::Browse, ListState::Failed(_)) => "Close",
        (ManagerStep::Browse, ListState::Ready(g)) if g.is_empty() => "Close",
        _ => "Cancel",
    };
    let answer = show_dialog_labeled(
        ctx,
        &Dialog {
            id: "sync-manager",
            title: "Manage cloud backups",
            width: 600.0,
            confirm_label: label,
            confirm_enabled: enabled,
            danger,
            enter_confirms: false,
            icon: Some(if danger {
                ICON_TRASH_2
            } else {
                ICON_LIST_CHECKS
            }),
            subtitle: Some(&match d.step {
                ManagerStep::Browse => {
                    "Delete old versions or another PC's project backups".to_owned()
                }
                ManagerStep::Confirm => "Permanent — cannot be undone".to_owned(),
                ManagerStep::Deleting => format!("Deleting from {place}…"),
            }),
            ..Default::default()
        },
        cancel_label,
        |ui| match d.step {
            ManagerStep::Browse => {
                manager_body(ui, d, selected, bytes, lane_busy, place, &mut act);
            }
            ManagerStep::Confirm => {
                let wrap = |ui: &mut Ui, t: RichText| {
                    ui.add(egui::Label::new(t).wrap_mode(egui::TextWrapMode::Wrap));
                };
                wrap(
                    ui,
                    RichText::new(format!("Permanently delete these backups from {place}?"))
                        .color(pal.text_strong),
                );
                ui.add_space(6.0);
                deck_card::kv(ui, 84.0, "Backups", |ui| {
                    badge::show(ui, None, &selected.to_string(), Hue::Amber, 11.0);
                });
                deck_card::kv(ui, 84.0, "Size", |ui| {
                    badge::show(ui, None, &crate::app::human_size(bytes), Hue::Teal, 11.0);
                });
                deck_card::kv(ui, 84.0, "Target", |ui| {
                    badge::show(ui, Some(ICON_CLOUD), place, Hue::Blue, 11.0);
                });
                ui.add_space(4.0);
                wrap(
                    ui,
                    RichText::new("This can't be undone. The files do not go to the trash.")
                        .color(pal.danger),
                );
                if let ListState::Ready(groups) = &d.list {
                    ui.add_space(8.0);
                    deck_card::section(ui, "BACKUPS TO DELETE");
                    ScrollArea::vertical().max_height(180.0).show(ui, |ui| {
                        for g in groups {
                            let host = if g.this_pc {
                                "this PC"
                            } else {
                                g.host.as_str()
                            };
                            for v in g.versions.iter().filter(|v| d.checked.contains(&v.backup)) {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(format!(
                                            "• {} · {host} · {}",
                                            g.name, v.when
                                        ))
                                        .small()
                                        .color(pal.text),
                                    )
                                    .truncate(),
                                );
                            }
                        }
                    });
                }
            }
            ManagerStep::Deleting => {
                progress_or_wait(
                    ui,
                    progress,
                    if d.cancelling {
                        "Stopping after the current backup…"
                    } else {
                        "Deleting…"
                    },
                );
            }
        },
    );
    if act.is_some() {
        return act;
    }
    match (answer, d.step) {
        (Some(true), ManagerStep::Browse) => Some(ManagerAction::AskDelete),
        (Some(true), ManagerStep::Confirm) => Some(ManagerAction::Delete),
        (Some(false), ManagerStep::Confirm) => Some(ManagerAction::Back),
        (Some(false), _) => Some(ManagerAction::Cancel),
        _ => None,
    }
}

fn manager_body(
    ui: &mut Ui,
    d: &ManagerDialog,
    selected: usize,
    bytes: u64,
    lane_busy: bool,
    place: &str,
    act: &mut Option<ManagerAction>,
) {
    let pal = Palette::of_ui(ui);
    let groups = match &d.list {
        ListState::Loading => {
            ui.horizontal(|ui| {
                ui.add(Spin::new(18.0, pal.accent_b));
                ui.label(RichText::new("Loading project backups…").color(pal.weak));
            });
            return;
        }
        ListState::Failed(e) => {
            ui.add(
                egui::Label::new(RichText::new(e).color(pal.danger))
                    .wrap_mode(egui::TextWrapMode::Wrap),
            );
            ui.add_space(8.0);
            if button(ui, true, DraftKind::Secondary, ICON_REFRESH_CW, "Retry").clicked() {
                *act = Some(ManagerAction::Refresh);
            }
            return;
        }
        ListState::Ready(g) => g,
    };
    if groups.is_empty() {
        ui.label(RichText::new(format!("No project backups on {place}.")).color(pal.weak));
        ui.add_space(8.0);
        if button(
            ui,
            !lane_busy,
            DraftKind::Secondary,
            ICON_REFRESH_CW,
            "Refresh",
        )
        .clicked()
        {
            *act = Some(ManagerAction::Refresh);
        }
        return;
    }
    ScrollArea::vertical().max_height(340.0).show(ui, |ui| {
        ui.set_width(ui.available_width());
        let mut last: Option<(&str, &str)> = None;
        for (gi, g) in groups.iter().enumerate() {
            if last != Some((g.name.as_str(), g.path.as_str())) {
                last = Some((g.name.as_str(), g.path.as_str()));
                if gi > 0 {
                    ui.add_space(6.0);
                }
                ui.horizontal(|ui| {
                    ui.add(icon_label(ICON_FOLDER, pal.glyph));
                    ui.label(theme::strong(&g.name).color(pal.text_strong));
                    ui.add(
                        egui::Label::new(RichText::new(&g.path).small().color(pal.weak)).truncate(),
                    );
                });
            }
            ui.indent(("mgr-pc", gi), |ui| {
                let mut on = g.versions.iter().all(|v| d.checked.contains(&v.backup));
                let host = if g.this_pc {
                    "this PC"
                } else {
                    g.host.as_str()
                };
                if ui
                    .checkbox(&mut on, RichText::new(host).color(pal.text))
                    .on_hover_text("Select every version from this computer")
                    .changed()
                {
                    *act = Some(ManagerAction::ToggleGroup(gi, on));
                }
                ui.indent(("mgr-versions", gi), |ui| {
                    for v in &g.versions {
                        let mut on = d.checked.contains(&v.backup);
                        ui.horizontal(|ui| {
                            if ui
                                .checkbox(&mut on, RichText::new(&v.when).small().color(pal.text))
                                .changed()
                            {
                                *act = Some(ManagerAction::Toggle(v.backup, on));
                            }
                            badge::show(
                                ui,
                                None,
                                &crate::app::human_size(v.bytes),
                                Hue::Teal,
                                10.5,
                            );
                            // Truncated: an unwrapped summary widened the dialog past its header,
                            // leaving the ✕ short of the top-right corner.
                            ui.add(
                                egui::Label::new(RichText::new(&v.summary).small().color(pal.weak))
                                    .truncate(),
                            );
                        });
                    }
                });
            });
        }
    });
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        if button(
            ui,
            !lane_busy,
            DraftKind::Secondary,
            ICON_REFRESH_CW,
            "Refresh",
        )
        .clicked()
        {
            *act = Some(ManagerAction::Refresh);
        }
        ui.add_space(4.0);
        ui.label(
            RichText::new(format!(
                "{selected} selected · {}",
                crate::app::human_size(bytes)
            ))
            .color(pal.text),
        );
    });
    if lane_busy {
        weak_note(ui, "Another project job is running; wait for it to finish.");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn plan_for_render() -> PlanView {
        plan(true, 1)
    }

    fn plan(exists: bool, overwritten: usize) -> PlanView {
        PlanView {
            target: "~/x".into(),
            create_target: false,
            omp_exists: exists,
            omp_overwritten_total: overwritten,
            omp_overwritten: Vec::new(),
            omp_added: 0,
            omp_skipped: Vec::new(),
            memory_exists: false,
            memory_overwritten: Vec::new(),
            memory_added: 0,
            memory_skipped: Vec::new(),
            session_problems: Vec::new(),
            sessions: None,
            excluded: Default::default(),
            conflicts: Vec::new(),
            safety: String::new(),
        }
    }

    pub(super) fn conflict_row(id: &str, choice: ConflictChoice) -> ConflictRow {
        ConflictRow {
            id: id.into(),
            title: format!("session {id}"),
            backup_unix: 2_000,
            local_unix: 1_000,
            local_dir: Some("~/other".into()),
            running: true,
            paths: vec![format!("/s/{id}.jsonl").into()],
            choice,
        }
    }

    #[test]
    fn only_overwriting_a_session_makes_the_restore_dangerous() {
        let mut p = plan(false, 0);
        p.conflicts = vec![conflict_row("a", ConflictChoice::KeepLocal)];
        assert!(!p.danger());
        p.conflicts[0].choice = ConflictChoice::KeepBoth;
        assert!(!p.danger());
        p.conflicts[0].choice = ConflictChoice::Overwrite;
        assert!(p.danger());
    }

    #[test]
    fn left_out_sessions_neither_count_nor_endanger_and_leaving_out_all_disables_restore() {
        let mut p = plan(false, 0);
        p.sessions = Some(2);
        p.conflicts = vec![conflict_row("a", ConflictChoice::Overwrite)];
        assert!(p.danger() && p.any_work());
        p.excluded = ["a".to_owned()].into();
        assert!(!p.danger(), "the overwritten session is not restored");
        assert_eq!((p.included(), p.included_conflicts().count()), (1, 0));
        assert!(p.any_work());
        p.excluded.insert("b".into());
        assert!(!p.any_work(), "nothing left to write");
        p.omp_added = 1;
        assert!(p.any_work(), ".omp files are still restored");
    }

    #[test]
    fn overwriting_an_existing_omp_is_dangerous_only_with_overlap() {
        assert!(plan(true, 2).danger());
        assert!(!plan(true, 0).danger());
        assert!(!plan(false, 0).danger());
    }

    #[test]
    fn overwriting_existing_memory_is_dangerous_only_with_overlap() {
        let mut p = plan(false, 0);
        assert!(!p.danger());
        p.memory_exists = true;
        assert!(!p.danger(), "nothing overlaps");
        p.memory_overwritten = vec!["product.md".into()];
        assert!(p.danger());
        p.memory_exists = false;
        assert!(!p.danger());
    }

    fn item(id: &str, title: &str, bytes: u64, on: bool) -> SessionItem {
        SessionItem {
            id: id.into(),
            title: title.into(),
            haystack: format!("{title} {id}").to_lowercase(),
            age: String::new(),
            size: String::new(),
            bytes,
            on,
        }
    }

    #[test]
    fn sessions_dialog_stores_the_unchecked_and_all_none_follow_the_filter() {
        let mut d = SessionsDialog::new(
            "/w/app".into(),
            "~/app".into(),
            vec![
                item("a", "Fix parser", 10, true),
                item("b", "Write docs", 20, false),
                item("c", "Fix lexer", 30, true),
            ],
            SessionsTarget::Row,
        );
        assert_eq!(d.excluded_ids().into_iter().collect::<Vec<_>>(), ["b"]);
        assert_eq!(d.selected(), (2, 40));
        d.filter = " FIX ".into();
        d.set_visible(false);
        assert_eq!(d.excluded_ids().len(), 3, "only the shown rows changed");
        d.set_visible(true);
        assert_eq!(d.excluded_ids().into_iter().collect::<Vec<_>>(), ["b"]);
        d.filter.clear();
        d.set_visible(true);
        assert!(d.excluded_ids().is_empty());
    }

    fn version(backup: usize, bytes: u64) -> VersionRow {
        VersionRow {
            backup,
            when: "t".into(),
            summary: String::new(),
            bytes,
            has_omp: true,
            has_sessions: false,
            has_memory: false,
        }
    }

    #[test]
    fn manager_selection_totals_groups_and_resets_on_refresh() {
        let mut d = ManagerDialog::new();
        d.set_list(ListState::Ready(vec![
            CloudProject {
                name: "app".into(),
                path: "/w/app".into(),
                host: "h".into(),
                this_pc: true,
                versions: vec![version(3, 100), version(1, 50)],
            },
            CloudProject {
                name: "app".into(),
                path: "/w/app".into(),
                host: "other".into(),
                this_pc: false,
                versions: vec![version(0, 7)],
            },
        ]));
        assert_eq!(d.totals(), (0, 0));
        d.set_group(0, true);
        assert_eq!(d.totals(), (2, 150));
        d.set_version(0, true);
        assert_eq!(d.totals(), (3, 157));
        d.set_version(3, false);
        assert_eq!(d.totals(), (2, 57));
        d.set_group(0, false);
        assert_eq!(d.totals(), (1, 7));
        d.set_list(ListState::Loading);
        assert_eq!(d.totals(), (0, 0), "indices are renumbered by a refresh");
    }

    #[test]
    fn continue_needs_a_version_a_part_and_a_target() {
        let mut d = RestoreDialog::new(false, "/tmp/x".into(), true, false);
        assert!(!d.can_continue(false));
        d.list = ListState::Ready(vec![CloudProject {
            name: "app".into(),
            path: "/w/app".into(),
            host: "h".into(),
            this_pc: true,
            versions: vec![VersionRow {
                backup: 0,
                when: "now".into(),
                summary: String::new(),
                bytes: 0,
                has_omp: true,
                has_sessions: false,
                has_memory: false,
            }],
        }]);
        d.sel = Some((0, 0));
        assert!(!d.can_continue(false), "no part chosen yet");
        d.omp = true;
        assert!(d.can_continue(false));
        assert!(!d.can_continue(true), "the lane is busy");
        d.target = "  ".into();
        assert!(!d.can_continue(false));
    }
}

#[cfg(test)]
mod render_tests {
    use super::*;

    /// Runs `f` for a few frames in a headless egui context.
    fn frames(mut f: impl FnMut(&mut Ui, &Context)) {
        let ctx = Context::default();
        theme::apply(
            &ctx,
            deck_core::config::UiStyle::Neutral,
            deck_core::config::Density::Compact,
            deck_core::config::UiFont::Auto,
            true,
        );
        for _ in 0..3 {
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                let c = ui.ctx().clone();
                f(ui, &c);
            });
            out.textures_delta.clear();
        }
    }

    fn cells() -> Cells {
        Cells {
            omp: OmpCell::Present("1 KB · 1 file".into()),
            sessions: SessionsCell::Ready {
                count: 2,
                included: 2,
                text: "2 sessions · 3 KB".into(),
            },
            memory: MemoryCell::Present {
                text: "1 KB · 2 files".into(),
                dir: "/mem/bank".into(),
            },
        }
    }

    #[test]
    fn page_reports_visibility_every_frame_and_stays_idle() {
        let rows = [RowView {
            display: "~/app".into(),
            full: "/home/u/app".into(),
            omp_on: true,
            sessions_on: true,
            memory_on: true,
            cells: cells(),
            last: LastView::Failed("offline".into()),
            busy: Some(ProgView {
                label: "Uploading 40%".into(),
                fraction: Some(0.4),
            }),
        }];
        let account = BackupCard {
            destination: Destination::Drive,
            drive: DriveAccount::SignedIn {
                email: Some("a@b.c".into()),
            },
            server: None,
            place: "Google Drive".into(),
            last: None,
            interval: SyncInterval::Every10Minutes,
            busy: None,
            picker: false,
        };
        let page_state = SyncPage {
            account: &account,
            rows: &rows,
            interval: SyncInterval::Daily,
            lane_busy: true,
            picking: false,
        };
        frames(|ui, _| {
            let actions = page(ui, &page_state);
            assert_eq!(actions, [SyncAction::Visible]);
        });
    }

    #[test]
    fn every_restore_step_renders() {
        let mut d = RestoreDialog::new(false, "/tmp/x".into(), true, true);
        d.list = ListState::Ready(vec![CloudProject {
            name: "app".into(),
            path: "/w/app".into(),
            host: "h".into(),
            this_pc: false,
            versions: vec![VersionRow {
                backup: 0,
                when: "2026-10-22".into(),
                summary: ".omp 1 KB".into(),
                bytes: 1024,
                has_omp: true,
                has_sessions: true,
                has_memory: true,
            }],
        }]);
        d.sel = Some((0, 0));
        d.target_status = TargetStatus::Missing;
        let progress = ProgView {
            label: "Downloading 10%".into(),
            fraction: Some(0.1),
        };
        let steps = [
            Step::Pick,
            Step::Preparing,
            Step::Confirm(PlanView {
                omp_overwritten: vec!["a.md".into()],
                omp_overwritten_total: 5,
                memory_exists: true,
                memory_overwritten: vec!["product.md".into()],
                memory_skipped: vec!["style.md: symlink".into()],
                sessions: Some(3),
                excluded: ["c".to_owned()].into(),
                session_problems: vec![
                    ("b".into(), "b: too big".into()),
                    ("c".into(), "c: too big".into()),
                ],
                conflicts: vec![
                    super::tests::conflict_row("a", ConflictChoice::KeepLocal),
                    super::tests::conflict_row("b", ConflictChoice::Overwrite),
                ],
                ..super::tests::plan_for_render()
            }),
            Step::Applying,
            Step::Report(ReportView {
                summary: "done".into(),
                failures: vec![("t".into(), "why".into())],
                notes: vec!["a.md: symlink".into()],
                memory_notes: vec!["style.md: symlink".into()],
                memory_error: Some("omp is busy".into()),
            }),
        ];
        for step in steps {
            d.step = step;
            frames(|_, ctx| {
                restore_dialog(ctx, &mut d, Some(&progress), false, "Google Drive");
            });
        }
        d.list = ListState::Failed("offline".into());
        d.step = Step::Pick;
        frames(|_, ctx| {
            restore_dialog(ctx, &mut d, None, false, "sftp://nas");
        });
    }

    #[test]
    fn backup_and_path_dialogs_render_and_stay_open() {
        let mut b = BackupDialog {
            path: "/w/app".into(),
            display: "~/app".into(),
            omp: true,
            memory: true,
            sessions: true,
            keep: true,
            excluded_ids: ["a".to_owned(), "b".to_owned()].into(),
            excluded: 2,
        };
        let mut p = PathPrompt::new(PathPurpose::Add);
        let account = BackupCard {
            destination: Destination::Server,
            drive: DriveAccount::Unavailable,
            server: None,
            place: "sftp://nas".into(),
            last: None,
            interval: SyncInterval::Daily,
            busy: None,
            picker: false,
        };
        frames(|_, ctx| {
            assert!(matches!(
                backup_dialog(ctx, &mut b, &cells(), false, &account),
                BackupAnswer::Open
            ));
            assert!(matches!(path_dialog(ctx, &mut p), PathAnswer::Open));
        });
    }
}
