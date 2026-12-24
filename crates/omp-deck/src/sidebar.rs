//! Session sidebar: grouped, filterable list of persisted omp sessions (rounded cards, glowing
//! running dots, animated hover/selection, right-click menus).

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use deck_core::config::SessionView;
use deck_core::sessions::SessionEntry;
use deck_core::worktree::Worktree;

use crate::panes::Side;
use crate::tabs::{self, Tab};
use crate::transfer::TransferKind;
pub(crate) mod running;

/// "now", "5m", "3h", "2d", "4w", "2y".
pub fn format_age(now: SystemTime, modified: SystemTime) -> String {
    let secs = now
        .duration_since(modified)
        .unwrap_or(Duration::ZERO)
        .as_secs();
    const MIN: u64 = 60;
    const HOUR: u64 = 60 * MIN;
    const DAY: u64 = 24 * HOUR;
    const WEEK: u64 = 7 * DAY;
    const YEAR: u64 = 365 * DAY;
    match secs {
        s if s < MIN => "now".to_owned(),
        s if s < HOUR => format!("{}m", s / MIN),
        s if s < DAY => format!("{}h", s / HOUR),
        s if s < WEEK => format!("{}d", s / DAY),
        s if s < YEAR => format!("{}w", s / WEEK),
        s => format!("{}y", s / YEAR),
    }
}

/// "just now", "5m ago".
pub fn format_ago(now: SystemTime, at: SystemTime) -> String {
    match format_age(now, at).as_str() {
        "now" => "just now".to_owned(),
        age => format!("{age} ago"),
    }
}

/// `omp --resume '<path>'` for pasting into a shell.
pub fn resume_command(path: &Path) -> String {
    format!(
        "omp --resume {}",
        deck_core::worktree::shell_quote(&path.to_string_lossy())
    )
}

#[derive(Clone, Debug)]
pub enum SidebarAction {
    Open(SessionEntry),
    OpenView(SessionEntry, SessionView),
    SwitchView {
        uid: u64,
        view: SessionView,
    },
    /// Show the session's tree (reads the file; no tab needed).
    Tree(SessionEntry),
    New(PathBuf),
    NewView(PathBuf, SessionView),
    Refresh,
    /// Open the session manager (scoped to this project when given).
    ManageSessions(Option<PathBuf>),
    /// Put `text` on the clipboard and confirm with a toast naming `what`.
    CopyText {
        text: String,
        what: &'static str,
    },
    /// Put the link of the session with this id on the clipboard.
    CopyLink(String),
    /// Hand a directory to the desktop's opener.
    OpenFolder(PathBuf),
    /// Ask to stop the session running this omp session.
    Stop(SessionEntry),
    /// Ask to restart the running session (stop its process, resume it with live control).
    Restart(SessionEntry),
    /// Ask to delete the session (file and artifacts) through omp.
    Delete(SessionEntry),
    /// Copy/move a session; `dest: None` = ask for a folder first.
    Transfer {
        kind: TransferKind,
        entry: SessionEntry,
        dest: Option<PathBuf>,
    },
    /// Show only this folder's sessions (`None` = all projects).
    SetScope(Option<PathBuf>),
    /// Pick the scope folder with the native dialog.
    BrowseScope,
    /// A path typed into the scope menu.
    TypedScope(String),
    /// Switch to the tab at this strip index (Running dock rows).
    ActivateTab(usize),
    /// Close the tab at this strip index (same path as the tab strip's ✕).
    CloseTab(usize),
    /// Kill the process of the tab at this strip index (tabs whose session menu has no "Stop").
    KillTab(usize),
    /// Back up this project folder to Google Drive (opens the backup dialog).
    BackupProject(PathBuf),
    /// Restore a backup of this project folder from Google Drive (opens the restore dialog).
    RestoreProject(PathBuf),
    /// Ask for a branch and create a worktree of the project in this folder, then open a tab in it.
    NewWorktree(PathBuf),
    /// Ask for a branch and move this session (open in a tab) into a new worktree.
    MoveToWorktree(SessionEntry),
    /// Send the worktree's session the finish prompt and remove the worktree once it is merged.
    FinishWorktree(Worktree),
    /// Stop waiting for the worktree (by folder) to finish.
    CancelFinish(PathBuf),
    /// Remove the worktree: ask first; merged ones are deleted with their branch, clean and
    /// pushed ones are parked (the branch stays), anything else is refused.
    RemoveWorktree(Worktree),
    /// A parked session: create a worktree on its branch and move the branch's sessions into it.
    ContinueInWorktree(SessionEntry),
    /// A parked session: check its branch out in the main checkout and open the session there.
    ContinueInMain(SessionEntry),
    /// A parked session whose branch is checked out in the main checkout: switch that back to the
    /// parked branch's base.
    SwitchMainBack(SessionEntry),
    /// Open the tab at this strip index in a new pane beside the focused one.
    SplitTab {
        index: usize,
        side: Side,
    },
    /// Open the session (a tab is opened if needed) in a new pane beside the focused one.
    SplitOpen {
        entry: SessionEntry,
        side: Side,
    },
    /// Open a tab on the live session `name` that has no session file the sidebar lists (a fresh
    /// omp): attaches to it, never starts one.
    AttachRunning {
        name: String,
        title: String,
    },
    /// Ask to stop the live session `name` (no listed session file); `label` names it.
    StopRunning {
        name: String,
        label: String,
    },
    /// Bookmark (`pinned: true`) or un-bookmark the session `id` through omp's session pins.
    Bookmark {
        id: String,
        pinned: bool,
    },
}

