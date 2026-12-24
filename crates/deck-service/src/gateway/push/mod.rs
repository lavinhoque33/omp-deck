//! Web Push to the paired phones (`docs/notes/mobile-pwa.md`, "Web Push"): the gateway's VAPID
//! key (`push.key` in the secrets dir, next to `remote.key`), each device's subscription
//! (`Device.push` in `devices.json`), the endpoint guard ([`ssrf`]) and one sender thread
//! ([`sender`]).
//!
//! The notification center offers every canonical event ([`MobileKind`]); [`Push::offer`] fans it
//! out to the subscribed devices whose prefs want it and that are not looking at the app right
//! now. The payload is the declarative Web Push JSON, generic unless the device opted into
//! titles. A subscription the push service reports gone (404/410) is deleted.
//!
//! A phone running the Android app subscribes natively instead ([`AndroidPush`], `Device.android_push`):
//! an FCM token and the per-desktop AES key it made. The two transports are mutually exclusive on
//! one device and share its prefs; the notification is sealed and sent through FCM by [`fcm`].
//!
//! Test override: `OMP_DECK_PUSH_TEST_LOOPBACK=1` admits `http://` and loopback endpoints, for
//! verification against a local receiver only. `OMP_DECK_PUSH_CONTACT` sets the VAPID `sub`
//! (an e-mail address or `mailto:`/`https:` URL; default: the PWA's origin).

mod android_config;
pub mod fcm;
pub mod question;
pub mod queue;
pub mod sender;
pub mod ssrf;
pub mod vapid;

use std::fmt::Write as _;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use deck_remote::api::{PushPrefs, PushStateView};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use ureq::http::Uri;
use web_push_native::{Auth, p256};
use zeroize::Zeroizing;

use crate::gateway::remote::RemoteError;
use crate::gateway::remote::registry::{Device, Registry};
use crate::notifications::{MobileKind, Wake};
use vapid::VapidKey;

/// The VAPID key file in the gateway's secrets dir.
pub const KEY_FILE: &str = "push.key";
/// Verification only (`test-push-loopback` builds): admit `http://` and loopback endpoints and any port.
pub const TEST_LOOPBACK_ENV: &str = "OMP_DECK_PUSH_TEST_LOOPBACK";
/// The VAPID contact (`sub`).
pub const CONTACT_ENV: &str = "OMP_DECK_PUSH_CONTACT";
/// Public Android Firebase client file override, retained by supervised gateway restarts.
pub(super) const ANDROID_CONFIG_ENV: &str = android_config::ENV;
/// Largest payload sent. Web Push takes 3993 bytes of plaintext; FCM 4096 of sealed base64.
pub const MAX_PAYLOAD: usize = 2560;
/// A session title in a push is cut to this many characters.
pub const TITLE_CHARS: usize = 80;
/// How long a push service keeps an undelivered message (`TTL`).
pub const TTL: Duration = Duration::from_secs(3600);
const MAX_ENDPOINT: usize = 2048;
const MAX_KEY_TEXT: usize = 256;
/// The longest FCM registration token accepted (they are about 160 characters).
const MAX_FCM_TOKEN: usize = 4096;

/// One device's Web Push subscription, as stored in `devices.json` (keys base64url).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushSub {
    pub endpoint: String,
    pub p256dh: String,
    pub auth: String,
    pub prefs: PushPrefs,
    pub since_unix_ms: u64,
}

/// One device's native Android (FCM) registration, as stored in `devices.json`. The key is the
/// secret the phone shares with this gateway for this desktop: never logged, never sent back.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AndroidPush {
    /// The FCM registration token.
    pub token: String,
    /// The AES-256-GCM key, base64url (unpadded, canonical).
    pub key: String,
    pub prefs: PushPrefs,
    pub since_unix_ms: u64,
}

impl std::fmt::Debug for AndroidPush {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AndroidPush")
            .field("prefs", &self.prefs)
            .field("since_unix_ms", &self.since_unix_ms)
            .finish_non_exhaustive()
    }
}

/// Why a push operation was refused.
#[derive(Debug, thiserror::Error)]
pub enum PushError {
    /// The subscription is malformed (the text says what).
    #[error("{0}")]
    Invalid(String),
    /// The endpoint resolves to no public internet address.
    #[error("the push endpoint does not resolve to a public internet address")]
    Blocked,
    #[error("this device has no push subscription")]
    NotSubscribed,
    #[error("no such device")]
    NoDevice,
    /// This gateway has no FCM service account, so it cannot push to an Android app.
    #[error("this gateway is not set up to send Android push notifications")]
    AndroidUnsupported,
    /// The registration names another desktop than this gateway.
    #[error("that registration is for another desktop")]
    WrongDesktop,
    /// `devices.json` could not be written.
    #[error(transparent)]
    Store(#[from] RemoteError),
}

/// Which endpoints may be pushed to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Policy {
    /// `http://` and loopback endpoints too ([`TEST_LOOPBACK_ENV`]).
    pub allow_loopback: bool,
}

