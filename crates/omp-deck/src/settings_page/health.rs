//! A local snapshot on entry or Refresh. Relay and device presence follow the live mobile topic.

use deck_core::mux::MuxKind;
use deck_core::selfupdate::is_newer;
use deck_core::sessions::ProjectGroup;
use deck_service::controller::ServiceEpoch;
use deck_service::gateway::protocol::{
    BackendRef, ControlHello, GatewayStatus, HealthReport, SessionHealth,
};

use crate::app_update::CURRENT;
use crate::badge::Hue;

pub(crate) const VERIFIED: &str = env!("OMPDECK_VERIFIED_OMP");

#[derive(Default)]
pub(crate) struct State {
    pub(crate) epoch: Option<ServiceEpoch>,
    pub(crate) pending: bool,
    pub(crate) result: Option<Result<HealthReport, String>>,
}

impl State {
    pub(super) fn invalidate(&mut self) {
        self.result = None;
    }

    pub(crate) fn begin(&mut self, gateway: Option<&GatewayStatus>) -> Option<ServiceEpoch> {
        let gateway = gateway?;
        gateway.control_revision.as_ref()?;
        if self.pending {
            return None;
        }
        self.epoch = Some(gateway.epoch);
        self.pending = true;
        Some(gateway.epoch)
    }

    pub(crate) fn finish(
        &mut self,
        epoch: ServiceEpoch,
        mut result: Result<HealthReport, String>,
        groups: &[ProjectGroup],
    ) {
        if self.epoch != Some(epoch) {
            return;
        }
        self.pending = false;
        if let Ok(report) = &mut result {
            for row in &mut report.sessions {
                // Prefer the saved title to a process name. Only mapped sessions can be restarted.
                if let Some(path) = &row.path {
                    if let Some(entry) = groups
                        .iter()
                        .flat_map(|g| &g.sessions)
                        .find(|e| &e.path == path)
                    {
                        entry
                            .title
                            .as_deref()
                            .unwrap_or(&entry.id)
                            .clone_into(&mut row.label);
                    } else {
                        row.path = None;
                    }
                }
            }
        }
        self.result = Some(result);
    }

    pub(crate) fn session(&self, index: usize) -> Option<&SessionHealth> {
        self.result.as_ref()?.as_ref().ok()?.sessions.get(index)
    }
}

pub(crate) fn comparison(version: Option<&str>, baseline: &str) -> (&'static str, Hue) {
    match version {
        Some(v) if v == baseline => ("Matches", Hue::Green),
        Some(v) if is_newer(v, baseline) => ("Newer", Hue::Amber),
        Some(v) if is_newer(baseline, v) => ("Older", Hue::Amber),
        _ => ("Unknown", Hue::Blue),
    }
}

pub(crate) fn host_detail(host: Option<&deck_host::protocol::Hello>, protocol: u32) -> String {
    match host {
        Some(h) if h.protocol != protocol => format!(
            "Host {}  ·  protocol v{}, need v{protocol}",
            h.version, h.protocol
        ),
        Some(h) => format!("Host {}  ·  protocol v{protocol} compatible", h.version),
        None => "Host version unknown".to_owned(),
    }
}

pub(crate) fn host_status(
    host: Option<&deck_host::protocol::Hello>,
    protocol: u32,
) -> (&'static str, Hue) {
    match host {
        Some(h) if h.protocol != protocol => ("Incompatible", Hue::Rose),
        _ => comparison(host.map(|h| h.version.as_str()), CURRENT),
    }
}

fn short(revision: &str) -> &str {
    revision.get(..10).unwrap_or(revision)
}

pub(crate) fn control_status(hello: Option<&ControlHello>, expected: &str) -> (&'static str, Hue) {
    let Some(hello) = hello else {
        return ("No connection", Hue::Rose);
    };
    match hello.revision.as_deref() {
        None => ("Legacy", Hue::Amber),
        Some(rev) if rev != expected => ("Different build", Hue::Amber),
        _ if !hello.ui_hook => ("Limited", Hue::Amber),
        _ => ("Current", Hue::Green),
    }
}

pub(crate) fn session_detail(
    row: &SessionHealth,
    expected: &str,
    protocol: u32,
) -> (&'static str, Hue, String, bool) {
    let (status, hue) = control_status(row.control.as_ref(), expected);
    let mut detail = match &row.control {
        Some(h) => format!(
            "Connected · {} · dialogs {}",
            h.revision.as_deref().map(short).unwrap_or("no revision"),
            if h.ui_hook { "enabled" } else { "unavailable" }
        ),
        None => "No compatible hello. Refresh after startup.".to_owned(),
    };
    let host = matches!(
        row.backend,
        BackendRef::Mux {
            kind: MuxKind::Host,
            ..
        }
    );
    if host {
        detail.push('\n');
        detail.push_str(&host_detail(row.host.as_ref(), protocol));
    } else {
        detail.push_str(if row.backend == BackendRef::Direct {
            " · direct"
        } else {
            " · tmux"
        });
    }
    let host_drift = host && host_status(row.host.as_ref(), protocol).1 != Hue::Green;
    if host_drift
        && let Some(h) = &row.host
        && h.protocol == protocol
    {
        detail.push_str(" · different release");
    }
    if hue != Hue::Green || host_drift {
        if row.path.is_none() || row.backend == BackendRef::Direct {
            detail.push_str("\nSave the conversation before stopping and reopening it.");
        } else {
            detail.push_str("\nRestart to load the installed versions.");
        }
    }
    (status, hue, detail, hue != Hue::Green || host_drift)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_answers_from_a_replaced_gateway_cannot_enable_recovery() {
        let mut state = State {
            epoch: Some(ServiceEpoch([1; 16])),
            pending: true,
            result: None,
        };
        state.finish(
            ServiceEpoch([2; 16]),
            Ok(HealthReport {
                installed_host: None,
                host_protocol: 1,
                detached_scanned: true,
                omp_version: None,
                sessions: vec![SessionHealth {
                    label: "old".into(),
                    path: None,
                    target: None,
                    backend: BackendRef::Direct,
                    host: None,
                    control: None,
                }],
            }),
            &[],
        );
        assert!(state.pending);
        assert!(state.session(0).is_none());
    }

    #[test]
    fn version_skew_is_not_a_protocol_failure() {
        assert_eq!(comparison(Some("19.10.1"), "19.9.1"), ("Newer", Hue::Amber));
        assert_eq!(comparison(Some("19.4.0"), "19.5.0"), ("Older", Hue::Amber));
        assert_eq!(comparison(Some("dev"), VERIFIED).0, "Unknown");
        assert_eq!(comparison(None, CURRENT).0, "Unknown");
        let mut h = deck_host::protocol::Hello::ours();
        h.version = "0.1.0".into();
        assert_eq!(host_status(Some(&h), h.protocol).1, Hue::Amber);
        assert_eq!(host_status(Some(&h), h.protocol + 1).1, Hue::Rose);
    }

    #[test]
    fn control_needs_a_compatible_hello_current_revision_and_dialogs() {
        assert_eq!(control_status(None, "b").1, Hue::Rose);
        let mut h = ControlHello {
            revision: None,
            ui_hook: true,
        };
        assert_eq!(control_status(Some(&h), "b").0, "Legacy");
        h.revision = Some("a".into());
        assert_eq!(control_status(Some(&h), "b").0, "Different build");
        assert_eq!(control_status(Some(&h), "a").1, Hue::Green);
        h.ui_hook = false;
        assert_eq!(control_status(Some(&h), "a").0, "Limited");
    }
}
