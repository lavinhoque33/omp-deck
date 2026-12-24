//! Windows side of [`super`].

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::fs::{self, DirBuilder, File, Metadata, OpenOptions};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::ptr;
use std::sync::LazyLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};
use windows_sys::Win32::Foundation::{FILETIME, HANDLE, INVALID_HANDLE_VALUE, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    SE_FILE_OBJECT, SetNamedSecurityInfoW,
};
use windows_sys::Win32::Security::{
    ACL, DACL_SECURITY_INFORMATION, GetLengthSid, GetSecurityDescriptorDacl, GetTokenInformation,
    PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, TOKEN_QUERY, TOKEN_USER,
    TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_BASIC_INFO, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_READ_ATTRIBUTES, FileBasicInfo, GetFileInformationByHandle, GetFileInformationByHandleEx,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
    TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject,
};
use windows_sys::Win32::System::ProcessStatus::{
    GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
};
use windows_sys::Win32::System::SystemInformation::{ComputerNameDnsHostname, GetComputerNameExW};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetProcessTimes, OpenProcess, OpenProcessToken, OpenThread,
    PROCESS_QUERY_LIMITED_INFORMATION, ResumeThread, THREAD_SUSPEND_RESUME,
};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::core::PWSTR;

use super::{FileId, FileStamp, ShellJob, ShellProcess};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// `SW_SHOWNORMAL`.
const SHOW_NORMAL: i32 = 1;
/// 100 ns ticks between 1601-01-01 (FILETIME epoch) and 1970-01-01.
const FILETIME_UNIX_EPOCH: u64 = 116_444_736_000_000_000;

pub(super) fn physical_memory() -> Option<(u64, u64)> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut status = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: status is writable and its size field is initialized as required.
    (unsafe { GlobalMemoryStatusEx(&mut status) } != 0)
        .then_some((status.ullAvailPhys, status.ullTotalPhys))
}

