//! The user's own shells under the conversation: which folder the panel follows, the shells
//! running there, and this window's views of them.
//!
//! The shells belong to the session host ([`deck_core::shell`]), not to this window or the
//! gateway: hiding the panel, quitting and crashing leave them running. Only a shell on screen
//! has a view; everything that asks a host runs on worker threads.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use deck_core::platform::ShellJob;
use deck_core::sessions::abbreviate_home;
use deck_core::shell::{self, ShellInfo, Shells};
use deck_service::host_remote::HostRemote;
use deck_term::Terminal;

use super::changes::target_of;
use super::native_host::Desktop;
use super::{App, PendingConfirm};
use crate::confirm::Confirm;

/// How often the running shells are looked up while the panel is open, and while it is not but
/// there are some.
const POLL_OPEN: Duration = Duration::from_secs(3);
const POLL_KNOWN: Duration = Duration::from_secs(15);
/// A view that has been out of sight for this long is given up; the shell runs on.
const DETACH_AFTER: Duration = Duration::from_secs(60);
/// A new shell that fails within this time stays on screen: its output says why.
const FAILED_START: Duration = Duration::from_secs(3);
/// A folder followed for less than this may still be on its way to the tab's real one (the
/// gateway reports the worktree an agent works in a moment after a tab switch).
const SETTLED: Duration = Duration::from_secs(5);
/// View ids start here, apart from the tabs' ids.
const VIEWS: u64 = 1 << 63;

const NEED_FOLDER: &str = "Open a session or folder first";
const NO_HOST: &str = "The program that keeps shells running (omp-deck-host) is missing. Install OmpDeck again to get it back.";

/// Something the window does for the panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellWish {
    /// Give the shell the keyboard.
    Focus,
    /// Open the search field.
    Search,
}

/// What became of the shell on screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellState {
    Live,
    /// Another window took it over; it runs on there.
    Taken,
    /// The connection to it broke; it still runs.
    Lost,
    /// It is over. What it printed can be read until it is closed.
    Ended,
}

/// One shell in the panel's header or the list of those elsewhere.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellTab {
    pub name: String,
    /// What it runs, else its program (numbered when the folder has several idle ones).
    pub label: String,
    pub program: String,
    /// The folder it was started in, and the one it is in now when that is another.
    pub dir: String,
    pub now: Option<String>,
    pub job: Option<ShellJob>,
    pub shown: bool,
    /// Started in the folder the panel follows.
    pub here: bool,
}

/// What the panel shows.
pub struct ShellPanel<'a> {
    /// The folder it follows; `None` without a tab or folder.
    pub folder: Option<&'a Path>,
    /// The folder's shells, then one of another folder if that is the one on screen.
    pub tabs: Vec<ShellTab>,
    /// The other folders' shells.
    pub elsewhere: Vec<ShellTab>,
    /// The view on screen; `None` for a folder without a shell.
    pub shown: Option<(u64, ShellState)>,
    /// A shell is being looked for or started.
    pub waiting: bool,
    pub problem: Option<&'a str>,
}

struct View {
    id: u64,
    term: Terminal,
    last_shown: Instant,
}

struct Entry {
    name: String,
    /// `None` until its host answered once.
    info: Option<ShellInfo>,
    view: Option<View>,
    /// When this window started it.
    started: Option<Instant>,
    /// It ran when the shells were last looked up.
    listed: bool,
}

impl Entry {
    fn is_in(&self, dir: &Path) -> bool {
        self.info.as_ref().is_some_and(|i| i.dir == dir)
    }

    fn state(&self) -> ShellState {
        match &self.view {
            Some(v) if v.term.is_displaced() => ShellState::Taken,
            Some(v) if v.term.is_lost() && self.listed => ShellState::Lost,
            Some(v) if v.term.is_exited() => ShellState::Ended,
            _ => ShellState::Live,
        }
    }
}

/// A shell on its way to the screen.
struct Start {
    name: String,
    dir: PathBuf,
    /// [`ShellUi::steps`] when it was asked for.
    step: u64,
    /// Another shell of its folder was picked since.
    passed: bool,
}

struct Folder {
    dir: PathBuf,
    /// The tab it belongs to.
    uid: Option<u64>,
    since: Instant,
}

