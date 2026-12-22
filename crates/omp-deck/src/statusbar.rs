//! The bottom status bar: what omp's own status line shows for the active session (activity,
//! model + thinking, path, git, context meter, tokens, cost) plus the session action buttons.
//!
//! Strings are formatted once per status snapshot ([`BarView::update`]); drawing only paints.

use std::path::Path;
use std::sync::Arc;

use deck_core::ctl::{ContextBreakdown, LiveAccount, LiveModel, Progress};
use deck_core::omp::ModelInfo;
use deck_core::sessions::abbreviate_home;
use deck_core::status::{GitFollow, GitInfo, SessionStats, SessionStatus};

use crate::cost_tip::CostTip;
use crate::ctx_tip::CtxTip;
use crate::usage_state::{CardView, CredentialIssue, Serving, Summary};

use crate::model_picker::{LoadState, ModelsCache, level_options};
use deck_service::statusfmt::{
    ContextLevel, context_label, context_level, context_percent, fmt_cost, fmt_tokens,
};

// ------------------------------------------------------------------ view (cached strings)

pub struct GitView {
    pub branch: String,
    pub dirty: bool,
    /// `↑2 ↓1`
    pub sync: String,
    pub unstaged: String,
    pub staged: String,
    pub untracked: String,
    /// The counts behind the chip, for its hover card.
    pub counts: GitCounts,
    pub pr: Option<(String, String)>,
    /// The cwd is a linked worktree of this primary checkout.
    pub worktree_of: Option<std::path::PathBuf>,
}

/// Upstream distance and working-tree counts of the git chip.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GitCounts {
    pub ahead: u32,
    pub behind: u32,
    pub staged: u32,
    pub unstaged: u32,
    pub untracked: u32,
}

/// The model chip's hover card, formatted once per rebuild.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModelTip {
    /// Taken from omp's settings: the session has not used a model yet.
    pub is_default: bool,
    /// Catalog name, else the selector, else `None` (nothing recorded yet).
    pub title: Option<String>,
    pub selector: Option<String>,
    /// `high`, `auto · high`, `auto`.
    pub thinking: Option<String>,
    /// Context window, `1M`.
    pub window: Option<String>,
}

/// The tokens chip's hover card: `group_digits` of input, output, cache read, cache write.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TokensTip {
    pub input: String,
    pub output: String,
    pub cache_read: String,
    pub cache_write: String,
}

/// Everything the bar shows, formatted. Rebuilt when the snapshot or the model catalog changes.
#[derive(Default)]
pub struct BarView {
    defaults: Defaults,
    /// omp's in-memory model state (live control), used while the file records no model.
    live_model: Option<LiveModel>,
    /// The OAuth account the session uses for its model's provider (live control): the usage
    /// chip and its hover show that account's quota.
    account: Option<LiveAccount>,
    snap: Option<Arc<SessionStatus>>,
    catalog_gen: u64,
    built: bool,
    /// Bumps on every rebuild (invalidates cached segment widths).
    pub rev: u64,

    pub model_name: String,
    pub model_selector: Option<String>,
    /// `model_selector`/`level` come from omp's settings (neither the session file nor live
    /// control report a model yet): shown dimmed with a tooltip, replaced by the first real one.
    pub model_is_default: bool,
    /// Effective thinking level (None = the model has none / unknown).
    pub level: Option<String>,
    pub configured: Option<String>,
    pub model_tip: ModelTip,

    /// The working directory, `~`-abbreviated and whole: the chip elides it to the room it gets.
    pub path_text: String,
    pub path_full: String,

    pub git: Option<GitView>,
    /// The agent's worktree `git` describes instead of the session's own folder (display only).
    pub git_follow: Option<GitFollow>,

