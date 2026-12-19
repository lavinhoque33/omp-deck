//! App-side glue for mobile access: the relay form, device dialogs, and the pairing dialog every
//! window shows while the gateway has a pairing open. The gateway decides everything; this only
//! asks (typed mutations on [`crate::gw::Gw`]) and shows what `Topic::Mobile` says.
//!
//! Secrets: the room key lives in the form's text field until Save (then it moves into a
//! [`SecretText`]); the pairing link lives in [`Started`] only while the dialog needs it. Both
//! are wiped when dropped.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use deck_core::config::GatewayMode;
use deck_service::gateway::protocol::{
    DeviceView, MobileView, PairingState, PairingView, Permissions, SecretText,
};

use zeroize::Zeroize;

use super::App;

use crate::confirm::Confirm;
use crate::gw::PairingStarted;
use crate::mobile_view::{
    LocalEnd, MobileAction, PairingEnd, PairingSeen, QrGrid, can_reconnect, countdown, pair_block,
    pairing_end,
};

/// Permission explanations shared by the approval dialog and the device editor. Control is
/// arbitrary code execution as the desktop user (omp's `!` shell, terminal typing); say so.
const VIEW_TEXT: &str =
    "Always allowed: every session's transcript, terminal output and uncommitted changes.";
const CONTROL_TEXT: &str = "Full remote control of this computer as your account: prompts and \
                            terminal typing can run any command. Allow only on a phone you trust \
                            as much as this computer.";
const MANAGE_TEXT: &str = "Also delete, copy and move sessions and discard git changes without \
                           the terminal (Control can already do this through prompts).";

/// Trims `s` where it is: its contents are never copied, so nothing is left behind in freed
/// memory (the buffer is wiped when the resulting [`SecretText`] drops).
fn trim_in_place(mut s: String) -> String {
    s.truncate(s.trim_end().len());
    let lead = s.len() - s.trim_start().len();
    s.drain(..lead);
    s
}

/// The phone has asked to pair: the fingerprint comparison is due.
fn in_approval(p: &PairingView) -> bool {
    matches!(p.state, PairingState::Approval { .. })
}

pub(super) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

struct RelayForm {
    url: String,
    /// The typed room key; moved into a [`SecretText`] on Save and wiped on drop.
    key: String,
    error: Option<String>,
    busy: bool,
}

impl Drop for RelayForm {
    fn drop(&mut self) {
        self.key.zeroize();
    }
}

struct RenameForm {
    id: String,
    name: String,
    original: String,
    error: Option<String>,
    busy: bool,
}

struct PermForm {
    id: String,
    name: String,
    perms: Permissions,
    original: Permissions,
    error: Option<String>,
    busy: bool,
}

/// A pairing this window started: the link behind the QR code (a secret) and the code itself.
struct Started {
    pairing: String,
    link: SecretText,
    expires_ms: u64,
    qr: Result<QrGrid, String>,
}

pub(super) struct MobileUi {
    relay: Option<RelayForm>,
    rename: Option<RenameForm>,
    perms: Option<PermForm>,
    /// `(device id, confirmation)`.
    revoke: Option<(String, Confirm)>,
    clear: Option<Confirm>,
    started: Option<Started>,
    /// `PairingBegin` is in flight.
    beginning: bool,
    /// The approval dialog's toggles.
    approve: Permissions,
    /// The pairing the dialog last showed, to tell how it ended.
    seen: Option<PairingSeen>,
    local_end: Option<LocalEnd>,
    /// The pairing the user put away (id, and whether it was in the approval state then).
    hidden: Option<(String, bool)>,
    /// Approve / deny / cancel is in flight.
    deciding: bool,
}

impl MobileUi {
    pub(super) fn new() -> MobileUi {
        MobileUi {
            relay: None,
            rename: None,
            perms: None,
            revoke: None,
            clear: None,
            started: None,
            beginning: false,
            approve: Permissions::default(),
            seen: None,
            local_end: None,
            hidden: None,
            deciding: false,
        }
    }

