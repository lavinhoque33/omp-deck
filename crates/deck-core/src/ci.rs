//! GitHub Actions runs of the commit a checkout's branch was last pushed at, read through the
//! user's own `gh`. Without `gh`, a login or a GitHub remote there are simply no runs.
//!
//! [`CiWatcher`] owns one thread: it looks at the checkouts' remote-tracking refs (git only, no
//! network) and asks GitHub when a commit is new, often while runs are active, seldom otherwise.
//! [`finished`] tells which change of a repository's runs is worth telling the user.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::status::run_capture;

mod failures;
pub use failures::{Excerpt, FailedJob, Failures, Log, failures};

/// How often the checkouts' pushed commits are looked at.
const LOOK_EVERY: Duration = Duration::from_secs(10);
const GIT_TIMEOUT: Duration = Duration::from_secs(5);
const GH_TIMEOUT: Duration = Duration::from_secs(20);
/// Runs of one commit that are read.
const MOST_RUNS: &str = "30";
/// A run created this long before its commit was seen here still belongs to the push (GitHub's
/// clock and ours differ).
const CLOCK_SLACK_MS: u64 = 60_000;

const MINUTE: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RunState {
    /// Not started: queued, or waiting for an approval.
    Queued,
    Running,
    Passed,
    Failed,
    Cancelled,
    Skipped,
}

impl RunState {
    pub fn active(self) -> bool {
        matches!(self, RunState::Queued | RunState::Running)
    }

