//! Slice-4 projections (`docs/notes/mobile-pwa.md`): gateway values in device terms. No path
//! crosses: folders appear only as `~` displays ([`Canon::display`]) or opaque ids, and free
//! text that may quote paths (errors) is scrubbed ([`Canon::scrub`]).

use std::collections::HashMap;
use std::path::Path;

use deck_core::agents::{AgentRow, AgentSummary};
use deck_core::backup::server::Protocol;
use deck_core::backup::{BackupFile, Destination, ProjectBackup, ProjectRestorePlan};
use deck_core::ctl::{
    ContextBreakdown, LiveAgent, LiveSnapshot, LiveStatus, PendingUi, PendingUiKind,
};
use deck_core::inventory::{InventoryEntry, SessionStats};
use deck_core::omp::SettingsCatalog;
use deck_core::usage::forecast::{Forecast, Pace};
use deck_core::usage::{LimitStatus, UsageLimit, UsageSnapshot, parse_iso_ms};
use deck_remote::api::{self, ReplyResult, Resp};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::{Canon, cut, unix_ms};
use crate::gateway::protocol;

/// Each list of a restore plan is cut to this many entries (then `truncated`).
const PLAN_LIST: usize = 500;
/// Per-tool context entries listed at most.
const CONTEXT_TOOLS: usize = 200;

