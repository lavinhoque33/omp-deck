//! Mobile access in the settings: the relay, this desktop's fingerprint, the paired devices and the
//! "Pair a device" entry, plus the pure helpers the pairing dialog shares (link wording, last
//! seen, QR module grid, countdown). Everything here only draws and reports a [`MobileAction`];
//! the app (`app/mobile.rs`) owns the dialogs and talks to the gateway.

use deck_service::gateway::protocol::{DeviceView, MobileView, RelayLink};

use crate::badge::Hue;

use crate::tree_layout::age;

/// "Reconnect" applies: a relay is set, Mobile access is on, and the link is refused or waiting
/// in backoff.
pub fn can_reconnect(view: Option<&MobileView>, mode_off: bool) -> bool {
    view.is_some_and(|v| {
        v.relay.is_some()
            && !mode_off
            && matches!(
                v.link,
                RelayLink::Refused { .. } | RelayLink::Connecting { attempt: 1.., .. }
            )
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MobileAction {
    /// "Set relay…" / "Change…".
    EditRelay,
    ClearRelay,
    /// Restart the relay link now.
    Reconnect,
    Pair,
    /// Device id.
    Rename(String),
    Permissions(String),
    Revoke(String),
}

// ------------------------------------------------------------------ wording

/// How the relay link reads in the card.
#[derive(Debug, PartialEq, Eq)]
pub struct LinkLabel {
    pub text: String,
    pub hue: Hue,
    pub detail: Option<String>,
}

pub fn link_label(link: &RelayLink, mode_off: bool) -> LinkLabel {
    match link {
        RelayLink::Off => LinkLabel {
            text: "Off".to_owned(),
            hue: Hue::Amber,
            detail: mode_off.then(|| "Turn on Mobile access to connect".to_owned()),
        },
        RelayLink::Connecting { attempt, error } => LinkLabel {
            text: format!("Connecting, attempt {attempt}"),
            hue: Hue::Amber,
            detail: error.clone(),
        },
        RelayLink::Up => LinkLabel {
            text: "Connected".to_owned(),
            hue: Hue::Green,
            detail: None,
        },
        RelayLink::Refused { reason } => LinkLabel {
            text: "Refused".to_owned(),
            hue: Hue::Rose,
            detail: Some(reason.clone()),
        },
    }
}

/// Why "Pair a device" is unavailable.
#[derive(Debug, PartialEq, Eq)]
pub enum PairBlock {
    GatewayDown,
    NoReport,
    NoRelay,
    ModeOff,
    NotRunning,
    Connecting,
    Refused(String),
    AlreadyOpen,
}

impl PairBlock {
    /// Full sentence (tooltip, toast).
    pub fn text(&self) -> String {
        match self {
            PairBlock::Refused(reason) => format!("The relay refused the connection: {reason}"),
            other => other.short().to_owned(),
        }
    }

    /// Reason without the dynamic part (palette rows).
    pub fn short(&self) -> &'static str {
        match self {
            PairBlock::GatewayDown => "The gateway is not reachable right now.",
            PairBlock::NoReport => "Waiting for the gateway to report mobile access.",
            PairBlock::NoRelay => "Set a relay first.",
            PairBlock::ModeOff => "Turn on Mobile access first.",
            PairBlock::NotRunning => "The relay link is not running yet.",
            PairBlock::Connecting => "Waiting for the relay connection…",
            PairBlock::Refused(_) => "The relay refused the connection.",
            PairBlock::AlreadyOpen => "A pairing is already open.",
        }
    }
}

/// What stops "Pair a device", or `None` when it can be used.
pub fn pair_block(
    view: Option<&MobileView>,
    mode_off: bool,
    gateway_up: bool,
) -> Option<PairBlock> {
    if !gateway_up {
        return Some(PairBlock::GatewayDown);
    }
    let Some(view) = view else {
        return Some(PairBlock::NoReport);
    };
    if view.relay.is_none() {
        return Some(PairBlock::NoRelay);
    }
    match &view.link {
        RelayLink::Up => view.pairing.is_some().then_some(PairBlock::AlreadyOpen),
        RelayLink::Off if mode_off => Some(PairBlock::ModeOff),
        RelayLink::Off => Some(PairBlock::NotRunning),
        RelayLink::Connecting { .. } => Some(PairBlock::Connecting),
        RelayLink::Refused { reason } => Some(PairBlock::Refused(reason.clone())),
    }
}

/// `online`, `last seen 5m ago`, `last seen just now` or `never connected`.
pub fn presence_text(d: &DeviceView, now_ms: u64) -> String {
    if d.online {
        return "online".to_owned();
    }
    if d.last_seen_unix_ms == 0 {
        return "never connected".to_owned();
    }
    let a = age((now_ms / 1000) as i64, (d.last_seen_unix_ms / 1000) as i64);
    if a == "now" {
        "last seen just now".to_owned()
    } else {
        format!("last seen {a} ago")
    }
}

/// `m:ss` until `expires_ms` (`0:00` once past).
pub fn countdown(expires_ms: u64, now_ms: u64) -> String {
    let s = expires_ms.saturating_sub(now_ms).div_ceil(1000);
    format!("{}:{:02}", s / 60, s % 60)
}

// ------------------------------------------------------------------ pairing end

/// What the dialog last showed of a pairing, to tell how it ended once the topic drops it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairingSeen {
    pub id: String,
    pub expires_ms: u64,
    /// `(name, fingerprint)` once a device asked.
    pub approval: Option<(String, String)>,
}

/// What this window itself did to the pairing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LocalEnd {
    Approved,
    Denied,
    Cancelled,
}