    pub ctx_label: String,
    pub ctx_frac: Option<f32>,
    pub ctx_level: Option<ContextLevel>,
    pub ctx_tip: String,
    /// The live `/context` breakdown (keyed by what it was computed from), formatted once.
    ctx_detail: Option<((i64, u64, u64), Arc<CtxTip>)>,
    /// The jsonl view of the context (last reply's prompt tokens, model window): the chip falls
    /// back to it when no live breakdown exists.
    ctx_jsonl: (Option<u64>, Option<u64>),
    /// Quota summary behind the usage chip; `None` hides the chip.
    usage: Option<Arc<Summary>>,
    /// Credentials omp cannot use and "nothing logged in" (key badge, "Log in" chip).
    login_hint: LoginHint,
    /// What `login_hint` was built from: summary address, catalog generation and readiness, the
    /// model selector.
    hint_key: (usize, u64, bool, Option<String>),

    pub tokens_in: String,
    pub tokens_out: String,
    pub tokens_tip: TokensTip,

    pub token_counts: [u64; 4],

    pub model_costs: Vec<deck_core::status::ModelCost>,
    pub show_tokens: bool,
    pub cost: String,
    pub cost_tip: CostTip,
    pub show_cost: bool,
    pub last_turn_failed: bool,
    pub has_reply: bool,
    /// The session's live todo / goal progress (`None` or empty: no segment).
    progress: Option<Progress>,
    /// Its chip label: checklist + `3/7`, or target + the goal's status.
    progress_label: Option<(crate::icons::Icon, String)>,
}

/// omp's configured default model and thinking level (`modelRoles.default`,
/// `defaultThinkingLevel`), shown for a fresh session that has no `model_change` entry yet.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Defaults {
    pub model: Option<String>,
    pub level: Option<String>,
}

/// The session's model and thinking level: omp's live in-memory state while live control is
/// connected (what the session runs *now*: a switch made mid-turn shows at once, and the reply
/// the previous model finishes afterwards does not undo it), else the session file's newest
/// record (omp also persists nothing before the first message, which live state covers).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ModelState<'a> {
    pub model: Option<&'a str>,
    pub thinking: Option<&'a str>,
    pub configured: Option<&'a str>,
}

pub fn model_state<'a>(stats: &'a SessionStats, live: Option<&'a LiveModel>) -> ModelState<'a> {
    match live {
        Some(l) => ModelState {
            model: Some(&l.selector),
            thinking: Some(&l.thinking),
            configured: l.thinking_configured.as_deref(),
        },
        None => ModelState {
            model: stats.model.as_deref(),
            thinking: stats.thinking.as_deref(),
            configured: stats.thinking_configured.as_deref(),
        },
    }
}

impl BarView {
    /// New defaults invalidate the built view (rebuilt by the next [`BarView::update`]).
    pub fn set_defaults(&mut self, defaults: &Defaults) {
        if self.defaults != *defaults {
            self.defaults = defaults.clone();
            self.built = false;
        }
    }

    /// A changed live model state invalidates the built view, like [`BarView::set_defaults`].
    pub fn set_live_model(&mut self, live: Option<&LiveModel>) {
        if self.live_model.as_ref() != live {
            self.live_model = live.cloned();
            self.built = false;
        }
    }

    /// A changed session account changes the usage chip's pills (and width): bumps `rev`.
    pub fn set_account(&mut self, account: Option<&LiveAccount>) {
        if self.account.as_ref() != account {
            self.account = account.cloned();
            self.rev += 1;
        }
    }

    /// The live todo / goal progress; a change changes the Progress chip: bumps `rev`.
    pub fn progress_label(&self) -> Option<&str> {
        self.progress_label.as_ref().map(|(_, s)| s.as_str())
    }
    pub fn login_problems(&self) -> &[LoginProblem] {
        &self.login_hint.problems
    }

    pub fn needs_login(&self) -> bool {
        self.login_hint.nothing_logged_in || !self.login_hint.problems.is_empty()
    }

    pub fn context_detail(&self) -> Option<&CtxTip> {
        self.ctx_detail.as_ref().map(|(_, tip)| tip.as_ref())
    }

    pub fn progress(&self) -> Option<&Progress> {
        self.progress.as_ref()
    }

