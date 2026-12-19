//! Tab state and pure helpers.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use deck_core::config::SessionView;
use deck_core::mux::is_noise_title;
use deck_core::omp::UpdateKind;
use deck_service::controller::{ActionFacts, SessionTarget};
use deck_service::gateway::protocol::{BackendRef, ControllerInfo};
use deck_service::session_actions::ActionCtx;
use deck_service::statusfmt::Activity;
use deck_term::Terminal;

use crate::titlebar::strip_omp_prefix;

use deck_service::status::TabStatus;

/// What a terminal tab runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabRole {
    /// An omp session (resumed, new or forked).
    Session,
    /// `omp update …` (never persisted).
    Update(UpdateKind),
    /// omp's official installer, offered while omp is not found (never persisted).
    InstallOmp,
}

/// A terminal tab: a view of one session the gateway controls, rendered by deck-term.
pub struct Tab {
    /// This window's own view; dropping it only detaches (the session lives on in the gateway).
    term: Terminal,
    /// The session this window's view is attached to. A new generation (omp moved to another
    /// file, a restart) ends the view: [`Tab::needs_reattach`] tells the app to attach anew.
    target: SessionTarget,
    info: Option<ControllerInfo>,
    /// A session file this window resolved and sent to the gateway, until the record shows it.
    path_hint: Option<PathBuf>,
    /// The file the tab was launched on.
    launch_path: Option<PathBuf>,
    /// Session name in the backend; `None` for direct tabs (update/installer, or no backend).
    pub mux_name: Option<String>,
    pub cwd: PathBuf,
    /// Label used until the sidebar knows this session (restored state / click time).
    pub fallback_title: String,
    pub bell: bool,
    pub role: TabRole,
    /// The exit of an update tab has been acted upon.
    pub exit_handled: bool,
    /// Set while this tab runs `omp --fork` and the gateway has not reported the copy's file.
    pub copy: Option<CopyPending>,
    /// Stable identity of the tab (indices shift when tabs close).
    pub uid: u64,
    /// The control socket was connected at least once.
    pub ctl_seen: bool,
    /// When the tab was spawned (a freshly launched omp needs a moment to open its socket).
    pub spawned: Instant,
    /// The view the launch (or the last restart) reported; the gateway's record, once it
    /// describes the attached session, takes over (see [`Tab::view`]).
    view: SessionView,
}

/// A copy in progress: the tab runs `omp --fork <src>`; the gateway finds the new session file
/// and reports it.
pub struct CopyPending {
    /// Where the copy goes (shown in the success toast).
    pub dest: PathBuf,
}

impl Tab {
    /// A tab on the gateway's session `target`, shown through `term`.
    pub fn new(term: Terminal, target: SessionTarget, uid: u64, launch: TabLaunch) -> Tab {
        Tab {
            term,
            target,
            info: None,
            path_hint: None,
            launch_path: launch.session_path,
            mux_name: launch.mux_name,
            cwd: launch.cwd,
            fallback_title: launch.title,
            bell: false,
            role: launch.role,
            exit_handled: false,
            copy: None,
            uid,
            ctl_seen: false,
            spawned: Instant::now(),
            view: launch.view,
        }
    }
}

/// What a launch told the tab about itself.
pub struct TabLaunch {
    pub mux_name: Option<String>,
    pub cwd: PathBuf,
    pub session_path: Option<PathBuf>,
    pub title: String,
    pub role: TabRole,
    /// The view the session runs in (as the gateway reported it at launch).
    pub view: SessionView,
}

impl Tab {
    /// The terminal, for rendering, user input and read-only queries.
    pub fn terminal(&self) -> &Terminal {
        &self.term
    }

    /// Why an injected command cannot go in while omp's chat views a subagent (the composer
    /// is addressed to it), else `None`. Reads the TSP document, so ask only once a command was
    /// refused, never per frame.
    pub fn viewing_refusal(&self) -> Option<String> {
        let tsp = self.term.tsp();
        if !tsp.live() {
            return None;
        }
        tsp.with(deck_service::composer::TspComposer::of)
            .viewing_refusal()
    }

    pub fn terminal_mut(&mut self) -> &mut Terminal {
        &mut self.term
    }

    /// The session this tab shows now: the newest generation known (the gateway starts a new one
    /// when another file takes over or the session restarts).
    pub fn target(&self) -> &SessionTarget {
        match &self.info {
            Some(i) if i.target.generation >= self.target.generation => &i.target,
            _ => &self.target,
        }
    }

