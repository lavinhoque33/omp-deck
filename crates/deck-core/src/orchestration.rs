//! Read-only worktree inspection for the orchestration worker. Git merge previews use a
//! disposable object store and index; no Git command writes to a user's checkout or repository.

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::git::{self, GitBytes};
use crate::worktree::{self, Checkout};

const SCAN_LIMIT: Duration = Duration::from_secs(8);
const COMMAND_LIMIT: Duration = Duration::from_secs(2);
const LIST_BYTES: usize = 256 * 1024;
const SNAPSHOT_BYTES: usize = 1024 * 1024;
const PREVIEW_BYTES: usize = 6 * 1024;
const REPORT_BYTES: usize = 32 * 1024;
const MAX_CHECKOUTS: usize = 48;
const MAX_SIBLING_PROBES: usize = 64;
const MAX_SCANNED_PATHS: usize = 4096;
const MAX_RISK_PATHS: usize = 16;
const MAX_RISK_PATH_BYTES: usize = 128;
const MAX_RISK_WARNING_BYTES: usize = 512;
const MAX_PATH_BYTES: usize = 300;
const MAX_ERROR_BYTES: usize = 280;

/// File overlap is not necessarily a conflict. A warning means the comparison is incomplete.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Risk {
    pub overlap: Vec<String>,
    pub conflicts: Vec<String>,
    pub warning: Option<String>,
}

type Paths = BTreeSet<Vec<u8>>;
type ScanResult<T> = Result<T, String>;

struct Budget(Instant);

impl Budget {
    fn new() -> Self {
        Self(Instant::now() + SCAN_LIMIT)
    }

    fn run(&self, cmd: Command, cap: usize) -> ScanResult<GitBytes> {
        let remaining = self.0.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err("worktree scan time limit reached".into());
        }
        git::run_bytes(cmd, remaining.min(COMMAND_LIMIT), cap as u64 + 1)
            .map_err(|err| err.to_string())
    }

    fn checked(&self, cmd: Command, cap: usize) -> ScanResult<Vec<u8>> {
        let out = self.run(cmd, cap)?;
        if out.stdout.len() > cap {
            return Err("Git output exceeded the scan limit".into());
        }
        if !out.ok() {
            return Err(git_failure(&out));
        }
        Ok(out.stdout)
    }
}

fn git_failure(out: &GitBytes) -> String {
    let err = out.stderr.lines().find(|line| !line.is_empty());
    err.map_or_else(
        || format!("Git exited with {:?}", out.code),
        |line| bounded(line, MAX_ERROR_BYTES),
    )
}

fn command(cwd: &Path, options: &[&str], args: &[&str]) -> Command {
    let mut cmd = git::command(cwd, options, true);
    cmd.args(args)
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_NO_REPLACE_OBJECTS", "1");
    // A ctl-launched deck may have inherited a repo or alternate index from its own caller.
    for name in [
        "GIT_DIR",
        "GIT_COMMON_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_NAMESPACE",
    ] {
        cmd.env_remove(name);
    }
    cmd
}

fn oid(bytes: &[u8]) -> ScanResult<String> {
    let hex = bytes.trim_ascii();
    if !matches!(hex.len(), 40 | 64) || !hex.iter().all(u8::is_ascii_hexdigit) {
        return Err("unexpected Git object ID".into());
    }
    Ok(String::from_utf8_lossy(hex).into_owned())
}

fn commit(budget: &Budget, cwd: &Path, spec: &str) -> ScanResult<String> {
    let spec = format!("{spec}^{{commit}}");
    oid(&budget.checked(
        command(
            cwd,
            &[],
            &["rev-parse", "--verify", "--end-of-options", &spec],
        ),
        128,
    )?)
}

struct Branch {
    head: String,
    target: String,
    ancestor: String,
    paths: Paths,
    multiple_bases: bool,
}

impl Branch {
    fn scan(
        budget: &Budget,
        repo: &Checkout,
        base: Option<&str>,
        head: String,
    ) -> ScanResult<Self> {
        let target = match base {
            Some(base) => commit(budget, &repo.root, base),
            None => commit(budget, &repo.primary, "HEAD"),
        }
        .map_err(|err| format!("Cannot resolve the current base: {err}"))?;
        let (ancestor, multiple_bases) = if head == target {
            (head.clone(), false)
        } else {
            let common = budget
                .checked(
                    command(&repo.root, &[], &["merge-base", "--all", &target, &head]),
                    1024,
                )
                .map_err(|err| format!("Cannot find a shared merge base: {err}"))?;
            let mut bases = common
                .split(|&b| b == b'\n')
                .filter(|base| !base.is_empty());
            (
                oid(bases.next().unwrap_or_default())?,
                bases.next().is_some(),
            )
        };
        let paths = diff_paths(budget, &repo.root, &ancestor, &head)?;
        Ok(Self {
            head,
            target,
            ancestor,
            paths,
            multiple_bases,
        })
    }
}

