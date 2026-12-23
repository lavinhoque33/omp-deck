//! Health → "Restart all idle": the sessions that still run an older control extension or session
//! host, one after another. The gateway asks omp to end each one ([`Mutation::RestartIdle`]), so
//! a session that is working, holds a draft or waits for something is left alone with the reason.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use deck_core::mux::MuxKind;
use deck_service::controller::SessionTarget;
use deck_service::gateway::protocol::{
    Answer, BackendRef, Done, HealthReport, LaunchSpec, Mutation, Query, SessionHealth, SessionRole,
};
use deck_service::statusfmt::Activity;

use super::{App, PendingConfirm};
use crate::confirm::Confirm;
use crate::settings_page::health;

/// A restarted omp needs a few seconds until its control extension answers; Health read earlier
/// would call it unconnected.
const CONNECT_WAIT: Duration = Duration::from_secs(30);
const CONNECT_POLL: Duration = Duration::from_secs(1);

/// A session as Health listed it.
pub(super) struct Item {
    label: String,
    path: PathBuf,
    mux: (MuxKind, String),
    target: Option<SessionTarget>,
}

#[derive(Default)]
pub(super) struct RestartIdle {
    queue: VecDeque<Item>,
    total: usize,
    restarted: Vec<Item>,
    /// All were asked; since when the restarted ones are given time to connect.
    settling: Option<Settling>,
    /// Label and reason.
    pub skipped: Vec<(String, String)>,
    pub running: bool,
}

struct Settling {
    since: Instant,
    /// `None`: the answer is on its way.
    ask_at: Option<Instant>,
}

impl RestartIdle {
    pub(super) fn progress(&self) -> Option<String> {
        self.running.then(|| match &self.settling {
            Some(_) => "Waiting for the restarted sessions to connect…".to_owned(),
            None => format!(
                "Restarting {} of {}…",
                self.total - self.queue.len(),
                self.total
            ),
        })
    }
}

/// A row "Restart…" helps: its extension or host differs from the gateway's.
pub(super) fn outdated(row: &SessionHealth, expected: &str, protocol: u32) -> bool {
    health::session_detail(row, expected, protocol).3
        && row.path.is_some()
        && matches!(row.backend, BackendRef::Mux { .. })
}

impl App {
    /// What "Restart all idle" would ask: outdated sessions with live control that are not known
    /// to be working or waiting.
    pub(super) fn idle_outdated(&self) -> Vec<Item> {
        let Some(gateway) = self.gw.gateway().filter(|g| {
            self.gw.is_up() && g.live_control && g.omp_found && !self.settings.health.pending
        }) else {
            return Vec::new();
        };
        let Some((report, expected)) = self
            .settings
            .health
            .result
            .as_ref()
            .and_then(|r| r.as_ref().ok())
            .zip(gateway.control_revision.as_deref())
        else {
            return Vec::new();
        };
        let controllers = self.gw.controllers();
        let idle = |target: &SessionTarget| {
            controllers
                .iter()
                .flat_map(|list| list.iter())
                .any(|c| &c.target == target && c.activity == Activity::Idle)
        };
        let HealthReport {
            sessions,
            host_protocol,
            ..
        } = report;
        sessions
            .iter()
            .filter(|row| {
                row.control.is_some()
                    && outdated(row, expected, *host_protocol)
                    && row.target.as_ref().is_none_or(idle)
            })
            .filter_map(|row| {
                let BackendRef::Mux { kind, name } = &row.backend else {
                    return None;
                };
                Some(Item {
                    label: row.label.clone(),
                    path: row.path.clone()?,
                    mux: (*kind, name.clone()),
                    target: row.target.clone(),
                })
            })
            .collect()
    }

    pub(super) fn request_restart_idle(&mut self) {
        let items = self.idle_outdated();
        if items.is_empty() || self.restart_idle.running {
            return;
        }
        let sessions = match items.len() {
            1 => "1 idle session".to_owned(),
            n => format!("{n} idle sessions"),
        };
        self.confirm = Some((
            Confirm {
                title: format!("Restart {sessions}?"),
                body: "omp ends each one and resumes the same conversation with the installed \
                       version, one after another. Eval variables are lost. A session that is \
                       working, holds a draft, waits for your answer or still has jobs or \
                       subagents is left alone."
                    .to_owned(),
                confirm_label: "Restart all".to_owned(),
                danger: false,
            },
            PendingConfirm::RestartIdle(items),
        ));
    }

    pub(super) fn execute_restart_idle(&mut self, items: Vec<Item>) {
        if self.restart_idle.running {
            return;
        }
        self.restart_idle = RestartIdle {
            total: items.len(),
            queue: items.into(),
            running: true,
            ..RestartIdle::default()
        };
        self.restart_next();
    }

    fn restart_next(&mut self) {
        let Some(item) = self.restart_idle.queue.pop_front() else {
            let now = Instant::now();
            self.restart_idle.settling = Some(Settling {
                since: now,
                ask_at: Some(now),
            });
            self.ctx.request_repaint();
            return;
        };
        self.restart_item(item);
    }

