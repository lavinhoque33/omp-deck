//! App-side glue for the Files panel: the text and the names of a project's files searched, and
//! one file read with what git calls changed in it. It follows the active tab's folder unless
//! the user keeps it on one. Files are only read, here on this computer.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use deck_core::source::{self, Find, Found, Listing, Marks, Text};

use super::App;

/// Typing goes on: the search waits this long for more.
const PAUSE: Duration = Duration::from_millis(160);
/// How often the shown file is looked at again.
const REREAD: Duration = Duration::from_secs(2);
/// A listing used for names is read again after this long.
const LISTED: Duration = Duration::from_secs(15);
/// Names shown at most.
const MAX_NAMES: usize = 400;

/// What the field at the top asks for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FilesQuery {
    /// File names instead of their contents.
    pub names: bool,
    pub find: Find,
}

/// A file whose name matches, and which of its characters do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Name {
    pub path: String,
    pub hits: Vec<usize>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Names {
    pub names: Vec<Name>,
    /// How many match in all.
    pub total: usize,
    /// The folder has more files than a listing takes.
    pub more: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Results {
    /// Nothing is asked for.
    #[default]
    Idle,
    Text(Found),
    Names(Names),
    Failed(String),
}

/// A line to go to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Jump {
    /// From 1.
    pub line: u32,
    /// Tells one jump from the next.
    pub nr: u64,
    /// The line was asked for, not only where the reader was.
    pub mark: bool,
}

/// The file on screen.
pub struct OpenFile {
    pub path: PathBuf,
    /// `path` below the panel's folder, else in full.
    pub name: String,
    /// `None` while it is read for the first time.
    pub text: Option<Result<Arc<Text>, String>>,
    pub marks: Marks,
    /// Changes with the text.
    pub turn: u64,
    pub jump: Option<Jump>,
}

/// What the Files panel shows.
#[derive(Default)]
pub struct FilesView {
    pub dir: PathBuf,
    /// Stays with `dir` whatever tab is active.
    pub pinned: bool,
    pub query: FilesQuery,
    pub results: Results,
    /// Changes with the results.
    pub results_turn: u64,
    /// A search is on its way; the results are still those of the one before.
    pub searching: bool,
    pub file: Option<OpenFile>,
    /// The file is on screen, not the results.
    pub reading: bool,
    /// Changes when the user asks for the search field.
    pub seek: u64,
}

/// One search, as it was asked for.
struct Search {
    dir: PathBuf,
    query: FilesQuery,
    listing: Option<Arc<Listing>>,
    /// Set once something else is asked for, or another folder.
    cancel: Arc<AtomicBool>,
}

/// The results, and the folder's listing if it was read anew for them.
type Searched = (Results, Option<(PathBuf, Arc<Listing>)>);

impl Search {
    /// Blocks. `None`: it was called off.
    fn run(self) -> Option<Searched> {
        let Self {
            dir,
            query: FilesQuery {
                names: by_name,
                find,
            },
            listing,
            cancel,
        } = self;
        if !by_name {
            std::thread::sleep(PAUSE);
        }
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let done = if by_name {
            let listed = listing.is_none();
            let listing = listing.unwrap_or_else(|| Arc::new(source::list(&dir, &cancel)));
            let found = names(&listing, &find.text, &cancel);
            (Results::Names(found), listed.then_some((dir, listing)))
        } else {
            let found = source::search(&dir, &find, &cancel);
            (found.map_or_else(Results::Failed, Results::Text), None)
        };
        (!cancel.load(Ordering::Relaxed)).then_some(done)
    }
}

/// What a folder had on screen, to come back to.
struct Left {
    query: FilesQuery,
    file: Option<(PathBuf, u32)>,
    reading: bool,
}