    pub fn set_progress(&mut self, progress: Option<&Progress>) {
        let progress = progress.filter(|p| !p.is_empty());
        if self.progress.as_ref() != progress {
            self.progress = progress.cloned();
            self.progress_label = progress.and_then(crate::progress_view::compact);
            self.rev += 1;
        }
    }

    /// The usage chip's data; a new summary changes the chip's width, so it bumps `rev`.
    pub fn set_usage(&mut self, summary: Option<&Arc<Summary>>) {
        let same = match (&self.usage, summary) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if !same {
            self.usage = summary.cloned();
            self.rev += 1;
        }
    }

    /// Rebuilds the login hint when the usage summary, the catalog or the model changed (call
    /// after [`BarView::update`]); a changed hint changes the usage segment, so it bumps `rev`.
    pub fn set_login_hint(&mut self, catalog: &ModelsCache) {
        let summary = self.usage.as_ref().map_or(0, |u| Arc::as_ptr(u) as usize);
        let ready = catalog.state == LoadState::Ready;
        let key = &self.hint_key;
        if key.0 == summary
            && key.1 == catalog.generation
            && key.2 == ready
            && key.3 == self.model_selector
        {
            return;
        }
        self.hint_key = (
            summary,
            catalog.generation,
            ready,
            self.model_selector.clone(),
        );
        let issues = self
            .usage
            .as_deref()
            .map_or(&[][..], |u| u.issues.as_slice());
        let hint = login_hint(
            issues,
            ready.then(|| catalog.all()),
            self.model_selector.as_deref(),
        );
        if hint != self.login_hint {
            self.login_hint = hint;
            self.rev += 1;
        }
    }

    /// The live context breakdown behind the context tooltip (`None`: no live control, or an
    /// older extension that does not send one).
    pub fn set_context(&mut self, breakdown: Option<&ContextBreakdown>) {
        let Some(b) = breakdown else {
            if self.ctx_detail.take().is_some() {
                self.apply_ctx();
            }
            return;
        };
        let key = (b.computed_at_ms, b.used_tokens, b.context_window);
        if self.ctx_detail.as_ref().is_none_or(|(k, _)| *k != key) {
            self.ctx_detail = Some((key, Arc::new(CtxTip::build(b))));
            self.apply_ctx();
        }
    }

    /// Chip label/fraction/level: the live breakdown's numbers when present (so chip and tooltip
    /// agree), else the jsonl ones.
    fn apply_ctx(&mut self) {
        let (tokens, window) =
            chip_numbers(self.ctx_detail.as_ref().map(|(k, _)| *k), self.ctx_jsonl);
        self.ctx_label = context_label(tokens, window);
        let pct = context_percent(tokens, window);
        self.ctx_frac = pct.map(|p| (p / 100.0).clamp(0.0, 1.0) as f32);
        self.ctx_level = pct.zip(window).map(|(p, w)| context_level(p, w));
        self.ctx_tip = context_tooltip(tokens, window, pct);
        self.rev += 1;
    }

    /// Rebuild when the snapshot (by identity) or the catalog changed; true when it did.
    pub fn update(
        &mut self,
        snap: Option<&Arc<SessionStatus>>,
        fallback_cwd: &Path,
        catalog: &ModelsCache,
    ) -> bool {
        let same_snap = match (&self.snap, snap) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if self.built && same_snap && self.catalog_gen == catalog.generation {
            return false;
        }
        self.snap = snap.cloned();
        self.rev += 1;
        self.catalog_gen = catalog.generation;
        self.built = true;
        match snap {
            Some(s) => self.build(s, catalog),
            None => self.build(
                &SessionStatus {
                    cwd: fallback_cwd.to_path_buf(),
                    ..SessionStatus::default()
                },
                catalog,
            ),
        }
        true
    }

