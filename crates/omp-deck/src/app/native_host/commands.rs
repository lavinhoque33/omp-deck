//! What the native command palette, quick switcher and notification inbox need from the hosted
//! desktop. The rows, their ranking, the recents, the gates and the picked action are the
//! palette's own ([`crate::palette`], `app/palette.rs`); the inbox rows are the gateway's, with the
//! title bar's actions. Nothing here decides anything new: the host draws and forwards.

use std::path::PathBuf;
use std::time::SystemTime;

use deck_service::controller::SessionTarget;
use deck_service::notifications::inbox::Kind;

use super::{Desktop, NativeAction};
use crate::icons::{
    ICON_BOT, ICON_CIRCLE_ALERT, ICON_CIRCLE_CHECK, ICON_CIRCLE_X, ICON_MESSAGES_SQUARE, ICON_POWER,
};
use crate::notify_panel::PanelAction;
use crate::palette::{Mode, PaletteState, Target};
use crate::sidebar::format_age;

/// An open palette or switcher: its rows, the query's ranking and the highlighted row.
pub struct NativePalette {
    state: PaletteState,
}

/// One ranked row.
#[derive(Clone, Debug)]
pub struct PaletteRow {
    pub label: String,
    /// Secondary text (project, branch, path).
    pub detail: String,
    /// Keyboard shortcut for the right edge.
    pub hint: Option<&'static str>,
    /// Lucide glyph.
    pub icon: &'static str,
    /// Greyed out; the reason is the tooltip.
    pub disabled: Option<&'static str>,
    /// A live omp process.
    pub running: bool,
    /// Char indices of the query matched in `label` (ascending).
    pub label_hits: Vec<usize>,
    /// Char indices of the query matched in `detail` (ascending).
    pub detail_hits: Vec<usize>,
}

/// What the host does after a row ran.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PaletteRun {
    /// Nothing more: the desktop did all of it.
    Done,
    /// The command opens a screen the native chrome shows itself: open it as its button would.
    Screen(NativeAction),
    /// A session or folder now has the focus: reveal it in the sidebar.
    Follow(PathBuf),
}

impl NativePalette {
    /// The search box's hint.
    pub fn placeholder(&self) -> &'static str {
        match self.state.mode {
            Mode::Commands => "Type a command…",
            Mode::Switcher => "Go to a tab, session or project…",
        }
    }

    /// Ranks the rows for `query`; the highlight goes to the first enabled row.
    pub fn set_query(&mut self, query: &str) {
        if self.state.query != query {
            self.state.query.clear();
            self.state.query.push_str(query);
        }
        self.state.refresh();
    }

    /// Rows listed.
    pub fn len(&self) -> usize {
        self.state.shown()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The highlighted row.
    pub fn selected(&self) -> usize {
        self.state.selected
    }

    /// Moves the highlight by `delta` rows, stopping at the ends.
    pub fn step(&mut self, delta: isize) {
        self.state.step(delta);
    }

    /// Highlights row `pos` (the pointer moved onto it).
    pub fn select(&mut self, pos: usize) {
        if pos < self.len() {
            self.state.selected = pos;
        }
    }

    pub fn row(&self, pos: usize) -> Option<PaletteRow> {
        if pos >= self.len() {
            return None;
        }
        let ranked = self.state.ranked.get(pos)?;
        let item = &self.state.items[ranked.index];
        Some(PaletteRow {
            label: item.label.clone(),
            detail: item.detail.clone(),
            hint: item.hint,
            icon: item.icon.codepoint,
            disabled: item.disabled,
            running: item.running,
            label_hits: ranked.label_hits.clone(),
            detail_hits: ranked.detail_hits.clone(),
        })
    }
}

/// The screen a palette command opens, for the commands the native chrome draws itself.
fn screen_of(id: &str) -> Option<NativeAction> {
    Some(match id {
        "app.settings" => NativeAction::Settings,
        "mobile.settings" => NativeAction::MobileAccess,
        "model.switch" => NativeAction::Models,
        "view.usage" => NativeAction::Usage,
        "view.dashboard" => NativeAction::Agents,
        "view.changes" => NativeAction::Changes,
        "view.sessions" => NativeAction::Sessions,
        "view.switcher" => NativeAction::Switcher,
        "session.tree" => NativeAction::Tree,
        "notify.panel" => NativeAction::Notifications,
        "needs_you.open" => NativeAction::NeedsYou,
        _ => return None,
    })
}