#[derive(Default)]
pub(super) struct FilesUi {
    pub(super) open: bool,
    hidden: bool,
    /// Counts what was asked, for the turns of the view.
    asked: u64,
    /// Calls the search on its way off.
    cancel: Arc<AtomicBool>,
    /// The results are not those of `view.query` and nothing is on its way for it.
    stale: bool,
    listing: Option<(PathBuf, Instant, Arc<Listing>)>,
    /// The first line of the file on screen.
    at: u32,
    checking: bool,
    checked: Option<Instant>,
    left: HashMap<PathBuf, Left>,
    view: FilesView,
}

impl FilesUi {
    /// Shows `dir`: what is on screen for another folder is kept for the way back.
    fn retarget(&mut self, dir: PathBuf) -> bool {
        if self.view.dir == dir {
            return false;
        }
        let new = Self {
            asked: self.asked + 1,
            left: std::mem::take(&mut self.left),
            listing: self.listing.take(),
            open: self.open,
            hidden: self.hidden,
            view: FilesView {
                results_turn: self.view.results_turn + 1,
                seek: self.view.seek,
                ..FilesView::default()
            },
            ..Self::default()
        };
        let old = std::mem::replace(self, new);
        old.cancel.store(true, Ordering::Relaxed);
        if !old.view.dir.as_os_str().is_empty() {
            let left = Left {
                file: old.view.file.map(|f| (f.path, old.at)),
                query: old.view.query,
                reading: old.view.reading,
            };
            self.left.insert(old.view.dir, left);
        }
        if let Some(back) = self.left.remove(&dir) {
            self.stale = !back.query.find.text.is_empty();
            self.view.query = back.query;
            self.view.reading = back.reading;
            self.view.file = back
                .file
                .map(|(path, line)| self.opened(&dir, path, Some(line), false));
        }
        self.view.dir = dir;
        true
    }

    fn opened(&mut self, dir: &Path, path: PathBuf, line: Option<u32>, mark: bool) -> OpenFile {
        self.asked += 1;
        self.checked = None;
        OpenFile {
            name: name_in(dir, &path),
            jump: line.map(|line| Jump {
                line,
                nr: self.asked,
                mark,
            }),
            path,
            text: None,
            marks: Marks::default(),
            turn: self.asked,
        }
    }

    fn ask(&mut self, query: FilesQuery) {
        self.view.query = query;
        self.view.reading = false;
        self.stale = true;
    }

    /// Calls the search before off. `None`: nothing is asked for.
    fn begin_search(&mut self) -> Option<Search> {
        self.cancel.store(true, Ordering::Relaxed);
        let query = self.view.query.clone();
        if query.find.text.trim().is_empty() && !query.names {
            self.view.results = Results::Idle;
            self.view.results_turn += 1;
            self.view.searching = false;
            return None;
        }
        self.view.searching = true;
        self.cancel = Arc::new(AtomicBool::new(false));
        let dir = self.view.dir.clone();
        let listing = (self.listing.as_ref())
            .filter(|(of, at, _)| *of == dir && at.elapsed() < LISTED)
            .map(|(.., listing)| Arc::clone(listing));
        Some(Search {
            dir,
            query,
            listing,
            cancel: Arc::clone(&self.cancel),
        })
    }

    /// `cancel` is the one of the search that is `done`: it may have been called off after its
    /// last look, before this ran.
    fn finish_search(&mut self, cancel: &AtomicBool, done: Option<Searched>) {
        let Some((results, listed)) = done else {
            return;
        };
        if let Some((dir, listing)) = listed {
            self.listing = Some((dir, Instant::now(), listing));
        }
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        self.view.results = results;
        self.view.results_turn += 1;
        self.view.searching = false;
    }
}

fn name_in(dir: &Path, path: &Path) -> String {
    match path.strip_prefix(dir) {
        Ok(rest) if !rest.as_os_str().is_empty() => rest.to_string_lossy().replace('\\', "/"),
        _ => deck_core::sessions::abbreviate_home(path),
    }
}

/// The file a link in a text names, seen from `dir`: as it stands, else with `%20` for a space
/// and without the heading it goes to.
fn linked(dir: &Path, link: &str) -> Option<(PathBuf, Option<u32>)> {
    source::named(dir, link).or_else(|| {
        let link = String::from_utf8(super::percent_decoded(link)?).ok()?;
        source::named(dir, &link).or_else(|| source::named(dir, link.split('#').next()?))
    })
}