impl Policy {
    /// [`TEST_LOOPBACK_ENV`] is honoured only in builds with the `test-push-loopback` feature
    /// (tests enable it through a self dev-dependency); release artifacts ignore it.
    pub fn from_env() -> Policy {
        Policy::from_parts(
            cfg!(feature = "test-push-loopback"),
            std::env::var_os(TEST_LOOPBACK_ENV).as_deref(),
        )
    }

    /// The policy for `feature_enabled` and the override variable's value.
    fn from_parts(feature_enabled: bool, var: Option<&std::ffi::OsStr>) -> Policy {
        Policy {
            allow_loopback: feature_enabled && var.is_some_and(|v| v == "1"),
        }
    }
}

#[cfg(test)]
mod policy_tests {
    use super::Policy;
    use std::ffi::OsStr;

    #[test]
    fn loopback_override_needs_the_feature_and_the_variable() {
        let on = Some(OsStr::new("1"));
        // A build without the feature (every release artifact) ignores the variable.
        assert!(!Policy::from_parts(false, on).allow_loopback);
        assert!(!Policy::from_parts(false, None).allow_loopback);
        assert!(!Policy::from_parts(true, None).allow_loopback);
        assert!(!Policy::from_parts(true, Some(OsStr::new("0"))).allow_loopback);
        assert!(Policy::from_parts(true, on).allow_loopback);
    }
}

/// A subscription parsed for sending.
pub(crate) struct Target {
    pub(crate) uri: Uri,
    pub(crate) key: p256::PublicKey,
    pub(crate) auth: Auth,
}

