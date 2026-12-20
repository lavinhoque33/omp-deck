//! Project desktop orchestration and agent definitions without accepting filesystem paths.
use super::{Canon, bad, count, cut, progress_view, project_id, resumable_session, status, views};
use crate::gateway::protocol::{Mutation, OrchFinish, OrchestrationView};
use deck_core::agent_defs::{self as defs, AgentSettings, Scope};
use deck_core::sessions::ProjectGroup;
use deck_remote::api::{self, AgentChange, ApiError, ReplyResult, Resp, TeamRow};
use std::collections::HashMap;
use std::path::PathBuf;

pub(super) fn rows(
    view: OrchestrationView,
    groups: &[ProjectGroup],
    canon: &Canon,
) -> Vec<TeamRow> {
    let session = |path: &std::path::Path| resumable_session(groups, path).map(str::to_owned);
    let mut rows = Vec::new();
    for entry in view.interrupted {
        rows.push(TeamRow::Interrupted {
            display: canon.display(&entry.worktree.path),
            reason: canon.scrub(&entry.reason),
        });
    }
    for plan in view.plans {
        rows.push(TeamRow::Plan {
            id: plan.id,
            opener: session(&plan.opener),
            steps: plan
                .tasks
                .into_iter()
                .map(|t| api::PlanStep {
                    title: t.title,
                    handle: t.handle,
                    after: t.after.into_iter().map(count).collect(),
                    state: format!("{:?}", t.state),
                    result: t.result,
                })
                .collect(),
        });
    }
    for w in view.watches {
        rows.push(TeamRow::Watch {
            id: w.id,
            watcher: w.watcher.title,
            watched: w.watched.title,
            session: session(&w.watched.session_path),
            next: w.next,
            background: w.background,
        });
    }
    let mut stack: Vec<_> = view.roots.into_iter().rev().map(|n| (0, n)).collect();
    while let Some((depth, n)) = stack.pop() {
        stack.extend(n.children.into_iter().rev().map(|c| (depth + 1, c)));
        let blocked = matches!(n.finish, Some(OrchFinish::Blocked { .. }));
        let finish = n.finish.map(|f| match f {
            OrchFinish::Queued { ahead } => format!("Queued · {ahead} ahead"),
            OrchFinish::Merging => "Merging".into(),
            OrchFinish::Blocked { reason } => format!("Blocked: {}", canon.scrub(&reason)),
            OrchFinish::Done { outcome } => canon.scrub(&outcome),
        });
        let risk = n.risk.unwrap_or_default();
        let cwd = n.worktree.as_ref().map_or(&n.cwd, |w| &w.path);
        rows.push(TeamRow::Session(Box::new(api::TeamSession {
            depth,
            handle: n.handle,
            session: session(&n.session_path),
            title: n.title,
            status: match status(n.status) {
                api::Status::Idle {} if n.busy => api::Status::Busy {},
                other => other,
            },
            live: n.live,
            model: n.model,
            thinking: n.thinking,
            progress: n.progress.as_ref().map(progress_view),
            report: n.last_report.map(|r| format!("{} · {}", r.kind, r.text)),
            result: n.result,
            decisions: count(n.decisions),
            cost: n.cost.filter(|c| c.is_finite()),
            project: groups
                .iter()
                .find(|g| canon.same(&g.cwd, cwd))
                .map(|g| project_id(&g.cwd)),
            branch: n.worktree.and_then(|w| w.branch),
            finish,
            blocked,
            overlap: risk.overlap,
            conflicts: risk.conflicts,
            warning: risk.warning.map(|s| canon.scrub(&s)),
        })));
    }
    rows
}

enum Target {
    Directory(PathBuf),
    Definition {
        name: String,
        file: Option<(PathBuf, String)>,
    },
}

/// Only the latest listing on this connection supplies edit targets and their revisions.
#[derive(Default)]
pub(super) struct Targets {
    entries: HashMap<String, Target>,
    settings: Option<AgentSettings>,
}

