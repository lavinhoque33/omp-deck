use super::Desktop;
use crate::app_update::{self, CURRENT, checked_text};
pub use crate::badge::Hue;

pub use crate::summary::summarize;
use deck_service::gateway::protocol::{BackendRef, PROTOCOL};

pub struct Diagnostic {
    pub name: String,
    pub detail: String,
    pub status: String,
    pub hue: Hue,
    pub review: Option<usize>,
}

impl Diagnostic {
    fn new(
        name: impl Into<String>,
        detail: impl Into<String>,
        (status, hue): (impl Into<String>, Hue),
    ) -> Self {
        Self {
            name: name.into(),
            detail: detail.into(),
            status: status.into(),
            hue,
            review: None,
        }
    }
}

#[derive(Default)]
pub struct Diagnostics {
    pub runtime: Vec<Diagnostic>,
    pub sessions: Vec<Diagnostic>,
    pub mobile: Vec<Diagnostic>,
    pub pending: bool,
    pub can_refresh: bool,
    pub check_relay: bool,
    pub restart: RestartIdle,
}

/// "Restart all idle" of the outdated sessions.
#[derive(Default)]
pub struct RestartIdle {
    /// Sessions it would ask now.
    pub idle: usize,
    /// What the run in progress is doing.
    pub progress: Option<String>,
    /// Sessions the last run left alone, with the reason.
    pub skipped: Vec<(String, String)>,
}

pub use crate::omp_settings::{
    Model, Row, parse_json_for, parse_number, pretty_json, preview, query_terms, value_text,
};
use crate::settings_page::{SettingsAction as A, health};
use serde_json::Value;
impl Desktop {
    pub fn advanced_page(&self) -> Option<usize> {
        self.app
            .settings_open
            .then(|| self.app.settings.advanced_page())
            .flatten()
    }
    pub fn close_advanced(&mut self) {
        self.app.close_settings();
    }
    /// Revision of the catalog's row set (including project overrides), and reload status.
    pub fn catalog_state(&self) -> (u64, bool) {
        self.app.settings.catalog_state()
    }
    pub fn settings_catalog(&self) -> (Option<&Model>, &str, Option<&str>) {
        self.app.settings.native_catalog()
    }
    pub fn load_settings(&mut self, reload: bool) {
        let a = &mut self.app;
        a.sync_project_layer();
        if a.omp_found() && a.settings.request_catalog(reload) {
            a.load_catalog();
        }
    }
    pub fn save_setting(&mut self, key: &str, value: Option<Value>) {
        if let Some(action) = self.app.settings.change(key, value) {
            self.app.settings_action(action);
        }
    }
    pub fn settings_tab(&mut self, id: &str) {
        self.app.settings.show_omp_page(id);
    }
    /// A validated session leaves Health for the shared restart confirmation. A stale result
    /// leaves Health open so the user can refresh the report and try again.
    pub fn health_review(&mut self, index: usize) -> bool {
        self.app.settings_action(A::ReviewSession(index));
        !self.app.settings_open
    }

    /// Asks before restarting the idle outdated sessions.
    pub fn restart_outdated(&mut self) {
        self.app.request_restart_idle();
    }

    pub fn install_omp_from_settings(&mut self) {
        self.app.settings_action(A::InstallOmp);
    }
    pub fn refresh_health(&mut self) {
        self.app.settings_action(A::RefreshHealth);
    }