#[derive(Debug, PartialEq, Eq)]
pub enum PairingEnd {
    Paired(String),
    Denied,
    Cancelled,
    Expired,
    /// Closed by something else (another window's cancel or deny, the gateway).
    Closed,
}

pub fn pairing_end(
    seen: &PairingSeen,
    local: Option<LocalEnd>,
    devices: &[DeviceView],
    now_ms: u64,
) -> PairingEnd {
    if let Some((name, fingerprint)) = &seen.approval
        && (local == Some(LocalEnd::Approved)
            || devices.iter().any(|d| &d.fingerprint == fingerprint))
    {
        return PairingEnd::Paired(name.clone());
    }
    match local {
        Some(LocalEnd::Denied) => PairingEnd::Denied,
        Some(LocalEnd::Cancelled) => PairingEnd::Cancelled,
        _ if now_ms >= seen.expires_ms => PairingEnd::Expired,
        _ => PairingEnd::Closed,
    }
}

// ------------------------------------------------------------------ QR code

/// Modules of quiet zone around the code (the QR specification asks for four).
pub const QR_QUIET: usize = 4;

/// A QR code's dark/light modules.
pub struct QrGrid {
    size: usize,
    dark: Vec<bool>,
}

impl Drop for QrGrid {
    /// The modules encode the pairing link: wipe them with it.
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.dark);
    }
}

impl QrGrid {
    /// Encodes `text` with medium error correction.
    pub fn encode(text: &str) -> Result<QrGrid, String> {
        let qr = qrcodegen::QrCode::encode_text(text, qrcodegen::QrCodeEcc::Medium)
            .map_err(|_| "The link is too long for a QR code.".to_owned())?;
        let size = qr.size() as usize;
        let mut dark = Vec::with_capacity(size * size);
        for y in 0..size {
            for x in 0..size {
                dark.push(qr.get_module(x as i32, y as i32));
            }
        }
        Ok(QrGrid { size, dark })
    }

    /// Modules per side, without the quiet zone.
    pub fn size(&self) -> usize {
        self.size
    }

    /// Modules per side with the quiet zone.
    pub fn total(&self) -> usize {
        self.size + 2 * QR_QUIET
    }