pub fn view_action(
    default: SessionView,
    current: Option<SessionView>,
) -> (SessionView, &'static str) {
    match current {
        Some(SessionView::Terminal) => (SessionView::Chat, "Switch to chat view"),
        Some(SessionView::Chat) => (SessionView::Terminal, "Switch to terminal view"),
        None if default == SessionView::Terminal => (SessionView::Chat, "Open in chat view"),
        None => (SessionView::Terminal, "Open in terminal"),
    }
}

pub fn view_switch_reason(tab: &Tab, view: SessionView, host: bool) -> Option<&'static str> {
    switch_reason(
        tab.role == tabs::TabRole::Session && !tab.terminal().is_exited(),
        tab.session_path().is_some() && tab.mux_name.is_some(),
        tab.activity() == deck_service::statusfmt::Activity::Idle,
        view,
        host,
    )
}

fn switch_reason(
    session: bool,
    restartable: bool,
    idle: bool,
    view: SessionView,
    host: bool,
) -> Option<&'static str> {
    if !session {
        Some("Select a running session first")
    } else if !restartable {
        Some("Wait until the session has been saved on a session backend")
    } else if view == SessionView::Chat && !host {
        Some("Chat view requires the OmpDeck session host")
    } else if !idle {
        Some("omp is working; wait until the session is idle before switching views")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(secs: u64) -> (SystemTime, SystemTime) {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(10_000_000_000);
        (now, now - Duration::from_secs(secs))
    }

    fn age(secs: u64) -> String {
        let (n, m) = at(secs);
        format_age(n, m)
    }

    #[test]
    fn age_boundaries() {
        assert_eq!(age(0), "now");
        assert_eq!(age(59), "now");
        assert_eq!(age(60), "1m");
        assert_eq!(age(3599), "59m");
        assert_eq!(age(3600), "1h");
        assert_eq!(age(86_399), "23h");
        assert_eq!(age(86_400), "1d");
        assert_eq!(age(7 * 86_400 - 1), "6d");
        assert_eq!(age(7 * 86_400), "1w");
        assert_eq!(age(28 * 86_400), "4w");
        assert_eq!(age(365 * 86_400), "1y");
    }

    #[test]
    fn age_future_mtime_is_now() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(100);
        assert_eq!(format_age(now, now + Duration::from_secs(50)), "now");
    }

    #[test]
    fn resume_command_quotes_the_path() {
        assert_eq!(
            resume_command(Path::new("/h/my dir/s.jsonl")),
            "omp --resume '/h/my dir/s.jsonl'"
        );
    }
}

#[cfg(test)]
mod view_tests {
    use super::{SessionView, switch_reason, view_action};

    #[test]
    fn non_default_open_and_current_tab_switch_are_distinct() {
        assert_eq!(
            view_action(SessionView::Terminal, None),
            (SessionView::Chat, "Open in chat view")
        );
        assert_eq!(
            view_action(SessionView::Chat, None),
            (SessionView::Terminal, "Open in terminal")
        );
        for default in [SessionView::Terminal, SessionView::Chat] {
            assert_eq!(
                view_action(default, Some(SessionView::Terminal)),
                (SessionView::Chat, "Switch to chat view")
            );
            assert_eq!(
                view_action(default, Some(SessionView::Chat)),
                (SessionView::Terminal, "Switch to terminal view")
            );
        }
    }

    #[test]
    fn menu_and_palette_share_idle_restart_gating() {
        for view in [SessionView::Terminal, SessionView::Chat] {
            assert!(switch_reason(false, true, true, view, true).is_some());
            assert!(switch_reason(true, false, true, view, true).is_some());
            assert!(switch_reason(true, true, false, view, true).is_some());
            assert_eq!(switch_reason(true, true, true, view, true), None);
        }
        assert!(switch_reason(true, true, true, SessionView::Chat, false).is_some());
        assert_eq!(
            switch_reason(true, true, true, SessionView::Terminal, false),
            None
        );
    }
}
