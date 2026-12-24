//! Saved review comments ([`crate::review::saved`]) and the changes of a branch or commit, as
//! devices see them: only files below the project's folder, like its own changes.

use std::path::{Path, PathBuf};

use deck_core::changes::{ChangedFile, DiffSide, History};
use deck_remote::api::{self, ApiError, CommentAbout, Feed, FeedValue, LinePlace, LineSide, Op};

use super::{
    Gates, bad, below_prefix, changed_file, cut, fit_feed, not_found, project_prefix,
    resolve_project,
};
use crate::controller::RequestKey;
use crate::gateway::engine::Engine;
use crate::gateway::protocol::{CompareWith, Compared, Mutation};
use crate::review::saved::marks::{FileMark, MarkFile, Standing};
use crate::review::saved::{ReviewEdit, Saved};
use crate::review::{About, Loc, Place, Side, Span};

/// Bytes of a commit's subject or author shown at most.
const NAME: usize = 1024;

pub(super) fn requires_feature(op: &Op) -> bool {
    match op {
        Op::Subscribe { feed } | Op::Unsubscribe { feed } => {
            matches!(feed, Feed::Compared { .. } | Feed::Review { .. })
        }
        Op::ReviewHistory { .. }
        | Op::ComparedDiff { .. }
        | Op::ReviewAdd { .. }
        | Op::ReviewText { .. }
        | Op::ReviewRemove { .. }
        | Op::ReviewSend { .. } => true,
        _ => false,
    }
}

/// Needs [`api::FEATURE_REVIEW_MARKS`].
pub(super) fn marks_files(op: &Op) -> bool {
    match op {
        Op::Subscribe { feed } | Op::Unsubscribe { feed } => matches!(feed, Feed::Marks { .. }),
        Op::ReviewMark { .. } => true,
        _ => false,
    }
}

pub(super) fn diff_side(side: api::DiffSide) -> DiffSide {
    match side {
        api::DiffSide::Staged => DiffSide::Staged,
        api::DiffSide::Unstaged => DiffSide::Unstaged,
        api::DiffSide::Untracked => DiffSide::Untracked,
    }
}

fn mark(m: &FileMark) -> api::FileMark {
    api::FileMark {
        path: m.path.clone(),
        side: match m.side {
            DiffSide::Staged => api::DiffSide::Staged,
            DiffSide::Unstaged => api::DiffSide::Unstaged,
            DiffSide::Untracked => api::DiffSide::Untracked,
        },
        changed: m.standing == Standing::Changed,
    }
}

pub(super) fn scope(with: &api::CompareWith) -> CompareWith {
    match with {
        api::CompareWith::Branch {} => CompareWith::Base,
        api::CompareWith::Commit { id } => CompareWith::Commit(id.clone()),
    }
}

pub(super) fn history(h: History) -> api::Resp {
    api::Resp::History {
        base: h.base.map(|b| b.base),
        commits: h
            .commits
            .into_iter()
            .map(|c| api::CommitView {
                subject: cut(&c.subject, NAME),
                author: cut(&c.author, NAME),
                at_unix_ms: u64::try_from(c.unix_secs).unwrap_or(0) * 1000,
                own: c.own,
                id: c.id,
                short: c.short,
            })
            .collect(),
    }
}

fn comment(c: &Saved) -> api::SavedComment {
    let at = c.loc.as_ref().map(|l| api::CommentAt {
        file: l.path.clone(),
        side: match l.span.side {
            Side::New => LineSide::New,
            Side::Old => LineSide::Old,
        },
        start: l.span.start,
        end: l.span.end,
        quote: l.span.quote.clone(),
        more: l.span.more,
        about: match &l.about {
            About::Uncommitted => CommentAbout::Uncommitted {},
            About::Branch { base } => CommentAbout::Branch { base: base.clone() },
            About::Commit { id, short, subject } => CommentAbout::Commit {
                id: id.clone(),
                short: short.clone(),
                subject: subject.clone(),
            },
        },
    });
    api::SavedComment {
        id: c.id,
        at,
        place: match c.loc.as_ref().map_or(Place::Exact, |l| l.place) {
            Place::Exact => LinePlace::Exact,
            Place::Edited => LinePlace::Edited,
            Place::Gone => LinePlace::Gone,
        },
        text: c.body.clone(),
    }
}

/// A project of a device in the work tree that holds it.
struct Reviewed {
    root: PathBuf,
    /// The project's folder below `root` (see [`below_prefix`]).
    prefix: String,
}

impl Reviewed {
    fn shows(&self, c: &Saved) -> bool {
        c.loc
            .as_ref()
            .is_none_or(|l| below_prefix(&l.path, &self.prefix))
    }
}