    /// Per frame: once the restarted sessions answer (or had their time), the run is over.
    pub(super) fn tick_restart_idle(&mut self) {
        let Some(settling) = &mut self.restart_idle.settling else {
            return;
        };
        let Some(at) = settling.ask_at else { return };
        let now = Instant::now();
        if now < at {
            self.ctx.request_repaint_after(at - now);
            return;
        }
        if self.restart_idle.restarted.is_empty() || now - settling.since >= CONNECT_WAIT {
            self.finish_restart_idle();
            return;
        }
        settling.ask_at = None;
        self.gw.query(Query::Health, |app, answer| {
            let run = &mut app.restart_idle;
            let connected = |item: &Item, row: &SessionHealth| {
                // A session without a tab is listed without its file.
                let named =
                    matches!(&row.backend, BackendRef::Mux { name, .. } if *name == item.mux.1);
                row.control.is_some() && (named || row.path.as_ref() == Some(&item.path))
            };
            let all = matches!(&answer, Ok(Answer::Health(report)) if run
                .restarted
                .iter()
                .all(|item| report.sessions.iter().any(|row| connected(item, row))));
            if all {
                app.finish_restart_idle();
            } else if let Some(settling) = &mut run.settling {
                settling.ask_at = Some(Instant::now() + CONNECT_POLL);
                app.ctx.request_repaint_after(CONNECT_POLL);
            }
        });
    }

    fn finish_restart_idle(&mut self) {
        let run = &mut self.restart_idle;
        run.running = false;
        run.settling = None;
        let left = run.skipped.len();
        let restarted = match run.restarted.len() {
            1 => "Restarted 1 session".to_owned(),
            n => format!("Restarted {n} sessions"),
        };
        if left == 0 {
            self.toasts.success(&self.ctx, restarted);
        } else {
            self.toasts.info(
                &self.ctx,
                format!("{restarted}, left {left} alone. Settings → Health shows why."),
            );
        }
        self.query_health();
    }

    fn restart_item(&mut self, item: Item) {
        match item.target.clone() {
            Some(target) => self.restart_one(item, target, false),
            None => {
                // No controller: the gateway takes the running session over first.
                let attach = Mutation::Launch(LaunchSpec {
                    mux_name: Some(item.mux.1.clone()),
                    cwd: self.cwd_of(&item.path),
                    session_path: Some(item.path.clone()),
                    label: item.label.clone(),
                    argv: crate::tabs::omp_argv(Some(&item.path)),
                    role: SessionRole::Session,
                    copy_of: None,
                    view: self.cfg.session_view,
                    agent_child: false,
                });
                // Launching a session that ended meanwhile would start it.
                let alive = self
                    .gw
                    .running()
                    .is_some_and(|s| s.owner_of(&item.mux.1) == Some(item.mux.0));
                if !alive {
                    self.skip(item.label, "it is not running anymore");
                    return;
                }
                self.gw.mutate(attach, move |app, attached| match attached {
                    Ok(Done::Session(target, _)) => app.restart_one(item, target, true),
                    Ok(other) => app.skip(item.label, &format!("unexpected answer {other:?}")),
                    Err(e) => app.skip(item.label, &e),
                });
            }
        }
    }

    /// `attached`: only for this restart, so the gateway lets go of the session afterwards.
    fn restart_one(&mut self, item: Item, target: SessionTarget, attached: bool) {
        let uid = self
            .tabs
            .iter()
            .find(|t| t.target() == &target)
            .map(|t| t.uid);
        self.gw
            .mutate(Mutation::RestartIdle(target.clone()), move |app, result| {
                let now = match &result {
                    Ok(Done::Session(target, _)) => target.clone(),
                    _ => target,
                };
                if attached && uid.is_none() {
                    app.gw.mutate(
                        Mutation::Close {
                            target: now,
                            kill_direct: false,
                        },
                        |_, _| {},
                    );
                }
                match result {
                    Ok(done) => {
                        if let Some(uid) = uid {
                            app.on_tab_restarted(uid, Ok(done));
                        }
                        app.restart_idle.restarted.push(item);
                        app.restart_next();
                    }
                    Err(e) => app.skip(item.label, &e),
                }
            });
    }

    fn skip(&mut self, label: String, why: &str) {
        self.restart_idle.skipped.push((label, reason(why)));
        self.restart_next();
    }

    fn cwd_of(&self, session: &std::path::Path) -> PathBuf {
        self.groups()
            .iter()
            .flat_map(|g| g.iter())
            .flat_map(|g| &g.sessions)
            .find(|e| e.path == session)
            .map_or_else(PathBuf::new, |e| e.cwd.clone())
    }
}

/// The control extension's refusals, in the user's words.
fn reason(why: &str) -> String {
    for (part, text) in [
        ("draft", "it holds an unsent draft"),
        ("child agent", "it still has loaded subagents"),
        ("active or queued work", "it is working"),
        ("async job", "it still has background jobs"),
        ("pending dialog", "it waits for your answer"),
        ("ongoing goal", "it works on a goal"),
        ("exit policy", "omp would remove or ask about its worktree"),
        (
            "unavailable",
            "its version cannot check whether it is safe to end",
        ),
        ("no saved journal", "its conversation is not saved yet"),
        ("no durable journal", "its conversation is not saved yet"),
    ] {
        if why.contains(part) {
            return text.to_owned();
        }
    }
    why.to_owned()
}
