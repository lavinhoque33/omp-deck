//! Reading more than the uncommitted changes: everything a branch changed since it left its base,
//! or one commit. Read-only; the index is never part of a scope, so a scoped file has no staged
//! side ([`ChangedFile::unstaged`] carries its change).

use std::collections::BTreeMap;
use std::collections::HashSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use super::{
    Change, ChangedFile, ChangesError, DIFF_FLAGS, DiffSide, FileDiff, MAX_DIFF_BYTES,
    MAX_PATCH_BYTES, READ_TIMEOUT, SCAN_TIMEOUT, cap_patch, change_of, check_operand, failed,
    file_from, finish_diff, has_head, literal,
};
use crate::{git, worktree};

/// Commits [`history`] lists.
pub const HISTORY: usize = 100;
/// Default branches looked for when the remote names none.
const DEFAULT_BRANCHES: [&str; 4] = ["main", "master", "trunk", "develop"];

/// What a scoped listing or diff compares. Both ids are full commit ids.
#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum Scope {
    /// The work tree, uncommitted and untracked files included, against a commit.
    Since(String),
    /// A commit against its first parent.
    Commit(String),
}

/// What a checkout's branch is compared with.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BranchBase {
    /// `None` = detached HEAD.
    pub branch: Option<String>,
    /// The base as people name it: `main`, or `origin/main` on the default branch itself.
    pub base: String,
    /// The newest commit both share.
    pub from: String,
}

/// One commit of [`history`].
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CommitInfo {
    pub id: String,
    /// Git's abbreviation of `id`.
    pub short: String,
    pub subject: String,
    pub author: String,
    pub unix_secs: i64,
    /// The branch's own: its base does not have it.
    pub own: bool,
}

/// The newest commits of a checkout.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct History {
    pub base: Option<BranchBase>,
    pub commits: Vec<CommitInfo>,
}

/// An id git printed: hex only, so it can never be read as an option or another revision syntax.
pub(super) fn commit_id(id: &str) -> Result<&str, ChangesError> {
    if (4..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(id)
    } else {
        Err(ChangesError::Git {
            command: "git diff".into(),
            stderr: "not a commit id".into(),
        })
    }
}

/// First line of a git query; `None` when git says no.
fn ask(dir: &Path, args: &[&str]) -> Result<Option<String>, ChangesError> {
    let out = git::raw(dir, args, true, READ_TIMEOUT)?;
    let line = out.stdout.lines().next().unwrap_or("").trim();
    Ok((out.ok() && !line.is_empty()).then(|| line.to_owned()))
}

/// The revisions `git diff` compares for `scope`: one (against the work tree) or two.
fn revisions(root: &Path, scope: &Scope) -> Result<Vec<String>, ChangesError> {
    match scope {
        Scope::Since(from) => Ok(vec![commit_id(from)?.to_owned()]),
        Scope::Commit(id) => {
            let id = commit_id(id)?;
            let parent = ask(
                root,
                &["rev-parse", "--verify", "--quiet", &format!("{id}^1")],
            )?;
            let parent = match parent {
                Some(p) => p,
                // A root commit: the empty tree, in the repository's own hash.
                None => ask(root, &["hash-object", "-t", "tree", "--stdin"])?.ok_or_else(|| {
                    ChangesError::Git {
                        command: "git hash-object".into(),
                        stderr: "no empty tree".into(),
                    }
                })?,
            };
            Ok(vec![parent, id.to_owned()])
        }
    }
}

fn diff_args(flags: &[&str], revisions: &[String]) -> Vec<OsString> {
    flags
        .iter()
        .chain(&["-M"])
        .copied()
        .chain(revisions.iter().map(String::as_str))
        .map(OsString::from)
        .collect()
}

