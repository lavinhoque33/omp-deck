//! [`Topic::Compared`]: what a branch or a commit changed, while someone looks at it.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use deck_core::changes::{self, BranchBase, Scope};

use super::interest::Listed;
use super::reviews::Marks;
use super::{Engine, Fin};
use crate::gateway::protocol::{CompareWith, Compared, Topic};
use crate::review::saved::Store;
use crate::review::saved::marks::{Among, FileMark};

/// A followed branch's changes are recomputed this often.
const EVERY: Duration = Duration::from_secs(3);
/// The branch's base is looked up again this often; sooner when another branch is checked out.
const BASE_EVERY: Duration = Duration::from_secs(15);
/// A commit that could not be read is tried again after this long; one that could never changes.
const RETRY: Duration = Duration::from_secs(30);

type Key = (PathBuf, CompareWith);
type Outcome = Result<Compared, String>;

#[derive(Default)]
pub(super) struct Watches(HashMap<Key, Watch>);

#[derive(Default)]
struct Watch {
    value: Option<Outcome>,
    busy: bool,
    next: Option<Instant>,
    /// A mutation changed the repository: recompute as soon as the running pass ends.
    force: bool,
    base: Option<KnownBase>,
    marks: Marks,
}

/// A branch's base as last looked up.
#[derive(Clone)]
pub(crate) struct KnownBase {
    branch: Option<String>,
    base: BranchBase,
    until: Instant,
}

pub(crate) struct ComparedFin {
    key: Key,
    value: Outcome,
    base: Option<KnownBase>,
}

impl Watches {
    pub(super) fn marks(&self, dir: &Path, with: &CompareWith) -> &[FileMark] {
        self.0
            .get(&(dir.to_path_buf(), with.clone()))
            .map_or(&[], |w| w.marks.value())
    }

    /// The marks of a followed comparison and what it lists (`None`: nothing).
    pub(super) fn listing(
        &mut self,
        dir: &Path,
        with: &CompareWith,
    ) -> Option<(&mut Marks, Option<Listed<'_>>)> {
        let w = self.0.get_mut(&(dir.to_path_buf(), with.clone()))?;
        let listed = match &w.value {
            Some(Ok(c)) => Some(Listed {
                root: &c.root,
                scope: Some(&c.scope),
                files: &c.files,
            }),
            _ => None,
        };
        Some((&mut w.marks, listed))
    }

    /// Files of `root` whose changes are `ids` were marked; the topics that show it.
    pub(super) fn marks_saved(
        &mut self,
        store: &Store,
        root: &Path,
        among: &Among,
        ids: &deck_core::changes::ChangeIds,
    ) -> Vec<Topic> {
        let mut topics = Vec::new();
        for ((dir, with), w) in &mut self.0 {
            let shows = matches!(&w.value, Some(Ok(c)) if c.root == root
                && Among::of(Some(&c.scope)) == *among);
            if shows && w.marks.add(ids, store, root, among) {
                topics.push(Topic::Marks {
                    dir: dir.clone(),
                    with: Some(with.clone()),
                });
            }
        }
        topics
    }

    pub(super) fn value(&self, dir: &Path, with: &CompareWith) -> Option<Outcome> {
        // Cloned keys only here: a handful of watches, asked about once per change.
        self.0
            .get(&(dir.to_path_buf(), with.clone()))?
            .value
            .clone()
    }

    /// A mutation touched the repository at `root`: whether a watch must run again.
    pub(super) fn force(&mut self, root: &Path) -> bool {
        let mut any = false;
        for (key, w) in &mut self.0 {
            let same = w
                .value
                .as_ref()
                .and_then(|v| v.as_ref().ok())
                .is_some_and(|c| c.root == root);
            if same && key.1 == CompareWith::Base {
                w.force = true;
                any = true;
            }
        }
        any
    }
}

