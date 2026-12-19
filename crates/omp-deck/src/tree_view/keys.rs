//! Keyboard map of the tree window: omp's chords (arrows, pages, Alt message jumps,
//! `[`/`]` branch jumps, Enter go, Shift+Enter summarize, F fork, L/Shift+L label, `/` search,
//! Alt filter letters, Ctrl+O cycling, Ctrl+C close).

use crate::tree_layout::{self, Layout};
use crate::tree_view::step_row;
use deck_core::tree::SessionTree;

/// One selection move.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Move {
    /// Up / down by `n` rows.
    Step(isize),
    /// A page up (-1) or down (+1).
    Page(isize),
    Home,
    End,
    /// Previous / next user or assistant message (Alt+Up / Alt+Down).
    Turn {
        forward: bool,
    },
    /// Previous / next branch (`[` / `]`).
    Branch {
        forward: bool,
    },
}

/// The row `mv` selects from row `cur`; `page` is the number of rows the list shows.
pub fn move_target(
    tree: &SessionTree,
    layout: &Layout,
    cur: Option<usize>,
    mv: Move,
    page: usize,
) -> Option<usize> {
    let len = layout.rows.len();
    match mv {
        Move::Step(n) => step_row(cur, n, len),
        Move::Page(n) => step_row(cur, n * page.max(1) as isize, len),
        Move::Home => step_row(Some(0), 0, len),
        Move::End => len.checked_sub(1),
        Move::Turn { forward } => tree_layout::turn_jump(tree, layout, cur?, forward),
        Move::Branch { forward } => tree_layout::branch_jump(tree, layout, cur?, forward),
    }
}

/// `rows` (the per-row flags of a query) when something matches.
pub fn matching(rows: &[bool]) -> Option<&[bool]> {
    rows.contains(&true).then_some(rows)
}

/// Whether the query flags `rows` (empty = no query) leave row `r` out.
pub fn excluded(rows: &[bool], r: usize) -> bool {
    !rows.is_empty() && !rows.get(r).copied().unwrap_or(false)
}

/// The match to rest on from row `from`: itself, else the first one after it, else the first.
pub fn nearest_match(rows: &[bool], from: Option<usize>) -> Option<usize> {
    let start = from.unwrap_or(0).min(rows.len());
    rows[start..]
        .iter()
        .position(|m| *m)
        .map(|i| start + i)
        .or_else(|| rows.iter().position(|m| *m))
}

/// `mv` among the matching rows only (they are the list while a query is typed); the moves that
/// do not walk the list (message and branch jumps) are left to [`move_target`].
pub fn match_target(rows: &[bool], cur: Option<usize>, mv: Move, page: usize) -> Option<usize> {
    let matches: Vec<usize> = (0..rows.len()).filter(|&r| rows[r]).collect();
    let last = matches.len().checked_sub(1)?;
    let steps = match mv {
        Move::Step(n) => n,
        Move::Page(n) => n * page.max(1) as isize,
        Move::Home => return matches.first().copied(),
        Move::End => return matches.last().copied(),
        Move::Turn { .. } | Move::Branch { .. } => return None,
    };
    // Matches before `cur`; a match at `cur` itself is where the walk starts.
    let Some(cur) = cur else {
        return Some(matches[if steps >= 0 { 0 } else { last }]);
    };
    let before = matches.partition_point(|&m| m < cur);
    let on_match = matches.get(before) == Some(&cur);
    // From a non-match the first step down lands on the next match, the first step up on the
    // previous one.
    let at = if on_match {
        before as isize + steps
    } else if steps > 0 {
        before as isize + steps - 1
    } else {
        before as isize + steps
    };
    Some(matches[at.clamp(0, last as isize) as usize])
}

/// The label key is a command only while no search is typed and the box is not being typed in.
pub fn label_ok(searching: bool, search: &str) -> bool {
    !searching && search.is_empty()
}