fn listed(files: &[ChangedFile], path: &str) -> Result<ChangedFile, ApiError> {
    let file = files.iter().find(|f| f.path == path).cloned();
    file.ok_or_else(|| not_found("changed file"))
}

impl Engine {
    /// The project id of the live session `live`.
    pub(super) fn live_project(
        &self,
        device: &str,
        live: &api::LiveRef,
    ) -> Result<String, ApiError> {
        self.live_sessions(device, Gates::NONE)
            .into_iter()
            .find(|s| s.live.key == live.key)
            .and_then(|s| s.project)
            .ok_or_else(|| not_found("live session"))
    }

    /// `cwd`'s work tree; `None` until its changes were listed once.
    fn reviewed_dir(&self, cwd: &Path) -> Option<Reviewed> {
        let Ok(Some(changes)) = self.changes_of(cwd)? else {
            return None;
        };
        Some(Reviewed {
            prefix: project_prefix(&self.devices.canon, cwd, &changes.root)?,
            root: changes.root.clone(),
        })
    }

    fn reviewed(&self, project: &str) -> Result<Reviewed, ApiError> {
        let groups = self.groups();
        let cwd = resolve_project(&groups, project)?;
        self.reviewed_dir(cwd)
            .ok_or_else(|| bad("the project's changes are not listed yet, or it has no repository"))
    }

    /// The files of `value` below the project folder `cwd`.
    fn compared_below(&self, cwd: &Path, mut value: Compared) -> Option<Compared> {
        let prefix = project_prefix(&self.devices.canon, cwd, &value.root)?;
        value.files.retain(|f| below_prefix(&f.path, &prefix));
        Some(value)
    }

    /// A [`Feed::Marks`] value (outer `None`: the files are not listed yet).
    fn marks_feed(
        &self,
        feed: &Feed,
        cwd: &Path,
        with: Option<&api::CompareWith>,
    ) -> Option<Option<Vec<u8>>> {
        let with = with.map(scope);
        let prefix = match &with {
            None => match self.changes_of(cwd)? {
                Ok(Some(c)) => Some(project_prefix(&self.devices.canon, cwd, &c.root)?),
                _ => None,
            },
            Some(with) => match self.interest.compared.value(cwd, with)? {
                Ok(c) => Some(project_prefix(&self.devices.canon, cwd, &c.root)?),
                Err(_) => None,
            },
        };
        // Without a listing there is nothing to mark.
        let files: Vec<_> = prefix.map_or_else(Vec::new, |prefix| {
            self.marks_of(cwd, with.as_ref())
                .iter()
                .filter(|m| below_prefix(&m.path, &prefix))
                .map(mark)
                .collect()
        });
        Some(fit_feed(feed, &files, |files, truncated| {
            FeedValue::Marks { files, truncated }
        }))
    }

    /// A [`Feed::Compared`], [`Feed::Review`] or [`Feed::Marks`] value (outer `None`: not known
    /// yet).
    pub(super) fn review_feed(
        &self,
        feed: &Feed,
        st: &super::FeedState,
    ) -> Option<Option<Vec<u8>>> {
        let cwd = st.path.as_deref()?;
        if let Feed::Marks { with, .. } = feed {
            return self.marks_feed(feed, cwd, with.as_ref());
        }
        let Feed::Compared { with, .. } = feed else {
            let at = self.reviewed_dir(cwd)?;
            let comments: Vec<_> = (self.reviews.of(&at.root).iter())
                .filter(|c| at.shows(c))
                .map(comment)
                .collect();
            return Some(fit_feed(feed, &comments, |comments, truncated| {
                FeedValue::Review {
                    comments,
                    truncated,
                }
            }));
        };
        let (files, base, error) = match self.interest.compared.value(cwd, &scope(with))? {
            Ok(value) => {
                let value = self.compared_below(cwd, value)?;
                let files = value.files.iter().map(changed_file).collect();
                (files, value.base.map(|b| b.base), None)
            }
            Err(e) => (Vec::new(), None, Some(self.devices.canon.scrub(&e))),
        };
        Some(fit_feed(feed, &files, |files, truncated| {
            FeedValue::Compared {
                files,
                base: base.clone(),
                error: error.clone(),
                truncated,
            }
        }))
    }

    /// The followed comparison of `project`.
    fn comparison(&self, project: &str, with: &api::CompareWith) -> Result<Compared, ApiError> {
        let groups = self.groups();
        let cwd = resolve_project(&groups, project)?;
        match self.interest.compared.value(cwd, &scope(with)) {
            None => Err(bad("subscribe to these changes first")),
            Some(Err(e)) => Err(ApiError::Failed {
                message: self.devices.canon.scrub(&e),
            }),
            Some(Ok(value)) => self
                .compared_below(cwd, value)
                .ok_or_else(|| bad("these changes are still being listed")),
        }
    }

