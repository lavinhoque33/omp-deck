//! One home for OS differences: everything that needs `std::os::unix`, `/proc`, Win32 or a
//! per-OS convention lives here (or in the `cfg` branches of [`crate::ctl`]). The rest of the
//! crate calls these functions and never names an OS.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Read, Write};
use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, SystemTime};

pub mod gateway;

#[cfg(unix)]
#[path = "unix.rs"]
mod imp;
#[cfg(windows)]
pub(crate) use imp::set_user_registry;
#[cfg(windows)]
#[path = "windows.rs"]
mod imp;
#[cfg(target_os = "linux")]
mod jobs;

#[cfg(windows)]
pub use imp::user_tag;
#[cfg(unix)]
pub use imp::{effective_uid, process_start_ticks};
pub use imp::{
    file_identity, file_mode, file_stamp, open_regular_file, root_dir, set_file_mode,
    tree_open_files,
};

// ---- process trees: memory ----------------------------------------------------------------------

/// System-wide available physical RAM, not free pages: reclaimable caches count as available.
/// Enter at 10% and recover at 15% so short fluctuations don't keep rewriting the overlay.
pub fn memory_pressure(was_low: bool) -> bool {
    imp::physical_memory().is_some_and(|(available, total)| low_memory(available, total, was_low))
}

fn low_memory(available: u64, total: u64, was_low: bool) -> bool {
    if total == 0 {
        return false;
    }
    let scaled = u128::from(available) * 100;
    let total = u128::from(total);
    scaled <= total * 10 || (was_low && scaled < total * 15)
}

/// Memory of the single process `pid` (no descendants), measured as in [`TreeMemory`]; `None`
/// when it is gone or the OS cannot tell.
pub fn process_memory(pid: u32) -> Option<TreeMemory> {
    Some(TreeMemory {
        bytes: imp::process_memory(pid)?,
        processes: 1,
    })
}

/// Memory of one process tree (root + every descendant).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TreeMemory {
    /// Linux: summed proportional set size (shared pages split between their users, so a tree is
    /// not charged for pages it only shares), `VmRSS` where `smaps_rollup` is unreadable.
    /// Windows: summed private bytes.
    pub bytes: u64,
    /// Live processes counted, root included.
    pub processes: u32,
}

/// Memory of each root's whole process tree, in `roots` order. One pass over the process table
/// serves every root. A root that is gone (or whose memory cannot be read at all) → `None`;
/// descendants that vanish or cannot be read are skipped. Always `None` where the OS offers no
/// process table (macOS, BSDs). Blocking: call off the UI thread.
pub fn tree_memory(roots: &[u32]) -> Vec<Option<TreeMemory>> {
    if roots.is_empty() {
        return Vec::new();
    }
    aggregate_tree(roots, &imp::process_children(), imp::process_memory)
}

/// [`tree_memory`] over an injected process table (`children`: pid → child pids) and per-process
/// memory reader. Each pid is counted once per root, so cycles and shared subtrees terminate.
fn aggregate_tree(
    roots: &[u32],
    children: &HashMap<u32, Vec<u32>>,
    memory: impl Fn(u32) -> Option<u64>,
) -> Vec<Option<TreeMemory>> {
    roots
        .iter()
        .map(|&root| {
            let mut total = TreeMemory {
                bytes: memory(root)?,
                processes: 1,
            };
            let mut seen = HashSet::from([root]);
            let mut stack: Vec<u32> = children.get(&root).cloned().unwrap_or_default();
            while let Some(pid) = stack.pop() {
                if !seen.insert(pid) {
                    continue;
                }
                if let Some(kids) = children.get(&pid) {
                    stack.extend(kids);
                }
                if let Some(bytes) = memory(pid) {
                    total.bytes = total.bytes.saturating_add(bytes);
                    total.processes += 1;
                }
            }
            Some(total)
        })
        .collect()
}

// ---- process / machine -------------------------------------------------------------------------

/// This machine's hostname; `None` when the OS reports none.
pub fn hostname() -> Option<String> {
    imp::hostname_os()
        .map(|h| h.trim().to_owned())
        .filter(|h| !h.is_empty())
}

/// Wall-clock start of process `pid`; `None` when it is gone or the OS cannot tell (macOS, BSDs).
pub fn process_start(pid: u32) -> Option<SystemTime> {
    imp::process_start_os(pid)
}

/// What an interactive shell is running.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellJob {
    /// The command as a person would name it: its line on Linux (`cargo run --release`), the
    /// program's name on Windows.
    pub command: String,
    /// Started with `&` or suspended, while the shell itself is at its prompt (Linux only).
    pub background: bool,
}

