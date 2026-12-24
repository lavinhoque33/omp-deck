//! What the native command palette, quick switcher and notification inbox need from the hosted
//! desktop. The rows, their ranking, the recents, the gates and the picked action are the
//! palette's own ([`crate::palette`], `app/palette.rs`); the inbox rows are the gateway's, with the
//! title bar's actions. Nothing here decides anything new: the host draws and forwards.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use deck_service::controller::SessionTarget;
use deck_service::notifications::inbox::Kind;

use super::{Desktop, NativeAction};
use crate::icons::{
    ICON_BOT, ICON_CIRCLE_ALERT, ICON_CIRCLE_CHECK, ICON_CIRCLE_X, ICON_MESSAGES_SQUARE, ICON_POWER,
};
use crate::notify_panel::PanelAction;
use crate::palette::{Mode, PaletteState, Target};
use crate::sidebar::format_ago;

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

    fn item(&self, pos: usize) -> Option<&crate::palette::Item> {
        let rank = self.state.ranked.get(pos).filter(|_| pos < self.len())?;
        self.state.items.get(rank.index)
    }

    pub fn group(&self, pos: usize) -> Option<&str> {
        let item = self.item(pos)?;
        Some(match &item.target {
            Target::Tab(_) => "Open Tabs",
            Target::Session(_) => "Sessions",
            Target::Project(_) => "Projects",
            Target::Command(_) if self.state.recent_item(item) => "Recent",
            Target::Command(_) => item
                .label
                .split_once(':')
                .map_or("Commands", |(prefix, _)| prefix.trim()),
        })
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

#[derive(Default)]
pub struct PalettePreview {
    pub summary: Option<&'static str>,
    pub context: Option<String>,
    pub project: Option<String>,
    pub model: Option<String>,
    pub branch: Option<String>,
    pub activity: Option<String>,
    pub latest_response: Option<String>,
}

impl PalettePreview {
    /// For the settled selection only, off the UI thread.
    pub fn read(cwd: &Path, path: Option<&Path>) -> Self {
        let mut result = Self {
            branch: deck_core::worktree::checkout_of(cwd).and_then(|c| c.branch),
            ..Self::default()
        };
        if let Some((text, model)) =
            path.and_then(deck_core::agents::TranscriptReader::recent_reply)
        {
            let preview = deck_core::agents::markup::preview(&text, 480);
            result.latest_response = Some(if preview.trim().is_empty() {
                text.chars().take(480).collect()
            } else {
                preview
            });
            result.model = model;
        }
        result
    }
}

fn effect(id: &str) -> Option<&'static str> {
    Some(match id {
        "session.new_worktree" => "Choose a branch and start a session in an isolated checkout.",
        "session.move_worktree" => "Move the conversation to a new branch in a separate checkout.",
        "session.new" => "Open a fresh conversation in this folder.",
        "session.tree" => "Inspect branches, return to a turn or start a fork.",
        "session.fork" => "Continue a copy of this conversation in another tab.",
        "session.restart" => {
            "Stop the process and resume the saved conversation in a fresh process."
        }
        "session.stop" => {
            "Stop the session process and close its tabs. The conversation stays on disk."
        }
        "session.stop_turn" => "Interrupt the current turn without stopping the session.",
        "session.delete" => {
            "Review the session and its artifacts before permanently deleting them."
        }
        "session.copy_project" => {
            "Pick a destination for a copy. Keep the original conversation here."
        }
        "session.move_project" => "Transfer the saved conversation to another project.",
        "worktree.finish" => {
            "Queue the session to integrate its work. Cleanup requires a clean, merged checkout."
        }
        "worktree.remove" => "Review the branch and working tree before removing this checkout.",
        "worktree.cancel" => "Cancel the pending finish for this checkout.",
        "view.changes" => "Inspect diffs, leave review comments or browse rollback checkpoints.",
        "view.browser" => "Watch the page the agent's browser has open, and click or type in it.",
        "files.search" => "Find text in this project's files and read them here.",
        "files.names" => "Open a file of this project by its name, at a line if you add one.",
        "shell.toggle" => {
            "Work in a shell of your own in this folder. It keeps running when you hide the panel or quit."
        }
        "shell.new" => "Start another shell in this folder.",
        "shell.search" => "Find text in the shell's output and scrollback.",
        "shell.end" => "Stop the shell on screen and everything it runs.",
        "view.sessions" => "Manage saved conversations and running processes across projects.",
        "view.dashboard" => "Inspect agents, activity and orchestration across sessions.",
        "view.usage" => "Review provider quotas, costs and account preferences.",
        "view.switcher" => "Jump to an open tab, saved session or project.",
        "notify.panel" => "Review recent events and open the related sessions.",
        "needs_you.open" => "Answer pending questions and approvals across sessions.",
        "needs_you.next" => "Go through the sessions that wait for you, longest wait first.",
        "mobile.settings" => "Manage the relay, pair a phone or change device permissions.",
        "model.switch" => "Choose a model and thinking level for this session.",
        "app.settings" => "Configure this desktop and access the full omp settings catalog.",
        "tab.reopen" => "Reattach the most recently closed tab.",
        "tab.close" => "Detach this tab without stopping its persistent session.",
        "tab.next" | "tab.prev" => "Focus the adjacent tab, wrapping at the end of the strip.",
        "tab.kill" => "Stop the process behind this tab rather than detaching it.",
        "project.unfocus" => "Leave folder scope and return to all projects.",
        "project.focus" => "Limit the workspace to this folder and its descendants.",
        "project.backup" => "Choose which project data to include in the backup.",
        "project.restore" | "sync.restore" => "Choose a backup version and review what to restore.",
        "view.chat" | "view.terminal" => {
            "Switch the session interface with a guarded process restart."
        }
        "view.bookmarks" => "Browse pinned sessions across projects.",
        "agents.orchestration" => "Inspect dependencies, child sessions and merge risks.",
        "agents.timeline" => "See when agents and background jobs worked, waited and failed.",
        "app.start_update" => "Download and verify the release, then install and restart OmpDeck.",
        "app.go_back" => {
            "Put the release from before the last update back and restart, after a confirmation."
        }
        "app.check_update" => "Check for a newer OmpDeck release without installing it.",
        "relay.update" => "Ask the relay host to install its available update and restart.",
        "omp.update" | "omp.update_plugins" => {
            "Run the updater in a terminal. Existing sessions keep their current version."
        }
        "omp.canary" | "omp.stable" => "Confirm a change to the omp release channel.",
        "session.handoff" | "session.handoff_focus" => {
            "Continue in fresh context with a handoff from this conversation."
        }
        "session.compact"
        | "session.compact_snap"
        | "session.compact_soft"
        | "session.compact_focus" => {
            "Summarize the conversation to free context for the next turn."
        }
        "session.shake" | "session.shake_images" | "session.shake_thinking" => {
            "Reduce context usage by eliding content from the conversation."
        }
        "session.copy_last" => "Copy the last assistant response to the clipboard.",
        "session.copy_resume" => "Copy a terminal command for resuming this session.",
        "session.export" => "Export the conversation as an HTML document.",
        "session.bookmark" => "Change this session’s pin across the sidebar, tabs and phone.",
        "session.open_chat" => "Open the conversation in native chat view.",
        "mobile.pair" => "Create a private, short-lived invitation for a new device.",
        "mobile.reconnect" => "Retry the gateway connection to the configured relay.",
        "settings.ompdeck.updates" => {
            "Compare installed versions, manage downloads and check relay status."
        }
        _ if id.starts_with("settings.") => {
            "Open this page of settings without changing any values."
        }
        _ if id.starts_with("model.pick.") => {
            "Change the model for this conversation without discarding your draft."
        }
        _ if id.starts_with("thinking.") => "Change the reasoning effort for this conversation.",
        _ if id.starts_with("split.") => {
            "Arrange existing session tabs without starting new processes."
        }
        _ if id.starts_with("appscale.") => {
            "Adjust the scale of the entire interface, separately from terminal text."
        }
        _ if id.starts_with("font.") => {
            "Adjust terminal text size without changing the interface scale."
        }
        _ => return None,
    })
}