    pub fn is_dark(&self, x: usize, y: usize) -> bool {
        self.dark[y * self.size + x]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_service::gateway::protocol::Permissions;
    use deck_service::gateway::protocol::RelayConnectionView;

    fn device(online: bool, last_seen_ms: u64) -> DeviceView {
        DeviceView {
            id: "d1".into(),
            name: "Pixel".into(),
            platform: "Android".into(),
            fingerprint: "aaaa bbbb".into(),
            permissions: Permissions::default(),
            created_unix_ms: 1,
            last_seen_unix_ms: last_seen_ms,
            online,
            push: false,
        }
    }

    fn view(link: RelayLink) -> MobileView {
        MobileView {
            relay: Some(RelayConnectionView {
                url: "wss://r.example".into(),
                room_id: "room".into(),
                contact_unix_ms: None,
            }),
            link,
            fingerprint: "ffff".into(),
            devices: Vec::new(),
            pairing: None,
        }
    }

    #[test]
    fn link_labels() {
        let off = link_label(&RelayLink::Off, true);
        assert_eq!(off.text, "Off");
        assert_eq!(
            off.detail.as_deref(),
            Some("Turn on Mobile access to connect")
        );
        assert_eq!(link_label(&RelayLink::Off, false).detail, None);
        let c = link_label(
            &RelayLink::Connecting {
                attempt: 3,
                error: Some("dns".into()),
            },
            false,
        );
        assert_eq!(c.text, "Connecting, attempt 3");
        assert_eq!(c.detail.as_deref(), Some("dns"));
        assert_eq!(link_label(&RelayLink::Up, false).text, "Connected");
        let r = link_label(
            &RelayLink::Refused {
                reason: "bad key".into(),
            },
            false,
        );
        assert_eq!(
            (r.text.as_str(), r.detail.as_deref()),
            ("Refused", Some("bad key"))
        );
    }

    #[test]
    fn reconnect_only_when_refused_or_backing_off() {
        let connecting = |attempt| RelayLink::Connecting {
            attempt,
            error: None,
        };
        let refused = RelayLink::Refused { reason: "x".into() };
        assert!(can_reconnect(Some(&view(refused.clone())), false));
        assert!(can_reconnect(Some(&view(connecting(2))), false));
        assert!(!can_reconnect(Some(&view(connecting(0))), false));
        assert!(!can_reconnect(Some(&view(RelayLink::Up)), false));
        assert!(!can_reconnect(Some(&view(RelayLink::Off)), false));
        assert!(!can_reconnect(Some(&view(refused.clone())), true));
        assert!(!can_reconnect(None, false));
        let mut v = view(refused);
        v.relay = None;
        assert!(!can_reconnect(Some(&v), false));
    }

    #[test]
    fn pairing_needs_the_link_up() {
        assert_eq!(pair_block(Some(&view(RelayLink::Up)), false, true), None);
        assert_eq!(
            pair_block(Some(&view(RelayLink::Up)), false, false),
            Some(PairBlock::GatewayDown)
        );
        assert_eq!(pair_block(None, false, true), Some(PairBlock::NoReport));
        let mut v = view(RelayLink::Up);
        v.relay = None;
        assert_eq!(pair_block(Some(&v), false, true), Some(PairBlock::NoRelay));
        assert_eq!(
            pair_block(Some(&view(RelayLink::Off)), true, true),
            Some(PairBlock::ModeOff)
        );
        assert_eq!(
            pair_block(Some(&view(RelayLink::Off)), false, true),
            Some(PairBlock::NotRunning)
        );
        let refused = view(RelayLink::Refused {
            reason: "nope".into(),
        });
        let block = pair_block(Some(&refused), false, true).unwrap();
        assert!(block.text().contains("nope"));
        assert!(!block.short().contains("nope"));
        let mut open = view(RelayLink::Up);
        open.pairing = Some(deck_service::gateway::protocol::PairingView {
            pairing: "p".into(),
            expires_unix_ms: 1,
            state: deck_service::gateway::protocol::PairingState::Waiting,
        });
        assert_eq!(
            pair_block(Some(&open), false, true),
            Some(PairBlock::AlreadyOpen)
        );
    }

    #[test]
    fn last_seen() {
        let now = 10_000_000_000;
        assert_eq!(presence_text(&device(true, 0), now), "online");
        assert_eq!(presence_text(&device(false, 0), now), "never connected");
        assert_eq!(
            presence_text(&device(false, now - 5_000), now),
            "last seen just now"
        );
        assert_eq!(
            presence_text(&device(false, now - 5 * 60_000), now),
            "last seen 5m ago"
        );
        assert_eq!(
            presence_text(&device(false, now - 3 * 86_400_000), now),
            "last seen 3d ago"
        );
    }

    #[test]
    fn countdown_rounds_up_and_floors_at_zero() {
        assert_eq!(countdown(120_000, 0), "2:00");
        assert_eq!(countdown(120_000, 500), "2:00");
        assert_eq!(countdown(120_000, 1_000), "1:59");
        assert_eq!(countdown(1_000, 5_000), "0:00");
    }

    #[test]
    fn qr_rejects_oversized_text() {
        assert!(QrGrid::encode(&"x".repeat(5000)).is_err());
    }

    #[test]
    fn pairing_endings() {
        let waiting = PairingSeen {
            id: "p".into(),
            expires_ms: 1_000,
            approval: None,
        };
        let asked = PairingSeen {
            approval: Some(("Pixel".into(), "aaaa bbbb".into())),
            ..waiting.clone()
        };
        let paired = [device(false, 0)];
        assert_eq!(
            pairing_end(&asked, None, &paired, 500),
            PairingEnd::Paired("Pixel".into())
        );
        assert_eq!(
            pairing_end(&asked, Some(LocalEnd::Approved), &[], 500),
            PairingEnd::Paired("Pixel".into())
        );
        assert_eq!(
            pairing_end(&asked, Some(LocalEnd::Denied), &[], 500),
            PairingEnd::Denied
        );
        assert_eq!(
            pairing_end(&waiting, Some(LocalEnd::Cancelled), &[], 500),
            PairingEnd::Cancelled
        );
        assert_eq!(pairing_end(&waiting, None, &[], 2_000), PairingEnd::Expired);
        assert_eq!(pairing_end(&waiting, None, &[], 500), PairingEnd::Closed);
        // A device that merely shares nothing with the pairing does not count as paired.
        assert_eq!(pairing_end(&asked, None, &[], 500), PairingEnd::Closed);
    }
}
