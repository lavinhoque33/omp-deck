//! What a file's change is, exactly: the modes and contents on both of its sides. A mark kept for
//! such an id ("I have reviewed this") holds for that change and for no other, wherever it is
//! listed: staging a whole file leaves its change, and so its id, as it was.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::path::Path;
use std::time::{Duration, SystemTime};

use sha1::Sha1;
use sha2::{Digest, Sha256};

use super::{
    ChangedFile, ChangesError, DiffSide, READ_TIMEOUT, SCAN_TIMEOUT, Scope, batches, check_operand,
    failed, is_executable, literal, operands, os_string,
};
use crate::git;
use crate::platform::{self, FileStamp};

/// Files of an untracked folder that are looked at; a larger one has no id.
const MAX_FOLDER: usize = 2_000;
/// Bytes that are read for one id: a file or an untracked folder. Beyond them it has none.
const MAX_BYTES: u64 = 1 << 30;
/// A file changed this recently is read again: another write may leave its time as it is.
const SETTLED: Duration = Duration::from_secs(2);

/// The ids of a file's changes, by [`ChangedFile::path`]. A side that cannot be told apart is not
/// there.
pub type ChangeIds = BTreeMap<String, Vec<(DiffSide, String)>>;

/// The contents of the work-tree files looked at last, so an untouched one is not read again.
#[derive(Clone, Debug, Default)]
pub struct Hashes(HashMap<OsString, (FileStamp, String)>);

/// One side of a file's change that is still to be named.
struct Half {
    path: String,
    side: DiffSide,
    from: String,
    to: To,
}

enum To {
    Known(String),
    /// The file on disk, with its mode when git told it.
    Disk {
        at: OsString,
        mode: Option<String>,
        note: &'static str,
    },
}

/// Ids of the changes of `files` as listed in the repository at `root`: its uncommitted ones, or
/// those of `scope`. Blocking.
pub fn change_ids(
    root: &Path,
    scope: Option<&Scope>,
    files: &[&ChangedFile],
    hashes: &mut Hashes,
) -> Result<ChangeIds, ChangesError> {
    let mut ids = ChangeIds::new();
    if let Some(Scope::Commit(id)) = scope {
        // A commit's changes stay what they are.
        ids.extend(files.iter().map(|f| {
            let id = vec![(DiffSide::Unstaged, id.clone())];
            (f.path.clone(), id)
        }));
        return Ok(ids);
    }
    let tracked: Vec<&ChangedFile> = files.iter().copied().filter(|f| !f.untracked).collect();
    // Both names, so a renamed file is paired with its source.
    let ops = operands(&tracked, |f| f.orig_path.as_deref().map(OsStr::new))?;
    let mut halves = Vec::new();
    for batch in batches(&ops) {
        let mut args: Vec<&OsStr> = match scope {
            None => &["status", "--porcelain=v2", "-z", "--untracked-files=no"][..],
            Some(_) => &[
                "--no-pager",
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--raw",
                "--no-abbrev",
                "-z",
                "-M",
            ],
        }
        .iter()
        .map(OsStr::new)
        .collect();
        if let Some(Scope::Since(from) | Scope::Commit(from)) = scope {
            args.push(OsStr::new(super::scope::commit_id(from)?));
        }
        args.push(OsStr::new("--"));
        args.extend_from_slice(batch);
        let out = git::run_bytes(
            literal(git::command(root, &args, true)),
            SCAN_TIMEOUT,
            64 * 1024 * 1024,
        )?;
        if !out.ok() {
            return Err(failed("git status", &out));
        }
        match scope {
            None => status_halves(&out.stdout, &mut halves),
            Some(_) => raw_halves(&out.stdout, &mut halves),
        }
    }
    let known: HashSet<&str> = files.iter().map(|f| f.path.as_str()).collect();
    halves.retain(|h| known.contains(h.path.as_str()));

    let mut folders = Vec::new();
    for f in files.iter().filter(|f| f.untracked) {
        check_operand(&f.os_path)?;
        let side = match scope {
            None => DiffSide::Untracked,
            Some(_) => DiffSide::Unstaged,
        };
        if f.is_dir {
            if let Some(inside) = files_in(root, &f.os_path)? {
                folders.push((f, side, inside));
            }
            continue;
        }
        halves.push(Half {
            path: f.path.clone(),
            side,
            from: end("000000", ""),
            to: To::Disk {
                at: f.os_path.clone(),
                mode: None,
                note: "",
            },
        });
    }

    let mut on_disk: Vec<&OsStr> = halves
        .iter()
        .filter_map(|h| match &h.to {
            To::Disk { at, .. } => Some(at.as_os_str()),
            To::Known(_) => None,
        })
        .collect();
    for (_, _, inside) in &folders {
        on_disk.extend(inside.iter().map(OsString::as_os_str));
    }
    let disk = contents(root, on_disk, hashes, SETTLED)?;

    for h in halves {
        let to = match h.to {
            To::Known(to) => to,
            To::Disk { at, mode, note } => {
                let Some((on_disk, id)) = disk.get(&at) else {
                    continue;
                };
                end(mode.as_deref().unwrap_or(on_disk), id) + note
            }
        };
        let id = format!("{} \u{2192} {to}", h.from);
        ids.entry(h.path).or_default().push((h.side, id));
    }
    for (f, side, inside) in folders {
        // One that cannot be read could change without anyone noticing.
        if !inside.iter().all(|rel| disk.contains_key(rel)) {
            continue;
        }
        let mut all = Sha256::new();
        for rel in &inside {
            all.update(rel.as_encoded_bytes());
            let (mode, id) = &disk[rel];
            all.update(format!("\0{mode} {id}\0"));
        }
        let id = format!("folder {:x}", all.finalize());
        ids.insert(f.path.clone(), vec![(side, id)]);
    }
    Ok(ids)
}