pub(super) struct ShellUi {
    /// `None` when this profile's shells have no namespace (never in practice).
    shells: Option<Shells>,
    pub(super) open: bool,
    height: f32,
    /// Oldest first.
    entries: Vec<Entry>,
    folder: Option<Folder>,
    /// The shell last picked in each folder.
    picked: HashMap<PathBuf, String>,
    /// A shell of another folder that is shown instead of this one's.
    elsewhere: Option<String>,
    /// The shells are being looked up, and when they last were.
    listing: bool,
    listed_at: Option<Instant>,
    /// Counts the shells that went away here: an older list still has them.
    epoch: u64,
    /// The panel was opened here: start a shell unless the next list has one.
    wanted: Option<PathBuf>,
    /// At most one for a folder.
    starting: Vec<Start>,
    /// Counts what the user did that leaves a shell asked for before out of sight: another tab,
    /// another shell, the panel hidden.
    steps: u64,
    problem: Option<String>,
    /// The panel was open when the app was last closed.
    restore: bool,
    wish: Option<ShellWish>,
    next_view: u64,
}

impl ShellUi {
    pub(super) fn new(host_namespace: &str, saved: deck_core::config::ShellPanel) -> ShellUi {
        ShellUi {
            shells: Shells::new(host_namespace)
                .inspect_err(|e| log::warn!("shells are not available: {e}"))
                .ok(),
            open: false,
            height: saved.height,
            entries: Vec::new(),
            folder: None,
            picked: HashMap::new(),
            elsewhere: None,
            listing: false,
            listed_at: None,
            epoch: 0,
            wanted: None,
            starting: Vec::new(),
            steps: 0,
            problem: None,
            restore: saved.open,
            wish: None,
            next_view: VIEWS,
        }
    }

    pub(super) fn search(&mut self) {
        self.wish = Some(ShellWish::Search);
    }

    pub(super) fn restyle(&mut self, theme: deck_term::TermTheme) {
        for view in self.entries.iter_mut().filter_map(|e| e.view.as_mut()) {
            view.term.set_theme(theme);
        }
    }

    fn entry(&mut self, name: &str) -> Option<&mut Entry> {
        self.entries.iter_mut().find(|e| e.name == name)
    }

    fn dir(&self) -> Option<&Path> {
        self.folder.as_ref().map(|f| &*f.dir)
    }

    /// The followed folder's shells.
    fn here(&self) -> impl Iterator<Item = &Entry> {
        let dir = self.dir();
        self.entries
            .iter()
            .filter(move |e| dir.is_some_and(|d| e.is_in(d)))
    }

    /// The shell the panel is on: one picked elsewhere, else the folder's last picked one, else
    /// its newest.
    fn current(&self) -> Option<&Entry> {
        let named = |name: &String| self.entries.iter().find(|e| e.name == *name);
        if let Some(e) = self.elsewhere.as_ref().and_then(named) {
            return Some(e);
        }
        let dir = self.dir()?;
        self.picked
            .get(dir)
            .and_then(named)
            .filter(|e| e.is_in(dir))
            .or_else(|| self.here().last())
    }

    /// The user goes to shell `name`.
    fn pick(&mut self, name: &str) {
        self.steps += 1;
        if let Some(e) = self.entries.iter().find(|e| e.name == name) {
            for start in self.starting.iter_mut().filter(|s| e.is_in(&s.dir)) {
                start.passed = true;
            }
        }
        self.select(name);
    }

    /// Notes that shell `name` is asked for in `dir`. False when one is on its way there already:
    /// that one is what the user gets.
    fn begin(&mut self, name: &str, dir: &Path) -> bool {
        self.wanted = None;
        self.problem = None;
        if self.wait_again(dir) {
            return false;
        }
        self.starting.push(Start {
            name: name.to_owned(),
            dir: dir.to_path_buf(),
            step: self.steps,
            passed: false,
        });
        true
    }

    /// The user is back at a folder whose shell is still on its way. False without one.
    fn wait_again(&mut self, dir: &Path) -> bool {
        let Some(start) = self.starting.iter_mut().find(|s| s.dir == dir) else {
            return false;
        };
        start.step = self.steps;
        true
    }

    /// Whether the user still waits for `start` where it was asked for.
    fn awaits(&self, start: &Start) -> bool {
        self.open && start.step == self.steps
    }

    /// Whether the next shell on screen is on its way.
    fn waits(&self) -> bool {
        let dir = self.dir();
        let mut starting = self.starting.iter();
        self.wanted.is_some() || starting.any(|s| self.awaits(s) || dir == Some(&*s.dir))
    }

    fn end_start(&mut self, name: &str) -> Option<Start> {
        let i = self.starting.iter().position(|s| s.name == name)?;
        Some(self.starting.remove(i))
    }

    /// The shell asked for with [`Self::begin`] is there. It comes on screen only when the user
    /// did not go on to something else; its own folder shows it the next time.
    fn arrive(&mut self, entry: Entry) {
        let name = entry.name.clone();
        self.entries.push(entry);
        let Some(start) = self.end_start(&name) else {
            return;
        };
        if self.awaits(&start) {
            self.select(&name);
        }
        if !start.passed {
            self.picked.insert(start.dir, name);
        }
    }

