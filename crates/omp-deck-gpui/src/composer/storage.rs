//! The local composer is never restored by typing into omp. A small, ordered worker owns all
//! disk access; its barriers let normal window shutdown finish pending edits without UI-thread I/O.

use std::{
    cell::Cell,
    collections::HashMap,
    fs,
    future::{Future, poll_fn},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    rc::Rc,
    task::Poll,
    time::Duration,
};

use async_channel::{Receiver, Sender};
use gpui::{App, Context, Global, SharedString, Window};
use serde_json::{Value, json};

use super::{Composer, Revision};

const MAX_DRAFT: u64 = 16 << 20;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(crate) enum DraftKey {
    Path(PathBuf),
    Host(deck_service::controller::SessionTarget),
}

impl DraftKey {
    pub(crate) fn for_tab(tab: &crate::NativeTab) -> Option<Self> {
        tab.path
            .as_ref()
            .filter(|path| path.is_absolute())
            .map(|path| Self::Path(path.clone()))
            .or_else(|| {
                let key = &tab.target.key;
                let name = key.as_str();
                (name.starts_with("host:") || name.starts_with("tmux:"))
                    .then(|| Self::Host(tab.target.clone()))
            })
    }

    fn identity(&self) -> Value {
        match self {
            Self::Path(path) => json!(["session", encode_path(path)]),
            Self::Host(target) => json!([
                "host",
                target.key.as_str(),
                target.epoch.to_hex(),
                target.generation
            ]),
        }
    }
}

// Preserve paths that are not representable as Unicode, rather than publishing a lossy path.
fn encode_path(path: &Path) -> Value {
    if let Some(path) = path.to_str() {
        return json!(path);
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        json!(path.as_os_str().as_bytes())
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        json!(path.as_os_str().encode_wide().collect::<Vec<_>>())
    }
}

fn decode_path(value: &Value) -> Option<PathBuf> {
    if let Some(path) = value.as_str() {
        return Some(path.into());
    }
    #[cfg(unix)]
    {
        use std::{ffi::OsString, os::unix::ffi::OsStringExt};
        let bytes = serde_json::from_value::<Vec<u8>>(value.clone()).ok()?;
        Some(OsString::from_vec(bytes).into())
    }
    #[cfg(windows)]
    {
        use std::{ffi::OsString, os::windows::ffi::OsStringExt};
        let words = serde_json::from_value::<Vec<u16>>(value.clone()).ok()?;
        Some(OsString::from_wide(&words).into())
    }
}

#[derive(Default)]
struct Draft {
    text: SharedString,
    attachments: Vec<PathBuf>,
    /// One of the attachments has edits that are not in a file.
    unfinished: Option<PathBuf>,
    anchor: usize,
    caret: usize,
    expanded: bool,
    undo: Vec<Revision>,
    redo: Vec<Revision>,
}

impl Draft {
    fn capture(composer: &Composer) -> Self {
        let (revision, attachments, undo, redo) = composer.recall_draft().unwrap_or_else(|| {
            (
                composer.committed_revision(),
                composer.attachments.as_slice(),
                composer.history.as_slice(),
                composer.future.as_slice(),
            )
        });
        let mut budget = 256 << 10;
        let mut recent = |revisions: &[Revision]| {
            let offset = revisions
                .iter()
                .rposition(|revision| {
                    let bytes = revision.text.len() + 64;
                    if bytes > budget {
                        true
                    } else {
                        budget -= bytes;
                        false
                    }
                })
                .map_or(0, |slot| slot + 1);
            revisions[offset..].to_vec()
        };
        Self {
            text: revision.text,
            anchor: revision.anchor,
            caret: revision.caret,
            expanded: composer.expanded,
            attachments: attachments.to_vec(),
            unfinished: composer.unfinished.clone(),
            undo: recent(undo),
            redo: recent(redo),
        }
    }