pub fn root_dir() -> PathBuf {
    let drive = std::env::var_os("SystemDrive")
        .filter(|d| !d.is_empty())
        .unwrap_or_else(|| OsString::from("C:"));
    let mut root = PathBuf::from(drive);
    root.push(r"\");
    root
}

pub fn hostname_os() -> Option<String> {
    let mut len = 0u32;
    // SAFETY: a null buffer with `len` = 0 only asks for the required size (incl. the NUL).
    unsafe { GetComputerNameExW(ComputerNameDnsHostname, ptr::null_mut(), &mut len) };
    if len == 0 {
        return None;
    }
    let mut buf = vec![0u16; len as usize];
    // SAFETY: `buf` holds `len` UTF-16 units; the call writes at most that many.
    let ok = unsafe { GetComputerNameExW(ComputerNameDnsHostname, buf.as_mut_ptr(), &mut len) };
    // On success `len` is the length without the NUL.
    (ok != 0).then(|| String::from_utf16_lossy(&buf[..(len as usize).min(buf.len())]))
}

pub fn process_start_os(pid: u32) -> Option<SystemTime> {
    // SAFETY: plain call; a null result means failure.
    let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if raw.is_null() {
        return None;
    }
    // SAFETY: `raw` is a handle we own; `OwnedHandle` closes it.
    let process = unsafe { OwnedHandle::from_raw_handle(raw as RawHandle) };
    let zero = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
    // SAFETY: the handle is valid and the four out-pointers point to live FILETIMEs.
    let ok = unsafe {
        GetProcessTimes(
            process.as_raw_handle() as HANDLE,
            &mut created,
            &mut exited,
            &mut kernel,
            &mut user,
        )
    };
    if ok == 0 {
        return None;
    }
    let ticks = (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
    let since_unix = ticks.checked_sub(FILETIME_UNIX_EPOCH)?;
    Some(UNIX_EPOCH + Duration::from_nanos(since_unix.saturating_mul(100)))
}

/// ppid → children of every process, from a Toolhelp32 snapshot (empty when it fails).
pub fn process_children() -> HashMap<u32, Vec<u32>> {
    let mut map: HashMap<u32, Vec<u32>> = HashMap::new();
    each_process(|entry| {
        map.entry(entry.th32ParentProcessID)
            .or_default()
            .push(entry.th32ProcessID);
    });
    map
}

/// The first program each shell started that still runs. Windows has no process groups to tell
/// a foreground command from one left running, and no `exec` to put one in the shell's place.
pub fn shell_jobs(shells: &[ShellProcess<'_>]) -> Vec<Option<ShellJob>> {
    let mut jobs: Vec<Option<ShellJob>> = shells.iter().map(|_| None).collect();
    each_process(|entry| {
        let Some(i) = (shells.iter()).position(|s| s.pid == entry.th32ParentProcessID) else {
            return;
        };
        if jobs[i].is_some() {
            return;
        }
        // Windows reuses ids: a process older than the shell had another parent.
        let (own, shell) = (
            process_start_os(entry.th32ProcessID),
            process_start_os(shells[i].pid),
        );
        if matches!((own, shell), (Some(own), Some(shell)) if own < shell) {
            return;
        }
        let len = entry
            .szExeFile
            .iter()
            .position(|c| *c == 0)
            .unwrap_or(entry.szExeFile.len());
        let file = String::from_utf16_lossy(&entry.szExeFile[..len]);
        let name = Path::new(&file)
            .file_stem()
            .map_or_else(|| file.clone(), |s| s.to_string_lossy().into_owned());
        if !name.eq_ignore_ascii_case("conhost") {
            jobs[i] = Some(ShellJob {
                command: name,
                background: false,
            });
        }
    });
    jobs
}

pub fn shell_command_in(
    _shell: &ShellProcess<'_>,
    _inside: &mut dyn FnMut(&Path) -> bool,
) -> Option<String> {
    None
}

/// The job object of the shell's host already ends everything with it.
pub fn end_with_jobs<E>(_shell: u32, end: impl FnOnce() -> Result<(), E>) -> Result<(), E> {
    end()
}

pub fn process_cwd(_pid: u32) -> Option<PathBuf> {
    None
}

pub fn user_shell() -> PathBuf {
    ["pwsh.exe", "powershell.exe"]
        .into_iter()
        .find_map(super::find_on_path)
        .or_else(|| std::env::var_os("COMSPEC").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("cmd.exe"))
}

/// Calls `f` with every entry of a Toolhelp32 snapshot (never when it fails).
fn each_process(mut f: impl FnMut(&PROCESSENTRY32W)) {
    // SAFETY: plain snapshot of all processes; the handle is owned and closed by `OwnedHandle`.
    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snap == INVALID_HANDLE_VALUE {
        return;
    }
    // SAFETY: we own the snapshot handle.
    let _snap = unsafe { OwnedHandle::from_raw_handle(snap as RawHandle) };
    // SAFETY: plain data; all-zero is a valid value before `dwSize` is set.
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
    // SAFETY: `entry.dwSize` is set and `snap` is a process snapshot.
    let mut more = unsafe { Process32FirstW(snap, &mut entry) } != 0;
    while more {
        f(&entry);
        // SAFETY: as for `Process32FirstW`.
        more = unsafe { Process32NextW(snap, &mut entry) } != 0;
    }
}

/// Private bytes of `pid` (`PrivateUsage`: committed memory it does not share), else its working
/// set; `None` when the process is gone or cannot be opened.
pub fn process_memory(pid: u32) -> Option<u64> {
    // SAFETY: plain call; a null result means failure.
    let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if raw.is_null() {
        return None;
    }
    // SAFETY: `raw` is a handle we own; `OwnedHandle` closes it.
    let process = unsafe { OwnedHandle::from_raw_handle(raw as RawHandle) };
    // SAFETY: plain data; all-zero is a valid value.
    let mut counters: PROCESS_MEMORY_COUNTERS_EX = unsafe { std::mem::zeroed() };
    counters.cb = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
    // SAFETY: the handle is valid; `PROCESS_MEMORY_COUNTERS_EX` starts with
    // `PROCESS_MEMORY_COUNTERS` and `cb` tells the API the larger size.
    let ok = unsafe {
        GetProcessMemoryInfo(
            process.as_raw_handle() as HANDLE,
            (&raw mut counters).cast::<PROCESS_MEMORY_COUNTERS>(),
            counters.cb,
        )
    };
    if ok == 0 {
        return None;
    }
    let bytes = if counters.PrivateUsage != 0 {
        counters.PrivateUsage
    } else {
        counters.WorkingSetSize
    };
    Some(bytes as u64)
}

/// 16 hex digits of sha256 over the current user's SID bytes: names per-user endpoints (named
/// pipes are machine-global). Falls back to the user name when the token cannot be read.
pub fn user_tag() -> &'static str {
    static TAG: LazyLock<String> = LazyLock::new(|| {
        let id = current_sid().unwrap_or_else(|| {
            std::env::var_os("USERNAME")
                .map(|u| u.to_string_lossy().into_owned().into_bytes())
                .unwrap_or_default()
        });
        Sha256::digest(&id)[..8]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    });
    &TAG
}

/// The raw SID of the current user (for the gateway's scheduled-task principal).
pub fn user_sid_bytes() -> Option<Vec<u8>> {
    current_sid()
}

fn current_sid() -> Option<Vec<u8>> {
    with_current_sid(|sid| {
        // SAFETY: `sid` is a valid SID for the duration of the closure.
        let len = unsafe { GetLengthSid(sid) } as usize;
        // SAFETY: `sid` is valid for `len` bytes (GetLengthSid).
        Some(unsafe { std::slice::from_raw_parts(sid.cast::<u8>(), len) }.to_vec())
    })
}

/// The current user's SID in string form (`S-1-5-21-…`), as SDDL names it.
pub(super) fn current_sid_string() -> Option<String> {
    with_current_sid(|sid| {
        let mut text: PWSTR = ptr::null_mut();
        // SAFETY: `sid` is valid; `text` receives a LocalAlloc'ed NUL-terminated string.
        if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 {
            return None;
        }
        // SAFETY: `text` is NUL-terminated and freed exactly once, right after.
        let s = unsafe { local_wide_string(text) };
        Some(s)
    })
}

/// Copies the NUL-terminated `text` into a `String` and frees it with `LocalFree`.
///
/// # Safety
/// `text` must be a non-null NUL-terminated UTF-16 string allocated with `LocalAlloc` that is
/// not used afterwards.
unsafe fn local_wide_string(text: PWSTR) -> String {
    // SAFETY: the caller guarantees a NUL terminator; every unit up to it is readable.
    let len = (0..).take_while(|&i| unsafe { *text.add(i) } != 0).count();
    // SAFETY: `len` units are readable (see above).
    let s = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, len) });
    // SAFETY: allocated with LocalAlloc (caller contract); not used again.
    unsafe { LocalFree(text.cast()) };
    s
}

