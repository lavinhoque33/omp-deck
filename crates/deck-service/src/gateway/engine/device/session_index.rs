use std::borrow::Cow;
use std::sync::{Arc, Mutex, Weak};

use deck_core::inventory::StatsCache;
use deck_core::sessions::ProjectGroup;
use deck_remote::api::{self, Feed, FeedValue};

use super::{DeviceOut, Engine, FeedState, count, cut, fit_feed, project_id, session_summary};
use crate::gateway::engine::lock;

/// The order and cached model labels shared by all devices for one watcher snapshot. Keep
/// indexes into the snapshot, not copies of its entries or paths. The watcher owns the data.
#[derive(Default)]
pub(super) struct Index {
    source: Weak<Vec<ProjectGroup>>,
    generation: u64,
    projects: Vec<(String, usize)>,
    order: Vec<(usize, usize)>,
    models: Vec<(usize, String)>,
    models_dirty: bool,
}

impl Index {
    fn update(&mut self, groups: &Arc<Vec<ProjectGroup>>, stats: &Mutex<StatsCache>) {
        let changed = self.source.as_ptr() != Arc::as_ptr(groups);
        if changed {
            self.reorder(groups);
        }
        if !std::mem::take(&mut self.models_dirty) && !changed {
            return;
        }
        // Freeze the already-cached model labels so pages agree with their revision. Neither
        // this feed nor its subscriptions request inventory or compute session statistics.
        let stats = lock(stats);
        let models = self
            .order
            .iter()
            .enumerate()
            .filter_map(|(offset, &(project, session))| {
                let group = &groups[self.projects[project].1];
                let model = stats.get(&group.sessions[session].path)?.models.first()?;
                let label = if model.len() > api::MAX_MODEL_PREF {
                    Cow::Owned(cut(model, api::MAX_MODEL_PREF))
                } else {
                    Cow::Borrowed(model.as_str())
                };
                Some((offset, label))
            });
        if changed
            || !models.clone().eq(self
                .models
                .iter()
                .map(|(i, m)| (*i, Cow::Borrowed(m.as_str()))))
        {
            self.models = models
                .map(|(offset, label)| (offset, label.into_owned()))
                .collect();
            self.generation += 1;
        }
    }

    fn reorder(&mut self, groups: &Arc<Vec<ProjectGroup>>) {
        self.source = Arc::downgrade(groups);
        self.projects.clear();
        self.projects.extend(
            groups
                .iter()
                .enumerate()
                .map(|(i, g)| (project_id(&g.cwd), i)),
        );
        self.projects.sort_unstable_by(|(a, i), (b, j)| {
            a.cmp(b).then_with(|| groups[*i].cwd.cmp(&groups[*j].cwd))
        });
        self.order.clear();
        for (project, (_, group)) in self.projects.iter().enumerate() {
            let sessions = &groups[*group].sessions;
            let start = self.order.len();
            self.order.extend((0..sessions.len()).map(|i| (project, i)));
            self.order[start..].sort_unstable_by(|&(_, a), &(_, b)| {
                let (a, b) = (&sessions[a], &sessions[b]);
                a.id.cmp(&b.id).then_with(|| a.path.cmp(&b.path))
            });
        }
    }
}

impl Engine {
    pub(in crate::gateway::engine) fn session_index_models_changed(&mut self) {
        self.devices.session_index.models_dirty = true;
        self.s4_dirty(|f| matches!(f, Feed::SessionIndex { .. }));
    }

    pub(super) fn refresh_session_index(
        &mut self,
        feed: &Feed,
        offset: u32,
        st: &mut FeedState,
        out: &DeviceOut,
    ) {
        st.dirty = false;
        let Some(groups) = self.sessions_watch.latest() else {
            return;
        };
        let index = &mut self.devices.session_index;
        index.update(&groups, &self.stats);
        let version = index
            .generation
            .wrapping_add(self.bookmarks.pins_generation);
        if st.last == Some(version) {
            return;
        }
        let revision = format!("{}-{version}", self.epoch.to_hex());
        let start = (offset as usize).min(index.order.len());
        let mut models = index.models[index.models.partition_point(|(i, _)| *i < start)..]
            .iter()
            .peekable();
        let entries: Vec<_> = index.order[start..]
            .iter()
            .take(api::MAX_SESSION_INDEX_PAGE)
            .enumerate()
            .map(|(i, &(project, session))| {
                let (project, group) = &index.projects[project];
                let group = &groups[*group];
                let s = &group.sessions[session];
                let model = models
                    .next_if(|(at, _)| *at == start + i)
                    .map(|(_, m)| m.clone());
                api::SessionIndexEntry {
                    project: project.clone(),
                    display: group.display.clone(),
                    worktree: group.worktree.is_some(),
                    session: session_summary(s, self.bookmarks.pins.contains(&s.id)),
                    model,
                }
            })
            .collect();
        let total = count(index.order.len());
        if let Some(body) = fit_feed(feed, &entries, |entries, _| FeedValue::SessionIndex {
            offset,
            total,
            revision: revision.clone(),
            entries,
        }) {
            st.last = Some(version);
            out.feed(feed, body);
        }
    }
}
