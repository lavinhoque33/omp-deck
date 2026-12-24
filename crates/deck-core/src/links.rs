//! `omp-deck://session/<id>`: a link to one omp session on this computer, for notes and other
//! sessions. It carries the session's id and nothing else (no path, no command), so a link from
//! anywhere can at most show a session that is already here.

use std::io;
use std::path::Path;

pub const SCHEME: &str = "omp-deck";
/// What a session link starts with.
pub const SESSION: &str = "omp-deck://session/";

/// The link of the session `id`; `None` for an id [`session_of`] would refuse.
pub fn session_link(id: &str) -> Option<String> {
    is_id(id).then(|| format!("{SESSION}{id}"))
}

/// The session a link names, `None` for anything but a well-formed session link.
pub fn session_of(link: &str) -> Option<&str> {
    let prefix = link.get(..SESSION.len())?;
    let id = &link[SESSION.len()..];
    // Browsers and launchers may add the slash and change the case of the scheme and host.
    let id = id.strip_suffix('/').unwrap_or(id);
    (prefix.eq_ignore_ascii_case(SESSION) && is_id(id)).then_some(id)
}

/// Whether the session file `file` belongs to the session `id`, by its name `<time>_<id>.jsonl`.
/// Only for a session the list does not know: the id in the file is what counts.
pub fn names(id: &str, file: &Path) -> bool {
    file.file_stem()
        .and_then(|stem| stem.to_str())
        .and_then(|stem| stem.strip_suffix(id))
        .is_some_and(|start| start.ends_with('_'))
}

/// Whether `arg` claims to be a link of ours, well-formed or not.
pub fn is_link(arg: &str) -> bool {
    arg.get(..SCHEME.len() + 1).is_some_and(|start| {
        start.ends_with(':') && start[..SCHEME.len()].eq_ignore_ascii_case(SCHEME)
    })
}