/// Runs `f` with the current user's SID, which is valid only during the call.
fn with_current_sid<T>(f: impl FnOnce(PSID) -> Option<T>) -> Option<T> {
    let mut token: HANDLE = ptr::null_mut();
    // SAFETY: the pseudo-handle of the current process is always valid; `token` is an out-pointer.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return None;
    }
    // SAFETY: the token handle is ours; `OwnedHandle` closes it.
    let token = unsafe { OwnedHandle::from_raw_handle(token as RawHandle) };
    let handle = token.as_raw_handle() as HANDLE;
    let mut needed = 0u32;
    // SAFETY: a null buffer only queries the required size.
    unsafe { GetTokenInformation(handle, TokenUser, ptr::null_mut(), 0, &mut needed) };
    if needed == 0 {
        return None;
    }
    // u64 backing keeps the TOKEN_USER header 8-byte aligned.
    let mut buf = vec![0u64; (needed as usize).div_ceil(8)];
    // SAFETY: `buf` has at least `needed` bytes.
    let ok = unsafe {
        GetTokenInformation(
            handle,
            TokenUser,
            buf.as_mut_ptr().cast(),
            needed,
            &mut needed,
        )
    };
    if ok == 0 {
        return None;
    }
    // SAFETY: on success the buffer starts with a TOKEN_USER whose SID points into the buffer,
    // which outlives `f`.
    let sid = unsafe { (*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid };
    f(sid)
}

/// Open-file introspection of other processes is not available: no files are reported.
pub fn tree_open_files(roots: &[u32]) -> Vec<Vec<PathBuf>> {
    roots.iter().map(|_| Vec::new()).collect()
}

pub fn no_window(cmd: &mut Command) -> &mut Command {
    cmd.creation_flags(CREATE_NO_WINDOW)
}

/// `PATHEXT` entries, lowercased with their dot; the system default when unset or empty.
pub fn path_extensions() -> Vec<String> {
    let raw = std::env::var("PATHEXT").unwrap_or_default();
    let mut exts: Vec<String> = raw
        .split(';')
        .map(|e| e.trim().to_ascii_lowercase())
        .filter(|e| e.len() > 1 && e.starts_with('.'))
        .collect();
    if exts.is_empty() {
        exts = [".com", ".exe", ".bat", ".cmd"].map(str::to_owned).to_vec();
    }
    exts
}

pub fn executable(path: &Path, _meta: &Metadata) -> bool {
    let Some(ext) = path.extension().and_then(OsStr::to_str) else {
        return false;
    };
    let dotted = format!(".{}", ext.to_ascii_lowercase());
    path_extensions().contains(&dotted)
}

pub fn private_dir_builder(recursive: bool) -> DirBuilder {
    let mut b = DirBuilder::new();
    b.recursive(recursive);
    b
}

/// Windows files inherit the ACL of their (user-profile) parent: nothing to set.
pub fn private_file_options(_o: &mut OpenOptions) {}

