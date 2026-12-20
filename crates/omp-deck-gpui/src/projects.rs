use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fs,
    io::{self, ErrorKind},
    path::{Component, Path, PathBuf},
    sync::{Arc, Condvar, Mutex, PoisonError},
    time::Duration,
};

use deck_core::{
    config::config_dir,
    pins, platform,
    sessions::{ProjectGroup, SessionEntry, SessionsRoot},
    worktree,
};
use deck_service::{gateway::running::RunningSnapshot, statusfmt::Activity};

const INTERVAL: Duration = Duration::from_secs(4);

#[derive(Debug, PartialEq)]
pub(super) struct Project {
    pub(super) path: PathBuf,
    pub(super) name: String,
    pub(super) pinned: bool,
    pub(super) sessions: Vec<Entry>,
    pub(super) bookmarks: usize,
    pub(super) running: usize,
    pub(super) attention: usize,
}

/// Keep each sorted row tied to its immutable gateway snapshot. Projecting a
/// running-state change must not copy every prompt, title and path in the store.
pub(super) struct SessionRef {
    source: Arc<Vec<ProjectGroup>>,
    group: usize,
    index: usize,
}

impl std::ops::Deref for SessionRef {
    type Target = SessionEntry;

    fn deref(&self) -> &Self::Target {
        &self.source[self.group].sessions[self.index]
    }
}

impl std::fmt::Debug for SessionRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(&**self, f)
    }
}

impl PartialEq for SessionRef {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(&**self, &**other) || **self == **other
    }
}

#[derive(Debug, PartialEq)]
pub(super) struct Entry {
    pub(super) session: SessionRef,
    pub(super) bookmarked: bool,
    pub(super) running: bool,
    pub(super) activity: Activity,
    pub(super) branch: Option<String>,
    pub(super) tree: Option<Arc<worktree::Worktree>>,
}

type Snapshot = Arc<Vec<Project>>;

#[derive(Default)]
struct Projection {
    scope: Option<PathBuf>,
    removed: BTreeMap<PathBuf, deck_core::config::RemovedWorktree>,
    rank: HashMap<(usize, usize), usize>,
}

#[derive(Default)]
struct State {
    latest: Option<Snapshot>,
    source: Option<(Arc<Vec<ProjectGroup>>, Arc<RunningSnapshot>, u64)>,
    attached: Arc<Vec<PathBuf>>,
    projection: Arc<Projection>,
    root_exists: bool,
    error: Option<String>,
    refresh: bool,
    toggles: BTreeSet<PathBuf>,
    stop: bool,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}

pub(super) struct Projects {
    shared: Arc<Shared>,
}

impl Projects {
    pub(super) fn spawn(root: SessionsRoot, wake: impl Fn() + Send + 'static) -> Self {
        let shared = Arc::new(Shared::default());
        let worker = Arc::clone(&shared);
        if let Err(error) = std::thread::Builder::new()
            .name("gpui-project-index".into())
            .spawn(move || index(root, &worker, &wake))
        {
            shared
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .error = Some(format!("Could not start project index: {error}"));
        }
        Self { shared }
    }

    pub(super) fn publish(
        &self,
        groups: Arc<Vec<ProjectGroup>>,
        running: Arc<RunningSnapshot>,
        revision: u64,
        tabs: &[desktop::NativeTab],
        tabs_changed: bool,
        desktop: &desktop::Desktop,
    ) {
        let mut state = self
            .shared
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        // A live tab already knows its file even before the backend publishes
        // its first breadcrumb. Retain only paths, not the whole tab snapshot.
        let paths = tabs
            .iter()
            .filter(|t| !t.exited)
            .filter_map(|t| t.path.as_ref());
        let attached_changed =
            (tabs_changed || state.source.is_none()) && !paths.clone().eq(state.attached.iter());
        if attached_changed {
            let attached = Arc::make_mut(&mut state.attached);
            attached.clear();
            attached.extend(paths.cloned());
        }
        let removed = &desktop.preferences().removed_worktrees;
        let projection_changed = state.projection.scope.as_deref() != desktop.folder()
            || &state.projection.removed != removed
            || &state.projection.rank != desktop.dock_ranks();
        if state.source.as_ref().is_some_and(|(old, live, r)| {
            !attached_changed
                && !projection_changed
                && Arc::ptr_eq(old, &groups)
                && Arc::ptr_eq(live, &running)
                && *r == revision
        }) {
            return;
        }
        if projection_changed {
            state.projection = Arc::new(Projection {
                scope: desktop.folder().map(Path::to_owned),
                removed: removed.clone(),
                rank: desktop.dock_ranks().clone(),
            });
        }
        state.source = Some((groups, running, revision));
        state.refresh = true;
        self.shared.changed.notify_one();
    }