    fn forms_open(&self) -> bool {
        self.relay.is_some()
            || self.rename.is_some()
            || self.perms.is_some()
            || self.revoke.is_some()
            || self.clear.is_some()
    }

    /// Whether the pairing dialog shows `p` in this window.
    fn shows(&self, p: &PairingView) -> bool {
        !self.is_hidden(p)
    }

    /// `p` is put away behind the title-bar pill. A pairing hidden while waiting comes back once
    /// when the phone's request arrives (the fingerprint must be compared before it expires).
    fn is_hidden(&self, p: &PairingView) -> bool {
        self.hidden
            .as_ref()
            .is_some_and(|(id, approval)| *id == p.pairing && *approval == in_approval(p))
    }

    /// Puts `p` away in its current state.
    pub(super) fn hide(&mut self, p: &PairingView) {
        self.hidden = Some((p.pairing.clone(), in_approval(p)));
    }

    /// Brings a hidden pairing back (title-bar pill, palette).
    pub(super) fn restore(&mut self) {
        self.hidden = None;
    }
}

impl App {
    /// A pairing is open in the gateway but put away: the title bar shows its pill instead.
    pub(super) fn pairing_hidden(&self) -> bool {
        self.gw
            .mobile()
            .and_then(|v| v.pairing.clone())
            .is_some_and(|p| self.mobile.is_hidden(&p))
    }

    /// The title-bar pill of a backgrounded pairing; keeps the countdown repainting.
    pub(super) fn pairing_pill(&self) -> Option<crate::titlebar::PairingPill> {
        let view = self.gw.mobile()?;
        let p = view.pairing.as_ref().filter(|p| self.mobile.is_hidden(p))?;
        self.ctx.request_repaint_after(Duration::from_millis(250));
        let left = countdown(p.expires_unix_ms, now_ms());
        let (label, device) = match &p.state {
            PairingState::Waiting => (format!("Pairing · {left}"), None),
            PairingState::Approval { name, platform, .. } => (
                "Approve device".to_owned(),
                Some((name.clone(), platform.clone())),
            ),
        };
        Some(crate::titlebar::PairingPill {
            label,
            device,
            expires: left,
        })
    }

    /// A mobile-access dialog is open (or a pairing is on screen).
    pub(super) fn mobile_modal_open(&self) -> bool {
        self.mobile.forms_open()
            || self
                .gw
                .mobile()
                .and_then(|v| v.pairing.clone())
                .is_some_and(|p| self.mobile.shows(&p))
    }

    fn mobile_mode_off(&self) -> bool {
        self.gw.gateway().is_none_or(|g| g.mode == GatewayMode::Off)
    }

    fn mobile_device(&self, id: &str) -> Option<DeviceView> {
        self.gw
            .mobile()?
            .devices
            .iter()
            .find(|d| d.id == id)
            .cloned()
    }

    pub(super) fn apply_mobile_action(&mut self, action: MobileAction) {
        match action {
            MobileAction::EditRelay => self.open_relay_form(),
            MobileAction::Reconnect => self.reconnect_relay(),
            MobileAction::ClearRelay => {
                self.mobile.clear = Some(Confirm {
                    title: "Clear relay".to_owned(),
                    body: "Forget this relay? Mobile access stops, and paired devices stay \
                           listed but cannot connect until a relay is set again."
                        .to_owned(),
                    confirm_label: "Clear".to_owned(),
                    danger: true,
                });
            }
            MobileAction::Pair => self.start_pairing(),
            MobileAction::Rename(id) => {
                if let Some(d) = self.mobile_device(&id) {
                    self.mobile.rename = Some(RenameForm {
                        id,
                        original: d.name.clone(),
                        name: d.name,
                        error: None,
                        busy: false,
                    });
                }
            }
            MobileAction::Permissions(id) => {
                if let Some(d) = self.mobile_device(&id) {
                    self.mobile.perms = Some(PermForm {
                        id,
                        name: d.name,
                        perms: d.permissions,
                        original: d.permissions,
                        error: None,
                        busy: false,
                    });
                }
            }
            MobileAction::Revoke(id) => {
                if let Some(d) = self.mobile_device(&id) {
                    self.mobile.revoke = Some((
                        id,
                        Confirm {
                            title: "Revoke device".to_owned(),
                            body: format!(
                                "Revoke “{}”? It is disconnected at once and has to be paired \
                                 again to get back in.",
                                d.name
                            ),
                            confirm_label: "Revoke".to_owned(),
                            danger: true,
                        },
                    ));
                }
            }
        }
    }