/// A running shell to look into.
#[derive(Clone, Copy, Debug)]
pub struct ShellProcess<'a> {
    pub pid: u32,
    /// What it was started as. The process may be another program by now (`exec`).
    pub program: &'a Path,
}

/// What each of `shells` is running, in that order; `None` = nothing but itself. One pass over
/// the process table. Blocking: call off the UI thread.
pub fn shell_jobs(shells: &[ShellProcess<'_>]) -> Vec<Option<ShellJob>> {
    if shells.is_empty() {
        return Vec::new();
    }
    imp::shell_jobs(shells)
}

/// A command `shell` runs in a folder `inside` says yes to, wherever the shell itself is. Always
/// `None` where the OS does not tell another process's folder (Windows). Blocking.
pub fn shell_command_in(
    shell: &ShellProcess<'_>,
    inside: &mut dyn FnMut(&Path) -> bool,
) -> Option<String> {
    imp::shell_command_in(shell, inside)
}

/// Ends a shell through `end` and then what it ran. Not every shell passes a hang-up on to its
/// jobs (`dash`, the `/bin/sh` of Debian, does not), and a command may ignore one. Blocking.
pub fn end_with_jobs<E>(shell: u32, end: impl FnOnce() -> Result<(), E>) -> Result<(), E> {
    imp::end_with_jobs(shell, end)
}

/// The folder process `pid` is in; `None` when it is gone or the OS does not tell (Windows).
pub fn process_cwd(pid: u32) -> Option<PathBuf> {
    imp::process_cwd(pid)
}

/// The user's interactive shell. Unix: `$SHELL`, else `bash`, else `/bin/sh`. Windows:
/// PowerShell 7, else Windows PowerShell, else `%COMSPEC%`.
pub fn user_shell() -> PathBuf {
    imp::user_shell()
}

/// Home directory, else the filesystem root: the cwd of last resort.
pub fn home_or_root() -> PathBuf {
    dirs::home_dir().unwrap_or_else(root_dir)
}

/// Windows: `\\?\C:\x` → `C:\x` and `\\?\UNC\server\share\x` → `\\server\share\x`, the forms
/// omp records as session cwds (`process.cwd()` never carries the verbatim prefix).
/// `fs::canonicalize` returns the verbatim form; a path kept in it never equals a session cwd
/// and shows up malformed. Other verbatim kinds (`\\?\Volume{…}`) and every other platform's
/// paths are returned unchanged.
pub fn strip_verbatim(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    if let Some(s) = path.to_str() {
        if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{rest}"));
        }
        if let Some(rest) = s.strip_prefix(r"\\?\")
            && rest
                .as_bytes()
                .get(..2)
                .is_some_and(|d| d[0].is_ascii_alphabetic() && d[1] == b':')
        {
            return PathBuf::from(rest);
        }
    }
    path
}

/// Keeps a console child from flashing a window when the GUI is a Windows-subsystem process.
/// No-op elsewhere. [`KillableCommand`] applies it itself.
pub fn no_window(cmd: &mut Command) -> &mut Command {
    imp::no_window(cmd)
}

// ---- finding programs --------------------------------------------------------------------------

/// Executable extensions Windows resolves bare program names with (`PATHEXT`, lowercase, with the
/// leading dot; the system default when unset). Empty on Unix.
pub fn path_extensions() -> Vec<String> {
    imp::path_extensions()
}

/// True for a regular file the OS would run: any execute bit (Unix) or a `PATHEXT` extension
/// (Windows).
pub fn is_executable(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|m| m.is_file() && imp::executable(path, &m))
}

/// First hit of `name` in `dirs`: on Windows `name` itself when it already carries one of `exts`,
/// else `name` + each of `exts` in order; on Unix (`exts` empty) `name` itself. `accept` decides
/// whether a candidate counts.
pub fn find_in(
    dirs: impl IntoIterator<Item = PathBuf>,
    name: &str,
    exts: &[String],
    accept: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    let has_ext = Path::new(name)
        .extension()
        .and_then(OsStr::to_str)
        .is_some_and(|e| exts.iter().any(|x| x[1..].eq_ignore_ascii_case(e)));
    let candidates: Vec<String> = if exts.is_empty() || has_ext {
        vec![name.to_owned()]
    } else {
        exts.iter().map(|x| format!("{name}{x}")).collect()
    };
    dirs.into_iter()
        .flat_map(|d| candidates.iter().map(move |c| d.join(c)))
        .find(|p| accept(p))
}