/// Creates `path` with its missing ancestors, then gives it a protected access list: full
/// control for the current user and SYSTEM, inherited by everything created inside, and no
/// ACE inherited from the parent (`D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;<user>)`). Applied to an
/// existing directory too, so a looser one is repaired.
pub fn secret_dir_all(path: &Path) -> io::Result<()> {
    fs::create_dir_all(path)?;
    let user = current_sid_string()
        .ok_or_else(|| io::Error::other("the current user's SID cannot be read"))?;
    let sddl: Vec<u16> = format!("D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;{user})")
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
    // SAFETY: `sddl` is NUL-terminated; `sd` receives a LocalAlloc'ed descriptor freed below.
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut sd,
            ptr::null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let result = apply_dacl(path, sd);
    // SAFETY: allocated by ConvertStringSecurityDescriptorToSecurityDescriptorW; not used again.
    unsafe { LocalFree(sd) };
    result
}

/// Sets the DACL of `sd` on `path` as a protected DACL.
fn apply_dacl(path: &Path, sd: PSECURITY_DESCRIPTOR) -> io::Result<()> {
    let (mut present, mut defaulted) = (0, 0);
    let mut dacl: *mut ACL = ptr::null_mut();
    // SAFETY: `sd` is a valid descriptor; the out-pointers are live.
    if unsafe { GetSecurityDescriptorDacl(sd, &mut present, &mut dacl, &mut defaulted) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if present == 0 || dacl.is_null() {
        return Err(io::Error::other(
            "the secret directory's descriptor has no DACL",
        ));
    }
    let name = wide(path.as_os_str());
    // SAFETY: `name` is NUL-terminated; `dacl` points into `sd`, alive for the call.
    let code = unsafe {
        SetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            dacl,
            ptr::null(),
        )
    };
    if code == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code as i32))
    }
}

/// One ACE of a DACL as tests check it. `sid` is the full `S-1-…` form: SDDL text abbreviates
/// well-known accounts (the built-in Administrator prints as `LA`), so tests compare SIDs.
#[cfg(test)]
pub(super) struct Ace {
    pub allow: bool,
    pub flags: u8,
    pub mask: u32,
    pub sid: String,
}

/// The DACL of `path` as tests check it; `sddl` only for failure messages.
#[cfg(test)]
pub(super) struct Dacl {
    pub protected: bool,
    pub aces: Vec<Ace>,
    pub sddl: String,
}