    pub(super) fn latest(&self) -> Option<Arc<Vec<Project>>> {
        self.shared
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .latest
            .clone()
    }

    pub(super) fn root_exists(&self) -> bool {
        self.shared
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .root_exists
    }

    pub(super) fn error(&self) -> Option<String> {
        self.shared
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .error
            .clone()
    }

    pub(super) fn refresh_now(&self) {
        self.shared
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .refresh = true;
        self.shared.changed.notify_one();
    }

    pub(super) fn toggle_pin(&self, path: PathBuf) {
        let mut state = self
            .shared
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if !state
            .latest
            .as_ref()
            .is_some_and(|projects| projects.iter().any(|p| p.path == path))
        {
            return;
        }
        if !state.toggles.remove(&path) {
            state.toggles.insert(path);
        }
        // Keep a refresh pending even when two clicks cancel out while scanning.
        state.refresh = true;
        drop(state);
        self.shared.changed.notify_one();
    }
}

impl Drop for Projects {
    fn drop(&mut self) {
        // A filesystem or backend query may still be in progress. Never join on the UI thread.
        self.shared
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .stop = true;
        self.shared.changed.notify_one();
    }
}

fn index(root: SessionsRoot, shared: &Shared, wake: &dyn Fn()) {
    let agent_dir = root.agent_dir();
    let config = config_dir();
    let preference = config.join("gpui-preview-project-pins.json");
    let mut favorites = BTreeSet::new();
    let mut toggles = BTreeSet::new();
    let mut save_error = None;
    let mut previous: Option<Snapshot> = None;
    let mut indexed = std::sync::Weak::new();
    let mut previous_live = HashMap::new();
    let mut previous_projection = std::sync::Weak::new();
    let mut previous_pins = HashSet::new();
    let mut previous_favorites = BTreeSet::new();

    loop {
        let ((groups, running, _), attached, projection) = {
            let state = shared
                .changed
                .wait_while(
                    shared.state.lock().unwrap_or_else(PoisonError::into_inner),
                    |s| !s.stop && s.source.is_none(),
                )
                .unwrap_or_else(PoisonError::into_inner);
            if state.stop {
                return;
            }
            let Some(source) = state.source.clone() else {
                return;
            };
            (source, state.attached.clone(), state.projection.clone())
        };
        let read_error = match read_favorites(&preference) {
            Ok(saved) => {
                favorites = saved;
                if !toggles.is_empty() {
                    flip(&mut favorites, &toggles);
                    save_error = save_favorites(&preference, &root, &favorites)
                        .err()
                        .map(|e| format!("Could not save project favorites: {e}"));
                    if save_error.is_some() {
                        flip(&mut favorites, &toggles);
                    }
                }
                None
            }
            Err(e) => Some(format!("Could not read project favorites: {e}")),
        };

        let (root_exists, root_error) = match fs::read_dir(&root.path) {
            Ok(_) => (true, None),
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
                (false, None)
            }
            Err(e) => (
                root.exists(),
                Some(format!(
                    "Could not read sessions at {}: {e}",
                    root.path.display()
                )),
            ),
        };
        let mut live = HashMap::new();
        let bookmarks = pins::read(&agent_dir);
        let canonical = fs::canonicalize(&root.path).ok();
        extend_live(
            &mut live,
            &root.path,
            canonical.as_deref(),
            &running.files,
            |name| running.activity_of(name),
        );
        // A newly started or detached host may not yet report an open file. The dock
        // already resolved its canonical session id; give that row the same live status.
        for &(group, index) in projection.rank.keys() {
            let session = &groups[group].sessions[index];
            if !live.contains_key(&session.path) {
                let name = deck_core::mux::session_name_for(&session.id);
                live.insert(session.path.clone(), running.activity_of(&name));
            }
        }
        for path in attached.iter() {
            if !live.contains_key(path) {
                live.insert(path.clone(), Activity::Unknown);
            }
        }
        // Even equal projected rows can hold an obsolete, full store snapshot.
        let same_source = indexed.ptr_eq(&Arc::downgrade(&groups));
        let projects = if same_source
            && live == previous_live
            && previous_projection.ptr_eq(&Arc::downgrade(&projection))
            && favorites == previous_favorites
            && bookmarks == previous_pins
        {
            None
        } else {
            indexed = Arc::downgrade(&groups);
            previous_live = live;
            previous_projection = Arc::downgrade(&projection);
            previous_pins = bookmarks;
            previous_favorites.clone_from(&favorites);
            Some(build_projects(
                &groups,
                &projection,
                &favorites,
                &previous_pins,
                &previous_live,
            ))
            .filter(|projects| !same_source || previous.as_deref() != Some(projects))
        };
        let error = read_error.or_else(|| save_error.clone()).or(root_error);
        let mut state = shared.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.stop {
            return;
        }
        let changed =
            projects.is_some() || state.root_exists != root_exists || state.error != error;
        let retired = if let Some(projects) = projects {
            let snapshot = Arc::new(projects);
            previous = Some(Arc::clone(&snapshot));
            state.latest.replace(snapshot)
        } else {
            None
        };
        state.root_exists = root_exists;
        state.error = error;
        drop(state);
        drop(retired);
        if changed {
            wake();
        }

        let (mut state, _) = shared
            .changed
            .wait_timeout_while(
                shared.state.lock().unwrap_or_else(PoisonError::into_inner),
                INTERVAL,
                |state| !state.stop && !state.refresh,
            )
            .unwrap_or_else(PoisonError::into_inner);
        if state.stop {
            return;
        }
        state.refresh = false;
        toggles = std::mem::take(&mut state.toggles);
    }
}