/// The files of `listing` whose name or path has `query`, best first. A line after the name
/// (`src/app.rs:12`) is not part of it.
fn names(listing: &Listing, query: &str, cancel: &AtomicBool) -> Names {
    let (query, _) = source::place(query);
    let query = query.trim_start_matches("./");
    if query.is_empty() {
        return Names {
            names: (listing.paths.iter().take(MAX_NAMES))
                .map(|path| Name {
                    path: path.clone(),
                    hits: Vec::new(),
                })
                .collect(),
            total: listing.paths.len(),
            more: listing.more,
        };
    }
    let mut found: Vec<(i32, usize, Vec<usize>)> = Vec::new();
    for (i, path) in listing.paths.iter().enumerate() {
        if i % 512 == 0 && cancel.load(Ordering::Relaxed) {
            break;
        }
        // The file's own name counts for more than the folders above it.
        let start = path.rfind('/').map_or(0, |at| at + 1);
        let own = crate::palette::fuzzy(query, &path[start..]).map(|m| {
            let before = path[..start].chars().count();
            (
                m.score + 40 - (path.len() - start) as i32 / 8,
                m.hits.into_iter().map(|h| h + before).collect(),
            )
        });
        let best = own.or_else(|| crate::palette::fuzzy(query, path).map(|m| (m.score, m.hits)));
        if let Some((score, hits)) = best {
            found.push((score, i, hits));
        }
    }
    let total = found.len();
    found.sort_by(|a, b| {
        let len = |i: usize| listing.paths[i].len();
        (b.0.cmp(&a.0))
            .then(len(a.1).cmp(&len(b.1)))
            .then(a.1.cmp(&b.1))
    });
    found.truncate(MAX_NAMES);
    Names {
        names: found
            .into_iter()
            .map(|(_, i, hits)| Name {
                path: listing.paths[i].clone(),
                hits,
            })
            .collect(),
        total,
        more: listing.more,
    }
}

impl App {
    /// The folder the panel shows: the one it is kept on, else the active tab's.
    fn files_target(&self) -> Option<PathBuf> {
        if self.files.view.pinned {
            return Some(self.files.view.dir.clone());
        }
        self.changes_available()
            .then(|| super::changes::target_of(self))
            .flatten()
            .map(|(_, dir)| dir)
    }

    pub(super) fn files_view(&self) -> Option<&FilesView> {
        let ui = &self.files;
        (ui.open && !self.dash.open && (ui.view.pinned || self.changes_available()))
            .then_some(&ui.view)
    }

    pub(super) fn toggle_files_panel(&mut self) {
        if self.files.open && !self.dash.open {
            self.files.open = false;
        } else {
            self.open_files_panel();
            self.files.view.seek += 1;
        }
        self.ctx.request_repaint();
    }

    fn open_files_panel(&mut self) {
        self.files.open = true;
        // One panel beside the conversation at a time, and none under the dashboard.
        self.changes.open = false;
        self.browser.open = false;
        self.close_dashboard();
        if let Some(dir) = self.files_target() {
            self.files.retarget(dir);
        }
        // The panel is drawn anew: back to where the file was read.
        let ui = &mut self.files;
        if let Some(file) = &mut ui.view.file {
            ui.asked += 1;
            file.jump = Some(Jump {
                line: ui.at,
                nr: ui.asked,
                mark: false,
            });
        }
        self.ctx.request_repaint();
    }

    /// Shows the search for file names or contents.
    pub(super) fn search_files(&mut self, names: bool) {
        self.open_files_panel();
        let mut query = self.files.view.query.clone();
        if query.names != names {
            query.names = names;
        }
        self.files.ask(query);
        self.files.view.seek += 1;
    }

    pub(super) fn files_query(&mut self, query: FilesQuery) {
        if self.files.view.query != query {
            self.files.ask(query);
            self.ctx.request_repaint();
        }
    }

