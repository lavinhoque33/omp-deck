//! GitHub runs of the checkouts live sessions work in ([`deck_core::ci`]): what the desktop's
//! status bar shows, the notification when the runs of a push from this machine end, and the
//! message to a session whose user asked for one.

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use deck_core::ci::{CiRepo, CiView, CiWatcher, Finished, finished, unix_ms};
use deck_core::ctl::{CtlCommand, DeliverKind};

use super::{Engine, GatewayError};
use crate::controller::{SessionKey, SessionTarget};
use crate::gateway::protocol::{CiSession, CiState, Role, Topic};

/// How often the sessions' folders are compared when nothing else happened.
const EVERY: Duration = Duration::from_secs(1);

#[derive(Default)]
pub(super) struct Ci {
    /// Started with the first folder to watch.
    watcher: Option<CiWatcher>,
    view: Arc<CiView>,
    /// The checkout each session's git chip followed when it was last looked at.
    follows: HashMap<SessionKey, PathBuf>,
    /// The session that most likely pushed a branch: busy in its checkout when the commit showed.
    pushers: HashMap<(PathBuf, String), SessionKey>,
    /// Sessions to tell when the runs end, with the message once there is one.
    tells: HashMap<SessionKey, Option<(String, String)>>,
    pub(super) state: CiState,
    next: Option<Instant>,
    dirty: bool,
}

impl Engine {
    pub(super) fn step_ci(&mut self, now: Instant) {
        let view = self.ci.watcher.as_ref().map(CiWatcher::view);
        let news = view
            .as_ref()
            .is_some_and(|v| !Arc::ptr_eq(v, &self.ci.view));
        if !news && !self.ci.dirty && self.ci.next.is_some_and(|at| now < at) {
            return;
        }
        self.ci.next = Some(now + EVERY);
        self.ci.dirty = false;

        let dirs = self.ci_dirs();
        let wanted = self.cfg.notify.github_runs
            || !self.ci.tells.is_empty()
            || self.conns.values().any(|c| c.is(Role::Gui));
        let watch: BTreeSet<PathBuf> = dirs
            .iter()
            .filter(|_| wanted)
            .map(|(_, dir)| dir.clone())
            .collect();
        if self.ci.watcher.is_none() && !watch.is_empty() {
            match CiWatcher::spawn(self.waker.callback()) {
                Ok(watcher) => self.ci.watcher = Some(watcher),
                Err(e) => log::warn!("cannot watch GitHub runs: {e}"),
            }
        }
        if let Some(watcher) = &self.ci.watcher {
            watcher.watch(watch);
        }
        if let Some(view) = view.filter(|_| news) {
            let old = std::mem::replace(&mut self.ci.view, view.clone());
            self.ci_news(&old, &view, &dirs);
        }
        self.deliver_ci();
        self.ci
            .tells
            .retain(|key, _| dirs.iter().any(|(k, _)| k == key));

        let sessions: Vec<CiSession> = dirs
            .iter()
            .filter_map(|(key, dir)| {
                Some(CiSession {
                    key: key.clone(),
                    repo: *self.ci.view.dirs.get(dir)?,
                    tell: self.ci.tells.contains_key(key),
                    can_tell: self.sess.find(key).is_some_and(|i| self.can_tell(i)),
                })
            })
            .collect();
        if news || self.ci.state.sessions != sessions {
            self.ci.state = CiState {
                repos: self.ci.view.repos.clone(),
                sessions,
            };
            self.changed(Topic::Ci);
        }
    }

    /// Each session with the folder it works in: the checkout its git chip follows, else its own.
    fn ci_dirs(&mut self) -> Vec<(SessionKey, PathBuf)> {
        if let Some(target) = &self.status_target
            && let Some(index) = self.sess.find(&target.key)
            && let Some(status) = self.status.latest()
            && status.session.as_deref() == self.sess.managed[index].ctl.session_path()
        {
            match &status.git_follow {
                Some(follow) => self
                    .ci
                    .follows
                    .insert(target.key.clone(), follow.dir.clone()),
                None => self.ci.follows.remove(&target.key),
            };
        }
        let dirs: Vec<(SessionKey, PathBuf)> = self
            .sess
            .managed
            .iter()
            .map(|m| {
                let key = m.ctl.target().key.clone();
                let dir = match self.ci.follows.get(&key) {
                    Some(dir) => dir.clone(),
                    None => m.current_cwd().to_path_buf(),
                };
                (key, dir)
            })
            .collect();
        self.ci
            .follows
            .retain(|key, _| dirs.iter().any(|(k, _)| k == key));
        dirs
    }

