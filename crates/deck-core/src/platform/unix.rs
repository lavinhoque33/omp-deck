//! Unix side of [`super`].

use std::collections::{HashMap, HashSet};
use std::ffi::{CStr, OsStr};
use std::fs::{self, DirBuilder, File, Metadata, OpenOptions, Permissions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::{FileId, ShellJob};

pub fn root_dir() -> PathBuf {
    PathBuf::from("/")
}

pub fn hostname_os() -> Option<String> {
    let mut buf = [0u8; 256];
    // SAFETY: `buf` is valid for `buf.len()` bytes; gethostname writes at most that many.
    let rc = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) };
    if rc != 0 {
        return None;
    }
    // POSIX does not promise NUL termination on truncation.
    *buf.last_mut()? = 0;
    CStr::from_bytes_until_nul(&buf)
        .ok()
        .map(|c| c.to_string_lossy().into_owned())
}

/// The effective uid.
pub fn effective_uid() -> Option<u32> {
    // SAFETY: geteuid has no arguments and cannot fail.
    Some(unsafe { libc::geteuid() })
}

/// Start time of `pid` in clock ticks since boot (`/proc/<pid>/stat` field 22, USER_HZ = 100);
/// `None` when the process is gone or the OS has no procfs. The fields after the `)` that closes
/// the (arbitrary) comm start at field 3.
pub fn process_start_ticks(pid: u32) -> Option<u64> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rest = &stat[stat.rfind(')')? + 1..];
    rest.split_ascii_whitespace().nth(19)?.parse().ok()
}

pub fn process_start_os(pid: u32) -> Option<SystemTime> {
    const USER_HZ: u64 = 100;
    let ticks = process_start_ticks(pid)?;
    let btime: u64 = fs::read_to_string("/proc/stat")
        .ok()?
        .lines()
        .find_map(|l| l.strip_prefix("btime "))?
        .trim()
        .parse()
        .ok()?;
    Some(UNIX_EPOCH + Duration::from_millis(btime * 1000 + ticks * 1000 / USER_HZ))
}

/// For each pid of `roots`: the files held open by that process and all its descendants
/// (`/proc` on Linux; empty elsewhere). Vanished or unreadable processes are skipped.
pub fn tree_open_files(roots: &[u32]) -> Vec<Vec<PathBuf>> {
    if !cfg!(target_os = "linux") {
        return roots.iter().map(|_| Vec::new()).collect();
    }
    let children = proc_children();
    roots
        .iter()
        .map(|&root| {
            let mut files = Vec::new();
            let mut stack = vec![root];
            let mut visited = HashSet::new();
            while let Some(pid) = stack.pop() {
                if !visited.insert(pid) {
                    continue;
                }
                if let Some(kids) = children.get(&pid) {
                    stack.extend(kids);
                }
                files.extend(open_files(pid));
            }
            files
        })
        .collect()
}

/// ppid → children of every process (`/proc/*/stat`, Linux; empty elsewhere).
pub fn process_children() -> HashMap<u32, Vec<u32>> {
    proc_children()
}

/// The job-control facts of a process (`/proc/<pid>/stat`).
struct JobStat {
    /// Its process group.
    group: i32,
    session: i32,
    /// The process group in the foreground of its terminal.
    foreground: i32,
}

fn job_stat(pid: u32) -> Option<JobStat> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // Fields after the `)` closing the (arbitrary) comm: state ppid pgrp session tty tpgid.
    let mut fields = stat[stat.rfind(')')? + 1..].split_ascii_whitespace();
    if fields.next()? == "Z" {
        return None;
    }
    let mut number = |skip: usize| fields.nth(skip)?.parse().ok();
    Some(JobStat {
        group: number(1)?,
        session: number(0)?,
        foreground: number(1)?,
    })
}