    /// "Reconnect" (settings button, palette): restart the relay link now.
    pub(super) fn reconnect_relay(&mut self) {
        let view = self.gw.mobile();
        if !self.gw.is_up() || !can_reconnect(view.as_deref(), self.mobile_mode_off()) {
            self.toasts.info(
                &self.ctx,
                "The relay link does not need a reconnect right now.",
            );
            return;
        }
        self.gw.relay_reconnect(|app, r| match r {
            Ok(()) => app.toasts.info(&app.ctx, "Reconnecting to the relay…"),
            Err(e) => app
                .toasts
                .error(&app.ctx, format!("Could not reconnect: {e}")),
        });
    }

    fn open_relay_form(&mut self) {
        let current = self.gw.mobile().and_then(|v| v.relay.clone());
        self.mobile.relay = Some(RelayForm {
            url: current.as_ref().map_or_else(String::new, |r| r.url.clone()),
            key: String::new(),
            error: None,
            busy: false,
        });
    }

    /// "Pair a device" (settings button, palette): the same gate everywhere.
    pub(super) fn start_pairing(&mut self) {
        let view = self.gw.mobile();
        if let Some(block) = pair_block(view.as_deref(), self.mobile_mode_off(), self.gw.is_up()) {
            self.toasts.info(&self.ctx, block.text());
            return;
        }
        if self.mobile.beginning {
            return;
        }
        self.mobile.beginning = true;
        self.mobile.local_end = None;
        self.mobile.hidden = None;
        self.gw.pairing_begin(|app, r| {
            app.mobile.beginning = false;
            match r {
                Ok(PairingStarted {
                    pairing,
                    link,
                    expires_unix_ms,
                }) => {
                    let qr = QrGrid::encode(link.expose());
                    app.mobile.started = Some(Started {
                        pairing,
                        link,
                        expires_ms: expires_unix_ms,
                        qr,
                    });
                }
                Err(e) => app
                    .toasts
                    .error(&app.ctx, format!("Could not start pairing: {e}")),
            }
        });
    }