impl Desktop {
    /// The profile's omp prompt store, not the desktop's edit history.
    pub fn prompt_history_path(&self) -> PathBuf {
        self.app.root.agent_dir().join("history.db")
    }

    pub fn preview_source(
        &self,
        list: &NativePalette,
        pos: usize,
    ) -> Option<(PathBuf, Option<PathBuf>)> {
        let app = &self.app;
        match &list.item(pos)?.target {
            Target::Tab(uid) => app
                .tabs
                .iter()
                .find(|t| t.uid == *uid)
                .map(|t| (t.cwd.clone(), t.session_path_owned())),
            Target::Session(path) => app.find_entry(path).map(|e| (e.cwd, Some(e.path))),
            Target::Project(path) => Some((path.clone(), None)),
            Target::Command(_) => None,
        }
    }

    pub fn palette_preview(&self, list: &NativePalette, pos: usize) -> Option<PalettePreview> {
        use deck_service::status::TabStatus;
        let item = list.item(pos)?;
        let app = &self.app;
        let mut p = PalettePreview::default();
        let tab = match &item.target {
            Target::Command(id) => {
                p.summary = effect(id);
                match id.as_str() {
                    "tab.reopen" | "project.unfocus" => return Some(p),
                    "view.changes" | "view.browser" | "files.search" | "files.names"
                    | "view.chat" | "view.terminal" => {}
                    _ if matches!(
                        id.split('.').next(),
                        Some("session" | "project" | "tab" | "worktree" | "model" | "thinking")
                    ) => {}
                    _ => return Some(p),
                }
                let active = match id.as_str() {
                    "tab.next" | "tab.prev" if !app.tabs.is_empty() => {
                        let step = if id == "tab.next" { 1 } else { -1 };
                        app.tabs
                            .get(crate::tabs::wrap_index(app.active, app.tabs.len(), step))
                    }
                    _ => app.tabs.get(app.active),
                };
                if active.is_none() {
                    p.project = app
                        .scope
                        .as_deref()
                        .map(deck_core::sessions::abbreviate_home);
                }
                if !id.starts_with("project.")
                    && !id.starts_with("worktree.")
                    && !id.starts_with("session.new")
                {
                    p.context = active.map(|t| t.label(&app.labels).to_owned());
                }
                active
            }
            Target::Project(_) => {
                p.summary = Some("Focus this folder and restore its workspace.");
                p.project = Some(item.label.clone());
                return Some(p);
            }
            Target::Session(_) => {
                p.summary = Some(if item.running {
                    "Reattach the running session."
                } else {
                    "Resume this saved conversation in a tab."
                });
                p.project = Some(item.detail.clone());
                p.activity = Some(if item.running { "Running" } else { "Stopped" }.into());
                return Some(p);
            }
            Target::Tab(uid) => {
                p.summary = Some("Focus this tab in its workspace.");
                app.tabs.iter().find(|t| t.uid == *uid)
            }
        };
        if let Some(t) = tab {
            p.project = Some(deck_core::sessions::abbreviate_home(&t.cwd));
            p.model = t.current_model().map(|model| {
                match t.info().and_then(|i| i.current_thinking.as_deref()) {
                    Some(level) if !level.is_empty() => format!("{model} · {level}"),
                    _ => model,
                }
            });
            p.activity = Some(
                match t.status(Some(t.uid) == self.active()) {
                    TabStatus::Attention => "Needs you",
                    TabStatus::Bell => "Unread",
                    TabStatus::Busy => "Working",
                    TabStatus::Idle => "Idle",
                    TabStatus::Exited { .. } => "Exited",
                }
                .to_owned(),
            );
            if Some(t.uid) == self.active()
                && let Some(s) = app.status_snapshot()
            {
                p.branch = s
                    .git
                    .as_ref()
                    .filter(|_| s.cwd == t.cwd && s.git_follow.is_none())
                    .map(|g| g.branch.clone());
            }
        }
        Some(p)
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
        "view.browser" => NativeAction::Browser,
        "files.search" => NativeAction::Files,
        "shell.toggle" => NativeAction::Shell,
        "view.sessions" => NativeAction::Sessions,
        "view.switcher" => NativeAction::Switcher,
        "session.tree" => NativeAction::Tree,
        "notify.panel" => NativeAction::Notifications,
        "needs_you.open" => NativeAction::NeedsYou,
        "needs_you.next" => NativeAction::NextWaiting,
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
    Runs,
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
    /// Agent messages and review requests are prose; lifecycle and error bodies are literal.
    pub body_markdown: bool,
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
        Kind::Runs { ok: true, .. } => (ICON_CIRCLE_CHECK, InboxTone::Ok),
        Kind::Runs { ok: false, .. } => (ICON_CIRCLE_X, InboxTone::Danger),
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
    format_ago(now, at)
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
                body_markdown: true,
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
                    Kind::Runs { ok: true, .. } => InboxGroup::Runs,
                    Kind::Runs { ok: false, .. } => InboxGroup::Failures,
                },
                tone,
                icon,
                title: e.title.clone(),
                project: e.project.clone(),
                body: e.body.clone(),
                body_markdown: matches!(&e.kind, Kind::AgentMessage { .. }),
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