/// The files `scope` changed, by path; renames are followed.
pub fn scoped_list(root: &Path, scope: &Scope) -> Result<Vec<ChangedFile>, ChangesError> {
    // Not `DIFF_FLAGS`: `-U` would add the patch to the listing.
    let flags = [
        "--no-pager",
        "diff",
        "--no-ext-diff",
        "--no-textconv",
        "--raw",
        "-z",
    ];
    let mut args = diff_args(&flags, &revisions(root, scope)?);
    args.push("--".into());
    let out = git::run_bytes(
        git::command(root, &args, true),
        SCAN_TIMEOUT,
        64 * 1024 * 1024,
    )?;
    if !out.ok() {
        return Err(failed("git diff", &out));
    }
    let mut files = parse_raw(&out.stdout);
    if matches!(scope, Scope::Since(_)) {
        let args = [
            "ls-files",
            "--others",
            "--exclude-standard",
            "--directory",
            "--no-empty-directory",
            "-z",
        ];
        let out = git::run_bytes(
            git::command(root, &args, true),
            SCAN_TIMEOUT,
            16 * 1024 * 1024,
        )?;
        if !out.ok() {
            return Err(failed("git ls-files", &out));
        }
        let untracked: Vec<ChangedFile> = out
            .stdout
            .split(|&b| b == 0)
            .filter(|p| !p.is_empty())
            .map(|p| ChangedFile {
                untracked: true,
                ..file_from(p)
            })
            .collect();
        // Untracked since the base but still on disk: one row, the file as it is.
        let on_disk: HashSet<&str> = untracked.iter().map(|f| f.path.as_str()).collect();
        files.retain(|f| f.unstaged != Some(Change::Deleted) || !on_disk.contains(f.path.as_str()));
        files.extend(untracked);
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(files)
}

/// Parses `git diff --raw -z`: `:modes ids X[score]\0path\0[new path\0]`.
fn parse_raw(bytes: &[u8]) -> Vec<ChangedFile> {
    let mut files: Vec<ChangedFile> = Vec::new();
    let mut fields = bytes.split(|&b| b == 0);
    while let Some(head) = fields.next().filter(|h| !h.is_empty()) {
        let status = head
            .rsplit(|&b| b == b' ')
            .next()
            .and_then(|s| s.first().copied());
        let (Some(b':'), Some(status), Some(path)) = (head.first(), status, fields.next()) else {
            log::warn!("changes: malformed raw diff record");
            break;
        };
        let (path, orig) = if matches!(status, b'R' | b'C') {
            let Some(new) = fields.next() else { break };
            (new, Some(String::from_utf8_lossy(path).into_owned()))
        } else {
            (path, None)
        };
        let file = ChangedFile {
            orig_path: orig,
            unstaged: change_of(status),
            conflicted: status == b'U',
            ..file_from(path)
        };
        // A conflicted path has a second record with its change against the commit.
        match files.last_mut() {
            Some(last) if last.path == file.path => {
                last.conflicted |= file.conflicted;
                last.unstaged = last.unstaged.or(file.unstaged);
            }
            _ => files.push(file),
        }
    }
    files
}

/// Unified diff of `file` in `scope`. See [`FileDiff`] for the caps.
pub fn scoped_diff(
    root: &Path,
    file: &ChangedFile,
    scope: &Scope,
) -> Result<FileDiff, ChangesError> {
    if file.untracked && matches!(scope, Scope::Since(_)) {
        return super::diff(root, file, DiffSide::Untracked);
    }
    check_operand(&file.os_path)?;
    let mut args = diff_args(&DIFF_FLAGS, &revisions(root, scope)?);
    args.push("--".into());
    // Both names, so rename detection pairs them.
    if let Some(orig) = &file.orig_path {
        check_operand(orig.as_ref())?;
        args.push(orig.into());
    }
    args.push(file.os_path.clone());
    let out = git::run_bytes(
        literal(git::command(root, &args, true)),
        SCAN_TIMEOUT,
        (MAX_DIFF_BYTES + 1) as u64,
    )?;
    if !out.ok() {
        return Err(failed("git diff", &out));
    }
    Ok(finish_diff(&out.stdout))
}

/// Everything `scope` changed as one unified diff, capped like [`super::patch`]; untracked files
/// are not part of it.
pub fn scoped_patch(root: &Path, scope: &Scope) -> Result<String, ChangesError> {
    let mut args = diff_args(&DIFF_FLAGS, &revisions(root, scope)?);
    args.push("--".into());
    let out = git::run_bytes(
        git::command(root, &args, true),
        SCAN_TIMEOUT,
        (MAX_PATCH_BYTES + 1) as u64,
    )?;
    if !out.ok() {
        return Err(failed("git diff", &out));
    }
    Ok(cap_patch(&out.stdout))
}

/// What the branch checked out in `dir` is compared with: for a linked worktree the base recorded
/// in `bases` (by worktree root), else the branch of the main checkout; anywhere else the
/// repository's default branch; on the default branch itself its upstream. `None`: there is no
/// such branch, no commit yet, or nothing shared with it.
pub fn branch_base(
    dir: &Path,
    bases: &BTreeMap<PathBuf, String>,
) -> Result<Option<BranchBase>, ChangesError> {
    if !has_head(dir)? {
        return Ok(None);
    }
    let branch = worktree::branch_of(dir);
    let mut named: Vec<String> = Vec::new();
    if let Some(wt) = worktree::resolve(dir) {
        named.extend(bases.get(&wt.path).cloned());
        named.extend(worktree::infer_base(&wt));
    }
    if let Some(remote) = ask(
        dir,
        &["symbolic-ref", "-q", "--short", "refs/remotes/origin/HEAD"],
    )? {
        // The local name first: it is the one people use.
        named.extend(remote.strip_prefix("origin/").map(str::to_owned));
        named.push(remote);
    }
    named.extend(DEFAULT_BRANCHES.map(str::to_owned));
    for name in named {
        let base = if branch.as_deref() == Some(name.as_str()) {
            // On that branch itself: what is not on its remote yet.
            match worktree::upstream_of(dir, &name) {
                Some(upstream) => upstream,
                None => continue,
            }
        } else {
            name
        };
        if let Some(from) = shared(dir, &base)? {
            return Ok(Some(BranchBase { branch, base, from }));
        }
    }
    Ok(None)
}

/// The newest commit HEAD shares with `base` or its upstream (a local base is often behind).
fn shared(dir: &Path, base: &str) -> Result<Option<String>, ChangesError> {
    if base.starts_with('-') {
        return Ok(None);
    }
    let commit = |name: &str| {
        ask(
            dir,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("{name}^{{commit}}"),
            ],
        )
    };
    let Some(tip) = commit(base)? else {
        return Ok(None);
    };
    let upstream = match worktree::upstream_of(dir, base) {
        Some(u) => commit(&u)?,
        None => None,
    };
    let mut args = vec!["merge-base", "HEAD", tip.as_str()];
    args.extend(upstream.as_deref());
    ask(dir, &args)
}