    /// The picture that comes back without its edits: it is taken out, never sent as it was.
    fn without_unfinished(&mut self) -> Option<PathBuf> {
        let path = self.unfinished.take()?;
        self.attachments.retain(|p| *p != path);
        Some(path)
    }

    fn empty(&self) -> bool {
        self.text.is_empty()
            && self.attachments.is_empty()
            && !self.expanded
            && self.undo.is_empty()
            && self.redo.is_empty()
    }
}

fn decode_revision(data: &Value) -> Revision {
    let raw = data["text"].as_str().unwrap_or_default();
    let text = super::normalize(raw);
    let offset = |key: &str| {
        text.floor_char_boundary(
            data[key]
                .as_u64()
                .unwrap_or(text.len() as u64)
                .min(text.len() as u64) as usize,
        )
    };
    Revision {
        anchor: offset("anchor"),
        caret: offset("caret"),
        text: SharedString::from(text.into_owned()),
        downstream: data["downstream"].as_bool().unwrap_or(false),
    }
}

fn encode_revision(revision: &Revision) -> Value {
    json!({
        "text": revision.text.as_ref(),
        "anchor": revision.anchor,
        "caret": revision.caret,
        "downstream": revision.downstream,
    })
}

fn file(root: &Path, identity: &Value) -> PathBuf {
    // The stable digest just bounds filename length. The full identity is verified on read.
    root.join(format!(
        "{}.json",
        deck_core::mux::term_session_id(&identity.to_string())
    ))
}

fn load(root: &Path, key: &DraftKey) -> io::Result<Option<Draft>> {
    let identity = key.identity();
    let path = file(root, &identity);
    match fs::symlink_metadata(&path) {
        Ok(meta) if meta.is_file() => {}
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "draft is not a regular file",
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(MAX_DRAFT + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_DRAFT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "draft exceeds size limit",
        ));
    }
    let data: Value = serde_json::from_slice(&bytes)?;
    if data.get("session") != Some(&identity) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "draft session does not match",
        ));
    }
    let revision = decode_revision(&data);
    let revisions = |key: &str| {
        data[key]
            .as_array()
            .into_iter()
            .flatten()
            .map(decode_revision)
            .take(super::HISTORY)
            .collect()
    };
    Ok(Some(Draft {
        anchor: revision.anchor,
        caret: revision.caret,
        text: revision.text,
        expanded: data["expanded"].as_bool().unwrap_or(false),
        attachments: data["attachments"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(decode_path)
            .filter(|path| path.is_absolute())
            .collect(),
        unfinished: decode_path(&data["unfinished"]),
        undo: revisions("undo"),
        redo: revisions("redo"),
    }))
}

fn save(root: &Path, key: &DraftKey, draft: Draft) -> io::Result<()> {
    let identity = key.identity();
    let path = file(root, &identity);
    if draft.empty() {
        return match fs::remove_file(path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        };
    }
    let data = json!({
        "session": identity,
        "text": draft.text.as_ref(),
        "anchor": draft.anchor,
        "caret": draft.caret,
        "expanded": draft.expanded,
        "attachments": draft.attachments.iter().map(|path| encode_path(path)).collect::<Vec<_>>(),
        "unfinished": draft.unfinished.as_deref().map(encode_path),
        "undo": draft.undo.iter().map(encode_revision).collect::<Vec<_>>(),
        "redo": draft.redo.iter().map(encode_revision).collect::<Vec<_>>(),
    });
    let bytes = serde_json::to_vec(&data)?;
    if bytes.len() as u64 > MAX_DRAFT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "draft exceeds size limit",
        ));
    }
    deck_core::platform::create_secret_dir_all(root)?;
    let mut output = tempfile::NamedTempFile::new_in(root)?;
    output.write_all(&bytes)?;
    output.as_file().sync_all()?;
    output.persist(path).map_err(|error| error.error)?;
    Ok(())
}

struct Save {
    key: DraftKey,
    draft: Draft,
    previous: Option<DraftKey>,
    version: u64,
    report: Sender<(u64, bool)>,
}

