//! The session tree window, mockup B ("Turn trails"): branch-aware turn-trail cards in a
//! left navigator with a graph gutter, and the selected entry's content in a right preview pane.
//! Rows are virtualized with per-class heights; the layout is rebuilt only when the tree revision,
//! the leaf or the filter changes.

pub(crate) mod geometry;
pub(crate) mod keys;
pub(crate) mod shared;

use std::sync::Arc;

use deck_core::ctl::BranchSummary;
use deck_core::tree::SessionTree;

pub enum TreeAction {
    Close,
    /// Fork the session at `entry` (already resolved: a user node forks at its parent).
    Fork {
        entry: String,
        what: String,
    },
    Navigate {
        entry: String,
        /// The target is a user prompt: omp moves to its parent and returns the text to the editor.
        user: bool,
        /// What omp does with the branch being left.
        summary: BranchSummary,
    },
    /// Set (`Some`) or remove (`None`) the label of `entry`.
    SetLabel {
        entry: String,
        label: Option<String>,
    },
    /// Re-answer the `ask` result `entry`: omp asks the question again in the session's tab.
    Reanswer {
        entry: String,
    },
    Copy {
        text: String,
        what: &'static str,
    },
    /// A keyboard shortcut that cannot run right now.
    Notice(String),
    /// Cancel omp's running branch summary (Esc / Cancel while summarizing).
    CancelSummary,
    /// Open a link the preview's reader clicked.
    OpenUrl(String),
}

pub struct TreeInput<'a> {
    pub tree: Option<&'a Arc<SessionTree>>,
    pub revision: u64,
    pub error: Option<&'a str>,
    /// The session file the preview reads entries from.
    pub session: Option<&'a std::path::Path>,
    /// The live leaf entry id, when the session has a control link.
    pub live_leaf: Option<&'a str>,
    /// `Ok` = Go here is available; `Err` = why it is not.
    pub navigate: Result<(), &'a str>,
    /// `Ok` = Fork is available; `Err` = why it is not.
    pub fork: Result<(), &'a str>,
    /// omp's `branchSummary.enabled`: Go here asks whether to summarize the branch it leaves.
    pub summary_prompt: bool,
    /// `Ok` = labels can be edited; `Err` = why not.
    pub label: Result<(), &'a str>,
    /// `Ok` = an `ask` result can be re-answered in the session's tab; `Err` = why not.
    pub reanswer: Result<(), &'a str>,
    /// What the session is busy with (shown as progress), if anything.
    pub busy: Option<&'a str>,
    /// The busy state is omp writing a branch summary: Esc / Cancel aborts it.
    pub summarizing: bool,
    pub now: i64,
}

/// Selection after `delta` steps through `len` rows, clamped; no selection starts at the edge.
pub fn step_row(current: Option<usize>, delta: isize, len: usize) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let last = len - 1;
    Some(match current {
        Some(c) => c.saturating_add_signed(delta).min(last),
        None if delta < 0 => last,
        None => 0,
    })
}

#[cfg(test)]
mod tests;