    fn build(&mut self, s: &SessionStatus, catalog: &ModelsCache) {
        let st = &s.stats;
        let state = model_state(st, self.live_model.as_ref());
        self.model_is_default = state.model.is_none() && self.defaults.model.is_some();
        let selector = if self.model_is_default {
            self.defaults.model.clone()
        } else {
            state.model.map(str::to_owned)
        };
        let info: Option<&ModelInfo> = selector.as_deref().and_then(|m| catalog.get(m));
        self.model_selector = selector.clone();
        self.model_name = match (info, selector.as_deref()) {
            (Some(i), _) => i.name.clone(),
            (None, Some(sel)) => sel.rsplit('/').next().unwrap_or(sel).to_owned(),
            (None, None) => String::new(),
        };
        if self.model_is_default {
            // A model without thinking levels ignores the default level.
            let level = self
                .defaults
                .level
                .clone()
                .filter(|_| info.is_none_or(|i| !i.thinking.is_empty()));
            self.level = level.clone();
            self.configured = level;
        } else {
            self.level = state.thinking.map(str::to_owned);
            self.configured = state.configured.map(str::to_owned);
        }
        self.model_tip = model_tip(
            selector.as_deref(),
            info,
            self.level.as_deref(),
            self.configured.as_deref(),
            self.model_is_default,
        );

        self.path_full = s.cwd.to_string_lossy().into_owned();
        self.path_text = abbreviate_home(&s.cwd);

        self.git = s.git.as_ref().map(git_view);
        self.git_follow = s.git_follow.clone();

        let window = info.and_then(|i| i.context_window);
        self.ctx_jsonl = (st.context_tokens, window);
        self.apply_ctx();

        self.tokens_in = fmt_tokens(st.input_tokens);
        self.tokens_out = fmt_tokens(st.output_tokens);
        self.show_tokens = st.input_tokens + st.output_tokens + st.cache_read + st.cache_write > 0;
        self.tokens_tip = TokensTip {
            input: group_digits(st.input_tokens),
            output: group_digits(st.output_tokens),
            cache_read: group_digits(st.cache_read),
            cache_write: group_digits(st.cache_write),
        };
        self.cost = fmt_cost(st.cost);
        self.show_cost = st.cost > 0.0;
        self.last_turn_failed = st.last_turn_failed;
        self.has_reply = st.last_assistant_text.is_some();
        self.cost_tip = CostTip::build(st.cost, &st.cost_detail);

        {
            self.token_counts = [
                st.input_tokens,
                st.output_tokens,
                st.cache_read,
                st.cache_write,
            ];
            self.model_costs.clone_from(&st.model_costs);
        }
    }

    /// Selector + level the dropdown highlights.
    pub fn current_level(&self) -> Option<&str> {
        self.configured.as_deref().or(self.level.as_deref())
    }

    /// The levels the current model offers. "off" is left out where omp says it cannot stop
    /// thinking; the catalog does not carry that.
    pub fn level_options(&self, catalog: &ModelsCache) -> Vec<String> {
        let mut levels = level_options(self.model_selector.as_deref().and_then(|s| catalog.get(s)));
        if self.live_model.as_ref().is_some_and(|m| m.always_thinks) {
            levels.retain(|l| l != "off");
        }
        levels
    }
}

fn git_view(g: &GitInfo) -> GitView {
    let sync = match (g.ahead, g.behind) {
        (0, 0) => String::new(),
        (a, 0) => format!("↑{a}"),
        (0, b) => format!("↓{b}"),
        (a, b) => format!("↑{a} ↓{b}"),
    };
    let count = |prefix: char, n: u32| {
        if n > 0 {
            format!("{prefix}{n}")
        } else {
            String::new()
        }
    };
    GitView {
        branch: g.branch.clone(),
        dirty: g.staged + g.unstaged + g.untracked > 0,
        sync,
        unstaged: count('*', g.unstaged),
        staged: count('+', g.staged),
        untracked: count('?', g.untracked),
        counts: GitCounts {
            ahead: g.ahead,
            behind: g.behind,
            staged: g.staged,
            unstaged: g.unstaged,
            untracked: g.untracked,
        },
        pr: g
            .pr
            .as_ref()
            .map(|p| (format!("#{}", p.number), p.url.clone())),
        worktree_of: g.worktree_of.clone(),
    }
}

