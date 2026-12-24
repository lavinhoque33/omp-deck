//! Saved review comments and the files marked as reviewed ([`crate::review::saved`]): the one
//! writer of their file, moving comments along with their lines while the changes are looked at,
//! and taking them off the list once omp has them. What clients see is what is on disk: a change
//! is published after its save.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use deck_core::changes::{ChangeIds, ChangedFile, Hashes, Scope};

use super::interest::Listed;
use super::{Engine, Fin};
use crate::controller::{Delivery, RequestKey, SessionTarget};
use crate::gateway::protocol::{CompareWith, Done, GatewayError, Topic};
use crate::review::saved::marks::{Among, FileMark, MarkFile, look_up};
use crate::review::saved::{self, Change, Moved, ReviewEdit, Saved, Stamps, Store};

const FILE: &str = "omp-deck/reviews.json";

#[derive(Default)]
pub(super) struct Reviews {
    path: Option<PathBuf>,
    store: Arc<Store>,
    queue: Vec<Waiting>,
    saving: bool,
    /// Per repository, the marks waiting for the one whose files are being looked at. An entry
    /// is there while that runs: a mark and taking it back end in the order they were made.
    marking: HashMap<PathBuf, VecDeque<Marked>>,
    /// The files comments were last looked up in, per repository.
    stamps: HashMap<PathBuf, Stamps>,
    following: HashSet<PathBuf>,
    /// Comments on their way into omp.
    handed: HashMap<RequestKey, Handed>,
}

/// An accepted mark, or taking one back.
struct Marked {
    key: RequestKey,
    scope: Option<Scope>,
    files: Vec<MarkFile>,
    reviewed: bool,
}

/// A change waiting to be saved.
struct Waiting {
    /// The mutation it answers; `None`: the gateway's own.
    key: Option<RequestKey>,
    root: PathBuf,
    change: Change,
}

/// A saved change, and what it was answered with.
pub(crate) struct Applied {
    key: Option<RequestKey>,
    root: PathBuf,
    result: Result<bool, &'static str>,
    /// For marks: where, and the changes of the files meant.
    marked: Option<(Among, ChangeIds)>,
}

/// The marks of a followed listing. The files are looked at after the listing was told: reading
/// large ones must not hold it up.
#[derive(Default)]
pub(super) struct Marks {
    /// The current changes of the listed files that have a mark.
    ids: ChangeIds,
    hashes: Hashes,
    value: Vec<FileMark>,
    /// A worker looks at the marked files; `again`: the files were listed anew since.
    busy: bool,
    again: bool,
}

/// The marked files of a listing, to be looked at by a worker.
struct Look {
    root: PathBuf,
    scope: Option<Scope>,
    files: Vec<ChangedFile>,
    hashes: Hashes,
}

/// What a worker found out about them.
pub(crate) struct Looked {
    root: PathBuf,
    scope: Option<Scope>,
    asked: Vec<String>,
    ids: ChangeIds,
    hashes: Hashes,
}

impl Look {
    fn run(self) -> Looked {
        let Look {
            root,
            scope,
            files,
            mut hashes,
        } = self;
        let asked: Vec<&ChangedFile> = files.iter().collect();
        let ids = deck_core::changes::change_ids(&root, scope.as_ref(), &asked, &mut hashes);
        // Unknown is not reviewed.
        let ids = ids.unwrap_or_else(|e| {
            log::warn!("reviewed files of {}: {e}", root.display());
            ChangeIds::new()
        });
        Looked {
            root,
            scope,
            asked: files.into_iter().map(|f| f.path).collect(),
            ids,
            hashes,
        }
    }
}

impl Marks {
    pub(super) fn value(&self) -> &[FileMark] {
        &self.value
    }

    /// The files were listed as `listed`: whether [`Marks::value`] changed, and what is to be
    /// looked at now.
    fn follow(&mut self, store: &Store, listed: Option<&Listed<'_>>) -> (bool, Option<Look>) {
        let marked = listed.map_or_else(Vec::new, |l| {
            store.marked(l.root, &Among::of(l.scope), l.files)
        });
        let Some(l) = listed.filter(|_| !marked.is_empty()) else {
            self.ids.clear();
            return (!std::mem::take(&mut self.value).is_empty(), None);
        };
        self.again = std::mem::replace(&mut self.busy, true);
        let look = (!self.again).then(|| Look {
            root: l.root.to_path_buf(),
            scope: l.scope.cloned(),
            files: marked.into_iter().cloned().collect(),
            hashes: std::mem::take(&mut self.hashes),
        });
        (false, look)
    }