/// The command line of `pid`, its program without the folder; the process name when the kernel
/// shows none.
fn command_line(pid: u32) -> Option<String> {
    /// Enough for any label; a command line may be megabytes.
    const MAX: usize = 300;
    let raw = fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    let raw = &raw[..raw.len().min(4 * MAX)];
    let mut args = raw.split(|b| *b == 0).filter(|a| !a.is_empty());
    let Some(program) = args.next() else {
        let comm = fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
        return Some(comm.trim().to_owned()).filter(|c| !c.is_empty());
    };
    let program = String::from_utf8_lossy(program);
    // A process that writes its own title has it whole in the first argument.
    let mut line = match program.rsplit_once('/') {
        Some((_, name)) if !program.contains(' ') && !name.is_empty() => name.to_owned(),
        _ => program.trim().to_owned(),
    };
    for arg in args {
        line.push(' ');
        line.push_str(&String::from_utf8_lossy(arg));
    }
    let line: String = line
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(MAX)
        .collect();
    Some(line)
}

pub fn shell_jobs(shells: &[u32]) -> Vec<Option<ShellJob>> {
    if !cfg!(target_os = "linux") {
        return shells.iter().map(|_| None).collect();
    }
    let mut table = None;
    shells
        .iter()
        .map(|&shell| {
            let own = job_stat(shell)?;
            let busy = own.foreground > 0 && own.foreground != own.group;
            // The leader of a pipeline may be gone while the rest of it runs.
            if busy && let Some(command) = u32::try_from(own.foreground).ok().and_then(command_line)
            {
                return Some(ShellJob {
                    command,
                    background: false,
                });
            }
            let children = table.get_or_insert_with(proc_children).get(&shell);
            let job = children.into_iter().flatten().find_map(|&child| {
                let stat = job_stat(child)?;
                let wanted = if busy {
                    stat.group == own.foreground
                } else {
                    stat.session == own.session && stat.group != own.group
                };
                Some(ShellJob {
                    command: wanted.then(|| command_line(child))??,
                    background: !busy,
                })
            });
            job.or_else(|| {
                busy.then(|| ShellJob {
                    command: "a command".to_owned(),
                    background: false,
                })
            })
        })
        .collect()
}

pub fn process_cwd(pid: u32) -> Option<PathBuf> {
    fs::read_link(format!("/proc/{pid}/cwd")).ok()
}

pub fn user_shell() -> PathBuf {
    std::env::var_os("SHELL")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute() && super::is_executable(p))
        .or_else(|| super::find_on_path("bash"))
        .unwrap_or_else(|| PathBuf::from("/bin/sh"))
}

pub(super) fn physical_memory() -> Option<(u64, u64)> {
    let info = fs::read_to_string("/proc/meminfo").ok()?;
    let kb = |key: &str| {
        info.lines()
            .find_map(|line| line.strip_prefix(key))?
            .split_ascii_whitespace()
            .next()?
            .parse()
            .ok()
    };
    Some((kb("MemAvailable:")?, kb("MemTotal:")?))
}

/// Bytes charged to `pid`: `Pss` from `/proc/<pid>/smaps_rollup`, else `VmRSS` from
/// `/proc/<pid>/status` (smaps_rollup is unreadable for other users' processes). `None` when the
/// process is gone or has neither (kernel threads, no procfs).
pub fn process_memory(pid: u32) -> Option<u64> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let kb_field = |path: String, key: &str| -> Option<u64> {
        let text = fs::read_to_string(path).ok()?;
        let line = text.lines().find_map(|l| l.strip_prefix(key))?;
        line.trim().strip_suffix("kB")?.trim().parse::<u64>().ok()
    };
    kb_field(format!("/proc/{pid}/smaps_rollup"), "Pss:")
        .or_else(|| kb_field(format!("/proc/{pid}/status"), "VmRSS:"))
        .map(|kb| kb.saturating_mul(1024))
}

/// ppid → children, from `/proc/*/stat`.
fn proc_children() -> HashMap<u32, Vec<u32>> {
    let mut map: HashMap<u32, Vec<u32>> = HashMap::new();
    let Ok(rd) = fs::read_dir("/proc") else {
        return map;
    };
    for e in rd.flatten() {
        let Some(pid) = e.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else {
            continue;
        };
        let Ok(stat) = fs::read_to_string(format!("/proc/{pid}/stat")) else {
            continue;
        };
        // "pid (comm) S ppid ..." — comm may contain spaces/parens, so split after the last ')'.
        let ppid = stat
            .rfind(')')
            .and_then(|i| stat[i + 1..].split_whitespace().nth(1))
            .and_then(|s| s.parse::<u32>().ok());
        if let Some(ppid) = ppid {
            map.entry(ppid).or_default().push(pid);
        }
    }
    map
}

