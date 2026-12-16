//! Files a remote client attaches to a prompt: written owner-only below
//! `<data dir>/omp-deck/attachments/<owner>/<sha256-16hex>-<sanitized name>`, then pasted into
//! omp as their path (like a file dropped on the terminal), so they stay where omp's session
//! refers to them. Per file at most [`MAX_FILE`] bytes. Per owner a quota: [`MAX_OWNER`] for
//! local owners ([`AttachmentStore::store`]), a configurable one per mobile device
//! ([`quota_bytes`], [`AttachmentStore::store_for`]). Over quota the owner's files older than
//! [`EVICT_AFTER`] go first (oldest first), otherwise the write is refused
//! ([`AttachError::OverQuota`]); lowering a quota never deletes anything by itself. Revoking
//! an owner removes its directory ([`AttachmentStore::remove_owner`]). The desktop lists and
//! deletes mobile devices' files ([`AttachmentStore::mobile_files`],
//! [`AttachmentStore::delete_mobile`]); local owners are never touched by those.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use deck_core::platform::{FileId, file_identity, open_regular_file};
use sha2::{Digest, Sha256};

/// Largest single attachment.
pub const MAX_FILE: u64 = 20 * 1024 * 1024;
/// Largest total of one local owner's attachments (the desktop composer's pasted files).
pub const MAX_OWNER: u64 = 200 * 1024 * 1024;
/// Files at least this old may be evicted to make room.
pub const EVICT_AFTER: Duration = Duration::from_secs(30 * 24 * 60 * 60);
/// Longest sanitized file name part (bytes).
const NAME_MAX: usize = 80;
/// One GiB.
const GIB: u64 = 1024 * 1024 * 1024;
/// Every mobile device's owner id starts with this (the gateway's `d-<hex>` device ids); local
/// owners (`gpui-composer`) never do.
pub(crate) const MOBILE_OWNER_PREFIX: &str = "d-";
/// Length of the `<sha256-16hex>-` prefix of a stored file name.
const HASH_PREFIX: usize = 17;

/// The per-device quota in bytes for a configured number of GiB (1..=100).
pub fn quota_bytes(gib: u32) -> u64 {
    u64::from(gib.clamp(1, 100)) * GIB
}

/// File below the store root every quota check + write and every deletion holds locked
/// ([`AttachmentStore::lock`]): the gateway's uploads and the desktop's deletions, in whatever
/// process, exclude each other (std's advisory file lock conflicts per open handle, so
/// threads of one process exclude each other too). Not an owner name: never listed or counted.
const LOCK_FILE: &str = ".lock";

#[derive(Debug, thiserror::Error)]
pub enum AttachError {
    /// The file alone exceeds [`MAX_FILE`].
    #[error("the attachment is too large")]
    TooLarge,
    /// The owner's files, with nothing old enough to evict, leave too little room.
    #[error(
        "Attachment storage: {} needed, {} remaining of {}.",
        format_mib(*.needed),
        format_mib(*.available),
        format_mib(*.quota)
    )]
    OverQuota {
        quota: u64,
        /// Free below `quota` once everything evictable is gone.
        available: u64,
        needed: u64,
    },
    #[error("not a valid attachment owner")]
    BadOwner,
    /// The owner was revoked while the file was being written: its directory is gone again.
    #[error("the device was revoked")]
    Revoked,
    #[error("no per-user data directory")]
    NoDataDir,
    #[error("attachment storage error: {0}")]
    Io(#[from] io::Error),
}

/// Which owners have attachment work in flight, and which of those were revoked meanwhile. An
/// owner is tracked only while a [`Writer`] or a revocation [`Cleanup`] of it lives: a
/// revocation marks it so writers racing the removal clean up after themselves, and the mark
/// goes with the last of them (the set stays as small as the work in flight).
#[derive(Debug, Default)]
pub struct Revocations(std::sync::Mutex<std::collections::HashMap<String, Gate>>);

#[derive(Debug, Default)]
struct Gate {
    writers: usize,
    cleanups: usize,
    revoked: bool,
}

impl Revocations {
    fn gates(&self) -> std::sync::MutexGuard<'_, std::collections::HashMap<String, Gate>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// A store for `owner` begins; refused while a revocation of it is still being carried
    /// out (its writers or the directory removal run). Take it before the owner can be revoked
    /// (on the thread that revokes), then hand it to the worker that writes.
    pub fn writer(self: &Arc<Self>, owner: &str) -> Result<Writer, AttachError> {
        let mut gates = self.gates();
        let gate = gates.entry(owner.to_owned()).or_default();
        if gate.revoked {
            return Err(AttachError::Revoked);
        }
        gate.writers += 1;
        Ok(Writer {
            gates: self.clone(),
            owner: owner.to_owned(),
        })
    }