enum Job {
    Load(DraftKey, Sender<io::Result<Option<Draft>>>),
    Save(Save),
    Barrier(Sender<()>),
}

#[derive(Clone)]
struct Store {
    jobs: Sender<Job>,
    pastes: Rc<Pastes>,
}

struct Pastes {
    count: Cell<usize>,
    ready: Receiver<()>,
    signal: Sender<()>,
}

pub(super) struct Paste(Rc<Pastes>);

impl Drop for Paste {
    fn drop(&mut self) {
        let count = self.0.count.get() - 1;
        self.0.count.set(count);
        if count == 0 {
            let _ = self.0.signal.try_send(());
        }
    }
}

impl Global for Store {}

impl Store {
    fn get(cx: &mut App) -> Self {
        if let Some(store) = cx.try_global::<Self>() {
            return store.clone();
        }
        let (jobs, incoming) = async_channel::unbounded();
        let (signal, ready) = async_channel::bounded(1);
        let store = Self {
            jobs,
            pastes: Rc::new(Pastes {
                count: Cell::new(0),
                ready,
                signal,
            }),
        };
        let background = cx.background_executor().clone();
        cx.set_global(store.clone());
        background
            .clone()
            .spawn(async move {
                let root = deck_core::config::config_dir().join("composer-drafts");
                let mut saves = HashMap::<DraftKey, Save>::new();
                let flush = |saves: &mut HashMap<DraftKey, Save>| {
                    for (
                        _,
                        Save {
                            key,
                            draft,
                            previous,
                            version,
                            report,
                        },
                    ) in saves.drain()
                    {
                        let result = if root.is_absolute() {
                            save(&root, &key, draft).and_then(|()| {
                                if let Some(previous) = previous {
                                    save(&root, &previous, Draft::default())?;
                                }
                                Ok(())
                            })
                        } else {
                            Err(io::Error::new(
                                io::ErrorKind::NotFound,
                                "no user configuration directory",
                            ))
                        };
                        let _ = report.try_send((version, result.is_ok()));
                        if let Err(error) = result {
                            eprintln!("Could not save local composer draft: {}", error.kind());
                        }
                    }
                };
                loop {
                    let next = if saves.is_empty() {
                        Some(incoming.recv().await)
                    } else {
                        let mut receive = std::pin::pin!(incoming.recv());
                        let mut idle = std::pin::pin!(background.timer(Duration::from_millis(150)));
                        poll_fn(|cx| {
                            if let Poll::Ready(job) = receive.as_mut().poll(cx) {
                                Poll::Ready(Some(job))
                            } else if idle.as_mut().poll(cx).is_ready() {
                                Poll::Ready(None)
                            } else {
                                Poll::Pending
                            }
                        })
                        .await
                    };
                    match next {
                        Some(Ok(Job::Save(mut request))) => {
                            if request.previous.is_none() {
                                request.previous =
                                    saves.remove(&request.key).and_then(|prior| prior.previous);
                            }
                            saves.insert(request.key.clone(), request);
                        }
                        Some(Ok(Job::Load(key, out))) => {
                            flush(&mut saves);
                            let result = if root.is_absolute() {
                                load(&root, &key)
                            } else {
                                Err(io::Error::new(
                                    io::ErrorKind::NotFound,
                                    "no user configuration directory",
                                ))
                            };
                            let _ = out.try_send(result);
                        }
                        Some(Ok(Job::Barrier(out))) => {
                            flush(&mut saves);
                            let _ = out.try_send(());
                        }
                        Some(Err(_)) => {
                            flush(&mut saves);
                            break;
                        }
                        None => flush(&mut saves),
                    }
                }
            })
            .detach();
        store
    }
}

pub(super) fn begin_paste(cx: &mut App) -> Paste {
    let store = Store::get(cx);
    store.pastes.count.set(store.pastes.count.get() + 1);
    Paste(store.pastes)
}