    /// It could not be started. The reason, unless the panel can show it where the user waits.
    fn fail(&mut self, name: &str, why: String) -> Option<String> {
        let start = self.end_start(name)?;
        if self.awaits(&start) {
            self.problem = Some(why);
            return None;
        }
        Some(format!(
            "The shell in {} could not be started: {why}",
            abbreviate_home(&start.dir)
        ))
    }

    fn select(&mut self, name: &str) {
        self.elsewhere = None;
        let dir = self.dir().map(Path::to_path_buf);
        let Some(e) = self.entries.iter().find(|e| e.name == name) else {
            return;
        };
        match dir.filter(|d| e.is_in(d)) {
            Some(dir) => {
                self.picked.insert(dir, name.to_owned());
            }
            None => self.elsewhere = Some(name.to_owned()),
        }
    }

    /// Follows the folder of the active tab. When the folder changes under a tab the user stays
    /// on (its agent moved into a worktree), the shell on screen stays there too.
    fn follow(&mut self, folder: Option<(Option<u64>, PathBuf)>, now: Instant) {
        let Some((uid, dir)) = folder else {
            self.steps += u64::from(self.folder.take().is_some());
            self.elsewhere = None;
            return;
        };
        let before = self.folder.as_ref();
        let moved = before.is_none_or(|f| f.dir != dir);
        let same_tab = before.is_some_and(|f| f.uid == uid);
        if !moved && same_tab {
            return;
        }
        if !same_tab || uid.is_none() {
            self.steps += 1;
        }
        let settled = before.is_some_and(|f| now.duration_since(f.since) >= SETTLED);
        let stays = (moved && same_tab && settled)
            .then(|| self.current().map(|e| e.name.clone()))
            .flatten();
        self.folder = Some(Folder {
            dir,
            uid,
            since: now,
        });
        if moved {
            self.elsewhere = None;
            self.problem = None;
        }
        if let Some(name) = stays {
            self.select(&name);
        }
    }

    /// Takes a fresh list; returns the shells that are gone.
    fn merge(&mut self, list: Vec<(String, Option<ShellInfo>)>) -> Vec<String> {
        for e in &mut self.entries {
            e.listed = false;
        }
        for (name, info) in list {
            match self.entry(&name) {
                Some(e) => {
                    e.listed = true;
                    // A host too busy to answer: the last facts stand.
                    if info.is_some() {
                        e.info = info;
                    }
                }
                None => self.entries.push(Entry {
                    name,
                    info,
                    view: None,
                    started: None,
                    listed: true,
                }),
            }
        }
        // A view knows better than the list, which may be older than the shell.
        self.entries
            .iter()
            .filter(|e| !e.listed && e.view.as_ref().is_none_or(|v| v.term.is_displaced()))
            .map(|e| e.name.clone())
            .collect()
    }

    /// Forgets a shell that is over. True when it was the one on screen and its folder has no
    /// other, nor one on its way: then there is nothing left to show.
    fn remove(&mut self, name: &str) -> bool {
        let shown = self.current().is_some_and(|e| e.name == name);
        let before = self.entries.len();
        self.entries.retain(|e| e.name != name);
        if self.entries.len() == before {
            return false;
        }
        self.epoch += 1;
        self.picked.retain(|_, picked| picked != name);
        self.elsewhere.take_if(|e| e == name);
        shown && self.current().is_none() && !self.waits()
    }

    fn tabs(&self) -> (Vec<ShellTab>, Vec<ShellTab>) {
        let shown = self.current().map(|e| &*e.name);
        let dir = self.dir();
        let idle = self.here().filter(|e| job_of(e).is_none()).count();
        let mut number = 0;
        let (mut tabs, mut elsewhere) = (Vec::new(), Vec::new());
        for e in &self.entries {
            let here = dir.is_some_and(|d| e.is_in(d));
            let shown = shown == Some(&*e.name);
            let program = e
                .info
                .as_ref()
                .map_or_else(|| "not responding".to_owned(), |i| i.program.clone());
            let label = match job_of(e) {
                Some(job) => job.command.clone(),
                None if here && idle > 1 => {
                    number += 1;
                    format!("{program} {number}")
                }
                None => program.clone(),
            };
            let tab = ShellTab {
                name: e.name.clone(),
                label,
                program,
                dir: e
                    .info
                    .as_ref()
                    .map(|i| abbreviate_home(&i.dir))
                    .unwrap_or_default(),
                now: e
                    .info
                    .as_ref()
                    .and_then(|i| i.now.as_deref())
                    .map(abbreviate_home),
                job: job_of(e).cloned(),
                shown,
                here,
            };
            if here || shown {
                tabs.push(tab);
            } else {
                elsewhere.push(tab);
            }
        }
        tabs.sort_by_key(|t| !t.here);
        (tabs, elsewhere)
    }
}