    pub(super) fn files_pin(&mut self, pinned: bool) {
        self.files.view.pinned = pinned;
        self.ctx.request_repaint();
    }

    pub(super) fn files_hidden(&mut self, hidden: bool) {
        self.files.hidden = hidden;
    }

    /// Back to the results, or to the file they were left for.
    pub(super) fn files_reading(&mut self, reading: bool) {
        self.files.view.reading = reading && self.files.view.file.is_some();
        self.ctx.request_repaint();
    }

    /// The first line on screen of the shown file, for the way back to it.
    pub(super) fn files_at(&mut self, line: u32) {
        self.files.at = line;
    }

    /// Shows a file of the panel's folder at `line` (from 1).
    pub(super) fn files_show(&mut self, path: &str, line: Option<u32>) {
        let path = self.files.view.dir.join(path);
        self.show_file(path, line);
    }

    /// Shows any file in the panel.
    pub(super) fn show_file(&mut self, path: PathBuf, line: Option<u32>) {
        if !self.files.open || self.dash.open {
            self.open_files_panel();
        }
        let ui = &mut self.files;
        match &mut ui.view.file {
            Some(file) if file.path == path => {
                ui.asked += 1;
                ui.checked = None;
                if let Some(line) = line {
                    file.jump = Some(Jump {
                        line,
                        nr: ui.asked,
                        mark: true,
                    });
                }
            }
            _ => {
                let dir = ui.view.dir.clone();
                ui.view.file = Some(ui.opened(&dir, path, line, true));
            }
        }
        ui.view.reading = true;
        self.ctx.request_repaint();
    }

    /// Shows the file of a link: `file:///p/x.rs?line=12`, or a name seen from the active tab's
    /// folder like `docs/guide.md` or `src/app.rs#L12`.
    pub(super) fn show_file_link(&mut self, url: &str) {
        let Some(path) = super::chat_file_path(url) else {
            let dir = super::changes::target_of(self)
                .map_or_else(|| self.files.view.dir.clone(), |(_, dir)| dir);
            match linked(&dir, url) {
                Some((path, line)) => self.show_file(path, line),
                None => self
                    .toasts
                    .error(&self.ctx, format!("There is no file {url} in this project")),
            }
            return;
        };
        let line = url.split_once(['?', '#']).and_then(|(_, rest)| {
            rest.split(['?', '#', '&'])
                .find_map(|part| part.strip_prefix("line=").or(part.strip_prefix('L')))?
                .parse()
                .ok()
        });
        if path.is_dir() {
            self.open_folder(path);
        } else {
            self.show_file(path, line);
        }
    }

    /// Opens what the user typed as a place (`src/app.rs:12`); false when there is no such file.
    pub(super) fn files_go(&mut self, text: &str) -> bool {
        let dir = &self.files.view.dir;
        let text = match text.trim().strip_prefix("~/") {
            Some(rest) => (self.home.as_ref()).map(|home| home.join(rest).display().to_string()),
            None => None,
        }
        .unwrap_or_else(|| text.to_owned());
        let Some((path, line)) = source::named(dir, &text) else {
            return false;
        };
        self.show_file(path, line);
        true
    }

    /// Opens the shown file with the program the desktop has for it.
    pub(super) fn files_external(&mut self) {
        if let Some(path) = self.shown_file() {
            self.open_path(path);
        }
    }

    pub(super) fn files_reveal(&mut self) {
        if let Some(path) = self.shown_file() {
            self.gw.native(
                move || deck_core::platform::reveal(&path),
                |app, outcome| {
                    if let Err(e) = outcome {
                        app.toasts
                            .error(&app.ctx, format!("Could not open the folder: {e}"));
                    }
                },
            );
        }
    }

    pub(super) fn files_copy_path(&mut self) {
        if let Some(path) = self.shown_file() {
            self.copy_text(&path.display().to_string(), "path");
        }
    }

    fn shown_file(&self) -> Option<PathBuf> {
        Some(self.files.view.file.as_ref()?.path.clone())
    }