#[cfg(test)]
pub(super) fn dacl_of(path: &Path) -> io::Result<Dacl> {
    use windows_sys::Win32::Security::Authorization::{
        ConvertSecurityDescriptorToStringSecurityDescriptorW, GetNamedSecurityInfoW,
    };
    use windows_sys::Win32::Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER, ACL_SIZE_INFORMATION, AclSizeInformation, GetAce,
        GetAclInformation, GetSecurityDescriptorControl, SE_DACL_PROTECTED,
    };
    // `ACCESS_ALLOWED_ACE_TYPE` / `ACCESS_DENIED_ACE_TYPE` (winnt.h); both share
    // `ACCESS_ALLOWED_ACE`'s layout. The constants live in a windows-sys feature we don't enable.
    const ALLOWED: u8 = 0;
    const DENIED: u8 = 1;
    let name = wide(path.as_os_str());
    let mut dacl: *mut ACL = ptr::null_mut();
    let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
    // SAFETY: `name` is NUL-terminated; `sd` receives a LocalAlloc'ed descriptor freed below and
    // `dacl` points into it.
    let code = unsafe {
        GetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            &mut dacl,
            ptr::null_mut(),
            &mut sd,
        )
    };
    if code != 0 {
        return Err(io::Error::from_raw_os_error(code as i32));
    }
    let read = || -> io::Result<Dacl> {
        let (mut control, mut revision) = (0u16, 0u32);
        // SAFETY: `sd` is valid; the out-pointers are live.
        if unsafe { GetSecurityDescriptorControl(sd, &mut control, &mut revision) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: plain data; all-zero is a valid value.
        let mut size: ACL_SIZE_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: `dacl` is valid while `sd` lives; `size` matches the class and length.
        if unsafe {
            GetAclInformation(
                dacl,
                ptr::from_mut(&mut size).cast(),
                size_of::<ACL_SIZE_INFORMATION>() as u32,
                AclSizeInformation,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        let mut aces = Vec::with_capacity(size.AceCount as usize);
        for i in 0..size.AceCount {
            let mut ace: *mut core::ffi::c_void = ptr::null_mut();
            // SAFETY: `dacl` is valid while `sd` lives and `i` < its ACE count.
            if unsafe { GetAce(dacl, i, &mut ace) } == 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: every ACE starts with an `ACE_HEADER`.
            let header = unsafe { &*ace.cast::<ACE_HEADER>() };
            if header.AceType != ALLOWED && header.AceType != DENIED {
                aces.push(Ace {
                    allow: false,
                    flags: header.AceFlags,
                    mask: 0,
                    sid: String::new(),
                });
                continue;
            }
            let body = ace.cast::<ACCESS_ALLOWED_ACE>();
            // SAFETY: allowed/denied ACEs have this layout; the SID starts at `SidStart`.
            let (mask, sid) = unsafe { ((*body).Mask, (&raw const (*body).SidStart) as PSID) };
            let mut text: PWSTR = ptr::null_mut();
            // SAFETY: `sid` points at a valid SID inside the ACE; `text` receives a LocalAlloc'ed
            // NUL-terminated string.
            if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 {
                return Err(io::Error::last_os_error());
            }
            aces.push(Ace {
                allow: header.AceType == ALLOWED,
                flags: header.AceFlags,
                mask,
                // SAFETY: NUL-terminated, LocalAlloc'ed and not used again.
                sid: unsafe { local_wide_string(text) },
            });
        }
        let mut text: PWSTR = ptr::null_mut();
        // SAFETY: `sd` is valid; `text` receives a LocalAlloc'ed string.
        if unsafe {
            ConvertSecurityDescriptorToStringSecurityDescriptorW(
                sd,
                SDDL_REVISION_1,
                DACL_SECURITY_INFORMATION,
                &mut text,
                ptr::null_mut(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: NUL-terminated, LocalAlloc'ed and not used again.
        let sddl = unsafe { local_wide_string(text) };
        Ok(Dacl {
            protected: control & SE_DACL_PROTECTED != 0,
            aces,
            sddl,
        })
    };
    let result = read();
    // SAFETY: allocated by GetNamedSecurityInfoW; not used again.
    unsafe { LocalFree(sd) };
    result
}

/// No POSIX modes: archives record 0o755 for files Windows would run, 0o644 for the rest.
pub fn file_mode(path: &Path, _meta: &Metadata) -> u32 {
    let runs = path.extension().and_then(OsStr::to_str).is_some_and(|e| {
        ["exe", "bat", "cmd", "com", "ps1"]
            .iter()
            .any(|x| e.eq_ignore_ascii_case(x))
    });
    if runs { 0o755 } else { 0o644 }
}

pub fn set_file_mode(_path: &Path, _mode: u32) -> io::Result<()> {
    Ok(())
}

pub fn file_identity(file: &File) -> io::Result<FileId> {
    let info = file_information(file)?;
    Ok(FileId(
        u64::from(info.dwVolumeSerialNumber),
        (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
    ))
}

/// The stamp of the regular file whose `symlink_metadata` is `meta`; `None`: not to be told
/// (some file systems keep no change time).
pub fn file_stamp(path: &Path, meta: &Metadata) -> Option<FileStamp> {
    let file = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .ok()?;
    let mut info = FILE_BASIC_INFO::default();
    // SAFETY: the handle is live; info points to a writable structure of the size given.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileBasicInfo,
            (&raw mut info).cast(),
            size_of::<FILE_BASIC_INFO>() as u32,
        )
    };
    if ok == 0 {
        return None;
    }
    let ticks = u64::try_from(info.ChangeTime).ok()?;
    let since_unix = ticks.checked_sub(FILETIME_UNIX_EPOCH)?;
    let nanos = (since_unix % 10_000_000) as u32 * 100;
    let since_unix = Duration::new(since_unix / 10_000_000, nanos);
    Some(FileStamp {
        id: file_identity(&file).ok()?,
        len: meta.len(),
        changed: UNIX_EPOCH.checked_add(since_unix)?,
    })
}

fn file_information(file: &File) -> io::Result<BY_HANDLE_FILE_INFORMATION> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the handle is live; info points to a writable structure.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(info)
}

/// Opens a regular file for reading without following a symlink or junction: the link itself is
/// opened (`FILE_FLAG_OPEN_REPARSE_POINT`) and rejected because it is not a regular file.
pub fn open_regular_file(path: &Path) -> io::Result<File> {
    let not_regular = || io::Error::new(io::ErrorKind::InvalidInput, "not a regular file");
    if !fs::symlink_metadata(path)?.file_type().is_file() {
        return Err(not_regular());
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    if !file.metadata()?.file_type().is_file() {
        return Err(not_regular());
    }
    Ok(file)
}

pub(super) fn local_image_volume(volume: &Path) -> bool {
    use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
    use windows_sys::Win32::System::WindowsProgramming::{
        DRIVE_FIXED, DRIVE_RAMDISK, DRIVE_REMOVABLE,
    };

    let root = wide(volume.as_os_str());
    // SAFETY: `wide` supplies a NUL-terminated drive root, held for the call.
    matches!(
        unsafe { GetDriveTypeW(root.as_ptr()) },
        DRIVE_FIXED | DRIVE_RAMDISK | DRIVE_REMOVABLE
    )
}

pub(super) fn open_project_image(
    root: &Path,
    relative: &str,
    max: u64,
) -> io::Result<Option<File>> {
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE,
        FILE_TRAVERSE, FILE_TYPE_DISK, GetFileType,
    };

    const SHARE: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE;
    const DIR_ACCESS: u32 = FILE_READ_ATTRIBUTES | FILE_TRAVERSE;
    let mut dir = match OpenOptions::new()
        .access_mode(DIR_ACCESS)
        .share_mode(SHARE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(root)
    {
        Ok(dir) => dir,
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            return Ok(None);
        }
        Err(error) => return Err(error),
    };
    // SAFETY: the handle is valid while `dir` is live.
    if unsafe { GetFileType(dir.as_raw_handle()) } != FILE_TYPE_DISK
        || file_information(&dir)?.dwFileAttributes
            & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT)
            != FILE_ATTRIBUTE_DIRECTORY
    {
        return Ok(None);
    }

    // Keep directory handles open without FILE_SHARE_DELETE until the leaf is pinned. Every
    // child is resolved relative to a held directory, never via a re-opened absolute path.
    let mut ancestors = Vec::new();
    let mut name = Vec::new();
    let mut parts = relative.split(['/', '\\']).peekable();
    while let Some(part) = parts.next() {
        name.clear();
        name.extend(part.encode_utf16());
        let directory = parts.peek().is_some();
        let Some(child) = open_project_image_child(&dir, &mut name, directory, SHARE, DIR_ACCESS)?
        else {
            return Ok(None);
        };
        // SAFETY: the handle is valid while `child` is live.
        if unsafe { GetFileType(child.as_raw_handle()) } != FILE_TYPE_DISK {
            return Ok(None);
        }
        let info = file_information(&child)?;
        if info.dwFileAttributes & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_HIDDEN) != 0
            || !project_image_long_name(&child, &name, !directory, part)?
        {
            return Ok(None);
        }
        if !directory {
            let len = (u64::from(info.nFileSizeHigh) << 32) | u64::from(info.nFileSizeLow);
            return Ok((info.nNumberOfLinks == 1 && len <= max).then_some(child));
        }
        ancestors.push(std::mem::replace(&mut dir, child));
    }
    Ok(None)
}

fn open_project_image_child(
    dir: &File,
    name: &mut [u16],
    directory: bool,
    share: u32,
    dir_access: u32,
) -> io::Result<Option<File>> {
    use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
    use windows_sys::Wdk::Storage::FileSystem::{
        FILE_DIRECTORY_FILE, FILE_NON_DIRECTORY_FILE, FILE_OPEN_REPARSE_POINT,
        FILE_SYNCHRONOUS_IO_NONALERT, NtOpenFile,
    };
    use windows_sys::Win32::Foundation::{
        OBJ_CASE_INSENSITIVE, OBJ_DONT_REPARSE, RtlNtStatusToDosError, STATUS_FILE_IS_A_DIRECTORY,
        STATUS_NOT_A_DIRECTORY, STATUS_OBJECT_NAME_NOT_FOUND, STATUS_OBJECT_PATH_NOT_FOUND,
        STATUS_REPARSE_POINT_ENCOUNTERED, STATUS_SUCCESS, UNICODE_STRING,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_READ_ATTRIBUTES, FILE_READ_DATA, SYNCHRONIZE,
    };
    use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;

    let Ok(len) = u16::try_from(size_of_val(name)) else {
        return Ok(None);
    };
    let name = UNICODE_STRING {
        Length: len,
        MaximumLength: len,
        Buffer: name.as_mut_ptr(),
    };
    let attributes = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: dir.as_raw_handle(),
        ObjectName: &name,
        Attributes: OBJ_CASE_INSENSITIVE | OBJ_DONT_REPARSE,
        SecurityDescriptor: ptr::null(),
        SecurityQualityOfService: ptr::null(),
    };
    let (access, kind) = if directory {
        (dir_access, FILE_DIRECTORY_FILE)
    } else {
        (
            FILE_READ_DATA | FILE_READ_ATTRIBUTES,
            FILE_NON_DIRECTORY_FILE,
        )
    };
    let mut handle = ptr::null_mut();
    // SAFETY: the root handle and name buffer are live; all output pointers are valid. This is a
    // synchronous open of one validated component, and cannot follow reparse points.
    let status = unsafe {
        NtOpenFile(
            &mut handle,
            access | SYNCHRONIZE,
            &attributes,
            &mut IO_STATUS_BLOCK::default(),
            share,
            kind | FILE_SYNCHRONOUS_IO_NONALERT | FILE_OPEN_REPARSE_POINT,
        )
    };
    match status {
        // SAFETY: success gives us ownership of a new file handle.
        STATUS_SUCCESS => Ok(Some(unsafe { File::from_raw_handle(handle) })),
        STATUS_FILE_IS_A_DIRECTORY
        | STATUS_NOT_A_DIRECTORY
        | STATUS_OBJECT_NAME_NOT_FOUND
        | STATUS_OBJECT_PATH_NOT_FOUND
        | STATUS_REPARSE_POINT_ENCOUNTERED => Ok(None),
        // SAFETY: conversion takes a status value, not a pointer.
        _ => Err(io::Error::from_raw_os_error(
            unsafe { RtlNtStatusToDosError(status) } as i32,
        )),
    }
}