    /// The gateway's latest record of the session, `None` until it appeared in the cache.
    pub fn info(&self) -> Option<&ControllerInfo> {
        self.info.as_ref()
    }

    /// The view the session runs in: the gateway's record of the attached generation, until that
    /// arrives the one the launch or restart reported.
    pub fn view(&self) -> SessionView {
        match &self.info {
            Some(i)
                if i.target.key == self.target.key
                    && i.target.generation >= self.target.generation =>
            {
                i.view
            }
            _ => self.view,
        }
    }

    /// A restart reported the view the relaunched session runs in.
    pub fn set_view(&mut self, view: SessionView) {
        self.view = view;
    }

    /// Takes the gateway's record. A recorded file catches up with a hint sent by this window; a
    /// record of an older generation than the attached view is ignored. The backend session name
    /// follows the record.
    pub fn set_info(&mut self, info: &ControllerInfo) {
        if info.target.key == self.target.key && info.target.generation < self.target.generation {
            return;
        }
        if self.path_hint.is_some() && self.path_hint == info.session_path {
            self.path_hint = None;
        }
        if info.live_control {
            self.ctl_seen = true;
        }
        if let BackendRef::Mux { name, .. } = &info.backend {
            self.mux_name = Some(name.clone());
        }
        self.info = Some(info.clone());
    }

    /// The gateway started a newer generation of the session than the one this view is attached
    /// to: the view ended and must be replaced.
    pub fn needs_reattach(&self) -> bool {
        self.info.as_ref().is_some_and(|i| {
            i.target.key == self.target.key && i.target.generation > self.target.generation
        })
    }

    /// Replaces the view with one on `target`, the session's current generation (same tab).
    /// A new generation is a new omp process: its control socket has not been seen yet.
    pub fn reattach(&mut self, target: SessionTarget, term: Terminal) {
        if target.generation != self.target.generation {
            self.ctl_seen = false;
            self.spawned = Instant::now();
        }
        self.target = target;
        self.term = term;
        self.exit_handled = false;
    }

    /// This launch created the session with the control extension, so its socket is expected
    /// (attaching to an existing session ignores the argv).
    pub fn ctl_expect(&self) -> bool {
        self.info.as_ref().is_some_and(|i| i.ctl_expect)
    }

    /// The session file behind the tab: what this window asked for until the gateway's record
    /// shows it.
    pub fn session_path(&self) -> Option<&Path> {
        self.path_hint
            .as_deref()
            .or_else(|| self.info.as_ref().and_then(|i| i.session_path.as_deref()))
            .or(self.launch_path.as_deref())
    }

    pub fn session_path_owned(&self) -> Option<PathBuf> {
        self.session_path().map(Path::to_path_buf)
    }

    /// Remembers a session file this window resolved; the caller sends it to the gateway.
    pub fn hint_session_path(&mut self, path: Option<PathBuf>) {
        self.path_hint.clone_from(&path);
        if path.is_none() {
            self.launch_path = None;
        }
    }

    /// The backend session name, if any.
    pub fn mux_name(&self) -> Option<&str> {
        self.mux_name.as_deref()
    }

    /// The leading indicator: the gateway's record, else the terminal's own state; the bell only
    /// counts on a background tab.
    pub fn status(&self, active: bool) -> TabStatus {
        TabStatus::of(self.term.exit_code(), self.activity(), self.bell && !active)
    }

    /// The uid of a tab that may sit in a pane: only session tabs do (update and installer
    /// tabs always take the full width).
    pub fn pane_uid(&self) -> Option<u64> {
        (self.role == TabRole::Session).then_some(self.uid)
    }

    /// The title without omp's `π <glyph>` prefix: the status indicator shows that state.
    pub fn label<'a>(&'a self, labels: &'a HashMap<PathBuf, String>) -> &'a str {
        // Restored tabs fall back to the stored (raw) title until omp sets one.
        strip_omp_prefix(self.pick_title(labels, self.terminal().title().map(strip_omp_prefix)))
    }

    pub fn activity(&self) -> Activity {
        self.info
            .as_ref()
            .map_or_else(|| Activity::of_terminal(&self.term), |i| i.activity)
    }

    /// The model the session runs as far as the gateway knows.
    pub fn current_model(&self) -> Option<String> {
        self.info.as_ref().and_then(|i| i.current_model.clone())
    }