/// base64url with or without padding (browsers send it unpadded).
const B64: GeneralPurpose = GeneralPurpose::new(
    &base64::alphabet::URL_SAFE,
    GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

fn invalid(why: &str) -> PushError {
    PushError::Invalid(format!("push subscription: {why}"))
}

/// Parses a subscription by hand (never through the crate's serde, which panics on a bad
/// `auth` length): an `https` endpoint with a host, a SEC1 P-256 point, an `auth` of exactly
/// 16 bytes. No network access.
pub(crate) fn parse(
    endpoint: &str,
    p256dh: &str,
    auth: &str,
    policy: Policy,
) -> Result<Target, PushError> {
    if endpoint.len() > MAX_ENDPOINT {
        return Err(invalid("the endpoint is too long"));
    }
    let uri: Uri = endpoint
        .parse()
        .map_err(|_| invalid("the endpoint is not a URL"))?;
    match uri.scheme_str() {
        Some("https") => {}
        Some("http") if policy.allow_loopback => {}
        _ => return Err(invalid("the endpoint must be an https:// URL")),
    }
    let authority = uri
        .authority()
        .ok_or_else(|| invalid("the endpoint has no host"))?;
    if !policy.allow_loopback && uri.port_u16().is_some_and(|p| p != 443) {
        return Err(invalid("the endpoint must use port 443"));
    }
    if authority.as_str().contains('@') || authority.host().is_empty() {
        return Err(invalid("the endpoint has no valid host"));
    }
    let decode = |text: &str, what: &str| {
        if text.len() > MAX_KEY_TEXT {
            return Err(invalid(&format!("{what} is too long")));
        }
        B64.decode(text.as_bytes())
            .map_err(|_| invalid(&format!("{what} is not base64url")))
    };
    let key = p256::PublicKey::from_sec1_bytes(&decode(p256dh, "p256dh")?)
        .map_err(|_| invalid("p256dh is not a P-256 public key"))?;
    let auth = decode(auth, "auth")?;
    if auth.len() != 16 {
        return Err(invalid("auth must be 16 bytes"));
    }
    Ok(Target {
        uri,
        key,
        auth: Auth::clone_from_slice(&auth),
    })
}

/// Validates a subscription a device sent, including that its endpoint resolves to a public
/// address. **Blocks** (DNS, up to 5 s): run it on a worker, then store the result with
/// [`subscribe`] on the engine thread. Its prefs are the defaults; `subscribe` keeps a
/// resubscribing device's own.
pub fn check_subscription(endpoint: &str, p256dh: &str, auth: &str) -> Result<PushSub, PushError> {
    check_with(endpoint, p256dh, auth, Policy::from_env())
}

fn check_with(
    endpoint: &str,
    p256dh: &str,
    auth: &str,
    policy: Policy,
) -> Result<PushSub, PushError> {
    let target = parse(endpoint, p256dh, auth, policy)?;
    ssrf::check_host(&target.uri, policy)?;
    Ok(PushSub {
        endpoint: endpoint.to_owned(),
        p256dh: URL_SAFE_NO_PAD.encode(target.key.to_sec1_bytes()),
        auth: URL_SAFE_NO_PAD.encode(target.auth),
        prefs: PushPrefs::default(),
        since_unix_ms: 0,
    })
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// Device `d`'s push prefs, whichever transport it has. `None`: no subscription.
pub(crate) fn prefs(d: &Device) -> Option<PushPrefs> {
    current(d).map(|(prefs, _)| prefs)
}

/// A device's push prefs and `since`, whichever transport it has.
fn current(device: &Device) -> Option<(PushPrefs, u64)> {
    match (&device.push, &device.android_push) {
        (Some(s), _) => Some((s.prefs, s.since_unix_ms)),
        (None, Some(a)) => Some((a.prefs, a.since_unix_ms)),
        (None, None) => None,
    }
}

/// Stores `sub` (from [`check_subscription`]) as device `id`'s subscription, replacing a native
/// Android registration if it had one (the transports are exclusive). A device that resubscribes
/// keeps its prefs, whichever transport it had; its `since` stays while the endpoint is the same.
/// Returns whether an Android registration was replaced: pushes queued for it must be purged.
pub fn subscribe(registry: &mut Registry, id: &str, sub: PushSub) -> Result<bool, PushError> {
    let device = registry.get(id).ok_or(PushError::NoDevice)?;
    let replaced_android = device.android_push.is_some();
    let mut sub = sub;
    sub.since_unix_ms = now_ms();
    if let Some((prefs, since)) = current(device) {
        sub.prefs = prefs;
        if device
            .push
            .as_ref()
            .is_some_and(|old| old.endpoint == sub.endpoint)
        {
            sub.since_unix_ms = since;
        }
    }
    registry.update(id, |d| {
        d.push = Some(sub);
        d.android_push = None;
    })?;
    Ok(replaced_android)
}

/// Validates the native registration a device sent: no network access. `desktop` is the id of
/// this gateway (the lowercase hex of its static key); `sender_configured` whether it can send
/// through FCM at all. Its prefs are the defaults; [`subscribe_android`] keeps a device's own.
pub fn check_android(
    token: &str,
    key: &str,
    desktop: &str,
    own_desktop: &str,
    sender_configured: bool,
) -> Result<AndroidPush, PushError> {
    if !sender_configured {
        return Err(PushError::AndroidUnsupported);
    }
    let bad = |why: &str| PushError::Invalid(format!("android registration: {why}"));
    if desktop.len() != 64
        || !desktop
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(bad("the desktop id is not 64 lowercase hex digits"));
    }
    if desktop != own_desktop {
        return Err(PushError::WrongDesktop);
    }
    if token.is_empty()
        || token.len() > MAX_FCM_TOKEN
        || !token
            .bytes()
            .all(|b| b.is_ascii_graphic() && b != b'"' && b != b'\\')
    {
        return Err(bad("the token is not an FCM registration token"));
    }
    let raw = parse_key(key).ok_or_else(|| bad("the key is not 32 bytes of base64url"))?;
    Ok(AndroidPush {
        token: token.to_owned(),
        key: URL_SAFE_NO_PAD.encode(*raw),
        prefs: PushPrefs::default(),
        since_unix_ms: 0,
    })
}

/// The AES key of `text` (base64url, 32 bytes).
fn parse_key(text: &str) -> Option<Zeroizing<[u8; 32]>> {
    if text.len() > MAX_KEY_TEXT {
        return None;
    }
    let bytes = Zeroizing::new(B64.decode(text).ok()?);
    let key: [u8; 32] = bytes.as_slice().try_into().ok()?;
    Some(Zeroizing::new(key))
}

/// Stores `reg` (from [`check_android`]) as device `id`'s subscription, replacing a Web Push
/// subscription if it had one. A device that registers anew keeps its prefs, whichever transport
/// it had; its `since` stays while the token is the same. Returns whether the stored
/// registration changed (a refreshed token, a new key, another transport): pushes still queued
/// for the old one must be purged.
pub fn subscribe_android(
    registry: &mut Registry,
    id: &str,
    reg: AndroidPush,
) -> Result<bool, PushError> {
    let device = registry.get(id).ok_or(PushError::NoDevice)?;
    let mut reg = reg;
    reg.since_unix_ms = now_ms();
    if let Some((prefs, since)) = current(device) {
        reg.prefs = prefs;
        if device
            .android_push
            .as_ref()
            .is_some_and(|old| old.token == reg.token)
        {
            reg.since_unix_ms = since;
        }
    }
    let unchanged = device.push.is_none() && device.android_push.as_ref() == Some(&reg);
    if !unchanged {
        registry.update(id, |d| {
            d.android_push = Some(reg);
            d.push = None;
        })?;
    }
    Ok(!unchanged)
}

/// Deletes device `id`'s subscription of either transport (none: nothing to do).
pub fn unsubscribe(registry: &mut Registry, id: &str) -> Result<(), PushError> {
    let device = registry.get(id).ok_or(PushError::NoDevice)?;
    if device.has_push() {
        registry.update(id, |d| {
            d.push = None;
            d.android_push = None;
        })?;
    }
    Ok(())
}

/// Sets which events device `id` is pushed.
pub fn set_prefs(registry: &mut Registry, id: &str, mut prefs: PushPrefs) -> Result<(), PushError> {
    let device = registry.get(id).ok_or(PushError::NoDevice)?;
    // Older companions cannot see the overrides and must not reset them.
    if let Some((previous, _)) = current(device) {
        prefs.agent_messages = prefs.agent_messages.or(previous.agent_messages);
        prefs.agent_titles = prefs.agent_titles.or(previous.agent_titles);
        prefs.github_runs = prefs.github_runs.or(previous.github_runs);
        prefs.answers = prefs.answers.or(previous.answers);
        prefs.quiet = prefs.quiet.or(previous.quiet);
        prefs.ongoing = prefs.ongoing.or(previous.ongoing);
    }
    match current(device) {
        None => Err(PushError::NotSubscribed),
        Some((p, _)) if p == prefs => Ok(()),
        Some(_) => {
            registry.update(id, |d| {
                if let Some(s) = &mut d.push {
                    s.prefs = prefs;
                } else if let Some(a) = &mut d.android_push {
                    a.prefs = prefs;
                }
            })?;
            Ok(())
        }
    }
}

/// The device feed's push state.
pub fn state_view(device: &Device, android_config: Option<&str>) -> PushStateView {
    let (subscribed, prefs, since_unix_ms) = match current(device) {
        Some((prefs, since)) => (true, prefs, Some(since)),
        None => (false, PushPrefs::default(), None),
    };
    PushStateView {
        subscribed,
        prefs,
        since_unix_ms,
        android_config: android_config.map(str::to_owned),
    }
}

/// The push service reported a subscription gone (404/410).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Gone {
    pub device: String,
    pub endpoint: String,
}

