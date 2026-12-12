//! Local health snapshot. Never attach to a session or send a command to omp's editor.

use std::collections::HashSet;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use deck_core::ctl::{ctl_dir, probe_control};
use deck_core::mux::{Mux, MuxKind};
use deck_host::protocol::Hello;

use super::{Engine, Fin};
use crate::gateway::protocol::{
    Answer, BackendRef, ControlHello, HealthReport, SessionHealth, SessionRole,
};

impl Engine {
    pub(super) fn query_health(&self, conn: u64, id: u64) {
        // Use the actual subscribed connection for managed sessions, including direct PTYs.
        // A socket on disk isn't evidence that the extension loaded or speaks our protocol.
        let mut sessions = Vec::new();
        let mut managed = HashSet::new();
        for m in &self.sess.managed {
            if m.exited() || m.role != SessionRole::Session {
                continue;
            }
            let backend = match (&m.mux, &m.mux_name) {
                (Some(mux), Some(name)) => {
                    managed.insert(name.clone());
                    BackendRef::Mux {
                        kind: mux.kind(),
                        name: name.clone(),
                    }
                }
                _ => BackendRef::Direct,
            };
            let control = m.live.as_ref().and_then(|link| {
                let client = &link.client;
                let serial = client.connection_serial();
                let hello = ControlHello {
                    revision: client.extension_revision(),
                    ui_hook: client.ui_hook(),
                };
                (client.connected() && client.connection_serial() == serial).then_some(hello)
            });
            sessions.push(SessionHealth {
                label: m.display_label(),
                path: m.ctl.session_path().map(Into::into),
                target: Some(m.ctl.target().clone()),
                backend,
                host: None,
                control,
            });
        }
        let running = self.running.latest().filter(|_| !self.running.is_blind());
        let ns = self.ctl_ns.clone();
        let host = self
            .backends
            .of_kind(MuxKind::Host)
            .and_then(|mux| match mux {
                Mux::Host(h) => Some(h.namespace().clone()),
                Mux::Tmux(_) => None,
            });
        let omp = self.omp.clone();
        self.spawn_worker("health", move || {
            if let Some(snapshot) = &running {
                for name in snapshot.alive.difference(&managed) {
                    let Some(kind) = snapshot.owner_of(name) else {
                        continue;
                    };
                    let path = match snapshot.files_of(name) {
                        [path] => Some(path.clone()),
                        _ => None,
                    };
                    sessions.push(SessionHealth {
                        label: name.clone(),
                        path,
                        target: None,
                        backend: BackendRef::Mux {
                            kind,
                            name: name.clone(),
                        },
                        host: None,
                        control: probe_control(&ctl_dir(&ns, name))
                            .map(|(revision, ui_hook)| ControlHello { revision, ui_hook }),
                    });
                }
            }
            for session in &mut sessions {
                if let BackendRef::Mux {
                    kind: MuxKind::Host,
                    name,
                } = &session.backend
                {
                    session.host = host.as_ref().and_then(|h| h.hello(name));
                }
            }
            sessions.sort_by(|a, b| a.label.cmp(&b.label));
            let report = HealthReport {
                omp_version: omp.and_then(|o| o.version().ok()),
                installed_host: installed_host(),
                host_protocol: deck_host::PROTOCOL,
                detached_scanned: running.is_some(),
                sessions,
            };
            Fin::Query {
                conn,
                id,
                reply: Ok(Answer::Health(report)),
            }
        });
    }
}

/// Inspect the executable new sessions will use, not the version linked into the gateway.
/// Older binaries do not implement this flag. Never show their stderr as a version.
fn installed_host() -> Option<Hello> {
    let mut child = deck_core::platform::no_window(&mut Command::new(deck_host::daemon_exe()?))
        .arg("--version-json")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => {
                return serde_json::from_reader(child.stdout.take()?).ok();
            }
            Ok(Some(_)) => return None,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}