/// The first executable `name` on `PATH` (with `PATHEXT` on Windows).
pub fn find_on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    find_in(
        std::env::split_paths(&path),
        name,
        &path_extensions(),
        is_executable,
    )
}

// ---- private files and modes -------------------------------------------------------------------

/// Creates one directory readable by this user only (mode 0700; Windows: inherits the ACL of its
/// parent, which lives under the user profile).
pub fn create_private_dir(path: &Path) -> io::Result<()> {
    imp::private_dir_builder(false).create(path)
}

/// [`create_private_dir`] with every missing ancestor.
pub fn create_private_dir_all(path: &Path) -> io::Result<()> {
    imp::private_dir_builder(true).create(path)
}

/// Creates a directory for secrets (keys, room secrets, device tokens) with every missing
/// ancestor. Unix: mode 0700 like [`create_private_dir_all`]. Windows: a protected access list
/// granting full control to the current user and SYSTEM only, inherited by the files created
/// inside and re-applied when the directory already exists; nothing is inherited from the parent.
pub fn create_secret_dir_all(path: &Path) -> io::Result<()> {
    imp::secret_dir_all(path)
}

/// Creates a new file (it must not exist) for writing, mode 0600 (Windows: parent ACL).
pub fn open_private_file(path: &Path) -> io::Result<File> {
    let mut o = OpenOptions::new();
    o.write(true).create_new(true);
    imp::private_file_options(&mut o);
    o.open(path)
}

/// Writes `bytes` to `path` atomically (a sibling `.tmp` renamed into place), creating parent
/// directories and the file private.
pub fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        fs::create_dir_all(dir)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    let write = || -> io::Result<()> {
        let _ = fs::remove_file(&tmp);
        let mut f = open_private_file(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        fs::rename(&tmp, path)
    };
    write().inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })
}

/// Identity of a file independent of its name: equal ids = same file (Unix device + inode;
/// Windows volume serial + file index).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FileId(u64, u64);

/// What no write to a file leaves as it is: equal stamps = the same file with the same contents,
/// whatever its modification time was set to. The system alone sets `changed`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileStamp {
    id: FileId,
    len: u64,
    changed: SystemTime,
}

impl FileStamp {
    /// Whether the file was last changed more than `age` before `now`. A later write could still
    /// get the same time otherwise.
    pub fn settled(&self, now: SystemTime, age: Duration) -> bool {
        now.duration_since(self.changed).is_ok_and(|a| a > age)
    }
}

/// A symlink or junction at `meta` (from `symlink_metadata`).
pub fn is_link(meta: &Metadata) -> bool {
    meta.file_type().is_symlink()
}

/// The MIME type implied by an allowed project image path. This does not access the filesystem
/// or check the image contents. Both separators and one leading `./` or `.\` are accepted.
pub fn project_image_mime(relative: &str) -> Option<&'static str> {
    project_image_path(relative).map(|(_, mime)| mime)
}

/// Turn a reply image destination into an allowed project path, without accessing the disk.
/// Decode before checking components, so encoded separators cannot bypass the path policy.
/// An absolute destination must have the session directory as a whole-component prefix.
pub fn project_image_relative<'a>(root: &Path, src: &'a str) -> Option<Cow<'a, str>> {
    let decoded = percent_encoding::percent_decode_str(src)
        .decode_utf8()
        .ok()?;
    let path = Path::new(decoded.as_ref());
    let relative = if path.is_absolute() {
        path.strip_prefix(root).ok()?.to_str()?
    } else {
        decoded.as_ref()
    };
    project_image_path(relative)?;
    let offset = decoded.strip_suffix(relative)?.len();
    Some(match decoded {
        Cow::Borrowed(value) => Cow::Borrowed(&value[offset..]),
        Cow::Owned(mut value) => {
            value.drain(..offset);
            Cow::Owned(value)
        }
    })
}

fn project_image_path(relative: &str) -> Option<(&str, &'static str)> {
    let relative = relative
        .strip_prefix("./")
        .or_else(|| relative.strip_prefix(".\\"))
        .unwrap_or(relative);
    let mut parts = relative.rsplit(['/', '\\']);
    let name = parts.next()?;
    let mime = image_extension_mime(name)?;
    if project_image_component(name) && parts.all(project_image_component) {
        Some((relative, mime))
    } else {
        None
    }
}