/// One end of a change; `000000` is git's mode of a file that is not there.
fn end(mode: &str, id: &str) -> String {
    if mode == "000000" {
        "none".to_owned()
    } else {
        format!("{mode} {id}")
    }
}

fn text(field: &[u8]) -> String {
    String::from_utf8_lossy(field).into_owned()
}

/// The sides in `status --porcelain=v2 -z` records.
fn status_halves(bytes: &[u8], halves: &mut Vec<Half>) {
    let mut records = bytes.split(|&b| b == 0).filter(|r| !r.is_empty());
    while let Some(rec) = records.next() {
        let count = match rec[0] {
            b'1' => 9,
            b'2' => 10,
            b'u' => 11,
            _ => continue,
        };
        let orig = (rec[0] == b'2').then(|| records.next().map(text)).flatten();
        let parts: Vec<&[u8]> = rec.splitn(count, |&b| b == b' ').collect();
        if parts.len() != count || parts[1].len() != 2 || parts[2].len() != 4 {
            continue;
        }
        let at = os_string(parts[count - 1]);
        let path = at.to_string_lossy().into_owned();
        // `S<commit><modified><untracked>`: a submodule, dirty inside or not.
        let note = if parts[2][0] == b'S' && parts[2][2..] != *b".." {
            " dirty"
        } else {
            ""
        };
        let disk = |mode: &[u8]| match mode {
            b"000000" => To::Known(end("000000", "")),
            mode => To::Disk {
                at: at.clone(),
                mode: Some(text(mode)),
                note,
            },
        };
        if rec[0] == b'u' {
            let both: Vec<String> = parts[3..6]
                .iter()
                .zip(&parts[7..10])
                .map(|(mode, id)| end(&text(mode), &text(id)))
                .collect();
            halves.push(Half {
                path,
                side: DiffSide::Unstaged,
                from: both.join(" + "),
                to: disk(parts[6]),
            });
            continue;
        }
        let head = end(&text(parts[3]), &text(parts[6]));
        let index = end(&text(parts[4]), &text(parts[7]));
        let renamed = |c: u8, from: &str| match &orig {
            Some(orig) if matches!(c, b'R' | b'C') => format!("{orig} {from}"),
            _ => from.to_owned(),
        };
        let [x, y] = [parts[1][0], parts[1][1]];
        if x != b'.' {
            halves.push(Half {
                path: path.clone(),
                side: DiffSide::Staged,
                from: renamed(x, &head),
                to: To::Known(index.clone()),
            });
        }
        if y != b'.' {
            halves.push(Half {
                path,
                side: DiffSide::Unstaged,
                from: renamed(y, &index),
                to: disk(parts[5]),
            });
        }
    }
}

/// The sides in `diff --raw --no-abbrev -z` records.
fn raw_halves(bytes: &[u8], halves: &mut Vec<Half>) {
    let first = halves.len();
    let mut fields = bytes.split(|&b| b == 0);
    while let Some(head) = fields.next().filter(|h| !h.is_empty()) {
        let parts: Vec<String> = head.split(|&b| b == b' ').map(text).collect();
        let ([old_mode, new_mode, old, new, status], Some(path)) = (&parts[..], fields.next())
        else {
            break;
        };
        let mut from = end(old_mode.trim_start_matches(':'), old);
        let mut at = path;
        if status.starts_with(['R', 'C']) {
            let Some(renamed) = fields.next() else { break };
            from = format!("{} {from}", text(path));
            at = renamed;
        }
        let to = if new_mode == "000000" {
            To::Known(end(new_mode, ""))
        } else if new.bytes().all(|b| b == b'0') {
            // Not what the index has.
            To::Disk {
                at: os_string(at),
                mode: Some(new_mode.clone()),
                note: "",
            }
        } else {
            To::Known(end(new_mode, new))
        };
        let half = Half {
            path: text(at),
            side: DiffSide::Unstaged,
            from,
            to,
        };
        // A conflicted path has two records; the second has its change against the commit.
        match halves[first..].last_mut() {
            Some(last) if last.path == half.path => *last = half,
            _ => halves.push(half),
        }
    }
}