/// Deletes the subscription [`Gone`] names, unless the device subscribed anew since. Returns
/// whether one was deleted.
pub fn forget(registry: &mut Registry, gone: &Gone) -> Result<bool, PushError> {
    let current = registry
        .get(&gone.device)
        .and_then(|d| d.push.as_ref())
        .is_some_and(|s| s.endpoint == gone.endpoint);
    if current {
        registry.update(&gone.device, |d| d.push = None)?;
    }
    Ok(current)
}

/// Deletes the Android registration [`fcm::Gone`] names: exactly that token under that key,
/// never one the phone registered since. Returns whether one was deleted.
pub fn forget_android(registry: &mut Registry, gone: &fcm::Gone) -> Result<bool, PushError> {
    let current = registry
        .get(&gone.device)
        .and_then(|d| d.android_push.as_ref())
        .is_some_and(|a| a.token == gone.token && a.key == gone.key);
    if current {
        registry.update(&gone.device, |d| d.android_push = None)?;
    }
    Ok(current)
}

// ---- payload ------------------------------------------------------------------------------------

/// `Topic`: 22 base64url characters of SHA-256(`seed`), so pending pushes coalesce per session.
pub fn topic(seed: &str) -> String {
    let mut t = URL_SAFE_NO_PAD.encode(Sha256::digest(seed.as_bytes()));
    t.truncate(22);
    t
}

pub(crate) fn wants(prefs: &PushPrefs, kind: MobileKind) -> bool {
    match kind {
        MobileKind::TurnFinished => prefs.turn_finished,
        MobileKind::Attention => prefs.attention,
        MobileKind::AgentMessage => prefs.agent_messages.unwrap_or(prefs.attention),
        MobileKind::Ended => prefs.ended,
        MobileKind::Runs { .. } => prefs.github_runs == Some(true),
    }
}