impl Composer {
    pub(crate) fn flush_drafts(cx: &App) -> impl Future<Output = ()> + use<> {
        let store = cx.try_global::<Store>().cloned();
        async move {
            let Some(store) = store else { return };
            while store.pastes.count.get() != 0 {
                let _ = store.pastes.ready.recv().await;
            }
            let (out, done) = async_channel::bounded(1);
            if store.jobs.try_send(Job::Barrier(out)).is_ok() {
                let _ = done.recv().await;
            }
        }
    }

    pub(crate) fn draft_key(&self) -> Option<&DraftKey> {
        self.draft_key.as_ref()
    }

    pub(crate) fn retain_draft(&self) -> bool {
        self.loading
            || self.inflight.is_some()
            || self.attaching != 0
            || self.clipboard_pending()
            || self.picking
            || !self.text.is_empty()
            || !self.attachments.is_empty()
            || self.expanded
            || !self.history.is_empty()
            || !self.future.is_empty()
            || self.browsing_recall()
    }

    pub(crate) fn can_evict_detached(&self) -> bool {
        !self.loading
            && !self.picking
            && !self.clipboard_pending()
            && self.attaching == 0
            && self.inflight.is_none()
            && self.annotation.is_none()
            && self.saved_version == self.save_version
            && !self.save_failed
    }

    pub(super) fn load_draft(&mut self, key: DraftKey, window: &Window, cx: &mut Context<Self>) {
        self.draft_key = Some(key.clone());
        let store = Store::get(cx);
        let (out, read) = async_channel::bounded(1);
        if store.jobs.try_send(Job::Load(key, out)).is_err() {
            return;
        }
        self.loading = true;
        let pending = begin_paste(cx);
        cx.spawn_in(window, async move |view, cx| {
            let result = read.recv().await;
            let _ = cx.update(|window, cx| {
                view.update(cx, |composer, cx| {
                    composer.loading = false;
                    let mut lost = None;
                    let restored = match result {
                        Ok(Ok(Some(mut draft))) => {
                            lost = draft.without_unfinished();
                            composer.text = draft.text;
                            composer.anchor = draft.anchor;
                            composer.caret = draft.caret;
                            composer.expanded = draft.expanded;
                            composer.attachments = draft.attachments;
                            composer.history = draft.undo;
                            composer.future = draft.redo;
                            composer.reveal = true;
                            true
                        }
                        Ok(Ok(None)) => true,
                        _ => {
                            composer.error = Some("Could not restore the local draft".into());
                            false
                        }
                    };
                    if restored && (composer.previous_key.is_some() || lost.is_some()) {
                        composer.persist_draft(cx);
                    }
                    let input = std::mem::take(&mut composer.loading_input);
                    let attachments = std::mem::take(&mut composer.loading_attachments);
                    composer.attach_checked(attachments, cx);
                    composer.insert_text(&input, window, cx);
                    if let Some(path) = lost {
                        let name = path.file_name().unwrap_or_default().to_string_lossy();
                        composer.error = Some(
                            format!(
                                "{name} was being edited when OmpDeck closed and the edits are \
                                 lost, so it was taken out of this message. Attach it again."
                            )
                            .into(),
                        );
                    }
                    if composer.clipboard_ready() {
                        cx.emit(super::Intent::Paste);
                    }
                    cx.notify();
                })
            });
            drop(pending);
        })
        .detach();
    }

    /// A path learned for this same host becomes the durable identity across process restarts.
    pub(crate) fn promote_draft(&mut self, key: DraftKey, cx: &mut Context<Self>) {
        // An in-flight load still owns the host snapshot, then saves it at the new key.
        self.previous_key = self.draft_key.replace(key);
        self.persist_draft(cx);
    }