    /// Takes what a worker found; whether [`Marks::value`] changed. A file marked while it ran is
    /// not among the ones it was asked about, and stays.
    fn take(&mut self, looked: Looked, store: &Store, listed: Option<&Listed<'_>>) -> bool {
        self.busy = false;
        self.hashes = looked.hashes;
        // The listing is gone or compares with something else by now.
        let Some(l) = listed.filter(|l| l.root == looked.root && l.scope == looked.scope.as_ref())
        else {
            return false;
        };
        for path in &looked.asked {
            self.ids.remove(path);
        }
        self.ids.extend(looked.ids);
        let listed: HashSet<&str> = l.files.iter().map(|f| f.path.as_str()).collect();
        self.ids.retain(|path, _| listed.contains(path.as_str()));
        self.resolve(store, l.root, &Among::of(l.scope))
    }

    /// The user marked files whose changes are `ids`.
    pub(super) fn add(
        &mut self,
        ids: &ChangeIds,
        store: &Store,
        root: &Path,
        among: &Among,
    ) -> bool {
        self.ids
            .extend(ids.iter().map(|(p, ids)| (p.clone(), ids.clone())));
        self.resolve(store, root, among)
    }

    fn resolve(&mut self, store: &Store, root: &Path, among: &Among) -> bool {
        let value = store.standing(root, among, &self.ids);
        let changed = self.value != value;
        self.value = value;
        changed
    }
}

/// Saved comments being handed to omp.
#[derive(Clone, Debug)]
pub(crate) struct Handed {
    pub root: PathBuf,
    pub ids: Vec<u64>,
}

pub(crate) enum ReviewsFin {
    /// A new comment found its lines.
    Settled {
        key: RequestKey,
        root: PathBuf,
        change: Change,
    },
    /// The files of a mark were looked at.
    MarksChecked {
        key: RequestKey,
        root: PathBuf,
        result: Result<Change, String>,
    },
    /// The marked files of a followed listing were looked at.
    Looked {
        dir: PathBuf,
        with: Option<CompareWith>,
        looked: Looked,
    },
    Saved {
        result: Result<Arc<Store>, String>,
        done: Vec<Applied>,
    },
    Followed {
        root: PathBuf,
        moved: Vec<Moved>,
        stamps: Stamps,
    },
    /// The answer to an agent's review request.
    Returned {
        request: u64,
        handed: Handed,
        result: Result<String, String>,
    },
}

/// Where the comments are saved.
pub(super) fn storage() -> Option<PathBuf> {
    dirs::data_dir().map(|d| d.join(FILE))
}

/// Whether this version understands the file at [`storage`].
pub(super) fn readable(bytes: &[u8]) -> Result<(), String> {
    Store::read(bytes, crate::gateway::unix_ms()).map(|_| ())
}

impl Reviews {
    /// Reads the saved comments. A file that cannot be read is put aside, never overwritten.
    pub(super) fn open() -> Reviews {
        let Some(path) = storage() else {
            return Reviews::default();
        };
        let now = crate::gateway::unix_ms();
        let store = match std::fs::read(&path) {
            Ok(bytes) => Store::read(&bytes, now).unwrap_or_else(|e| {
                let aside = path.with_extension(format!("unreadable-{now}"));
                log::warn!(
                    "saved review comments cannot be read ({e}); kept as {}",
                    aside.display()
                );
                if let Err(e) = std::fs::rename(&path, &aside) {
                    log::warn!("putting them aside failed: {e}");
                }
                Store::default()
            }),
            Err(e) => {
                if e.kind() != std::io::ErrorKind::NotFound {
                    log::warn!("saved review comments: {e}");
                }
                Store::default()
            }
        };
        Reviews {
            path: Some(path),
            store: Arc::new(store),
            ..Reviews::default()
        }
    }

    /// Nothing is waiting for the disk.
    pub(super) fn idle(&self) -> bool {
        !self.saving && self.queue.is_empty() && self.marking.is_empty()
    }

    pub(super) fn of(&self, root: &Path) -> &[Saved] {
        self.store.of(root)
    }

    pub(super) fn store(&self) -> &Arc<Store> {
        &self.store
    }

    /// The comments `ids` of `root` that still exist, in the list's order.
    pub(super) fn pick(&self, root: &Path, ids: &[u64]) -> Vec<Saved> {
        self.of(root)
            .iter()
            .filter(|c| ids.contains(&c.id))
            .cloned()
            .collect()
    }
}