    /// The availability inputs of the session actions.
    pub fn action_ctx(&self, facts: ActionFacts) -> ActionCtx {
        let activity = self.activity();
        ActionCtx {
            busy: activity.is_busy(),
            idle: activity == Activity::Idle,
            has_session_file: self.session_path().is_some(),
            last_turn_failed: facts.last_turn_failed,
            has_last_reply: facts.has_last_reply,
            exited: self.term.is_exited(),
            omp_found: facts.omp_found,
        }
    }

    /// OSC title if non-empty, else the session label, else the stored title, else cwd basename.
    pub fn title<'a>(&'a self, labels: &'a HashMap<PathBuf, String>) -> &'a str {
        self.pick_title(labels, self.terminal().title())
    }

    fn pick_title<'a>(
        &'a self,
        labels: &'a HashMap<PathBuf, String>,
        osc: Option<&'a str>,
    ) -> &'a str {
        match self.role {
            TabRole::Update(kind) => return crate::update::tab_title(kind),
            TabRole::InstallOmp => return "Install omp",
            TabRole::Session => {}
        }
        osc.filter(|t| !is_noise_title(t))
            .or_else(|| {
                self.session_path()
                    .and_then(|p| labels.get(p))
                    .map(String::as_str)
            })
            .or_else(|| Some(self.fallback_title.as_str()).filter(|t| !t.is_empty()))
            .or_else(|| self.cwd.file_name().and_then(|n| n.to_str()))
            .unwrap_or("omp")
    }
}

/// The tab that was open on a session being moved.
pub struct MovedTab {
    pub tab: ClosedTab,
    /// Where it sat in the strip; it is reopened there.
    pub anchor: Anchor,
    /// `Some` when it was the active tab: the activation counter after it closed, so the
    /// reopened tab only takes focus if the user has not switched since.
    pub refocus: Option<u64>,
}

/// What to relaunch when a closed tab is reopened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClosedTab {
    pub mux_name: Option<String>,
    pub cwd: PathBuf,
    pub session_path: Option<PathBuf>,
    pub title: String,
    /// The view to open it in again.
    pub view: SessionView,
}

impl ClosedTab {
    pub fn session_path(&self) -> Option<&Path> {
        self.session_path.as_deref()
    }

    pub fn session_path_owned(&self) -> Option<PathBuf> {
        self.session_path.clone()
    }
}

/// Where a relaunched tab goes, remembered as its neighbours' uids (not an index): tabs that
/// close or open while the relaunch is prepared do not displace it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Anchor {
    /// The nearest terminal tab on the left: the new tab goes right after it.
    pub after: Option<u64>,
    /// The nearest terminal tab on the right: used when the left neighbour is gone.
    pub before: Option<u64>,
}

impl Anchor {
    /// The anchor of strip position `slot`; `uids` lists the strip.
    pub fn at(uids: &[u64], slot: usize) -> Anchor {
        let slot = slot.min(uids.len());
        Anchor {
            after: uids[..slot].last().copied(),
            before: uids[slot..].first().copied(),
        }
    }

    /// The strip position to insert at: after the left neighbour, else before the right one,
    /// else at the end.
    pub fn index(&self, uids: &[u64]) -> usize {
        let find = |want: Option<u64>| want.and_then(|w| uids.iter().position(|u| *u == w));
        match (find(self.after), find(self.before)) {
            (Some(i), _) => i + 1,
            (None, Some(j)) => j,
            (None, None) => uids.len(),
        }
    }
}

/// Bounded LIFO of closed tabs.
#[derive(Debug)]
pub struct ReopenStack<T> {
    items: Vec<T>,
    cap: usize,
}

impl<T> ReopenStack<T> {
    pub fn new(cap: usize) -> Self {
        ReopenStack {
            items: Vec::new(),
            cap,
        }
    }

    pub fn push(&mut self, item: T) {
        if self.items.len() == self.cap {
            self.items.remove(0);
        }
        self.items.push(item);
    }

    pub fn pop(&mut self) -> Option<T> {
        self.items.pop()
    }

    pub(crate) fn latest(&self, mut matches: impl FnMut(&T) -> bool) -> Option<&T> {
        self.items.iter().rev().find(|item| matches(item))
    }