pub(super) fn cut(s: &str, max: usize) -> &str {
    s.char_indices().nth(max).map_or(s, |(i, _)| &s[..i])
}

/// The notification body: generic, or naming the session when `show_titles`.
fn body(kind: MobileKind, title: Option<&str>) -> String {
    match (kind, title.map(str::trim).filter(|t| !t.is_empty())) {
        (MobileKind::TurnFinished, None) => "A session finished".to_owned(),
        (MobileKind::Attention, None) => "A session needs your attention".to_owned(),
        (MobileKind::Ended, None) => "A session ended".to_owned(),
        (MobileKind::AgentMessage, None) => "An agent sent you a message".to_owned(),
        (MobileKind::Runs { ok: true }, None) => "GitHub runs passed".to_owned(),
        (MobileKind::Runs { ok: false }, None) => "GitHub runs failed".to_owned(),
        (MobileKind::TurnFinished, Some(t)) => format!("{} finished", cut(t, TITLE_CHARS)),
        (MobileKind::Attention, Some(t)) => {
            format!("{} needs your attention", cut(t, TITLE_CHARS))
        }
        (MobileKind::Ended, Some(t)) => format!("{} ended", cut(t, TITLE_CHARS)),
        (MobileKind::AgentMessage | MobileKind::Runs { .. }, Some(t)) => {
            cut(t, TITLE_CHARS).to_owned()
        }
    }
}

/// What a push opens in the PWA.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Opens {
    /// The conversation of the omp session with this id (`#s=`).
    Session(String),
    /// The conversation of a live session the gateway has no session id for yet (its file is not
    /// in the latest scan, e.g. started seconds ago), by its live key (`#route=conversation&live=`).
    Live(String),
}

impl Opens {
    fn seed(&self) -> &str {
        match self {
            Opens::Session(id) | Opens::Live(id) => id,
        }
    }
}

/// Percent-encodes everything but RFC 3986 unreserved characters (a URL query value).
fn encode_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            // Writing into a String cannot fail.
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

/// The declarative Web Push JSON (at most [`MAX_PAYLOAD`] bytes; a titled body that does not
/// fit falls back to the generic one). `navigate` opens `opens` in the PWA (`None`: its start page).
pub fn payload(
    kind: MobileKind,
    title: Option<&str>,
    origin: &str,
    opens: Option<&Opens>,
    tag: &str,
) -> Option<Vec<u8>> {
    let navigate = navigate(origin, opens);
    encode_notification(&navigate, tag, &body(kind, title), &[])
        .or_else(|| encode_notification(&navigate, tag, &body(kind, None), &[]))
}

pub(super) fn navigate(origin: &str, opens: Option<&Opens>) -> String {
    let origin = origin.trim_end_matches('/');
    match opens {
        Some(Opens::Session(id)) => format!("{origin}/#s={}", encode_component(id)),
        Some(Opens::Live(key)) => {
            format!(
                "{origin}/#route=conversation&live={}",
                encode_component(key)
            )
        }
        None => format!("{origin}/"),
    }
}

/// A button of a notification.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Action {
    /// What the phone sends back (`answer_push`).
    pub action: String,
    pub title: String,
    /// The phone asks for an unlock first.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub unlock: bool,
}

/// A waiting question as one device's notification states it. The body and the buttons belong
/// together: when they do not fit, the plain "needs your attention" goes out instead.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asked {
    pub body: String,
    pub actions: Vec<Action>,
}

fn encode_notification(
    navigate: &str,
    tag: &str,
    body: &str,
    actions: &[Action],
) -> Option<Vec<u8>> {
    let mut notification = serde_json::json!({
        "title": "OmpDeck",
        "body": body,
        "navigate": navigate,
        "tag": tag,
        "silent": false,
    });
    if !actions.is_empty() {
        notification["actions"] = serde_json::to_value(actions).ok()?;
    }
    serde_json::to_vec(&serde_json::json!({
        "web_push": 8030,
        "notification": notification,
    }))
    .ok()
    .filter(|p| p.len() <= MAX_PAYLOAD)
}

/// What the ongoing notification of an Android phone shows.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Work {
    pub working: u32,
    pub waiting: u32,
    /// The longest-running session and what it is doing; only with `show_titles`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current: Option<String>,
    /// When its turn began: the phone runs the clock. `None`: nothing works, some only wait.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since_unix_ms: Option<u64>,
    /// What it opens.
    pub navigate: String,
    /// The session that has waited for the user the longest.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub needs: Option<String>,
}