    /// The followed comparison of `project` and its file `path`.
    pub(super) fn compared_file(
        &self,
        project: &str,
        path: &str,
        with: &api::CompareWith,
    ) -> Result<(Compared, ChangedFile), ApiError> {
        let value = self.comparison(project, with)?;
        let file = listed(&value.files, path)?;
        Ok((value, file))
    }

    /// Files of a device as its own listing has them.
    fn files_to_mark(
        &self,
        project: &str,
        with: Option<api::CompareWith>,
        files: Vec<api::MarkFile>,
        reviewed: bool,
    ) -> Result<Mutation, ApiError> {
        let (root, scope, found) = match with {
            None => {
                let paths: Vec<_> = files.iter().map(|f| f.file.clone()).collect();
                let (root, found) = self.changed_files(project, &paths)?;
                (root, None, found)
            }
            Some(with) => {
                let c = self.comparison(project, &with)?;
                let found = files.iter().map(|f| listed(&c.files, &f.file));
                let found = found.collect::<Result<_, _>>()?;
                (c.root, Some(c.scope), found)
            }
        };
        Ok(Mutation::MarkReviewed {
            root,
            scope,
            files: std::iter::zip(files, found)
                .map(|(f, file)| MarkFile {
                    file,
                    side: diff_side(f.side),
                    seen: f.seen,
                })
                .collect(),
            reviewed,
        })
    }

    /// The repository of `project`, after checking that the device can see the comments `ids`.
    fn reviewed_with(&self, project: &str, ids: &[u64]) -> Result<PathBuf, ApiError> {
        let at = self.reviewed(project)?;
        let hidden = |c: &Saved| ids.contains(&c.id) && !at.shows(c);
        if self.reviews.of(&at.root).iter().any(hidden) {
            return Err(not_found("comment"));
        }
        Ok(at.root)
    }

    /// The gateway mutation a review operation becomes.
    pub(super) fn review_mutation(&self, key: &RequestKey, op: Op) -> Result<Mutation, ApiError> {
        Ok(match op {
            Op::ReviewAdd {
                project,
                at: None,
                text: body,
            } => Mutation::ReviewEdit {
                root: self.reviewed(&project)?.root,
                edit: ReviewEdit::Add { loc: None, body },
            },
            Op::ReviewAdd {
                project,
                at: Some(at),
                text: body,
            } => {
                // Only lines of a file the device's own listing shows.
                let (root, about) = match at.about {
                    CommentAbout::Uncommitted {} => {
                        let file = std::slice::from_ref(&at.file);
                        let (root, _) = self.changed_files(&project, file)?;
                        (root, About::Uncommitted)
                    }
                    CommentAbout::Branch { base } => {
                        let with = api::CompareWith::Branch {};
                        let (c, _) = self.compared_file(&project, &at.file, &with)?;
                        let base = c.base.map_or(base, |b| b.base);
                        (c.root, About::Branch { base })
                    }
                    CommentAbout::Commit { id, short, subject } => {
                        let with = api::CompareWith::Commit { id: id.clone() };
                        let (c, _) = self.compared_file(&project, &at.file, &with)?;
                        (c.root, About::Commit { id, short, subject })
                    }
                };
                let loc = Loc {
                    path: at.file,
                    span: Span {
                        side: match at.side {
                            LineSide::New => Side::New,
                            LineSide::Old => Side::Old,
                        },
                        start: at.start,
                        end: at.end,
                        quote: at.quote,
                        more: at.more,
                    },
                    about,
                    place: Place::Exact,
                };
                let edit = ReviewEdit::Add {
                    loc: Some(loc),
                    body,
                };
                Mutation::ReviewEdit { root, edit }
            }
            Op::ReviewText {
                project,
                comment: id,
                text: body,
            } => Mutation::ReviewEdit {
                root: self.reviewed_with(&project, &[id])?,
                edit: ReviewEdit::Body { id, body },
            },
            Op::ReviewRemove { project, comments } => Mutation::ReviewEdit {
                root: self.reviewed_with(&project, &comments)?,
                edit: ReviewEdit::Remove(comments),
            },
            Op::ReviewMark {
                project,
                with,
                files,
                reviewed,
            } => self.files_to_mark(&project, with, files, reviewed)?,
            Op::ReviewSend {
                live,
                comments: ids,
                send,
            } => {
                let target = self.live_target(&live)?;
                let project = self.live_project(&key.client, &live)?;
                Mutation::ReviewSend {
                    target,
                    root: self.reviewed_with(&project, &ids)?,
                    ids,
                    send,
                }
            }
            _ => return Err(bad("not a review operation")),
        })
    }
}