    pub(super) fn persist_draft(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.draft_key.clone().filter(|_| !self.loading) else {
            return;
        };
        let store = Store::get(cx);
        let report = self
            .save_reports
            .get_or_insert_with(|| {
                let (report, results) = async_channel::unbounded();
                cx.spawn(async move |view, cx| {
                    while let Ok((version, ok)) = results.recv().await {
                        if view
                            .update(cx, |composer, cx| {
                                if ok {
                                    composer.saved_version = version;
                                }
                                if composer.save_failed == ok {
                                    composer.save_failed = !ok;
                                    cx.notify();
                                }
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                })
                .detach();
                report
            })
            .clone();
        self.save_version += 1;
        let job = Job::Save(Save {
            key,
            draft: Draft::capture(self),
            previous: self.previous_key.take(),
            version: self.save_version,
            report,
        });
        if store.jobs.try_send(job).is_err() {
            self.save_failed = true;
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simultaneous_pastes_release_shutdown_only_after_both_callbacks() {
        let (signal, ready) = async_channel::bounded(1);
        let pastes = Rc::new(Pastes {
            count: Cell::new(2),
            signal,
            ready,
        });
        let one = Paste(pastes.clone());
        let two = Paste(pastes.clone());
        drop(one);
        assert!(pastes.ready.try_recv().is_err());
        drop(two);
        assert!(pastes.ready.try_recv().is_ok());
    }

    #[test]
    fn reopening_uses_exact_session_identity_and_cleared_drafts_do_not_return() {
        let dir = tempfile::tempdir().unwrap();
        let alice = DraftKey::Path(dir.path().join("alice/a.jsonl"));
        let bob = DraftKey::Path(dir.path().join("bob/a.jsonl"));
        let attachment = dir.path().join("a pasted image.png");
        save(
            dir.path(),
            &alice,
            Draft {
                text: "🍿 private draft".into(),
                anchor: 0,
                caret: 4,
                attachments: vec![attachment.clone()],
                expanded: true,
                undo: vec![Revision {
                    text: "🍿".into(),
                    anchor: 4,
                    caret: 4,
                    downstream: true,
                }],
                ..Draft::default()
            },
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(file(dir.path(), &alice.identity()))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
        let restored = load(dir.path(), &alice).unwrap().unwrap();
        assert_eq!(restored.text.as_ref(), "🍿 private draft");
        assert_eq!((restored.anchor, restored.caret), (0, 4));
        assert_eq!(restored.attachments, [attachment]);
        assert!(restored.expanded);
        assert_eq!(restored.undo[0].text.as_ref(), "🍿");
        assert!(load(dir.path(), &bob).unwrap().is_none());
        fs::copy(
            file(dir.path(), &alice.identity()),
            file(dir.path(), &bob.identity()),
        )
        .unwrap();
        assert!(load(dir.path(), &bob).is_err());
        save(dir.path(), &alice, Draft::default()).unwrap();
        assert!(load(dir.path(), &alice).unwrap().is_none());
    }

    #[test]
    fn a_picture_with_unsaved_edits_does_not_come_back_as_the_original() {
        let dir = tempfile::tempdir().unwrap();
        let key = DraftKey::Path(dir.path().join("a.jsonl"));
        let [secret, other] = ["secret.png", "other.png"].map(|name| dir.path().join(name));
        let draft = |unfinished| Draft {
            text: "see".into(),
            attachments: vec![secret.clone(), other.clone()],
            unfinished,
            ..Draft::default()
        };
        save(dir.path(), &key, draft(Some(secret.clone()))).unwrap();
        let mut back = load(dir.path(), &key).unwrap().unwrap();
        assert_eq!(back.without_unfinished(), Some(secret.clone()));
        assert_eq!(back.attachments, std::slice::from_ref(&other));
        // Edits that were attached or discarded leave nothing behind.
        save(dir.path(), &key, draft(None)).unwrap();
        let mut back = load(dir.path(), &key).unwrap().unwrap();
        assert_eq!(back.without_unfinished(), None);
        assert_eq!(back.attachments, [secret, other]);
    }
}