fn project_image_long_name(
    file: &File,
    opened: &[u16],
    leaf: bool,
    part: &str,
) -> io::Result<bool> {
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_NAME_NORMALIZED, GetFinalPathNameByHandleW, VOLUME_NAME_NONE,
    };

    // An 8.3 alias can mask a dot-prefixed name or a different extension. Inspect the long
    // basename of the held object, never use the returned path to open anything.
    let query = |output: &mut [u16]| {
        // SAFETY: the handle and buffer are live; length includes space for the terminator.
        let len = unsafe {
            GetFinalPathNameByHandleW(
                file.as_raw_handle(),
                output.as_mut_ptr(),
                output.len() as u32,
                FILE_NAME_NORMALIZED | VOLUME_NAME_NONE,
            )
        };
        len as usize
    };
    let mut small = [0; 512];
    let mut extended;
    let mut output = small.as_mut_slice();
    let mut len = query(output);
    if len >= output.len() {
        extended = vec![0; len];
        output = &mut extended;
        len = query(output);
    }
    if len == 0 {
        return Err(io::Error::last_os_error());
    }
    if len >= output.len() {
        return Ok(false);
    }
    let actual = output[..len]
        .rsplit(|&c| c == u16::from(b'\\'))
        .next()
        .unwrap_or_default();
    if actual == opened {
        return Ok(true);
    }
    let Ok(actual) = String::from_utf16(actual) else {
        return Ok(false);
    };
    Ok(super::project_image_component(&actual)
        && (!leaf || super::image_extension_mime(&actual) == super::image_extension_mime(part)))
}

