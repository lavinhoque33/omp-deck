//! Running order for desktop session lists. Recency seeds each group; updates keep peers in place.
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use deck_core::mux::session_name_for;
use deck_service::gateway::running::RunningSnapshot;
use deck_service::status::TabStatus;

use crate::folder_scope;
use crate::tabs;

/// One live session of the section.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Row {
    /// The backend session name.
    pub(crate) name: String,
    /// Strip index of the tab showing it.
    pub(crate) tab: Option<usize>,
    /// `(group, session)` in the sessions snapshot: the session file it holds open.
    pub(crate) loc: Option<(usize, usize)>,
    /// The status it shows is `Busy` or `Attention` (omp is in a turn).
    active: bool,
    /// The gateway's recency instant (`RunningSnapshot::recent_of`).
    recent: Option<SystemTime>,
}

/// Whether a row showing `status` sorts with the sessions in a turn.
fn is_active(status: TabStatus) -> bool {
    matches!(status, TabStatus::Busy | TabStatus::Attention)
}

type Positions = HashMap<String, (bool, usize)>;

/// New turns and newly idle sessions lead their group. Busy ↔ attention is not a new turn.
fn order(rows: &mut [Row], positions: &Positions) {
    let previous = |row: &Row| {
        positions
            .get(&row.name)
            .and_then(|&(active, index)| (active == row.active).then_some(index))
    };
    rows.sort_by(|a, b| {
        b.active
            .cmp(&a.active)
            .then_with(|| previous(a).cmp(&previous(b)))
            .then(b.recent.cmp(&a.recent))
            .then_with(|| a.name.cmp(&b.name))
    });
}

/// `(sessions snapshot, scope, live sessions + tabs)`.
type Key = ((u64, usize), Option<PathBuf>, u64);

/// The rows, valid for one [`Key`] (the path lookups run once per change, not per frame).
#[derive(Default)]
pub(crate) struct RunningCache {
    key: Option<Key>,
    pub(crate) rows: Vec<Row>,
    /// Dock order before folder filtering: a worktree may be outside the scope of its primary.
    pub(crate) ranks: HashMap<(usize, usize), usize>,
    positions: Positions,
}

pub(crate) struct DockInput<'a> {
    pub groups: Option<&'a [deck_core::sessions::ProjectGroup]>,
    pub generation: u64,
    pub running: &'a RunningSnapshot,
    pub tabs: &'a [tabs::Tab],
    pub active_tab: usize,
    pub scope: Option<&'a Path>,
}

impl RunningCache {
    pub(crate) fn rank(&self, name: &str) -> Option<usize> {
        self.positions.get(name).map(|&(_, index)| index)
    }

    pub(crate) fn session_rank(
        &self,
        snap: &RunningSnapshot,
        id: &str,
        path: &Path,
    ) -> Option<usize> {
        if let Some(name) = snap.holder(path) {
            return self.rank(name);
        }
        let name = session_name_for(id);
        if snap.files_of(&name).is_empty() {
            self.rank(&name)
        } else {
            None
        }
    }

    pub(crate) fn sync_dock(&mut self, input: &DockInput<'_>) -> &[Row] {
        let key = (
            (
                input.generation,
                input.groups.map_or(0, |g| g.as_ptr() as usize),
            ),
            input.scope.map(Path::to_path_buf),
            fingerprint(input),
        );
        if self.key.as_ref() != Some(&key) {
            self.rows = build(input, &mut self.ranks, &mut self.positions);
            self.key = Some(key);
        }
        &self.rows
    }
}

/// What the rows depend on besides the sessions snapshot: which sessions live, hold which files,
/// are in a turn (order independent), and the tab strip's session names,
/// folders and turn flags. Allocates nothing: it runs every frame.
fn fingerprint(input: &DockInput<'_>) -> u64 {
    let snap = input.running;
    let live = snap.alive.iter().fold(0u64, |acc, name| {
        let mut h = DefaultHasher::new();
        name.hash(&mut h);
        snap.files_of(name).hash(&mut h);
        is_active(TabStatus::of(None, snap.activity_of(name), false)).hash(&mut h);
        acc.wrapping_add(h.finish())
    });
    let mut h = DefaultHasher::new();
    (live, snap.blind, input.tabs.len()).hash(&mut h);
    for t in input.tabs {
        t.mux_name().hash(&mut h);
        t.cwd.as_path().hash(&mut h);
        // The strip position only feeds the bell, never a turn.
        is_active(t.status(false)).hash(&mut h);
    }
    h.finish()
}

