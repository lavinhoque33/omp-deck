//! Command-line parsing (std only).

use std::path::PathBuf;

use deck_core::links;
use deck_service::gateway::protocol::Split;

pub const HELP: &str = "\
OmpDeck — desktop wrapper for the omp coding-agent TUI

USAGE:
    omp-deck [OPTIONS] [FOLDER]
    omp-deck omp-deck://session/<id>

ARGS:
    [FOLDER]                Per-folder mode: show only the sessions of <FOLDER> (and below)
    omp-deck://session/<id> Show that session in the open window (or a new one)

OPTIONS:
    --folder <dir>          Same as the FOLDER argument
    --sessions-root <dir>   Read omp sessions from <dir> instead of the default store
    --activate <file>       Used by the OmpDeck gateway: open the session of a clicked
                            notification (the file is a private one-use ticket)
    --open <file>           Used by the OmpDeck gateway: open (or focus) the tab of that
                            session file
    --split none|right|down With --open: where the tab goes (default none: a tab of its own)
    --open-session <id>     Used by the OmpDeck gateway: show the session with this id
    --open-url <url>        Used by the OmpDeck gateway: open a link in the desktop browser
    -h, --help              Print this help

ENVIRONMENT:
    OMP_DECK_TMUX_SOCKET    tmux socket name for tests; only `omp-deck-test-…` names are
                            accepted (unset: the production `omp-deck`)
    OMP_DECK_HOST_NS        session-host namespace for tests; only `omp-deck-test-…` names
                            are accepted (unset: the production `omp-deck`)
";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Cli {
    pub sessions_root: Option<PathBuf>,
    /// Per-folder mode requested on the command line.
    pub folder: Option<PathBuf>,
    /// Set by the gateway when a notification was clicked with no window open: the private
    /// activation ticket to consume (see `deck_service::gateway::activation`).
    pub activate: Option<PathBuf>,
    /// Session file to open (or focus) once the window is up (`--open`).
    pub open: Option<PathBuf>,
    /// Where the `--open` tab goes (`--split`; unset: a tab of its own).
    pub split: Option<Split>,
    /// Session to show once the window is up, by its id (`--open-session`).
    pub open_session: Option<String>,
    /// Link to open in the desktop browser once the window is up (`--open-url`).
    pub open_url: Option<String>,
}

#[derive(Debug, PartialEq)]
pub enum Parsed {
    Run(Cli),
    /// Show this session (by id) in the window that is open, or a new one.
    Link(String),
    Help,
}

pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Parsed, String> {
    let args: Vec<String> = args.into_iter().collect();
    // Whoever made the link has no say in anything else: it stands alone or is refused.
    if let Some(link) = args.iter().find(|a| links::is_link(a)) {
        return match links::session_of(link) {
            Some(id) if args.len() == 1 => Ok(Parsed::Link(id.to_owned())),
            _ => Err("not a session link".to_owned()),
        };
    }
    let mut cli = Cli::default();
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        let (flag, inline) = match arg.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f.to_owned(), Some(v.to_owned())),
            _ => (arg.clone(), None),
        };
        let mut value = |name: &str| -> Result<String, String> {
            match inline.clone().or_else(|| it.next()) {
                Some(v) if !v.is_empty() => Ok(v),
                _ => Err(format!("{name} requires a value")),
            }
        };
        match flag.as_str() {
            "-h" | "--help" => return Ok(Parsed::Help),
            "--sessions-root" => cli.sessions_root = Some(PathBuf::from(value("--sessions-root")?)),
            "--folder" => cli.folder = Some(PathBuf::from(value("--folder")?)),
            "--activate" => cli.activate = Some(PathBuf::from(value("--activate")?)),
            "--open" => cli.open = Some(PathBuf::from(value("--open")?)),
            "--open-session" => {
                let id = value("--open-session")?;
                if links::session_link(&id).is_none() {
                    return Err("--open-session takes a session id".to_owned());
                }
                cli.open_session = Some(id);
            }
            "--open-url" => cli.open_url = Some(value("--open-url")?),
            "--split" => {
                let v = value("--split")?;
                cli.split = Some(match v.as_str() {
                    "none" => Split::None,
                    "right" => Split::Right,
                    "down" => Split::Down,
                    _ => return Err(format!("invalid --split value: {v} (none, right or down)")),
                });
            }
            _ if !arg.starts_with('-') => {
                if cli.folder.is_some() {
                    return Err(format!("unexpected extra argument: {arg}"));
                }
                cli.folder = Some(PathBuf::from(arg));
            }
            _ => return Err(format!("unknown argument: {arg}")),
        }
    }
    Ok(Parsed::Run(cli))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(args: &[&str]) -> Result<Parsed, String> {
        parse(args.iter().map(|s| s.to_string()))
    }

    #[test]
    fn sessions_root_forms() {
        for args in [&["--sessions-root", "/x"][..], &["--sessions-root=/x"][..]] {
            match p(args) {
                Ok(Parsed::Run(c)) => assert_eq!(c.sessions_root, Some(PathBuf::from("/x"))),
                other => panic!("{other:?}"),
            }
        }
    }

    #[test]
    fn folder_positional_and_flag() {
        for args in [&["/w"][..], &["--folder", "/w"][..], &["--folder=/w"][..]] {
            match p(args) {
                Ok(Parsed::Run(c)) => assert_eq!(c.folder, Some(PathBuf::from("/w"))),
                other => panic!("{other:?}"),
            }
        }
        assert!(p(&["/a", "/b"]).is_err());
        assert!(p(&["--folder"]).is_err());
    }

    #[test]
    fn help_and_errors() {
        assert_eq!(p(&["--help"]), Ok(Parsed::Help));
        assert!(p(&["--sessions-root"]).is_err());
        assert!(p(&["--bogus"]).is_err());
    }

    #[test]
    fn a_link_opens_a_session_and_brings_no_other_argument() {
        let id = "0199f0aa-1111-7222-8333-444455556666";
        let link = format!("omp-deck://session/{id}");
        assert_eq!(p(&[&link]), Ok(Parsed::Link(id.into())));
        for args in [
            &[&*link, "--sessions-root", "/evil"][..],
            &["--folder", "/x", &link],
            &["omp-deck://session/../x"],
            &["omp-deck:--folder=/x"],
        ] {
            assert!(p(args).is_err(), "{args:?}");
        }
        match p(&["--open-session", id]) {
            Ok(Parsed::Run(c)) => assert_eq!(c.open_session.as_deref(), Some(id)),
            other => panic!("{other:?}"),
        }
        assert!(p(&["--open-session", "../../x"]).is_err());
    }

    #[test]
    fn open_flags() {
        match p(&[
            "--open",
            "/s/a.jsonl",
            "--split=down",
            "--open-url",
            "https://x",
        ]) {
            Ok(Parsed::Run(c)) => {
                assert_eq!(c.open, Some(PathBuf::from("/s/a.jsonl")));
                assert_eq!(c.split, Some(Split::Down));
                assert_eq!(c.open_url.as_deref(), Some("https://x"));
            }
            other => panic!("{other:?}"),
        }
        assert!(p(&["--split", "up"]).is_err());
        assert!(p(&["--open"]).is_err());
    }
}