pub(super) fn catalog(mut catalog: defs::Catalog, canon: &Canon) -> (Targets, ReplyResult) {
    let mut tokens = super::dirs::DirTokens::default();
    let mut targets = Targets::default();
    let settings_error = match catalog.settings {
        Some(Ok(s)) => {
            targets.settings = Some(s);
            None
        }
        Some(Err(e)) => Some(canon.scrub(&e)),
        None => Some("Agent settings unavailable".into()),
    };
    let settings = targets.settings.as_ref();
    let roles: Vec<_> = settings
        .into_iter()
        .flat_map(|s| &s.roles)
        .take(128)
        .map(|(k, v)| format!("@{} = {}", cut(k, 128), cut(v, 512)))
        .collect();
    for root in catalog.bare_roots {
        catalog.dirs.push(defs::AgentDir {
            scope: Scope::Project,
            dir: root.join(defs::PROJECT_CONFIG_DIR).join(defs::AGENTS_DIR),
            root,
            agents: vec![],
            error: None,
        });
    }
    let mut dirs = Vec::new();
    let mut budget = api::MAX_REPLY / 2;
    let mut partial = false;
    for dir in catalog.dirs {
        let bundled = dir.scope == Scope::Bundled;
        let id = tokens.token(&dir.dir);
        let display = match dir.scope {
            Scope::Bundled => "Built-in".into(),
            Scope::User => "Personal".into(),
            Scope::Project => canon.display(&dir.root),
        };
        let mut row = api::AgentDirectory {
            id: id.clone(),
            scope: format!("{:?}", dir.scope),
            display,
            error: dir.error.map(|e| canon.scrub(&e)),
            agents: vec![],
        };
        if !bundled {
            targets.entries.insert(id, Target::Directory(dir.dir));
        }
        for a in dir.agents {
            let name = a.display_name();
            let id = tokens.token(&a.path);
            let item = api::AgentDefinition {
                id: id.clone(),
                description: a.description.unwrap_or_default(),
                model: a.model,
                thinking: a.thinking_level,
                prompt: (a.body.len() <= api::MAX_LAST_REPLY).then_some(a.body),
                issue: a.issue.map(|i| canon.scrub(&i.describe())),
                disabled: settings.is_some_and(|s| s.is_disabled(&name)),
                model_override: settings.and_then(|s| s.override_for(&name)),
                name: name.clone(),
            };
            let size = serde_json::to_vec(&item).map_or(usize::MAX, |b| b.len());
            if size > budget || targets.entries.len() >= 1024 {
                partial = true;
                continue;
            }
            budget -= size;
            targets.entries.insert(
                id,
                Target::Definition {
                    name,
                    file: (!bundled).then_some((a.path, a.revision)),
                },
            );
            row.agents.push(item);
        }
        dirs.push(row);
        if dirs.len() >= 256 {
            partial = true;
            break;
        }
    }
    let reply = views::fit_reply(&dirs, |dirs, truncated| Resp::AgentCatalog {
        dirs,
        roles: roles.clone(),
        settings_error: settings_error.clone(),
        truncated: truncated || partial,
    });
    (targets, reply)
}

impl Targets {
    pub(super) fn change(&mut self, id: &str, change: AgentChange) -> Result<Mutation, ApiError> {
        let stale = || bad("Reload Task agents before editing");
        let target = self.entries.get(id).ok_or_else(stale)?;
        let mutation = match (target, change) {
            (
                Target::Directory(dir),
                AgentChange::Create {
                    name,
                    description,
                    model,
                    body,
                },
            ) => Mutation::AgentCreate {
                dir: dir.clone(),
                agent: defs::NewAgent {
                    name,
                    description,
                    model,
                    body,
                },
            },
            (Target::Directory(dir), AgentChange::Customize { name }) => Mutation::AgentCustomize {
                dir: dir.clone(),
                name,
            },
            (Target::Definition { name, .. }, AgentChange::Enabled { on }) => Mutation::OmpSet {
                key: defs::DISABLED_KEY.into(),
                value: self
                    .settings
                    .as_ref()
                    .ok_or_else(stale)?
                    .disabled_with(name, !on),
            },
            (Target::Definition { name, .. }, AgentChange::Override { model }) => {
                Mutation::OmpSet {
                    key: defs::OVERRIDES_KEY.into(),
                    value: self
                        .settings
                        .as_ref()
                        .ok_or_else(stale)?
                        .overrides_with(name, model.as_deref()),
                }
            }
            (
                Target::Definition {
                    file: Some((path, revision)),
                    ..
                },
                action,
            ) => {
                let edit = match action {
                    AgentChange::Prompt { body } => defs::Edit::Body(body),
                    AgentChange::Model { model } => defs::Edit::Model(model),
                    AgentChange::Delete {} => {
                        return Ok(Mutation::AgentDelete {
                            path: path.clone(),
                            revision: revision.clone(),
                        });
                    }
                    _ => return Err(stale()),
                };
                Mutation::AgentEdit {
                    path: path.clone(),
                    revision: revision.clone(),
                    edit,
                }
            }
            _ => return Err(stale()),
        };
        if matches!(mutation, Mutation::OmpSet { .. }) {
            self.settings = None;
        }
        Ok(mutation)
    }
}