fn build(
    input: &DockInput<'_>,
    ranks: &mut HashMap<(usize, usize), usize>,
    positions: &mut Positions,
) -> Vec<Row> {
    ranks.clear();
    if input.running.blind || input.running.alive.is_empty() {
        positions.clear();
        return Vec::new();
    }
    let snap = input.running;
    let mut tab_of: HashMap<&str, usize> = HashMap::new();
    for (i, t) in input.tabs.iter().enumerate() {
        if let Some(name) = t.mux_name() {
            tab_of.entry(name).or_insert(i);
        }
    }
    let mut rows: Vec<Row> = snap
        .alive
        .iter()
        .map(|name| Row {
            name: name.clone(),
            tab: tab_of.get(name.as_str()).copied(),
            loc: None,
            active: false,
            recent: snap.recent_of(name),
        })
        .collect();
    if let Some(groups) = input.groups {
        // A session holds the files it has open; one that holds none (a fresh omp) is the
        // session of the id its canonical name is made from.
        let mut by_path: HashMap<&Path, usize> = HashMap::new();
        let mut by_name: HashMap<&str, usize> = HashMap::new();
        for (k, row) in rows.iter().enumerate() {
            let files = snap.files_of(&row.name);
            if files.is_empty() {
                by_name.insert(row.name.as_str(), k);
            }
            for f in files {
                by_path.entry(f.as_path()).or_insert(k);
            }
        }
        let mut found: Vec<Option<((usize, usize), SystemTime)>> = vec![None; rows.len()];
        for (gi, group) in groups.iter().enumerate() {
            for (si, e) in group.sessions.iter().enumerate() {
                let k = by_path.get(e.path.as_path()).copied().or_else(|| {
                    (!by_name.is_empty())
                        .then(|| by_name.get(session_name_for(&e.id).as_str()).copied())
                        .flatten()
                });
                if let Some(k) = k
                    && found[k].is_none_or(|(_, m)| e.modified > m)
                {
                    found[k] = Some(((gi, si), e.modified));
                }
            }
        }
        for (row, f) in rows.iter_mut().zip(found) {
            row.loc = f.map(|(loc, _)| loc);
        }
    }
    for row in &mut rows {
        row.active = is_active(row_status(input.tabs, input.active_tab, input.running, row));
    }
    order(&mut rows, positions);
    positions.retain(|name, _| snap.alive.contains(name));
    for (rank, row) in rows.iter().enumerate() {
        if let Some(previous) = positions.get_mut(&row.name) {
            *previous = (row.active, rank);
        } else {
            positions.insert(row.name.clone(), (row.active, rank));
        }
        if let Some(loc) = row.loc {
            ranks.entry(loc).or_insert(rank);
        }
    }
    if let Some(scope) = input.scope {
        rows.retain(|r| {
            let cwd = match (r.loc, input.groups) {
                (Some((g, s)), Some(groups)) => groups
                    .get(g)
                    .and_then(|g| g.sessions.get(s))
                    .map(|e| e.cwd.as_path()),
                _ => r
                    .tab
                    .and_then(|i| input.tabs.get(i))
                    .map(|t| t.cwd.as_path()),
            };
            cwd.is_some_and(|c| folder_scope::contains(scope, c))
        });
    }
    rows
}