    /// Follows the topic's pairing: remembers what it showed and, once it is gone, says how it
    /// ended and drops the link.
    fn track_pairing(&mut self, view: Option<&MobileView>) {
        let now = now_ms();
        let Some(view) = view else {
            return;
        };
        match &view.pairing {
            Some(p) => {
                let approval = match &p.state {
                    PairingState::Approval {
                        name, fingerprint, ..
                    } => Some((name.clone(), fingerprint.clone())),
                    PairingState::Waiting => None,
                };
                let fresh = match &self.mobile.seen {
                    None => true,
                    Some(s) => s.id != p.pairing || (s.approval.is_none() && approval.is_some()),
                };
                if fresh {
                    // A new pairing, or a device just asked: the proposal starts over.
                    self.mobile.approve = Permissions::default();
                    self.mobile.deciding = false;
                }
                if self.mobile.seen.as_ref().is_some_and(|s| s.id != p.pairing) {
                    self.mobile.local_end = None;
                    self.mobile.hidden = None;
                }
                if self
                    .mobile
                    .started
                    .as_ref()
                    .is_some_and(|s| s.pairing != p.pairing)
                {
                    self.mobile.started = None;
                }
                self.mobile.seen = Some(PairingSeen {
                    id: p.pairing.clone(),
                    expires_ms: p.expires_unix_ms,
                    approval,
                });
            }
            None => {
                if let Some(seen) = self.mobile.seen.take() {
                    let local = self.mobile.local_end.take();
                    let end = pairing_end(&seen, local, &view.devices, now);
                    self.mobile.started = None;
                    self.mobile.hidden = None;
                    self.mobile.deciding = false;
                    match end {
                        PairingEnd::Paired(name) => {
                            self.toasts.success(&self.ctx, format!("{name} paired"));
                        }
                        PairingEnd::Denied => self.toasts.info(&self.ctx, "Pairing denied"),
                        PairingEnd::Cancelled => self.toasts.info(&self.ctx, "Pairing cancelled"),
                        PairingEnd::Expired => self.toasts.info(&self.ctx, "Pairing expired"),
                        PairingEnd::Closed => self.toasts.info(
                            &self.ctx,
                            "Pairing ended: the device disconnected or the pairing was closed elsewhere",
                        ),
                    }
                } else if self
                    .mobile
                    .started
                    .as_ref()
                    .is_some_and(|s| now >= s.expires_ms)
                {
                    // Opened and closed between two frames: nothing to show, nothing to keep.
                    self.mobile.started = None;
                }
            }
        }
    }

    fn cancel_pairing(&mut self) {
        if self.mobile.deciding {
            return;
        }
        self.mobile.deciding = true;
        self.mobile.local_end = Some(LocalEnd::Cancelled);
        self.gw.pairing_cancel(|app, r| {
            if let Err(e) = r {
                app.mobile.deciding = false;
                app.mobile.local_end = None;
                app.toasts
                    .error(&app.ctx, format!("Could not cancel pairing: {e}"));
            }
        });
    }

    fn decide_pairing(&mut self, pairing: &str, approve: bool) {
        self.mobile.deciding = true;
        let done = move |app: &mut App, r: Result<(), String>| {
            if let Err(e) = r {
                app.mobile.deciding = false;
                app.mobile.local_end = None;
                let what = if approve { "approve" } else { "deny" };
                app.toasts
                    .error(&app.ctx, format!("Could not {what} the device: {e}"));
            }
        };
        if approve {
            self.mobile.local_end = Some(LocalEnd::Approved);
            let perms = self.mobile.approve;
            self.gw.pairing_approve(pairing.to_owned(), perms, done);
        } else {
            self.mobile.local_end = Some(LocalEnd::Denied);
            self.gw.pairing_deny(pairing.to_owned(), done);
        }
    }

    fn relay_reply(&mut self, answer: Option<bool>) {
        let Some(f) = &mut self.mobile.relay else {
            return;
        };
        match answer {
            Some(true) if !f.busy && !f.url.trim().is_empty() && !f.key.trim().is_empty() => {
                f.busy = true;
                f.error = None;
                let url = f.url.trim().to_owned();
                let key = SecretText::new(trim_in_place(std::mem::take(&mut f.key)));
                self.gw.relay_set(url, key, |app, r| match r {
                    Ok(()) => {
                        app.mobile.relay = None;
                        app.toasts.success(&app.ctx, "Relay saved");
                    }
                    Err(e) => {
                        if let Some(f) = &mut app.mobile.relay {
                            f.busy = false;
                            f.error = Some(e);
                        }
                    }
                });
            }
            Some(false) => self.mobile.relay = None,
            _ => {}
        }
    }

