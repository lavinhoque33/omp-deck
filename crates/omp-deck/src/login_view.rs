//! The provider login wizard: OmpDeck's own `/login`. omp itself does every step (a headless omp
//! running OmpDeck's auth extension, driven by the gateway; see `Topic::OmpAccounts`); this modal
//! only shows the gateway's [`LoginView`] and sends what the user picks, types or cancels.
//!
//! Steps: the provider picker, the flow (browser link, device code, paste field, prompts) and the
//! result. The pure parts (rows, preselection, device code, the step shown) are unit-tested; the
//! app (`app/login.rs`) turns [`LoginAction`]s into gateway requests.

use deck_core::omp::auth::LoginProvider;
use deck_service::gateway::protocol::{
    LoginAuth, LoginOutcome, LoginView, OmpAccountsView, SecretText,
};
use std::time::{Duration, Instant};

/// What the user asked for this frame.
#[derive(Debug)]
pub enum LoginAction {
    /// Start a login to the provider with this login id.
    Start(String),
    /// Answer the prompt or paste field `seq` of `job`.
    Answer {
        job: u64,
        seq: u64,
        value: SecretText,
    },
    Cancel(u64),
    OpenUrl(String),
    /// Copy `text`; the second field names it for the notice.
    Copy(String, &'static str),
    /// Read omp's provider list again.
    Reload,
    /// Put the wizard away (a running login of this window is cancelled by the app).
    Close,
}

/// The wizard's own state; the login itself lives in the gateway's view.
#[derive(Default)]
pub struct LoginUi {
    /// A login id or store id to start with, resolved once the provider list arrives.
    pub preselect: Option<String>,
    search: String,
    /// The login this window started: its browser opens automatically, once.
    pub job: Option<u64>,
    /// The login id of the last start (Try again after the job is gone).
    provider: Option<String>,
    /// When `job` was accepted, and whether the gateway's view has shown it since.
    started_at: Option<Instant>,
    seen: bool,
    /// An `OmpLogin` sent and not answered yet (the provider's login id).
    pub starting: Option<String>,
    /// Why the gateway refused the last start (another login runs, omp is missing).
    pub refused: Option<(String, String)>,
    /// The job whose browser link was opened automatically.
    pub browser_opened: Option<u64>,
}

/// How long an answered field stays closed waiting for the gateway to take the answer.
const RESEND: Duration = Duration::from_secs(4);
/// How long an accepted job may stay out of the gateway's view before it counts as gone.
const UNSEEN: Duration = Duration::from_secs(15);

impl LoginUi {
    pub fn new(preselect: Option<String>) -> LoginUi {
        LoginUi {
            preselect: preselect.filter(|p| !p.trim().is_empty()),
            search: String::new(),
            job: None,
            provider: None,
            started_at: None,
            seen: false,
            starting: None,
            refused: None,
            browser_opened: None,
        }
    }

    /// An `OmpLogin` for the login id `id` went out.
    pub fn begin(&mut self, id: String) {
        self.refused = None;
        self.provider = Some(id.clone());
        self.starting = Some(id);
    }

    /// Resolves the preselection once omp's provider list has arrived: an available provider
    /// whose login can start now is returned (the app starts it); anything else lands in the
    /// picker's search.
    pub fn take_preselect(&mut self, view: &OmpAccountsView) -> Option<String> {
        if view.providers.is_empty() {
            return None;
        }
        let wanted = self.preselect.take()?;
        let idle = view.login.as_ref().is_none_or(|l| l.outcome.is_some());
        match resolve(&view.providers, &wanted) {
            Some(p) if p.available && !p.disabled && idle => Some(p.id.clone()),
            Some(p) => {
                self.search = p.name.clone();
                None
            }
            None => {
                self.search = wanted;
                None
            }
        }
    }

    /// The gateway accepted the start of `job`.
    pub fn started(&mut self, job: u64) {
        self.started_at_now(job, Instant::now());
    }

    fn started_at_now(&mut self, job: u64, now: Instant) {
        self.starting = None;
        self.refused = None;
        self.job = Some(job);
        self.started_at = Some(now);
        self.seen = false;
    }

    /// The gateway refused to start a login to `provider` (its display name) with `why`.
    pub fn refuse(&mut self, provider: String, why: String) {
        self.starting = None;
        self.refused = Some((provider, why));
    }

    pub(crate) fn last_provider(&self) -> Option<&str> {
        self.provider.as_deref()
    }

    /// Back to the provider picker.
    pub(crate) fn back(&mut self) {
        self.job = None;
        self.started_at = None;
        self.seen = false;
        self.starting = None;
        self.refused = None;
        self.search.clear();
    }

