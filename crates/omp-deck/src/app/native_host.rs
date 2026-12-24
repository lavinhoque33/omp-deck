//! Shared application state for a native window. Only the logic pass runs here;
//! the host owns all widgets, input, window geometry and painting.

use std::path::PathBuf;
pub mod advanced;
pub mod backups;
mod commands;
mod destination;
pub mod extensions;
pub mod fleet;
pub use destination::{Destination, DestinationField};
pub mod inventory;
pub mod trails;
pub mod usage;
pub use commands::{
    InboxGroup, InboxId, InboxRow, InboxTone, NativePalette, PalettePreview, PaletteRow, PaletteRun,
};
mod preferences;
pub use preferences::{NotifyToggle, PreferenceChange, PreferencePage, PreferenceStatus};

use std::sync::Arc;
use std::time::Duration;

use deck_core::sessions::{ProjectGroup, SessionEntry};
use deck_service::controller::{Command, Delivery, Refusal, SessionTarget};
use deck_service::gateway::protocol::{ControllerInfo, Done};
use deck_service::gateway::running::RunningSnapshot;
use deck_service::statusfmt::Activity;

use super::{App, AppInit};
use crate::gw::LinkView;
use crate::tabs::TabRole;

/// The outcome of a comment on its way to the gateway: empty until it is known.
pub type SaveSlot = std::rc::Rc<std::cell::RefCell<Option<Result<(), String>>>>;

pub enum WindowEffect {
    Title(String),
    Restore,
    Attention,
    Focus,
    Close(bool),
    Copy(String),
    NeedsYou,
    /// Go to the start of an answer in the conversation: up (`true`) or down.
    Answer(bool),
}

/// One open tab as the native tab strip shows it.
#[derive(Clone, Debug)]
pub struct NativeTab {
    pub uid: u64,
    /// The session file, once known.
    pub path: Option<PathBuf>,
    pub cwd: PathBuf,
    pub label: String,
    pub busy: bool,
    /// The process behind the tab ended.
    pub exited: bool,
    /// Omp is waiting for the user.
    pub attention: bool,
    /// A background turn ended without being viewed.
    pub bell: bool,
    /// The tab is a plain terminal (not a TSP chat session, or not a session at all).
    pub terminal: bool,
    /// The session generation the tab views; pass it back to [`Desktop::submit`].
    pub target: SessionTarget,
    pub model: Option<String>,
    pub thinking: Option<String>,
}

/// Desktop actions available to native chrome.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeAction {
    Settings,
    MobileAccess,
    Models,
    Usage,
    Agents,
    Changes,
    Browser,
    Files,
    Shell,
    Palette,
    Switcher,
    Sessions,
    Tree,
    Notifications,
    NeedsYou,
    NextWaiting,
}

/// Offsets refer to the current tab strip and gateway sessions snapshot.
pub struct DockSession<'a> {
    pub name: &'a str,
    pub tab: Option<usize>,
    pub location: Option<(usize, usize)>,
}

/// The GitHub runs of a session's branch.
#[derive(Clone)]
pub struct SessionRuns {
    pub target: deck_service::controller::SessionTarget,
    pub repo: deck_core::ci::CiRepo,
    /// Its agent gets a message when they end.
    pub tell: bool,
    /// Whether it can get one (live control).
    pub can_tell: bool,
}

/// Application state driven by the GPUI window.
pub struct Desktop {
    pub(super) app: App,
}

impl Desktop {
    pub fn new(init: AppInit, wake: impl Fn(Duration) + Send + Sync + 'static) -> Self {
        let ctx = crate::runtime::Runtime::new(wake);
        Desktop {
            app: App::create(&ctx, init),
        }
    }

    /// Binds the window to the Wayland notification raise path.
    #[cfg(target_os = "linux")]
    pub fn attach_window<W>(&mut self, window: &W)
    where
        W: raw_window_handle::HasWindowHandle + raw_window_handle::HasDisplayHandle + ?Sized,
    {
        self.app.attach_window(window);
    }

    pub fn tick(&mut self, focused: bool, closing: bool, mut apply: impl FnMut(WindowEffect)) {
        let ctx = self.app.ctx.clone();
        ctx.begin_frame();
        self.app.tick(focused);
        self.app.maintain(&ctx, closing);
        self.app.refresh_backup_chip();
        if self.app.sessions.open {
            self.app.hub_inputs(&ctx);
        }
        // No legacy pane shows the active tab: its bell is seen with the tab itself.
        if !self.app.dash.open
            && let Some(t) = self.app.tabs.get_mut(self.app.active)
        {
            t.bell = false;
        }
        for effect in ctx.take_effects() {
            apply(effect);
        }
    }
    /// The final settings go out; call once when the app ends.
    pub fn shutdown(&mut self) {
        self.app.shutdown();
    }

