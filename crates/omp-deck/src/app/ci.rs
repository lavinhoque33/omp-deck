//! What a failed GitHub run says: its failed jobs and the end of their logs, read when the user
//! asks and shown until the dialog closes.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use deck_core::ci::{CiRun, FailedJob, Failures, RunState, failures};
use deck_service::controller::{SessionKey, SessionTarget};

use super::App;
use super::native_host::{Desktop, SessionRuns};

/// A failed run and what is known about it.
pub struct FailedRun {
    /// The session whose message the log can go into.
    pub target: SessionTarget,
    pub run: CiRun,
    pub branch: String,
    pub commit: String,
    /// `None` while it is read.
    pub read: Option<Result<Failures, String>>,
    root: PathBuf,
    /// The folder the session worked in.
    cwd: PathBuf,
    /// Stops the reader once nobody waits for it.
    stop: Arc<AtomicBool>,
}

impl Drop for FailedRun {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

impl FailedRun {
    /// `jobs` for a message to the session's agent.
    pub fn message(&self, jobs: &[FailedJob]) -> String {
        let mut text = format!(
            "GitHub run \"{}\" failed on {} at {}: {}\n",
            self.run.name, self.branch, self.commit, self.run.url
        );
        for job in jobs {
            text.push_str(&format!("\nFailed job \"{}\"", job.name));
            match &*job.steps {
                [] => {}
                [step] => text.push_str(&format!(", step \"{step}\"")),
                steps => text.push_str(&format!(", steps \"{}\"", steps.join("\", \""))),
            }
            match job.log.excerpt() {
                Some(log) => {
                    text.push_str(if log.skipped > 0 {
                        ". The end of its log:\n"
                    } else {
                        ". Its log:\n"
                    });
                    crate::quote::fence(&mut text, "text", &log.lines.join("\n"));
                }
                None => {
                    let why = job.log.without().unwrap_or_default();
                    text.push_str(&format!(". {why} {}\n", job.url));
                }
            }
        }
        text
    }

    /// The tab whose message takes the log. A restart or another conversation of the session is
    /// still that tab, and its message is only written, not sent. In another folder the run is
    /// none of its business.
    fn tab<'a>(
        &self,
        mut tabs: impl Iterator<Item = (u64, &'a SessionKey, &'a Path)>,
    ) -> Result<u64, &'static str> {
        match tabs.find(|(_, key, _)| **key == self.target.key) {
            None => Err("This run's session has no tab any more. Copy the log instead."),
            Some((_, _, cwd)) if cwd != self.cwd => {
                Err("This run's session works in another folder now. Copy the log instead.")
            }
            Some((uid, ..)) => Ok(uid),
        }
    }
}

impl App {
    pub(super) fn runs(&self) -> Option<SessionRuns> {
        let target = self.active_target()?;
        let state = self.gw.ci()?;
        let session = state.sessions.iter().find(|s| s.key == target.key)?;
        let repo = state.repos.get(session.repo)?;
        (!repo.runs.is_empty()).then(|| SessionRuns {
            target,
            repo: repo.clone(),
            tell: session.tell,
            can_tell: session.can_tell,
        })
    }

    pub(super) fn read_failed_run(&mut self, runs: &SessionRuns, run: u64) {
        let Some(run) = runs.repo.runs.iter().find(|r| r.id == run) else {
            return;
        };
        let Some(tab) = (self.tabs.iter()).find(|t| t.target().key == runs.target.key) else {
            return;
        };
        self.failed_run = Some(FailedRun {
            cwd: tab.cwd.clone(),
            target: runs.target.clone(),
            run: run.clone(),
            branch: runs.repo.branch.clone(),
            commit: runs.repo.short_commit().to_owned(),
            read: None,
            root: runs.repo.root.clone(),
            stop: Arc::default(),
        });
        self.fetch_failures();
    }

    /// The palette's way in: the newest failed run of the active session's commit.
    pub(super) fn read_newest_failure(&mut self) {
        if let Some(runs) = self.runs()
            && let Some(run) = runs.repo.runs.iter().find(|r| r.state == RunState::Failed)
        {
            self.read_failed_run(&runs, run.id);
        }
    }

