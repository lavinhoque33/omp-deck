//! What the tree window decides, independent of the toolkit that draws it: why Go here / Fork /
//! Re-answer are unavailable, what Go here does about a branch summary, how a label edit ends,
//! and the texts of the preview pane. The egui window and the native hosts both call this, so
//! the policy is written once.

use std::sync::Arc;

use deck_core::agents::TranscriptItem;
use deck_core::ctl::BranchSummary;
use deck_core::tree::{EntryDetail, NodeKind, RecordedCost, SessionTree, TreeNode};

use super::TreeInput;
use crate::tree_layout::{self, Layout};

/// Why Go here is unavailable for row `r`, if it is.
pub(crate) fn go_blocked<'a>(layout: &Layout, input: &TreeInput<'a>, r: usize) -> Option<&'a str> {
    if let Err(why) = input.navigate {
        return Some(why);
    }
    let row = &layout.rows[r];
    (layout.leaf_node == Some(row.node)).then_some("Already at this point")
}

/// Why Fork is unavailable for row `r`, if it is.
pub(crate) fn fork_blocked<'a>(
    tree: &SessionTree,
    layout: &Layout,
    input: &TreeInput<'a>,
    r: usize,
) -> Option<&'a str> {
    let node = layout.rows[r].node;
    if !tree.is_forkable(node) {
        return Some(if matches!(tree.nodes[node].kind, NodeKind::User) {
            "Nothing comes before the first prompt, so there is nothing to fork"
        } else {
            "Only messages can be forked"
        });
    }
    input.fork.err()
}

/// Why "Re-answer…" is unavailable for row `r`, if it is.
pub(crate) fn reanswer_blocked<'a>(
    tree: &SessionTree,
    layout: &Layout,
    input: &TreeInput<'a>,
    r: usize,
) -> Option<&'a str> {
    if !tree_layout::is_ask_result(&tree.nodes[layout.rows[r].node]) {
        return Some("Only the answer to an ask can be re-answered");
    }
    input.reanswer.err()
}

/// What "Go here" does about a branch summary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum GoPlan {
    /// Ask "No summary / Summarize / Summarize with custom prompt".
    Ask,
    Now(BranchSummary),
}

/// omp: Shift+Enter pre-answers "Summarize" and skips the question; otherwise the question is
/// asked only while `branchSummary.enabled`.
pub(crate) fn go_plan(prompt_enabled: bool, shift: bool) -> GoPlan {
    if shift {
        GoPlan::Now(BranchSummary::Summarize)
    } else if prompt_enabled {
        GoPlan::Ask
    } else {
        GoPlan::Now(BranchSummary::None)
    }
}

/// The three answers of omp's "Summarize branch?" selector.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SummaryChoice {
    None,
    Summarize,
    Custom,
}

impl SummaryChoice {
    pub const ALL: [SummaryChoice; 3] = [
        SummaryChoice::None,
        SummaryChoice::Summarize,
        SummaryChoice::Custom,
    ];

    pub fn title(self) -> &'static str {
        match self {
            SummaryChoice::None => "No summary",
            SummaryChoice::Summarize => "Summarize",
            SummaryChoice::Custom => "Summarize with custom prompt…",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            SummaryChoice::None => "Leave the branch behind as it is.",
            SummaryChoice::Summarize => "omp writes a summary of the branch and carries it over.",
            SummaryChoice::Custom => "Say what the summary should focus on.",
        }
    }

    /// `delta` steps through the list, stopping at both ends.
    pub fn step(self, delta: isize) -> SummaryChoice {
        let at = Self::ALL.iter().position(|c| *c == self).unwrap_or(0);
        Self::ALL[at.saturating_add_signed(delta).min(Self::ALL.len() - 1)]
    }
}