    /// Notes whether the gateway's view shows this window's job.
    pub(crate) fn observe(&mut self, view: Option<&OmpAccountsView>) {
        if let Some(job) = self.job
            && view
                .and_then(|v| v.login.as_ref())
                .is_some_and(|l| l.job == job)
        {
            self.seen = true;
        }
    }

    /// The job closing the wizard cancels: this window's, unless the view shows it finished
    /// (one not in the view yet is cancelled too; a stale cancel is harmless).
    pub fn job_to_cancel(&self, view: Option<&OmpAccountsView>) -> Option<u64> {
        let job = self.job?;
        let finished = view
            .and_then(|v| v.login.as_ref())
            .is_some_and(|l| l.job == job && l.outcome.is_some());
        (!finished).then_some(job)
    }

    /// Whether the field for `seq` (answered at `at`) is still closed: the gateway has not
    /// taken the answer yet and the answer is not given up as lost.
    pub fn waiting(sent: Option<(u64, Instant)>, seq: u64, now: Instant) -> bool {
        sent.is_some_and(|(s, at)| s == seq && now.saturating_duration_since(at) < RESEND)
    }

    /// The job of this window still running in `view`.
    pub fn running_job(&self, view: Option<&OmpAccountsView>) -> Option<u64> {
        let job = self.job?;
        view.and_then(|v| v.login.as_ref())
            .filter(|l| l.job == job && l.outcome.is_none())
            .map(|l| l.job)
    }
}

// ------------------------------------------------------------------ pure logic

/// The entry a preselection names: the login id itself, else (a store id) the entry whose id is
/// that store, else its first alias.
pub fn resolve<'a>(providers: &'a [LoginProvider], wanted: &str) -> Option<&'a LoginProvider> {
    let wanted = wanted.trim();
    providers
        .iter()
        .find(|p| p.id == wanted)
        .or_else(|| providers.iter().find(|p| p.store == wanted))
}

/// How a provider is signed in, as its badge says it: `login`, `API key`, `env: VAR`.
pub fn origin_badge(p: &LoginProvider) -> Option<String> {
    let kind = match &p.origin {
        Some(o) => {
            if o.kind == "env" {
                return Some(match &o.env_var {
                    Some(v) => format!("env: {v}"),
                    None => "env".to_owned(),
                });
            }
            o.kind.as_str()
        }
        None => p.accounts.first()?.kind.as_str(),
    };
    Some(kind_label(kind).to_owned())
}

/// `oauth` → `login`, `api_key` → `API key`; anything else as omp names it.
pub fn kind_label(kind: &str) -> &str {
    match kind {
        "oauth" => "login",
        "api_key" => "API key",
        other => other,
    }
}

/// A device code in omp's instructions (`Enter code: 0B90-E292`): groups of four or more
/// capitals or digits joined by single dashes, at least two groups (the first such run).
pub fn device_code(text: &str) -> Option<&str> {
    let bytes = text.as_bytes();
    let is_code = |b: u8| b.is_ascii_uppercase() || b.is_ascii_digit();
    let mut i = 0;
    while i < bytes.len() {
        if !is_code(bytes[i]) {
            i += 1;
            continue;
        }
        // A run of groups starting at `i`: each group 4+ long, joined by one dash.
        let start = i;
        let mut end = start;
        let mut groups = 0;
        let mut j = i;
        loop {
            let g = j;
            while j < bytes.len() && is_code(bytes[j]) {
                j += 1;
            }
            if j - g < 4 {
                break;
            }
            groups += 1;
            end = j;
            if j + 1 < bytes.len() && bytes[j] == b'-' && is_code(bytes[j + 1]) {
                j += 1;
            } else {
                break;
            }
        }
        if groups >= 2 {
            return text.get(start..end);
        }
        // No match from here: skip this group (a shorter or lone group cannot start one later
        // inside itself, since a later start would only be shorter).
        while i < bytes.len() && is_code(bytes[i]) {
            i += 1;
        }
    }
    None
}

/// The link the browser opens: omp's launch URL when it has one (it serves the real one).
pub fn browser_url(auth: &LoginAuth) -> &str {
    auth.launch_url.as_deref().unwrap_or(&auth.url)
}

/// The link to open automatically now: once per job this window started, as soon as omp
/// reports it.
pub fn auto_open<'a>(st: &LoginUi, view: Option<&'a OmpAccountsView>) -> Option<(u64, &'a str)> {
    let job = st.job?;
    let login = view?.login.as_ref().filter(|l| l.job == job)?;
    if st.browser_opened == Some(job) || login.outcome.is_some() {
        return None;
    }
    Some((job, browser_url(login.auth.as_ref()?)))
}