/// Which entry of the inbox a row stands for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InboxId {
    /// A gateway inbox entry (one per session generation).
    Entry(SessionTarget),
    /// A pending agent review request of this window.
    Review(u64),
}

/// How an inbox row is tinted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InboxTone {
    Ok,
    Danger,
    Warn,
    Weak,
    Accent,
}

/// Presentation only. An agent warning is still a message, not a failed turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum InboxGroup {
    Attention,
    Failures,
    Messages,
    Finished,
    Ended,
}

/// One row of the inbox.
#[derive(Clone, Debug)]
pub struct InboxRow {
    pub id: InboxId,
    pub group: InboxGroup,
    pub tone: InboxTone,
    /// Lucide glyph.
    pub icon: &'static str,
    pub title: String,
    pub project: String,
    pub body: String,
    /// "just now", "5m ago".
    pub age: String,
    /// Leaves by itself when the review is answered: no dismiss.
    pub dismissable: bool,
}

fn look(kind: &Kind) -> (&'static str, InboxTone) {
    let (icon, tone) = match kind {
        Kind::Finished => (ICON_CIRCLE_CHECK, InboxTone::Ok),
        Kind::Error(_) => (ICON_CIRCLE_X, InboxTone::Danger),
        Kind::Attention => (ICON_CIRCLE_ALERT, InboxTone::Warn),
        Kind::Exited { code: Some(0) } => (ICON_POWER, InboxTone::Weak),
        Kind::Exited { .. } => (ICON_POWER, InboxTone::Danger),
        Kind::AgentMessage { level, .. } => (
            ICON_BOT,
            match level.as_str() {
                "success" => InboxTone::Ok,
                "warning" => InboxTone::Warn,
                "error" => InboxTone::Danger,
                _ => InboxTone::Accent,
            },
        ),
    };
    (icon.codepoint, tone)
}

fn age(now: SystemTime, at_unix_ms: u64) -> String {
    let at = SystemTime::UNIX_EPOCH + std::time::Duration::from_millis(at_unix_ms);
    match format_age(now, at).as_str() {
        "now" => "just now".to_owned(),
        age => format!("{age} ago"),
    }
}

impl Desktop {
    /// The command palette (`Palette`) or quick switcher (`Switcher`) with the rows available
    /// now and the stored recents. `None` for any other action, or while a modal holds the
    /// keyboard (the shortcut does nothing then either).
    pub fn command_palette(&self, action: NativeAction) -> Option<NativePalette> {
        let app = &self.app;
        if app.modal_open() {
            return None;
        }
        let (mode, items) = match action {
            NativeAction::Palette => (Mode::Commands, app.palette_commands()),
            NativeAction::Switcher => (Mode::Switcher, app.switcher_items()),
            _ => return None,
        };
        let mut state = PaletteState::new(mode, items, app.cfg.palette_recent.clone());
        state.refresh();
        Some(NativePalette { state })
    }