    /// `owner` is revoked: writers in flight remove what they write. Call before removing its
    /// directory and keep the [`Cleanup`] until that removal is done.
    pub fn revoke(self: &Arc<Self>, owner: &str) -> Cleanup {
        let mut gates = self.gates();
        let gate = gates.entry(owner.to_owned()).or_default();
        gate.revoked = true;
        gate.cleanups += 1;
        Cleanup {
            gates: self.clone(),
            owner: owner.to_owned(),
        }
    }

    /// Owners tracked now (their writers or revocation cleanup still run).
    pub fn tracked(&self) -> usize {
        self.gates().len()
    }

    fn is_revoked(&self, owner: &str) -> bool {
        self.gates().get(owner).is_some_and(|g| g.revoked)
    }

    fn release(&self, owner: &str, f: impl FnOnce(&mut Gate)) {
        let mut gates = self.gates();
        if let Some(gate) = gates.get_mut(owner) {
            f(gate);
            if gate.writers == 0 && gate.cleanups == 0 {
                gates.remove(owner);
            }
        }
    }
}

/// One store in flight for an owner ([`Revocations::writer`]).
#[derive(Debug)]
pub struct Writer {
    gates: Arc<Revocations>,
    owner: String,
}

impl Drop for Writer {
    fn drop(&mut self) {
        self.gates
            .release(&self.owner, |g| g.writers = g.writers.saturating_sub(1));
    }
}

/// A revocation's directory removal in flight ([`Revocations::revoke`]).
#[derive(Debug)]
pub struct Cleanup {
    gates: Arc<Revocations>,
    owner: String,
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        self.gates
            .release(&self.owner, |g| g.cleanups = g.cleanups.saturating_sub(1));
    }
}

/// The attachment directories of every owner.
#[derive(Clone, Debug)]
pub struct AttachmentStore {
    root: PathBuf,
}

/// One stored file of a mobile device. Only what [`AttachmentStore::mobile_files`] observed can
/// be deleted again: the file's identity (not just its name) is checked at deletion, so a file
/// replaced or re-uploaded meanwhile is left alone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MobileAttachment {
    /// The mobile device's id.
    pub owner: String,
    /// The file's name without its content hash.
    pub name: String,
    pub bytes: u64,
    pub modified: SystemTime,
    /// The stored file name (with the hash) inside the owner's directory.
    file: String,
    id: FileId,
}

impl AttachmentStore {
    /// `<data dir>/omp-deck/attachments`.
    pub fn open() -> Result<AttachmentStore, AttachError> {
        let data = dirs::data_dir().ok_or(AttachError::NoDataDir)?;
        Ok(AttachmentStore::at(
            data.join("omp-deck").join("attachments"),
        ))
    }