    fn fetch_failures(&mut self) {
        let Some(shown) = &mut self.failed_run else {
            return;
        };
        shown.read = None;
        shown.stop.store(true, Ordering::Release);
        let stop = Arc::new(AtomicBool::new(false));
        shown.stop = Arc::clone(&stop);
        let (root, id, flag) = (shown.root.clone(), shown.run.id, Arc::clone(&stop));
        self.gw.native(
            move || failures(&root, id, &flag),
            move |app, read| {
                if let Some(shown) = &mut app.failed_run
                    && Arc::ptr_eq(&shown.stop, &stop)
                {
                    shown.read = Some(read);
                }
            },
        );
    }
}

impl Desktop {
    /// Opens the dialog about a failed run and reads its logs.
    pub fn read_failed_run(&mut self, runs: &SessionRuns, run: u64) {
        self.app.read_failed_run(runs, run);
    }

    pub fn reread_failed_run(&mut self) {
        self.app.fetch_failures();
    }

    pub fn failed_run(&self) -> Option<&FailedRun> {
        self.app.failed_run.as_ref()
    }

    /// The tab whose message takes the log of the failed run, or why there is none.
    pub fn failed_run_tab(&self) -> Option<Result<u64, &'static str>> {
        let tabs = (self.app.tabs.iter()).map(|t| (t.uid, &t.target().key, t.cwd.as_path()));
        Some(self.app.failed_run.as_ref()?.tab(tabs))
    }

    pub fn close_failed_run(&mut self) {
        self.app.failed_run = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_core::ci::{Excerpt, Log};

    fn failed_run() -> FailedRun {
        FailedRun {
            target: SessionTarget {
                epoch: deck_service::controller::ServiceEpoch([0; 16]),
                key: deck_service::controller::SessionKey::host("n", "k"),
                generation: 1,
            },
            run: CiRun {
                id: 7,
                name: "CI".into(),
                state: RunState::Failed,
                url: "https://github.com/o/r/actions/runs/7".into(),
                started_unix_ms: 0,
                ended_unix_ms: None,
            },
            branch: "main".into(),
            commit: "8bf41f4".into(),
            read: None,
            root: "/work".into(),
            cwd: "/work/app".into(),
            stop: Arc::default(),
        }
    }

    #[test]
    fn a_log_goes_to_the_runs_session_while_it_is_in_that_folder() {
        let run = failed_run();
        let (key, other) = (run.target.key.clone(), SessionKey::host("n", "other"));
        let (here, there) = (Path::new("/work/app"), Path::new("/work/else"));
        let tab = |tabs: &[(u64, &SessionKey, &Path)]| run.tab(tabs.iter().copied());
        // Also after a restart, which keeps the key.
        assert_eq!(tab(&[(1, &other, here), (2, &key, here)]), Ok(2));
        assert!(tab(&[(1, &other, here)]).is_err_and(|why| why.contains("no tab")));
        assert!(tab(&[(2, &key, there)]).is_err_and(|why| why.contains("another folder")));
    }

    #[test]
    fn a_message_names_the_run_and_holds_each_log_in_a_block() {
        let run = failed_run();
        let job = |steps: &[&str], log: Log| FailedJob {
            id: 1,
            name: "check".into(),
            url: "https://github.com/o/r/actions/runs/7/job/1".into(),
            steps: steps.iter().map(|s| (*s).to_owned()).collect(),
            log,
        };
        let log = Excerpt {
            lines: vec!["```".into(), "error: boom".into()],
            skipped: 3,
        };
        assert_eq!(
            run.message(&[
                job(&["Test"], Log::Read(log)),
                job(&[], Log::Missing),
                job(&[], Log::Unread("Bad credentials (HTTP 401)".into())),
            ]),
            "GitHub run \"CI\" failed on main at 8bf41f4: https://github.com/o/r/actions/runs/7\n\
             \nFailed job \"check\", step \"Test\". The end of its log:\n\
             ````text\n```\nerror: boom\n````\n\
             \nFailed job \"check\". GitHub has no log for it: it expired, or is not there yet. \
             https://github.com/o/r/actions/runs/7/job/1\n\
             \nFailed job \"check\". Its log could not be read: Bad credentials (HTTP 401). \
             https://github.com/o/r/actions/runs/7/job/1\n"
        );
    }
}