    pub fn label(self) -> &'static str {
        match self {
            RunState::Queued => "queued",
            RunState::Running => "running",
            RunState::Passed => "passed",
            RunState::Failed => "failed",
            RunState::Cancelled => "cancelled",
            RunState::Skipped => "skipped",
        }
    }

    fn of(status: &str, conclusion: &str) -> RunState {
        match (status, conclusion) {
            ("completed", "success" | "neutral") => RunState::Passed,
            ("completed", "cancelled" | "stale") => RunState::Cancelled,
            ("completed", "skipped") => RunState::Skipped,
            ("completed", _) => RunState::Failed,
            ("in_progress", _) => RunState::Running,
            _ => RunState::Queued,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CiRun {
    pub id: u64,
    /// The workflow's name.
    pub name: String,
    pub state: RunState,
    pub url: String,
    pub started_unix_ms: u64,
    /// `None` while it is active.
    pub ended_unix_ms: Option<u64>,
}

impl CiRun {
    /// How long it ran, or has been running at `now`.
    pub fn took(&self, now_unix_ms: u64) -> Duration {
        let end = self.ended_unix_ms.unwrap_or(now_unix_ms);
        Duration::from_millis(end.saturating_sub(self.started_unix_ms))
    }

    /// `failed after 28 min`, `running for 3 min`.
    pub fn describe(&self, now_unix_ms: u64) -> String {
        let secs = self.took(now_unix_ms).as_secs();
        let time = match secs {
            0..60 => format!("{secs} s"),
            60..5400 => format!("{} min", secs.div_ceil(60)),
            _ => format!("{} h {} min", secs / 3600, secs % 3600 / 60),
        };
        match self.state {
            RunState::Queued | RunState::Skipped => self.state.label().to_owned(),
            RunState::Running => format!("running for {time}"),
            state => format!("{} after {time}", state.label()),
        }
    }
}

/// A checkout's branch at the commit its remote has.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CiRepo {
    /// Top folder of the checkout.
    pub root: PathBuf,
    pub branch: String,
    pub commit: String,
    /// The commit got there with a push from this clone, not with a fetch.
    pub pushed_here: bool,
    /// When this commit was first seen here.
    pub seen_unix_ms: u64,
    /// Newest first.
    pub runs: Vec<CiRun>,
}

impl CiRepo {
    pub fn short_commit(&self) -> &str {
        self.commit.get(..7).unwrap_or(&self.commit)
    }

    /// The state the whole commit is in: a failure shows at once, then whatever is still active.
    pub fn state(&self) -> Option<RunState> {
        let any = |s| self.runs.iter().any(|r| r.state == s);
        [
            RunState::Failed,
            RunState::Running,
            RunState::Queued,
            RunState::Cancelled,
            RunState::Passed,
            RunState::Skipped,
        ]
        .into_iter()
        .find(|s| any(*s))
    }

    /// The same in a few words: `CI passed`, `1 of 3 failed`, `2 of 3 done`.
    pub fn summary(&self) -> String {
        let Some(state) = self.state() else {
            return String::new();
        };
        let all = self.runs.len();
        let (some, word) = if state.active() {
            (
                self.runs.iter().filter(|r| !r.state.active()).count(),
                "done",
            )
        } else {
            (
                self.runs.iter().filter(|r| r.state == state).count(),
                state.label(),
            )
        };
        match &self.runs[..] {
            [one] => format!("{} {}", one.name, state.label()),
            _ if some == all => format!("{all} {word}"),
            _ => format!("{some} of {all} {word}"),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CiView {
    pub repos: Vec<CiRepo>,
    /// Which of `repos` each watched folder is in.
    pub dirs: HashMap<PathBuf, usize>,
}

impl CiView {
    pub fn repo_of(&self, dir: &Path) -> Option<&CiRepo> {
        self.repos.get(*self.dirs.get(dir)?)
    }
}

/// Runs that ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finished {
    pub ok: bool,
    /// `CI passed`, `CI and Release failed`.
    pub title: String,
    /// One line per run.
    pub lines: Vec<String>,
}

/// What to tell about `now`, last seen with `before` (its runs then; empty for a new commit): a
/// run failed, or the last active one ended. Runs older than the commit's arrival don't count.
pub fn finished(before: &[CiRun], now: &CiRepo, now_unix_ms: u64) -> Option<Finished> {
    let ended = |r: &&CiRun| {
        !r.state.active()
            && match before.iter().find(|b| b.id == r.id) {
                Some(b) => b.state.active(),
                None => r.started_unix_ms + CLOCK_SLACK_MS >= now.seen_unix_ms,
            }
    };
    let news: Vec<&CiRun> = now.runs.iter().filter(ended).collect();
    let failure = news.iter().any(|r| r.state == RunState::Failed);
    if news.iter().all(|r| r.state == RunState::Skipped)
        || !failure && now.runs.iter().any(|r| r.state.active())
    {
        return None;
    }
    let state = [RunState::Failed, RunState::Cancelled]
        .into_iter()
        .find(|s| now.runs.iter().any(|r| r.state == *s))
        .unwrap_or(RunState::Passed);
    let mut names: Vec<&str> = Vec::new();
    for r in now.runs.iter().filter(|r| r.state == state) {
        if !names.contains(&r.name.as_str()) {
            names.push(&r.name);
        }
    }
    let names = match names[..] {
        [one] => one.to_owned(),
        [a, b] => format!("{b} and {a}"),
        _ => format!("{} workflows", names.len()),
    };
    Some(Finished {
        ok: state == RunState::Passed,
        title: format!("{names} {}", state.label()),
        lines: now
            .runs
            .iter()
            .map(|r| format!("{} {}", r.name, r.describe(now_unix_ms)))
            .collect(),
    })
}

pub fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

// ---- reading ------------------------------------------------------------------------------------

/// Where a checkout stands.
#[derive(Debug, PartialEq, Eq)]
struct Head {
    root: PathBuf,
    branch: String,
    /// The remote-tracking ref its pushes update.
    upstream: String,
    commit: String,
}

fn git(dir: &Path, args: &[&str], cancel: &AtomicBool) -> Option<String> {
    let mut cmd = Command::new("git");
    cmd.arg("--no-optional-locks")
        .args(crate::git::NO_FSMONITOR)
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("LC_ALL", "C")
        .env("GIT_TERMINAL_PROMPT", "0");
    let out = run_capture(cmd, GIT_TIMEOUT, Some(cancel))?;
    Some(String::from_utf8_lossy(&out).into_owned())
}

/// `None`: not a repository, no branch, or a branch that was never pushed.
fn head(dir: &Path, cancel: &AtomicBool) -> Option<Head> {
    let at = git(
        dir,
        &[
            "rev-parse",
            "--show-toplevel",
            "--symbolic-full-name",
            "HEAD",
        ],
        cancel,
    )?;
    let (root, full) = at.trim_end().split_once('\n')?;
    let branch = full.trim().strip_prefix("refs/heads/")?;
    let refs = git(
        dir,
        &[
            "for-each-ref",
            "--format=%(refname) %(objectname) %(push)",
            full.trim(),
            &format!("refs/remotes/*/{branch}"),
        ],
        cancel,
    )?;
    let push = refs
        .lines()
        .find_map(|l| l.strip_prefix(full.trim())?.split(' ').nth(2))
        .filter(|r| !r.is_empty());
    let upstream = push.map_or_else(|| format!("refs/remotes/origin/{branch}"), str::to_owned);
    let known = refs.lines().find_map(|l| {
        let (name, rest) = l.split_once(' ')?;
        (name == upstream).then(|| rest.split(' ').next().unwrap_or_default().to_owned())
    });
    let commit = match known {
        Some(commit) => commit,
        // It pushes to a branch of another name.
        None => git(dir, &["rev-parse", "--verify", "-q", &upstream], cancel)?
            .trim()
            .to_owned(),
    };
    (!commit.is_empty()).then(|| Head {
        root: PathBuf::from(root),
        branch: branch.to_owned(),
        upstream,
        commit,
    })
}

/// Whether the last move of `upstream` was a push from this clone (git says so in the reflog).
fn pushed_here(head: &Head, cancel: &AtomicBool) -> bool {
    git(
        &head.root,
        &["log", "-g", "-1", "--format=%H %gs", &head.upstream, "--"],
        cancel,
    )
    .is_some_and(|l| l.trim_end() == format!("{} update by push", head.commit))
}

fn gh_runs(head: &Head, cancel: &AtomicBool) -> Option<Vec<CiRun>> {
    let mut cmd = Command::new("gh");
    cmd.args(["run", "list", "--commit", &head.commit])
        .args(["--limit", MOST_RUNS, "--json"])
        .arg("databaseId,workflowName,status,conclusion,url,startedAt,updatedAt")
        .current_dir(&head.root)
        .env("GH_PROMPT_DISABLED", "1")
        .env("NO_COLOR", "1");
    parse_runs(&run_capture(cmd, GH_TIMEOUT, Some(cancel))?)
}

fn parse_runs(stdout: &[u8]) -> Option<Vec<CiRun>> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Run {
        database_id: u64,
        workflow_name: String,
        status: String,
        #[serde(default)]
        conclusion: Option<String>,
        url: String,
        started_at: String,
        updated_at: String,
    }
    let ms = |s: &str| {
        crate::usage::parse_iso_ms(s)
            .and_then(|ms| u64::try_from(ms).ok())
            .unwrap_or_default()
    };
    let runs: Vec<Run> = serde_json::from_slice(stdout).ok()?;
    Some(
        runs.into_iter()
            .map(|r| {
                let state = RunState::of(&r.status, r.conclusion.as_deref().unwrap_or_default());
                CiRun {
                    id: r.database_id,
                    name: r.workflow_name,
                    state,
                    url: r.url,
                    started_unix_ms: ms(&r.started_at),
                    ended_unix_ms: (!state.active()).then(|| ms(&r.updated_at)),
                }
            })
            .collect(),
    )
}

/// How long until GitHub is asked again about `repo`; `answered` is whether it just did.
fn next_ask(repo: &CiRepo, answered: bool, now_unix_ms: u64) -> Duration {
    let since = |ms: u64| Duration::from_millis(now_unix_ms.saturating_sub(ms));
    if !answered {
        return 10 * MINUTE;
    }
    if repo.runs.is_empty() {
        // GitHub creates a push's runs within seconds; most commits without runs never get any.
        return match since(repo.seen_unix_ms) {
            _ if !repo.pushed_here => 30 * MINUTE,
            age if age < 2 * MINUTE => LOOK_EVERY,
            age if age < 10 * MINUTE => MINUTE,
            _ => 30 * MINUTE,
        };
    }
    let active = repo.runs.iter().filter(|r| r.state.active());
    if let Some(newest) = active.map(|r| r.started_unix_ms).max() {
        // One that waits for an approval can stay active for days.
        return if since(newest) < 120 * MINUTE {
            MINUTE / 2
        } else {
            5 * MINUTE
        };
    }
    // A tag on the same commit or a re-run starts new ones.
    let ended = repo.runs.iter().filter_map(|r| r.ended_unix_ms).max();
    if since(ended.unwrap_or_default()) < 60 * MINUTE {
        2 * MINUTE
    } else {
        15 * MINUTE
    }
}

// ---- watching -----------------------------------------------------------------------------------

#[derive(Default)]
struct State {
    dirs: BTreeSet<PathBuf>,
    view: Arc<CiView>,
}

struct Shared {
    state: Mutex<State>,
    changed: Condvar,
    stop: AtomicBool,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The watcher thread; dropping it stops the thread.
pub struct CiWatcher {
    shared: Arc<Shared>,
}

impl CiWatcher {
    /// Idle until [`Self::watch`] names folders. `wake` is called when [`Self::view`] changed.
    pub fn spawn(wake: Arc<dyn Fn() + Send + Sync>) -> std::io::Result<CiWatcher> {
        let shared = Arc::new(Shared {
            state: Mutex::default(),
            changed: Condvar::new(),
            stop: AtomicBool::new(false),
        });
        let worker = shared.clone();
        std::thread::Builder::new()
            .name("omp-deck-ci".to_owned())
            .spawn(move || run(&worker, &*wake))?;
        Ok(CiWatcher { shared })
    }

    /// Watches exactly these folders.
    pub fn watch(&self, dirs: BTreeSet<PathBuf>) {
        let mut state = self.shared.lock();
        if state.dirs != dirs {
            state.dirs = dirs;
            self.shared.changed.notify_all();
        }
    }

    pub fn view(&self) -> Arc<CiView> {
        self.shared.lock().view.clone()
    }
}

impl Drop for CiWatcher {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        self.shared.changed.notify_all();
    }
}

struct Watched {
    repo: CiRepo,
    ask_at: Instant,
}

fn run(shared: &Shared, wake: &(dyn Fn() + Send + Sync)) {
    let mut watched: HashMap<(PathBuf, String), Watched> = HashMap::new();
    let mut state = shared.lock();
    while !shared.stop.load(Ordering::Acquire) {
        let dirs = state.dirs.clone();
        drop(state);
        let view = look(&dirs, &mut watched, &shared.stop);
        if shared.stop.load(Ordering::Acquire) {
            return;
        }
        let mut now = shared.lock();
        let changed = *now.view != view;
        if changed {
            now.view = Arc::new(view);
        }
        drop(now);
        if changed {
            wake();
        }
        state = shared.lock();
        if state.dirs != dirs || shared.stop.load(Ordering::Acquire) {
            continue;
        }
        state = if state.dirs.is_empty() {
            shared
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner)
        } else {
            shared
                .changed
                .wait_timeout(state, LOOK_EVERY)
                .unwrap_or_else(PoisonError::into_inner)
                .0
        };
    }
}

fn look(
    dirs: &BTreeSet<PathBuf>,
    watched: &mut HashMap<(PathBuf, String), Watched>,
    cancel: &AtomicBool,
) -> CiView {
    let mut view = CiView::default();
    let mut order: Vec<(PathBuf, String)> = Vec::new();
    for dir in dirs {
        let Some(head) = head(dir, cancel) else {
            continue;
        };
        let key = (head.root.clone(), head.branch.clone());
        let index = order.iter().position(|k| *k == key).unwrap_or_else(|| {
            order.push(key.clone());
            order.len() - 1
        });
        view.dirs.insert(dir.clone(), index);
        let current = watched
            .get(&key)
            .is_some_and(|w| w.repo.commit == head.commit);
        if !current {
            let pushed_here = pushed_here(&head, cancel);
            watched.insert(
                key.clone(),
                Watched {
                    repo: CiRepo {
                        root: head.root.clone(),
                        branch: head.branch.clone(),
                        commit: head.commit.clone(),
                        pushed_here,
                        seen_unix_ms: unix_ms(),
                        runs: Vec::new(),
                    },
                    ask_at: Instant::now(),
                },
            );
        }
        let Some(w) = watched.get_mut(&key).filter(|w| w.ask_at <= Instant::now()) else {
            continue;
        };
        let runs = gh_runs(&head, cancel);
        let answered = runs.is_some();
        if let Some(runs) = runs {
            w.repo.runs = runs;
        }
        w.ask_at = Instant::now() + next_ask(&w.repo, answered, unix_ms());
    }
    watched.retain(|key, _| order.contains(key));
    view.repos = order
        .iter()
        .filter_map(|key| watched.get(key).map(|w| w.repo.clone()))
        .collect();
    view
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_of(id: u64, name: &str, state: RunState) -> CiRun {
        CiRun {
            id,
            name: name.to_owned(),
            state,
            url: String::new(),
            started_unix_ms: 1_000_000,
            ended_unix_ms: (!state.active()).then_some(1_000_000 + 28 * 60_000),
        }
    }

    fn repo(runs: Vec<CiRun>) -> CiRepo {
        CiRepo {
            root: PathBuf::from("/r"),
            branch: "main".to_owned(),
            commit: "0123456789".to_owned(),
            pushed_here: true,
            seen_unix_ms: 1_000_000,
            runs,
        }
    }

    #[test]
    fn only_a_failure_or_the_last_end_is_news() {
        use RunState::*;
        let active = vec![run_of(2, "Release", Running), run_of(1, "CI", Running)];
        let tell = |before: &[CiRun], now: Vec<CiRun>| {
            finished(before, &repo(now), 5_000_000).map(|f| (f.ok, f.title))
        };
        // One passed while another still runs: nothing yet; a failure is told at once.
        let half = vec![run_of(2, "Release", Running), run_of(1, "CI", Passed)];
        assert_eq!(tell(&active, half.clone()), None);
        let broken = vec![run_of(2, "Release", Running), run_of(1, "CI", Failed)];
        assert_eq!(
            tell(&active, broken.clone()),
            Some((false, "CI failed".to_owned()))
        );
        assert_eq!(tell(&broken, broken.clone()), None, "told once");
        let all = vec![run_of(2, "Release", Passed), run_of(1, "CI", Passed)];
        assert_eq!(
            tell(&half, all.clone()),
            Some((true, "CI and Release passed".to_owned()))
        );
        assert_eq!(tell(&all, all.clone()), None);
        // Seen for the first time when already over: news only for runs the push started.
        assert_eq!(
            tell(&[], vec![run_of(1, "CI", Passed)]).map(|f| f.0),
            Some(true)
        );
        let mut old = repo(vec![run_of(1, "CI", Failed)]);
        old.seen_unix_ms = 1_000_000 + 2 * CLOCK_SLACK_MS;
        assert_eq!(finished(&[], &old, 5_000_000), None);
        // A re-run of an old run counts again.
        let again = run_of(1, "CI", Running);
        assert!(finished(&[again], &old, 5_000_000).is_some());
        assert_eq!(tell(&[], vec![run_of(1, "Docs", Skipped)]), None);
        assert_eq!(tell(&[], Vec::new()), None);
    }

    #[test]
    fn runs_are_read_from_gh_json() {
        let json = br#"[
          {"conclusion":"","databaseId":3,"startedAt":"2026-12-22T18:41:15Z","status":"in_progress","updatedAt":"2026-12-22T18:41:44Z","url":"u3","workflowName":"CI"},
          {"conclusion":"timed_out","databaseId":2,"startedAt":"2026-12-22T18:41:15Z","status":"completed","updatedAt":"2026-12-22T18:43:15Z","url":"u2","workflowName":"Audit"},
          {"conclusion":"","databaseId":1,"startedAt":"2026-12-22T18:41:15Z","status":"waiting","updatedAt":"2026-12-22T18:41:44Z","url":"u1","workflowName":"Deploy"}]"#;
        let runs = parse_runs(json).unwrap();
        let states: Vec<_> = runs.iter().map(|r| r.state).collect();
        assert_eq!(
            states,
            [RunState::Running, RunState::Failed, RunState::Queued]
        );
        assert_eq!(runs[1].describe(0), "failed after 2 min");
        assert_eq!(runs[0].ended_unix_ms, None);
        assert_eq!(parse_runs(b"no git remotes found"), None);
    }

    /// The commit is the pushed one, and git's own record tells a push from a fetch.
    #[test]
    fn a_push_is_told_from_a_fetch() {
        let tmp = tempfile::tempdir().unwrap();
        let cancel = AtomicBool::new(false);
        let sh = |dir: &Path, args: &[&str]| {
            let out = Command::new("git")
                .current_dir(dir)
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(args)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .output()
                .unwrap();
            assert!(out.status.success(), "{args:?}: {out:?}");
        };
        let (bare, a, b) = (
            tmp.path().join("bare"),
            tmp.path().join("a"),
            tmp.path().join("b"),
        );
        sh(tmp.path(), &["init", "-q", "--bare", "-b", "main", "bare"]);
        sh(tmp.path(), &["clone", "-q", bare.to_str().unwrap(), "a"]);
        sh(&a, &["checkout", "-q", "-b", "feat/x"]);
        sh(&a, &["commit", "-q", "--allow-empty", "-m", "one"]);
        assert_eq!(head(&a, &cancel), None, "never pushed");
        sh(&a, &["push", "-q", "origin", "feat/x"]);
        let one = head(&a, &cancel).unwrap();
        assert_eq!(one.branch, "feat/x");
        assert!(pushed_here(&one, &cancel));
        // A commit that is not pushed yet changes nothing.
        sh(&a, &["commit", "-q", "--allow-empty", "-m", "two"]);
        assert_eq!(head(&a, &cancel).unwrap().commit, one.commit);
        sh(
            tmp.path(),
            &["clone", "-q", "-b", "feat/x", bare.to_str().unwrap(), "b"],
        );
        sh(&a, &["push", "-q", "origin", "feat/x"]);
        sh(&b, &["fetch", "-q"]);
        let two = head(&b, &cancel).unwrap();
        assert_eq!(two.commit, head(&a, &cancel).unwrap().commit);
        assert!(!pushed_here(&two, &cancel));
        // Pushes that go to a branch of another name.
        sh(&a, &["config", "push.default", "upstream"]);
        sh(&a, &["push", "-q", "-u", "origin", "feat/x:other"]);
        let other = head(&a, &cancel).unwrap();
        assert_eq!(other.upstream, "refs/remotes/origin/other");
        sh(&a, &["checkout", "-q", "--detach"]);
        assert_eq!(head(&a, &cancel), None);
    }
}