/// `1234567` → `1,234,567`.
pub fn group_digits(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn model_tip(
    selector: Option<&str>,
    info: Option<&ModelInfo>,
    level: Option<&str>,
    configured: Option<&str>,
    is_default: bool,
) -> ModelTip {
    let thinking = match (configured, level) {
        (Some("auto"), Some(l)) => Some(format!("auto · {l}")),
        (Some("auto"), None) => Some("auto".to_owned()),
        (_, Some(l)) => Some(l.to_owned()),
        _ => None,
    };
    ModelTip {
        is_default,
        title: info
            .map(|i| i.name.clone())
            .or_else(|| selector.map(str::to_owned)),
        selector: selector.map(str::to_owned),
        thinking,
        window: info.and_then(|i| i.context_window).map(fmt_tokens),
    }
}

/// What the chip shows: the live breakdown's `(computed_at, used_tokens, context_window)` when
/// it has a window, else the jsonl numbers.
fn chip_numbers(
    live: Option<(i64, u64, u64)>,
    jsonl: (Option<u64>, Option<u64>),
) -> (Option<u64>, Option<u64>) {
    match live {
        Some((_, used, window)) if window > 0 => (Some(used), Some(window)),
        _ => jsonl,
    }
}

fn context_tooltip(tokens: Option<u64>, window: Option<u64>, pct: Option<f64>) -> String {
    match (tokens, window, pct) {
        (Some(t), Some(w), Some(p)) => format!(
            "Context window: {} of {} tokens ({p:.1}%)\nPrompt tokens of the last reply; omp also counts text added since",
            group_digits(t),
            group_digits(w)
        ),
        (Some(t), None, _) => format!(
            "Context: {} tokens\nThe model's window size is unknown",
            group_digits(t)
        ),
        (None, Some(w), _) => format!("Context window: {} tokens\nNo reply yet", group_digits(w)),
        _ => "Context usage appears after the first reply".to_owned(),
    }
}

/// The status bar's login hint: what keeps omp from a provider, each with the provider the login
/// wizard is preselected to.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LoginHint {
    pub problems: Vec<LoginProblem>,
    /// The catalog is loaded and empty: no provider is logged in.
    pub nothing_logged_in: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoginProblem {
    /// The login or store id the wizard is preselected to.
    pub provider: String,
    pub title: String,
    pub detail: String,
}

/// The login hint from omp's disabled credentials and, with the catalog loaded (`models`), the
/// selected model's provider when the catalog has no model of it.
pub fn login_hint(
    issues: &[CredentialIssue],
    models: Option<&[ModelInfo]>,
    selector: Option<&str>,
) -> LoginHint {
    let mut problems: Vec<LoginProblem> = issues
        .iter()
        .filter(|i| i.disabled)
        .map(|i| LoginProblem {
            provider: i.provider.clone(),
            title: format!("{} · {}", i.name, i.who),
            detail: i.reason.clone(),
        })
        .collect();
    let nothing_logged_in = models.is_some_and(<[ModelInfo]>::is_empty);
    if let Some(models) = models.filter(|m| !m.is_empty())
        && let Some((provider, _)) = selector.and_then(|s| s.split_once('/'))
        && !models.iter().any(|m| m.provider == provider)
        && !problems.iter().any(|p| p.provider == provider)
    {
        problems.push(LoginProblem {
            provider: provider.to_owned(),
            title: deck_core::usage::provider_display_name(provider),
            detail: "This tab's model is unavailable: omp has no login for its provider".to_owned(),
        });
    }
    LoginHint {
        problems,
        nothing_logged_in,
    }
}

// ------------------------------------------------------------------ actions out

/// The selected model's provider card and which of its pages is the tab's
/// ([`CardView::serving`]: the account omp selected for the session, never the Usage view's pick).
pub(crate) fn usage_chip_card(v: &BarView) -> Option<(&CardView, Serving<'_>)> {
    let (provider, _) = v.model_selector.as_deref()?.split_once('/')?;
    let card = v.usage.as_deref()?.card_of(provider)?;
    Some((card, card.serving(v.account.as_ref())))
}

// ------------------------------------------------------------------ tests

#[cfg(test)]
mod tests {
    use super::*;
    use deck_core::status::PrInfo;
    use std::path::PathBuf;

    #[test]
    fn login_actions_distinguish_disabled_accounts_from_missing_model_providers() {
        let issue = CredentialIssue {
            provider: "anthropic".into(),
            name: "Anthropic".into(),
            who: "account A".into(),
            reason: "Expired".into(),
            disabled: true,
            kind: Some("oauth".into()),
            ids: Vec::new(),
        };
        let models = [ModelInfo {
            provider: "other".into(),
            ..Default::default()
        }];
        let hint = login_hint(
            std::slice::from_ref(&issue),
            Some(&models),
            Some("openai/model"),
        );
        assert_eq!(hint.problems[0].detail, "Expired");
        assert_eq!(hint.problems[0].provider, "anthropic");
        assert_eq!(hint.problems[1].provider, "openai");
        let same = login_hint(&[issue], Some(&models), Some("anthropic/model"));
        assert_eq!(same.problems, &hint.problems[..1]);
        assert!(login_hint(&[], Some(&[]), None).nothing_logged_in);
    }

    fn catalog() -> ModelsCache {
        let mut c = ModelsCache::default();
        c.finish(Ok(vec![ModelInfo {
            selector: "anthropic/claude-opus-5-5".to_owned(),
            provider: "anthropic".to_owned(),
            id: "claude-opus-5-5".to_owned(),
            name: "Claude Opus 5.5".to_owned(),
            context_window: Some(1_000_000),
            thinking: vec!["low".into(), "high".into()],
            cost_input: Some(5.0),
            cost_output: Some(25.0),
            ..Default::default()
        }]));
        c
    }

    fn status() -> SessionStatus {
        SessionStatus {
            cwd: "/tmp/proj".into(),
            stats: SessionStats {
                model: Some("anthropic/claude-opus-5-5".into()),
                thinking: Some("high".into()),
                thinking_configured: Some("auto".into()),
                input_tokens: 50_000,
                output_tokens: 200,
                cache_read: 1_000,
                cache_write: 12_952,
                cost: 7.0,
                context_tokens: Some(173_000),
                ..SessionStats::default()
            },
            git: Some(GitInfo {
                branch: "feat/x".into(),
                ahead: 2,
                behind: 0,
                staged: 1,
                unstaged: 3,
                untracked: 2,
                pr: Some(PrInfo {
                    number: 12,
                    url: "https://example.com/pr/12".into(),
                }),
                worktree_of: None,
            }),
            ..SessionStatus::default()
        }
    }

    #[test]
    fn view_formats_every_segment() {
        let mut v = BarView::default();
        let snap = Arc::new(status());
        assert!(v.update(Some(&snap), Path::new("/x"), &catalog()));
        assert_eq!(v.model_name, "Claude Opus 5.5");
        assert_eq!(v.current_level(), Some("auto"));
        assert_eq!(v.ctx_label, "17.3%/1M");
        assert_eq!(v.ctx_level, Some(ContextLevel::Warn));
        assert_eq!(v.tokens_in, "50K");
        assert_eq!(v.tokens_out, "200");
        assert_eq!(v.cost, "$7.00");
        assert!(v.show_cost && v.show_tokens);
        let g = v.git.as_ref().expect("git");
        assert_eq!(g.sync, "↑2");
        assert_eq!(
            (g.unstaged.as_str(), g.staged.as_str(), g.untracked.as_str()),
            ("*3", "+1", "?2")
        );
        assert_eq!(
            g.pr,
            Some(("#12".to_owned(), "https://example.com/pr/12".to_owned()))
        );
        assert!(g.dirty);
        assert!(v.path_full.ends_with("proj"));
    }

    #[test]
    fn worktree_chip_names_the_primary_and_reads_clean() {
        let g = GitInfo {
            branch: "wt/x".into(),
            worktree_of: Some(PathBuf::from("/work/repo")),
            ..GitInfo::default()
        };
        let v = git_view(&g);
        assert_eq!(v.worktree_of.as_deref(), Some(Path::new("/work/repo")));
        assert!(!v.dirty);
        assert_eq!(v.counts, GitCounts::default());
        assert_eq!(git_view(&GitInfo::default()).worktree_of, None);
    }

    #[test]
    fn chip_follows_the_live_breakdown_and_falls_back_to_jsonl() {
        use deck_core::ctl::ContextBreakdown;
        let live = ContextBreakdown {
            model: None,
            context_window: 50_000,
            used_tokens: 1_900,
            anchored: false,
            categories: Vec::new(),
            auto_compact_buffer: 0,
            free_tokens: 0,
            threshold_tokens: None,
            snapcompact_saved: None,
            tools: Vec::new(),
            skills: 0,
            computed_at_ms: 1,
        };
        let mut v = BarView::default();
        let snap = Arc::new(status());
        v.update(Some(&snap), Path::new("/x"), &catalog());
        assert_eq!(v.ctx_label, "17.3%/1M");
        v.set_context(Some(&live));
        assert_eq!(v.ctx_label, "3.8%/50K");
        assert_eq!(v.ctx_level, Some(ContextLevel::Normal));
        // A rebuild keeps following the live numbers.
        let newer = Arc::new(status());
        v.update(Some(&newer), Path::new("/x"), &catalog());
        assert_eq!(v.ctx_label, "3.8%/50K");
        v.set_context(None);
        assert_eq!(v.ctx_label, "17.3%/1M");
    }

    #[test]
    fn view_rebuilds_only_on_new_snapshot_or_catalog() {
        let mut v = BarView::default();
        let snap = Arc::new(status());
        let cat = catalog();
        assert!(v.update(Some(&snap), Path::new("/x"), &cat));
        assert!(!v.update(Some(&snap), Path::new("/x"), &cat));
        let newer = Arc::new(status());
        assert!(v.update(Some(&newer), Path::new("/x"), &cat));
        let mut cat2 = catalog();
        cat2.finish(Ok(Vec::new()));
        assert!(v.update(Some(&newer), Path::new("/x"), &cat2));
        assert_eq!(v.model_name, "claude-opus-5-5");
        assert_eq!(v.ctx_label, "173K/?");
    }

    #[test]
    fn fresh_session_shows_omp_defaults_until_a_model_is_recorded() {
        let defaults = Defaults {
            model: Some("anthropic/claude-opus-5-5".into()),
            level: Some("high".into()),
        };
        let mut v = BarView::default();
        v.set_defaults(&defaults);
        assert!(v.update(None, Path::new("/work/dir"), &catalog()));
        assert!(v.model_is_default);
        assert_eq!(v.model_name, "Claude Opus 5.5");
        assert_eq!(v.current_level(), Some("high"));
        assert!(v.model_tip.is_default);
        assert_eq!(v.model_tip.title.as_deref(), Some("Claude Opus 5.5"));
        assert_eq!(v.model_tip.thinking.as_deref(), Some("high"));
        // The session's own model replaces the default.
        let snap = Arc::new(status());
        assert!(v.update(Some(&snap), Path::new("/x"), &catalog()));
        assert!(!v.model_is_default);
        assert_eq!(v.current_level(), Some("auto"));
        // Defaults loaded late rebuild an already built view.
        let mut late = BarView::default();
        assert!(late.update(None, Path::new("/w"), &catalog()));
        assert!(late.model_name.is_empty());
        late.set_defaults(&defaults);
        assert!(late.update(None, Path::new("/w"), &catalog()));
        assert_eq!(late.model_name, "Claude Opus 5.5");
    }

    #[test]
    fn unpersisted_session_shows_omp_live_model_over_defaults_until_the_file_records_one() {
        let defaults = Defaults {
            model: Some("openai/gpt-x".into()),
            level: Some("medium".into()),
        };
        // Picked before the first message: omp has not written the session file yet.
        let live = LiveModel {
            selector: "anthropic/claude-opus-5-5".into(),
            thinking: "low".into(),
            thinking_configured: Some("low".into()),
            always_thinks: true,
        };
        let fresh = Arc::new(SessionStatus {
            fresh: true,
            ..SessionStatus::default()
        });
        let mut v = BarView::default();
        v.set_defaults(&defaults);
        v.update(Some(&fresh), Path::new("/w"), &catalog());
        assert_eq!(v.model_name, "gpt-x");
        v.set_live_model(Some(&live));
        assert!(v.update(Some(&fresh), Path::new("/w"), &catalog()));
        assert!(!v.model_is_default);
        assert_eq!(
            v.model_selector.as_deref(),
            Some("anthropic/claude-opus-5-5")
        );
        assert_eq!(v.model_name, "Claude Opus 5.5");
        assert_eq!(v.level.as_deref(), Some("low"));
        assert_eq!(v.current_level(), Some("low"));
        // omp cannot turn this one's thinking off, whatever the catalog lists.
        assert_eq!(v.level_options(&catalog()), ["auto", "low", "high"]);
        assert_eq!(v.ctx_label, "?%/1M", "the live model's window");
        // A thinking change is a new state: rebuilt.
        let high = LiveModel {
            thinking: "high".into(),
            thinking_configured: Some("high".into()),
            ..live.clone()
        };
        v.set_live_model(Some(&high));
        assert!(v.update(Some(&fresh), Path::new("/w"), &catalog()));
        assert_eq!(v.current_level(), Some("high"));
        // The file recording a model (first message on) does not displace omp's live state: a
        // reply written by the model before a mid-turn switch must not show as the model now.
        let mut file_model = status();
        file_model.stats.model = Some("openai/gpt-x".into());
        assert!(v.update(
            Some(&Arc::new(file_model.clone())),
            Path::new("/w"),
            &catalog()
        ));
        assert_eq!(v.model_name, "Claude Opus 5.5");
        assert_eq!(v.current_level(), Some("high"));
        // Without live control the file is all there is.
        v.set_live_model(None);
        assert!(v.update(Some(&Arc::new(file_model)), Path::new("/w"), &catalog()));
        assert_eq!(v.model_name, "gpt-x");
    }

    #[test]
    fn model_state_follows_live_control_and_falls_back_to_the_file() {
        let live = LiveModel {
            selector: "p/live".into(),
            thinking: "off".into(),
            thinking_configured: Some("off".into()),
            always_thinks: false,
        };
        let live_state = ModelState {
            model: Some("p/live"),
            thinking: Some("off"),
            configured: Some("off"),
        };
        // A fresh file may carry a thinking_level_change without any model: live wins whole.
        let fresh = SessionStats {
            thinking: Some("max".into()),
            ..SessionStats::default()
        };
        assert_eq!(model_state(&fresh, Some(&live)), live_state);
        assert_eq!(model_state(&fresh, None).model, None);
        // The file's last record can name the model that wrote a reply after the user switched
        // away mid-turn (omp's `model_change` precedes that reply): the live model is the
        // selected one.
        let stale = status().stats;
        assert_eq!(
            stale.model.as_deref(),
            Some("anthropic/claude-opus-5-5"),
            "the fixture's file model"
        );
        assert_eq!(model_state(&stale, Some(&live)), live_state);
        assert_eq!(
            model_state(&stale, None),
            ModelState {
                model: Some("anthropic/claude-opus-5-5"),
                thinking: Some("high"),
                configured: Some("auto"),
            }
        );
    }

    #[test]
    fn fresh_session_hides_tokens_and_cost() {
        let mut v = BarView::default();
        assert!(v.update(None, Path::new("/work/dir"), &catalog()));
        assert!(!v.show_tokens && !v.show_cost);
        assert!(v.git.is_none());
        assert_eq!(v.path_full, "/work/dir");
        assert_eq!(v.ctx_label, "?");
    }

    #[test]
    fn digits_are_grouped() {
        assert_eq!(group_digits(0), "0");
        assert_eq!(group_digits(999), "999");
        assert_eq!(group_digits(1_000), "1,000");
        assert_eq!(group_digits(1_234_567), "1,234,567");
    }
}