/// Whether the file `path` of the repository at `root` is too large to get an id.
pub fn too_large(root: &Path, path: &OsStr) -> bool {
    size(root, path) > MAX_BYTES
}

/// What reading it takes; 0 for anything but a file.
fn size(root: &Path, path: &OsStr) -> u64 {
    std::fs::symlink_metadata(root.join(path))
        .ok()
        .filter(std::fs::Metadata::is_file)
        .map_or(0, |m| m.len())
}

/// The files of an untracked folder; `None` when there are too many or they are too large.
fn files_in(root: &Path, dir: &OsStr) -> Result<Option<Vec<OsString>>, ChangesError> {
    let args = [
        OsStr::new("ls-files"),
        OsStr::new("--others"),
        OsStr::new("--exclude-standard"),
        OsStr::new("-z"),
        OsStr::new("--"),
        dir,
    ];
    let out = git::run_bytes(
        literal(git::command(root, &args, true)),
        SCAN_TIMEOUT,
        16 * 1024 * 1024,
    )?;
    if !out.ok() {
        return Err(failed("git ls-files", &out));
    }
    let files: Vec<OsString> = out
        .stdout
        .split(|&b| b == 0)
        .filter(|r| !r.is_empty())
        .take(MAX_FOLDER + 1)
        .map(os_string)
        .collect();
    let fits = files.len() <= MAX_FOLDER
        && files
            .iter()
            .try_fold(0u64, |all, f| {
                Some(all + size(root, f)).filter(|n| *n <= MAX_BYTES)
            })
            .is_some();
    Ok(fits.then_some(files))
}

/// Mode and content id of each of `paths`, as git would add them. What cannot be read or is too
/// large is missing. A file is kept in `hashes` once its last change is `settled` ago.
fn contents(
    root: &Path,
    paths: Vec<&OsStr>,
    hashes: &mut Hashes,
    settled: Duration,
) -> Result<HashMap<OsString, (&'static str, String)>, ChangesError> {
    let now = SystemTime::now();
    let before = std::mem::take(&mut hashes.0);
    let mut sha256 = None;
    let mut out = HashMap::with_capacity(paths.len());
    let mut unread: Vec<&OsStr> = Vec::new();
    let mut stamps = Vec::new();
    for path in paths {
        if out.contains_key(path) {
            continue;
        }
        let abs = root.join(path);
        let Ok(meta) = std::fs::symlink_metadata(&abs) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            if let Ok(target) = std::fs::read_link(&abs) {
                let sha256 = match sha256 {
                    Some(known) => known,
                    None => *sha256.insert(ids_are_sha256(root)?),
                };
                let id = link_id(target.as_os_str(), sha256);
                out.insert(path.to_owned(), ("120000", id));
            }
        } else if meta.is_dir() {
            // A repository inside this one is at a commit.
            if abs.join(".git").exists() {
                let head = git::raw(&abs, &["rev-parse", "HEAD"], true, READ_TIMEOUT)?;
                out.insert(path.to_owned(), ("160000", head.stdout.trim().to_owned()));
            }
        } else if meta.is_file() && meta.len() <= MAX_BYTES {
            let mode = if is_executable(&meta) {
                "100755"
            } else {
                "100644"
            };
            let stamp = platform::file_stamp(&abs, &meta);
            if let Some(kept) = before.get(path)
                && stamp == Some(kept.0)
            {
                hashes.0.insert(path.to_owned(), kept.clone());
                out.insert(path.to_owned(), (mode, kept.1.clone()));
            } else {
                // Filled in below.
                out.insert(path.to_owned(), (mode, String::new()));
                unread.push(path);
                stamps.push(stamp);
            }
        }
    }
    let mut read = Vec::with_capacity(unread.len());
    for batch in batches(&unread) {
        hash(root, batch, &mut read)?;
    }
    for ((path, stamp), id) in unread.into_iter().zip(stamps).zip(read) {
        let Some(id) = id else {
            out.remove(path);
            continue;
        };
        if let Some(stamp) = stamp.filter(|s| s.settled(now, settled)) {
            hashes.0.insert(path.to_owned(), (stamp, id.clone()));
        }
        if let Some(entry) = out.get_mut(path) {
            entry.1 = id;
        }
    }
    Ok(out)
}