/// What to send for the answer to "Summarize branch?". Blank instructions are omp's default
/// summary prompt.
pub(crate) fn branch_summary(choice: SummaryChoice, instructions: &str) -> BranchSummary {
    match choice {
        SummaryChoice::None => BranchSummary::None,
        SummaryChoice::Summarize => BranchSummary::Summarize,
        SummaryChoice::Custom => match instructions.trim() {
            "" => BranchSummary::Summarize,
            text => BranchSummary::Custom(text.to_owned()),
        },
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum LabelEnd {
    /// Nothing to send: the text is what the entry already has.
    Unchanged,
    /// The new label; `None` removes it.
    Set(Option<String>),
}

/// Enter in the label field: a blank field removes the label, like omp.
pub(crate) fn label_end(original: &str, text: &str) -> LabelEnd {
    let new = text.trim();
    if new == original.trim() {
        return LabelEnd::Unchanged;
    }
    LabelEnd::Set((!new.is_empty()).then(|| new.to_owned()))
}

/// `$1.23`, or `≥$1.23` when some earlier usage could not be priced.
pub fn cost_amount(cost: RecordedCost) -> String {
    format!(
        "{}{}",
        if cost.incomplete { "≥" } else { "" },
        deck_service::statusfmt::fmt_cost(cost.total),
    )
}

pub fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

pub fn fmt_count(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// `HH:MM` of an epoch time.
pub fn clock_hhmm(ts: i64) -> String {
    let clock = tree_layout::clock(ts);
    // `tree_layout::clock` gives `2026-10-21 12:34:56 UTC`; the meta row shows `HH:MM`.
    clock
        .split(' ')
        .nth(1)
        .and_then(|t| t.get(..5))
        .unwrap_or(&clock)
        .to_owned()
}

/// The first characters of an entry id.
pub fn short_id(id: &str) -> String {
    const KEEP: usize = 8;
    if id.len() <= KEEP + 3 {
        id.to_owned()
    } else {
        format!("{}…", &id[..KEEP])
    }
}

/// The preview pane's heading of a node.
pub fn entry_title(node: &TreeNode) -> String {
    match &node.kind {
        NodeKind::User => "User prompt".to_owned(),
        NodeKind::Assistant => "Assistant reply".to_owned(),
        NodeKind::ToolResult => match node.tool_name.as_deref() {
            Some(name) => format!("Tool result · {name}"),
            None => "Tool result".to_owned(),
        },
        NodeKind::BashExecution => "Bash execution".to_owned(),
        NodeKind::Developer => "Developer note".to_owned(),
        NodeKind::Compaction => "Compaction".to_owned(),
        NodeKind::BranchSummary => "Branch summary".to_owned(),
        NodeKind::ModelChange => "Model change".to_owned(),
        NodeKind::CustomMessage(t) | NodeKind::Custom(t) => t.clone(),
        NodeKind::Label => "Label".to_owned(),
        NodeKind::ModelUsage => "Model usage".to_owned(),
        NodeKind::ThinkingChange => "Thinking change".to_owned(),
        NodeKind::OtherRole(role) | NodeKind::Setting(role) => role.clone(),
    }
}

/// The text of node `id`'s row (empty when the id is unknown).
pub(crate) fn row_text_of(tree: &SessionTree, id: &str) -> String {
    tree.index
        .get(id)
        .and_then(|&i| tree.nodes.get(i))
        .map(|n| n.text.clone())
        .unwrap_or_default()
}

/// Cached preview answers (by node id).
pub(crate) const PREVIEW_CACHE_CAP: usize = 32;

/// What the preview pane has for one entry.
pub struct PreviewData {
    /// Shared with the reading view: stored once when the answer lands, never cloned per frame.
    pub items: Arc<Vec<TranscriptItem>>,
    pub truncated: bool,
    /// The row text fallback (non-message kinds with empty items show the row text).
    pub row_text: String,
    /// Item text the Copy button copies, built once with the answer.
    pub copy_text: String,
    /// Error text when the entry could not be read.
    pub error: Option<String>,
}

impl PreviewData {
    pub(crate) fn loaded(detail: EntryDetail, row_text: String) -> PreviewData {
        let copy_text = copy_text_of(&detail.items, &row_text);
        PreviewData {
            items: Arc::new(detail.items),
            truncated: detail.truncated,
            row_text,
            copy_text,
            error: None,
        }
    }

    pub(crate) fn failed(row_text: String, error: String) -> PreviewData {
        PreviewData {
            items: Arc::new(Vec::new()),
            truncated: false,
            row_text,
            copy_text: String::new(),
            error: Some(error),
        }
    }

    /// The model of the entry's assistant item, when it has one.
    #[cfg(feature = "gpui-host")]
    pub fn model(&self) -> Option<&str> {
        self.items.iter().find_map(|it| match it {
            TranscriptItem::Assistant { model, .. } => model.as_deref().filter(|m| !m.is_empty()),
            _ => None,
        })
    }
}

/// Plain text of the entry for the Copy button.
pub(crate) fn copy_text_of(items: &[TranscriptItem], row_text: &str) -> String {
    if items.is_empty() {
        return row_text.to_owned();
    }
    let mut parts = Vec::new();
    for it in items {
        match it {
            TranscriptItem::User { text, .. }
            | TranscriptItem::Assistant { text, .. }
            | TranscriptItem::Thinking { text }
            | TranscriptItem::Notice { text, .. }
            | TranscriptItem::Irc { text, .. } => parts.push(text.clone()),
            TranscriptItem::ToolCall { summary, args, .. } => {
                if !summary.is_empty() {
                    parts.push(summary.clone());
                }
                if !args.trim().is_empty() {
                    parts.push(args.clone());
                }
            }
            TranscriptItem::ToolResult { text, .. } => parts.push(text.clone()),
            TranscriptItem::Compaction { summary, .. } => parts.push(summary.clone()),
            TranscriptItem::Error { message } => parts.push(message.clone()),
            TranscriptItem::ModelChange { model } => parts.push(format!("Model → {model}")),
            TranscriptItem::Exit { reason } => parts.push(reason.clone()),
        }
    }
    let joined = parts.join("\n\n");
    if joined.trim().is_empty() {
        row_text.to_owned()
    } else {
        joined
    }
}