/// The payload of `work` (`None`: the notification goes). An app that does not know it finds no
/// `notification` and shows nothing.
fn work_payload(work: Option<&Work>) -> Option<Vec<u8>> {
    let ongoing = match work {
        Some(w) => serde_json::to_value(w).ok()?,
        None => serde_json::json!({ "working": 0, "waiting": 0 }),
    };
    serde_json::to_vec(&serde_json::json!({ "web_push": 8030, "ongoing": ongoing }))
        .ok()
        .filter(|p| p.len() <= MAX_PAYLOAD)
}

/// One canonical event, as the engine offers it.
#[derive(Clone, Copy, Debug)]
pub struct Offer<'a> {
    pub kind: MobileKind,
    /// The session's label; agent messages append `: <message title>`.
    pub title: &'a str,
    /// What the notification opens (`None`: the app opens at its start page).
    pub opens: Option<&'a Opens>,
    /// Coalescing seed when nothing is opened (the live session's key).
    pub fallback: &'a str,
    /// The PWA's origin (the relay's).
    pub origin: &'a str,
    /// This desktop's id (the lowercase hex of the gateway's static key): what an Android
    /// notification is bound to. Empty: mobile access is unavailable, no Android push is sent.
    pub desktop: &'a str,
}

// ---- engine handle ------------------------------------------------------------------------------

/// The engine's push state: the VAPID key and its sender, and the FCM account and its sender
/// (each started at the first push to its kind of device).
pub struct Push {
    key: Option<Arc<VapidKey>>,
    policy: Policy,
    contact: Option<String>,
    sender: Option<sender::Sender>,
    gone: Arc<Mutex<Vec<Gone>>>,
    fcm: Option<Arc<fcm::Config>>,
    android_config: Option<String>,
    android: Option<fcm::Sender>,
    android_gone: Arc<Mutex<Vec<fcm::Gone>>>,
    works: Works,
    last_test: std::collections::HashMap<String, std::time::Instant>,
    wake: Wake,
}

/// `OMP_DECK_PUSH_CONTACT` as a VAPID subject: `mailto:`/`https:` kept, a bare address made
/// `mailto:`.
fn contact_from(text: &str) -> Option<String> {
    let text = text.trim();
    if text.starts_with("mailto:") || text.starts_with("https://") {
        Some(text.to_owned())
    } else if text.contains('@') && !text.contains(char::is_whitespace) {
        Some(format!("mailto:{text}"))
    } else {
        None
    }
}

/// The messages for the ongoing notifications.
#[derive(Default)]
struct Works {
    /// How many were queued.
    count: u64,
    /// The expiry of the last one: a phone takes only a later one.
    until_unix_ms: u64,
    ended: Arc<Mutex<Vec<WorkEnd>>>,
}

/// What became of the message `number` for the ongoing notification of `device`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkEnd {
    pub device: String,
    pub number: u64,
    /// Google has it; else it was given up.
    pub sent: bool,
}

impl Push {
    /// Loads (or creates) `push.key` in the secrets `dir`, and reads the FCM service account
    /// ([`fcm::load`]) and public Android client options once. Missing client options only
    /// disable automatic phone setup; sender readiness and existing registrations are unchanged.
    pub fn open(dir: &Path, wake: Wake) -> Push {
        let key = crate::gateway::secret_dir(dir)
            .map_err(|e| format!("protecting {}: {e}", dir.display()))
            .and_then(|()| vapid::load_or_create(&dir.join(KEY_FILE)).map_err(|e| e.to_string()));
        let key = key
            .map_err(|e| log::error!("Web Push is unavailable: {e}"))
            .ok();
        let contact = std::env::var(CONTACT_ENV).ok().and_then(|c| {
            let parsed = contact_from(&c);
            if parsed.is_none() {
                log::warn!("ignoring {CONTACT_ENV}: not an e-mail address or https URL");
            }
            parsed
        });
        let fcm = fcm::load(dir);
        let android_config = android_config::load(dir, fcm.as_ref());
        let mut push = Push::with_key(key, Policy::from_env(), contact, wake).with_fcm(fcm);
        push.android_config = android_config;
        push
    }

    pub fn with_key(
        key: Option<VapidKey>,
        policy: Policy,
        contact: Option<String>,
        wake: Wake,
    ) -> Push {
        Push {
            key: key.map(Arc::new),
            policy,
            contact,
            sender: None,
            gone: Arc::new(Mutex::new(Vec::new())),
            fcm: None,
            android_config: None,
            android: None,
            android_gone: Arc::new(Mutex::new(Vec::new())),
            works: Works::default(),
            last_test: Default::default(),
            wake,
        }
    }