fn is_id(id: &str) -> bool {
    (8..=64).contains(&id.len())
        && id.starts_with(|c: char| c.is_ascii_alphanumeric())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Makes `program` what the desktop opens our links with, for this user. Does nothing when it
/// already is.
#[cfg(unix)]
pub fn register(program: &Path) -> io::Result<()> {
    let apps = dirs::data_dir()
        .ok_or_else(|| io::Error::other("no data directory"))?
        .join("applications");
    if !write_entry(&apps, program)? {
        return Ok(());
    }
    let quiet = |cmd: &str, args: &[&std::ffi::OsStr]| {
        crate::platform::no_window(&mut std::process::Command::new(cmd))
            .args(args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    };
    // The cache some desktops look handlers up in; those without the tool read the entry itself.
    quiet("update-desktop-database", &[apps.as_os_str()]);
    if quiet(
        "xdg-mime",
        &[
            "default".as_ref(),
            ENTRY.as_ref(),
            "x-scheme-handler/omp-deck".as_ref(),
        ],
    ) {
        Ok(())
    } else {
        // Registered again with the next link that is copied.
        let _ = std::fs::remove_file(apps.join(ENTRY));
        Err(io::Error::other("xdg-mime did not accept it"))
    }
}

#[cfg(unix)]
const ENTRY: &str = "omp-deck-link.desktop";

/// Whether the desktop entry had to be written.
#[cfg(unix)]
fn write_entry(apps: &Path, program: &Path) -> io::Result<bool> {
    let program = program
        .to_str()
        .filter(|p| !p.contains(['\n', '\r']))
        .ok_or_else(|| io::Error::other("the path of OmpDeck cannot be registered"))?;
    let mut exec = String::new();
    for c in program.chars() {
        match c {
            // Quoted for the command line, then escaped once more as the value of a key.
            '"' | '`' | '$' => exec.extend(['\\', '\\', c]),
            '\\' => exec.push_str("\\\\\\\\"),
            '%' => exec.push_str("%%"),
            c => exec.push(c),
        }
    }
    let entry = format!(
        "[Desktop Entry]\nType=Application\nName=OmpDeck session link\nExec=\"{exec}\" %u\n\
         Icon=omp-deck\nTerminal=false\nNoDisplay=true\nStartupNotify=true\n\
         MimeType=x-scheme-handler/{SCHEME};\n"
    );
    let file = apps.join(ENTRY);
    if std::fs::read_to_string(&file).is_ok_and(|old| old == entry) {
        return Ok(false);
    }
    std::fs::create_dir_all(apps)?;
    let mut new = tempfile::NamedTempFile::new_in(apps)?;
    io::Write::write_all(&mut new, entry.as_bytes())?;
    std::fs::set_permissions(
        new.path(),
        std::os::unix::fs::PermissionsExt::from_mode(0o644),
    )?;
    new.persist(file)?;
    Ok(true)
}

/// Makes `program` what Windows opens our links with, for this user.
#[cfg(windows)]
pub fn register(program: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    let set = |key: &str, name: Option<&str>, value: &std::ffi::OsStr| {
        crate::platform::set_user_registry(key, name, value)
    };
    if program
        .as_os_str()
        .encode_wide()
        .any(|c| c == u16::from(b'"'))
    {
        return Err(io::Error::other("the path of OmpDeck cannot be registered"));
    }
    let key = format!("Software\\Classes\\{SCHEME}");
    let mut command = std::ffi::OsString::from("\"");
    command.push(program);
    command.push("\" \"%1\"");
    set(&key, None, "URL:OmpDeck session".as_ref())?;
    set(&key, Some("URL Protocol"), "".as_ref())?;
    set(&format!("{key}\\shell\\open\\command"), None, &command)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "0199f0aa-1111-7222-8333-444455556666";

    #[test]
    fn only_a_session_id_is_taken_from_a_link() {
        let link = session_link(ID).unwrap();
        assert_eq!(link, format!("omp-deck://session/{ID}"));
        assert_eq!(session_of(&link), Some(ID));
        assert_eq!(session_of(&format!("OMP-DECK://Session/{ID}/")), Some(ID));
        for bad in [
            "omp-deck://session/",
            "omp-deck://session/short",
            "omp-deck://session/../../etc/passwd",
            "omp-deck://session/%2e%2e%2fetc%2fpasswd",
            "omp-deck://session/--folder=/tmp",
            "omp-deck://session/0199f0aa-1111?run=rm",
            "omp-deck://session/0199f0aa-1111 --sessions-root x",
            "omp-deck://run/0199f0aa-1111-7222",
            "https://session/0199f0aa-1111-7222",
            "ömp-deck://session/0199f0aa-1111",
            "",
        ] {
            assert_eq!(session_of(bad), None, "{bad}");
        }
        assert_eq!(session_link("a/../b-12345678"), None);
        assert!(is_link("omp-deck:x") && is_link("Omp-Deck://session/x"));
        assert!(!is_link("omp-deck") && !is_link("/home/omp-deck:x") && !is_link("é"));
    }

    #[test]
    fn a_file_is_known_by_the_whole_id_in_its_name() {
        let file = Path::new("/s/-p/2026-12-23T10-00-00-000Z_0199f0aa-1111-7222.jsonl");
        assert!(names("0199f0aa-1111-7222", file));
        assert!(!names("1111-7222", file));
        assert!(!names("0199f0aa-1111", file));
    }

    #[cfg(unix)]
    #[test]
    fn the_entry_names_the_program_and_is_written_once() {
        let dir = tempfile::tempdir().unwrap();
        let apps = dir.path().join("applications");
        assert!(write_entry(&apps, Path::new("/opt/a b/100% \"x\"$/omp-deck")).unwrap());
        assert!(!write_entry(&apps, Path::new("/opt/a b/100% \"x\"$/omp-deck")).unwrap());
        let entry = std::fs::read_to_string(apps.join(ENTRY)).unwrap();
        assert!(
            entry.contains("Exec=\"/opt/a b/100%% \\\\\"x\\\\\"\\\\$/omp-deck\" %u\n"),
            "{entry}"
        );
        // Another installation takes over.
        assert!(write_entry(&apps, Path::new("/usr/bin/omp-deck")).unwrap());
        assert!(write_entry(&apps, Path::new("/x\nExec=evil")).is_err());
    }
}
