//! The release an update replaced, kept so the user can go back to it.
//!
//! One release per installation, below `<local data>/omp-deck/previous/<id of the install>`:
//!
//! - `kept.json`: the release to go back to ([`Kept`]) with the folder and hashes of its files.
//! - `pending.json`: the same of the installed release while an update is under way. It becomes
//!   the kept one ([`Store::settle`]) only when a newer release is in place, so an update that is
//!   given up or declined leaves the way back as it was.
//! - `release-*/`: the files of those two. A package install keeps the gateway (it answers
//!   [`Store::check`]) and the package that installs that release, when it is known.
//! - `package/`: the package of the release installed now, for the next update.
//!
//! Only a release whose gateway answers `check --json` is kept: a newer OmpDeck may have written
//! files the older one cannot read, and only the older one knows.

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{
    Applied, GUI, InstallKind, Release, TAG_MARKER, UNIX_BINARIES, UpdateError, WINDOWS_FILES,
    WINDOWS_GUI, asset_for, base_url, download, hex, install_package, invalid, is_newer,
    make_executable, new_temp_in, package_executable, swap_in, swap_windows, timestamp,
};
use crate::platform;
use crate::usage::{UsageError, run_bounded};

const KEPT: &str = "kept.json";
const PENDING: &str = "pending.json";
const RELEASE: &str = "release-";
const GATEWAY: &str = "omp-deck-gateway";
const WINDOWS_GATEWAY: &str = "omp-deck-gateway.exe";
const IMAGE: &str = "OmpDeck.AppImage";
/// Makes an AppImage run its gateway instead of the window (`packaging/appimage/AppRun`).
const IMAGE_GATEWAY: &str = "--gateway";
const CHECK_TIMEOUT: Duration = Duration::from_secs(20);

/// What a release says about itself and about this user's files (`omp-deck-gateway check --json`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Check {
    pub version: String,
    /// Why it cannot work with what is there now, one sentence each. Empty: it can.
    #[serde(default)]
    pub problems: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct KeptFile {
    name: String,
    sha256: String,
}

/// A kept release.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Kept {
    pub version: String,
    /// The folder of its files, in the store.
    dir: String,
    files: Vec<KeptFile>,
    /// The deb/rpm that installs it; without one it is downloaded when it is needed.
    package: Option<KeptFile>,
}

/// The kept release of one installation.
#[derive(Debug)]
pub struct Store {
    dir: PathBuf,
    kind: InstallKind,
}

/// [`super::apply`] of the downloaded release `version`, keeping the release it replaces.
/// `profile` = the gateway's profile flags ([`Store::check`]). An update never fails because the
/// old release could not be kept; the release kept before then stays.
pub fn install(
    kind: &InstallKind,
    downloaded: &Path,
    version: &str,
    profile: &[OsString],
) -> Result<Applied, UpdateError> {
    match Store::of(kind) {
        Some(store) => store.install(downloaded, version, profile),
        None => super::apply(kind, downloaded),
    }
}

impl Store {
    /// `None` for a copy that never updates itself.
    pub fn of(kind: &InstallKind) -> Option<Store> {
        let base = dirs::data_local_dir()?.join("omp-deck").join("previous");
        Store::under(&base, kind)
    }

    pub(super) fn under(base: &Path, kind: &InstallKind) -> Option<Store> {
        let place = match kind {
            InstallKind::UserDir { dir } | InstallKind::WindowsDir { dir } => dir.clone(),
            InstallKind::AppImage { file } => file.clone(),
            InstallKind::Deb | InstallKind::Rpm => package_executable(),
            InstallKind::Dev | InstallKind::Unsupported { .. } => return None,
        };
        let place = place.canonicalize().unwrap_or(place);
        let id = hex(&Sha256::digest(place.as_os_str().as_encoded_bytes()));
        Some(Store {
            dir: base.join(&id[..16]),
            kind: kind.clone(),
        })
    }

    /// The kept release, if there is one. Its files are not checked here ([`Store::verify`]).
    pub fn kept(&self) -> Option<Kept> {
        self.read(KEPT)
    }

    fn read(&self, entry: &str) -> Option<Kept> {
        let bytes = fs::read(self.dir.join(entry)).ok()?;
        match serde_json::from_slice(&bytes) {
            Ok(kept) => Some(kept),
            Err(e) => {
                log::warn!("{entry} of the replaced OmpDeck release is unreadable: {e}");
                None
            }
        }
    }