/// Worker: the prompt of `comments` at the lines they are on right now.
pub(super) fn build(root: &Path, mut comments: Vec<Saved>) -> Result<String, GatewayError> {
    if comments.is_empty() {
        return Err(GatewayError::Refused(
            "these comments are gone already".to_owned(),
        ));
    }
    let (moved, _) = saved::follow(root, &comments, &Stamps::new());
    for m in moved {
        if let Some(c) = comments.iter_mut().find(|c| c.id == m.id) {
            c.loc = Some(m.loc);
        }
    }
    let comments: Vec<_> = comments.iter().map(Saved::comment).collect();
    crate::review::build_prompt(&comments).map_err(|e| GatewayError::Refused(e.to_string()))
}

/// Worker: applies `queue` to a copy of `store` and saves it when that changed something.
fn save(path: Option<&Path>, store: &Store, queue: Vec<Waiting>) -> ReviewsFin {
    let now = crate::gateway::unix_ms();
    let mut next = store.clone();
    let done: Vec<_> = queue
        .into_iter()
        .map(|w| Applied {
            marked: match &w.change {
                Change::Mark(m) => Some((m.among.clone(), m.ids.clone())),
                _ => None,
            },
            result: next.apply(&w.root, w.change, now),
            key: w.key,
            root: w.root,
        })
        .collect();
    let changed = done.iter().any(|a| a.result == Ok(true));
    let write = || -> Result<(), String> {
        let path = path.ok_or("there is no folder to keep them in")?;
        let bytes = serde_json::to_vec(&next).map_err(|e| e.to_string())?;
        crate::gateway::write_private(path, &bytes).map_err(|e| e.to_string())
    };
    ReviewsFin::Saved {
        result: if changed { write() } else { Ok(()) }.map(|()| Arc::new(next)),
        done,
    }
}

impl Engine {
    /// The accepted mutation `key` changes `root`'s comments.
    pub(super) fn review_edit(&mut self, key: RequestKey, root: PathBuf, edit: ReviewEdit) {
        let change = match edit {
            ReviewEdit::Add {
                loc: Some(loc),
                body,
            } => {
                // Reads the file it sits on.
                self.spawn_worker("review-settle", move || {
                    let (loc, around) = saved::settle(&root, loc);
                    Fin::Reviews(ReviewsFin::Settled {
                        key,
                        root,
                        change: Change::Add {
                            loc: Some(loc),
                            around,
                            body,
                        },
                    })
                });
                return;
            }
            ReviewEdit::Add { loc: None, body } => Change::Add {
                loc: None,
                around: Default::default(),
                body,
            },
            ReviewEdit::Body { id, body } => Change::Body { id, body },
            ReviewEdit::Remove(ids) => Change::Remove(ids),
        };
        self.queue_review(Some(key), root, change);
    }

    /// The accepted mutation `key` marks files of `root`, or takes their marks back.
    pub(super) fn mark_reviewed(
        &mut self,
        key: RequestKey,
        root: PathBuf,
        scope: Option<Scope>,
        files: Vec<MarkFile>,
        reviewed: bool,
    ) {
        let mark = Marked {
            key,
            scope,
            files,
            reviewed,
        };
        if let Some(queue) = self.reviews.marking.get_mut(&root) {
            queue.push_back(mark);
            return;
        }
        self.reviews.marking.insert(root.clone(), VecDeque::new());
        self.check_mark(root, mark);
    }

    fn check_mark(&self, root: PathBuf, mark: Marked) {
        self.spawn_worker("review-mark", move || {
            let Marked {
                key,
                scope,
                files,
                reviewed,
            } = mark;
            let result = look_up(&root, scope.as_ref(), &files, reviewed).map(Change::Mark);
            Fin::Reviews(ReviewsFin::MarksChecked { key, root, result })
        });
    }

    /// The followed listing of `dir` was read again, or its marked files were `looked` at.
    pub(super) fn look_at_marks(
        &mut self,
        dir: PathBuf,
        with: Option<CompareWith>,
        looked: Option<Looked>,
    ) {
        let store = Arc::clone(&self.reviews.store);
        let Some((marks, listed)) = self.listing(&dir, with.as_ref()) else {
            return;
        };
        let mut changed = false;
        let mut due = true;
        if let Some(looked) = looked {
            changed = marks.take(looked, &store, listed.as_ref());
            due = std::mem::take(&mut marks.again);
        }
        if due {
            let (value, look) = marks.follow(&store, listed.as_ref());
            changed |= value;
            if let Some(look) = look {
                let (dir, with) = (dir.clone(), with.clone());
                self.spawn_worker("marks", move || {
                    let looked = look.run();
                    Fin::Reviews(ReviewsFin::Looked { dir, with, looked })
                });
            }
        }
        if changed {
            self.changed(Topic::Marks { dir, with });
        }
    }

