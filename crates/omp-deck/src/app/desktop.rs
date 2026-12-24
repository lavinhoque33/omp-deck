//! "Open on desktop" from the gateway (another client, or the flags of the launch the gateway made
//! because no window was open), session links and the notification a window was started for.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use deck_service::gateway::protocol::Split;

use super::*;
use crate::panes::Side;

/// How long an open waits for its session to show up in the sidebar's scan.
const FIND_TIMEOUT: Duration = Duration::from_secs(20);
/// The same for a session link once the scan has run, and for a clicked notification once the
/// running sessions are known.
const LINK_TIMEOUT: Duration = Duration::from_secs(6);
/// After this long without the entry the scan is asked again (once).
const RESCAN_AFTER: Duration = Duration::from_secs(2);

enum Wanted {
    File(PathBuf),
    /// A session link's session, by its id.
    Session(String),
    /// The running session of a clicked notification.
    Notified(SessionTarget),
}

impl Wanted {
    fn is(&self, file: &Path) -> bool {
        match self {
            Wanted::File(wanted) => wanted == file,
            Wanted::Session(id) => deck_core::links::names(id, file),
            Wanted::Notified(_) => false,
        }
    }
}

/// A session this window was asked to show.
pub(super) struct DesktopOpen {
    wanted: Wanted,
    split: Split,
    since: Instant,
    rescanned: bool,
}

impl DesktopOpen {
    pub(super) fn new(file: PathBuf, split: Split) -> Self {
        Self::wanted(Wanted::File(file), split)
    }

    pub(super) fn session(id: String) -> Self {
        Self::wanted(Wanted::Session(id), Split::None)
    }

    pub(super) fn notified(target: SessionTarget) -> Self {
        Self::wanted(Wanted::Notified(target), Split::None)
    }

    fn wanted(wanted: Wanted, split: Split) -> Self {
        Self {
            wanted,
            split,
            since: Instant::now(),
            rescanned: false,
        }
    }
}

fn side_of(split: Split) -> Option<Side> {
    match split {
        Split::None => None,
        Split::Right => Some(Side::Right),
        Split::Down => Some(Side::Down),
    }
}

impl App {
    /// `OpenSession`: show the session's tab (resuming it when closed) as `split` says, and
    /// raise the window.
    pub(super) fn on_open_session(&mut self, file: PathBuf, split: Split) {
        self.desktop_opens.push(DesktopOpen::new(file, split));
        self.raise_window(None);
        self.ctx.request_repaint();
    }

    /// Shows the session a link names: its tab, else the saved session in a new one.
    pub(super) fn open_session_link(&mut self, id: String, token: Option<&str>) {
        self.desktop_opens.push(DesktopOpen::session(id));
        self.raise_window(token);
        self.ctx.request_repaint();
    }

    /// Copies the link of the session `id` and has the desktop open such links with this app.
    pub(super) fn copy_session_link(&mut self, id: &str) {
        let Some(link) = deck_core::links::session_link(id) else {
            self.toasts
                .error(&self.ctx, "This session's id cannot be put into a link");
            return;
        };
        self.copy_text(&link, "session link");
        let Some(exe) = self.app_update.tracker.own_exe.clone().clone() else {
            return;
        };
        self.gw.native(
            move || deck_core::links::register(&exe),
            |app, registered| {
                if let Err(e) = registered {
                    app.toasts.error(
                        &app.ctx,
                        format!("The link opens inside OmpDeck only, not from other apps: {e}"),
                    );
                }
            },
        );
    }

    /// `CloseSession`: detach the tab showing `file`, if one is open.
    pub(super) fn on_close_session(&mut self, file: &Path) {
        self.desktop_opens.retain(|o| !o.wanted.is(file));
        if let Some(i) = self
            .tabs
            .iter()
            .position(|t| t.session_path() == Some(file))
        {
            self.request_close(i);
        }
    }

    /// Runs the waiting opens whose session the sidebar's scan knows (or that already has a
    /// tab); one that never shows up is reported.
    pub(super) fn run_desktop_opens(&mut self) {
        if self.desktop_opens.is_empty() {
            return;
        }
        for mut open in std::mem::take(&mut self.desktop_opens) {
            if let Wanted::Notified(target) = &open.wanted
                && self.gw.controller(target).is_some()
            {
                self.apply_inbox_action(crate::notify_panel::PanelAction::Open(target.clone()));
                continue;
            }
            if let Some(entry) = self.wanted_entry(&open.wanted) {
                match side_of(open.split) {
                    Some(side) => self.split_session(&entry, side),
                    None => self.open_session(&entry),
                }
                continue;
            }
            if let Some(i) = self
                .tabs
                .iter()
                .position(|t| t.session_path().is_some_and(|f| open.wanted.is(f)))
            {
                self.show_tab_as(i, open.split);
                continue;
            }
            let waited = open.since.elapsed();
            // A window that is up has scanned before: an unknown id is told soon after a rescan.
            let patience = match open.wanted {
                Wanted::Session(_) if self.groups().is_some() => LINK_TIMEOUT,
                Wanted::Notified(_) if self.gw.controllers().is_some() => LINK_TIMEOUT,
                _ => FIND_TIMEOUT,
            };
            if waited >= patience {
                self.toasts.error(
                    &self.ctx,
                    match &open.wanted {
                        Wanted::File(file) => {
                            format!("Could not open {}: no such session", file.display())
                        }
                        Wanted::Session(_) => {
                            "This link's session is not in the session list. It may be empty or deleted, or the link is from another computer."
                                .to_owned()
                        }
                        Wanted::Notified(_) => {
                            "The session of that notification is not running any more.".to_owned()
                        }
                    },
                );
                continue;
            }
            if waited >= RESCAN_AFTER && !open.rescanned {
                open.rescanned = true;
                self.refresh_sessions();
            }
            self.desktop_opens.push(open);
            self.ctx.request_repaint_after(Duration::from_millis(250));
        }
    }

    fn wanted_entry(&self, wanted: &Wanted) -> Option<SessionEntry> {
        match wanted {
            Wanted::File(file) => self.find_entry(file),
            Wanted::Session(id) => self
                .groups()?
                .iter()
                .flat_map(|g| g.sessions.iter())
                .find(|e| e.id == *id)
                .cloned(),
            Wanted::Notified(_) => None,
        }
    }

    /// Focus tab `i`, or show it in a new pane when `split` asks and it has none yet.
    fn show_tab_as(&mut self, i: usize, split: Split) {
        let in_pane = self.tabs[i]
            .pane_uid()
            .is_some_and(|u| self.split.slot_of(u).is_some());
        match side_of(split) {
            Some(side) if !in_pane => self.split_tab(i, side),
            _ => self.activate(i),
        }
    }
}
