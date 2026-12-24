//! Why a run failed: its failed jobs, the steps that failed, and the end of what they printed.
//! Read once, when the user asks; the run may still be going.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::Deserialize;

use super::{GH_TIMEOUT, RunState};
use crate::status::{NoOutput, run_read};

/// Failed jobs whose logs are read.
const MOST_JOBS: usize = 6;
const LOG_TIMEOUT: Duration = Duration::from_secs(60);
/// What is kept of one job's log.
const MOST_LINES: usize = 80;
const MOST_BYTES: usize = 8 * 1024;
const LONGEST_LINE: usize = 400;
/// The most that is read of one line; a minified file can be printed as a single one.
const LONGEST_READ: u64 = 64 * 1024;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Failures {
    pub jobs: Vec<FailedJob>,
    /// Failed jobs beyond [`Self::jobs`].
    pub more: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FailedJob {
    pub id: u64,
    pub name: String,
    pub url: String,
    /// The names of the steps that failed. Empty when the job ended before its first step.
    pub steps: Vec<String>,
    pub log: Log,
}

/// What there is of a failed job's log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Log {
    Read(Excerpt),
    /// It holds no line of the steps that failed.
    Empty,
    /// GitHub has none: it expired, or is not there yet.
    Missing,
    /// It could not be read: why.
    Unread(String),
}

impl Log {
    pub fn excerpt(&self) -> Option<&Excerpt> {
        match self {
            Log::Read(excerpt) => Some(excerpt),
            _ => None,
        }
    }

    /// Says why there are no lines, when there are none.
    pub fn without(&self) -> Option<String> {
        match self {
            Log::Read(_) => None,
            Log::Empty => Some("Its log has no lines from the failed step.".to_owned()),
            Log::Missing => {
                Some("GitHub has no log for it: it expired, or is not there yet.".to_owned())
            }
            Log::Unread(why) => Some(format!("Its log could not be read: {why}.")),
        }
    }

    /// What `gh api` came back with, given how it reads with or without a flag.
    fn of(read: impl Fn(Option<&str>) -> Result<Excerpt, NoOutput>) -> Log {
        // Newer versions of gh refuse to print a log with colors without the flag, older ones
        // don't know it.
        let answer = match read(Some("--allow-escape-sequences")) {
            Err(NoOutput::Failed(said)) if said.contains("unknown flag") => read(None),
            answer => answer,
        };
        match answer {
            Ok(excerpt) if excerpt.lines.is_empty() => Log::Empty,
            Ok(excerpt) => Log::Read(excerpt),
            Err(NoOutput::Failed(said))
                if said.contains("(HTTP 404)") || said.contains("(HTTP 410)") =>
            {
                Log::Missing
            }
            Err(why) => Log::Unread(reason(&why)),
        }
    }
}

/// Why `gh` gave nothing, in its own words where it has some.
fn reason(why: &NoOutput) -> String {
    match why {
        NoOutput::NotStarted => "the `gh` command could not be started".to_owned(),
        NoOutput::Stopped => "GitHub did not answer in time".to_owned(),
        NoOutput::Failed(said) => {
            let said = said.lines().map(plain).find(|l| !l.trim().is_empty());
            let said = said.as_deref().map(|l| l.trim().trim_start_matches("gh: "));
            match said.map(|l| l.trim_end_matches(['.', ':'])) {
                Some(said) if !said.is_empty() => said.to_owned(),
                _ => "`gh` failed without a word".to_owned(),
            }
        }
    }
}

/// The last lines a failed step printed, up to its error.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Excerpt {
    pub lines: Vec<String>,
    /// Lines the step printed before them.
    pub skipped: usize,
}

/// Reads why the run `run_id` of the checkout at `root` failed, with the user's own `gh`.
pub fn failures(root: &Path, run_id: u64, cancel: &AtomicBool) -> Result<Failures, String> {
    let mut cmd = gh(root);
    cmd.args(["run", "view", &run_id.to_string(), "--json", "jobs"]);
    let out = run_read(cmd, Stdio::piped(), GH_TIMEOUT, Some(cancel), |mut out| {
        let mut data = Vec::new();
        out.read_to_end(&mut data).map(|_| data)
    })
    .map_err(|why| {
        let why = reason(&why);
        format!("The run could not be read: {why}. Check your connection and `gh auth status`.")
    })?;
    let all = parse_jobs(&out).ok_or("`gh` answered with something else than the run's jobs.")?;
    let more = all.len().saturating_sub(MOST_JOBS);
    let mut jobs = Vec::new();
    for job in all.into_iter().take(MOST_JOBS) {
        if cancel.load(Ordering::Acquire) {
            break;
        }
        let log = log_of(root, &job, cancel);
        jobs.push(FailedJob {
            id: job.id,
            name: job.name,
            url: job.url,
            steps: job.steps.into_iter().map(|s| s.name).collect(),
            log,
        });
    }
    Ok(Failures { jobs, more })
}