/// Job object that kills everything inside when terminated or when its last handle closes.
pub struct Tree {
    job: OwnedHandle,
}

const CREATE_SUSPENDED: u32 = 0x0000_0004;

/// Starts `cmd` suspended, puts it into a fresh kill-on-close job, then lets it run: nothing it
/// starts can be outside the job. If the job cannot be set up or joined the child is killed and
/// the spawn fails.
pub fn spawn(cmd: &mut Command) -> io::Result<(Child, Tree)> {
    cmd.creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
    let mut child = cmd.spawn()?;
    let started = new_job(&child).and_then(|job| resume(child.id()).map(|()| job));
    match started {
        Ok(job) => Ok((child, Tree { job })),
        Err(e) => {
            let _ = child.kill();
            let _ = child.wait();
            Err(e)
        }
    }
}

/// Resumes the (single) initial thread of the suspended process `pid`: std does not hand out the
/// thread handle, so it is found through a thread snapshot.
fn resume(pid: u32) -> io::Result<()> {
    // SAFETY: plain snapshot of all threads; the handle is owned and closed by `OwnedHandle`.
    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
    if snap == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: we own the snapshot handle.
    let _snap = unsafe { OwnedHandle::from_raw_handle(snap as RawHandle) };
    // SAFETY: plain data; all-zero is a valid value before `dwSize` is set.
    let mut entry: THREADENTRY32 = unsafe { std::mem::zeroed() };
    entry.dwSize = size_of::<THREADENTRY32>() as u32;
    let mut resumed = false;
    // SAFETY: `entry.dwSize` is set and `snap` is a thread snapshot.
    let mut more = unsafe { Thread32First(snap, &mut entry) } != 0;
    while more {
        if entry.th32OwnerProcessID == pid {
            // SAFETY: opens a thread by id for suspend/resume only; closed below.
            let raw = unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID) };
            if raw.is_null() {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: we own the new handle.
            let thread = unsafe { OwnedHandle::from_raw_handle(raw as RawHandle) };
            // SAFETY: the handle is valid and has THREAD_SUSPEND_RESUME.
            if unsafe { ResumeThread(thread.as_raw_handle() as HANDLE) } == u32::MAX {
                return Err(io::Error::last_os_error());
            }
            resumed = true;
        }
        // SAFETY: as for `Thread32First`.
        more = unsafe { Thread32Next(snap, &mut entry) } != 0;
    }
    if resumed {
        Ok(())
    } else {
        Err(io::Error::other(
            "the suspended child has no thread to resume",
        ))
    }
}