    pub fn at(root: PathBuf) -> AttachmentStore {
        AttachmentStore { root }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Takes the store's exclusive lock (released when the returned file is dropped). The store
    /// directory is created first when `create` is set; `None` when it is missing otherwise
    /// (nothing to guard).
    fn lock(&self, create: bool) -> io::Result<Option<std::fs::File>> {
        refuse_link(&self.root)?;
        if create {
            crate::gateway::private_dir(&self.root)?;
        }
        let lock = self.root.join(LOCK_FILE);
        refuse_link(&lock)?;
        let file = match std::fs::File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(lock)
        {
            Ok(f) => f,
            Err(e) if !create && e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        file.lock()?;
        Ok(Some(file))
    }

    fn owner_dir(&self, owner: &str) -> Result<PathBuf, AttachError> {
        if !valid_owner(owner) {
            return Err(AttachError::BadOwner);
        }
        Ok(self.root.join(owner))
    }

    /// Stores `bytes` as `name` for the local `owner` (at most [`MAX_OWNER`] in all) and returns
    /// the file's absolute path. The same bytes under the same name are stored once (the
    /// existing file is reused and counts as new).
    pub fn store(&self, owner: &str, name: &str, bytes: &[u8]) -> Result<PathBuf, AttachError> {
        self.store_within(owner, name, bytes, MAX_OWNER)
    }

    /// [`store`](Self::store) with the owner's total limited to `quota` bytes instead.
    pub fn store_within(
        &self,
        owner: &str,
        name: &str,
        bytes: &[u8],
        quota: u64,
    ) -> Result<PathBuf, AttachError> {
        let len = bytes.len() as u64;
        if len > MAX_FILE {
            return Err(AttachError::TooLarge);
        }
        let dir = self.owner_dir(owner)?;
        let digest = Sha256::digest(bytes);
        let hash: String = digest[..8].iter().map(|b| format!("{b:02x}")).collect();
        let path = dir.join(format!("{hash}-{}", sanitize_name(name)));
        let _lock = self.lock(true)?;
        refuse_link(&dir)?;
        crate::gateway::private_dir(&dir)?;
        refuse_link(&path)?;
        if std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_file() && m.len() == len) {
            std::fs::File::options()
                .write(true)
                .open(&path)?
                .set_modified(SystemTime::now())?;
            return Ok(path);
        }
        make_room(&dir, len, SystemTime::now(), quota)?;
        crate::gateway::write_private(&path, bytes)?;
        Ok(path)
    }

    /// [`store_within`](Self::store_within) for the owner of `writer`, which may be revoked
    /// meanwhile: a write that lands after (or races) the revocation removes the owner's
    /// directory again and fails, so a revoked device's directory is never left behind.
    /// [`Revocations::revoke`] comes first on revocation, then the removal; this checks after
    /// writing. The writer stays counted until it is dropped, after this cleanup.
    pub fn store_for(
        &self,
        writer: &Writer,
        name: &str,
        bytes: &[u8],
        quota: u64,
    ) -> Result<PathBuf, AttachError> {
        let owner = writer.owner.as_str();
        if writer.gates.is_revoked(owner) {
            return Err(AttachError::Revoked);
        }
        let path = self.store_within(owner, name, bytes, quota);
        if writer.gates.is_revoked(owner) {
            self.remove_owner(owner)?;
            return Err(AttachError::Revoked);
        }
        path
    }

    /// Bytes stored for `owner`.
    pub fn usage(&self, owner: &str) -> Result<u64, AttachError> {
        let dir = self.owner_dir(owner)?;
        Ok(files(&dir)?.iter().map(|f| f.1).sum())
    }

    /// Deletes every attachment of `owner` (a revoked device). A missing directory is fine.
    pub fn remove_owner(&self, owner: &str) -> Result<(), AttachError> {
        let dir = self.owner_dir(owner)?;
        let Some(_lock) = self.lock(false)? else {
            return Ok(());
        };
        match std::fs::remove_dir_all(&dir) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }

    /// Every file of every mobile device (owners starting with [`MOBILE_OWNER_PREFIX`]), by
    /// device, newest first. Local owners, links and anything that is not a regular file are
    /// not listed. Reads the disk: not for a UI thread.
    pub fn mobile_files(&self) -> Result<Vec<MobileAttachment>, AttachError> {
        let Some(_lock) = self.lock(false)? else {
            return Ok(Vec::new());
        };
        let mut out = Vec::new();
        for entry in read_dir_or_none(&self.root)? {
            let entry = entry?;
            let Some(owner) = entry
                .file_name()
                .to_str()
                .filter(|n| is_mobile_owner(n))
                .map(str::to_owned)
            else {
                continue;
            };
            // A link is not a directory here: never followed out of the store.
            if !entry.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            let dir = entry.path();
            for file in read_dir_or_none(&dir)? {
                let Some(file) = file?.file_name().to_str().map(str::to_owned) else {
                    continue;
                };
                if let Some(a) = describe(&dir, &owner, file) {
                    out.push(a);
                }
            }
        }
        out.sort_by(|a, b| {
            a.owner
                .cmp(&b.owner)
                .then(b.modified.cmp(&a.modified))
                .then_with(|| a.name.cmp(&b.name))
                .then_with(|| a.file.cmp(&b.file))
        });
        Ok(out)
    }

    /// Deletes exactly the listed files of mobile devices. A file that is gone, is no longer
    /// the listed one (replaced, or stored again since: its content, size, time or identity
    /// differ), or is a link, is left alone. Nothing is deleted when an entry is not a mobile
    /// device's file at all ([`AttachError::BadOwner`]). The first failing deletion is
    /// returned after trying the rest. Reads the disk: not for a UI thread.
    pub fn delete_mobile(&self, files: &[MobileAttachment]) -> Result<(), AttachError> {
        for f in files {
            if !is_mobile_owner(&f.owner) {
                return Err(AttachError::BadOwner);
            }
            if f.file.is_empty() || f.file.contains(['/', '\\']) || f.file.starts_with('.') {
                return Err(AttachError::BadOwner);
            }
        }
        let Some(_lock) = self.lock(false)? else {
            return Ok(());
        };
        let mut first = None;
        for f in files {
            if let Err(e) = self.delete_one(f) {
                first.get_or_insert(e);
            }
        }
        first.map_or(Ok(()), Err)
    }

    fn delete_one(&self, f: &MobileAttachment) -> Result<(), AttachError> {
        let dir = self.root.join(&f.owner);
        if !std::fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir()) {
            return Ok(());
        }
        let path = dir.join(&f.file);
        // Opened without following a link; a missing or foreign entry is simply not ours.
        let Ok(file) = open_regular_file(&path) else {
            return Ok(());
        };
        let current = file.metadata()?;
        let same = current.len() == f.bytes
            && current.modified().ok() == Some(f.modified)
            && file_identity(&file).is_ok_and(|id| id == f.id);
        drop(file);
        if !same {
            return Ok(());
        }
        match std::fs::remove_file(&path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }
}

fn valid_owner(owner: &str) -> bool {
    !owner.is_empty()
        && owner.len() <= 64
        && owner
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn is_mobile_owner(owner: &str) -> bool {
    owner.starts_with(MOBILE_OWNER_PREFIX) && valid_owner(owner)
}

fn refuse_link(path: &Path) -> io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if deck_core::platform::is_link(&m) => {
            Err(io::Error::other("attachment path is a link"))
        }
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// The entries of `dir`; none when it is missing.
fn read_dir_or_none(dir: &Path) -> io::Result<impl Iterator<Item = io::Result<std::fs::DirEntry>>> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => Some(entries),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    Ok(entries.into_iter().flatten())
}

/// The regular file `file` of `owner` in `dir`; none for anything else, or when it vanished.
fn describe(dir: &Path, owner: &str, file: String) -> Option<MobileAttachment> {
    let handle = open_regular_file(&dir.join(&file)).ok()?;
    let meta = handle.metadata().ok()?;
    let id = file_identity(&handle).ok()?;
    let name = match file.split_at_checked(HASH_PREFIX) {
        Some((hash, rest))
            if !rest.is_empty()
                && hash.ends_with('-')
                && hash.as_bytes()[..HASH_PREFIX - 1]
                    .iter()
                    .all(u8::is_ascii_hexdigit) =>
        {
            rest.to_owned()
        }
        _ => file.clone(),
    };
    Some(MobileAttachment {
        owner: owner.to_owned(),
        name,
        bytes: meta.len(),
        modified: meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
        file,
        id,
    })
}

/// `5120.00 MiB`, `0.00 MiB`.
fn format_mib(bytes: u64) -> String {
    format!("{:.2} MiB", bytes as f64 / (1024.0 * 1024.0))
}

/// `(path, size, modified)` of the regular files directly in `dir` (none when it is missing).
fn files(dir: &Path) -> io::Result<Vec<(PathBuf, u64, SystemTime)>> {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut out = Vec::new();
    for e in entries {
        let e = e?;
        let m = e.metadata()?;
        if m.is_file() {
            out.push((
                e.path(),
                m.len(),
                m.modified().unwrap_or(SystemTime::UNIX_EPOCH),
            ));
        }
    }
    Ok(out)
}

/// Evicts the oldest files older than [`EVICT_AFTER`] until `incoming` more bytes fit below
/// `quota`; refuses (evicting nothing) when even that is not enough.
fn make_room(dir: &Path, incoming: u64, now: SystemTime, quota: u64) -> Result<(), AttachError> {
    let mut all = files(dir)?;
    let mut total: u64 = all.iter().map(|f| f.1).sum();
    if total + incoming <= quota {
        return Ok(());
    }
    all.retain(|f| now.duration_since(f.2).is_ok_and(|age| age >= EVICT_AFTER));
    let freeable: u64 = all.iter().map(|f| f.1).sum();
    if total - freeable + incoming > quota {
        return Err(AttachError::OverQuota {
            quota,
            available: quota.saturating_sub(total - freeable),
            needed: incoming,
        });
    }
    all.sort_unstable_by_key(|f| f.2);
    for (path, size, _) in all {
        if total + incoming <= quota {
            break;
        }
        std::fs::remove_file(path)?;
        total -= size;
    }
    Ok(())
}

/// A file name safe on every platform: the last path component, letters, digits, `.`, `-`, `_`
/// kept, anything else `_`, no leading dot, at most [`NAME_MAX`] bytes, never empty.
pub fn sanitize_name(name: &str) -> String {
    let leaf = name.rsplit(['/', '\\']).next().unwrap_or("");
    let mut out = String::with_capacity(leaf.len().min(NAME_MAX));
    for c in leaf.chars() {
        let c = if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
            c
        } else {
            '_'
        };
        if out.len() + c.len_utf8() > NAME_MAX {
            break;
        }
        out.push(c);
    }
    let trimmed = out.trim_start_matches('.');
    if trimmed.is_empty() {
        "file".to_owned()
    } else {
        trimmed.to_owned()
    }
}