/// Which step the wizard shows.
#[derive(Debug, PartialEq)]
pub enum Step<'a> {
    Pick,
    /// A start is on its way to the gateway, or accepted and not in the view yet.
    Starting,
    /// The gateway refused the start ([`LoginUi::refused`]).
    Refused,
    Flow(&'a LoginView),
    Result(&'a LoginView, &'a LoginOutcome),
    /// This window's job left the gateway's view (its result expired, the gateway restarted,
    /// another login replaced it) or never showed up.
    Gone,
}

pub fn step<'a>(st: &LoginUi, view: Option<&'a OmpAccountsView>, now: Instant) -> Step<'a> {
    if st.starting.is_some() {
        return Step::Starting;
    }
    if st.refused.is_some() {
        return Step::Refused;
    }
    let Some(job) = st.job else {
        return Step::Pick;
    };
    match view.and_then(|v| v.login.as_ref()).filter(|l| l.job == job) {
        Some(l) => match &l.outcome {
            Some(o) => Step::Result(l, o),
            None => Step::Flow(l),
        },
        None if st.seen => Step::Gone,
        // Accepted, the view has not caught up yet (for a while).
        None if st
            .started_at
            .is_some_and(|at| now.saturating_duration_since(at) < UNSEEN) =>
        {
            Step::Starting
        }
        None => Step::Gone,
    }
}

#[cfg(test)]
mod tests {

    use super::*;

    fn provider(id: &str, name: &str, store: &str) -> LoginProvider {
        LoginProvider {
            id: id.into(),
            name: name.into(),
            available: true,
            store: store.into(),
            disabled: false,
            origin: None,
            accounts: Vec::new(),
        }
    }

    #[test]
    fn device_codes_are_dash_joined_groups_of_four_or_more() {
        assert_eq!(device_code("Enter code: 0B90-E292"), Some("0B90-E292"));
        assert_eq!(
            device_code("code ABCD-EFGH-IJKL then"),
            Some("ABCD-EFGH-IJKL")
        );
        // A short trailing group ends the code; a short leading one is not part of it.
        assert_eq!(device_code("ABCD-EFGH-IJ"), Some("ABCD-EFGH"));
        assert_eq!(device_code("AB-CDEF-GHIJ"), Some("CDEF-GHIJ"));
        assert_eq!(device_code("XYZ: WDJB-MJHT."), Some("WDJB-MJHT"));
        for text in [
            "paste the final redirect URL or authorization code",
            "ABCD-EF",
            "ABCD--EFGH",
            "abcd-efgh",
            "ABCDEFGH",
            "",
        ] {
            assert_eq!(device_code(text), None, "{text}");
        }
    }

    #[test]
    fn a_preselection_names_a_login_id_or_a_store() {
        let list = vec![
            provider("openai-codex", "ChatGPT", "openai-codex"),
            provider("zai-coding-plan", "Z.AI Coding Plan", "zai"),
            provider("devin-cli", "Devin CLI", "devin"),
            provider("devin-windsurf", "Devin Windsurf", "devin"),
            provider("devin", "Devin", "devin"),
        ];
        let id = |w: &str| resolve(&list, w).map(|p| p.id.as_str());
        assert_eq!(id("zai-coding-plan"), Some("zai-coding-plan"));
        // A store id: the entry with that id, else its first alias.
        assert_eq!(id("devin"), Some("devin"));
        assert_eq!(id("zai"), Some("zai-coding-plan"));
        assert_eq!(id(" openai-codex "), Some("openai-codex"));
        assert_eq!(id("nope"), None);
    }

    fn view_with(login: Option<LoginView>) -> OmpAccountsView {
        OmpAccountsView {
            login,
            ..OmpAccountsView::default()
        }
    }

    fn login(job: u64, auth: Option<LoginAuth>, outcome: Option<LoginOutcome>) -> LoginView {
        LoginView {
            job,
            provider: "anthropic".into(),
            name: "Anthropic".into(),
            auth,
            prompt: None,
            manual: None,
            progress: Vec::new(),
            outcome,
        }
    }