/// The newest [`HISTORY`] commits of `dir`'s HEAD and what its branch is compared with (see
/// [`branch_base`]). `below`: only commits that touch files below `dir`.
pub fn history(
    dir: &Path,
    bases: &BTreeMap<PathBuf, String>,
    below: bool,
) -> Result<History, ChangesError> {
    if !has_head(dir)? {
        return Ok(History::default());
    }
    let max = format!("--max-count={HISTORY}");
    let mut args = vec![
        "--no-pager",
        "log",
        "-z",
        "--no-color",
        "--no-show-signature",
        "--format=%H%x1f%h%x1f%ct%x1f%an%x1f%s",
        max.as_str(),
    ];
    // At the top of the work tree a path would only hide merges and empty commits.
    if below && ask(dir, &["rev-parse", "--show-prefix"])?.is_some() {
        args.extend(["--", "."]);
    }
    let out = git::raw(dir, &args, true, SCAN_TIMEOUT)?;
    if !out.ok() {
        return Err(ChangesError::Git {
            command: "git log".into(),
            stderr: out.message(),
        });
    }
    let mut commits: Vec<CommitInfo> = out.stdout.split('\0').filter_map(parse_commit).collect();
    let base = branch_base(dir, bases)?;
    if let Some(b) = &base {
        let range = format!("{}..HEAD", b.from);
        // Commits a merge brought in are the branch's too: the diff since `from` holds them.
        let own = git::raw(dir, &["rev-list", &range], true, READ_TIMEOUT)?;
        let own: HashSet<&str> = own.stdout.lines().collect();
        for c in &mut commits {
            c.own = own.contains(c.id.as_str());
        }
    }
    Ok(History { base, commits })
}

fn parse_commit(record: &str) -> Option<CommitInfo> {
    let mut fields = record.trim_start_matches('\n').splitn(5, '\x1f');
    Some(CommitInfo {
        id: fields.next().filter(|id| !id.is_empty())?.to_owned(),
        short: fields.next()?.to_owned(),
        unix_secs: fields.next()?.parse().ok()?,
        author: fields.next()?.to_owned(),
        subject: fields.next()?.trim_end().to_owned(),
        own: false,
    })
}