    /// Runs row `pos` of `palette` as the legacy palette's Enter or click would: a disabled row
    /// runs nothing (`None`), a command goes through its gate and the recents.
    pub fn run_palette(&mut self, palette: &NativePalette, pos: usize) -> Option<PaletteRun> {
        let ranked = palette
            .state
            .ranked
            .get(pos)
            .filter(|_| pos < palette.len())?;
        let item = &palette.state.items[ranked.index];
        if item.disabled.is_some() {
            return None;
        }
        let target = item.target.clone();
        let app = &mut self.app;
        Some(match target {
            Target::Command(id) => {
                if let Some(screen) = screen_of(&id) {
                    app.remember_command(&id);
                    if let Some(why) = app.command_blocked(&id) {
                        app.toasts.info(&app.ctx, why);
                        return Some(PaletteRun::Done);
                    }
                    PaletteRun::Screen(screen)
                } else {
                    app.run_target(Target::Command(id));
                    PaletteRun::Done
                }
            }
            Target::Tab(uid) => {
                app.run_target(Target::Tab(uid));
                app.tabs
                    .iter()
                    .find(|t| t.uid == uid)
                    .and_then(|t| t.session_path_owned())
                    .map_or(PaletteRun::Done, PaletteRun::Follow)
            }
            Target::Session(path) => {
                app.run_target(Target::Session(path.clone()));
                PaletteRun::Follow(path)
            }
            Target::Project(dir) => {
                app.run_target(Target::Project(dir.clone()));
                app.groups()
                    .and_then(|groups| {
                        groups
                            .iter()
                            .find(|g| g.cwd == dir)?
                            .sessions
                            .iter()
                            .max_by_key(|e| e.modified)
                            .map(|e| e.path.clone())
                    })
                    .map_or(PaletteRun::Done, PaletteRun::Follow)
            }
        })
    }

    // ------------------------------------------------------------------ inbox

    /// Entries the bell counts: the pending review requests and the gateway's inbox.
    pub fn inbox_count(&self) -> usize {
        self.app.gw.inbox().map_or(0, |v| v.entries.len()) + self.app.agent_tools.notes().len()
    }

    /// An entry needs the user (error, attention, a waiting agent): the bell's warn colour.
    pub fn inbox_warns(&self) -> bool {
        !self.app.agent_tools.notes().is_empty() || self.app.gw.inbox().is_some_and(|v| v.warns)
    }

    /// The inbox rows: pending review requests first, then the gateway's entries, newest first.
    pub fn inbox(&self) -> Vec<InboxRow> {
        let now = SystemTime::now();
        let inbox = self.app.gw.inbox();
        let entries = inbox.as_deref().map_or(&[][..], |v| v.entries.as_slice());
        let mut rows = Vec::new();
        for note in self.app.agent_tools.notes() {
            let e = &note.entry;
            rows.push(InboxRow {
                id: InboxId::Review(note.request),
                group: InboxGroup::Attention,
                tone: InboxTone::Warn,
                icon: ICON_MESSAGES_SQUARE.codepoint,
                title: e.title.clone(),
                project: e.project.clone(),
                body: e.body.clone(),
                age: age(now, e.at_unix_ms),
                dismissable: false,
            });
        }
        for e in entries {
            let (icon, tone) = look(&e.kind);
            rows.push(InboxRow {
                id: InboxId::Entry(e.target.clone()),
                group: match &e.kind {
                    Kind::Attention => InboxGroup::Attention,
                    Kind::Error(_) => InboxGroup::Failures,
                    Kind::Exited {
                        code: Some(0) | None,
                    } => InboxGroup::Ended,
                    Kind::Exited { .. } => InboxGroup::Failures,
                    Kind::AgentMessage { .. } => InboxGroup::Messages,
                    Kind::Finished => InboxGroup::Finished,
                },
                tone,
                icon,
                title: e.title.clone(),
                project: e.project.clone(),
                body: e.body.clone(),
                age: age(now, e.at_unix_ms),
                dismissable: true,
            });
        }
        rows
    }

    /// Shows the entry's session (the gateway drops the entry) or the review request.
    pub fn inbox_open(&mut self, id: InboxId) {
        self.app.apply_inbox_action(match id {
            InboxId::Entry(target) => PanelAction::Open(target),
            InboxId::Review(request) => PanelAction::OpenReview(request),
        });
    }

    /// Drops one gateway entry.
    pub fn inbox_dismiss(&mut self, target: SessionTarget) {
        self.app.apply_inbox_action(PanelAction::Dismiss(target));
    }

    /// Drops every gateway entry (review requests stay until answered).
    pub fn inbox_clear(&mut self) {
        self.app.apply_inbox_action(PanelAction::ClearAll);
    }

    /// Opens Settings → OmpDeck → Notifications.
    pub fn inbox_settings(&mut self) {
        self.app.apply_inbox_action(PanelAction::Settings);
    }
}