/// Whether the repository names its contents by SHA-256 instead of SHA-1.
fn ids_are_sha256(root: &Path) -> Result<bool, ChangesError> {
    let args = ["rev-parse", "--show-object-format"];
    // A git that does not know the option repeats it, and knows SHA-1 only.
    Ok(git::raw(root, &args, true, READ_TIMEOUT)?.stdout.trim() == "sha256")
}

/// The id git gives a symlink to `target` once it is staged.
fn link_id(target: &OsStr, sha256: bool) -> String {
    let mut target = target.as_encoded_bytes().to_vec();
    if cfg!(windows) {
        // Git for Windows writes links with forward slashes.
        target
            .iter_mut()
            .filter(|b| **b == b'\\')
            .for_each(|b| *b = b'/');
    }
    let head = format!("blob {}\0", target.len());
    if sha256 {
        let id = Sha256::new().chain_update(head).chain_update(target);
        format!("{:x}", id.finalize())
    } else {
        let id = Sha1::new().chain_update(head).chain_update(target);
        format!("{:x}", id.finalize())
    }
}

/// Appends the content id of each of `paths`; `None` for one git cannot read.
fn hash(root: &Path, paths: &[&OsStr], ids: &mut Vec<Option<String>>) -> Result<(), ChangesError> {
    let mut args = vec![OsStr::new("hash-object"), OsStr::new("--")];
    args.extend_from_slice(paths);
    let out = git::run_bytes(git::command(root, &args, true), SCAN_TIMEOUT, 1 << 20)?;
    let printed = String::from_utf8_lossy(&out.stdout);
    let printed: Vec<&str> = printed.lines().collect();
    if out.ok() && printed.len() == paths.len() {
        ids.extend(printed.into_iter().map(|id| Some(id.to_owned())));
    } else if paths.len() < 2 {
        ids.extend(paths.iter().map(|_| None));
    } else {
        // One of them went away or is not ours to read.
        let (a, b) = paths.split_at(paths.len() / 2);
        hash(root, a, ids)?;
        hash(root, b, ids)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// The id of `a.txt` with what `hashes` kept.
    fn id(dir: &Path, hashes: &mut Hashes) -> String {
        // A write in the same tick of the file system's clock would not count as settled.
        std::thread::sleep(Duration::from_millis(50));
        let path = OsStr::new("a.txt");
        let mut out = contents(dir, vec![path], hashes, Duration::ZERO).unwrap();
        out.remove(path).unwrap().1
    }

    #[test]
    fn a_kept_hash_ends_with_any_write_whatever_the_file_looks_like() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        git::raw(dir, &["init", "-q"], false, READ_TIMEOUT).unwrap();
        let file = dir.join("a.txt");
        fs::write(&file, "one").unwrap();
        let time = fs::metadata(&file).unwrap().modified().unwrap();
        let mut hashes = Hashes::default();
        let one = id(dir, &mut hashes);

        // An untouched file is not read again: what was kept is given back.
        let kept = hashes.0.get_mut(OsStr::new("a.txt")).expect("kept");
        kept.1 = "kept".to_owned();
        assert_eq!(id(dir, &mut hashes), "kept");

        // The same length and the same modification time.
        let back = |path: &Path| {
            let file = fs::File::options().write(true).open(path).unwrap();
            file.set_modified(time).unwrap();
        };
        fs::write(&file, "two").unwrap();
        back(&file);
        assert_eq!(fs::metadata(&file).unwrap().modified().unwrap(), time);
        let two = id(dir, &mut hashes);
        assert!(two != one && two != "kept");

        // Another file in its place.
        let other = dir.join("b.txt");
        fs::write(&other, "six").unwrap();
        back(&other);
        fs::remove_file(&file).unwrap();
        fs::rename(&other, &file).unwrap();
        let six = id(dir, &mut hashes);
        assert!(six != two && six != "kept");
        fs::write(&file, "one").unwrap();
        assert_eq!(id(dir, &mut hashes), one);
    }

    #[test]
    fn a_file_just_written_is_not_kept() {
        let dir = tempfile::tempdir().unwrap();
        git::raw(dir.path(), &["init", "-q"], false, READ_TIMEOUT).unwrap();
        let file = dir.path().join("a.txt");
        fs::write(&file, "one").unwrap();
        // An old modification time does not make it an old file.
        let hour_ago = SystemTime::now() - Duration::from_secs(3600);
        let open = fs::File::options().write(true).open(&file).unwrap();
        open.set_modified(hour_ago).unwrap();
        drop(open);
        let mut hashes = Hashes::default();
        let path = OsStr::new("a.txt");
        let minute = Duration::from_secs(60);
        contents(dir.path(), vec![path], &mut hashes, minute).unwrap();
        assert!(hashes.0.is_empty());
    }
}