fn image_extension_mime(name: &str) -> Option<&'static str> {
    let (_, ext) = name.rsplit_once('.')?;
    [
        ("png", "image/png"),
        ("jpg", "image/jpeg"),
        ("jpeg", "image/jpeg"),
        ("gif", "image/gif"),
        ("webp", "image/webp"),
    ]
    .into_iter()
    .find_map(|(suffix, mime)| ext.eq_ignore_ascii_case(suffix).then_some(mime))
}

fn project_image_component(name: &str) -> bool {
    if name.is_empty()
        || name.starts_with('.')
        || name.ends_with(['.', ' '])
        || name
            .chars()
            .any(|c| c.is_control() || "<>:\"|?*".contains(c))
    {
        return false;
    }
    // Use the same path policy everywhere, including DOS devices that retain their meaning
    // even with an extension, and Windows' superscript-digit device aliases.
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ');
    !["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"]
        .iter()
        .any(|reserved| stem.eq_ignore_ascii_case(reserved))
        && !stem.split_at_checked(3).is_some_and(|(prefix, digit)| {
            (prefix.eq_ignore_ascii_case("COM") || prefix.eq_ignore_ascii_case("LPT"))
                && matches!(
                    digit,
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
        })
}

/// A local raster reference that requires a separate user gesture. No filesystem access:
/// preparing a warning must not probe a path supplied by an assistant. The display spelling
/// stays relative when the reply was relative, so the phone learns no new host paths.
pub fn outside_image_destination<'a>(root: &Path, src: &'a str) -> Option<(PathBuf, Cow<'a, str>)> {
    if !root.is_absolute() || src.len() > 4096 {
        return None;
    }
    let decoded = percent_encoding::percent_decode_str(src)
        .decode_utf8()
        .ok()?;
    let display = if decoded.contains('\\') {
        Cow::Owned(decoded.replace('\\', "/"))
    } else {
        decoded
    };
    if display.starts_with("//")
        || display.contains([
            '\u{202a}', '\u{202b}', '\u{202c}', '\u{202d}', '\u{202e}', '\u{2066}', '\u{2067}',
            '\u{2068}', '\u{2069}',
        ])
    {
        return None;
    }
    let source = Path::new(display.as_ref());
    let path = if source.is_absolute() {
        source.to_owned()
    } else {
        // Resolve leading parent steps only. Never simplify a/../b across a possible link.
        let mut base = root;
        let mut tail = display.as_ref();
        while let Some(rest) = tail.strip_prefix("./").or_else(|| tail.strip_prefix("../")) {
            if tail.starts_with("../") {
                base = base.parent()?;
            }
            tail = rest;
        }
        if base == root {
            return None;
        }
        project_image_path(tail)?;
        base.join(tail)
    };
    outside_image_parts(&path)?;
    (!path.starts_with(root)).then_some((path, display))
}

/// Desktop version of [`outside_image_destination`], with the full local path for the prompt.
pub fn outside_image_path(root: &Path, src: &str) -> Option<PathBuf> {
    outside_image_destination(root, src).map(|(path, _)| path)
}

fn outside_image_parts(path: &Path) -> Option<(&Path, &str)> {
    if !path.is_absolute() {
        return None;
    }
    let volume = path.ancestors().last()?;
    #[cfg(windows)]
    if !matches!(volume.components().next(), Some(std::path::Component::Prefix(p)) if matches!(p.kind(), std::path::Prefix::Disk(_)))
    {
        return None;
    }
    let relative = path.strip_prefix(volume).ok()?.to_str()?;
    project_image_path(relative)?;
    // Unix openat2 rejects links in the directory and the leaf independently. Open from
    // the parent to support projects and screenshots on separate mounted filesystems.
    #[cfg(unix)]
    {
        Some((path.parent()?, path.file_name()?.to_str()?))
    }
    #[cfg(windows)]
    Some((volume, relative))
}

/// Only after the user explicitly reveals this path. As for project images, the caller
/// checks the raster signature and performs the bounded read off the UI thread.
pub fn read_outside_image(path: &Path, max: u64) -> io::Result<Option<Vec<u8>>> {
    let Some((base, relative)) = outside_image_parts(path) else {
        return Ok(None);
    };
    #[cfg(windows)]
    if !imp::local_image_volume(base) {
        return Ok(None);
    }
    read_image_at(base, relative, max)
}