/// What is lost with a shell, as its host answered just now; `None` when it only waits at its
/// prompt or is over.
fn end_warning(info: deck_host::Result<Option<ShellInfo>>) -> Option<String> {
    match info {
        Ok(info) => {
            let info = info?;
            Some(format!(
                "This is still running in {} and is stopped with it:\n\n{}",
                abbreviate_home(&info.dir),
                info.job?.command
            ))
        }
        Err(e) => Some(format!(
            "OmpDeck cannot tell whether something still runs in it ({e}). Whatever does is stopped with it."
        )),
    }
}

fn job_of(e: &Entry) -> Option<&ShellJob> {
    e.info.as_ref()?.job.as_ref()
}

impl App {
    /// The folder of the active tab as the Changes panel sees it, else the focused folder.
    fn shell_folder(&self) -> Option<(Option<u64>, PathBuf)> {
        target_of(self)
            .map(|(uid, dir)| (Some(uid), dir))
            .or_else(|| self.scope.clone().map(|dir| (None, dir)))
    }

    /// Why the panel cannot open.
    pub(super) fn shell_blocked(&self) -> Option<&'static str> {
        self.shell_folder().is_none().then_some(NEED_FOLDER)
    }

    /// Whether a shell known here was started in `dir` or below it.
    pub(super) fn has_shell_in(&self, dir: &Path) -> bool {
        self.shell
            .entries
            .iter()
            .any(|e| e.info.as_ref().is_some_and(|i| i.dir.starts_with(dir)))
    }

    /// Why nothing can be done with the shell on screen.
    pub(super) fn shell_missing(&self) -> Option<&'static str> {
        (!self.shell.open || self.shell.current().is_none()).then_some("Open a shell first")
    }

    /// Opens the panel by hand: with the folder's shell, or a new one when it has none.
    pub(super) fn open_shell_panel(&mut self) {
        let folder = self.shell_folder();
        let Some((_, dir)) = folder.clone() else {
            self.toasts.info(&self.ctx, NEED_FOLDER);
            return;
        };
        self.close_dashboard();
        self.shell.follow(folder, Instant::now());
        self.show_shell_panel(true);
        self.shell.wish = Some(ShellWish::Focus);
        if !self.shell.wait_again(&dir) && self.shell.current().is_none() {
            self.shell.wanted = Some(dir);
            self.list_shells();
        }
    }

    pub(super) fn show_shell_panel(&mut self, open: bool) {
        self.shell.restore = false;
        if !open {
            self.shell.steps += 1;
            self.shell.wanted = None;
            self.shell.wish = None;
        }
        self.shell.open = open;
        self.save_shell_panel();
        self.ctx.request_repaint();
    }

    fn save_shell_panel(&mut self) {
        let now = deck_core::config::ShellPanel {
            open: self.shell.open,
            height: self.shell.height,
        };
        if self.cfg.shell_panel != now {
            self.cfg.shell_panel = now;
            self.dirty = true;
        }
    }

    /// Another shell in the folder the panel follows.
    pub(super) fn new_shell(&mut self) {
        let folder = self.shell_folder();
        let Some((_, dir)) = folder.clone() else {
            self.toasts.info(&self.ctx, NEED_FOLDER);
            return;
        };
        self.close_dashboard();
        self.shell.follow(folder, Instant::now());
        self.show_shell_panel(true);
        // The panel has the keyboard while the shell is on its way. It is not asked for again
        // when the shell is there: the user may be typing elsewhere by then.
        self.shell.wish = Some(ShellWish::Focus);
        self.start_shell(dir);
    }

    fn start_shell(&mut self, dir: PathBuf) {
        let name = shell::new_name(SystemTime::now());
        if !self.shell.begin(&name, &dir) {
            return;
        }
        self.gw.native(
            move || {
                let spec = if deck_host::daemon_exe().is_none() {
                    Err(NO_HOST.to_owned())
                } else {
                    shell::spec(&name, &dir).map_err(|e| e.to_string())
                };
                (name, spec)
            },
            |app, (name, spec)| {
                match spec {
                    Ok(spec) => app.on_shell_spec(spec),
                    Err(why) => {
                        if let Some(why) = app.shell.fail(&name, why) {
                            app.toasts.error(&app.ctx, why);
                        }
                    }
                }
                app.ctx.request_repaint();
            },
        );
    }

    fn on_shell_spec(&mut self, spec: deck_host::SessionSpec) {
        let Some(shells) = &self.shell.shells else {
            return;
        };
        let info = ShellInfo {
            name: spec.name.clone(),
            dir: spec.cwd.clone(),
            now: None,
            program: spec
                .program
                .file_stem()
                .map_or_else(String::new, |s| s.to_string_lossy().into_owned()),
            started: SystemTime::now(),
            job: None,
        };
        let name = spec.name.clone();
        let remote = HostRemote::new_shell(shells.namespace().clone(), spec);
        let view = self.shell_view(remote);
        self.shell.arrive(Entry {
            name,
            info: Some(info),
            view: Some(view),
            started: Some(Instant::now()),
            listed: false,
        });
    }

    fn shell_view(&mut self, remote: HostRemote) -> View {
        let term = Terminal::connect(Box::new(remote), self.term_options(), self.ctx.wake());
        self.shell.next_view += 1;
        View {
            id: self.shell.next_view,
            term,
            last_shown: Instant::now(),
        }
    }

    /// Looks the running shells up on a worker, unless one is at it.
    fn list_shells(&mut self) {
        let Some(shells) = self.shell.shells.clone() else {
            return;
        };
        if std::mem::replace(&mut self.shell.listing, true) {
            return;
        }
        let epoch = self.shell.epoch;
        self.gw.native(
            move || shells.list(),
            move |app, list| {
                app.shell.listing = false;
                if app.shell.epoch != epoch {
                    // One of them ended meanwhile.
                    app.list_shells();
                    return;
                }
                app.shell.listed_at = Some(Instant::now());
                let wanted = app.shell.wanted.take();
                let list = match list {
                    Ok(list) => list,
                    Err(e) => {
                        // What was known stands; another shell may be running in the folder.
                        log::warn!("looking up the running shells: {e}");
                        if wanted.is_some() {
                            app.shell.problem =
                                Some(format!("The running shells could not be looked up: {e}"));
                            app.ctx.request_repaint();
                        }
                        return;
                    }
                };
                for name in app.shell.merge(list) {
                    app.shell_gone(&name);
                }
                if let Some(dir) = wanted
                    && app.shell.open
                    && app.shell.dir() == Some(&*dir)
                    && app.shell.current().is_none()
                {
                    app.start_shell(dir);
                }
            },
        );
    }

    fn shell_gone(&mut self, name: &str) {
        if self.shell.remove(name) && self.shell.open {
            self.show_shell_panel(false);
        }
        self.ctx.request_repaint();
    }

    /// Ends a shell the user is done with; asks first while something runs in it.
    pub(super) fn request_end_shell(&mut self, name: String) {
        let ended = self
            .shell
            .entry(&name)
            .is_none_or(|e| e.state() == ShellState::Ended);
        if ended {
            self.shell_gone(&name);
            return;
        }
        let Some(shells) = self.shell.shells.clone() else {
            return;
        };
        // What it runs right now, not at the last look.
        self.gw.native(
            move || (shells.get(&name), name),
            |app, (info, name)| {
                let Some(body) = end_warning(info) else {
                    app.end_shell(name);
                    return;
                };
                app.confirm = Some((
                    Confirm {
                        title: "End this shell?".to_owned(),
                        body,
                        confirm_label: "End shell".to_owned(),
                        danger: true,
                    },
                    PendingConfirm::EndShell { name },
                ));
                app.ctx.request_repaint();
            },
        );
    }

    pub(super) fn request_end_shown_shell(&mut self) {
        if let Some(name) = self.shell.current().map(|e| e.name.clone()) {
            self.request_end_shell(name);
        }
    }

    pub(super) fn end_shell(&mut self, name: String) {
        let Some(shells) = self.shell.shells.clone() else {
            return;
        };
        self.gw.native(
            move || (shells.end(&name), name),
            |app, (result, name)| match result {
                Ok(()) => app.shell_gone(&name),
                Err(e) => app
                    .toasts
                    .error(&app.ctx, format!("The shell could not be ended: {e}")),
            },
        );
    }

    /// Per tick: exits, the folder followed, the views on screen and the next look-up.
    pub(super) fn drive_shell(&mut self) {
        if self.shell.shells.is_none() {
            return;
        }
        let now = Instant::now();
        self.poll_shells();
        let known = !self.shell.entries.is_empty();
        if self.shell.open || self.shell.restore || known {
            let folder = self.shell_folder();
            self.shell.follow(folder, now);
        }
        if self.shell.restore {
            self.restore_shell_panel(now);
        }
        self.attach_shells(now);

        let every = match (self.shell.open, known) {
            (true, _) => POLL_OPEN,
            (false, true) => POLL_KNOWN,
            // Once at the start.
            (false, false) => match self.shell.listed_at {
                None => Duration::ZERO,
                Some(_) => return,
            },
        };
        if self.shell.listing {
            return;
        }
        let due = self
            .shell
            .listed_at
            .map_or(Duration::ZERO, |at| every.saturating_sub(at.elapsed()));
        if due.is_zero() {
            self.list_shells();
        } else {
            self.ctx.request_repaint_after(due);
        }
    }

    fn poll_shells(&mut self) {
        let mut gone = Vec::new();
        for e in &mut self.shell.entries {
            let Some(view) = &mut e.view else {
                continue;
            };
            let Some(code) = view.term.poll().exited else {
                continue;
            };
            if view.term.is_lost() {
                // Whether it still runs is asked at once.
                self.shell.listed_at = None;
                continue;
            }
            let failed = code != 0 && e.started.is_some_and(|at| at.elapsed() < FAILED_START);
            if !failed {
                gone.push(e.name.clone());
            }
        }
        for name in gone {
            self.shell_gone(&name);
        }
    }

    /// The panel was open at the last exit: it comes back when the folder still has a shell. No
    /// shell is started for it.
    fn restore_shell_panel(&mut self, now: Instant) {
        if self.shell.listed_at.is_none() || self.restoring_tabs() || !self.gw.is_up() {
            return;
        }
        if self.shell.here().next().is_some() {
            self.show_shell_panel(true);
        } else if self
            .shell
            .folder
            .as_ref()
            .is_none_or(|f| now.duration_since(f.since) >= SETTLED)
        {
            self.show_shell_panel(false);
        }
    }

    /// The shell on screen has a view; one that is long out of sight loses it.
    fn attach_shells(&mut self, now: Instant) {
        let shown = self
            .shell
            .open
            .then(|| self.shell.current().map(|e| e.name.clone()))
            .flatten();
        let covered = self.dash.open;
        let mut over = Vec::new();
        for e in &mut self.shell.entries {
            let on_screen = shown.as_deref() == Some(&*e.name);
            let Some(view) = &mut e.view else {
                continue;
            };
            if on_screen {
                view.last_shown = now;
            } else if now.duration_since(view.last_shown) >= DETACH_AFTER {
                if view.term.is_exited() {
                    over.push(e.name.clone());
                }
                e.view = None;
                continue;
            }
            view.term.set_visible(on_screen && !covered);
        }
        for name in over {
            self.shell_gone(&name);
        }
        let Some(name) = shown.filter(|name| {
            self.shell
                .entry(name)
                .is_some_and(|e| e.view.is_none() && e.listed)
        }) else {
            return;
        };
        let Some(shells) = &self.shell.shells else {
            return;
        };
        let remote = HostRemote::running_shell(shells.namespace().clone(), name.clone());
        let view = self.shell_view(remote);
        if let Some(e) = self.shell.entry(&name) {
            e.view = Some(view);
        }
    }
}