fn diff_paths(budget: &Budget, root: &Path, from: &str, to: &str) -> ScanResult<Paths> {
    if from == to {
        return Ok(Paths::new());
    }
    // No rename detection here: a rename is a deletion and an addition, and both names
    // must participate in overlap even if similarity detection would not pair them.
    let out = budget.checked(
        command(
            root,
            &[],
            &[
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--no-renames",
                "--ignore-submodules=dirty",
                "--name-only",
                "-z",
                from,
                to,
                "--",
            ],
        ),
        LIST_BYTES,
    )?;
    let mut paths = Paths::new();
    for (i, path) in nul_records(&out)?.enumerate() {
        if i == MAX_SCANNED_PATHS {
            return Err("Committed changes exceed the path scan limit".into());
        }
        paths.insert(path.to_vec());
    }
    Ok(paths)
}

fn nul_records(bytes: &[u8]) -> ScanResult<impl Iterator<Item = &[u8]>> {
    if !bytes.is_empty() && !bytes.ends_with(b"\0") {
        return Err("incomplete Git path list".into());
    }
    Ok(bytes.split(|&b| b == 0).filter(|record| !record.is_empty()))
}

#[derive(Default)]
struct Dirty {
    staged: Paths,
    unstaged: Paths,
    untracked: Paths,
    unresolved: Paths,
}

impl Dirty {
    fn scan(budget: &Budget, root: &Path, policy: &Policy) -> ScanResult<Self> {
        let out = budget.checked(
            policy.command(
                root,
                &[
                    "status",
                    "--porcelain=v1",
                    "-z",
                    "--untracked-files=all",
                    "--no-renames",
                    "--ignore-submodules=dirty",
                ],
            ),
            LIST_BYTES,
        )?;
        let mut dirty = Self::default();
        for (i, record) in nul_records(&out)?.enumerate() {
            if i == MAX_SCANNED_PATHS {
                return Err("Dirty changes exceed the path scan limit".into());
            }
            let [x, y, b' ', path @ ..] = record else {
                return Err("unexpected Git status record".into());
            };
            let path = path.strip_suffix(b"/").unwrap_or(path);
            if path.is_empty() {
                return Err("empty path in Git status".into());
            }
            if (*x, *y) == (b'?', b'?') {
                dirty.untracked.insert(path.to_vec());
            } else if *x == b'U' || *y == b'U' || matches!((*x, *y), (b'A', b'A') | (b'D', b'D')) {
                dirty.unresolved.insert(path.to_vec());
            } else {
                if *x != b' ' {
                    dirty.staged.insert(path.to_vec());
                }
                if *y != b' ' {
                    dirty.unstaged.insert(path.to_vec());
                }
            }
        }
        Ok(dirty)
    }

    fn tracked(&self) -> bool {
        !self.staged.is_empty() || !self.unstaged.is_empty()
    }
}

/// External clean/process filters may run even on status or diff; don't run repository commands.
/// Merge drivers are never loaded in the scratch repo.
#[derive(Default)]
struct Policy {
    overrides: Vec<String>,
    filters: BTreeSet<String>,
    custom_merge: bool,
}

impl Policy {
    fn read(budget: &Budget, root: &Path) -> ScanResult<Self> {
        let out = budget.run(command(root, &[], &[
            "config", "--null", "--name-only", "--get-regexp",
            r"^(filter\..*\.(clean|process|required)|merge\..*\.driver|merge\.(default|renames|renamelimit|renormalize)|diff\.renamelimit|core\.attributesfile)$",
        ]), 8192)?;
        if out.code == Some(1) && out.stdout.is_empty() && out.stderr.is_empty() {
            return Ok(Self::default());
        }
        if !out.ok() || out.stdout.len() > 8192 {
            return Err(if out.ok() {
                "Git configuration exceeded the scan limit".into()
            } else {
                git_failure(&out)
            });
        }
        let mut policy = Self::default();
        for key in nul_records(&out.stdout)?.collect::<BTreeSet<_>>() {
            let key = std::str::from_utf8(key).map_err(|_| "unsupported Git config key")?;
            if let Some(filter) = key.strip_prefix("filter.") {
                if let Some((driver, _)) = filter.rsplit_once('.') {
                    policy.filters.insert(driver.to_owned());
                }
                let disabled = if key.ends_with(".required") {
                    "false"
                } else {
                    ""
                };
                policy
                    .overrides
                    .extend(["-c".into(), format!("{key}={disabled}")]);
            } else {
                policy.custom_merge = true;
            }
        }
        Ok(policy)
    }