    pub fn diagnostics(&mut self) -> Diagnostics {
        let a = &mut self.app;
        let mut out = Diagnostics::default();
        let Some(gw) = a.gw.gateway().filter(|_| a.gw.is_up()) else {
            a.settings.health = Default::default();
            out.runtime.push(Diagnostic::new(
                "Gateway disconnected",
                format!(
                    "Version and session checks require the local gateway. Desktop {CURRENT} · verified with omp {}.",
                    health::VERIFIED
                ),
                ("Offline", Hue::Rose),
            ));
            return out;
        };
        let h = &mut a.settings.health;
        if h.epoch != Some(gw.epoch) {
            *h = Default::default();
        }
        let expected = gw.control_revision.as_deref();
        if expected.is_some() && h.result.is_none() && !h.pending {
            a.settings_action(A::RefreshHealth);
        }
        let h = &a.settings.health;
        out.pending = h.pending;
        out.can_refresh = expected.is_some() && !h.pending;
        out.runtime.push(Diagnostic::new(
            format!("Desktop {CURRENT}"),
            format!("Gateway {} · IPC v{PROTOCOL} connected", gw.version),
            health::comparison(Some(&gw.version), CURRENT),
        ));
        let report = h.result.as_ref().and_then(|r| r.as_ref().ok());
        let version = match report {
            Some(r) => r.omp_version.as_deref(),
            None => a.update.version.as_deref(),
        };
        let status = if gw.omp_found {
            health::comparison(version, health::VERIFIED)
        } else {
            ("Not found", Hue::Rose)
        };
        let mut detail = format!(
            "Installed: {} · verified: {}",
            version.unwrap_or("unknown"),
            health::VERIFIED
        );
        if status.1 == Hue::Amber {
            detail.push_str(
                "\nOutside the tested version. This alone does not mean incompatibility.",
            );
        }
        out.runtime.push(Diagnostic::new("omp", detail, status));
        if !gw.live_control {
            out.runtime.push(Diagnostic::new(
                "Control extension",
                "Check the gateway data directory permissions and restart OmpDeck.",
                ("Unavailable", Hue::Rose),
            ));
        }
        if expected.is_none() {
            out.runtime.push(Diagnostic::new(
                "Session diagnostics",
                "Update and restart OmpDeck to enable diagnostics.",
                ("Older gateway", Hue::Amber),
            ));
        } else if let Some(Err(error)) = &h.result {
            out.runtime.push(Diagnostic::new(
                "Session diagnostics",
                error,
                ("Failed", Hue::Rose),
            ));
        }
        if let (Some(r), Some(expected)) = (report, expected) {
            let host = r.installed_host.as_ref();
            let status = if a.host_available() {
                health::host_status(host, r.host_protocol)
            } else {
                ("Not found", Hue::Rose)
            };
            let mut detail = health::host_detail(host, r.host_protocol);
            if status.1 == Hue::Rose {
                detail.push_str(
                    "\nReinstall the matching OmpDeck package before starting a chat session.",
                );
            }
            out.runtime
                .push(Diagnostic::new("Session host", detail, status));
            let differs = expected != deck_core::ctl::extension_revision();
            let mut detail = format!(
                "Gateway extension {} · {} running",
                expected.get(..10).unwrap_or(expected),
                r.sessions.len()
            );
            if differs {
                detail.push_str("\nThis desktop bundles a different extension. Sessions use the gateway’s build.");
            }
            if !r.detached_scanned {
                detail.push_str("\nDetached sessions could not be listed. Refresh to try again.");
            }
            out.sessions.push(Diagnostic::new(
                "Live control",
                detail,
                if !r.detached_scanned {
                    ("Partial", Hue::Amber)
                } else if differs {
                    ("Different build", Hue::Amber)
                } else {
                    ("Scanned", Hue::Green)
                },
            ));
            for (i, s) in r.sessions.iter().enumerate() {
                let (status, hue, detail, drift) =
                    health::session_detail(s, expected, r.host_protocol);
                // A current control extension does not make a mismatched session host healthy.
                let (status, hue) = if drift && hue == Hue::Green {
                    let (_, host_hue) = health::host_status(s.host.as_ref(), r.host_protocol);
                    (
                        "Check session host",
                        if host_hue == Hue::Rose {
                            Hue::Rose
                        } else {
                            Hue::Amber
                        },
                    )
                } else {
                    (status, hue)
                };
                let mut row = Diagnostic::new(&s.label, detail, (status, hue));
                if drift
                    && !h.pending
                    && gw.live_control
                    && gw.omp_found
                    && s.path.is_some()
                    && matches!(s.backend, BackendRef::Mux { .. })
                    && !a.restart_idle.running
                {
                    row.review = Some(i);
                }
                out.sessions.push(row);
            }
        }
        let run = &a.restart_idle;
        out.restart = RestartIdle {
            idle: a.idle_outdated().len(),
            progress: run.progress(),
            skipped: run.skipped.clone(),
        };
        let (mobile, off, _, now) = self.mobile_state();
        let Some(m) = mobile else {
            out.mobile.push(Diagnostic::new(
                "Mobile access",
                "Waiting for the gateway’s mobile status…",
                ("Pending", Hue::Blue),
            ));
            return out;
        };
        if let Some(relay) = &m.relay {
            let link = crate::mobile_view::link_label(&m.link, off);
            let mut contact = format!(
                "Last contact: {}",
                relay
                    .contact_unix_ms
                    .map_or_else(|| "unknown".into(), |at| checked_text(Some(at), now))
            );
            if let Some(reason) = link.detail {
                contact.push('\n');
                contact.push_str(&reason);
            }
            out.mobile.push(Diagnostic::new(
                "Relay link",
                contact,
                (link.text, link.hue),
            ));
            let card = self.update_detail();
            let probe = card.relay.filter(|p| p.url == relay.url);
            out.check_relay = !card.relay_request
                && !matches!(card.state, app_update::CheckState::Checking)
                && !probe.is_some_and(app_update::relay_busy);
            let version = probe.and_then(|p| p.version.as_deref());
            let mut detail = format!(
                "{} · checked {}",
                version.unwrap_or("Unknown"),
                checked_text(probe.and_then(|p| p.checked_unix_ms), now)
            );
            let status = if matches!(card.state, app_update::CheckState::Checking) {
                ("Checking", Hue::Blue)
            } else if let Some(error) = probe.and_then(|p| p.error.as_deref()) {
                detail.push_str("\nAny version shown is from an earlier check. ");
                detail.push_str(error);
                ("Check failed", Hue::Rose)
            } else {
                health::comparison(version, CURRENT)
            };
            out.mobile
                .push(Diagnostic::new("Relay version", detail, status));
        } else {
            out.mobile.push(Diagnostic::new(
                "Relay",
                "Set a relay to connect from your phone.",
                ("Not configured", Hue::Blue),
            ));
        }
        if m.devices.is_empty() {
            out.mobile.push(Diagnostic::new(
                "Paired devices",
                "Android versions are reported when the app connects.",
                ("None", Hue::Blue),
            ));
        }
        for device in &m.devices {
            let version = device.platform.strip_prefix("Android app ");
            let mut detail = format!(
                "{} · {}",
                device.platform,
                crate::mobile_view::presence_text(device, now)
            );
            if version.is_some_and(|v| deck_core::selfupdate::is_newer(CURRENT, v)) {
                detail
                    .push_str("\nCheck for updates in the Android app’s Settings, then reconnect.");
            }
            let status = if version.is_some() {
                health::comparison(version, CURRENT)
            } else {
                ("No app version", Hue::Blue)
            };
            out.mobile
                .push(Diagnostic::new(&device.name, detail, status));
        }
        out
    }
}
