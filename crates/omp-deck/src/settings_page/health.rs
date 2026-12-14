//! A local snapshot on entry or Refresh. Relay and device presence follow the live mobile topic.

use deck_core::config::GatewayMode;
use deck_core::mux::MuxKind;
use deck_core::selfupdate::is_newer;
use deck_core::sessions::ProjectGroup;
use deck_service::controller::ServiceEpoch;
use deck_service::gateway::protocol::{
    BackendRef, ControlHello, GatewayStatus, HealthReport, PROTOCOL, SessionHealth,
};
use egui::{CollapsingHeader, Ui};

use super::{OmpDeckPage, SettingsAction as Action, SettingsInput};
use crate::app_update::{self, CURRENT, checked_text};
use crate::badge::{self, Hue};
use crate::icons::ICON_REFRESH_CW;
use crate::mobile_view::{self, MobileAction};
use crate::theme::{self, Palette};
use crate::widgets::{DraftButton, card_frame, setting_row};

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

    pub(super) fn show(&mut self, ui: &mut Ui, input: &SettingsInput<'_>, out: &mut Vec<Action>) {
        let Some(gw) = input.mobile.status.filter(|_| input.mobile.link_up) else {
            *self = Self::default();
            setting_row(
                ui,
                "Gateway disconnected",
                "Waiting for reconnection. Version and session checks require the local gateway.",
                |ui| {
                    badge::show(ui, None, "Offline", Hue::Rose, 12.0);
                },
            );
            ui.label(format!("Desktop {CURRENT} · verified with omp {VERIFIED}"));
            return;
        };
        if self.epoch != Some(gw.epoch) {
            *self = Self::default();
        }
        let expected = gw.control_revision.as_deref();
        let report = self.result.as_ref().and_then(|r| r.as_ref().ok());
        if expected.is_some() {
            ui.horizontal_wrapped(|ui| {
                let refresh = DraftButton::new(if self.pending {
                    "Checking…"
                } else {
                    "Refresh"
                })
                .icon(ICON_REFRESH_CW)
                .enabled(!self.pending)
                .show(ui);
                if !self.pending && (self.result.is_none() || refresh.clicked()) {
                    out.push(Action::RefreshHealth);
                }
                ui.weak("Checks local versions and running sessions. No changes are made.");
            });
            if let Some(Err(reason)) = &self.result {
                ui.label(reason);
            }
        } else {
            ui.label("This gateway predates session diagnostics. Update and restart OmpDeck to enable them.");
        }
        ui.add_space(10.0);
        section(ui, "Runtime", |ui| {
            let version = match report {
                Some(report) => report.omp_version.as_deref(),
                None => input.omp_version,
            };
            let (status, hue) = if gw.omp_found {
                comparison(version, VERIFIED)
            } else {
                ("Not found", Hue::Rose)
            };
            setting_row(
                ui,
                "omp",
                &format!(
                    "Installed: {}  ·  CI verified: {VERIFIED}",
                    version.unwrap_or("unknown")
                ),
                |ui| {
                    badge::show(ui, None, status, hue, 12.0);
                    if !gw.omp_found && DraftButton::new("Install omp").show(ui).clicked() {
                        out.push(Action::InstallOmp);
                    }
                },
            );
            if gw.omp_found && hue == Hue::Amber {
                ui.weak("Outside the tested version. This alone does not mean incompatibility.");
            }
            setting_row(
                ui,
                &format!("Desktop {CURRENT}"),
                &format!("Gateway {}  ·  IPC v{PROTOCOL} connected", gw.version),
                |ui| {
                    version_badge(ui, Some(&gw.version));
                    if DraftButton::new("Updates").show(ui).clicked() {
                        out.push(Action::ShowPage(OmpDeckPage::Updates));
                    }
                },
            );
            if let Some(report) = report {
                let (text, hue) = host_status(report.installed_host.as_ref(), report.host_protocol);
                setting_row(
                    ui,
                    "Session host",
                    &host_detail(report.installed_host.as_ref(), report.host_protocol),
                    |ui| {
                        badge::show(
                            ui,
                            None,
                            if input.backend.host {
                                text
                            } else {
                                "Not found"
                            },
                            if input.backend.host { hue } else { Hue::Rose },
                            12.0,
                        );
                    },
                );
                if !input.backend.host || hue == Hue::Rose {
                    ui.weak(
                        "Reinstall the matching OmpDeck package before starting a chat session.",
                    );
                }
            }
            if !gw.live_control {
                ui.label("Control extension unavailable. Check the gateway data directory permissions and restart OmpDeck.");
            }
        });
        if let (Some(report), Some(expected)) = (report, expected) {
            section(ui, "Live control", |ui| {
                ui.weak(format!(
                    "Gateway extension {}  ·  {} running",
                    short(expected),
                    report.sessions.len()
                ));
                if !report.detached_scanned {
                    ui.weak("Detached sessions could not be listed. Refresh to try again.");
                }
                if expected != deck_core::ctl::extension_revision() {
                    ui.weak("This desktop bundles a different extension. Sessions use the gateway’s build.");
                }
                for (i, session) in report.sessions.iter().enumerate() {
                    ui.separator();
                    ui.push_id(i, |ui| {
                        session_row(ui, session, expected, report.host_protocol, |ui| {
                            if gw.live_control
                                && gw.omp_found
                                && session.path.is_some()
                                && matches!(session.backend, BackendRef::Mux { .. })
                                && DraftButton::new("Restart…")
                                    .enabled(!self.pending)
                                    .show(ui)
                                    .clicked()
                            {
                                out.push(Action::ReviewSession(i));
                            }
                        })
                    });
                }
            });
        }
        section(ui, "Relay and devices", |ui| mobile(ui, input, gw, out));
    }
}