impl Engine {
    pub(super) fn step_compared(&mut self, wanted: &BTreeSet<Topic>, now: Instant) {
        let watches = &mut self.interest.compared.0;
        watches.retain(|(dir, with), _| {
            wanted.contains(&Topic::Compared {
                dir: dir.clone(),
                with: with.clone(),
            })
        });
        let mut due = Vec::new();
        let mut next: Option<Instant> = None;
        for topic in wanted {
            let Topic::Compared { dir, with } = topic else {
                continue;
            };
            let key = (dir.clone(), with.clone());
            let w = watches.entry(key.clone()).or_default();
            if w.busy {
                continue;
            }
            let at = match (&w.value, w.next) {
                (None, _) => Some(now),
                (Some(_), at) => at,
            };
            if w.force || at.is_some_and(|at| at <= now) {
                w.busy = true;
                w.force = false;
                due.push((key, w.base.clone()));
            } else if let Some(at) = at {
                next = Some(next.map_or(at, |n| n.min(at)));
            }
        }
        if let Some(at) = next {
            self.wake_within(at.saturating_duration_since(now));
        }
        for (key, base) in due {
            let bases = self.cfg.worktree_bases.clone();
            self.spawn_worker("compared", move || {
                let (value, base) = compute(&key.0, &key.1, base, &bases);
                Fin::Compared(Box::new(ComparedFin { key, value, base }))
            });
        }
    }

    pub(super) fn on_compared(&mut self, fin: ComparedFin) {
        let ComparedFin { key, value, base } = fin;
        let Some(w) = self.interest.compared.0.get_mut(&key) else {
            return;
        };
        w.busy = false;
        w.base = base;
        w.next = match (&key.1, &value) {
            (CompareWith::Base, _) => Some(Instant::now() + EVERY),
            (CompareWith::Commit(_), Err(_)) => Some(Instant::now() + RETRY),
            (CompareWith::Commit(_), Ok(_)) => None,
        };
        let work_tree = match (&key.1, &value) {
            (CompareWith::Base, Ok(c)) => Some(c.root.clone()),
            _ => None,
        };
        let listing = w.value.as_ref() != Some(&value);
        if listing {
            w.value = Some(value);
        }
        let (dir, with) = key;
        if listing {
            self.changed(Topic::Compared {
                dir: dir.clone(),
                with: with.clone(),
            });
        }
        self.look_at_marks(dir, Some(with), None);
        if let Some(root) = work_tree {
            self.follow_reviews(&root);
        }
    }
}

/// Worker: the changes of `dir`'s repository compared with `with`.
fn compute(
    dir: &Path,
    with: &CompareWith,
    known: Option<KnownBase>,
    bases: &BTreeMap<PathBuf, String>,
) -> (Outcome, Option<KnownBase>) {
    let root = match changes::root_of(dir) {
        Ok(Some(root)) => root,
        Ok(None) => return (Err("This folder is not in a git repository".into()), None),
        Err(e) => return (Err(e.to_string()), None),
    };
    let (scope, base, known) = match with {
        CompareWith::Commit(id) => (Scope::Commit(id.clone()), None, None),
        CompareWith::Base => {
            let branch = deck_core::worktree::checkout_of(&root).and_then(|c| c.branch);
            let now = Instant::now();
            let known = match known.filter(|k| k.branch == branch && now < k.until) {
                Some(k) => k,
                None => match changes::branch_base(&root, bases) {
                    Ok(Some(base)) => KnownBase {
                        branch,
                        base,
                        until: now + BASE_EVERY,
                    },
                    Ok(None) => {
                        let what = "There is no other branch or upstream to compare with";
                        return (Err(what.to_owned()), None);
                    }
                    Err(e) => return (Err(e.to_string()), None),
                },
            };
            let base = known.base.clone();
            (Scope::Since(base.from.clone()), Some(base), Some(known))
        }
    };
    let value = changes::scoped_list(&root, &scope)
        .map(|files| Compared {
            root,
            scope,
            base,
            files,
        })
        .map_err(|e| e.to_string());
    (value, known)
}