fn open_files(pid: u32) -> Vec<PathBuf> {
    let Ok(rd) = fs::read_dir(format!("/proc/{pid}/fd")) else {
        return Vec::new(); // gone or permission denied
    };
    rd.flatten()
        .filter_map(|e| fs::read_link(e.path()).ok())
        .collect()
}

pub fn no_window(cmd: &mut Command) -> &mut Command {
    cmd
}

pub fn path_extensions() -> Vec<String> {
    Vec::new()
}

pub fn executable(_path: &Path, meta: &Metadata) -> bool {
    meta.permissions().mode() & 0o111 != 0
}

/// Creates `path` (and its parents) as 0700. An existing dir of the current user that is looser
/// is tightened to 0700; one owned by someone else is refused.
pub fn secret_dir_all(path: &Path) -> io::Result<()> {
    private_dir_builder(true).create(path)?;
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_dir() {
        return Err(io::Error::other(format!(
            "{} is not a folder",
            path.display()
        )));
    }
    // SAFETY: getuid has no preconditions and cannot fail.
    let uid = unsafe { libc::getuid() };
    if meta.uid() != uid {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{} belongs to another user", path.display()),
        ));
    }
    if meta.permissions().mode() & 0o777 != 0o700 {
        fs::set_permissions(path, Permissions::from_mode(0o700))?;
    }
    Ok(())
}

pub fn private_dir_builder(recursive: bool) -> DirBuilder {
    let mut b = DirBuilder::new();
    b.recursive(recursive).mode(0o700);
    b
}

pub fn private_file_options(o: &mut OpenOptions) {
    o.mode(0o600);
}

pub fn file_mode(_path: &Path, meta: &Metadata) -> u32 {
    meta.permissions().mode() & 0o777
}

pub fn set_file_mode(path: &Path, mode: u32) -> io::Result<()> {
    fs::set_permissions(path, Permissions::from_mode(mode))
}

pub fn file_identity(file: &File) -> io::Result<FileId> {
    let m = file.metadata()?;
    Ok(FileId(m.dev(), m.ino()))
}

/// Opens a regular file for reading without following a symlink and without ever blocking on a
/// FIFO: lstat says regular, `O_NONBLOCK` keeps a swapped-in FIFO from hanging the open, and the
/// opened descriptor must be the lstat'd file.
pub fn open_regular_file(path: &Path) -> io::Result<File> {
    let lmd = fs::symlink_metadata(path)?;
    if !lmd.file_type().is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a regular file",
        ));
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)?;
    let md = file.metadata()?;
    if (md.dev(), md.ino()) != (lmd.dev(), lmd.ino()) || !md.file_type().is_file() {
        return Err(io::Error::other("file changed while opening"));
    }
    Ok(file)
}

#[cfg(target_os = "linux")]
pub(super) fn open_project_image(
    root: &Path,
    relative: &str,
    max: u64,
) -> io::Result<Option<File>> {
    use std::ffi::CString;
    use std::os::fd::{AsRawFd, FromRawFd, RawFd};

    fn open_path_at(dir: RawFd, path: &CStr, flags: i32, resolve: u64) -> io::Result<Option<File>> {
        // SAFETY: the UAPI open_how is plain data; zeros specify no flags, mode or restrictions.
        let mut how: libc::open_how = unsafe { std::mem::zeroed() };
        how.flags = (flags | libc::O_CLOEXEC | libc::O_PATH) as u64;
        how.resolve = resolve | libc::RESOLVE_NO_SYMLINKS;
        // SAFETY: path is NUL-terminated; how points at a live struct of the specified size.
        let fd = unsafe {
            libc::syscall(
                libc::SYS_openat2,
                dir,
                path.as_ptr(),
                &raw const how,
                size_of_val(&how),
            )
        };
        if fd < 0 {
            let error = io::Error::last_os_error();
            return match error.raw_os_error() {
                Some(
                    libc::ENOENT
                    | libc::ENOTDIR
                    | libc::ELOOP
                    | libc::EXDEV
                    | libc::EAGAIN
                    | libc::ENAMETOOLONG,
                ) => Ok(None),
                _ => Err(error),
            };
        }
        // SAFETY: the syscall returned a new, owned descriptor.
        Ok(Some(unsafe { File::from_raw_fd(fd as RawFd) }))
    }

    let root = CString::new(root.as_os_str().as_encoded_bytes())?;
    let Some(root) = open_path_at(libc::AT_FDCWD, &root, libc::O_DIRECTORY, 0)? else {
        return Ok(None);
    };
    let name = if relative.contains('\\') {
        CString::new(relative.replace('\\', "/"))?
    } else {
        CString::new(relative)?
    };
    // One scoped kernel lookup rejects symlinks, bind mounts and escapes even during renames.
    let Some(candidate) = open_path_at(
        root.as_raw_fd(),
        &name,
        0,
        libc::RESOLVE_BENEATH | libc::RESOLVE_NO_XDEV,
    )?
    else {
        return Ok(None);
    };
    let meta = candidate.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 || meta.len() > max {
        return Ok(None);
    }

    // O_PATH never opens a device or FIFO for I/O. Reopen this held, verified inode for reading
    // via the kernel's descriptor link, not via the project path (which could now name anything).
    File::open(format!("/proc/self/fd/{}", candidate.as_raw_fd())).map(Some)
}