    pub fn geometry(&mut self, geometry: deck_core::config::WindowGeometry) {
        if self.app.cfg.window != Some(geometry) && geometry.width > 0. && geometry.height > 0. {
            self.app.cfg.window = Some(geometry);
            self.app.dirty = true;
        }
    }

    // ------------------------------------------------------------------ gateway

    /// The gateway link in words ("Connected" when up).
    pub fn link(&self) -> String {
        match self.app.gw.link_view() {
            LinkView::Up => "Connected".to_owned(),
            LinkView::Connecting => "Connecting to the OmpDeck gateway…".to_owned(),
            LinkView::Offline(why) => format!(
                "The OmpDeck gateway is not reachable ({why}). Showing the last known state, read-only; reconnecting…"
            ),
            LinkView::Refused(why) => {
                format!("The running OmpDeck gateway refused this window: {why}")
            }
            LinkView::Maintenance => {
                "OmpDeck is being updated or removed: the gateway is draining and everything is read-only."
                    .to_owned()
            }
        }
    }

    /// The gateway link is up.
    pub fn connected(&self) -> bool {
        self.app.gw.is_up()
    }

    /// Sessions can open: the link is up and the gateway has reported its status and its first
    /// snapshot of the running sessions.
    pub fn ready(&self) -> bool {
        self.app.gw.is_up() && self.app.gw.gateway().is_some() && self.app.gw.running().is_some()
    }

    pub fn controllers(&self) -> Option<Arc<Vec<ControllerInfo>>> {
        self.app.gw.controllers()
    }

    /// The sessions by project.
    pub fn folder(&self) -> Option<&std::path::Path> {
        self.app.scope.as_deref()
    }
    pub fn folder_error(&self) -> Option<&str> {
        self.app.scope_error.as_deref()
    }
    pub fn pending_reviews(&self) -> Vec<u64> {
        self.app.review_uids()
    }

    pub fn pairing_badge(&self) -> Option<crate::titlebar::PairingPill> {
        self.app.pairing_pill()
    }

    pub fn cancel_current_backup(&mut self, started: u64) {
        if self
            .app
            .backup_chip()
            .is_some_and(|job| job.started_unix_ms == started && job.can_cancel())
        {
            self.app.cancel_backup_job();
        }
    }

    pub fn in_scope(&self, dir: &std::path::Path) -> bool {
        self.folder()
            .is_none_or(|root| crate::folder_scope::contains(root, dir))
    }
    pub fn sessions(&self) -> Option<Arc<Vec<ProjectGroup>>> {
        self.app.groups()
    }

    pub fn running(&self) -> Option<Arc<RunningSnapshot>> {
        self.app.gw.running()
    }

    /// Moves whenever the gateway wrote omp's session pins (bookmarks): read them again.
    pub fn pins_revision(&self) -> u64 {
        self.app.gw.pins_revision()
    }

    /// Scan the sessions again (the sidebar's refresh button).
    pub fn refresh_sessions(&mut self) {
        self.app.refresh_sessions();
    }

    // ------------------------------------------------------------------ tabs

    /// Opens `entry` (focuses its tab when one shows it).
    pub fn open(&mut self, entry: &SessionEntry) {
        self.app.open_session(entry);
    }

    pub fn new_session(&mut self, cwd: PathBuf) {
        self.app.new_session(cwd);
    }

    /// Start in a chosen directory without replacing the user's folder scope.
    pub fn new_session_in_folder(&mut self, text: Option<String>) {
        self.app.choose_folder(text, App::new_session);
    }

    pub fn activate(&mut self, uid: u64) {
        if let Some(i) = self.app.tab_index(uid) {
            self.app.activate(i);
        }
    }

    /// Closes the tab (the session keeps running in the gateway; [`Self::reopen`] brings it back).
    pub fn close(&mut self, uid: u64) {
        if let Some(i) = self.app.tab_index(uid) {
            self.app.request_close(i);
        }
    }

    pub fn reopen(&mut self) {
        self.app.reopen_closed();
    }

    pub fn can_reopen(&self) -> bool {
        !self.app.closed.is_empty()
    }

    pub fn active(&self) -> Option<u64> {
        self.app.tabs.get(self.app.active).map(|t| t.uid)
    }