fn section(ui: &mut Ui, title: &str, body: impl FnOnce(&mut Ui)) {
    card_frame(ui).show(ui, |ui| {
        ui.set_width(ui.available_width());
        let pal = Palette::of_ui(ui);
        CollapsingHeader::new(theme::strong(title).color(pal.text_strong))
            .default_open(true)
            .show_unindented(ui, body);
    });
    ui.add_space(12.0);
}

pub(crate) fn comparison(version: Option<&str>, baseline: &str) -> (&'static str, Hue) {
    match version {
        Some(v) if v == baseline => ("Matches", Hue::Green),
        Some(v) if is_newer(v, baseline) => ("Newer", Hue::Amber),
        Some(v) if is_newer(baseline, v) => ("Older", Hue::Amber),
        _ => ("Unknown", Hue::Blue),
    }
}

fn version_badge(ui: &mut Ui, version: Option<&str>) {
    let (text, hue) = comparison(version, CURRENT);
    badge::show(ui, None, text, hue, 12.0);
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

fn session_row(
    ui: &mut Ui,
    row: &SessionHealth,
    expected: &str,
    protocol: u32,
    recovery: impl FnOnce(&mut Ui),
) {
    let (status, hue, detail, drift) = session_detail(row, expected, protocol);
    setting_row(ui, &row.label, &detail, |ui| {
        badge::show(ui, None, status, hue, 12.0);
        if drift {
            recovery(ui);
        }
    });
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

fn mobile(ui: &mut Ui, input: &SettingsInput<'_>, gw: &GatewayStatus, out: &mut Vec<Action>) {
    let m = &input.mobile;
    let Some(view) = m.view else {
        ui.weak("Waiting for the gateway’s mobile status…");
        return;
    };
    let off = gw.mode == GatewayMode::Off;
    if let Some(relay) = &view.relay {
        let link = mobile_view::link_label(&view.link, off);
        let contact = relay.contact_unix_ms.map_or_else(
            || "unknown".to_owned(),
            |at| checked_text(Some(at), m.now_ms),
        );
        setting_row(
            ui,
            "Relay link",
            &format!("Last contact: {contact}"),
            |ui| {
                badge::show(ui, None, &link.text, link.hue, 12.0);
                if mobile_view::can_reconnect(Some(view), off)
                    && DraftButton::new("Reconnect").show(ui).clicked()
                {
                    out.push(Action::Mobile(MobileAction::Reconnect));
                }
            },
        );
        if let Some(reason) = link.detail {
            ui.weak(reason);
        }
        let probe = input.app_update.relay.filter(|p| p.url == relay.url);
        let version = probe.and_then(|p| p.version.as_deref());
        let checked = checked_text(probe.and_then(|p| p.checked_unix_ms), m.now_ms);
        setting_row(
            ui,
            "Relay version",
            &format!("{}  ·  checked {checked}", version.unwrap_or("unknown")),
            |ui| {
                version_badge(ui, version);
                if DraftButton::new("Check version")
                    .enabled(
                        !input.app_update.relay_request
                            && !matches!(input.app_update.state, app_update::CheckState::Checking)
                            && !probe.is_some_and(app_update::relay_busy),
                    )
                    .show(ui)
                    .clicked()
                {
                    out.push(Action::AppUpdate(app_update::SettingsAction::CheckRelay));
                }
            },
        );
        if probe.is_some_and(|p| p.error.is_some()) {
            ui.weak("Version check failed. Any version shown is from an earlier check. Check the relay URL and HTTP status endpoint.");
        }
    } else {
        ui.weak("No relay configured.");
    }
    if view.devices.is_empty() {
        ui.weak("No paired devices. Android versions are reported when the app connects.");
    }
    for device in &view.devices {
        let version = device.platform.strip_prefix("Android app ");
        let presence = mobile_view::presence_text(device, m.now_ms);
        setting_row(
            ui,
            &device.name,
            &format!("{}  ·  {presence}", device.platform),
            |ui| {
                if version.is_some() {
                    version_badge(ui, version);
                } else {
                    badge::show(ui, None, "No app version", Hue::Blue, 12.0);
                }
            },
        );
        if version.is_some_and(|v| is_newer(CURRENT, v)) {
            ui.weak("Check for updates in the Android app’s Settings, then reconnect.");
        }
    }
    ui.horizontal_wrapped(|ui| {
        if DraftButton::new(if view.relay.is_some() {
            "Change relay…"
        } else {
            "Set relay…"
        })
        .show(ui)
        .clicked()
        {
            out.push(Action::Mobile(MobileAction::EditRelay));
        }
        if off
            && DraftButton::new("Enable mobile access")
                .enabled(!m.pending)
                .show(ui)
                .clicked()
        {
            out.push(Action::GatewayMode(GatewayMode::Background));
        }
        if !off
            && mobile_view::pair_block(Some(view), false, m.link_up).is_none()
            && DraftButton::new("Pair a device…").show(ui).clicked()
        {
            out.push(Action::Mobile(MobileAction::Pair));
        }
    });
    if let Some(reason) = m.error {
        ui.weak(reason);
    }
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
