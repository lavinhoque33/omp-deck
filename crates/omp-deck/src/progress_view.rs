//! Live todo / goal progress of a session (`ControllerInfo::progress`, from omp's live-control
//! snapshot): the compact `done/total` text, the task and goal status looks, the hover rows of
//! the session rows, the status bar's Progress card and the tab's progress line. Shared by the
//! status bar, the tab strip, the sidebar's session rows and Running dock, and the agents
//! dashboard.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use deck_core::ctl::{GoalStatus, Progress};
use deck_service::gateway::protocol::{BackendRef, ControllerInfo};

use crate::icons::{ICON_LIST_CHECKS, ICON_TARGET, Icon};

/// `(completed, total)` when the session has tasks (abandoned ones do not count).
pub fn task_counts(p: &Progress) -> Option<(usize, usize)> {
    let (done, total) = p.counts();
    (total > 0).then_some((done, total))
}

/// `3/7`; `None` without tasks.
pub fn counts_text(p: &Progress) -> Option<String> {
    task_counts(p).map(|(d, t)| format!("{d}/{t}"))
}

/// Completed share of the tasks, `0..=1`; `None` without tasks.
pub fn ratio(p: &Progress) -> Option<f32> {
    task_counts(p).map(|(d, t)| (d as f32 / t as f32).clamp(0.0, 1.0))
}

pub fn goal_label(s: &GoalStatus) -> &'static str {
    match s {
        GoalStatus::Active => "active",
        GoalStatus::Paused => "paused",
        GoalStatus::BudgetLimited => "budget limited",
        GoalStatus::Complete => "complete",
        GoalStatus::Dropped => "dropped",
        GoalStatus::Unknown => "unknown",
    }
}

/// The compact label of a session's progress: `(icon, text)`; `3/7` with the checklist icon, or
/// the goal's status with the target icon when there are no tasks.
pub fn compact(p: &Progress) -> Option<(Icon, String)> {
    if let Some(t) = counts_text(p) {
        return Some((ICON_LIST_CHECKS, t));
    }
    p.goal
        .as_ref()
        .map(|g| (ICON_TARGET, goal_label(&g.status).to_owned()))
}

/// The progress of every managed session, looked up by session file or backend name. Cached on
/// the app: [`ProgressIndex::refresh`] rebuilds the maps (cleared and refilled, storage kept)
/// only when the gateway replaced its controller list, so rendering never allocates for it.
#[derive(Default)]
pub struct ProgressIndex {
    src: Option<Arc<Vec<ControllerInfo>>>,
    /// Session file / backend name → index into `src` (only controllers with progress).
    by_path: HashMap<PathBuf, usize>,
    by_name: HashMap<String, usize>,
}

impl ProgressIndex {
    /// Follows the gateway's controller list; a no-op while it is the same snapshot.
    pub fn refresh(&mut self, controllers: Option<Arc<Vec<ControllerInfo>>>) {
        let same = match (&self.src, &controllers) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if same {
            return;
        }
        self.by_path.clear();
        self.by_name.clear();
        for (i, c) in controllers.iter().flat_map(|c| c.iter()).enumerate() {
            if c.progress.as_ref().is_none_or(Progress::is_empty) {
                continue;
            }
            if let Some(path) = &c.session_path {
                self.by_path.insert(path.clone(), i);
            }
            if let BackendRef::Mux { name, .. } = &c.backend {
                self.by_name.insert(name.clone(), i);
            }
        }
        self.src = controllers;
    }

    fn at(&self, i: usize) -> Option<&Progress> {
        self.src.as_ref()?.get(i)?.progress.as_ref()
    }

    pub fn of_path(&self, path: &Path) -> Option<&Progress> {
        self.at(*self.by_path.get(path)?)
    }

    pub fn of_name(&self, name: &str) -> Option<&Progress> {
        self.at(*self.by_name.get(name)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_core::ctl::TodoPhase;
    use deck_core::ctl::{TodoStatus, TodoTask};

    fn task(content: &str, status: TodoStatus) -> TodoTask {
        TodoTask {
            content: content.to_owned(),
            status,
        }
    }

    fn sample() -> Progress {
        Progress {
            phases: vec![
                TodoPhase {
                    name: "Build".into(),
                    tasks: vec![
                        task("a", TodoStatus::Completed),
                        task("b", TodoStatus::Completed),
                        task("c", TodoStatus::Abandoned),
                        task("d", TodoStatus::InProgress),
                    ],
                },
                TodoPhase {
                    name: "Ship".into(),
                    tasks: vec![
                        task("e", TodoStatus::Pending),
                        task("f", TodoStatus::Blocked),
                    ],
                },
            ],
            goal: None,
            truncated: false,
        }
    }

    #[test]
    fn counts_skip_abandoned_tasks_and_name_the_current_one() {
        let p = sample();
        assert_eq!(counts_text(&p).as_deref(), Some("2/5"));
        assert_eq!(ratio(&p), Some(0.4));
        assert_eq!(p.current().map(|task| task.content.as_str()), Some("d"));
        assert_eq!(compact(&p).map(|(_, t)| t).as_deref(), Some("2/5"));
    }

    #[test]
    fn without_tasks_the_goal_speaks_and_nothing_divides_by_zero() {
        let p = Progress {
            goal: Some(deck_core::ctl::GoalInfo {
                objective: "Ship it".into(),
                status: GoalStatus::BudgetLimited,
                tokens_used: 12_300,
                token_budget: Some(50_000),
                time_used_seconds: 125,
            }),
            ..Progress::default()
        };
        assert_eq!(counts_text(&p), None);
        assert_eq!(ratio(&p), None);
        assert!(p.current().is_none());
        assert_eq!(
            compact(&p).map(|(_, t)| t).as_deref(),
            Some("budget limited")
        );
        assert_eq!(compact(&Progress::default()), None);
    }
}