    fn rename_reply(&mut self, answer: Option<bool>) {
        let Some(f) = &mut self.mobile.rename else {
            return;
        };
        let name = f.name.trim().to_owned();
        match answer {
            Some(true) if !f.busy && !name.is_empty() && name != f.original => {
                f.busy = true;
                let id = f.id.clone();
                self.gw.device_rename(id, name, |app, r| match r {
                    Ok(()) => {
                        app.mobile.rename = None;
                        app.toasts.success(&app.ctx, "Device renamed");
                    }
                    Err(e) => {
                        if let Some(f) = &mut app.mobile.rename {
                            f.busy = false;
                            f.error = Some(e);
                        }
                    }
                });
            }
            Some(false) => self.mobile.rename = None,
            _ => {}
        }
    }

    fn perm_reply(&mut self, answer: Option<bool>) {
        let Some(f) = &mut self.mobile.perms else {
            return;
        };
        match answer {
            Some(true) if !f.busy && f.perms != f.original => {
                f.busy = true;
                let (id, perms) = (f.id.clone(), f.perms);
                self.gw.device_set_permissions(id, perms, |app, r| match r {
                    Ok(()) => {
                        app.mobile.perms = None;
                        app.toasts.success(&app.ctx, "Permissions updated");
                    }
                    Err(e) => {
                        if let Some(f) = &mut app.mobile.perms {
                            f.busy = false;
                            f.error = Some(e);
                        }
                    }
                });
            }
            Some(false) => self.mobile.perms = None,
            _ => {}
        }
    }

    fn revoke_reply(&mut self, answer: Option<bool>) {
        let Some((id, _)) = &self.mobile.revoke else {
            return;
        };
        match answer {
            Some(true) => {
                let id = id.clone();
                self.mobile.revoke = None;
                self.gw.device_revoke(id, |app, r| match r {
                    Ok(()) => app.toasts.success(&app.ctx, "Device revoked"),
                    Err(e) => app
                        .toasts
                        .error(&app.ctx, format!("Could not revoke the device: {e}")),
                });
            }
            Some(false) => self.mobile.revoke = None,
            None => {}
        }
    }

    fn clear_reply(&mut self, answer: Option<bool>) {
        match answer {
            Some(true) => {
                self.mobile.clear = None;
                self.gw.relay_clear(|app, r| match r {
                    Ok(()) => app.toasts.success(&app.ctx, "Relay cleared"),
                    Err(e) => app
                        .toasts
                        .error(&app.ctx, format!("Could not clear the relay: {e}")),
                });
            }
            Some(false) => self.mobile.clear = None,
            None => {}
        }
    }
}

pub mod native;

#[cfg(test)]
mod tests {
    use super::*;

    fn pairing(id: &str, approval: bool) -> PairingView {
        PairingView {
            pairing: id.to_owned(),
            expires_unix_ms: 120_000,
            state: if approval {
                PairingState::Approval {
                    name: "Pixel".to_owned(),
                    platform: "android".to_owned(),
                    fingerprint: "AB CD".to_owned(),
                }
            } else {
                PairingState::Waiting
            },
        }
    }

    #[test]
    fn a_hidden_waiting_pairing_stays_hidden_until_restored() {
        let mut ui = MobileUi::new();
        let p = pairing("p1", false);
        assert!(ui.shows(&p));
        ui.hide(&p);
        assert!(!ui.shows(&p));
        ui.restore();
        assert!(ui.shows(&p));
    }

    #[test]
    fn the_phone_asking_to_pair_shows_a_hidden_pairing_once() {
        let mut ui = MobileUi::new();
        ui.hide(&pairing("p1", false));
        let asked = pairing("p1", true);
        assert!(ui.shows(&asked));
        // Dismissing the approval card puts it away again.
        ui.hide(&asked);
        assert!(!ui.shows(&asked));
    }

    #[test]
    fn a_hidden_approval_is_hidden_and_another_pairing_is_not() {
        let mut ui = MobileUi::new();
        ui.hide(&pairing("p1", true));
        assert!(!ui.shows(&pairing("p1", true)));
        assert!(ui.shows(&pairing("p2", true)));
        assert!(ui.shows(&pairing("p2", false)));
    }
}