/// Reads an allowed raster image below the trusted project `root`, without following links in
/// `relative`. Missing or rejected images return `Ok(None)`; unexpected OS failures return an
/// error. The caller must verify the image signature. Blocking: call off the UI thread.
/// Linux requires `openat2` (kernel 5.6+) and procfs; Windows requires handle-relative opens.
pub fn read_project_image(root: &Path, relative: &str, max: u64) -> io::Result<Option<Vec<u8>>> {
    if !root.is_absolute() || root.parent().is_none() {
        return Ok(None);
    }
    let Some((relative, _)) = project_image_path(relative) else {
        return Ok(None);
    };
    read_image_at(root, relative, max)
}

fn read_image_at(root: &Path, relative: &str, max: u64) -> io::Result<Option<Vec<u8>>> {
    let Some(file) = imp::open_project_image(root, relative, max)? else {
        return Ok(None);
    };
    // The file may grow after its length check. Read no more than the limit plus one byte.
    let mut bytes = Vec::new();
    file.take(max.saturating_add(1)).read_to_end(&mut bytes)?;
    Ok((bytes.len() as u64 <= max).then_some(bytes))
}

/// Bytes of `path` as the OS stores it (Unix raw bytes; Windows WTF-8): stable, for hashing and
/// percent-encoding. Never shown to users.
pub fn path_bytes(path: &Path) -> &[u8] {
    path.as_os_str().as_encoded_bytes()
}

// ---- named cross-process locks -----------------------------------------------------------------

/// A held cross-process lock; released when dropped (or when the process exits).
#[derive(Debug)]
pub struct NamedLock(#[allow(dead_code)] imp::Held);

/// Tries once, without blocking, to take the lock called `name` the way omp's file locks do:
/// Linux binds an abstract Unix datagram socket called `name`, Windows creates the mutex
/// `Global\<name>`, other Unix systems `flock` the file at `path` (created 0600, with its
/// parent folders). `Ok(None)` = someone else holds it.
pub fn try_named_lock(name: &str, path: &Path) -> io::Result<Option<NamedLock>> {
    Ok(imp::try_named_lock(name, path)?.map(NamedLock))
}

// ---- killable process trees --------------------------------------------------------------------

/// A [`Command`] whose whole process tree can be killed: it leads its own process group (Unix) or
/// runs in a job object (Windows).
pub struct KillableCommand {
    cmd: Command,
}

impl KillableCommand {
    pub fn new(cmd: Command) -> KillableCommand {
        KillableCommand { cmd }
    }

    /// Spawns the command. Windows: the child starts suspended, joins its kill-on-close job and
    /// only then runs (the spawn fails if it cannot join), so no descendant escapes the job; the
    /// command's creation flags are replaced. Unix: the child leads a new process group.
    pub fn spawn(mut self) -> io::Result<KillableChild> {
        let (child, tree) = imp::spawn(&mut self.cmd)?;
        Ok(KillableChild { child, tree })
    }
}

impl Deref for KillableCommand {
    type Target = Command;
    fn deref(&self) -> &Command {
        &self.cmd
    }
}

impl DerefMut for KillableCommand {
    fn deref_mut(&mut self) -> &mut Command {
        &mut self.cmd
    }
}

/// [`KillableCommand::new`] + [`spawn`](KillableCommand::spawn).
pub fn spawn_killable(cmd: Command) -> io::Result<KillableChild> {
    KillableCommand::new(cmd).spawn()
}

/// A running child plus its process tree. Dropping kills the tree and reaps the child on every
/// exit path, so no descendant outlives the owner or keeps an output pipe open.
pub struct KillableChild {
    child: Child,
    tree: imp::Tree,
}

impl KillableChild {
    /// Kills every process of the tree (the child and its descendants); the child is not reaped.
    pub fn kill_tree(&self) {
        self.tree.kill();
    }
}

impl Deref for KillableChild {
    type Target = Child;
    fn deref(&self) -> &Child {
        &self.child
    }
}

impl DerefMut for KillableChild {
    fn deref_mut(&mut self) -> &mut Child {
        &mut self.child
    }
}

impl Drop for KillableChild {
    fn drop(&mut self) {
        self.tree.kill();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

// ---- opening things for the user ----------------------------------------------------------------

/// Opens `target` (a path or an `http(s)`/`mailto` URL) with the desktop's default handler
/// (`xdg-open`, `ShellExecuteW`). Blocks until the opener returned: call off the UI thread.
pub fn open_path(target: &OsStr) -> io::Result<()> {
    imp::open_path_os(target)
}

/// Shows `file` in the desktop file manager, selected where the manager supports it (Windows
/// `explorer /select,`), else its parent directory is opened. Blocks like [`open_path`].
pub fn reveal(file: &Path) -> io::Result<()> {
    imp::reveal_os(file)
}

#[cfg(test)]
mod tests;