fn flip(favorites: &mut BTreeSet<PathBuf>, toggles: &BTreeSet<PathBuf>) {
    for path in toggles {
        if !favorites.remove(path) {
            favorites.insert(path.clone());
        }
    }
}

fn read_favorites(path: &Path) -> io::Result<BTreeSet<PathBuf>> {
    if !path.is_absolute() {
        return Err(io::Error::other("no user app configuration directory"));
    }
    match fs::read(path) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(BTreeSet::new()),
        Err(e) => Err(e),
    }
}

// Resolve existing ancestors as well, so a symlinked config directory cannot redirect a write
// into the selected or real session stores, including when the config subdirectory is absent.
fn resolved_location(path: &Path) -> PathBuf {
    if let Ok(resolved) = fs::canonicalize(path) {
        return platform::strip_verbatim(resolved);
    }
    let mut location = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                location.pop();
            }
            Component::Normal(part) => {
                location.push(part);
                if let Ok(resolved) = fs::canonicalize(&location) {
                    location = platform::strip_verbatim(resolved);
                }
            }
            other => location.push(other),
        }
    }
    location
}

fn save_favorites(
    path: &Path,
    selected: &SessionsRoot,
    pins: &BTreeSet<PathBuf>,
) -> io::Result<()> {
    let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(io::Error::other("invalid project favorites path"));
    };
    if !dir.is_absolute() {
        return Err(io::Error::other("no user app configuration directory"));
    }
    let dir = resolved_location(dir);
    let configured = SessionsRoot::resolve();
    let standard = platform::home_or_root().join(".omp").join("agent");
    for store in [
        selected.path.clone(),
        selected.agent_dir().join("blobs"),
        configured.agent_dir().join("blobs"),
        configured.path,
        standard.join("sessions"),
        standard.join("blobs"),
    ] {
        if dir.starts_with(resolved_location(&store)) {
            return Err(io::Error::other(
                "app configuration directory is inside a session store",
            ));
        }
    }
    fs::create_dir_all(&dir)?;
    let tmp = tempfile::NamedTempFile::new_in(&dir)?;
    serde_json::to_writer(tmp.as_file(), pins)?;
    tmp.persist(dir.join(name))?;
    Ok(())
}