fn row_status(
    tabs: &[tabs::Tab],
    active: usize,
    running: &RunningSnapshot,
    row: &Row,
) -> TabStatus {
    match row.tab.and_then(|i| tabs.get(i).map(|t| (i, t))) {
        Some((i, tab)) => tab.status(i == active),
        None => TabStatus::of(None, running.activity_of(&row.name), false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_service::statusfmt::Activity;
    use std::time::Duration;

    fn at(secs: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(secs)
    }

    fn row(name: &str, tab: Option<usize>, active: bool, recent: Option<u64>) -> Row {
        Row {
            name: name.to_owned(),
            tab,
            loc: None,
            active,
            recent: recent.map(at),
        }
    }

    fn names(rows: &[Row]) -> Vec<&str> {
        rows.iter().map(|r| r.name.as_str()).collect()
    }

    /// `alive` sessions (no files) with the given activities and recency instants.
    fn snapshot(
        alive: &[&str],
        activities: &[(&str, Activity)],
        recent: &[(&str, u64)],
    ) -> RunningSnapshot {
        RunningSnapshot::new(
            alive.iter().map(|n| (*n).to_owned()).collect(),
            HashMap::new(),
        )
        .with_activities(
            activities
                .iter()
                .map(|(n, a)| ((*n).to_owned(), *a))
                .collect(),
        )
        .with_recent(
            recent
                .iter()
                .map(|(n, s)| ((*n).to_owned(), at(*s)))
                .collect(),
        )
    }

    fn with_input<R>(running: &RunningSnapshot, f: impl FnOnce(&DockInput<'_>) -> R) -> R {
        f(&DockInput {
            groups: None,
            generation: 1,
            running,
            tabs: &[],
            active_tab: 0,
            scope: None,
        })
    }

    #[test]
    fn turns_first_regardless_of_tabs_then_newest_then_unknown_then_name() {
        let mut rows = vec![
            row("omp-tab-idle", Some(0), false, Some(500)),
            row("omp-idle-none", None, false, None),
            row("omp-busy-old", None, true, Some(10)),
            row("omp-idle-new", None, false, Some(900)),
            row("omp-ask-new", Some(1), true, Some(50)),
            row("omp-busy-none", None, true, None),
            row("omp-idle-b", None, false, Some(300)),
            row("omp-idle-a", None, false, Some(300)),
        ];
        order(&mut rows, &Positions::new());
        assert_eq!(
            names(&rows),
            [
                "omp-ask-new",
                "omp-busy-old",
                "omp-busy-none",
                "omp-idle-new",
                "omp-tab-idle",
                "omp-idle-a",
                "omp-idle-b",
                "omp-idle-none",
            ]
        );
    }

    #[test]
    fn only_group_changes_move_running_peers() {
        let idle = snapshot(
            &["omp-a", "omp-b", "omp-c"],
            &[("omp-a", Activity::Idle), ("omp-b", Activity::Busy)],
            &[("omp-a", 100), ("omp-b", 50), ("omp-c", 200)],
        );
        let mut cache = RunningCache::default();
        let before = with_input(&idle, |i| names(cache.sync_dock(i)).join(","));
        assert_eq!(before, "omp-b,omp-c,omp-a");

        // omp-a starts a turn: same sessions, no rescan, yet it joins the active group, newest.
        let turn = snapshot(
            &["omp-a", "omp-b", "omp-c"],
            &[("omp-a", Activity::Busy), ("omp-b", Activity::Busy)],
            &[("omp-a", 300), ("omp-b", 50), ("omp-c", 200)],
        );
        let after = with_input(&turn, |i| names(cache.sync_dock(i)).join(","));
        assert_eq!(after, "omp-a,omp-b,omp-c");

        // Both are still active. A new scan, a question and a later write cannot swap them.
        let update = snapshot(
            &["omp-b", "omp-a", "omp-c"],
            &[("omp-a", Activity::Busy), ("omp-b", Activity::Attention)],
            &[("omp-b", 900), ("omp-a", 300), ("omp-c", 200)],
        );
        with_input(&update, |i| {
            let input = DockInput {
                generation: 2,
                ..*i
            };
            assert_eq!(names(cache.sync_dock(&input)), ["omp-a", "omp-b", "omp-c"]);
        });
        // Finishing places a at the head of idle. Idle file writes cannot shuffle it back.
        let back = with_input(&idle, |i| names(cache.sync_dock(i)).join(","));
        assert_eq!(back, "omp-b,omp-a,omp-c");
        let wrote = snapshot(
            &["omp-a", "omp-b", "omp-c"],
            &[("omp-a", Activity::Idle), ("omp-b", Activity::Busy)],
            &[("omp-a", 100), ("omp-b", 50), ("omp-c", 400)],
        );
        let rows = with_input(&wrote, |i| names(cache.sync_dock(i)).join(","));
        assert_eq!(rows, "omp-b,omp-a,omp-c");
    }
}