/// The first 8 bytes of `digest` as 16 hex digits.
pub(super) fn hex16(digest: &[u8]) -> String {
    let mut s = String::with_capacity(16);
    for b in digest.iter().take(8) {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

/// A running mux session's id: `r-` + 16 hex of SHA-256 over its name and the gateway epoch
/// (stable while this gateway runs, meaningless to the next one).
pub(super) fn running_id(name: &str, epoch: &str) -> String {
    let mut h = Sha256::new();
    h.update(name.as_bytes());
    h.update([0]);
    h.update(epoch.as_bytes());
    format!("r-{}", hex16(&h.finalize()))
}

/// Milliseconds as the wire's unsigned form (`None` before the epoch).
fn ms(v: i64) -> Option<u64> {
    u64::try_from(v).ok()
}

fn finite(v: f64) -> Option<f64> {
    Some(v).filter(|c| c.is_finite())
}

fn finite_opt(v: Option<f64>) -> Option<f64> {
    v.filter(|c| c.is_finite())
}

/// The reply holding as many of `items` as fit one record (`truncated` when some were left
/// out).
pub(super) fn fit_reply<T: Clone>(items: &[T], make: impl Fn(Vec<T>, bool) -> Resp) -> ReplyResult {
    let reply = |n: usize| ReplyResult::Ok(make(items[..n].to_vec(), n < items.len()));
    // The largest id a reply can carry: whatever fits with it fits with any.
    let size = |n: usize| {
        serde_json::to_vec(&api::Reply {
            id: u64::MAX,
            result: reply(n),
        })
        .map_or(usize::MAX, |b| b.len())
    };
    if size(items.len()) <= api::MAX_REPLY {
        return reply(items.len());
    }
    let (mut lo, mut hi) = (0, items.len());
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        if size(mid) <= api::MAX_REPLY {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    reply(lo)
}

pub(super) fn image(i: &deck_core::agents::ImageRef) -> api::ImageRef {
    api::ImageRef {
        blob: i.blob.clone(),
        mime: i.mime.clone(),
        bytes: i.bytes,
    }
}

/// `v` when it serializes to at most `max` bytes.
pub(super) fn bounded(v: Option<&Value>, max: usize) -> Option<Value> {
    v.filter(|v| serde_json::to_vec(v).is_ok_and(|b| b.len() <= max))
        .cloned()
}

/// A blob id: 16 lowercase hex digits.
pub(super) fn valid_blob(blob: &str) -> bool {
    blob.len() == 16
        && blob
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Whether a blob may be served as `mime`: a raster image type (an SVG or HTML "image" is
/// active content the phone must never open) whose bytes carry that type's signature — a
/// declared type is never trusted alone.
pub(super) fn raster_image(mime: &str, bytes: &[u8]) -> bool {
    match mime {
        "image/png" => bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        "image/jpeg" => bytes.starts_with(&[0xff, 0xd8, 0xff]),
        "image/gif" => bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a"),
        "image/webp" => bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP"),
        _ => false,
    }
}

/// The file name a downloaded image gets.
pub(super) fn blob_name(blob: &str, mime: &str) -> String {
    let ext = match mime {
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        _ => "bin",
    };
    format!("{blob}.{ext}")
}

// ---- pending UI ---------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum FormSupport {
    None,
    /// [`api::FEATURE_FORM`]: regular forms only.
    Fields,
    /// [`api::FEATURE_FORM_CARDS`]: also yes/no cards and declinable forms.
    Cards,
}

/// At most [`api::MAX_PENDING_UI`] requests this device can render and answer.
pub(super) fn pending_ui(
    pending: &[PendingUi],
    form: FormSupport,
    rich: bool,
) -> Vec<api::UiRequestView> {
    use deck_core::ctl::UiExtension;
    pending
        .iter()
        .filter(|u| {
            rich || !matches!(
                u.extension,
                Some(UiExtension::Search { .. } | UiExtension::Plan { .. })
            )
        })
        .filter(|u| {
            u.kind != PendingUiKind::Form
                || match form {
                    FormSupport::None => false,
                    FormSupport::Fields => {
                        !u.declinable && u.form.as_ref().is_none_or(|f| f.cards.is_empty())
                    }
                    FormSupport::Cards => true,
                }
        })
        .take(api::MAX_PENDING_UI)
        .map(|u| {
            let mut view = ui_request(u);
            if !rich {
                view.extension = None;
            }
            view
        })
        .collect()
}

fn ui_request(u: &PendingUi) -> api::UiRequestView {
    use deck_core::ctl::UiExtension;
    let t = |s: &str| cut(s, api::MAX_UI_TEXT);
    let options = |list: &[deck_core::ctl::UiOption]| -> Vec<api::UiOption> {
        list.iter()
            .take(api::MAX_UI_OPTIONS)
            .map(|o| api::UiOption {
                label: t(&o.label),
                description: o.description.as_deref().map(t),
            })
            .collect()
    };
    api::UiRequestView {
        request: format!("u-{}", u.id),
        kind: match u.kind {
            PendingUiKind::Select => api::UiKind::Select,
            PendingUiKind::Confirm => api::UiKind::Confirm,
            PendingUiKind::Input => api::UiKind::Input,
            PendingUiKind::Editor => api::UiKind::Editor,
            PendingUiKind::Ask => api::UiKind::Ask,
            PendingUiKind::Approve => api::UiKind::Approve,
            PendingUiKind::Form => api::UiKind::Form,
        },
        title: t(&u.title),
        message: u.message.as_deref().map(|s| {
            if matches!(u.extension, Some(UiExtension::Plan { .. })) {
                cut(s, api::MAX_MOVED_TEXT)
            } else {
                t(s)
            }
        }),
        timeout_ms: u.timeout_ms,
        options: options(&u.options),
        multi: u.multi,
        initial: u.initial,
        prefill: u.prefill.as_deref().map(t),
        questions: u
            .questions
            .iter()
            .take(api::MAX_UI_OPTIONS)
            .map(|q| api::UiQuestion {
                id: q.id.clone(),
                question: t(&q.question),
                header: q.header.as_deref().map(t),
                options: options(&q.options),
                multi: q.multi,
                recommended: q.recommended,
            })
            .collect(),
        approve: u.approve.as_ref().map(|a| api::ApproveView {
            full: t(&a.full),
            compact: t(&a.compact),
            session_label: a.session.as_deref().map(t),
            grants: a
                .grants
                .iter()
                .take(api::MAX_UI_OPTIONS)
                .map(|g| api::ApproveGrant {
                    scope: g.scope.clone(),
                    label: t(&g.label),
                    always_label: t(&g.always_label),
                })
                .collect(),
        }),
        form: u.form.as_ref().map(ui_form),
        declinable: u.declinable,
        extension: u.extension.as_ref().map(|ext| match ext {
            UiExtension::RichForm => api::UiExtension::RichForm,
            UiExtension::Search {
                query,
                revision,
                more,
                error,
                placeholder,
                loading,
            } => api::UiExtension::Search {
                query: t(query),
                revision: *revision,
                more: *more,
                error: error.as_deref().map(t),
                placeholder: t(placeholder),
                loading: *loading,
            },
            UiExtension::Plan { revision, refine } => api::UiExtension::Plan {
                revision: *revision,
                refine: *refine,
            },
        }),
    }
}

/// A span list of a form, capped ([`api::MAX_FORM_SPANS`], [`api::MAX_UI_TEXT`]); an unknown
/// style is plain.
fn spans(list: &[deck_core::ctl::UiSpan]) -> Vec<api::UiSpan> {
    list.iter()
        .take(api::MAX_FORM_SPANS)
        .map(|s| api::UiSpan {
            text: cut(&s.text, api::MAX_UI_TEXT),
            style: match s.style.as_deref() {
                Some("code") => Some(api::SpanStyle::Code),
                Some("strong") => Some(api::SpanStyle::Strong),
                Some("em") => Some(api::SpanStyle::Em),
                _ => None,
            },
        })
        .collect()
}

/// A number bound as decimal text (shortest round-trip form); `None` when not finite.
fn number(v: Option<f64>) -> Option<String> {
    finite_opt(v).map(|n| n.to_string())
}

/// omp's parsed form in device terms, capped by the `MAX_FORM_*` bounds; blocks of a kind this
/// build does not know and field blocks past the listed fields are dropped.
fn ui_form(f: &deck_core::ctl::UiForm) -> api::UiFormView {
    use deck_core::ctl::{UiFormBlock as B, UiFormField as F};
    let t = |s: &str| cut(s, api::MAX_UI_TEXT);
    let fields: Vec<api::UiFormFieldView> = f
        .fields
        .iter()
        .take(api::MAX_FORM_FIELDS)
        .map(|field| match field {
            F::Choice {
                name,
                question,
                label,
                multi,
                select,
                other,
                required,
                options,
            } => api::UiFormFieldView::Choice {
                name: t(name),
                question: t(question),
                label: spans(label),
                multi: *multi,
                select: *select,
                other: *other,
                required: *required,
                options: options
                    .iter()
                    .take(api::MAX_UI_OPTIONS)
                    .map(|o| api::UiFormOption {
                        label: spans(&o.label),
                        checked: o.checked,
                        disabled: o.disabled,
                    })
                    .collect(),
            },
            F::Text {
                name,
                question,
                label,
                input_type,
                multiline,
                value,
                placeholder,
                required,
                min,
                max,
                pattern,
                min_length,
                max_length,
                rows,
            } => api::UiFormFieldView::Text {
                name: t(name),
                question: t(question),
                label: spans(label),
                input_type: t(input_type),
                multiline: *multiline,
                value: t(value),
                placeholder: t(placeholder),
                required: *required,
                min: number(*min),
                max: number(*max),
                pattern: pattern.as_deref().map(t),
                min_length: *min_length,
                max_length: *max_length,
                rows: *rows,
            },
        })
        .collect();
    let listed = fields.len();
    let block = |b: &B, listed: usize| -> Option<api::UiFormBlock> {
        Some(match b {
            B::Text { spans: s, heading } => api::UiFormBlock::Text {
                spans: spans(s),
                heading: *heading,
            },
            B::List { items, ordered } => api::UiFormBlock::List {
                items: items
                    .iter()
                    .take(api::MAX_FORM_ITEMS)
                    .map(|i| spans(i))
                    .collect(),
                ordered: *ordered,
            },
            B::Pre { text } => api::UiFormBlock::Pre { text: t(text) },
            B::Table { rows, header_rows } => api::UiFormBlock::Table {
                rows: rows
                    .iter()
                    .take(api::MAX_FORM_ITEMS)
                    .map(|r| {
                        r.iter()
                            .take(api::MAX_FORM_COLUMNS)
                            .map(|c| spans(c))
                            .collect()
                    })
                    .collect(),
                header_rows: *header_rows,
            },
            B::Image { alt } => api::UiFormBlock::Image { alt: t(alt) },
            B::Field { field } if usize::try_from(*field).is_ok_and(|i| i < listed) => {
                api::UiFormBlock::Field { index: *field }
            }
            B::Field { .. } | B::Other => return None,
        })
    };
    api::UiFormView {
        sections: f
            .sections
            .iter()
            .take(api::MAX_FORM_SECTIONS)
            .map(|s| api::UiFormSectionView {
                title: spans(&s.title),
                blocks: s
                    .blocks
                    .iter()
                    .filter_map(|b| block(b, listed))
                    .take(api::MAX_FORM_BLOCKS)
                    .collect(),
            })
            .collect(),
        fields,
        cards: f
            .cards
            .iter()
            .take(api::MAX_FORM_CARDS)
            .map(|c| api::UiFormCardView {
                name: t(&c.name),
                question: t(&c.question),
                blocks: c
                    .blocks
                    .iter()
                    .filter_map(|b| block(b, 0))
                    .take(api::MAX_FORM_BLOCKS)
                    .collect(),
                yes: t(&c.yes),
                no: t(&c.no),
            })
            .collect(),
    }
}

/// The ctl id of a [`api::UiRequestView::request`] (`u-<decimal>`).
pub(super) fn ui_request_id(request: &str) -> Option<u64> {
    let digits = request.strip_prefix("u-")?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

pub(super) fn ui_answer(
    a: api::UiAnswer,
    images: Vec<crate::ui_answer::FormImages>,
) -> crate::ui_answer::UiAnswer {
    use crate::ui_answer::{ApproveDecision as D, AskAnswer, FormAnswer, FormNote, UiAnswer as U};
    let form_fields = |fields: Vec<api::UiFormAnswer>| {
        fields
            .into_iter()
            .map(|f| match f {
                api::UiFormAnswer::Choice { checked, other } => {
                    FormAnswer::Choice { checked, other }
                }
                api::UiFormAnswer::Text { text } => FormAnswer::Text { text },
            })
            .collect()
    };
    match a {
        api::UiAnswer::Choice { index } => U::Choice { index },
        api::UiAnswer::Choices { indices } => U::Choices { indices },
        api::UiAnswer::Text { text } => U::Text { text },
        api::UiAnswer::Confirm { yes } => U::Confirm { yes },
        api::UiAnswer::Ask { answers } => U::Ask {
            answers: answers
                .into_iter()
                .map(|a| AskAnswer {
                    id: a.id,
                    selected: a.selected,
                    custom: a.custom,
                })
                .collect(),
        },
        api::UiAnswer::Approve { decision } => U::Approve {
            decision: match decision {
                api::ApproveDecision::Once {} => D::Once,
                api::ApproveDecision::Session {} => D::Session,
                api::ApproveDecision::Deny {} => D::Deny,
                api::ApproveDecision::Grant { index, always } => D::Grant { index, always },
            },
        },
        api::UiAnswer::Form { fields, cards } => U::Form {
            fields: form_fields(fields),
            cards,
        },
        api::UiAnswer::RichForm {
            fields,
            cards,
            notes,
            ..
        } => U::RichForm {
            fields: form_fields(fields),
            cards,
            notes: notes
                .into_iter()
                .map(|n| FormNote {
                    field: n.field,
                    option: n.option,
                    text: n.text,
                })
                .collect(),
            images,
        },
        api::UiAnswer::Search { query, more } => U::Search { query, more },
        api::UiAnswer::SearchChoice { revision, index } => U::SearchChoice { revision, index },
        api::UiAnswer::Plan {
            revision,
            index,
            feedback,
        } => U::Plan {
            revision,
            index,
            feedback,
        },
        api::UiAnswer::Decline {} => U::Decline,
        api::UiAnswer::Cancel {} => U::Cancel,
    }
}

// ---- context, usage, agents ---------------------------------------------------------------------

pub(super) fn context(c: &ContextBreakdown) -> api::ContextView {
    let mut tools: Vec<api::ToolTokens> = c
        .tools
        .iter()
        .map(|(name, tokens)| api::ToolTokens {
            name: name.clone(),
            tokens: *tokens,
        })
        .collect();
    tools.sort_by_key(|t| std::cmp::Reverse(t.tokens));
    tools.truncate(CONTEXT_TOOLS);
    api::ContextView {
        model: c.model.clone(),
        context_window: c.context_window,
        used_tokens: c.used_tokens,
        anchored: c.anchored,
        categories: c
            .categories
            .iter()
            .map(|k| api::ContextCategory {
                id: k.id.clone(),
                label: k.label.clone(),
                tokens: k.tokens,
            })
            .collect(),
        auto_compact_buffer: c.auto_compact_buffer,
        free_tokens: c.free_tokens,
        threshold_tokens: c.threshold_tokens,
        snapcompact_saved: c.snapcompact_saved,
        tools,
        skills: c.skills,
        computed_unix_ms: ms(c.computed_at_ms).unwrap_or(0),
    }
}

fn limit_status(s: LimitStatus) -> &'static str {
    match s {
        LimitStatus::Ok => "ok",
        LimitStatus::Warning => "warning",
        LimitStatus::Exhausted => "exhausted",
        LimitStatus::Unknown => "unknown",
    }
}

fn pace(l: &UsageLimit, measured_at_ms: i64) -> Option<api::UsagePaceView> {
    let f = Forecast::of(l, measured_at_ms)?;
    Some(api::UsagePaceView {
        stage: match f.pace {
            Pace::Early => api::UsageStage::Early,
            Pace::Under => api::UsageStage::Under,
            Pace::On => api::UsageStage::On,
            Pace::Ahead => api::UsageStage::Ahead,
        },
        runs_out_unix_ms: f.runs_out_at_ms.and_then(ms),
        left_at_reset: finite_opt(f.left_at_reset),
        current_until_unix_ms: ms(f.current_until_ms)?,
    })
}

pub(super) fn usage(s: &UsageSnapshot) -> api::UsageView {
    let reports: Vec<api::UsageReportView> = s
        .reports
        .iter()
        .map(|r| api::UsageReportView {
            provider: r.provider.clone(),
            account: r
                .metadata
                .email
                .clone()
                .or_else(|| r.metadata.account_id.clone()),
            plan: r
                .metadata
                .plan_type
                .clone()
                .or_else(|| r.metadata.tier.clone()),
            fetched_unix_ms: ms(r.fetched_at_ms),
            limits: r
                .limits
                .iter()
                .map(|l| api::UsageLimitView {
                    id: l.id.clone(),
                    label: l.label.clone(),
                    window: l.window.as_ref().map(|w| w.label.clone()),
                    resets_unix_ms: l.window.as_ref().and_then(|w| w.resets_at_ms).and_then(ms),
                    used: finite_opt(l.amount.used),
                    limit: finite_opt(l.amount.limit),
                    remaining: finite_opt(l.amount.remaining),
                    used_fraction: finite_opt(l.amount.used_fraction),
                    remaining_fraction: finite_opt(l.amount.remaining_fraction),
                    unit: l.amount.unit.clone(),
                    status: limit_status(l.status).to_owned(),
                    pace: pace(l, r.fetched_at_ms),
                })
                .collect(),
            notes: r.notes.clone(),
        })
        .collect();
    let tightest_remaining = reports
        .iter()
        .flat_map(|r| &r.limits)
        .filter_map(|l| l.remaining_fraction)
        .reduce(f64::min);
    api::UsageView {
        reports,
        tightest_remaining,
        unavailable: s
            .accounts_without_usage
            .iter()
            .map(|a| {
                a.label
                    .clone()
                    .or_else(|| a.email.clone())
                    .or_else(|| a.account_id.clone())
                    .unwrap_or_else(|| a.provider.clone())
            })
            .collect(),
    }
}

pub(super) fn days(a: &deck_core::usage::Activity) -> Vec<api::DayCount> {
    a.days
        .iter()
        .map(|d| api::DayCount {
            day: d.day.to_string(),
            cost: finite(d.totals.cost),
            requests: d.totals.requests,
            tokens: d.totals.tokens,
        })
        .collect()
}

/// `agents` parent before child, newest first among siblings (orphans count as roots).
pub(super) fn agent_order(agents: &[AgentSummary]) -> Vec<&AgentSummary> {
    let ids: std::collections::HashSet<&str> = agents.iter().map(|a| a.id.as_str()).collect();
    let mut children: HashMap<Option<&str>, Vec<&AgentSummary>> = HashMap::new();
    for a in agents {
        let parent = a.parent_id.as_deref().filter(|p| ids.contains(p));
        children.entry(parent).or_default().push(a);
    }
    for list in children.values_mut() {
        list.sort_by(|a, b| b.created.cmp(&a.created).then_with(|| a.id.cmp(&b.id)));
    }
    let mut out = Vec::with_capacity(agents.len());
    let mut stack: Vec<&AgentSummary> = children
        .get(&None)
        .map(|l| l.iter().rev().copied().collect())
        .unwrap_or_default();
    while let Some(a) = stack.pop() {
        out.push(a);
        if let Some(kids) = children.get(&Some(a.id.as_str())) {
            stack.extend(kids.iter().rev().copied());
        }
    }
    out
}

/// omp's own entries for a session's subagents, by id; empty without live control.
pub(super) fn live_agents(live: Option<&LiveSnapshot>) -> HashMap<&str, &LiveAgent> {
    live.into_iter()
        .flat_map(|s| &s.agents)
        .map(|l| (l.id.as_str(), l))
        .collect()
}

/// What a device says `a` is doing: its files, set right by omp's own registry like a desktop
/// row.
pub(super) fn agent_status(a: &AgentRow, live: Option<&LiveAgent>) -> api::AgentStatus {
    use deck_core::agents::AgentStatus as S;
    let live = live.map(|l| l.status);
    if live == Some(LiveStatus::Parked) {
        return api::AgentStatus::Parked;
    }
    match live.map_or(a.status, |l| a.status.with_live(l)) {
        S::Running => api::AgentStatus::Running,
        S::Done => api::AgentStatus::Done,
        S::Failed => api::AgentStatus::Failed,
        S::Aborted => api::AgentStatus::Aborted,
        S::Interrupted => api::AgentStatus::Interrupted,
    }
}

pub(super) fn agent(a: &AgentSummary, live: Option<&LiveAgent>, canon: &Canon) -> api::AgentView {
    let status = agent_status(a, live);
    let running = status == api::AgentStatus::Running;
    // omp's own words for what a running agent does are newer than its file.
    let activity = live.and_then(|l| l.activity.as_deref()).filter(|_| running);
    api::AgentView {
        id: a.id.clone(),
        parent: a.parent_id.clone(),
        depth: u32::try_from(a.depth).unwrap_or(u32::MAX),
        label: cut(&a.task_gist, api::MAX_UI_TEXT),
        agent: a.agent.clone(),
        status,
        model: a.model.clone(),
        thinking: a.thinking.clone(),
        // The error of an earlier turn says nothing about an agent that works again.
        error: (a.error.as_deref())
            .filter(|_| !running && status != api::AgentStatus::Done)
            .map(|e| cut(&canon.scrub(e), api::MAX_UI_TEXT)),
        current: activity
            .or(a.current.as_deref())
            .map(|c| cut(c, api::MAX_UI_TEXT)),
        current_intent: a.current_intent
            && activity.is_none_or(|t| a.current.as_deref() == Some(t)),
        created_unix_ms: a.created.map(unix_ms),
        last_activity_unix_ms: a.last_activity.map(unix_ms),
        duration_ms: a
            .duration
            .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX)),
        requests: a.requests,
        tool_calls: a.tool_calls,
        tokens: a.tokens,
        cost: finite(a.cost),
        context_tokens: a.context_tokens,
        has_output: a.output_path.is_some(),
        live: live.is_some_and(|l| l.live),
    }
}

// ---- inventory ----------------------------------------------------------------------------------

pub(super) struct InventoryRow<'a> {
    pub entry: &'a InventoryEntry,
    pub project: String,
    pub parent: Option<String>,
    pub running: bool,
    pub stats: Option<&'a SessionStats>,
    /// [`api::FEATURE_BOOKMARKS`] devices only.
    pub bookmarked: bool,
}

pub(super) fn inventory(r: InventoryRow<'_>, canon: &Canon) -> api::InventoryView {
    let e = r.entry;
    api::InventoryView {
        id: e.id.clone(),
        project: r.project,
        display: canon.display(&e.cwd),
        title: e.title.clone(),
        first_prompt: e
            .first_prompt
            .as_deref()
            .map(|p| super::cut_chars(p, api::FIRST_PROMPT_CHARS)),
        stub: e.is_stub(),
        created_unix_ms: e.created.map(unix_ms),
        modified_unix_ms: unix_ms(e.modified),
        jsonl_bytes: e.jsonl_bytes,
        artifact_bytes: e.artifact_bytes,
        artifact_files: e.artifact_files,
        subagents: e.subagents,
        parent: r.parent,
        cwd_exists: e.cwd_exists,
        running: r.running,
        bookmarked: r.bookmarked,
        stats: r.stats.map(|s| api::InventoryStats {
            user_messages: s.user_messages,
            assistant_turns: s.assistant_turns,
            input_tokens: s.input_tokens,
            output_tokens: s.output_tokens,
            cache_read_tokens: s.cache_read_tokens,
            cache_write_tokens: s.cache_write_tokens,
            cost: finite(s.cost),
            subagent_cost: finite(s.subagent_cost),
            model: s.models.first().cloned(),
            compactions: s.compactions,
            last_activity_unix_ms: s.last_activity.map(unix_ms),
        }),
    }
}

// ---- omp settings -------------------------------------------------------------------------------

/// omp's settings; a secret never carries a value, only whether one is set.
pub(super) fn settings_groups(c: &SettingsCatalog) -> Vec<api::SettingsGroup> {
    use deck_core::omp::SettingKind as K;
    c.tabs
        .iter()
        .map(|tab| api::SettingsGroup {
            id: tab.id.clone(),
            label: tab.label.clone(),
            entries: tab
                .settings
                .iter()
                .map(|s| api::SettingView {
                    key: s.key.clone(),
                    kind: match &s.kind {
                        K::Bool => api::SettingKind::Bool {},
                        K::Number => api::SettingKind::Number {},
                        K::Enum(options) => api::SettingKind::Enum {
                            options: options.clone(),
                        },
                        K::String => api::SettingKind::String {},
                        K::Array => api::SettingKind::Array {},
                        K::Record => api::SettingKind::Record {},
                    },
                    description: s.description.clone(),
                    value: (!s.secret).then(|| s.value.clone()).flatten(),
                    default: (!s.secret).then(|| s.default.clone()).flatten(),
                    modified: s.value.is_some() && s.value != s.default,
                    secret: s.secret,
                    set: s.value.is_some(),
                })
                .collect(),
        })
        .collect()
}

// ---- Config backups -----------------------------------------------------------------------------

fn created_ms(created: &str) -> Option<u64> {
    parse_iso_ms(created).and_then(ms)
}

/// `files` newest first.
pub(super) fn newest_backups(files: &[BackupFile]) -> Vec<BackupFile> {
    let mut list = files.to_vec();
    list.sort_by_key(|f| std::cmp::Reverse(parse_iso_ms(&f.created)));
    list
}

/// The active destination in device terms: its kind and display label, never a secret. A
/// server destination without a saved server has no protocol yet: it reads as `sftp`.
pub(super) fn backup_destination(
    v: &protocol::BackupView,
    canon: &Canon,
) -> api::BackupDestinationView {
    let kind = match (v.destination, &v.server) {
        (Destination::Drive, _) => api::BackupKind::Drive,
        (Destination::Server, Some(s)) => match s.protocol {
            Protocol::Ftp => api::BackupKind::Ftp,
            Protocol::Ftps => api::BackupKind::Ftps,
            Protocol::Sftp => api::BackupKind::Sftp,
        },
        (Destination::Server, None) => api::BackupKind::Sftp,
    };
    api::BackupDestinationView {
        kind,
        label: canon.scrub(&v.place()),
    }
}

/// What a backup server's failure `message` comes to for a device: one of a few fixed
/// sentences. The message itself can name the key file, the login or the folder (and any
/// server text), so none of it is passed on; the desktop keeps the detail.
pub(super) fn server_failure(message: &str) -> String {
    const HINT: &str = "check Settings \u{2192} Backup on the desktop";
    let m = message.to_lowercase();
    let has = |needles: &[&str]| needles.iter().any(|n| m.contains(n));
    let text = if has(&["identity changed", "not trusted yet"]) {
        "The server's identity could not be verified"
    } else if m.contains("cannot use the key") {
        "Could not log in to the server (key file unreadable)"
    } else if has(&[
        "refused the login",
        "log in",
        "login",
        "authentic",
        "password",
    ]) {
        "Could not log in to the server"
    } else if has(&[
        "cannot connect",
        "cannot find the server",
        "timed out",
        "did not greet",
        "tls",
    ]) {
        "Could not reach the server"
    } else if m.contains("no backup server is set up") {
        "No backup server is set up"
    } else if m.contains("no longer exists on the server") {
        "That backup no longer exists on the server"
    } else {
        "The backup server reported a problem"
    };
    format!("{text} \u{2014} {HINT}")
}

/// Config backups grouped by machine, keeping `files`' order.
pub(super) fn backup_hosts(files: &[BackupFile]) -> Vec<api::BackupHost> {
    let mut hosts: Vec<api::BackupHost> = Vec::new();
    for f in files {
        let host = f.host().unwrap_or_default();
        let view = api::BackupFileView {
            id: f.id.clone(),
            name: f.name.clone(),
            size: f.size,
            created_unix_ms: created_ms(&f.created),
        };
        match hosts.iter_mut().find(|h| h.host == host) {
            Some(h) => h.backups.push(view),
            None => hosts.push(api::BackupHost {
                host: host.to_owned(),
                backups: vec![view],
            }),
        }
    }
    hosts
}

pub(super) fn sync_backup(b: &ProjectBackup, canon: &Canon) -> api::SyncBackupView {
    api::SyncBackupView {
        id: b.file.id.clone(),
        name: b.name.clone(),
        host: b.host.clone(),
        display: canon.display(Path::new(&b.path)),
        size: b.file.size,
        created_unix_ms: created_ms(&b.file.created),
        omp_bytes: b.omp_bytes,
        memory_bytes: b.memory_bytes,
        sessions: b.sessions,
        session_bytes: b.session_bytes,
    }
}

fn capped(list: &[String], canon: &Canon, cut_any: &mut bool) -> Vec<String> {
    *cut_any |= list.len() > PLAN_LIST;
    list.iter()
        .take(PLAN_LIST)
        .map(|s| canon.scrub(s))
        .collect()
}

/// A config restore plan and whether a list was cut.
pub(super) fn backup_plan(
    p: &protocol::RestorePlanView,
    canon: &Canon,
) -> (api::RestorePlanView, bool) {
    let mut truncated = false;
    let view = api::RestorePlanView::Backup {
        name: p.name.clone(),
        created_unix_ms: created_ms(&p.created),
        host: p.host.clone(),
        replaced: capped(&p.replaced, canon, &mut truncated),
        added: capped(&p.added, canon, &mut truncated),
        dirs: capped(&p.dirs, canon, &mut truncated),
        removed: capped(&p.removed, canon, &mut truncated),
        safety_display: canon.display(&p.safety_dir),
    };
    (view, truncated)
}

/// A project restore plan and whether a list was cut; a local copy's folder becomes its
/// project id (`project_of`) and display.
pub(super) fn project_plan(
    p: &ProjectRestorePlan,
    canon: &Canon,
    project_of: impl Fn(&Path) -> String,
) -> (api::RestorePlanView, bool) {
    let mut truncated = p.sessions.len() > PLAN_LIST;
    let sessions = p
        .sessions
        .iter()
        .take(PLAN_LIST)
        .map(|s| api::SessionPlanView {
            id: s.id.clone(),
            title: s.title.clone(),
            modified_unix_ms: ms(s.modified_unix.saturating_mul(1000)).unwrap_or(0),
            bytes: s.bytes,
            local: s
                .local
                .iter()
                .map(|l| api::LocalCopyView {
                    project: l.cwd.as_deref().map(&project_of),
                    display: l.cwd.as_deref().map(|c| canon.display(c)),
                    modified_unix_ms: ms(l.modified_unix.saturating_mul(1000)).unwrap_or(0),
                    bytes: l.bytes,
                })
                .collect(),
            problem: s.problem.as_deref().map(|m| canon.scrub(m)),
        })
        .collect();
    let view = api::RestorePlanView::Project {
        target_display: canon.display(&p.target),
        create_target: p.create_target,
        omp_exists: p.omp_exists,
        omp_overwritten: capped(&p.omp_overwritten, canon, &mut truncated),
        omp_added: capped(&p.omp_added, canon, &mut truncated),
        omp_skipped: capped(&p.omp_skipped, canon, &mut truncated),
        memory_exists: p.memory_exists,
        memory_overwritten: capped(&p.memory_overwritten, canon, &mut truncated),
        memory_added: capped(&p.memory_added, canon, &mut truncated),
        memory_skipped: capped(&p.memory_skipped, canon, &mut truncated),
        sessions,
    };
    (view, truncated)
}

pub(super) fn sync_interval(i: deck_core::config::SyncInterval) -> api::SyncInterval {
    use deck_core::config::SyncInterval as S;
    match i {
        S::Off => api::SyncInterval::Off,
        S::Every10Minutes => api::SyncInterval::TenMinutes,
        S::Every30Minutes => api::SyncInterval::ThirtyMinutes,
        S::Hourly => api::SyncInterval::Hourly,
        S::Every6Hours => api::SyncInterval::SixHours,
        S::Daily => api::SyncInterval::Daily,
    }
}

pub(super) fn gateway_mode(m: deck_core::config::GatewayMode) -> api::GatewayMode {
    use deck_core::config::GatewayMode as G;
    match m {
        G::Off => api::GatewayMode::Off,
        G::WhileOpen => api::GatewayMode::WhileOpen,
        G::Background => api::GatewayMode::Background,
    }
}

// ---- updates ------------------------------------------------------------------------------------

pub(super) fn omp_update(v: &protocol::OmpUpdateView, canon: &Canon) -> api::OmpUpdateView {
    let (current, latest, error) = match &v.status {
        None => (None, None, None),
        Some(Ok(s)) => (Some(s.current.clone()), s.latest.clone(), None),
        Some(Err(e)) => (None, None, Some(canon.scrub(e))),
    };
    api::OmpUpdateView {
        version: v.version.clone(),
        current,
        latest,
        error,
        checked_unix_ms: v.checked_unix_ms,
        checking: v.checking,
    }
}

/// An update a device may apply: an in-place install (packages are installed at the desktop).
pub(super) fn apply_allowed(install: &deck_core::selfupdate::InstallKind) -> bool {
    use deck_core::selfupdate::InstallKind as K;
    matches!(
        install,
        K::UserDir { .. } | K::AppImage { .. } | K::WindowsDir { .. }
    )
}

/// `skipped` = the release the user does not want to be offered.
pub(super) fn app_update(
    v: &protocol::AppUpdateView,
    skipped: Option<&str>,
    canon: &Canon,
) -> api::AppUpdateView {
    use deck_core::selfupdate::InstallKind as K;
    use protocol::UpdatePhase as P;
    // Phones update the gateway, while desktop clients compare their own executable version. A
    // release already installed (the owner hands over to it soon) is not offered again.
    let installed = v
        .applied_version
        .as_ref()
        .filter(|version| deck_core::selfupdate::is_newer(version, &v.current));
    let latest = v.latest.as_ref().filter(|release| {
        skipped != Some(release.version.as_str())
            && deck_core::selfupdate::is_newer(&release.version, &v.current)
            && installed
                .is_none_or(|applied| deck_core::selfupdate::is_newer(&release.version, applied))
    });
    api::AppUpdateView {
        install: match &v.install {
            K::UserDir { .. } => api::InstallKind::UserDir,
            K::AppImage { .. } => api::InstallKind::AppImage,
            K::Deb => api::InstallKind::Deb,
            K::Rpm => api::InstallKind::Rpm,
            K::WindowsDir { .. } => api::InstallKind::WindowsDir,
            K::Dev => api::InstallKind::Dev,
            K::Unsupported { .. } => api::InstallKind::Unsupported,
        },
        apply_allowed: apply_allowed(&v.install),
        current: v.current.clone(),
        latest: latest.map(|r| r.version.clone()),
        page_url: latest.map(|r| r.page_url.clone()),
        asset: latest.and(v.asset.as_ref()).cloned(),
        checked_unix_ms: v.checked_unix_ms,
        phase: match &v.phase {
            P::Idle => api::UpdatePhase::Idle {},
            P::Checking => api::UpdatePhase::Checking {},
            P::Downloading { done, total } => api::UpdatePhase::Downloading {
                done: *done,
                total: *total,
            },
            // Went back to an older release: nothing newer was installed.
            P::Applied(_) if v.rolled_back_from.is_some() => api::UpdatePhase::Idle {},
            P::Applied(_) => api::UpdatePhase::Applied {},
            P::NeedsManual { .. } => api::UpdatePhase::NeedsManual {},
            P::Failed(m) => api::UpdatePhase::Failed {
                message: canon.scrub(m),
            },
        },
        installed: installed.cloned(),
    }
}

pub(super) fn relay_update(v: protocol::RelayView, canon: &Canon) -> api::RelayUpdateView {
    use protocol::RelayUpdateState as State;
    let (state, installed) = if v.requesting {
        (api::RelayUpdateState::Requested {}, None)
    } else {
        match v.update.as_ref().map(|u| u.state) {
            None | Some(State::Idle) => (api::RelayUpdateState::Idle {}, None),
            Some(State::Requested) => (api::RelayUpdateState::Requested {}, None),
            Some(State::Running) => (api::RelayUpdateState::Running {}, None),
            Some(State::Done) => (
                api::RelayUpdateState::Done {},
                v.update.and_then(|u| u.version),
            ),
            Some(State::Failed) => (
                api::RelayUpdateState::Failed {
                    message: v
                        .update
                        .as_ref()
                        .and_then(|u| u.message.as_deref())
                        .map_or_else(
                            || "The relay updater failed.".to_owned(),
                            |message| canon.scrub(message),
                        ),
                },
                None,
            ),
        }
    };
    api::RelayUpdateView {
        version: v.version,
        latest: v.latest,
        remote_update: v.remote_update,
        state,
        installed,
        checked_unix_ms: v.checked_unix_ms,
        error: v.error.as_deref().map(|error| canon.scrub(error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phone_update_offers_compare_against_the_gateway() {
        use deck_core::selfupdate::{InstallKind, Release};

        // A release already installed (the owner has not handed over yet) is not offered again.
        // Neither is one the user skipped or went back from.
        for (version, applied, skipped, offered) in [
            ("0.99.0", None, None, false),
            ("1.0.0", None, None, false),
            ("1.1.0", Some("1.0.0"), None, true),
            ("1.1.0", None, None, true),
            ("1.1.0", None, Some("1.1.0"), false),
            ("1.2.0", None, Some("1.1.0"), true),
            ("1.1.0", Some("1.1.0"), None, false),
            ("1.2.0", Some("1.1.0"), None, true),
        ] {
            let view = protocol::AppUpdateView {
                install: InstallKind::WindowsDir {
                    dir: "install".into(),
                },
                current: "1.0.0".to_owned(),
                latest: Some(Release {
                    version: version.to_owned(),
                    tag: format!("v{version}"),
                    page_url: "https://example.invalid/release".to_owned(),
                }),
                asset: Some("release.zip".to_owned()),
                checked_unix_ms: Some(1),
                phase: protocol::UpdatePhase::Idle,
                applied_version: applied.map(str::to_owned),
                installing: false,
                previous: None,
                rolled_back_from: None,
                relay: None,
            };
            let shown = app_update(&view, skipped, &Canon::default());
            assert_eq!(shown.latest.as_deref(), offered.then_some(version));
            assert_eq!(shown.asset.as_deref(), offered.then_some("release.zip"));
            assert_eq!(
                shown.installed.as_deref(),
                applied.filter(|v| *v != "1.0.0")
            );
            assert_eq!(
                shown.page_url.as_deref(),
                offered.then_some("https://example.invalid/release")
            );
        }
    }

    #[test]
    fn phone_relay_update_shows_new_request_before_the_previous_install() {
        let mut relay = protocol::RelayView {
            url: "wss://relay.example".to_owned(),
            version: Some("1.1.0".to_owned()),
            latest: Some("1.2.0".to_owned()),
            remote_update: true,
            requesting: true,
            checked_unix_ms: Some(2),
            error: None,
            update: Some(protocol::RelayUpdateStatus {
                state: protocol::RelayUpdateState::Done,
                version: Some("1.1.0".to_owned()),
                message: None,
                at_unix_ms: 1,
            }),
        };
        let canon = Canon::default();
        let new = relay_update(relay.clone(), &canon);
        assert_eq!(new.state, api::RelayUpdateState::Requested {});
        assert_eq!(new.installed, None);
        relay.requesting = false;
        let completed = relay_update(relay, &canon);
        assert_eq!(completed.state, api::RelayUpdateState::Done {});
        assert_eq!(completed.installed.as_deref(), Some("1.1.0"));
        assert_eq!(completed.latest.as_deref(), Some("1.2.0"));
    }

    #[test]
    fn running_ids_are_opaque_and_per_epoch() {
        let a = running_id("omp-1234", "e1");
        assert!(a.starts_with("r-") && a.len() == 18);
        assert!(!a.contains("omp"));
        assert_eq!(a, running_id("omp-1234", "e1"));
        assert_ne!(a, running_id("omp-1234", "e2"));
        assert_ne!(a, running_id("omp-1235", "e1"));
    }

    #[test]
    fn ui_request_ids_round_trip_and_reject_anything_else() {
        assert_eq!(ui_request_id("u-17"), Some(17));
        for bad in ["17", "u-", "u-+1", "u-1a", "x-1", "u-99999999999999999999"] {
            assert_eq!(ui_request_id(bad), None, "{bad}");
        }
    }

    #[test]
    fn pending_ui_is_bounded() {
        let long = "x".repeat(api::MAX_UI_TEXT * 2);
        let ui = PendingUi {
            id: 3,
            kind: PendingUiKind::Select,
            title: long.clone(),
            message: None,
            options: (0..80)
                .map(|i| deck_core::ctl::UiOption {
                    label: format!("o{i}"),
                    description: None,
                })
                .collect(),
            multi: false,
            initial: Some(1),
            prefill: None,
            questions: Vec::new(),
            approve: None,
            form: None,
            timeout_ms: Some(5000),
            internal: false,
            declinable: false,
            extension: None,
        };
        let v = ui_request(&ui);
        assert_eq!(v.request, "u-3");
        assert_eq!(v.kind, api::UiKind::Select);
        assert!(v.title.len() <= api::MAX_UI_TEXT);
        assert_eq!(v.options.len(), api::MAX_UI_OPTIONS);
        assert_eq!(v.initial, Some(1));
    }

    fn form_ui(id: u64) -> PendingUi {
        use deck_core::ctl::{
            UiForm, UiFormBlock, UiFormField, UiFormOption, UiFormSection, UiSpan,
        };
        let long = "y".repeat(api::MAX_UI_TEXT * 2);
        let span = |text: &str, style: Option<&str>| UiSpan {
            text: text.to_owned(),
            style: style.map(str::to_owned),
        };
        let text_field = UiFormField::Text {
            name: "n".to_owned(),
            question: "n?".to_owned(),
            label: Vec::new(),
            input_type: "number".to_owned(),
            multiline: false,
            value: long.clone(),
            placeholder: String::new(),
            required: false,
            min: Some(-0.5),
            max: Some(3.0),
            pattern: None,
            min_length: None,
            max_length: Some(8),
            rows: 1,
        };
        let mut fields = vec![UiFormField::Choice {
            name: "color".to_owned(),
            question: "Pick a color?".to_owned(),
            label: vec![span("Pick", Some("strong"))],
            multi: false,
            select: false,
            other: true,
            required: true,
            options: (0..80)
                .map(|i| UiFormOption {
                    label: vec![span(&format!("o{i}"), None)],
                    checked: i == 1,
                    disabled: false,
                })
                .collect(),
        }];
        fields.extend(std::iter::repeat_n(text_field, 59));
        let mut blocks = vec![
            UiFormBlock::Other,
            UiFormBlock::Text {
                spans: (0..100)
                    .map(|i| {
                        span(
                            &long,
                            [Some("code"), Some("em"), Some("blink"), None][i % 4],
                        )
                    })
                    .collect(),
                heading: true,
            },
            UiFormBlock::Table {
                rows: vec![vec![vec![span("c", None)]; 20]; 70],
                header_rows: 1,
            },
            UiFormBlock::Field { field: 0 },
            // Past the listed fields.
            UiFormBlock::Field { field: 45 },
        ];
        blocks.extend((0..80).map(|_| UiFormBlock::Pre { text: long.clone() }));
        PendingUi {
            id,
            kind: PendingUiKind::Form,
            title: "Ask".to_owned(),
            message: None,
            options: Vec::new(),
            multi: false,
            initial: None,
            prefill: None,
            questions: Vec::new(),
            approve: None,
            form: Some(UiForm {
                sections: (0..30)
                    .map(|_| UiFormSection {
                        title: vec![span("Section", None)],
                        blocks: blocks.clone(),
                    })
                    .collect(),
                fields,
                cards: Vec::new(),
            }),
            timeout_ms: None,
            internal: false,
            declinable: false,
            extension: None,
        }
    }

    #[test]
    fn a_form_is_mapped_within_the_device_caps() {
        let v = ui_request(&form_ui(4));
        assert_eq!(v.kind, api::UiKind::Form);
        let f = v.form.expect("form");
        assert_eq!(f.sections.len(), api::MAX_FORM_SECTIONS);
        assert_eq!(f.fields.len(), api::MAX_FORM_FIELDS);
        let blocks = &f.sections[0].blocks;
        assert_eq!(blocks.len(), api::MAX_FORM_BLOCKS);
        // The unknown block and the dangling field block are gone, the in-range one stays.
        let api::UiFormBlock::Text { spans, heading } = &blocks[0] else {
            panic!("{:?}", blocks[0]);
        };
        assert!(heading);
        assert_eq!(spans.len(), api::MAX_FORM_SPANS);
        assert!(spans.iter().all(|s| s.text.len() <= api::MAX_UI_TEXT));
        let styles: Vec<_> = spans.iter().take(4).map(|s| s.style).collect();
        assert_eq!(
            styles,
            [
                Some(api::SpanStyle::Code),
                Some(api::SpanStyle::Em),
                None,
                None
            ]
        );
        let api::UiFormBlock::Table { rows, header_rows } = &blocks[1] else {
            panic!("{:?}", blocks[1]);
        };
        assert_eq!(*header_rows, 1);
        assert_eq!(rows.len(), api::MAX_FORM_ITEMS);
        assert_eq!(rows[0].len(), api::MAX_FORM_COLUMNS);
        assert_eq!(blocks[2], api::UiFormBlock::Field { index: 0 });
        assert!(matches!(blocks[3], api::UiFormBlock::Pre { .. }));
        let api::UiFormFieldView::Choice { options, label, .. } = &f.fields[0] else {
            panic!("{:?}", f.fields[0]);
        };
        assert_eq!(options.len(), api::MAX_UI_OPTIONS);
        assert!(options[1].checked);
        assert_eq!(label[0].style, Some(api::SpanStyle::Strong));
        let api::UiFormFieldView::Text {
            min, max, value, ..
        } = &f.fields[1]
        else {
            panic!("{:?}", f.fields[1]);
        };
        assert_eq!((min.as_deref(), max.as_deref()), (Some("-0.5"), Some("3")));
        assert!(value.len() <= api::MAX_UI_TEXT);
    }

    #[test]
    fn pending_forms_require_matching_device_features() {
        let select = PendingUi {
            id: 3,
            kind: PendingUiKind::Select,
            title: "t".to_owned(),
            message: None,
            options: Vec::new(),
            multi: false,
            initial: None,
            prefill: None,
            questions: Vec::new(),
            approve: None,
            form: None,
            timeout_ms: None,
            internal: false,
            declinable: false,
            extension: None,
        };
        let form = PendingUi {
            id: 4,
            kind: PendingUiKind::Form,
            form: Some(deck_core::ctl::UiForm::default()),
            ..select.clone()
        };
        let decline = PendingUi {
            id: 5,
            declinable: true,
            ..form.clone()
        };
        let deck = PendingUi {
            id: 6,
            form: Some(deck_core::ctl::UiForm {
                cards: vec![deck_core::ctl::UiFormCard::default()],
                ..Default::default()
            }),
            ..form.clone()
        };
        let many = std::iter::repeat_n(deck.clone(), api::MAX_PENDING_UI);
        let pending: Vec<_> = many.chain([decline, deck, form, select]).collect();
        let ids = |support| -> Vec<String> {
            pending_ui(&pending, support, false)
                .into_iter()
                .map(|u| u.request)
                .collect()
        };
        assert_eq!(ids(FormSupport::None), ["u-3"]);
        assert_eq!(ids(FormSupport::Fields), ["u-4", "u-3"]);
        assert_eq!(ids(FormSupport::Cards), vec!["u-6"; api::MAX_PENDING_UI]);
        let views = pending_ui(&pending[api::MAX_PENDING_UI..], FormSupport::Cards, false);
        assert!(views[0].declinable);
        assert_eq!(views[1].form.as_ref().expect("deck").cards.len(), 1);
    }

    #[test]
    fn cards_preserve_order_and_only_project_bounded_content() {
        use deck_core::ctl::{UiForm, UiFormBlock, UiFormCard, UiFormField};
        let diagram = UiFormBlock::Pre {
            text: "graph LR; A --> B".into(),
        };
        let cards = (0..=api::MAX_FORM_CARDS)
            .map(|i| UiFormCard {
                name: format!("card-{i}"),
                question: "Proceed?".into(),
                blocks: [UiFormBlock::Field { field: 0 }, UiFormBlock::Other]
                    .into_iter()
                    .chain(std::iter::repeat_n(
                        diagram.clone(),
                        api::MAX_FORM_BLOCKS + 1,
                    ))
                    .collect(),
                yes: "Proceed".into(),
                no: "Stop".into(),
            })
            .collect();
        let view = ui_form(&UiForm {
            cards,
            fields: vec![
                serde_json::from_value::<UiFormField>(serde_json::json!({"kind": "text"}))
                    .expect("text field"),
            ],
            ..Default::default()
        });
        assert_eq!(view.cards.len(), api::MAX_FORM_CARDS);
        let blocks = vec![
            api::UiFormBlock::Pre {
                text: "graph LR; A --> B".into()
            };
            api::MAX_FORM_BLOCKS
        ];
        for (i, card) in view.cards.iter().enumerate() {
            assert_eq!(card.name, format!("card-{i}"));
            assert_eq!(card.question, "Proceed?");
            assert_eq!(card.yes, "Proceed");
            assert_eq!(card.no, "Stop");
            assert_eq!(card.blocks, blocks);
        }
    }

    #[test]
    fn phone_form_answer_preserves_no_skip_and_decline() {
        use crate::ui_answer::{FormAnswer, UiAnswer};

        assert_eq!(
            ui_answer(
                api::UiAnswer::Form {
                    fields: vec![api::UiFormAnswer::Text { text: "x".into() }],
                    cards: vec![Some(true), None, Some(false)],
                },
                vec![]
            ),
            UiAnswer::Form {
                fields: vec![FormAnswer::Text { text: "x".into() }],
                cards: vec![Some(true), None, Some(false)],
            }
        );
        assert_eq!(
            ui_answer(api::UiAnswer::Decline {}, vec![]),
            UiAnswer::Decline
        );
        assert_eq!(
            ui_answer(api::UiAnswer::Cancel {}, vec![]),
            UiAnswer::Cancel
        );
    }

    #[test]
    fn oversized_values_are_dropped() {
        let small = serde_json::json!({"path": "a"});
        assert_eq!(bounded(Some(&small), 64), Some(small.clone()));
        assert_eq!(bounded(Some(&small), 4), None);
        assert_eq!(bounded(None, 64), None);
    }

    #[test]
    fn blob_ids_are_sixteen_lowercase_hex() {
        assert!(valid_blob("0123456789abcdef"));
        for bad in [
            "0123456789ABCDEF",
            "0123",
            "../../etc/passwd",
            "0123456789abcdeg",
        ] {
            assert!(!valid_blob(bad), "{bad}");
        }
    }

    #[test]
    fn a_blob_is_served_only_when_its_bytes_match_a_raster_type() {
        let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".as_slice();
        let jpeg = [0xff, 0xd8, 0xff, 0xe0, 0, 0x10].as_slice();
        let gif = b"GIF89a\x01\0\x01\0".as_slice();
        let webp = b"RIFF\x24\0\0\0WEBPVP8 ".as_slice();
        let svg = b"<svg xmlns=\"http://www.w3.org/2000/svg\"><script/></svg>".as_slice();
        assert!(raster_image("image/png", png));
        assert!(raster_image("image/jpeg", jpeg));
        assert!(raster_image("image/gif", gif));
        assert!(raster_image("image/gif", b"GIF87a\x01\0"));
        assert!(raster_image("image/webp", webp));
        // A raster label on other bytes, or on another raster type's bytes: refused.
        for mime in ["image/png", "image/jpeg", "image/gif", "image/webp"] {
            assert!(!raster_image(mime, svg), "{mime}");
            assert!(!raster_image(mime, b""), "{mime}");
        }
        assert!(!raster_image("image/png", jpeg));
        assert!(!raster_image("image/jpeg", png));
        assert!(!raster_image("image/webp", b"RIFF\x24\0\0\0WAVEfmt "));
        assert!(!raster_image("image/webp", b"RIFF"));
        // Non-raster types never pass, whatever the bytes.
        assert!(!raster_image("image/svg+xml", svg));
        assert!(!raster_image("text/html", png));
        assert!(!raster_image("", png));
    }

    fn agent_row(id: &str, parent: Option<&str>, created: u64) -> AgentRow {
        AgentRow {
            id: id.to_owned(),
            parent_id: parent.map(str::to_owned),
            depth: usize::from(parent.is_some()),
            path: std::path::PathBuf::new(),
            advisor: false,
            agent: None,
            model: None,
            thinking: None,
            model_role: None,
            task_gist: String::new(),
            task: "".into(),
            status: deck_core::agents::AgentStatus::Done,
            error: None,
            current: None,
            current_intent: false,
            waiting: false,
            turn_over: false,
            created: Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(created)),
            last_activity: None,
            duration: None,
            requests: 0,
            tool_calls: 0,
            tokens: 0,
            cost: 0.0,
            context_tokens: None,
            output_path: None,
        }
    }

    #[test]
    fn omps_own_status_corrects_an_agents_files() {
        use api::AgentStatus as V;
        use deck_core::agents::AgentStatus as S;
        const FILES: [S; 5] = [S::Running, S::Done, S::Failed, S::Aborted, S::Interrupted];
        let says = |status| LiveAgent {
            id: "A".to_owned(),
            name: "task".to_owned(),
            parent: None,
            status,
            activity: Some("Reading the log".to_owned()),
            live: true,
            streaming: None,
            session_file: None,
            model: None,
            unread: None,
        };
        // Per file status, in the order of `FILES`.
        for (live, want) in [
            (
                None,
                [V::Running, V::Done, V::Failed, V::Aborted, V::Interrupted],
            ),
            (Some(LiveStatus::Running), [V::Running; 5]),
            (
                Some(LiveStatus::Idle),
                [V::Done, V::Done, V::Failed, V::Done, V::Interrupted],
            ),
            (Some(LiveStatus::Parked), [V::Parked; 5]),
            (Some(LiveStatus::Aborted), [V::Aborted; 5]),
        ] {
            let live = live.map(says);
            for (file, want) in FILES.into_iter().zip(want) {
                let mut row = agent_row("A", None, 1);
                row.status = file;
                row.error = Some("overloaded".to_owned());
                row.current = Some("bash · make".to_owned());
                row.current_intent = true;
                let v = agent(&row.into(), live.as_ref(), &Canon::default());
                assert_eq!(v.status, want, "{file:?} with {live:?}");
                assert_eq!(
                    v.error.is_some(),
                    !matches!(want, V::Running | V::Done),
                    "{file:?} with {live:?}"
                );
                // omp's words only while the agent runs, and never as the file's own intent.
                let own = live.is_some() && want == V::Running;
                let shown = if own {
                    "Reading the log"
                } else {
                    "bash · make"
                };
                assert_eq!(
                    (v.current.as_deref(), v.current_intent),
                    (Some(shown), !own)
                );
            }
        }
    }

    #[test]
    fn agents_list_parents_before_children_newest_first() {
        let mk = agent_row;
        let list = vec![
            mk("A", None, 1).into(),
            mk("A.x", Some("A"), 5).into(),
            mk("B", None, 2).into(),
            mk("A.y", Some("A"), 6).into(),
        ];
        let order: Vec<&str> = agent_order(&list).iter().map(|a| a.id.as_str()).collect();
        assert_eq!(order, ["B", "A", "A.y", "A.x"]);
    }

    #[test]
    fn replies_are_fit_to_one_record() {
        let items: Vec<String> = (0..64).map(|_| "x".repeat(64 * 1024)).collect();
        match fit_reply(&items, |text, truncated| Resp::BackupList {
            hosts: vec![api::BackupHost {
                host: text.concat(),
                backups: Vec::new(),
            }],
            truncated,
        }) {
            ReplyResult::Ok(Resp::BackupList { hosts, truncated }) => {
                assert!(truncated);
                assert!(hosts[0].host.len() < api::MAX_REPLY);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn backup_destination_names_the_kind_and_label_but_no_secret() {
        let canon = Canon::default();
        let view = |destination, server| protocol::BackupView {
            destination,
            drive_available: true,
            drive_signed_in: true,
            drive_email: Some("me@example.com".to_owned()),
            server,
            last_backup: None,
            busy: None,
            last_error: None,
            last_auto_unix_ms: None,
        };
        let server = |protocol| protocol::ServerView {
            protocol,
            host: "nas.lan".to_owned(),
            port: 21,
            user: Some("me".to_owned()),
            key_path: None,
            folder: "/backups".to_owned(),
            pinned: false,
            label: "ftp://nas.lan".to_owned(),
        };
        let d = backup_destination(
            &view(Destination::Drive, Some(server(Protocol::Ftp))),
            &canon,
        );
        assert_eq!(d.kind, api::BackupKind::Drive);
        assert_eq!(d.label, "Google Drive");
        for (protocol, kind) in [
            (Protocol::Ftp, api::BackupKind::Ftp),
            (Protocol::Ftps, api::BackupKind::Ftps),
            (Protocol::Sftp, api::BackupKind::Sftp),
        ] {
            let d = backup_destination(&view(Destination::Server, Some(server(protocol))), &canon);
            assert_eq!(d.kind, kind);
            assert_eq!(d.label, "ftp://nas.lan");
        }
        let d = backup_destination(&view(Destination::Server, None), &canon);
        assert_eq!(d.kind, api::BackupKind::Sftp);
        assert_eq!(d.label, "server");
    }

    #[test]
    fn server_failures_reach_a_device_in_fixed_words_only() {
        let secret = [
            "/home/me/.ssh/id_marker",
            "alice_marker",
            "folder_marker",
            "hunter2",
        ];
        let cases = [
            (
                "cannot use the key /home/me/.ssh/id_marker: No such file or directory",
                "Could not log in to the server (key file unreadable)",
            ),
            (
                "the server refused the login (wrong user name alice_marker, password hunter2)",
                "Could not log in to the server",
            ),
            (
                "cannot connect to nas.lan:22: Connection refused (os error 111)",
                "Could not reach the server",
            ),
            (
                "Opening the folder /srv/folder_marker failed: permission denied",
                "The backup server reported a problem",
            ),
            (
                "the server's identity changed (expected SHA256:a, got SHA256:b); this could be an attack",
                "The server's identity could not be verified",
            ),
            ("no backup server is set up", "No backup server is set up"),
        ];
        for (raw, head) in cases {
            let shown = server_failure(raw);
            assert!(shown.starts_with(head), "{raw} -> {shown}");
            assert!(shown.ends_with("check Settings \u{2192} Backup on the desktop"));
            for s in secret {
                assert!(!shown.contains(s), "{s} leaked: {shown}");
            }
        }
    }
}