/// Only files actually held by a live backend count. Guessing by mux name can mark a session
/// from another store as live, or keep the old session marked live after `/resume`.
fn extend_live(
    live: &mut HashMap<PathBuf, Activity>,
    root: &Path,
    canonical_root: Option<&Path>,
    files: &HashMap<String, Vec<PathBuf>>,
    activity_of: impl Fn(&str) -> Activity,
) {
    for (name, paths) in files {
        let activity = activity_of(name);
        for mut path in paths.iter().cloned() {
            match path.parent().and_then(Path::parent) {
                Some(store) if store == root => {}
                Some(store) if Some(store) == canonical_root => {
                    if let Ok(relative) = path.strip_prefix(store) {
                        path = root.join(relative);
                    }
                }
                _ => continue,
            }
            // Several holders can resolve to the same canonical file.
            let current = live.entry(path).or_insert(Activity::Unknown);
            if activity == Activity::Attention
                || (*current != Activity::Attention && activity.is_busy())
                || *current == Activity::Unknown
            {
                *current = activity;
            }
        }
    }
}

fn build_projects(
    groups: &Arc<Vec<ProjectGroup>>,
    projection: &Projection,
    favorites: &BTreeSet<PathBuf>,
    bookmarks: &HashSet<String>,
    live: &HashMap<PathBuf, Activity>,
) -> Vec<Project> {
    let mut projects = Vec::new();
    for family in
        desktop::project_families(groups, projection.scope.as_deref(), &projection.removed)
    {
        let path = family.group(groups).cwd.clone();
        let mut project = Project {
            name: path
                .file_name()
                .unwrap_or(path.as_os_str())
                .to_string_lossy()
                .into_owned(),
            pinned: favorites.contains(&path),
            path,
            sessions: Vec::with_capacity(family.rows.len()),
            bookmarks: 0,
            running: 0,
            attention: 0,
        };
        let mut rows = family.rows;
        rows.sort_by_key(|r| {
            let s = &groups[r.group].sessions[r.session];
            (
                !bookmarks.contains(&s.id),
                !live.contains_key(&s.path),
                projection
                    .rank
                    .get(&(r.group, r.session))
                    .copied()
                    .unwrap_or(usize::MAX),
            )
        });
        let mut trees = HashMap::new();
        for r in rows {
            let group = &groups[r.group];
            let session = &group.sessions[r.session];
            let tree = group
                .worktree
                .as_ref()
                .map(|w| Arc::clone(trees.entry(r.group).or_insert_with(|| Arc::new(w.clone()))));
            let branch = group
                .worktree
                .as_ref()
                .and_then(|w| w.branch.clone())
                .or_else(|| {
                    projection
                        .removed
                        .get(&group.cwd)
                        .and_then(|w| w.branch.clone())
                });
            let bookmarked = bookmarks.contains(&session.id);
            let status = live.get(&session.path);
            let running = status.is_some();
            let activity = status.copied().unwrap_or(Activity::Unknown);
            project.bookmarks += usize::from(bookmarked);
            project.running += usize::from(running);
            project.attention += usize::from(activity == Activity::Attention);
            project.sessions.push(Entry {
                session: SessionRef {
                    source: Arc::clone(groups),
                    group: r.group,
                    index: r.session,
                },
                bookmarked,
                running,
                activity,
                branch,
                tree,
            });
        }
        projects.push(project);
    }
    projects.sort_by_key(|p| !p.pinned);
    projects
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_core::sessions::Scanner;
    use std::time::UNIX_EPOCH;

    #[test]
    fn linked_checkout_sessions_fold_into_primary_without_losing_branch_or_cwd() {
        let dir = tempfile::tempdir().unwrap();
        let base = platform::strip_verbatim(dir.path().canonicalize().unwrap());
        let primary = base.join("project");
        let checkout = base.join("linked");
        let nested = checkout.join("subdir");
        let git = primary.join(".git");
        let linked_git = git.join("worktrees").join("linked");
        fs::create_dir_all(&linked_git).unwrap();
        fs::create_dir_all(&nested).unwrap();
        fs::write(git.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::write(linked_git.join("HEAD"), "ref: refs/heads/topic\n").unwrap();
        fs::write(linked_git.join("commondir"), "../..\n").unwrap();
        fs::write(
            checkout.join(".git"),
            format!("gitdir: {}\n", linked_git.display()),
        )
        .unwrap();
        let root = SessionsRoot::at(base.join("sessions"));
        let bucket = root.path.join("encoded-cwd");
        fs::create_dir_all(&bucket).unwrap();
        for (id, cwd) in [("base", &primary), ("linked", &nested), ("stub", &nested)] {
            let header = serde_json::json!({"type": "session", "id": id, "cwd": cwd});
            let title = serde_json::json!({"type": "title", "title": id});
            let body = if id == "stub" {
                format!("{header}\n")
            } else {
                format!("{header}\n{title}\n")
            };
            fs::write(bucket.join(format!("{id}.jsonl")), body).unwrap();
        }
        let groups = Arc::new(Scanner::new(root).scan());
        let scoped = build_projects(
            &groups,
            &Projection {
                scope: Some(checkout.clone()),
                ..Default::default()
            },
            &BTreeSet::new(),
            &HashSet::new(),
            &HashMap::new(),
        );
        assert_eq!(scoped.len(), 1);
        assert_eq!(scoped[0].path, nested);
        assert_eq!(scoped[0].sessions[0].tree.as_ref().unwrap().path, checkout);
        let projects = build_projects(
            &groups,
            &Projection::default(),
            &BTreeSet::from([primary.clone()]),
            &Default::default(),
            &HashMap::new(),
        );
        let [project] = projects.as_slice() else {
            panic!("expected one project: {projects:?}")
        };
        assert_eq!(project.path, primary);
        assert!(project.pinned);
        let sessions: BTreeMap<_, _> = project
            .sessions
            .iter()
            .map(|entry| {
                (
                    entry.session.id.as_str(),
                    (&entry.session.cwd, entry.branch.as_deref()),
                )
            })
            .collect();
        assert_eq!(
            sessions,
            BTreeMap::from([
                ("base", (&primary, None)),
                ("linked", (&nested, Some("topic")))
            ])
        );
    }

    #[test]
    fn live_attention_and_bookmarks_overlap_without_changing_sort_priority() {
        let base = tempfile::tempdir().unwrap();
        let root = base.path().join("sessions");
        let cwd = base.path().join("project");
        let path = |id| root.join("project").join(format!("{id}.jsonl"));
        let mut live = HashMap::new();
        extend_live(
            &mut live,
            &root,
            None,
            &HashMap::from([
                ("host".into(), vec![path("all")]),
                (
                    "tmux".into(),
                    vec![
                        path("attention"),
                        base.path().join("different/project/outside.jsonl"),
                    ],
                ),
                ("busy".into(), vec![path("busy"), path("all")]),
                ("idle".into(), vec![path("busy"), path("idle")]),
            ]),
            |name| match name {
                "busy" => Activity::Busy,
                "idle" => Activity::Idle,
                _ => Activity::Attention,
            },
        );
        assert!(!live.contains_key(&base.path().join("different/project/outside.jsonl")));
        let sessions = [
            ("newest", 5),
            ("bookmarked", 4),
            ("attention", 3),
            ("busy", 2),
            ("idle", 0),
            ("all", 1),
        ]
        .into_iter()
        .map(|(id, age)| SessionEntry {
            id: id.into(),
            path: path(id),
            cwd: cwd.clone(),
            title: Some(id.into()),
            first_prompt: None,
            modified: UNIX_EPOCH + Duration::from_secs(age),
        })
        .collect();
        let projects = build_projects(
            &Arc::new(vec![ProjectGroup {
                cwd,
                display: String::new(),
                sessions,
                worktree: None,
            }]),
            &Projection::default(),
            &BTreeSet::new(),
            &["bookmarked".into(), "all".into()].into(),
            &live,
        );
        let project = &projects[0];
        assert_eq!(
            (project.bookmarks, project.running, project.attention),
            (2, 4, 2)
        );
        assert_eq!(
            project
                .sessions
                .iter()
                .map(|e| (e.session.id.as_str(), e.bookmarked, e.running, e.activity))
                .collect::<Vec<_>>(),
            [
                ("all", true, true, Activity::Attention),
                ("bookmarked", true, false, Activity::Unknown),
                ("attention", false, true, Activity::Attention),
                ("busy", false, true, Activity::Busy),
                ("idle", false, true, Activity::Idle),
                ("newest", false, false, Activity::Unknown),
            ]
        );
    }
}