    fn ci_news(&mut self, old: &CiView, new: &CiView, dirs: &[(SessionKey, PathBuf)]) {
        for (i, repo) in new.repos.iter().enumerate() {
            let same = |r: &&CiRepo| r.root == repo.root && r.branch == repo.branch;
            let before = old.repos.iter().find(same);
            let inside: Vec<&SessionKey> = dirs
                .iter()
                .filter(|(_, dir)| new.dirs.get(dir) == Some(&i))
                .map(|(key, _)| key)
                .collect();
            let place = (repo.root.clone(), repo.branch.clone());
            if before.is_none_or(|b| b.commit != repo.commit) {
                let busy = |key: &&&SessionKey| {
                    self.sess
                        .find(key)
                        .is_some_and(|i| self.sess.managed[i].ctl.is_busy())
                };
                match inside.iter().find(busy) {
                    Some(key) => self.ci.pushers.insert(place.clone(), (**key).clone()),
                    None => self.ci.pushers.remove(&place),
                };
            }
            let runs = before
                .filter(|b| b.commit == repo.commit)
                .map_or(&[][..], |b| &b.runs);
            let Some(ended) = finished(runs, repo, unix_ms()) else {
                continue;
            };
            for key in &inside {
                if let Some(message) = self.ci.tells.get_mut(*key) {
                    *message = Some((ended.title.clone(), tell_text(repo, &ended)));
                }
            }
            let pusher = self.ci.pushers.get(&place);
            let about = pusher
                .filter(|key| inside.contains(key))
                .or_else(|| inside.first().copied());
            if repo.pushed_here
                && let Some(index) = about.and_then(|key| self.sess.find(key))
            {
                let target = self.sess.managed[index].ctl.target().clone();
                let body = format!(
                    "{} · {}\n{}",
                    repo.branch,
                    repo.short_commit(),
                    ended.lines.join("\n")
                );
                let effects = self
                    .notify
                    .center
                    .runs_finished(target, ended.ok, ended.title, body);
                self.apply_effects(effects);
            }
        }
        self.ci.pushers.retain(|(root, branch), _| {
            new.repos
                .iter()
                .any(|r| r.root == *root && r.branch == *branch)
        });
    }

    /// A message can be put into the session's conversation now.
    fn can_tell(&self, index: usize) -> bool {
        let session = &self.sess.managed[index];
        !session.exited()
            && !self.checkpoint_restore_busy(session.ctl.target())
            && session.ctl.session_path().is_some()
            && session.live.as_ref().is_some_and(|link| {
                link.client.connected() && link.client.features().iter().any(|f| f == "deliver")
            })
    }

    /// Sends the messages that are due; one whose session cannot take it yet waits.
    fn deliver_ci(&mut self) {
        let due: Vec<SessionKey> = self
            .ci
            .tells
            .iter()
            .filter(|(_, message)| message.is_some())
            .map(|(key, _)| key.clone())
            .collect();
        for key in due {
            let Some(index) = self.sess.find(&key).filter(|&i| self.can_tell(i)) else {
                continue;
            };
            let Some(root) = self.sess.managed[index].ctl.session_path() else {
                continue;
            };
            let root = root.to_path_buf();
            if let Some(Some((title, text))) = self.ci.tells.remove(&key) {
                self.deliver_child_message(
                    index,
                    CtlCommand::Deliver {
                        kind: DeliverKind::Wait,
                        root,
                        title: format!("GitHub runs: {title}"),
                        text,
                        details: None,
                        trigger_turn: true,
                    },
                );
            }
        }
    }

    pub(super) fn waits_for_ci(&self, key: &SessionKey) -> bool {
        self.ci.tells.contains_key(key)
    }

    /// Whether the session is told when the runs of its branch end (once).
    pub(super) fn set_ci_tell(
        &mut self,
        target: &SessionTarget,
        on: bool,
    ) -> Result<(), GatewayError> {
        self.ci.dirty = true;
        if !on {
            self.ci.tells.remove(&target.key);
            return Ok(());
        }
        if !self
            .sess
            .find(&target.key)
            .is_some_and(|i| self.can_tell(i))
        {
            return Err(GatewayError::Failed(
                "this session runs without live control: restart it first".to_owned(),
            ));
        }
        self.ci.tells.entry(target.key.clone()).or_default();
        Ok(())
    }
}

/// What the session's agent reads.
fn tell_text(repo: &CiRepo, ended: &Finished) -> String {
    use std::fmt::Write as _;
    let mut text = format!(
        "{} for commit {} on {} ({}).\n",
        ended.title,
        repo.short_commit(),
        repo.branch,
        repo.root.display()
    );
    for (run, line) in repo.runs.iter().zip(&ended.lines) {
        let _ = write!(text, "\n- {line}: {}", run.url);
    }
    text.push_str("\n\nThe user asked OmpDeck to tell you.");
    if !ended.ok {
        text.push_str(" `gh run view <run id> --log-failed` shows why a run failed.");
    }
    text
}