    /// Android push goes through `fcm` (`None`: it is unavailable).
    pub fn with_fcm(mut self, fcm: Option<fcm::Config>) -> Push {
        // Replacing the sender must never leave public options for the previous project.
        self.android_config = None;
        self.fcm = fcm.map(Arc::new);
        self
    }

    /// `Welcome.push_key` (empty: push is unavailable).
    pub fn public_key(&self) -> String {
        self.key
            .as_ref()
            .map_or_else(String::new, |k| k.public_key().to_owned())
    }

    /// Whether this gateway can send to Android apps (`FEATURE_ANDROID_PUSH`).
    pub fn android_configured(&self) -> bool {
        self.fcm.is_some()
    }

    /// Startup-validated, public Firebase options for the authenticated self-device feed.
    pub fn android_config(&self) -> Option<&str> {
        self.android_config.as_deref()
    }

    /// Queues the push of `offer` to every subscribed device that wants its kind and is not
    /// `present` (a live connection reports the app visible). `ask` states a waiting question
    /// for a device (`None`: the plain text goes out).
    pub fn offer(
        &mut self,
        devices: &[Device],
        present: impl Fn(&str) -> bool,
        offer: &Offer<'_>,
        ask: &mut dyn FnMut(&Device, &PushPrefs) -> Option<Asked>,
    ) {
        let topic = topic(offer.opens.map_or(offer.fallback, Opens::seed));
        for d in devices {
            let (prefs, android) = match (&d.push, &d.android_push) {
                (Some(s), _) => (s.prefs, None),
                (None, Some(a)) => (a.prefs, Some(a)),
                (None, None) => continue,
            };
            if !wants(&prefs, offer.kind) || present(&d.id) {
                continue;
            }
            let allow_title = match offer.kind {
                MobileKind::AgentMessage => prefs.agent_titles.unwrap_or(prefs.show_titles),
                _ => prefs.show_titles,
            };
            let title = allow_title.then_some(offer.title);
            let asked = ask(d, &prefs).and_then(|a| {
                let navigate = navigate(offer.origin, offer.opens);
                encode_notification(&navigate, &topic, &a.body, &a.actions)
            });
            let payload =
                asked.or_else(|| payload(offer.kind, title, offer.origin, offer.opens, &topic));
            let Some(payload) = payload else {
                log::warn!("push to {}: the payload does not fit", d.id);
                continue;
            };
            if let Some(sub) = &d.push {
                self.offer_web(
                    d,
                    sub,
                    payload,
                    &topic,
                    offer.origin,
                    matches!(offer.kind, MobileKind::Attention | MobileKind::AgentMessage),
                );
            } else if let Some(a) = android {
                let kind = fcm::Kind::Event;
                self.offer_android(d, a, &payload, offer.desktop, kind, Duration::ZERO);
            }
        }
    }