    /// Drop every entry `keep` rejects.
    pub fn retain(&mut self, keep: impl FnMut(&T) -> bool) {
        self.items.retain(keep);
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

/// Index after moving `delta` (±1) from `cur`, wrapping around `len`. `len == 0` → 0.
pub fn wrap_index(cur: usize, len: usize, delta: isize) -> usize {
    if len == 0 {
        return 0;
    }
    (cur as isize + delta).rem_euclid(len as isize) as usize
}

/// `omp` or `omp --resume <abs path>`.
pub fn omp_argv(session_path: Option<&Path>) -> Vec<String> {
    let mut argv = vec!["omp".to_owned()];
    if let Some(p) = session_path {
        argv.push("--resume".to_owned());
        argv.push(p.to_string_lossy().into_owned());
    }
    argv
}

/// A new session an agent opened (`ompdeck_open_session`): `omp [--model M] [-- prompt]`. The
/// prompt is one argv element after `--` (omp's positional message), never typed into the
/// terminal, so dashes, quotes and newlines in it stay literal.
pub fn agent_omp_argv(model: Option<&str>, prompt: Option<&str>) -> Vec<String> {
    let mut argv = vec!["omp".to_owned()];
    if let Some(m) = model.map(str::trim).filter(|m| !m.is_empty()) {
        argv.push("--model".to_owned());
        argv.push(m.to_owned());
    }
    if let Some(p) = prompt.filter(|p| !p.trim().is_empty()) {
        argv.push("--".to_owned());
        argv.push(p.to_owned());
    }
    argv
}

/// Active index after removing tab `removed` from a list that had `len_before` tabs.
pub fn active_after_close(active: usize, removed: usize, len_before: usize) -> usize {
    let len = len_before.saturating_sub(1);
    let adjusted = if removed < active { active - 1 } else { active };
    adjusted.min(len.saturating_sub(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_agent_prompt_is_one_argv_element_after_the_separator() {
        let prompt = "--resume /x; fix \"it\"\n-- then -m test";
        assert_eq!(
            agent_omp_argv(Some("anthropic/claude sonnet"), Some(prompt)),
            ["omp", "--model", "anthropic/claude sonnet", "--", prompt]
        );
        assert_eq!(agent_omp_argv(None, Some("  ")), ["omp"]);
        assert_eq!(agent_omp_argv(Some(" "), None), ["omp"]);
    }

    #[test]
    fn an_anchor_survives_a_tab_closing_in_front_of_it() {
        // Strip A B [slot] C D; the tab at the slot is being relaunched.
        let strip = [1, 2, 3, 4];
        let anchor = Anchor::at(&strip, 2);
        assert_eq!(
            anchor,
            Anchor {
                after: Some(2),
                before: Some(3)
            }
        );
        assert_eq!(anchor.index(&strip), 2);
        // A closes meanwhile: an absolute index 2 would now land after C.
        let closed_front = [2, 3, 4];
        assert_eq!(anchor.index(&closed_front), 1);
        // The left neighbour closes: fall back to the right one.
        assert_eq!(anchor.index(&[1, 3, 4]), 1);
        // Both neighbours gone: the end.
        assert_eq!(anchor.index(&[1, 4]), 2);
        // Edges.
        assert_eq!(Anchor::at(&[7], 1).after, Some(7));
        assert_eq!(
            Anchor::at(&[7], 0),
            Anchor {
                after: None,
                before: Some(7)
            }
        );
        assert_eq!(Anchor::at(&[], 0).index(&[]), 0);
    }

    #[test]
    fn wrap_switching() {
        assert_eq!(wrap_index(0, 3, 1), 1);
        assert_eq!(wrap_index(2, 3, 1), 0);
        assert_eq!(wrap_index(0, 3, -1), 2);
        assert_eq!(wrap_index(1, 3, -1), 0);
        assert_eq!(wrap_index(0, 1, 1), 0);
        assert_eq!(wrap_index(0, 0, 1), 0);
    }

    #[test]
    fn reopen_stack_lifo_and_cap() {
        let mut s = ReopenStack::new(2);
        assert!(s.is_empty());
        s.push(1);
        s.push(2);
        s.push(3);
        assert_eq!(s.pop(), Some(3));
        assert_eq!(s.pop(), Some(2));
        assert_eq!(s.pop(), None);
    }

    #[test]
    fn argv_forms() {
        assert_eq!(omp_argv(None), ["omp"]);
        assert_eq!(
            omp_argv(Some(Path::new("/a/b.jsonl"))),
            ["omp", "--resume", "/a/b.jsonl"]
        );
    }

    #[test]
    fn active_index_after_close() {
        assert_eq!(active_after_close(1, 0, 3), 0); // closed before active
        assert_eq!(active_after_close(1, 2, 3), 1); // closed after active
        assert_eq!(active_after_close(1, 1, 3), 1); // closed active, next slides in
        assert_eq!(active_after_close(2, 2, 3), 1); // closed last active
        assert_eq!(active_after_close(0, 0, 1), 0); // empty: clamped to 0
    }
}