fn gh(root: &Path) -> Command {
    let mut cmd = Command::new("gh");
    cmd.current_dir(root)
        .env("GH_PROMPT_DISABLED", "1")
        .env("NO_COLOR", "1");
    cmd
}

#[derive(Debug, PartialEq, Eq)]
struct Job {
    id: u64,
    name: String,
    url: String,
    steps: Vec<Step>,
}

/// A failed step and when it ran, in Unix ms to the second.
#[derive(Debug, PartialEq, Eq)]
struct Step {
    name: String,
    from: i64,
    until: i64,
}

fn parse_jobs(stdout: &[u8]) -> Option<Vec<Job>> {
    #[derive(Deserialize)]
    struct View {
        jobs: Vec<RawJob>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct RawJob {
        database_id: u64,
        name: String,
        #[serde(default)]
        url: String,
        status: String,
        #[serde(default)]
        conclusion: Option<String>,
        #[serde(default)]
        steps: Option<Vec<RawStep>>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct RawStep {
        name: String,
        status: String,
        #[serde(default)]
        conclusion: Option<String>,
        #[serde(default)]
        started_at: Option<String>,
        #[serde(default)]
        completed_at: Option<String>,
    }
    let failed = |status: &str, conclusion: &Option<String>| {
        RunState::of(status, conclusion.as_deref().unwrap_or_default()) == RunState::Failed
    };
    let ms = |at: &Option<String>| at.as_deref().and_then(crate::usage::parse_iso_ms);
    let view: View = serde_json::from_slice(stdout).ok()?;
    Some(
        view.jobs
            .into_iter()
            .filter(|j| failed(&j.status, &j.conclusion))
            .map(|j| Job {
                id: j.database_id,
                name: j.name,
                url: j.url,
                steps: j
                    .steps
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|s| failed(&s.status, &s.conclusion))
                    .map(|s| Step {
                        from: ms(&s.started_at).unwrap_or(i64::MIN),
                        until: ms(&s.completed_at).unwrap_or(i64::MAX),
                        name: s.name,
                    })
                    .collect(),
            })
            .collect(),
    )
}

/// `https://<host>/<owner>/<repo>/actions/runs/…` as the host and the path of its API.
fn api_of(job: &Job) -> Option<(&str, String)> {
    let mut parts = job.url.strip_prefix("https://")?.split('/');
    let mut part = || {
        parts.next().filter(|p| {
            !p.is_empty()
                && !p.starts_with(['-', '.'])
                && p.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        })
    };
    let (host, owner, repo) = (part()?, part()?, part()?);
    let id = job.id;
    Some((host, format!("repos/{owner}/{repo}/actions/jobs/{id}/logs")))
}

fn log_of(root: &Path, job: &Job, cancel: &AtomicBool) -> Log {
    let Some((host, path)) = api_of(job) else {
        return Log::Unread("the job's address is none of GitHub's".to_owned());
    };
    Log::of(|flag| {
        let mut cmd = gh(root);
        cmd.arg("api")
            .args(flag)
            .args(["--hostname", host])
            .arg(&path);
        let times = job.steps.iter().map(|s| (s.from, s.until)).collect();
        run_read(cmd, Stdio::piped(), LOG_TIMEOUT, Some(cancel), move |out| {
            excerpt(out, times)
        })
    })
}

/// Reads a job's log, however long, and keeps the end of what was printed in `times`.
fn excerpt(out: impl Read, times: Vec<(i64, i64)>) -> std::io::Result<Excerpt> {
    let mut out = BufReader::new(out);
    let mut line = Vec::new();
    let mut tail = Tail::default();
    let mut within = times.is_empty();
    loop {
        line.clear();
        if (&mut out).take(LONGEST_READ).read_until(b'\n', &mut line)? == 0 {
            break;
        }
        if line.last() != Some(&b'\n') {
            skip_line(&mut out)?;
        }
        let text = String::from_utf8_lossy(&line);
        let text = text
            .trim_start_matches('\u{feff}')
            .trim_end_matches(['\n', '\r']);
        // A line without a time belongs to the one before it.
        let (at, text) = match text.split_once(' ').unwrap_or((text, "")) {
            (stamp, rest) if stamp.ends_with('Z') => match crate::usage::parse_iso_ms(stamp) {
                Some(at) => (Some(at), rest),
                None => (None, text),
            },
            _ => (None, text),
        };
        if let Some(at) = at.filter(|_| !times.is_empty()) {
            within = times
                .iter()
                .any(|(from, until)| *from <= at && at < until.saturating_add(1000));
        }
        if within {
            tail.push(text);
        }
    }
    Ok(tail.finish())
}

fn skip_line(out: &mut impl BufRead) -> std::io::Result<()> {
    loop {
        let chunk = out.fill_buf()?;
        if chunk.is_empty() {
            return Ok(());
        }
        let (used, over) = match chunk.iter().position(|b| *b == b'\n') {
            Some(at) => (at + 1, true),
            None => (chunk.len(), false),
        };
        out.consume(used);
        if over {
            return Ok(());
        }
    }
}

/// The last lines up to the last error; what follows it is the job's cleaning up.
#[derive(Default)]
struct Tail {
    lines: VecDeque<String>,
    bytes: usize,
    seen: usize,
    /// How many of `lines` come after the last error, once there was one.
    after: Option<usize>,
    /// The same without the bound.
    since: usize,
}

impl Tail {
    fn push(&mut self, text: &str) {
        let text = plain(text);
        let (text, error) = match text.strip_prefix("##[error]") {
            Some(text) => (format!("error: {text}"), true),
            None if text == "##[endgroup]" => return,
            None => match text.strip_prefix("##[").and_then(|t| t.split_once(']')) {
                Some((_, rest)) => (rest.to_owned(), false),
                None => (text, false),
            },
        };
        // What comes after an error is kept only if a later error makes it matter.
        self.seen += 1;
        if error {
            self.after = Some(0);
            self.since = 0;
        } else if let Some(after) = &mut self.after {
            *after += 1;
            self.since += 1;
        }
        self.bytes += text.len() + 1;
        self.lines.push_back(text);
        let after = self.after.unwrap_or(0);
        if self.after.is_some() && after >= MOST_LINES {
            // The error would be pushed out: drop the oldest line after it instead.
            let at = self.lines.len() - after;
            if let Some(line) = self.lines.remove(at) {
                self.bytes -= line.len() + 1;
            }
            self.after = Some(after - 1);
        }
        while self.lines.len() - self.after.unwrap_or(0) > MOST_LINES {
            self.drop_first();
        }
    }

    fn drop_first(&mut self) {
        if let Some(line) = self.lines.pop_front() {
            self.bytes -= line.len() + 1;
        }
    }

    fn finish(mut self) -> Excerpt {
        for _ in 0..self.after.unwrap_or(0) {
            if let Some(line) = self.lines.pop_back() {
                self.bytes -= line.len() + 1;
            }
        }
        while self.bytes > MOST_BYTES && self.lines.len() > 1 {
            self.drop_first();
        }
        while self.lines.front().is_some_and(|l| l.trim().is_empty()) {
            self.drop_first();
        }
        while self.lines.back().is_some_and(|l| l.trim().is_empty()) {
            self.lines.pop_back();
        }
        let seen = self.seen - self.since;
        Excerpt {
            skipped: seen.saturating_sub(self.lines.len()),
            lines: self.lines.into(),
        }
    }
}

/// `text` without colors and other control sequences, cut to a readable length.
fn plain(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    let mut kept = 0;
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            match chars.next() {
                Some('[') => while chars.next_if(|c| !('@'..='~').contains(c)).is_some() {},
                Some(']') => {
                    while chars
                        .next_if(|c| !matches!(c, '\u{7}' | '\u{1b}'))
                        .is_some()
                    {}
                    if chars.next() == Some('\u{1b}') {
                        chars.next();
                    }
                    continue;
                }
                _ => continue,
            }
            chars.next();
        } else if c == '\t' || !c.is_control() {
            if kept == LONGEST_LINE {
                out.push('…');
                break;
            }
            kept += 1;
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(log: &str, times: &[(&str, &str)]) -> Excerpt {
        let ms = |t: &str| crate::usage::parse_iso_ms(t).unwrap();
        let times = times.iter().map(|(a, b)| (ms(a), ms(b))).collect();
        excerpt(log.as_bytes(), times).unwrap()
    }

    #[test]
    fn a_failed_steps_output_ends_at_its_error() {
        let log = "\u{feff}2026-12-23T18:01:37.8Z building\n\
            2026-12-23T18:01:38.1Z ##[group]Run cargo test\n\
            2026-12-23T18:01:38.1Z ##[endgroup]\n\
            2026-12-23T18:06:40.0Z \u{1b}[1m\u{1b}[91merror\u{1b}[0m: test failed \u{1b}]8;;http://x\u{1b}\\link\u{1b}]8;;\u{7}\r\n\
            without a time\n\
            2026-12-23T18:06:40.2Z ##[error]Process completed with exit code 101.\n\
            2026-12-23T18:06:40.4Z Post job cleanup.\n\
            2026-12-23T18:06:41.1Z [command]git version\n";
        let step = [("2026-12-23T18:01:38Z", "2026-12-23T18:06:40Z")];
        assert_eq!(
            read(log, &step).lines,
            [
                "Run cargo test",
                "error: test failed link",
                "without a time",
                "error: Process completed with exit code 101."
            ]
        );
        // A job that ended before any step has only its whole log.
        assert_eq!(read(log, &[]).lines[0], "building");
        assert_eq!(read("", &step), Excerpt::default());
    }

    #[test]
    fn a_long_log_keeps_its_last_lines_and_the_error() {
        use std::fmt::Write;
        let mut log = String::new();
        for i in 0..10_000 {
            let _ = writeln!(log, "2026-12-23T18:00:00.0Z line {i}");
        }
        log.push_str("2026-12-23T18:00:00.0Z ##[error]boom\n");
        for i in 0..500 {
            let _ = writeln!(log, "2026-12-23T18:00:00.0Z clean {i}");
        }
        let step = [("2026-12-23T18:00:00Z", "2026-12-23T18:00:00Z")];
        let kept = read(&log, &step);
        assert_eq!(kept.lines.len(), MOST_LINES);
        assert_eq!(kept.lines.last().unwrap(), "error: boom");
        assert_eq!(kept.lines[0], format!("line {}", 10_001 - MOST_LINES));
        assert_eq!(kept.skipped, 10_001 - MOST_LINES);

        // Long lines are cut, and all of it stays small enough for a message.
        let wide = format!("{}\nend\n", "é".repeat(100_000)).repeat(200);
        let kept = read(&wide, &[]);
        assert_eq!(kept.lines.last().unwrap(), "end");
        assert!(kept.lines.iter().map(|l| l.len() + 1).sum::<usize>() <= MOST_BYTES);
        let wide = &kept.lines[kept.lines.len() - 2];
        assert_eq!(wide.chars().count(), LONGEST_LINE + 1);
        assert_eq!(kept.skipped + kept.lines.len(), 400);
    }

    #[test]
    fn only_failed_jobs_and_steps_are_read_and_only_github_paths_are_asked() {
        let json = br#"{"jobs":[
          {"databaseId":1,"name":"windows","url":"https://github.com/o/r/actions/runs/9/job/1","status":"completed","conclusion":"success","steps":[]},
          {"databaseId":2,"name":"check","url":"https://ghe.example/o/r.x/actions/runs/9/job/2","status":"completed","conclusion":"failure","steps":[
            {"name":"Set up","number":1,"status":"completed","conclusion":"success","startedAt":"2026-12-23T18:01:00Z","completedAt":"2026-12-23T18:01:01Z"},
            {"name":"Test","number":2,"status":"completed","conclusion":"failure","startedAt":"2026-12-23T18:01:38Z","completedAt":"2026-12-23T18:06:40Z"},
            {"name":"Build","number":3,"status":"completed","conclusion":"skipped"}]},
          {"databaseId":3,"name":"live","url":"","status":"in_progress","conclusion":"","steps":null}]}"#;
        let jobs = parse_jobs(json).unwrap();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].steps.len(), 1);
        assert_eq!(jobs[0].steps[0].name, "Test");
        assert_eq!(
            api_of(&jobs[0]),
            Some(("ghe.example", "repos/o/r.x/actions/jobs/2/logs".to_owned()))
        );
        for url in [
            "http://h/o/r/",
            "https://h/o",
            "https://h/../r/x",
            "https://h/o?a/r/",
        ] {
            let job = Job {
                id: 1,
                name: String::new(),
                url: url.to_owned(),
                steps: Vec::new(),
            };
            assert_eq!(api_of(&job), None, "{url}");
        }
        assert_eq!(parse_jobs(b"not json"), None);
    }

    #[test]
    fn a_missing_log_is_told_from_one_that_could_not_be_read() {
        let excerpt = Excerpt {
            lines: vec!["boom".into()],
            skipped: 0,
        };
        let failed = |said: &str| Err(NoOutput::Failed(said.to_owned()));
        // An older gh is asked again without the flag, and nothing else is.
        let asked = std::cell::Cell::new(0);
        let log = Log::of(|flag| {
            asked.set(asked.get() + 1);
            match flag {
                Some(_) => failed("unknown flag: --allow-escape-sequences\n\nUsage: gh api\n"),
                None => Ok(excerpt.clone()),
            }
        });
        assert_eq!((log, asked.get()), (Log::Read(excerpt), 2));
        assert_eq!(Log::of(|_| Ok(Excerpt::default())), Log::Empty);
        for (answer, says) in [
            (failed("gh: Not Found (HTTP 404)\n"), None),
            (failed("gh: Gone (HTTP 410)\n"), None),
            (
                failed("gh: Bad credentials (HTTP 401)\n"),
                Some("Bad credentials (HTTP 401)"),
            ),
            (
                failed("\ngh: API rate limit exceeded for user ID 1. (HTTP 403)\n"),
                Some("API rate limit exceeded for user ID 1. (HTTP 403)"),
            ),
            (
                failed("error connecting to api.github.com\ncheck your internet connection\n"),
                Some("error connecting to api.github.com"),
            ),
            (failed(""), Some("`gh` failed without a word")),
            (
                Err(NoOutput::Stopped),
                Some("GitHub did not answer in time"),
            ),
            (
                Err(NoOutput::NotStarted),
                Some("the `gh` command could not be started"),
            ),
        ] {
            asked.set(0);
            let log = Log::of(|_| {
                asked.set(asked.get() + 1);
                answer.clone()
            });
            let want = says.map_or(Log::Missing, |why| Log::Unread(why.to_owned()));
            assert_eq!((log, asked.get()), (want, 1));
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_command_that_fails_is_quoted() {
        let run = |script: &str| {
            let mut cmd = Command::new("sh");
            cmd.args(["-c", script]);
            let wait = Duration::from_secs(20);
            run_read(cmd, Stdio::piped(), wait, None, |out| {
                excerpt(out, Vec::new())
            })
        };
        // More than a pipe holds.
        let loud = "echo 'gh: Not Found (HTTP 404)' >&2; head -c 300000 /dev/zero >&2; exit 1";
        let Err(NoOutput::Failed(said)) = run(loud) else {
            panic!("it failed");
        };
        assert!(said.starts_with("gh: Not Found (HTTP 404)\n") && said.len() == 4096);
        assert_eq!(run("echo one; echo no >&2").unwrap().lines, ["one"]);
    }

    /// Needs `gh` with a login: `OMPDECK_CI_RUN=<checkout>:<run id>`.
    #[test]
    #[ignore = "reads a real run from GitHub"]
    fn a_real_failed_run_is_read() {
        let Ok(at) = std::env::var("OMPDECK_CI_RUN") else {
            return;
        };
        let (root, run) = at.rsplit_once(':').unwrap();
        let read = failures(
            Path::new(root),
            run.parse().unwrap(),
            &AtomicBool::new(false),
        );
        for job in &read.as_ref().unwrap().jobs {
            println!("{} {:?} {}", job.name, job.steps, job.url);
            let log = job.log.excerpt().unwrap();
            println!("({} before)\n{}", log.skipped, log.lines.join("\n"));
        }
        assert!(!read.unwrap().jobs.is_empty());
    }
}