    /// A configured driver (often global Git LFS) doesn't mean these edits use it.
    /// Only a worktree-to-index comparison needs clean filters; staged and committed
    /// blobs are already in Git's object store. Keep argv bounded on Windows.
    fn skipped_filter(&self, budget: &Budget, root: &Path, dirty: &Dirty) -> ScanResult<bool> {
        if self.filters.is_empty() {
            return Ok(false);
        }
        let mut paths = dirty.unstaged.iter().peekable();
        while paths.peek().is_some() {
            let mut cmd = self.command(root, &["check-attr", "-z", "filter", "--"]);
            let mut bytes = 0;
            while let Some(path) = paths.peek() {
                if bytes > 0 && bytes + path.len() > 8192 {
                    break;
                }
                bytes += path.len() + 3;
                #[cfg(unix)]
                {
                    use std::os::unix::ffi::OsStrExt;
                    cmd.arg(std::ffi::OsStr::from_bytes(path));
                }
                #[cfg(not(unix))]
                cmd.arg(std::str::from_utf8(path).map_err(|_| "Invalid Git attribute path")?);
                paths.next();
            }
            let out = budget.checked(cmd, LIST_BYTES)?;
            // -z returns triples of path, attribute and value.
            for value in nul_records(&out)?.skip(2).step_by(3) {
                let driver = std::str::from_utf8(value).map_err(|_| "Invalid Git filter name")?;
                if self.filters.contains(driver) {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    fn command(&self, root: &Path, args: &[&str]) -> Command {
        let mut cmd = command(root, &[], &[]);
        cmd.args(&self.overrides).args(args);
        cmd
    }
}

const PATCH_ARGS: &[&str] = &[
    "-c",
    "core.bigFileThreshold=1m",
    "-c",
    "core.quotePath=true",
    "-c",
    "diff.autoRefreshIndex=false",
    "-c",
    "diff.relative=false",
    "--no-pager",
    "diff",
    "--no-ext-diff",
    "--no-textconv",
    "--no-color",
    "--src-prefix=a/",
    "--dst-prefix=b/",
    "--ignore-submodules=dirty",
    "--submodule=short",
    "--no-renames",
    "-U3",
];

fn patch(root: &Path, policy: &Policy, extra: &[&str]) -> Command {
    let mut cmd = policy.command(root, PATCH_ARGS);
    cmd.args(extra).arg("--");
    cmd
}

fn linked(cwd: &Path) -> ScanResult<Checkout> {
    worktree::checkout_of(cwd)
        .filter(|checkout| checkout.root != checkout.primary)
        .ok_or_else(|| "Expected an existing linked git worktree".into())
}

fn operation(budget: &Budget, repo: &Checkout) -> ScanResult<bool> {
    let raw = budget.checked(
        command(&repo.root, &[], &["rev-parse", "--absolute-git-dir"]),
        16 * 1024,
    )?;
    let raw = String::from_utf8_lossy(&raw);
    let directory = git::native(raw.trim_end_matches(['\r', '\n']));
    Ok([
        "MERGE_HEAD",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "REBASE_HEAD",
        "rebase-merge",
        "rebase-apply",
        "sequencer",
    ]
    .iter()
    .any(|name| directory.join(name).exists()))
}

struct Scratch(tempfile::TempDir);

impl Scratch {
    fn new(budget: &Budget, primary: &Path, sha256: bool) -> ScanResult<Self> {
        let repo = Self(tempfile::tempdir().map_err(|err| err.to_string())?);
        let format = if sha256 {
            "--object-format=sha256"
        } else {
            "--object-format=sha1"
        };
        budget.checked(
            repo.command(&["init", "--bare", "--template=", format]),
            8192,
        )?;
        // `info/alternates` is newline delimited; it avoids OS-specific parsing of the
        // environment variable's colon/semicolon delimiters and permits spaces in paths.
        let objects = primary.join(".git/objects");
        let mut path = objects.as_os_str().as_encoded_bytes().to_vec();
        if path.contains(&b'\n') || path.contains(&b'\r') {
            return Err("cannot represent the repository's object path in a Git alternate".into());
        }
        path.push(b'\n');
        fs::write(repo.0.path().join("objects/info/alternates"), path)
            .map_err(|err| err.to_string())?;
        // A shallow boundary is not an ordinary parent edge; the scratch repo must respect it.
        let shallow = primary.join(".git/shallow");
        if shallow.is_file() {
            let meta = fs::metadata(&shallow).map_err(|err| err.to_string())?;
            if meta.len() > LIST_BYTES as u64 {
                return Err("the repository's shallow history exceeds the scan limit".into());
            }
            fs::copy(shallow, repo.0.path().join("shallow")).map_err(|err| err.to_string())?;
        }
        Ok(repo)
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = command(self.0.path(), &[], args);
        cmd.env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_ATTR_NOSYSTEM", "1")
            .env(
                "GIT_CONFIG_GLOBAL",
                if cfg!(windows) { "NUL" } else { "/dev/null" },
            )
            .env_remove("GIT_CONFIG_COUNT")
            .env_remove("GIT_CONFIG_PARAMETERS")
            .env_remove("GIT_ATTR_SOURCE");
        cmd
    }

    fn snapshot(&self, budget: &Budget, scan: &Scan) -> ScanResult<String> {
        let head = scan
            .branch
            .as_ref()
            .map(|branch| branch.head.as_str())
            .ok_or("unknown branch head")?;
        let bytes = budget.checked(
            patch(
                &scan.repo.root,
                &scan.policy,
                &["--binary", "--full-index", head],
            ),
            SNAPSHOT_BYTES,
        )?;
        if bytes.is_empty() {
            return Ok(head.to_owned());
        }
        fs::write(self.0.path().join("dirty.patch"), bytes).map_err(|err| err.to_string())?;
        budget.checked(self.command(&["read-tree", "--reset", "-i", head]), 8192)?;
        budget.checked(
            self.command(&[
                "apply",
                "--cached",
                "--binary",
                "--whitespace=nowarn",
                "--",
                "dirty.patch",
            ]),
            8192,
        )?;
        let tree = oid(&budget.checked(self.command(&["write-tree"]), 128)?)?;
        let mut cmd = self.command(&[
            "commit-tree",
            &tree,
            "-p",
            head,
            "-m",
            "OmpDeck worktree preview",
        ]);
        cmd.env("GIT_AUTHOR_NAME", "OmpDeck")
            .env("GIT_COMMITTER_NAME", "OmpDeck")
            .env("GIT_AUTHOR_EMAIL", "preview@ompdeck.local")
            .env("GIT_COMMITTER_EMAIL", "preview@ompdeck.local");
        oid(&budget.checked(cmd, 128)?)
    }

    fn merge(&self, budget: &Budget, left: &str, right: &str) -> ScanResult<Paths> {
        if left == right {
            return Ok(Paths::new());
        }
        let out = budget.run(
            self.command(&[
                "merge-tree",
                "--write-tree",
                "--name-only",
                "--messages",
                "-z",
                left,
                right,
            ]),
            LIST_BYTES,
        )?;
        if out.stdout.len() > LIST_BYTES {
            return Err("merge probe output exceeded the scan limit".into());
        }
        match out.code {
            Some(0) if out.stderr.is_empty() => Ok(Paths::new()),
            Some(1) => merge_conflicts(&out.stdout),
            Some(129) => self.legacy_merge(budget, left, right),
            _ => Err(git_failure(&out)),
        }
    }

    /// Before Git 2.38, merge-tree cannot run a real two-tip merge. Give merge-recursive
    /// an empty disposable worktree and seed only its index, never a checkout of the repo.
    fn legacy_merge(&self, budget: &Budget, left: &str, right: &str) -> ScanResult<Paths> {
        let bases = budget.checked(self.command(&["merge-base", "--all", left, right]), 4096)?;
        let work = tempfile::tempdir().map_err(|err| err.to_string())?;
        let cmd = |args: &[&str]| {
            let mut cmd = self.command(&[]);
            cmd.arg("-C")
                .arg(work.path())
                .env("GIT_DIR", self.0.path())
                .env("GIT_WORK_TREE", work.path())
                .env("GIT_INDEX_FILE", self.0.path().join("legacy-index"))
                .args(args);
            cmd
        };
        let mut merge = cmd(&["merge-recursive"]);
        for base in bases.split(|&b| b == b'\n').filter(|s| !s.is_empty()) {
            let base = oid(base)?;
            if base == left || base == right {
                return Ok(Paths::new());
            }
            merge.arg(base);
        }
        budget.checked(cmd(&["read-tree", "--reset", "-i", left]), 8192)?;
        merge.args(["--", left, right]);
        let out = budget.run(merge, LIST_BYTES)?;
        if out.ok() {
            return Ok(Paths::new());
        }
        if out.code != Some(1) {
            return Err(git_failure(&out));
        }
        let unmerged = budget.checked(cmd(&["ls-files", "-u", "-z"]), LIST_BYTES)?;
        let mut paths = Paths::new();
        for record in nul_records(&unmerged)? {
            let tab = memchr::memchr(b'\t', record).ok_or("Malformed unmerged index entry")?;
            paths.insert(record[tab + 1..].to_vec());
        }
        if paths.is_empty() {
            Err(git_failure(&out))
        } else {
            Ok(paths)
        }
    }
}

fn merge_conflicts(bytes: &[u8]) -> ScanResult<Paths> {
    if !bytes.ends_with(b"\0") {
        return Err("incomplete Git merge conflict list".into());
    }
    let mut fields = bytes[..bytes.len() - 1].split(|&byte| byte == 0);
    oid(fields.next().unwrap_or_default())?;
    let mut paths: Paths = fields
        .by_ref()
        .take_while(|field| !field.is_empty())
        .map(<[u8]>::to_vec)
        .collect();
    while let Some(count) = fields.next() {
        let count = std::str::from_utf8(count)
            .ok()
            .and_then(|n| n.parse::<usize>().ok())
            .filter(|&n| n <= 64)
            .ok_or("unexpected Git merge conflict record")?;
        let names: Vec<_> = fields.by_ref().take(count).collect();
        let kind = fields.next().ok_or("missing Git merge conflict type")?;
        fields.next().ok_or("missing Git merge conflict message")?;
        if kind.starts_with(b"CONFLICT") {
            paths.extend(
                names
                    .into_iter()
                    .filter(|name| !name.is_empty())
                    .map(<[u8]>::to_vec),
            );
        }
    }
    if paths.is_empty() {
        return Err("Git reported a merge conflict without a path".into());
    }
    Ok(paths)
}

struct Scan {
    index: usize,
    repo: Checkout,
    policy: Policy,
    branch: Option<Branch>,
    dirty: Option<Dirty>,
    paths: Paths,
    overlap: Paths,
    conflicts: Paths,
    warnings: Vec<String>,
    preview: Option<String>,
    preview_incomplete: bool,
}

impl Scan {
    fn new(budget: &Budget, index: usize, repo: Checkout, base: Option<&str>) -> Self {
        let mut warnings = Vec::new();
        let linked = repo.root != repo.primary;
        let branch = if linked {
            record(
                &mut warnings,
                commit(budget, &repo.root, "HEAD")
                    .and_then(|head| Branch::scan(budget, &repo, base, head)),
            )
        } else {
            None
        };
        let policy = record(&mut warnings, Policy::read(budget, &repo.root));
        let dirty = policy
            .as_ref()
            .and_then(|policy| record(&mut warnings, Dirty::scan(budget, &repo.root, policy)));
        let policy = policy.unwrap_or_default();
        let skipped_filter = dirty.as_ref().is_some_and(|changes| {
            record(
                &mut warnings,
                policy.skipped_filter(budget, &repo.root, changes),
            )
            .unwrap_or(true)
        });
        if skipped_filter {
            warnings.push("External Git filters were skipped; dirty changes may differ".into());
        }
        if policy.custom_merge || repo.primary.join(".git/info/attributes").is_file() {
            warnings.push("Custom Git merge settings are not used by the preview".into());
        }
        if branch.as_ref().is_some_and(|branch| branch.multiple_bases) {
            warnings.push("Multiple merge bases; the changed-path list uses one of them".into());
        }
        if dirty
            .as_ref()
            .is_some_and(|dirty| !dirty.staged.is_disjoint(&dirty.unstaged))
        {
            warnings.push("Some paths have both staged and unstaged edits; the merge preview uses the working copy".into());
        }
        if dirty
            .as_ref()
            .is_some_and(|dirty| !dirty.unresolved.is_empty())
            || record(&mut warnings, operation(budget, &repo)) == Some(true)
        {
            warnings.push("A Git operation or unresolved conflict is already in progress".into());
        }
        if linked && repo.branch.is_none() {
            warnings.push("Detached HEAD; check the branch before finishing".into());
        }
        let preview_incomplete = skipped_filter
            || policy.custom_merge
            || dirty.as_ref().is_none_or(|dirty| {
                !dirty.unresolved.is_empty() || !dirty.staged.is_disjoint(&dirty.unstaged)
            });
        Self {
            index,
            repo,
            policy,
            branch,
            dirty,
            paths: Paths::new(),
            overlap: Paths::new(),
            conflicts: Paths::new(),
            warnings,
            preview: None,
            preview_incomplete,
        }
    }

    fn collect_risk_paths(&mut self) {
        if let Some(branch) = &self.branch {
            self.paths.extend(branch.paths.iter().cloned());
        }
        if let Some(dirty) = &self.dirty {
            self.paths.extend(
                dirty
                    .staged
                    .iter()
                    .chain(&dirty.unstaged)
                    .chain(&dirty.untracked)
                    .chain(&dirty.unresolved)
                    .cloned(),
            );
            self.conflicts.extend(dirty.unresolved.iter().cloned());
        }
    }

    fn preview(&mut self, budget: &Budget, scratch: &Scratch) {
        let Some(branch) = &self.branch else { return };
        self.preview = Some(branch.head.clone());
        if self
            .dirty
            .as_ref()
            .is_some_and(|dirty| dirty.tracked() && dirty.unresolved.is_empty())
        {
            match scratch.snapshot(budget, self) {
                Ok(preview) => self.preview = Some(preview),
                Err(err) => {
                    self.preview_incomplete = true;
                    warn(
                        &mut self.warnings,
                        format!("Dirty merge preview unavailable: {err}"),
                    );
                }
            }
        }
    }

    fn finish(mut self) -> Risk {
        if self.overlap.len() > MAX_RISK_PATHS || self.conflicts.len() > MAX_RISK_PATHS {
            self.warnings
                .insert(0, "Some risk paths were omitted".into());
        }
        if self
            .overlap
            .iter()
            .chain(&self.conflicts)
            .any(|path| path.len() > MAX_RISK_PATH_BYTES - 3)
        {
            self.warnings
                .insert(0, "Long risk paths were shortened".into());
        }
        Risk {
            overlap: display_paths(&self.overlap),
            conflicts: display_paths(&self.conflicts),
            warning: (!self.warnings.is_empty())
                .then(|| bounded(&self.warnings.join("; "), MAX_RISK_WARNING_BYTES)),
        }
    }
}

fn display_paths(paths: &Paths) -> Vec<String> {
    paths
        .iter()
        .take(MAX_RISK_PATHS)
        .map(|path| display_path(path, MAX_RISK_PATH_BYTES))
        .collect()
}

fn display_path(path: &[u8], cap: usize) -> String {
    // Keep paths single-line without letting replacement characters inflate beyond the cap.
    bounded(
        &String::from_utf8_lossy(path).replace(['\n', '\t'], " "),
        cap,
    )
}

fn bounded(text: &str, bytes: usize) -> String {
    // Escape control characters before sending status/patches to an agent or displaying paths.
    let mut out = String::new();
    for ch in text.chars() {
        let ch = if ch.is_control() && !matches!(ch, '\n' | '\t') {
            '�'
        } else {
            ch
        };
        if out.len() + ch.len_utf8() > bytes.saturating_sub(3) {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

fn warn(warnings: &mut Vec<String>, message: String) {
    // Keep repetitive errors bounded if the repository or Git is unavailable across many peers.
    if warnings.len() < 8 && !warnings.contains(&message) {
        warnings.push(message);
    }
}

fn record<T>(warnings: &mut Vec<String>, result: ScanResult<T>) -> Option<T> {
    match result {
        Ok(value) => Some(value),
        Err(err) => {
            warn(warnings, err);
            None
        }
    }
}

/// For both equal paths and `file`/`file/descendant` collisions, retain the actual paths that
/// each checkout changed. Use sorted paths so disjoint pairs don't do a nested path scan.
fn shared(left: &Paths, right: &Paths) -> Paths {
    let mut out = Paths::new();
    let mut scan = |source: &Paths, other: &Paths| {
        for path in source {
            if other.contains(path.as_slice()) {
                out.insert(path.clone());
            }
            for slash in memchr::memchr_iter(b'/', path) {
                if let Some(parent) = other.get(&path[..slash]) {
                    out.insert(parent.clone());
                    out.insert(path.clone());
                }
            }
        }
    };
    scan(left, right);
    scan(right, left);
    out
}

fn untracked_conflicts(scan: &mut Scan, other: &Paths) -> Paths {
    let collisions = scan
        .dirty
        .as_ref()
        .map_or_else(Paths::new, |dirty| shared(&dirty.untracked, other));
    if !collisions.is_empty() {
        warn(
            &mut scan.warnings,
            "Untracked paths may be overwritten by a merge; their contents were not compared"
                .into(),
        );
        scan.conflicts.extend(collisions.iter().cloned());
    }
    collisions
}

/// Compare linked worktree roots within each primary repository. `base` is the current local ref
/// (or the primary checkout's HEAD if omitted), not a remote request. Call from a worker.
/// Unknown comparisons return a warning rather than an empty all-clear.
pub fn risks(checkouts: &[(PathBuf, Option<String>)]) -> HashMap<PathBuf, Risk> {
    let budget = Budget::new();
    let mut result = HashMap::with_capacity(checkouts.len());
    let mut groups: Vec<(PathBuf, Vec<Scan>)> = Vec::new();
    for (index, (path, base)) in checkouts.iter().enumerate() {
        if index < MAX_CHECKOUTS {
            match linked(path) {
                Ok(repo) => {
                    let primary = repo.primary.clone();
                    let mut scan = Scan::new(&budget, index, repo, base.as_deref());
                    scan.collect_risk_paths();
                    if let Some((_, scans)) = groups.iter_mut().find(|(path, _)| *path == primary) {
                        scans.push(scan);
                    } else {
                        groups.push((primary, vec![scan]));
                    }
                    continue;
                }
                Err(err) => {
                    result.insert(
                        path.clone(),
                        Risk {
                            warning: Some(err),
                            ..Risk::default()
                        },
                    );
                }
            }
        } else {
            result.insert(
                path.clone(),
                Risk {
                    warning: Some("Worktree count exceeds the scan limit".into()),
                    ..Risk::default()
                },
            );
        }
    }
    let mut sibling_probes = 0;
    for (primary, mut scans) in groups {
        let mut scratch = None;
        for scan in &mut scans {
            let Some(branch) = &scan.branch else { continue };
            if scan
                .dirty
                .as_ref()
                .is_some_and(|dirty| !dirty.untracked.is_empty())
            {
                let paths = diff_paths(&budget, &scan.repo.root, &branch.ancestor, &branch.target);
                if let Some(paths) = record(&mut scan.warnings, paths) {
                    untracked_conflicts(scan, &paths);
                }
            }
            if scratch.is_none() {
                scratch = Some(Scratch::new(
                    &budget,
                    &primary,
                    scan.branch.as_ref().is_some_and(|b| b.head.len() == 64),
                ));
            }
            match &scratch {
                Some(Ok(scratch)) => {
                    scan.preview(&budget, scratch);
                    if let (Some(branch), Some(preview)) = (&scan.branch, &scan.preview) {
                        match scratch.merge(&budget, &branch.target, preview) {
                            Ok(conflicts) => scan.conflicts.extend(conflicts),
                            Err(err) => warn(
                                &mut scan.warnings,
                                format!("Base merge preview unavailable: {err}"),
                            ),
                        }
                    }
                }
                Some(Err(err)) => warn(
                    &mut scan.warnings,
                    format!("Merge preview unavailable: {err}"),
                ),
                None => {}
            }
        }
        for i in 0..scans.len() {
            let (left, siblings) = scans.split_at_mut(i + 1);
            let a = &mut left[i];
            for b in siblings {
                if a.repo.root == b.repo.root {
                    continue;
                }
                let overlap = shared(&a.paths, &b.paths);
                a.overlap.extend(overlap.iter().cloned());
                b.overlap.extend(overlap);
                b.conflicts.extend(untracked_conflicts(a, &b.paths));
                a.conflicts.extend(untracked_conflicts(b, &a.paths));
                if a.dirty.is_none()
                    || b.dirty.is_none()
                    || a.branch.is_none()
                    || b.branch.is_none()
                {
                    for scan in [&mut *a, &mut *b] {
                        warn(
                            &mut scan.warnings,
                            "A sibling's changed paths could not be fully scanned".into(),
                        );
                    }
                }
                if a.preview_incomplete || b.preview_incomplete {
                    for scan in [&mut *a, &mut *b] {
                        warn(
                            &mut scan.warnings,
                            "A sibling merge preview may omit local changes or settings".into(),
                        );
                    }
                }
                let (Some(Ok(scratch)), Some(at), Some(bt)) = (&scratch, &a.preview, &b.preview)
                else {
                    continue;
                };
                if at == bt {
                    continue;
                }
                let conflicts = if sibling_probes >= MAX_SIBLING_PROBES {
                    Err("parallel worktree count exceeds the merge preview limit".into())
                } else {
                    sibling_probes += 1;
                    scratch.merge(&budget, at, bt)
                };
                match conflicts {
                    Ok(paths) => {
                        a.conflicts.extend(paths.iter().cloned());
                        b.conflicts.extend(paths);
                    }
                    Err(err) => {
                        let warning = format!("Sibling merge preview unavailable: {err}");
                        warn(&mut a.warnings, warning.clone());
                        warn(&mut b.warnings, warning);
                    }
                }
            }
        }
        for mut scan in scans {
            if checkouts.len() > MAX_CHECKOUTS {
                warn(
                    &mut scan.warnings,
                    "Some parallel worktrees were not scanned (worktree count limit)".into(),
                );
            }
            let path = checkouts[scan.index].0.clone();
            result.insert(path, scan.finish());
        }
    }
    result
}

/// Inspect a child's Git checkout. A linked worktree includes its branch's changes since the
/// merge base; a shared checkout shows only dirty changes, not attributed to the child.
/// Untracked entries are path-only. Patch budgets are independent.
pub fn child_changes(cwd: &Path, base: Option<&str>) -> Result<String, String> {
    use std::fmt::Write as _;

    let budget = Budget::new();
    let repo = worktree::checkout_of(cwd).ok_or("Expected an existing git checkout")?;
    let linked = repo.root != repo.primary;
    let scan = Scan::new(&budget, 0, repo, base);
    if scan.branch.is_none() && scan.dirty.is_none() {
        return Err(scan.warnings.join("; "));
    }
    let mut report = String::from(if linked {
        "Linked worktree: "
    } else {
        "Shared checkout: "
    });
    report.push_str(&bounded(&scan.repo.root.to_string_lossy(), MAX_PATH_BYTES));
    if let Some(branch) = &scan.repo.branch {
        let _ = write!(report, " ({})", bounded(branch, MAX_PATH_BYTES));
    }
    report.push('\n');
    if !linked {
        report.push_str("Changes in this shared checkout are not attributed to the child. Committed history is not included.\n");
    }
    if !scan.warnings.is_empty() {
        let _ = writeln!(report, "Note: {}", scan.warnings.join("; "));
    }
    let root = &scan.repo.root;
    let mut list = |title, paths: &Paths| {
        let _ = writeln!(report, "{title} ({}):", paths.len());
        for path in paths.iter().take(8) {
            let _ = writeln!(report, "  {}", display_path(path, MAX_PATH_BYTES));
        }
        if paths.len() > 8 {
            let _ = writeln!(report, "  … {} more paths", paths.len() - 8);
        }
    };
    if let Some(branch) = &scan.branch {
        list("Committed since the merge base", &branch.paths);
    }
    if let Some(dirty) = &scan.dirty {
        list("Staged", &dirty.staged);
        list("Unstaged", &dirty.unstaged);
        list("Untracked (paths only)", &dirty.untracked);
        if !dirty.unresolved.is_empty() {
            list("Unresolved", &dirty.unresolved);
        }
    }
    if let Some(branch) = &scan.branch
        && !branch.paths.is_empty()
    {
        append_patch(
            &budget,
            &mut report,
            "Committed patch",
            patch(root, &scan.policy, &[&branch.ancestor, &branch.head]),
        );
    }
    if let Some(dirty) = &scan.dirty {
        if !dirty.staged.is_empty() {
            let args = [
                "--cached",
                scan.branch
                    .as_ref()
                    .map_or("", |branch| branch.head.as_str()),
            ];
            let args = if scan.branch.is_some() {
                &args[..]
            } else {
                &args[..1]
            };
            append_patch(
                &budget,
                &mut report,
                "Staged patch",
                patch(root, &scan.policy, args),
            );
        }
        if !dirty.unstaged.is_empty() {
            append_patch(
                &budget,
                &mut report,
                "Unstaged patch",
                patch(root, &scan.policy, &[]),
            );
        }
    }
    if report.len() > REPORT_BYTES {
        report.truncate(report.floor_char_boundary(REPORT_BYTES - 32));
        report.push_str("\n… Report truncated.\n");
    }
    Ok(report)
}

fn append_patch(budget: &Budget, report: &mut String, title: &str, cmd: Command) {
    use std::fmt::Write as _;

    let _ = writeln!(report, "\n{title}:");
    match budget.run(cmd, PREVIEW_BYTES) {
        Ok(out) if out.ok() => {
            let cut = if out.stdout.len() > PREVIEW_BYTES {
                memchr::memrchr(b'\n', &out.stdout[..PREVIEW_BYTES]).map_or(0, |last| last + 1)
            } else {
                out.stdout.len()
            };
            let text = String::from_utf8_lossy(&out.stdout[..cut]);
            report.push_str(&bounded(&text, PREVIEW_BYTES));
            if cut < out.stdout.len() {
                report.push_str("\n… Patch truncated.\n");
            }
        }
        Ok(out) => {
            let _ = writeln!(report, "Unavailable: {}", git_failure(&out));
        }
        Err(err) => {
            let _ = writeln!(report, "Unavailable: {err}");
        }
    }
}