    /// Reuse the immutable projection during pointer movement and streamed text updates.
    pub fn changed_tabs(&self, previous: &[NativeTab]) -> Option<Vec<NativeTab>> {
        let app = &self.app;
        if app.tabs.len() == previous.len()
            && app
                .tabs
                .iter()
                .zip(previous)
                .enumerate()
                .all(|(i, (t, p))| {
                    let activity = t.activity();
                    let info = t.info();
                    t.uid == p.uid
                        && t.target() == &p.target
                        && t.session_path() == p.path.as_deref()
                        && t.cwd == p.cwd
                        && t.label(&app.labels) == p.label
                        && activity.is_busy() == p.busy
                        && t.terminal().is_exited() == p.exited
                        && (activity == Activity::Attention) == p.attention
                        && (t.bell && i != app.active) == p.bell
                        && (t.role != TabRole::Session
                            || t.view() == deck_core::config::SessionView::Terminal)
                            == p.terminal
                        && info.and_then(|i| i.current_model.as_ref()) == p.model.as_ref()
                        && info.and_then(|i| i.current_thinking.as_ref()) == p.thinking.as_ref()
                })
        {
            return None;
        }
        Some(
            app.tabs
                .iter()
                .enumerate()
                .map(|(i, t)| {
                    let activity = t.activity();
                    NativeTab {
                        uid: t.uid,
                        path: t.session_path_owned(),
                        cwd: t.cwd.clone(),
                        label: t.label(&app.labels).to_owned(),
                        busy: activity.is_busy(),
                        exited: t.terminal().is_exited(),
                        attention: activity == Activity::Attention,
                        bell: t.bell && i != app.active,
                        terminal: t.role != TabRole::Session
                            || t.view() == deck_core::config::SessionView::Terminal,
                        target: t.target().clone(),
                        model: t.current_model(),
                        thinking: t.info().and_then(|info| info.current_thinking.clone()),
                    }
                })
                .collect(),
        )
    }

    pub fn status_action_context(&self) -> Option<deck_service::session_actions::ActionCtx> {
        self.app
            .tabs
            .get(self.app.active)
            .filter(|tab| tab.role == TabRole::Session)
            .map(|tab| self.app.action_ctx(tab))
    }

    /// Same file snapshot and live status overlay as the dashboard, fenced to the active path.
    pub fn inspector_agents(
        &self,
        path: &std::path::Path,
    ) -> Option<&crate::agent_model::AgentsView> {
        self.app
            .agents_target
            .as_ref()
            .filter(|target| target.session == path)
            .map(|_| &self.app.agents_view)
    }

    /// Enrich TSP task cards only from the matching foreground session's registry.
    pub fn chat_agent(
        &self,
        path: &std::path::Path,
        snap: &crate::chat_view::snap::Snap,
        node: &crate::chat_view::snap::SNode,
    ) -> Option<&crate::chat_view::AgentMeta> {
        let agents = self.inspector_agents(path)?.metas();
        if agents.is_empty() {
            return None;
        }
        if node.role() == "omp.job.tile" {
            crate::chat_view::tile_agent(agents, node, snap)
        } else {
            crate::chat_view::named_agent(agents, node.str("name")?.trim())
        }
    }

    pub fn bar(&self) -> &crate::statusbar::BarView {
        &self.app.bar_view
    }
    /// The GitHub runs of the active session's branch, if it has any.
    pub fn runs(&self) -> Option<SessionRuns> {
        self.app.runs()
    }

    /// Whether the session's agent gets a message when the runs end.
    pub fn tell_runs(&mut self, target: deck_service::controller::SessionTarget, on: bool) {
        let op = deck_service::gateway::protocol::Mutation::CiTell { target, on };
        self.app.gw.mutate(op, move |app, result| match result {
            Ok(_) if on => app.toasts.success(
                &app.ctx,
                "This session gets a message when the GitHub runs end",
            ),
            Ok(_) => {}
            Err(e) => app.toasts.error(&app.ctx, e),
        });
    }