#[cfg(not(target_os = "linux"))]
pub(super) fn open_project_image(
    _root: &Path,
    _relative: &str,
    _max: u64,
) -> io::Result<Option<File>> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "secure project image opens are unavailable on this platform",
    ))
}

/// Process-group handle: the child leads its own group, so its pid is the group id.
pub struct Tree {
    pgid: i32,
}

/// Starts `cmd` as the leader of its own process group, which [`Tree::kill`] signals as a whole.
pub fn spawn(cmd: &mut Command) -> io::Result<(Child, Tree)> {
    cmd.process_group(0);
    let child = cmd.spawn()?;
    let pgid = i32::try_from(child.id()).unwrap_or(0);
    Ok((child, Tree { pgid }))
}

impl Tree {
    pub fn kill(&self) {
        if self.pgid > 0 {
            // SAFETY: plain syscall with integer arguments; no memory is accessed.
            unsafe {
                libc::kill(-self.pgid, libc::SIGKILL);
            }
        }
    }
}

/// `xdg-open <target>`, reaped; a non-zero exit (no handler, handler failed) is an error.
pub fn open_path_os(target: &OsStr) -> io::Result<()> {
    let status = Command::new("xdg-open")
        .arg(target)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?
        .wait()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!("exited with {status}")))
    }
}

/// xdg-open has no "select this file": the containing directory is opened.
pub fn reveal_os(file: &Path) -> io::Result<()> {
    open_path_os(
        file.parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(file)
            .as_os_str(),
    )
}

/// What keeps a [`super::NamedLock`] held: the bound abstract socket.
#[cfg(target_os = "linux")]
pub type Held = std::os::unix::net::UnixDatagram;
/// What keeps a [`super::NamedLock`] held: the file whose open description owns the `flock`.
#[cfg(not(target_os = "linux"))]
pub type Held = File;

#[cfg(target_os = "linux")]
pub fn try_named_lock(name: &str, _path: &Path) -> io::Result<Option<Held>> {
    use std::os::linux::net::SocketAddrExt;
    use std::os::unix::net::{SocketAddr, UnixDatagram};
    let address = SocketAddr::from_abstract_name(name.as_bytes())?;
    match UnixDatagram::bind_addr(&address) {
        Ok(socket) => Ok(Some(socket)),
        Err(e) if e.kind() == io::ErrorKind::AddrInUse => Ok(None),
        Err(e) => Err(e),
    }
}

#[cfg(not(target_os = "linux"))]
pub fn try_named_lock(_name: &str, path: &Path) -> io::Result<Option<Held>> {
    use std::os::fd::AsRawFd;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(path)?;
    // SAFETY: `file` owns a live descriptor for the duration of the call; a non-blocking
    // `flock` only changes the advisory lock attached to that open file description.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
        return Ok(Some(file));
    }
    let e = io::Error::last_os_error();
    if e.kind() == io::ErrorKind::WouldBlock {
        Ok(None)
    } else {
        Err(e)
    }
}