    /// The authenticated phone explicitly requested this; ignore foreground suppression and
    /// event filters. Queue admission, never a receipt from the provider or operating system.
    pub(crate) fn test_delivery(
        &mut self,
        d: &Device,
        origin: &str,
        desktop: &str,
    ) -> Result<(), &'static str> {
        self.last_test
            .retain(|_, at| at.elapsed() < Duration::from_secs(30));
        if self.last_test.contains_key(&d.id) {
            return Err("Wait 30 seconds between push tests");
        }
        let tag = "ompdeck-test";
        let data = encode_notification(
            &format!("{}/", origin.trim_end_matches('/')),
            tag,
            "Test notification from your desktop",
            &[],
        )
        .ok_or("Test notification does not fit")?;
        let queued = if let Some(sub) = &d.push {
            self.offer_web(d, sub, data, tag, origin, true)
        } else if let Some(reg) = &d.android_push {
            // The native receiver suppresses foreground notifications. Allow time to press Home.
            let kind = fcm::Kind::Event;
            self.offer_android(d, reg, &data, desktop, kind, Duration::from_secs(10))
        } else {
            return Err("Enable push on this phone first");
        };
        if !queued {
            return Err("Desktop push sender is unavailable");
        }
        self.last_test
            .insert(d.id.clone(), std::time::Instant::now());
        Ok(())
    }

    /// Queues the state of the ongoing notification of `d`: the number under which
    /// [`Push::take_work_ends`] tells what became of it. `None`: it cannot be sent.
    pub(super) fn work(&mut self, d: &Device, desktop: &str, work: Option<&Work>) -> Option<u64> {
        let (Some(reg), Some(payload)) = (&d.android_push, work_payload(work)) else {
            return None;
        };
        self.works.count += 1;
        let number = self.works.count;
        let kind = fcm::Kind::Work(number);
        self.offer_android(d, reg, &payload, desktop, kind, Duration::ZERO)
            .then_some(number)
    }

    /// Waits until the queued Android pushes are delivered or given up, `max` at most.
    pub(super) fn flush(&self, max: Duration) {
        if let Some(s) = &self.android {
            s.flush(max);
        }
    }

    fn offer_web(
        &mut self,
        d: &Device,
        sub: &PushSub,
        payload: Vec<u8>,
        topic: &str,
        origin: &str,
        urgent: bool,
    ) -> bool {
        let Some(key) = &self.key else {
            return false;
        };
        let contact = self.contact.clone().unwrap_or_else(|| origin.to_owned());
        if self.sender.is_none() {
            let gone = self.gone.clone();
            let wake = self.wake.clone();
            let report = move |g: Gone| {
                lock(&gone).push(g);
                wake();
            };
            match sender::Sender::start(key.clone(), self.policy, Arc::new(report)) {
                Ok(s) => self.sender = Some(s),
                Err(e) => {
                    log::error!("cannot start the push sender: {e}");
                    return false;
                }
            }
        }
        if let Some(s) = &self.sender {
            s.send(sender::Job {
                device: d.id.clone(),
                endpoint: sub.endpoint.clone(),
                p256dh: sub.p256dh.clone(),
                auth: sub.auth.clone(),
                payload,
                urgency: if urgent { "high" } else { "normal" },
                topic: topic.to_owned(),
                contact,
            });
        }
        self.sender.is_some()
    }

    fn offer_android(
        &mut self,
        d: &Device,
        reg: &AndroidPush,
        payload: &[u8],
        desktop: &str,
        kind: fcm::Kind,
        delay: Duration,
    ) -> bool {
        let Some(config) = &self.fcm else {
            return false;
        };
        if desktop.is_empty() {
            return false;
        }
        let Some(key) = parse_key(&reg.key) else {
            log::warn!("push to {}: its stored Android key is unusable", d.id);
            return false;
        };
        let mut expires_unix_ms =
            now_ms().saturating_add(u64::try_from(kind.ttl().as_millis()).unwrap_or(u64::MAX));
        if let fcm::Kind::Work(_) = kind {
            expires_unix_ms = expires_unix_ms.max(self.works.until_unix_ms + 1);
            self.works.until_unix_ms = expires_unix_ms;
        }
        let Some(plaintext) = fcm::plaintext(payload, expires_unix_ms) else {
            log::warn!("push to {}: the payload does not fit", d.id);
            return false;
        };
        if self.android.is_none() {
            let gone = self.android_gone.clone();
            let wake = self.wake.clone();
            let ended = self.works.ended.clone();
            let report = move |f: fcm::Fate| {
                match f {
                    fcm::Fate::Gone(g) => lock(&gone).push(g),
                    fcm::Fate::Work {
                        device,
                        number,
                        sent,
                    } => lock(&ended).push(WorkEnd {
                        device,
                        number,
                        sent,
                    }),
                }
                wake();
            };
            match fcm::Sender::start(config.clone(), Arc::new(report)) {
                Ok(s) => self.android = Some(s),
                Err(e) => {
                    log::error!("cannot start the Android push sender: {e}");
                    return false;
                }
            }
        }
        if let Some(s) = &self.android {
            s.send_after(
                fcm::Job {
                    device: d.id.clone(),
                    token: reg.token.clone(),
                    key,
                    desktop: desktop.to_owned(),
                    plaintext,
                    expires_unix_ms,
                    kind,
                },
                delay,
            );
        }
        self.android.is_some()
    }

    /// Drops the pushes still queued for device `id` (revoked, unsubscribed or registered
    /// anew), of either transport; one in flight is not retried.
    pub fn purge(&self, id: &str) {
        if let Some(s) = &self.sender {
            s.purge(id);
        }
        if let Some(s) = &self.android {
            s.purge(id);
        }
    }

    /// Subscriptions the push services reported gone since the last call.
    pub fn take_gone(&self) -> Vec<Gone> {
        std::mem::take(&mut *lock(&self.gone))
    }

    /// Android registrations FCM reported unregistered since the last call.
    pub fn take_gone_android(&self) -> Vec<fcm::Gone> {
        std::mem::take(&mut *lock(&self.android_gone))
    }

    /// What became of the messages for the ongoing notifications since the last call.
    pub(super) fn take_work_ends(&self) -> Vec<WorkEnd> {
        std::mem::take(&mut *lock(&self.works.ended))
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests;