    /// Deletes everything kept for this installation.
    pub fn clear(&self) -> io::Result<()> {
        match fs::remove_dir_all(&self.dir) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    pub(super) fn install(
        &self,
        downloaded: &Path,
        version: &str,
        profile: &[OsString],
    ) -> Result<Applied, UpdateError> {
        if let Err(e) = self.keep(version, profile) {
            log::warn!("the replaced OmpDeck release is not kept: {e}");
        }
        let result = super::apply(&self.kind, downloaded);
        // A package that needs the user's own command is not installed yet.
        if result.is_ok()
            && let Err(e) = self.settle(version)
        {
            log::warn!("the replaced OmpDeck release is not kept: {e}");
        }
        if result.is_ok()
            && matches!(self.kind, InstallKind::Deb | InstallKind::Rpm)
            && let Err(e) = self.remember_package(downloaded)
        {
            log::warn!("the installed package is not kept: {e}");
        }
        result
    }

    /// Copies the installed release before `next` replaces it. It is the release to go back to
    /// once that has happened ([`settle`](Self::settle)). Returns its version; `None` when the
    /// installed release is not older than `next`.
    pub fn keep(&self, next: &str, profile: &[OsString]) -> Result<Option<String>, UpdateError> {
        let result = self.copy_installed(next, profile);
        self.sweep();
        result
    }

    /// Makes the release an update replaced the kept one, once `installed` is newer than it.
    /// Until then, and when its copy is damaged, the release kept before stays.
    pub fn settle(&self, installed: &str) -> Result<(), UpdateError> {
        let Some(pending) = self.read(PENDING) else {
            return Ok(());
        };
        if !is_newer(installed, &pending.version) {
            return Ok(());
        }
        self.verify(&pending)?;
        match fs::rename(self.dir.join(PENDING), self.dir.join(KEPT)) {
            // Another process of this release did it.
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
        self.sweep();
        Ok(())
    }

    /// Deletes the files neither the kept nor the pending release has, and an empty store.
    fn sweep(&self) {
        // In this order: `settle` of another process moves the one to the other.
        let used = [PENDING, KEPT].map(|entry| self.read(entry).map(|kept| kept.dir));
        for entry in fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            let name = entry.file_name();
            if name.to_str().is_some_and(|name| {
                name.starts_with(RELEASE) && !used.iter().flatten().any(|dir| dir == name)
            }) && let Err(e) = fs::remove_dir_all(entry.path())
            {
                log::warn!("removing {}: {e}", entry.path().display());
            }
        }
        let _ = fs::remove_dir(&self.dir);
    }

    /// The managed files of this installation: name in the store, installed path.
    fn installed(&self) -> Vec<(&'static str, PathBuf)> {
        match &self.kind {
            InstallKind::UserDir { dir } => {
                UNIX_BINARIES.iter().map(|n| (*n, dir.join(n))).collect()
            }
            InstallKind::WindowsDir { dir } => {
                WINDOWS_FILES.iter().map(|n| (*n, dir.join(n))).collect()
            }
            InstallKind::AppImage { file } => vec![(IMAGE, file.clone())],
            _ => vec![(GATEWAY, package_executable().with_file_name(GATEWAY))],
        }
    }

    fn copy_installed(
        &self,
        next: &str,
        profile: &[OsString],
    ) -> Result<Option<String>, UpdateError> {
        platform::create_private_dir_all(&self.dir)?;
        let copy = tempfile::Builder::new()
            .prefix(RELEASE)
            .tempdir_in(&self.dir)?;
        let keep = |path: &Path, name: &str| -> Result<KeptFile, UpdateError> {
            let to = copy.path().join(name);
            let mut out = File::create(&to)?;
            let sha256 = hash_copy(path, &mut out)?;
            out.sync_all()?;
            Ok(KeptFile {
                name: name.to_owned(),
                sha256,
            })
        };
        let mut files = Vec::new();
        for (name, path) in self.installed() {
            files.push(keep(&path, name)?);
            make_executable(&copy.path().join(name))?;
        }
        // The copy says which release it is: the running gateway may be older than the files.
        let version = self.ask(copy.path(), profile)?.version;
        if !is_newer(next, &version) {
            return Ok(None);
        }
        // An update that was cut short may have left files of two releases behind. The copy made
        // before it is the release that last worked.
        if let Some(pending) = self.read(PENDING)
            && !is_newer(&pending.version, &version)
            && self.verify(&pending).is_ok()
        {
            return Ok(Some(pending.version));
        }
        let package = match self.package_asset(&version) {
            Some(asset) => {
                let file = self.dir.join("package").join(&asset);
                file.is_file().then(|| keep(&file, &asset)).transpose()?
            }
            None => None,
        };
        let dir = copy.path().file_name().unwrap_or_default();
        let kept = Kept {
            version,
            dir: dir.to_string_lossy().into_owned(),
            files,
            package,
        };
        let mut entry = new_temp_in(&self.dir)?;
        serde_json::to_writer_pretty(&mut entry, &kept).map_err(|e| invalid(e.to_string()))?;
        entry.as_file().sync_all()?;
        entry
            .persist(self.dir.join(PENDING))
            .map_err(|e| UpdateError::Io(e.error))?;
        let _ = copy.keep();
        Ok(Some(kept.version))
    }

    /// The name of the package that installs `version`; `None` for the other installs.
    fn package_asset(&self, version: &str) -> Option<String> {
        matches!(self.kind, InstallKind::Deb | InstallKind::Rpm)
            .then(|| asset_for(&self.kind, version))
            .flatten()
    }

    /// Empties `package/` and returns it.
    fn fresh_package_dir(&self) -> io::Result<PathBuf> {
        let dir = self.dir.join("package");
        let _ = fs::remove_dir_all(&dir);
        platform::create_private_dir_all(&dir)?;
        Ok(dir)
    }

    fn remember_package(&self, file: &Path) -> io::Result<()> {
        let name = file.file_name().ok_or(io::ErrorKind::InvalidInput)?;
        fs::copy(file, self.fresh_package_dir()?.join(name)).map(|_| ())
    }

    /// The kept files are still what was copied.
    pub fn verify(&self, kept: &Kept) -> Result<(), UpdateError> {
        for file in kept.files.iter().chain(&kept.package) {
            self.copy_checked(kept, file, &mut io::sink())?;
        }
        Ok(())
    }

    fn copy_checked(
        &self,
        kept: &Kept,
        file: &KeptFile,
        out: &mut dyn Write,
    ) -> Result<(), UpdateError> {
        let from = self.dir.join(&kept.dir).join(&file.name);
        if hash_copy(&from, out)? == file.sha256 {
            Ok(())
        } else {
            Err(UpdateError::Checksum(format!(
                "the kept copy of {} is damaged",
                file.name
            )))
        }
    }

    /// Asks the kept release whether it can work with the files and sessions of the gateway
    /// `profile` (its command-line flags). It only reads them.
    pub fn check(&self, kept: &Kept, profile: &[OsString]) -> Result<Check, UpdateError> {
        let check = self.ask(&self.dir.join(&kept.dir), profile)?;
        if check.version != kept.version {
            return Err(invalid(format!(
                "the kept release is {}, not {}",
                check.version, kept.version
            )));
        }
        Ok(check)
    }

    /// [`check`](Self::check); the problems it names are the error.
    pub fn fits(&self, kept: &Kept, profile: &[OsString]) -> Result<(), UpdateError> {
        let check = self.check(kept, profile)?;
        if check.problems.is_empty() {
            Ok(())
        } else {
            Err(UpdateError::Unsupported(check.problems.join(" ")))
        }
    }

    /// Runs the gateway of the copy in `dir`.
    fn ask(&self, dir: &Path, profile: &[OsString]) -> Result<Check, UpdateError> {
        let program = dir.join(match self.kind {
            InstallKind::AppImage { .. } => IMAGE,
            InstallKind::WindowsDir { .. } => WINDOWS_GATEWAY,
            _ => GATEWAY,
        });
        let mut tries = 0;
        let (code, stdout, stderr) = loop {
            let mut cmd = Command::new(&program);
            if matches!(self.kind, InstallKind::AppImage { .. }) {
                cmd.arg(IMAGE_GATEWAY);
            }
            cmd.args(["check", "--json"])
                .args(profile)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            match run_bounded(cmd, CHECK_TIMEOUT) {
                // Another thread's child still holds the file just written open.
                Err(UsageError::Spawn(e))
                    if e.kind() == io::ErrorKind::ExecutableFileBusy && tries < 40 =>
                {
                    tries += 1;
                    std::thread::sleep(Duration::from_millis(25));
                }
                Err(UsageError::Spawn(e)) => return Err(e.into()),
                Err(UsageError::Timeout(_)) => return Err(UpdateError::Timeout),
                Err(e) => return Err(invalid(e.to_string())),
                Ok(output) => break output,
            }
        };
        let answer = stdout.lines().rev().find(|l| !l.trim().is_empty());
        answer
            .filter(|_| code == Some(0))
            .and_then(|line| serde_json::from_str(line).ok())
            .ok_or_else(|| {
                invalid(format!(
                    "the release does not answer the compatibility check{}",
                    stderr
                        .lines()
                        .next()
                        .map_or_else(String::new, |l| format!(": {l}"))
                ))
            })
    }

    /// Installs `kept` over the installed release, all of it or nothing. `progress` reports the
    /// download of a package that was not kept; what it may work with (`profile`,
    /// [`Store::fits`]) can change meanwhile and is asked again. Afterwards nothing is kept any
    /// more.
    pub fn restore(
        &self,
        kept: &Kept,
        profile: &[OsString],
        progress: &dyn Fn(u64, Option<u64>),
    ) -> Result<Applied, UpdateError> {
        let file = |name: &str| {
            kept.files
                .iter()
                .find(|f| f.name == name)
                .ok_or_else(|| invalid(format!("the kept release has no {name}")))
        };
        let staged = |name: &str, dir: &Path| -> Result<tempfile::NamedTempFile, UpdateError> {
            let mut tmp = new_temp_in(dir)?;
            self.copy_checked(kept, file(name)?, tmp.as_file_mut())?;
            tmp.as_file_mut().sync_all()?;
            make_executable(tmp.path())?;
            Ok(tmp)
        };
        let executable = match &self.kind {
            InstallKind::UserDir { dir } => {
                let staged = UNIX_BINARIES
                    .iter()
                    .map(|name| Ok((*name, staged(name, dir)?)))
                    .collect::<Result<Vec<_>, UpdateError>>()?;
                swap_in(dir, staged)?;
                dir.join(GUI)
            }
            InstallKind::WindowsDir { dir } => {
                self.verify(kept)?;
                swap_windows(dir, &timestamp(SystemTime::now()), |slot, out| {
                    self.copy_checked(kept, file(WINDOWS_FILES[slot])?, out)
                })?;
                dir.join(WINDOWS_GUI)
            }
            InstallKind::AppImage { file } => {
                let dir = file
                    .parent()
                    .ok_or_else(|| invalid(format!("{} has no folder", file.display())))?;
                staged(IMAGE, dir)?
                    .persist(file)
                    .map_err(|e| UpdateError::Io(e.error))?;
                file.clone()
            }
            _ => {
                let package = self.ready_package(kept, progress)?;
                self.fits(kept, profile)?;
                install_package(&self.kind, &package, true)?;
                package_executable()
            }
        };
        for entry in [PENDING, KEPT] {
            if let Err(e) = fs::remove_file(self.dir.join(entry))
                && e.kind() != io::ErrorKind::NotFound
            {
                log::warn!("removing the restored release from the store: {e}");
            }
        }
        self.sweep();
        Ok(Applied { executable })
    }

    /// The package of `kept` in `package/`, where a command the user has to run still finds it.
    fn ready_package(
        &self,
        kept: &Kept,
        progress: &dyn Fn(u64, Option<u64>),
    ) -> Result<PathBuf, UpdateError> {
        let asset = self
            .package_asset(&kept.version)
            .ok_or_else(|| UpdateError::NoAsset("package for this computer".to_owned()))?;
        let dir = self.fresh_package_dir()?;
        if let Some(package) = &kept.package {
            let to = dir.join(&asset);
            self.copy_checked(kept, package, &mut File::create(&to)?)?;
            return Ok(to);
        }
        let tag = format!("v{}", kept.version);
        let release = Release {
            page_url: format!("{}{TAG_MARKER}{tag}", base_url()),
            version: kept.version.clone(),
            tag,
        };
        download(&release, &asset, &dir, progress, &AtomicBool::new(false))
    }
}

/// Copies the file `from` to `out` and returns the SHA-256 of what was copied.
fn hash_copy(from: &Path, out: &mut dyn Write) -> io::Result<String> {
    let mut file = File::open(from)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            return Ok(hex(&hasher.finalize()));
        }
        out.write_all(&buf[..n])?;
        hasher.update(&buf[..n]);
    }
}

#[cfg(all(test, unix))]
mod tests;