    /// Shows what changed in the open file, in the Changes panel.
    pub(super) fn files_changes(&mut self) {
        let Some(path) = self.shown_file() else {
            return;
        };
        self.open_changes_for_agent();
        self.changes.want = Some(path);
    }

    /// Per frame while the panel is open: follow the folder, search, and look at the file again.
    pub(super) fn drive_files(&mut self) {
        if self.files_view().is_none() || self.files.hidden {
            return;
        }
        if let Some(dir) = self.files_target() {
            self.files.retarget(dir);
        }
        if std::mem::take(&mut self.files.stale) {
            self.start_search();
        }
        self.check_file();
    }

    fn start_search(&mut self) {
        let Some(search) = self.files.begin_search() else {
            return;
        };
        let cancel = Arc::clone(&search.cancel);
        self.gw.native(
            move || search.run(),
            move |app, done| app.files.finish_search(&cancel, done),
        );
    }

    fn check_file(&mut self) {
        let ui = &mut self.files;
        let Some(file) = ui.view.file.as_ref().filter(|_| ui.view.reading) else {
            return;
        };
        if ui.checking {
            return;
        }
        if let Some(at) = ui.checked
            && let Some(rest) = REREAD.checked_sub(at.elapsed())
            && !rest.is_zero()
        {
            self.ctx.request_repaint_after(rest);
            return;
        }
        ui.checking = true;
        let path = file.path.clone();
        let known = match &file.text {
            Some(Ok(text)) => text.stamp,
            _ => None,
        };
        let work = move || {
            let same = known.is_some() && source::stamp(&path) == known;
            let text = (!same).then(|| source::read(&path).map_err(|e| e.to_string()));
            let marks = source::marks(&path);
            (path, text, marks)
        };
        self.gw.native(work, move |app, (path, text, marks)| {
            let ui = &mut app.files;
            ui.checking = false;
            let Some(file) = ui.view.file.as_mut().filter(|f| f.path == path) else {
                return;
            };
            ui.checked = Some(Instant::now());
            if file.marks != marks {
                file.marks = marks;
            }
            if let Some(text) = text {
                let text = text.map(Arc::new);
                if file.text.as_ref() != Some(&text) {
                    ui.asked += 1;
                    file.turn = ui.asked;
                }
                file.text = Some(text);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_in_an_answer_finds_its_file() {
        let dir = tempfile::tempdir().expect("dir");
        let dir = dir.path();
        std::fs::create_dir(dir.join("docs")).expect("docs");
        for name in ["docs/the guide.md", "docs/c#.md", "a.rs"] {
            std::fs::write(dir.join(name), "x").expect(name);
        }
        let to = |link: &str| linked(dir, link);
        let at = |name: &str, line| Some((dir.join(name), line));
        assert_eq!(to("a.rs"), at("a.rs", None));
        assert_eq!(to("a.rs#L12"), at("a.rs", Some(12)));
        assert_eq!(to("a.rs:12"), at("a.rs", Some(12)));
        assert_eq!(to("docs/the%20guide.md"), at("docs/the guide.md", None));
        assert_eq!(
            to("docs/the%20guide.md#some-part"),
            at("docs/the guide.md", None)
        );
        assert_eq!(to("docs/c#.md"), at("docs/c#.md", None));
        assert_eq!(to("docs/none.md"), None);
        assert_eq!(to("docs"), None);
        assert_eq!(to("a%2"), None);
    }

    #[test]
    fn the_files_own_name_decides_and_a_line_is_not_part_of_it() {
        let listing = Listing {
            paths: [
                "crates/files/tests/browser.rs",
                "crates/omp-deck/src/app/files.rs",
                "docs/files.md",
                "src/fine/lines.rs",
            ]
            .map(str::to_owned)
            .to_vec(),
            more: false,
        };
        let go = AtomicBool::new(false);
        let found = |q: &str| -> Vec<String> {
            let names = names(&listing, q, &go).names;
            names.into_iter().map(|n| n.path).collect()
        };
        assert_eq!(found("files.rs")[0], "crates/omp-deck/src/app/files.rs");
        assert_eq!(found("files.rs:120"), found("files.rs"));
        assert_eq!(found("./docs/files.md"), ["docs/files.md"]);
        assert_eq!(found("app/files")[0], "crates/omp-deck/src/app/files.rs");
        assert_eq!(found("").len(), 4);
        assert!(found("nothing like it").is_empty());
        let hits = &names(&listing, "files.md", &go).names[0].hits;
        assert_eq!(*hits, (5..13).collect::<Vec<_>>());
    }

    #[test]
    fn a_late_answer_never_replaces_what_was_asked_after_it() {
        let query = |text: &str| FilesQuery {
            names: false,
            find: Find {
                text: text.into(),
                ..Find::default()
            },
        };
        let answer = |text: &str| Some((Results::Failed(text.into()), None));
        let mut ui = FilesUi::default();
        ui.retarget(PathBuf::from("/a"));
        ui.ask(query("old"));
        let old = ui.begin_search().expect("old").cancel;
        // Its answer is already on the way to the window when something else is asked.
        ui.ask(query("new"));
        let new = ui.begin_search().expect("new").cancel;
        ui.finish_search(&old, answer("old"));
        assert_eq!(ui.view.results, Results::Idle);
        assert!(ui.view.searching);
        ui.finish_search(&new, answer("new"));
        assert_eq!(ui.view.results, Results::Failed("new".into()));
        assert!(!ui.view.searching);
        // The other way round.
        ui.finish_search(&old, answer("old"));
        assert_eq!(ui.view.results, Results::Failed("new".into()));

        // The user goes to another project and back while it is on the way.
        ui.ask(query("again"));
        let again = ui.begin_search().expect("again").cancel;
        ui.retarget(PathBuf::from("/b"));
        ui.finish_search(&again, answer("of a"));
        assert_eq!(ui.view.results, Results::Idle);
        ui.ask(query("again"));
        let there = ui.begin_search().expect("there").cancel;
        ui.finish_search(&again, answer("of a"));
        assert_eq!(ui.view.results, Results::Idle);
        ui.finish_search(&there, answer("of b"));
        assert_eq!(ui.view.results, Results::Failed("of b".into()));

        // The field was emptied.
        ui.ask(query("gone"));
        let gone = ui.begin_search().expect("gone").cancel;
        ui.ask(query(" "));
        assert!(ui.begin_search().is_none());
        ui.finish_search(&gone, answer("gone"));
        assert_eq!(ui.view.results, Results::Idle);
    }

    #[test]
    fn a_folder_comes_back_the_way_it_was_left() {
        let mut ui = FilesUi::default();
        ui.retarget(PathBuf::from("/a"));
        ui.ask(FilesQuery {
            names: false,
            find: Find {
                text: "x".into(),
                ..Find::default()
            },
        });
        ui.view.results = Results::Failed("old".into());
        let file = ui.opened(Path::new("/a"), PathBuf::from("/a/src/x.rs"), Some(3), true);
        assert_eq!(file.name, "src/x.rs");
        ui.view.file = Some(file);
        ui.view.reading = true;
        ui.at = 40;
        ui.stale = false;
        let cancel = Arc::clone(&ui.cancel);

        assert!(ui.retarget(PathBuf::from("/b")));
        assert!(cancel.load(Ordering::Relaxed));
        assert!(ui.view.file.is_none() && !ui.stale);
        assert_eq!(ui.view.query, FilesQuery::default());
        assert!(!ui.retarget(PathBuf::from("/b")));

        ui.retarget(PathBuf::from("/a"));
        assert_eq!(ui.view.query.find.text, "x");
        // Searched and read anew.
        assert!(ui.stale && ui.view.results == Results::Idle);
        let file = ui.view.file.as_ref().expect("file");
        assert!(ui.view.reading && file.text.is_none());
        assert!(file.jump.is_some_and(|j| j.line == 40 && !j.mark));
    }
}