impl Desktop {
    /// `None` while the panel is closed or the dashboard covers it, else its view.
    pub fn shell_on_screen(&self) -> Option<Option<u64>> {
        let ui = &self.app.shell;
        (ui.open && !self.app.dash.open)
            .then(|| ui.current().and_then(|e| e.view.as_ref()).map(|v| v.id))
    }

    /// The whole panel while it is on screen.
    pub fn shell(&self) -> Option<ShellPanel<'_>> {
        self.shell_on_screen()?;
        let ui = &self.app.shell;
        let (tabs, elsewhere) = ui.tabs();
        Some(ShellPanel {
            folder: ui.dir(),
            tabs,
            elsewhere,
            shown: ui
                .current()
                .and_then(|e| Some((e.view.as_ref()?.id, e.state()))),
            waiting: ui.waits(),
            problem: ui.problem.as_deref(),
        })
    }

    /// The shells in the active folder and one of the commands they run, for the status strip.
    pub fn shells_here(&self) -> (usize, Option<&str>) {
        let ui = &self.app.shell;
        let running = || ui.here().filter(|e| e.state() != ShellState::Ended);
        let job = running().filter_map(job_of).last();
        (running().count(), job.map(|j| &*j.command))
    }

    pub fn shell_open(&mut self) {
        self.app.open_shell_panel();
    }

    /// Hides the panel; the shells run on.
    pub fn shell_hide(&mut self) {
        self.app.show_shell_panel(false);
    }

    pub fn shell_new(&mut self) {
        self.app.new_shell();
    }

    pub fn shell_pick(&mut self, name: &str) {
        self.app.shell.pick(name);
        // One another window took is taken back by picking it.
        self.shell_take(name);
    }

    /// Connects again to a shell that runs without a working view here.
    pub fn shell_take(&mut self, name: &str) {
        let ui = &mut self.app.shell;
        if let Some(e) = ui.entry(name)
            && matches!(e.state(), ShellState::Taken | ShellState::Lost)
        {
            e.view = None;
        }
        ui.wish = Some(ShellWish::Focus);
        self.app.ctx.request_repaint();
    }

    pub fn shell_end(&mut self, name: String) {
        self.app.request_end_shell(name);
    }

    pub fn shell_wish(&mut self) -> Option<ShellWish> {
        self.app.shell.wish.take()
    }

    pub fn shell_height(&self) -> f32 {
        self.app.shell.height
    }

    pub fn set_shell_height(&mut self, height: f32) {
        self.app.shell.height = height;
        self.app.save_shell_panel();
    }

    pub fn shell_terminal(&mut self, view: u64) -> Option<&mut Terminal> {
        self.app
            .shell
            .entries
            .iter_mut()
            .filter_map(|e| e.view.as_mut())
            .find(|v| v.id == view)
            .map(|v| &mut v.term)
    }
}