    pub fn quota(&self) -> Option<String> {
        let (card, which) = crate::statusbar::usage_chip_card(self.bar())?;
        if let Some(label) = which.chip_text(card) {
            return Some(label.into_owned());
        }
        let pills = &card.pages.get(which.page()?)?.pills;
        if pills.is_empty() {
            return None;
        }
        let mut text = String::new();
        for pill in pills {
            if !text.is_empty() {
                text.push_str(" · ");
            }
            text.push_str(&pill.tag);
            text.push(' ');
            text.push_str(&pill.text);
        }
        Some(text)
    }
    pub fn catalog(&self) -> &crate::model_picker::ModelsCache {
        &self.app.models
    }
    pub fn favorites(&self) -> &[String] {
        &self.app.cfg.favorite_models
    }
    pub fn provider(&self) -> Option<&str> {
        self.app
            .cfg
            .model_provider_filter
            .as_deref()
            .filter(|wanted| {
                self.catalog()
                    .providers()
                    .iter()
                    .any(|(name, _)| name == wanted)
            })
    }
    pub fn change_model(&mut self, action: crate::model_picker::PickerAction) {
        self.app.apply_picker_action(action);
    }
    /// See [`crate::model_picker::PickerState::limit_state`].
    pub fn limit_state(
        &self,
        selector: &str,
        limit: crate::model_picker::Limit,
    ) -> Option<&crate::model_picker::LimitState> {
        self.app.picker.limit_state(selector, limit)
    }
    pub fn limit_saving(&self) -> bool {
        self.app.picker.limit_saving()
    }
    pub fn task_model_blocked(&self) -> Option<&'static str> {
        crate::model_picker::task_unavailable(self.app.ctl_link())
    }

    pub fn effective_task_model(&self) -> Option<&str> {
        self.app.picker.task_now(self.catalog(), self.active())
    }
    pub fn task_model(&mut self, model: Option<String>) {
        self.app.set_task_model(model);
    }
    pub fn notices(&mut self) -> impl ExactSizeIterator<Item = crate::Notice<'_>> {
        self.app.toasts.visible(&self.app.ctx)
    }

    pub fn dismiss_notice(&mut self, id: u64) {
        self.app.toasts.dismiss(id);
    }

    pub fn activate_notice(&mut self, id: u64, details: bool) {
        if let Some(click) = self.app.toasts.take(id, details) {
            self.app.handle_toast(click);
        }
    }

    pub fn backend_warning(&self) -> Option<String> {
        self.app.gw.gateway()?.backend_banner.clone()
    }

    pub fn wake_after(&self, delay: Duration) {
        self.app.ctx.request_repaint_after(delay);
    }

    pub fn start_here(&mut self) {
        match self
            .app
            .scope
            .clone()
            .map(Ok)
            .unwrap_or_else(std::env::current_dir)
        {
            Ok(dir) => self.new_session(dir),
            Err(e) => self.app.toasts.error(
                &self.app.ctx,
                format!("Cannot open the working directory: {e}"),
            ),
        }
    }

    /// Apply the same idle limit as the desktop, including low-memory tightening.
    pub fn chat_cache_lifetime(&self) -> Duration {
        let pressure = self.app.gw.gateway().is_some_and(|g| g.memory_pressure);
        Duration::from_secs(self.app.cfg.memory.policy(pressure).cache_secs.into())
    }

    /// The tab's TSP document, for native rendering of the chat.
    pub fn tsp(&self, uid: u64) -> Option<deck_term::TspHandle> {
        self.app
            .tabs
            .iter()
            .find(|t| t.uid == uid)
            .map(|t| t.terminal().tsp())
    }

    // ------------------------------------------------------------------ commands

    /// Sends `cmd` to the session tab `uid` shows, if it still shows `expected` (a replaced
    /// session generation refuses). The command takes the same guarded route as every injected
    /// command: preconditions, draft confirmation and delivery rules.
    /// `Ok` means it entered that route; its
    /// end is reported once by [`Self::take_delivery`].
    pub fn submit(
        &mut self,
        uid: u64,
        expected: &SessionTarget,
        cmd: Command,
    ) -> Result<(), String> {
        let Some(tab) = self.app.tabs.iter().find(|t| t.uid == uid) else {
            return Err("this tab was closed".to_owned());
        };
        if tab.role != TabRole::Session {
            return Err("this tab is not an omp session".to_owned());
        }
        if tab.target() != expected {
            return Err("the session changed since this was written".to_owned());
        }
        if !self.connected() {
            return Err(self.link());
        }
        let target = tab.target().clone();
        let direct = matches!(cmd, Command::SwitchModel { .. } | Command::SetEffort { .. });
        self.app.gw.submit(
            target,
            cmd,
            // A refusal is also the request's end: `done` reports it.
            |app, _key, _accepted| app.ctx.request_repaint(),
            move |app, result| {
                let result = match result {
                    Ok(Done::Submitted(record)) => match record.delivery {
                        Delivery::Delivered => Ok(()),
                        other => Err(not_delivered(app, uid, &other)),
                    },
                    // A change the gateway made over live control without typing anything.
                    Ok(_) if direct => Ok(()),
                    Ok(_) => Err(
                        "Delivery could not be verified. Check the session before sending again."
                            .to_owned(),
                    ),
                    Err(e) => Err(e),
                };
                app.deliveries.push((uid, result));
                app.ctx.request_repaint();
            },
        );
        Ok(())
    }

    /// The ends of the commands submitted since the last call, each exactly once: only a
    /// delivery that the terminal accepted succeeds; a refusal, a declined draft, a cancelled or
    /// uncertain delivery is an error and the caller keeps the user's input.
    pub fn take_delivery(&mut self) -> Vec<(u64, Result<(), String>)> {
        std::mem::take(&mut self.app.deliveries)
    }

    pub fn split(&self) -> Option<&crate::panes::Split> {
        self.app.split_shown().then_some(&self.app.split)
    }
    /// The same, or the split behind the pane that fills the area for now.
    pub fn panes(&self) -> Option<&crate::panes::Split> {
        self.app.split_open().then_some(&self.app.split)
    }
    pub fn split_tab(&mut self, uid: u64, side: crate::Side) {
        if let Some(index) = self.app.tab_index(uid) {
            self.app.split_tab(index, side);
        }
    }

    pub fn place_tab(&mut self, uid: u64, slot: usize) {
        if self.app.split_shown() && self.can_split_tab(uid) && self.app.split.place(uid, slot) {
            self.app.follow_pane_focus();
        }
    }

    pub fn reorder_tab(&mut self, source_uid: u64, target_uid: u64) {
        let (Some(from), Some(to), Some(active)) = (
            self.app.tab_index(source_uid),
            self.app.tab_index(target_uid),
            self.active(),
        ) else {
            return;
        };
        if from == to {
            return;
        }
        let tabs = &mut self.app.tabs;
        if from < to {
            tabs[from..=to].rotate_left(1);
        } else {
            tabs[to..=from].rotate_right(1);
        }
        // No activation: the same session, draft, notifications and pane keep focus.
        if let Some(index) = self.app.tab_index(active) {
            self.app.active = index;
        }
        self.app.dirty = true;
    }

    pub fn drop_target(&self, uid: u64, target: &SessionTarget) -> bool {
        (self.active() == Some(uid) || self.split().is_some_and(|s| s.slot_of(uid).is_some()))
            && self.app.tabs.iter().any(|t| {
                t.uid == uid
                    && t.target() == target
                    && !t.terminal().is_exited()
                    && !t.terminal().input_held()
            })
    }

    pub fn move_focus(&mut self, dir: crate::Dir) {
        if self.app.split_open() && self.app.split.move_focus(dir) {
            self.app.follow_pane_focus();
        }
    }
    pub fn divider(&mut self, index: usize, ratio: f32) {
        if self.app.split_shown() {
            self.app.split.set_divider(index, ratio);
            self.app.dirty = true;
        }
    }
    pub fn pane(&mut self, slot: usize, close: bool) {
        if self.app.split_open() && slot < self.app.split.slots().len() {
            if close {
                self.app.close_pane(slot);
            } else {
                self.app.focus_pane(slot);
            }
        }
    }
    pub fn pane_terminal(&mut self, uid: u64) -> Option<&mut deck_term::Terminal> {
        if self.split()?.slot_of(uid).is_some() {
            self.app
                .tabs
                .iter_mut()
                .find(|t| t.uid == uid)
                .map(|t| t.terminal_mut())
        } else {
            None
        }
    }

    /// Blur the former keyboard owner even after a tab switch removed it from the layout.
    pub fn blur_terminal(&mut self, uid: u64, release: impl FnOnce(&mut deck_term::Terminal)) {
        let term = if super::shell::is_shell_view(uid) {
            self.shell_terminal(uid)
        } else {
            let tab = self.app.tabs.iter_mut().find(|tab| tab.uid == uid);
            tab.map(|tab| tab.terminal_mut())
        };
        if let Some(term) = term {
            release(term);
            term.set_focused(false);
        }
    }

    pub fn terminal_mut(&mut self, uid: u64) -> Option<&mut deck_term::Terminal> {
        self.app
            .tabs
            .get_mut(self.app.active)
            .filter(|tab| tab.uid == uid)
            .map(|tab| tab.terminal_mut())
    }

    pub fn syntax(
        &self,
        cache: &crate::SyntaxCache,
        key: &str,
        generation: u64,
        source: impl FnOnce() -> crate::Source,
    ) -> Option<crate::Hl> {
        cache.get(&self.app.ctx, key, generation, source)
    }

    /// [`Self::syntax`] of a whole file, which may take several generations of the same text.
    pub fn file_syntax(
        &self,
        cache: &crate::SyntaxCache,
        generation: u64,
        source: impl FnOnce() -> crate::Source,
    ) -> Option<crate::Hl> {
        cache.file(&self.app.ctx, "file", generation, source)
    }

    /// A typed command that opens a local screen is not an injected user prompt.
    pub fn redirect_screen(&mut self, screen: crate::chat_view::Redirect) -> bool {
        if screen == crate::chat_view::Redirect::ModelPicker {
            return true;
        }
        self.app.apply_redirect(screen);
        false
    }

    pub fn run_command_id(&mut self, id: &str) {
        self.app.run_gated(id);
    }
    pub fn needs_install(&self) -> bool {
        self.app.gw.is_up() && self.app.gw.gateway().is_some_and(|g| !g.omp_found)
    }
    pub fn completion_screen(&mut self, uid: u64, s: &crate::snap::Snap) -> Option<bool> {
        use crate::chat_view::{events, redirect};
        let editor = s.composer()?;
        if self.active() != Some(uid)
            || !s.can_edit
            || !editor.flag("sendable")
            || !s.holds_keys(&editor.id)
        {
            return None;
        }
        let screen = redirect::command(editor.text(), redirect::popup_item(s))?;
        let len = editor.text().encode_utf16().count() as u32;
        let term = self.terminal_mut(uid)?;
        if term.input_held() || !term.tsp().live() {
            return Some(false);
        }
        if let Err(e) = term.send_tsp(&events::edit(&s.sf, &editor.id, 0, len, "", 0, len)) {
            self.app.toasts.error(&self.app.ctx, e.to_string());
            return Some(false);
        }
        Some(self.redirect_screen(screen))
    }
    pub fn local_screen(&mut self, uid: u64, cmd: &Command) -> Option<bool> {
        let Command::Compose {
            mode: deck_service::inject::ComposeMode::Send,
            text,
            attachments,
        } = cmd
        else {
            return None;
        };
        if !attachments.is_empty() || self.active() != Some(uid) {
            return None;
        }
        let screen = crate::chat_view::redirect::command(text, None)?;
        if screen == crate::chat_view::Redirect::ModelPicker {
            return Some(true);
        }
        self.app.apply_redirect(screen);
        Some(false)
    }

    /// Whether the event was written to omp.
    pub fn chat_event(&mut self, uid: u64, event: deck_tsp::wire::Event) -> bool {
        let Some(term) = self
            .terminal_mut(uid)
            .filter(|term| !term.input_held() && term.tsp().live())
        else {
            return false;
        };
        match term.send_tsp(&event) {
            Ok(()) => true,
            Err(error) => {
                self.app.toasts.error(&self.app.ctx, error.to_string());
                false
            }
        }
    }

    pub fn changes(&self) -> Option<&crate::changes_view::ViewState> {
        let a = &self.app;
        (a.changes.open && a.changes_available() && !a.dash.open).then_some(&a.changes.view)
    }

    /// The pages the active session's browser has open; none while the setting is off.
    pub fn browser_pages(&self) -> &[deck_core::ctl::browser::BrowserPage] {
        self.app.browser_pages()
    }

    /// `None` while the browser panel is closed.
    pub fn browser(&self) -> Option<crate::app::browser::BrowserPanel<'_>> {
        self.app.browser_panel()
    }

    /// `None` while the Files panel is closed.
    pub fn files(&self) -> Option<&crate::files::FilesView> {
        self.app.files_view()
    }

    pub fn files_query(&mut self, query: crate::files::FilesQuery) {
        self.app.files_query(query);
    }

    /// Shows a file of the panel's folder at a line (from 1).
    pub fn files_show(&mut self, path: &str, line: Option<u32>) {
        self.app.files_show(path, line);
    }

    /// Shows any file in the Files panel.
    pub fn show_file(&mut self, path: std::path::PathBuf, line: Option<u32>) {
        self.app.show_file(path, line);
    }

    /// Shows the file a link names: `file:///p/x.rs`, or a name like `docs/guide.md` seen from the
    /// active tab's folder.
    pub fn show_file_link(&mut self, url: &str) {
        self.app.show_file_link(url);
    }

    /// Opens a typed place like `src/app.rs:12`; false when there is no such file.
    pub fn files_go(&mut self, text: &str) -> bool {
        self.app.files_go(text)
    }

    /// The open file (`true`) or the results.
    pub fn files_reading(&mut self, reading: bool) {
        self.app.files_reading(reading);
    }

    /// The first line on screen of the open file, for the way back to it.
    pub fn files_at(&mut self, line: u32) {
        self.app.files_at(line);
    }

    pub fn files_pin(&mut self, pinned: bool) {
        self.app.files_pin(pinned);
    }

    /// Opens the shown file with the desktop's program for it.
    pub fn files_external(&mut self) {
        self.app.files_external();
    }

    /// Shows the open file in the file manager.
    pub fn files_reveal(&mut self) {
        self.app.files_reveal();
    }

    pub fn files_copy_path(&mut self) {
        self.app.files_copy_path();
    }

    /// Goes to the open file's diff in the Changes panel.
    pub fn files_changes(&mut self) {
        self.app.files_changes();
    }

    /// Neither pictures nor file changes are needed while no side panel is on screen.
    pub fn side_hidden(&mut self, hidden: bool) {
        self.app.browser_hidden(hidden);
        self.app.files_hidden(hidden);
    }

    /// The newest picture of the shown page (JPEG as base64), once.
    pub fn browser_picture(&mut self) -> Option<String> {
        self.app.browser_picture()
    }

    pub fn browser_pick(&mut self, page: String) {
        self.app.browser_pick(page);
    }

    pub fn browser_act(&mut self, act: deck_core::ctl::browser::BrowserAct) {
        self.app.browser_act(act);
    }

    /// Opens the typed address in the shown page; false when it is none.
    pub fn browser_open(&mut self, address: &str) -> bool {
        self.app.browser_open(address)
    }

    /// Opens the window the page wanted in this page (`here`) or the user's own browser, or
    /// neither.
    pub fn browser_popup(&mut self, here: Option<bool>) {
        self.app.browser_popup(here);
    }

    pub fn browser_external(&self) {
        self.app.browser_external();
    }

    pub fn browser_copy_url(&mut self) {
        self.app.browser_copy_url();
    }

    pub fn changes_action(&mut self, action: crate::changes_view::ChangesAction) {
        if self.changes().is_some() {
            self.app.apply_changes_action(action);
        }
    }

    /// The shown file is marked and the user wants to go on: true once.
    pub fn take_changes_advance(&mut self) -> bool {
        self.changes().is_some() && self.app.changes.view.take_advance()
    }

    /// Saves a new comment at `loc`, or the text of comment `id`, in the review of `root`.
    pub fn save_comment(
        &mut self,
        root: &std::path::Path,
        loc: Option<crate::review::Loc>,
        id: Option<u64>,
        body: String,
    ) -> SaveSlot {
        use deck_service::review::saved::ReviewEdit;
        let edit = match id {
            Some(id) => ReviewEdit::Body { id, body },
            None => ReviewEdit::Add { loc, body },
        };
        self.app.save_comment(root, edit)
    }

    /// Commits what the Changes panel shows as staged.
    pub fn commit_staged(&mut self, message: String) -> SaveSlot {
        self.app.commit_staged(message)
    }

    pub fn remove_comment(&mut self, id: u64) {
        self.app.remove_comments(vec![id]);
    }

    pub fn note(&mut self, text: impl Into<String>) {
        self.app.toasts.info(&self.app.ctx, text);
    }

    pub fn backup_restore_confirmation(&self) -> Option<&crate::confirm::Confirm> {
        match self.app.confirm.as_ref()? {
            (question, super::PendingConfirm::RestoreBackup(_)) => Some(question),
            _ => None,
        }
    }

    pub fn confirmation(&self) -> Option<(&crate::confirm::Confirm, Option<&str>)> {
        let (question, pending) = self.app.confirm.as_ref()?;
        let draft = match pending {
            super::PendingConfirm::ClearDraft { draft, .. } => Some(draft.as_str()),
            _ => None,
        };
        Some((question, draft))
    }

    pub fn renaming(&self) -> bool {
        matches!(
            self.app.dialog,
            Some(super::bar::ActionDialog::Rename { .. })
        )
    }
    pub fn action_prompt(&self) -> Option<(&'static str, &str, bool)> {
        use super::bar::ActionDialog::*;
        Some(match self.app.dialog.as_ref()? {
            Handoff { focus, .. } => ("Hand off to a fresh context", focus, true),
            CompactFocus { focus, .. } => ("Compact with focus", focus, false),
            Rename { title, .. } => ("Rename session", title, false),
        })
    }
    pub fn action_answer(&mut self, value: Option<&str>) {
        use super::bar::ActionDialog::*;
        if let Some(text) = value {
            let Some(dialog) = &mut self.app.dialog else {
                return;
            };
            if !matches!(dialog, Handoff { .. }) && text.trim().is_empty() {
                return;
            }
            match dialog {
                Handoff { focus, .. } | CompactFocus { focus, .. } => text.clone_into(focus),
                Rename { title, .. } => text.replace(['\r', '\n'], " ").clone_into(title),
            }
        }
        self.app.answer_action(value.is_some());
    }

    pub fn confirm(&mut self, approved: bool) {
        self.app.answer_confirm(approved);
    }

    /// Opens a link out of a session: a session link here, any other one with the desktop.
    pub fn open_terminal_link(&mut self, url: &str) {
        match deck_core::links::session_of(url) {
            Some(id) => self.open_session_link(id.to_owned()),
            None => self.app.open_external(url.to_owned()),
        }
    }

    /// Shows the session with this id, if it is on this computer.
    pub fn open_session_link(&mut self, id: String) {
        self.app.open_session_link(id, None);
    }

    pub fn terminal_link_copied(&mut self) {
        self.app.toasts.success(&self.app.ctx, "Copied link");
    }

    pub fn terminal_size(&self) -> f32 {
        self.app.cfg.font_size
    }

    /// Same live sessions, attribution and ordering as the desktop sidebar.
    pub fn dock_count(&mut self) -> usize {
        if self.running().is_none() {
            return 0;
        }
        self.app.progress_index.refresh(self.app.gw.controllers());
        self.app.dock.rows.len()
    }

    pub fn dock_ranks(&self) -> &std::collections::HashMap<(usize, usize), usize> {
        &self.app.dock.ranks
    }

    pub fn dock_row(&self, index: usize) -> Option<DockSession<'_>> {
        let row = self.app.dock.rows.get(index)?;
        Some(DockSession {
            name: &row.name,
            tab: row.tab,
            location: row.loc,
        })
    }

    pub fn progress_badge(
        &self,
        path: Option<&std::path::Path>,
        name: Option<&str>,
    ) -> Option<String> {
        let index = &self.app.progress_index;
        path.and_then(|p| index.of_path(p))
            .or_else(|| name.and_then(|n| index.of_name(n)))
            .and_then(crate::progress_view::counts_text)
    }

    pub fn library_layout(&self) -> &str {
        &self.app.cfg.library_layout
    }

    pub fn save_library_layout(&mut self, value: String) {
        if self.app.cfg.library_layout != value {
            self.app.cfg.library_layout = value;
            self.app.dirty = true;
        }
    }

    pub fn set_sidebar_width(&mut self, width: f32) {
        let width = width.clamp(220., 600.);
        if self.app.cfg.sidebar_width != width {
            self.app.cfg.sidebar_width = width;
            self.app.dirty = true;
        }
    }

    pub fn set_dock(&mut self, collapsed: bool, height: f32) {
        let cfg = &mut self.app.cfg;
        if cfg.running_dock_collapsed != collapsed || (cfg.running_dock_height - height).abs() > 1.
        {
            cfg.running_dock_collapsed = collapsed;
            cfg.running_dock_height = height;
            self.app.dirty = true;
        }
    }

    pub fn can_split_tab(&self, uid: u64) -> bool {
        self.app.tabs.iter().any(|t| t.pane_uid() == Some(uid))
    }

    pub fn can_switch_tab(&self, uid: u64, view: deck_core::config::SessionView) -> bool {
        self.app.tab_index(uid).is_some_and(|i| {
            crate::sidebar::view_switch_reason(&self.app.tabs[i], view, self.app.host_available())
                .is_none()
        })
    }

    pub fn sidebar_action(&mut self, action: crate::sidebar::SidebarAction) {
        if let Some(reason) = self.sidebar_blocked(&action) {
            self.app.toasts.error(&self.app.ctx, reason);
            return;
        }
        self.app.apply_sidebar_action(action);
    }

    pub fn answer(
        &mut self,
        target: SessionTarget,
        request: u64,
        answer: deck_service::ui_answer::UiAnswer,
    ) {
        self.app
            .apply_needs_you_action(crate::needs_you::Action::Answer {
                target,
                request,
                answer,
            });
    }

    /// Go to the next session that waits for the user, longest wait first. `None` when there is
    /// none; `true` when it is the one on screen, with a question for the Decision center.
    pub fn next_waiting(&mut self) -> Option<bool> {
        let controllers = self.app.gw.controllers();
        let rows = crate::needs_you_model::waiting(
            controllers
                .as_deref()
                .map(Vec::as_slice)
                .unwrap_or_default(),
        );
        let current = self.app.tabs.get(self.app.active).map(|t| t.target());
        let Some(next) = crate::needs_you_model::next_waiting(&rows, current) else {
            self.note("No session is waiting for you");
            return None;
        };
        if Some(&next.controller.target) == current {
            self.note("Only this session is waiting for you");
            return Some(next.ui.is_some());
        }
        let target = next.controller.target.clone();
        self.show_target(target);
        Some(false)
    }

    pub fn show_target(&mut self, target: SessionTarget) {
        self.app
            .apply_needs_you_action(crate::needs_you::Action::Open(target));
    }
}

/// Why a command that was accepted never reached omp's composer, in the user's words.
fn not_delivered(app: &App, uid: u64, delivery: &Delivery) -> String {
    match delivery {
        Delivery::Refused(Refusal::NoBracketedPaste) => {
            "omp has not enabled bracketed paste".to_owned()
        }
        Delivery::Refused(Refusal::Precondition(_)) => {
            "omp is not idle — try again when it finishes".to_owned()
        }
        Delivery::Refused(Refusal::DialogOpen) => app
            .viewing_refusal_of_tab(uid)
            .unwrap_or_else(|| "Close omp's open dialog first".to_owned()),
        Delivery::Declined => "declined: omp's composer holds a draft".to_owned(),
        Delivery::Aborted => "cancelled: omp started working".to_owned(),
        Delivery::Stalled => "cancelled: omp did not show it in time".to_owned(),
        Delivery::Cancelled(why) => format!("cancelled ({why:?})"),
        Delivery::Unobserved => "it may not have reached omp — check the session".to_owned(),
        Delivery::Queued | Delivery::AwaitingConfirm { .. } | Delivery::Writing => {
            "it did not finish".to_owned()
        }
        Delivery::Delivered => String::new(),
    }
}