    #[test]
    fn the_browser_opens_once_for_a_job_this_window_started_preferring_the_launch_url() {
        let auth = LoginAuth {
            url: "https://claude.ai/x".into(),
            launch_url: Some("http://localhost:54545/launch".into()),
            instructions: None,
        };
        let mut st = LoginUi::new(None);
        let v = view_with(Some(login(4, Some(auth.clone()), None)));
        // Not this window's job.
        assert_eq!(auto_open(&st, Some(&v)), None);
        st.started(4);
        assert_eq!(
            auto_open(&st, Some(&v)),
            Some((4, "http://localhost:54545/launch"))
        );
        st.browser_opened = Some(4);
        assert_eq!(auto_open(&st, Some(&v)), None);
        // A finished job never opens it.
        let mut st = LoginUi::new(None);
        st.started(5);
        let done = view_with(Some(login(5, Some(auth), Some(LoginOutcome::Cancelled))));
        assert_eq!(auto_open(&st, Some(&done)), None);
        // No launch URL: the URL itself.
        let plain = LoginAuth {
            url: "https://github.com/login/device".into(),
            launch_url: None,
            instructions: None,
        };
        assert_eq!(browser_url(&plain), "https://github.com/login/device");
    }

    #[test]
    fn the_step_follows_this_windows_job_in_the_gateways_view() {
        let t0 = Instant::now();
        let mut st = LoginUi::new(Some("vllm".into()));
        assert_eq!(step(&st, None, t0), Step::Pick);
        st.begin("vllm".into());
        assert_eq!(step(&st, None, t0), Step::Starting);
        st.started_at_now(7, t0);
        // Accepted before the view shows it: closing cancels it all the same.
        let empty = view_with(None);
        assert_eq!(step(&st, Some(&empty), t0), Step::Starting);
        assert_eq!(st.job_to_cancel(Some(&empty)), Some(7));
        // Never showing up within `UNSEEN` counts as gone.
        assert_eq!(step(&st, Some(&empty), t0 + UNSEEN), Step::Gone);
        let running = view_with(Some(login(7, None, None)));
        st.observe(Some(&running));
        assert!(matches!(step(&st, Some(&running), t0), Step::Flow(_)));
        assert_eq!(st.running_job(Some(&running)), Some(7));
        let done = view_with(Some(login(
            7,
            None,
            Some(LoginOutcome::Done { label: None }),
        )));
        assert!(matches!(step(&st, Some(&done), t0), Step::Result(..)));
        assert_eq!(st.running_job(Some(&done)), None);
        assert_eq!(st.job_to_cancel(Some(&done)), None);
        // Once seen, a job leaving the view (expired, gateway restarted, replaced) is gone.
        assert_eq!(step(&st, Some(&empty), t0), Step::Gone);
        let other = view_with(Some(login(9, None, None)));
        assert_eq!(step(&st, Some(&other), t0), Step::Gone);
        assert_eq!(st.running_job(Some(&other)), None);
        st.back();
        assert_eq!(step(&st, Some(&other), t0), Step::Pick);
        st.refuse("vLLM".into(), "Another login is in progress".into());
        assert_eq!(step(&st, Some(&other), t0), Step::Refused);
    }

    #[test]
    fn an_answered_field_returns_when_the_gateway_still_asks_after_a_while() {
        let t0 = Instant::now();
        let sent = Some((3, t0));
        assert!(LoginUi::waiting(sent, 3, t0 + Duration::from_secs(1)));
        assert!(!LoginUi::waiting(sent, 3, t0 + RESEND));
        // omp asking again (a new seq) opens the field at once.
        assert!(!LoginUi::waiting(sent, 4, t0));
        assert!(!LoginUi::waiting(None, 3, t0));
    }

    #[test]
    fn a_preselection_starts_an_available_provider_once_the_list_arrives() {
        let mut list = vec![
            provider("vllm", "vLLM", "vllm"),
            provider("cursor", "Cursor", "cursor"),
        ];
        list[1].available = false;
        let mut v = view_with(None);
        let mut st = LoginUi::new(Some("vllm".into()));
        // Nothing listed yet: kept for later.
        assert_eq!(st.take_preselect(&v), None);
        assert_eq!(st.preselect.as_deref(), Some("vllm"));
        v.providers = list;
        assert_eq!(st.take_preselect(&v).as_deref(), Some("vllm"));
        assert_eq!(st.preselect, None);
        // Unavailable, unknown, or another login running: the picker opens searching for it.
        let mut st = LoginUi::new(Some("cursor".into()));
        assert_eq!(st.take_preselect(&v), None);
        assert_eq!(st.search, "Cursor");
        let mut st = LoginUi::new(Some("nope".into()));
        assert_eq!(st.take_preselect(&v), None);
        assert_eq!(st.search, "nope");
        v.login = Some(login(3, None, None));
        let mut st = LoginUi::new(Some("vllm".into()));
        assert_eq!(st.take_preselect(&v), None);
        assert_eq!(st.search, "vLLM");
    }
}