    fn queue_review(&mut self, key: Option<RequestKey>, root: PathBuf, change: Change) {
        self.reviews.queue.push(Waiting { key, root, change });
        self.save_reviews();
    }

    fn save_reviews(&mut self) {
        let r = &mut self.reviews;
        if r.saving || r.queue.is_empty() {
            return;
        }
        r.saving = true;
        let queue = std::mem::take(&mut r.queue);
        let (path, store) = (r.path.clone(), r.store.clone());
        self.spawn_worker("reviews", move || {
            Fin::Reviews(save(path.as_deref(), &store, queue))
        });
    }

    pub(super) fn on_reviews(&mut self, fin: ReviewsFin) {
        match fin {
            ReviewsFin::Settled { key, root, change } => {
                self.queue_review(Some(key), root, change);
            }
            ReviewsFin::MarksChecked { key, root, result } => {
                let waiting = self.reviews.marking.get_mut(&root);
                match waiting.and_then(VecDeque::pop_front) {
                    Some(next) => self.check_mark(root.clone(), next),
                    None => {
                        self.reviews.marking.remove(&root);
                    }
                }
                match result {
                    Ok(change) => self.queue_review(Some(key), root, change),
                    Err(e) => self.job_finished(key, Err::<Box<Done>, _>(GatewayError::Refused(e))),
                }
            }
            ReviewsFin::Looked { dir, with, looked } => {
                self.look_at_marks(dir, with, Some(looked));
            }
            ReviewsFin::Saved { result, done } => {
                self.reviews.saving = false;
                let failure = match result {
                    Ok(store) => {
                        self.reviews.store = store;
                        None
                    }
                    Err(e) => {
                        log::warn!("saving the reviews failed: {e}");
                        Some(format!("the review could not be saved: {e}"))
                    }
                };
                if failure.is_none() {
                    let changed: BTreeSet<&PathBuf> = done
                        .iter()
                        .filter(|a| a.result == Ok(true) && a.marked.is_none())
                        .map(|a| &a.root)
                        .collect();
                    for root in changed {
                        self.changed(Topic::Review(root.clone()));
                    }
                    for a in &done {
                        if let Some((among, ids)) = &a.marked {
                            self.marks_saved(&a.root, among, ids);
                        }
                    }
                }
                for Applied {
                    key, root, result, ..
                } in done
                {
                    let Some(key) = key else { continue };
                    let result = match (result, &failure) {
                        (Err(why), _) => Err(GatewayError::Refused(why.to_owned())),
                        (Ok(true), Some(e)) => Err(GatewayError::Failed(e.clone())),
                        (Ok(_), _) => Ok(Done::Unit),
                    };
                    // A new comment's file is looked at again: it may have changed since.
                    self.reviews.stamps.remove(&root);
                    self.job_finished(key, result);
                }
                self.save_reviews();
            }
            ReviewsFin::Followed {
                root,
                moved,
                stamps,
            } => {
                self.reviews.following.remove(&root);
                self.reviews.stamps.insert(root.clone(), stamps);
                if !moved.is_empty() {
                    self.queue_review(None, root, Change::Moved(moved));
                }
            }
            ReviewsFin::Returned {
                request,
                handed,
                result,
            } => {
                // Withdrawn meanwhile: the agent never sees them.
                let kept = result.is_err() || !self.agent_tool_waits(request);
                let ok = result.is_ok();
                self.finish_agent_tool(request, ok, result.unwrap_or_else(|e| e), None);
                if !kept {
                    self.queue_review(None, handed.root, Change::Remove(handed.ids));
                }
            }
        }
    }

    /// Answers the agent's review `request` with these comments.
    pub(super) fn review_return(&mut self, request: u64, handed: Handed) {
        let comments = self.reviews.pick(&handed.root, &handed.ids);
        self.spawn_worker("agent-review", move || {
            Fin::Reviews(ReviewsFin::Returned {
                request,
                result: build(&handed.root, comments).map_err(|e| e.to_string()),
                handed,
            })
        });
    }

    /// Someone looks at the changes of the repository at `root`: move its comments along with
    /// their lines.
    pub(super) fn follow_reviews(&mut self, root: &Path) {
        let r = &mut self.reviews;
        let comments = r.store.of(root);
        if comments.is_empty() {
            r.stamps.remove(root);
            return;
        }
        if !r.following.insert(root.to_path_buf()) {
            return;
        }
        let comments = comments.to_vec();
        let stamps = r.stamps.get(root).cloned().unwrap_or_default();
        let root = root.to_path_buf();
        self.spawn_worker("review-follow", move || {
            let (moved, stamps) = saved::follow(&root, &comments, &stamps);
            Fin::Reviews(ReviewsFin::Followed {
                root,
                moved,
                stamps,
            })
        });
    }

