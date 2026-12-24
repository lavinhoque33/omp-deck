//! Files marked as reviewed. A mark belongs to one change of a file
//! ([`deck_core::changes::change_ids`]) in the changes it was looked at in, not to the file's
//! name: once the change is another one, the mark does not count any more, and staging a whole
//! file keeps it.

use std::path::Path;

use deck_core::changes::{ChangeIds, ChangedFile, DiffSide, Scope};

use super::{Root, Store};

/// Most marks of one repository; the oldest make room.
const MAX_MARKS: usize = 5_000;

/// The changes a mark was made in.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Among {
    Uncommitted,
    /// Everything since the branch left its base.
    Branch,
    Commit(String),
}

impl Among {
    /// Of the changes listed with `scope` (`None`: the uncommitted ones).
    pub fn of(scope: Option<&Scope>) -> Among {
        match scope {
            None => Among::Uncommitted,
            Some(Scope::Since(_)) => Among::Branch,
            Some(Scope::Commit(id)) => Among::Commit(id.clone()),
        }
    }
}

/// A saved mark.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Mark {
    among: Among,
    path: String,
    /// Which change of it.
    change: String,
    at_unix_ms: u64,
}

/// How a marked file stands now.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Standing {
    /// The change on screen is the one that was reviewed.
    Reviewed,
    /// It was reviewed, and has changed since.
    Changed,
}

/// A listed file the user marked at some point.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FileMark {
    /// [`ChangedFile::path`].
    pub path: String,
    /// Which of its diffs; always [`DiffSide::Unstaged`] for a branch or commit.
    pub side: DiffSide,
    pub standing: Standing,
}

/// A file to mark, or to take the mark from.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MarkFile {
    /// As listed.
    pub file: ChangedFile,
    /// See [`FileMark::side`].
    pub side: DiffSide,
    /// The change the user saw ([`deck_core::changes::FileDiff::change`]); `None` when its diff
    /// was not on screen. Another one is never marked in its place.
    pub seen: Option<String>,
}

/// Marks of a repository to set or take back, with the changes `files` have right now.
#[derive(Clone, Debug)]
pub(crate) struct Marking {
    pub among: Among,
    pub files: Vec<(String, DiffSide)>,
    pub ids: ChangeIds,
    pub reviewed: bool,
}

fn id<'a>(ids: &'a ChangeIds, path: &str, side: DiffSide) -> Option<&'a str> {
    let sides = ids.get(path)?;
    let (_, id) = sides.iter().find(|(s, _)| *s == side)?;
    Some(id)
}

/// Looks `files` of `root` up as they are now and checks that they may be marked. Blocking.
pub(crate) fn look_up(
    root: &Path,
    scope: Option<&Scope>,
    files: &[MarkFile],
    reviewed: bool,
) -> Result<Marking, String> {
    let asked: Vec<&ChangedFile> = files.iter().map(|f| &f.file).collect();
    let mut hashes = Default::default();
    let ids = deck_core::changes::change_ids(root, scope, &asked, &mut hashes)
        .map_err(|e| e.to_string())?;
    for f in files.iter().filter(|_| reviewed) {
        let path = &f.file.path;
        match (id(&ids, path, f.side), &f.seen) {
            (None, _) if f.file.is_dir => {
                return Err(format!(
                    "{path} cannot be kept track of: it has too many files, too much data or a file that cannot be read"
                ));
            }
            (None, _) if deck_core::changes::too_large(root, &f.file.os_path) => {
                return Err(format!("{path} is too large to keep track of"));
            }
            (None, _) => return Err(format!("{path} is not among these changes any more")),
            (Some(now), Some(seen)) if now != seen => {
                return Err(format!(
                    "{path} has changed since you opened it; look at it again"
                ));
            }
            _ => {}
        }
    }
    Ok(Marking {
        among: Among::of(scope),
        files: files
            .iter()
            .map(|f| (f.file.path.clone(), f.side))
            .collect(),
        ids,
        reviewed,
    })
}

impl Root {
    /// Whether anything changed.
    pub(super) fn mark(&mut self, m: Marking, now_unix_ms: u64) -> bool {
        let mut changed = false;
        for (path, side) in m.files {
            let now = id(&m.ids, &path, side);
            let sides = m.ids.get(&path);
            let before = self.marks.len();
            // A mark for a change the file no longer has goes whenever the user decides anew.
            self.marks.retain(|k| {
                k.path != path
                    || k.among != m.among
                    || (sides.is_some_and(|s| s.iter().any(|(_, id)| *id == k.change))
                        && (m.reviewed || now != Some(k.change.as_str())))
            });
            changed |= before != self.marks.len();
            let Some(now) = now.filter(|_| m.reviewed) else {
                continue;
            };
            let marked = |k: &Mark| k.path == path && k.among == m.among && k.change == now;
            if !self.marks.iter().any(marked) {
                self.marks.push(Mark {
                    among: m.among.clone(),
                    change: now.to_owned(),
                    path,
                    at_unix_ms: now_unix_ms,
                });
                changed = true;
            }
        }
        // Pushed in order: the oldest come first.
        let over = self.marks.len().saturating_sub(MAX_MARKS);
        self.marks.drain(..over);
        changed
    }
}

impl Store {
    fn marks<'a>(&'a self, root: &Path, among: &'a Among) -> impl Iterator<Item = &'a Mark> + 'a {
        let root = self.roots.iter().find(|r| r.path == root);
        let marks = root.map_or(&[][..], |r| &r.marks);
        marks.iter().filter(move |m| m.among == *among)
    }

    /// The files among `files` of `root` that have a mark, whether or not it still counts.
    pub fn marked<'a>(
        &self,
        root: &Path,
        among: &Among,
        files: &'a [ChangedFile],
    ) -> Vec<&'a ChangedFile> {
        let marked: std::collections::HashSet<&str> =
            self.marks(root, among).map(|m| m.path.as_str()).collect();
        if marked.is_empty() {
            return Vec::new();
        }
        files
            .iter()
            .filter(|f| marked.contains(f.path.as_str()))
            .collect()
    }

    /// How the marked files stand whose changes are `ids`.
    pub fn standing(&self, root: &Path, among: &Among, ids: &ChangeIds) -> Vec<FileMark> {
        if ids.is_empty() {
            return Vec::new();
        }
        let mut marks = std::collections::HashMap::<&str, Vec<&str>>::new();
        for m in self.marks(root, among) {
            marks.entry(&m.path).or_default().push(&m.change);
        }
        let mut out = Vec::new();
        for (path, sides) in ids {
            let Some(marks) = marks.get(path.as_str()) else {
                continue;
            };
            // Marks that belong to no side the file has now: what was reviewed is gone.
            let outdated = marks
                .iter()
                .any(|m| sides.iter().all(|(_, id)| id.as_str() != *m));
            for (side, id) in sides {
                let standing = if marks.contains(&id.as_str()) {
                    Standing::Reviewed
                } else if outdated {
                    Standing::Changed
                } else {
                    continue;
                };
                out.push(FileMark {
                    path: path.clone(),
                    side: *side,
                    standing,
                });
            }
        }
        out
    }
}
