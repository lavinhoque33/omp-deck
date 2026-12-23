//! Saved review comments ([`crate::review::saved`]): the one writer of their file, moving them
//! along with their lines while the changes are looked at, and taking them off the list once omp
//! has them. What clients see is what is on disk: a change is published after its save.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::{Engine, Fin};
use crate::controller::{Delivery, RequestKey, SessionTarget};
use crate::gateway::protocol::{Done, GatewayError, Topic};
use crate::review::saved::{self, Change, Moved, ReviewEdit, Saved, Stamps, Store};

const FILE: &str = "omp-deck/reviews.json";

#[derive(Default)]
pub(super) struct Reviews {
    path: Option<PathBuf>,
    store: Arc<Store>,
    queue: Vec<Waiting>,
    saving: bool,
    /// The files comments were last looked up in, per repository.
    stamps: HashMap<PathBuf, Stamps>,
    following: HashSet<PathBuf>,
    /// Comments on their way into omp.
    handed: HashMap<RequestKey, Handed>,
}

/// A change waiting to be saved.
struct Waiting {
    /// The mutation it answers; `None`: the gateway's own.
    key: Option<RequestKey>,
    root: PathBuf,
    change: Change,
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
    Saved {
        result: Result<Arc<Store>, String>,
        done: Vec<(Option<RequestKey>, PathBuf, Result<bool, &'static str>)>,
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

impl Reviews {
    /// Reads the saved comments. A file that cannot be read is put aside, never overwritten.
    pub(super) fn open() -> Reviews {
        let Some(path) = dirs::data_dir().map(|d| d.join(FILE)) else {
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
        !self.saving && self.queue.is_empty()
    }

    pub(super) fn of(&self, root: &Path) -> &[Saved] {
        self.store.of(root)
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
        .map(|w| (w.key, next.apply(&w.root, w.change, now), w.root))
        .map(|(key, applied, root)| (key, root, applied))
        .collect();
    let changed = done.iter().any(|(_, _, r)| *r == Ok(true));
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
            ReviewsFin::Saved { result, done } => {
                self.reviews.saving = false;
                let failure = match result {
                    Ok(store) => {
                        self.reviews.store = store;
                        None
                    }
                    Err(e) => {
                        log::warn!("saving review comments failed: {e}");
                        Some(format!("the comments could not be saved: {e}"))
                    }
                };
                if failure.is_none() {
                    let changed: BTreeSet<&PathBuf> = done
                        .iter()
                        .filter(|(_, _, r)| *r == Ok(true))
                        .map(|(_, root, _)| root)
                        .collect();
                    for root in changed {
                        self.changed(Topic::Review(root.clone()));
                    }
                }
                for (key, root, applied) in done {
                    let Some(key) = key else { continue };
                    let result = match (applied, &failure) {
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