    /// The accepted `ReviewSend` `key`: builds the prompt; [`Engine::on_review_built`] submits it.
    pub(super) fn review_send(
        &mut self,
        key: RequestKey,
        target: SessionTarget,
        handed: Handed,
        send: bool,
    ) {
        let comments = self.reviews.pick(&handed.root, &handed.ids);
        self.spawn_worker("review", move || Fin::ReviewBuilt {
            key,
            target,
            send,
            result: build(&handed.root, comments),
            handed: Some(handed),
        });
    }

    /// The review prompt of `key` is in the controller's hands.
    pub(super) fn review_handed(&mut self, key: &RequestKey, handed: Option<Handed>) {
        if let Some(handed) = handed {
            self.reviews.handed.insert(key.clone(), handed);
        }
    }

    /// The prompt's request ended: delivered comments leave the list, any other end keeps them.
    pub(super) fn review_ended(&mut self, key: &RequestKey, delivery: Option<&Delivery>) {
        let Some(handed) = self.reviews.handed.remove(key) else {
            return;
        };
        if delivery == Some(&Delivery::Delivered) {
            self.queue_review(None, handed.root, Change::Remove(handed.ids));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::review::saved::marks::{Marking, Standing};
    use deck_core::changes::DiffSide;

    fn file(path: &str) -> ChangedFile {
        ChangedFile {
            path: path.to_owned(),
            os_path: path.into(),
            orig_path: None,
            staged: None,
            unstaged: Some(deck_core::changes::Change::Modified),
            untracked: false,
            conflicted: false,
            is_dir: false,
        }
    }

    fn ids(all: &[(&str, &str)]) -> ChangeIds {
        let one = |id: &str| vec![(DiffSide::Unstaged, id.to_owned())];
        all.iter().map(|(p, id)| (p.to_string(), one(id))).collect()
    }

    fn mark(store: &mut Store, root: &Path, all: &[(&str, &str)]) -> ChangeIds {
        let ids = ids(all);
        let marking = Marking {
            among: Among::Uncommitted,
            files: (all.iter().map(|(p, _)| (p.to_string(), DiffSide::Unstaged))).collect(),
            ids: ids.clone(),
            reviewed: true,
        };
        assert_eq!(store.apply(root, Change::Mark(marking), 1), Ok(true));
        ids
    }

    fn found(look: &Look, all: &[(&str, &str)]) -> Looked {
        Looked {
            root: look.root.clone(),
            scope: look.scope.clone(),
            asked: look.files.iter().map(|f| f.path.clone()).collect(),
            ids: ids(all),
            hashes: Hashes::default(),
        }
    }

    #[test]
    fn marks_follow_a_listing_that_moves_on_while_its_files_are_read() {
        let (root, other) = (Path::new("/repo"), Path::new("/other"));
        let files = [file("a"), file("b"), file("c")];
        let listed = |root, n: usize| Listed {
            root,
            scope: None,
            files: &files[..n],
        };
        let now = |m: &Marks| -> Vec<_> {
            let of = |f: &FileMark| (f.path.clone(), f.standing == Standing::Reviewed);
            m.value().iter().map(of).collect()
        };
        let mut store = Store::default();
        mark(&mut store, root, &[("a", "1"), ("c", "3")]);
        let mut marks = Marks::default();
        let (changed, look) = marks.follow(&store, Some(&listed(root, 3)));
        let look = look.expect("two marked files to look at");
        assert!(!changed && look.files.len() == 2);

        // Listed again before that ends: one pass at a time, and another one after it.
        let (changed, second) = marks.follow(&store, Some(&listed(root, 2)));
        assert!(!changed && second.is_none() && marks.again);
        // Marked meanwhile: not among what the pass was asked about.
        let added = mark(&mut store, root, &[("b", "2")]);
        assert!(marks.add(&added, &store, root, &Among::Uncommitted));
        let looked = found(&look, &[("a", "9"), ("c", "3")]);
        assert!(marks.take(looked, &store, Some(&listed(root, 2))));
        // `a` changed since it was marked; `c` is not listed any more.
        assert_eq!(now(&marks), [("a".into(), false), ("b".into(), true)]);

        // What a pass found in another repository or comparison says nothing about this one.
        let stale = found(&look, &[("a", "1")]);
        assert!(!marks.take(stale, &store, Some(&listed(other, 2))));
        // No listing, no marks.
        let (changed, look) = marks.follow(&store, None);
        assert!(changed && look.is_none() && marks.value().is_empty());
    }
}