impl Tree {
    pub fn kill(&self) {
        // SAFETY: the job handle is valid while `self` lives.
        unsafe { TerminateJobObject(self.job.as_raw_handle() as HANDLE, 1) };
    }
}

fn new_job(child: &Child) -> io::Result<OwnedHandle> {
    // SAFETY: null attributes and name create an anonymous job.
    let raw = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
    if raw.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: we own the new handle; `OwnedHandle` closes it.
    let job = unsafe { OwnedHandle::from_raw_handle(raw as RawHandle) };
    // SAFETY: plain data; all-zero is a valid value.
    let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // SAFETY: `limits` matches the information class and the length passed.
    let ok = unsafe {
        SetInformationJobObject(
            job.as_raw_handle() as HANDLE,
            JobObjectExtendedLimitInformation,
            ptr::from_ref(&limits).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: both handles are valid; nested jobs are allowed since Windows 8.
    let ok = unsafe {
        AssignProcessToJobObject(
            job.as_raw_handle() as HANDLE,
            child.as_raw_handle() as HANDLE,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(job)
}

fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

/// Sets a string value under `HKEY_CURRENT_USER\\<key>` (`None`: the key's default value),
/// creating the key.
pub(crate) fn set_user_registry(key: &str, name: Option<&str>, value: &OsStr) -> io::Result<()> {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RegSetKeyValueW};
    let key = wide(OsStr::new(key));
    let name = name.map(|n| wide(OsStr::new(n)));
    let value = wide(value);
    let bytes = u32::try_from(std::mem::size_of_val(&*value)).map_err(io::Error::other)?;
    // SAFETY: every string is NUL-terminated and outlives the call; `bytes` is the size of
    // `value` with its NUL.
    let status = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ref().map_or(ptr::null(), |n| n.as_ptr()),
            REG_SZ,
            value.as_ptr().cast(),
            bytes,
        )
    };
    if status == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(status as i32))
    }
}

/// `ShellExecuteW(open)`: succeeds when the shell accepted the request (result > 32).
pub fn open_path_os(target: &OsStr) -> io::Result<()> {
    let verb = wide(OsStr::new("open"));
    let file = wide(target);
    // SAFETY: both strings are NUL-terminated and outlive the call; null window/params/dir.
    let result = unsafe {
        ShellExecuteW(
            ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            ptr::null(),
            ptr::null(),
            SHOW_NORMAL,
        )
    };
    if result as usize > 32 {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "ShellExecute failed (code {})",
            result as usize
        )))
    }
}

/// `explorer.exe /select,"<file>"`. Explorer exits non-zero even on success, so only a failed
/// start is an error.
pub fn reveal_os(file: &Path) -> io::Result<()> {
    let path = file.to_string_lossy().replace('/', "\\");
    Command::new("explorer.exe")
        .raw_arg(format!("/select,\"{path}\""))
        .spawn()?
        .wait()?;
    Ok(())
}

/// What keeps a [`super::NamedLock`] held: the handle of the named mutex.
pub type Held = OwnedHandle;

pub fn try_named_lock(name: &str, _path: &Path) -> io::Result<Option<Held>> {
    use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, SetLastError};
    use windows_sys::Win32::System::Threading::CreateMutexW;
    let wide: Vec<u16> = format!(r"Global\{name}")
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: resets the calling thread's last-error value so the read below is this call's.
    unsafe { SetLastError(0) };
    // SAFETY: the attributes pointer is null and `wide` is a live NUL-terminated UTF-16 string.
    let raw = unsafe { CreateMutexW(ptr::null(), 0, wide.as_ptr()) };
    if raw.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `CreateMutexW` returned a fresh handle that only this value owns; it is closed
    // exactly once, on every path (a losing contender drops it right away).
    let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
    // SAFETY: reads the last-error value `CreateMutexW` just set; nothing ran in between.
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        return Ok(None);
    }
    Ok(Some(handle))
}