/// Whether `view` is one of a shell, not of a tab.
pub fn is_shell_view(view: u64) -> bool {
    view >= VIEWS
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(name: &str, dir: &str, job: Option<&str>) -> (String, Option<ShellInfo>) {
        let info = ShellInfo {
            name: name.to_owned(),
            dir: dir.into(),
            now: None,
            program: "bash".to_owned(),
            started: SystemTime::UNIX_EPOCH,
            job: job.map(|command| ShellJob {
                command: command.to_owned(),
                background: false,
            }),
        };
        (name.to_owned(), Some(info))
    }

    fn ui(list: Vec<(String, Option<ShellInfo>)>) -> ShellUi {
        let mut ui = ShellUi::new("omp-deck-test", Default::default());
        assert!(ui.merge(list).is_empty());
        ui
    }

    fn at(tab: u64, dir: &str) -> Option<(Option<u64>, PathBuf)> {
        Some((Some(tab), dir.into()))
    }

    fn current(ui: &ShellUi) -> Option<&str> {
        ui.current().map(|e| &*e.name)
    }

    fn arrive(ui: &mut ShellUi, name: &str, dir: &str) {
        let (name, info) = info(name, dir, None);
        ui.arrive(Entry {
            name,
            info,
            view: None,
            started: None,
            listed: true,
        });
    }

    /// The panel open on tab 1 in `/a`, which has a shell, while it starts another there.
    fn starting() -> ShellUi {
        let mut ui = ui(vec![info("a1", "/a", None), info("b1", "/b", None)]);
        ui.open = true;
        ui.follow(at(1, "/a"), Instant::now());
        assert!(ui.begin("a2", Path::new("/a")));
        assert!(ui.waits());
        ui
    }

    #[test]
    fn a_shell_that_was_waited_for_comes_on_screen() {
        let mut ui = starting();
        assert!(!ui.begin("a3", Path::new("/a")), "one at a time");
        arrive(&mut ui, "a2", "/a");
        assert_eq!(current(&ui), Some("a2"));
        assert!(!ui.waits());
        // Also when the agent of the same tab moved on meanwhile.
        assert!(ui.begin("a3", Path::new("/a")));
        ui.follow(at(1, "/b"), Instant::now() + SETTLED);
        assert!(ui.waits());
        arrive(&mut ui, "a3", "/a");
        assert_eq!(current(&ui), Some("a3"));
    }

    #[test]
    fn a_late_shell_waits_in_its_folder() {
        let now = Instant::now();
        let mut ui = starting();
        ui.follow(at(2, "/b"), now);
        assert!(!ui.waits(), "nothing is started in this folder");
        assert!(
            ui.begin("b2", Path::new("/b")),
            "another folder has its own"
        );
        arrive(&mut ui, "a2", "/a");
        assert_eq!(current(&ui), Some("b1"));
        arrive(&mut ui, "b2", "/b");
        assert_eq!(current(&ui), Some("b2"));
        ui.follow(at(1, "/a"), now);
        assert_eq!(current(&ui), Some("a2"));
    }

    #[test]
    fn a_late_shell_leaves_the_one_picked_meanwhile() {
        let mut same = starting();
        same.pick("a1");
        arrive(&mut same, "a2", "/a");
        assert_eq!(current(&same), Some("a1"));
        let mut other = starting();
        other.pick("b1");
        arrive(&mut other, "a2", "/a");
        assert_eq!(current(&other), Some("b1"));
        // Asked for again, it is what the user waits for again.
        let mut again = starting();
        again.pick("b1");
        assert!(!again.begin("a3", Path::new("/a")));
        arrive(&mut again, "a2", "/a");
        assert_eq!(current(&again), Some("a2"));
    }

    #[test]
    fn a_failed_start_is_told_where_the_user_is() {
        let mut here = starting();
        assert_eq!(here.fail("a2", "no such folder".to_owned()), None);
        assert_eq!(here.problem.as_deref(), Some("no such folder"));
        let mut away = starting();
        away.follow(at(2, "/b"), Instant::now());
        let told = away.fail("a2", "no such folder".to_owned()).unwrap();
        assert!(told.contains("/a") && told.contains("no such folder"));
        assert_eq!(away.problem, None);
        assert!(!away.waits());
    }

    #[test]
    fn the_panel_stays_for_a_shell_on_its_way() {
        let mut ui = starting();
        assert!(!ui.remove("a1"), "the next one is coming");
        arrive(&mut ui, "a2", "/a");
        assert!(ui.remove("a2"));
    }

    #[test]
    fn ending_asks_unless_the_shell_is_known_to_be_idle() {
        let facts = |job| Ok(info("a1", "/a", job).1);
        assert_eq!(end_warning(facts(None)), None);
        assert_eq!(end_warning(Ok(None)), None);
        assert!(end_warning(facts(Some("make"))).unwrap().contains("make"));
        let silent = deck_host::Error::Timeout("waiting for the session daemon's Hello");
        assert!(end_warning(Err(silent)).unwrap().contains("cannot tell"));
    }

    #[test]
    fn each_folder_keeps_the_shell_picked_in_it() {
        let mut ui = ui(vec![
            info("a1", "/a", None),
            info("a2", "/a", None),
            info("b1", "/b", None),
        ]);
        let now = Instant::now();
        ui.follow(at(1, "/a"), now);
        assert_eq!(current(&ui), Some("a2"), "the newest");
        ui.select("a1");
        ui.follow(at(2, "/b"), now);
        assert_eq!(current(&ui), Some("b1"));
        ui.follow(at(3, "/c"), now);
        assert_eq!(current(&ui), None);
        // One picked from elsewhere is shown until the folder changes.
        ui.select("b1");
        assert_eq!(current(&ui), Some("b1"));
        ui.follow(at(1, "/a"), now);
        assert_eq!(current(&ui), Some("a1"));
    }

    #[test]
    fn a_shell_in_use_stays_when_the_agent_moves_to_a_worktree() {
        let list = || vec![info("repo", "/repo", None), info("wt", "/wt", None)];
        let start = Instant::now();
        let mut used = ui(list());
        used.follow(at(1, "/repo"), start);
        used.follow(at(1, "/wt"), start + SETTLED);
        assert_eq!(current(&used), Some("repo"));
        // Right after a switch the folder is only being found out.
        let mut fresh = ui(list());
        fresh.follow(at(9, "/repo"), start);
        fresh.follow(at(1, "/repo"), start + SETTLED);
        fresh.follow(at(1, "/wt"), start + SETTLED + Duration::from_secs(1));
        assert_eq!(current(&fresh), Some("wt"));
    }

    #[test]
    fn a_silent_host_keeps_its_facts_and_a_missing_one_is_gone() {
        let mut ui = ui(vec![info("a1", "/a", Some("make")), info("a2", "/a", None)]);
        ui.follow(at(1, "/a"), Instant::now());
        assert_eq!(ui.merge(vec![("a1".to_owned(), None)]), ["a2"]);
        assert!(!ui.remove("a2"), "the folder has another one");
        assert_eq!(job_of(ui.current().unwrap()).unwrap().command, "make");
        assert!(ui.remove("a1"));
        assert!(!ui.remove("a1"));
    }

    #[test]
    fn shells_are_named_after_what_they_run() {
        let mut ui = ui(vec![
            info("a1", "/a", None),
            info("a2", "/a", Some("npm run dev")),
            info("a3", "/a", None),
            info("b1", "/b", None),
            ("silent".to_owned(), None),
        ]);
        ui.follow(at(1, "/a"), Instant::now());
        ui.select("b1");
        let (tabs, elsewhere) = ui.tabs();
        let labels: Vec<_> = tabs.iter().map(|t| (&*t.label, t.here, t.shown)).collect();
        assert_eq!(
            labels,
            [
                ("bash 1", true, false),
                ("npm run dev", true, false),
                ("bash 2", true, false),
                ("bash", false, true),
            ]
        );
        assert_eq!(elsewhere.len(), 1);
        assert_eq!(elsewhere[0].label, "not responding");
    }
}
