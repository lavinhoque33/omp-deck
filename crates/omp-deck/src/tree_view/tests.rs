//! Behaviour tests of the tree window: the keyboard map, the summary dialog, the label
//! editor, search confinement, variable-height geometry, and the preview request lifecycle.

use super::geometry::gutter;
use super::geometry::{row_height, row_slot, visible_range};
use super::keys::{Move, match_target, move_target, nearest_match};
use super::shared::{
    GoPlan, LabelEnd, SummaryChoice, branch_summary, clip, fmt_count, go_blocked, go_plan,
    label_end, reanswer_blocked,
};
use super::{TreeInput, step_row};
use crate::tree_layout::RowClass;
use crate::tree_layout::{self, Filter};
use deck_core::ctl::BranchSummary;
use deck_core::tree::{NodeKind, SessionTree};
use std::sync::Arc;

#[test]
fn gutter_compresses_wide_trees_only() {
    assert_eq!(gutter(1), (18.0, 18.0));
    assert_eq!(gutter(7), (18.0, 7.0 * 18.0));
    let (step, width) = gutter(14);
    assert!(step < 18.0 && (width - 7.0 * 18.0).abs() < 0.01);
    assert!(gutter(400).0 >= 6.0);
}

#[test]
fn selection_steps_clamp_at_both_ends() {
    assert_eq!(step_row(Some(3), 1, 5), Some(4));
    assert_eq!(step_row(Some(4), 1, 5), Some(4));
    assert_eq!(step_row(Some(1), -12, 5), Some(0));
    assert_eq!(step_row(Some(1), 12, 5), Some(4));
    assert_eq!(step_row(None, 1, 5), Some(0));
    assert_eq!(step_row(None, -1, 5), Some(4));
    assert_eq!(step_row(Some(0), 1, 0), None);
}

#[test]
fn tool_rows_are_shorter_with_a_gap_between_cards() {
    assert_eq!(row_height(RowClass::Tool), 28.0);
    assert_eq!(row_height(RowClass::Assistant), 38.0);
    assert_eq!(row_height(RowClass::User), 38.0);
    assert_eq!(row_slot(RowClass::Tool), row_height(RowClass::Tool) + 5.0);
}

#[test]
fn visible_rows_come_from_the_prefix_sums() {
    // Three message slots (43 each) then a tool slot (33).
    let offsets = vec![0.0, 43.0, 86.0, 129.0, 162.0];
    assert_eq!(visible_range(&offsets, 0.0, 50.0), (0, 3));
    assert_eq!(visible_range(&offsets, 44.0, 90.0), (1, 4));
    assert_eq!(visible_range(&offsets, 130.0, 200.0), (3, 4));
    assert_eq!(visible_range(&offsets, 500.0, 600.0), (4, 4));
    assert_eq!(visible_range(&[0.0], 0.0, 50.0), (0, 0));
}

/// A chain of `n` alternating user / assistant nodes.
fn chain(n: usize) -> SessionTree {
    let nodes: Vec<Arc<deck_core::tree::TreeNode>> = (0..n)
        .map(|i| {
            Arc::new(deck_core::tree::TreeNode {
                id: format!("n{i}"),
                parent: i.checked_sub(1).map(|p| format!("n{p}")),
                kind: if i % 2 == 0 {
                    NodeKind::User
                } else {
                    NodeKind::Assistant
                },
                timestamp: None,
                text: String::new(),
                has_text: true,
                stop_reason: None,
                active_leaf: None,
                cost_before: Default::default(),
                search_text: String::new(),
                attribution: None,
                user_request: i % 2 == 0,
                tool_name: None,
                line: None,
            })
        })
        .collect();
    SessionTree {
        index: nodes
            .iter()
            .enumerate()
            .map(|(i, n)| (Arc::from(n.id.as_str()), i))
            .collect(),
        children: (0..n)
            .map(|i| Arc::new(if i + 1 < n { vec![i + 1] } else { Vec::new() }))
            .collect(),
        roots: vec![0],
        nodes,
        ..SessionTree::default()
    }
}

#[test]
fn page_keys_move_by_the_visible_row_count_and_clamp() {
    let t = chain(30);
    let l = tree_layout::build(&t, Some(29), Filter::Conversation);
    let go = |cur, mv| move_target(&t, &l, Some(cur), mv, 7);
    assert_eq!(go(10, Move::Page(1)), Some(17));
    assert_eq!(go(10, Move::Page(-1)), Some(3));
    assert_eq!(go(25, Move::Page(1)), Some(29));
    assert_eq!(go(2, Move::Page(-1)), Some(0));
    assert_eq!(go(10, Move::Step(1)), Some(11));
    assert_eq!(go(10, Move::Home), Some(0));
    assert_eq!(go(10, Move::End), Some(29));
    // A list that has not been measured (page 0) still moves by one row.
    assert_eq!(move_target(&t, &l, Some(10), Move::Page(1), 0), Some(11));
    // Jumps need a selection.
    assert_eq!(
        move_target(&t, &l, None, Move::Turn { forward: true }, 7),
        None
    );
    assert_eq!(go(10, Move::Turn { forward: true }), Some(11));
    assert_eq!(go(10, Move::Branch { forward: true }), None);
}

#[test]
fn going_to_the_current_leaf_says_so_and_a_blocked_session_says_why() {
    let t = chain(3);
    let l = tree_layout::build(&t, Some(2), Filter::Conversation);
    let input = |navigate| TreeInput {
        navigate,
        ..plain_input()
    };
    assert_eq!(
        go_blocked(&l, &input(Ok(())), 2),
        Some("Already at this point")
    );
    // The leaf here is a user prompt: omp still says "Already at this point" for it, and
    // switches only for another entry.
    assert!(matches!(t.nodes[l.rows[2].node].kind, NodeKind::User));
    assert_eq!(go_blocked(&l, &input(Ok(())), 1), None);
    assert_eq!(
        go_blocked(&l, &input(Err("Busy")), 2),
        Some("Busy"),
        "the session's own reason wins"
    );
}

fn plain_input<'a>() -> TreeInput<'a> {
    TreeInput {
        tree: None,
        revision: 1,
        error: None,
        session: None,
        live_leaf: None,
        navigate: Ok(()),
        fork: Ok(()),
        summary_prompt: false,
        label: Ok(()),
        reanswer: Ok(()),
        busy: None,
        summarizing: false,
        now: 0,
    }
}

#[test]
fn go_here_asks_about_a_summary_only_when_omp_does_and_shift_enter_skips_the_question() {
    use BranchSummary::*;
    assert_eq!(go_plan(false, false), GoPlan::Now(None));
    assert_eq!(go_plan(true, false), GoPlan::Ask);
    assert_eq!(go_plan(false, true), GoPlan::Now(Summarize));
    assert_eq!(go_plan(true, true), GoPlan::Now(Summarize));
}

#[test]
fn the_summary_answer_maps_to_what_is_sent() {
    assert_eq!(branch_summary(SummaryChoice::None, ""), BranchSummary::None);
    assert_eq!(
        branch_summary(SummaryChoice::Summarize, ""),
        BranchSummary::Summarize
    );
    assert_eq!(
        branch_summary(
            SummaryChoice::Custom,
            "  
 "
        ),
        BranchSummary::Summarize
    );
    assert_eq!(
        branch_summary(
            SummaryChoice::Custom,
            "  focus on the tests 
"
        ),
        BranchSummary::Custom("focus on the tests".to_owned())
    );
    // The arrow keys stop at both ends.
    assert_eq!(SummaryChoice::None.step(-1), SummaryChoice::None);
    assert_eq!(SummaryChoice::None.step(1), SummaryChoice::Summarize);
    assert_eq!(SummaryChoice::Custom.step(1), SummaryChoice::Custom);
}

#[test]
fn label_edit_states() {
    assert_eq!(label_end("", "  "), LabelEnd::Unchanged);
    assert_eq!(
        label_end("", " tag "),
        LabelEnd::Set(Some("tag".to_owned()))
    );
    assert_eq!(label_end("tag", "tag "), LabelEnd::Unchanged);
    assert_eq!(label_end("tag", ""), LabelEnd::Set(None));
}

#[test]
fn re_answer_is_offered_only_on_an_ask_result_and_needs_a_live_idle_tab() {
    let mut t = chain(3);
    {
        let n = Arc::make_mut(&mut t.nodes[1]);
        n.kind = NodeKind::ToolResult;
        n.text = "[ask: {\"questions\":[…]}]".to_owned();
        n.tool_name = Some("ask".to_owned());
    }
    let l = tree_layout::build(&t, Some(2), Filter::All);
    let live = plain_input();
    // Row 0 is a prompt, row 1 the ask result.
    assert!(reanswer_blocked(&t, &l, &live, 0).is_some());
    assert_eq!(reanswer_blocked(&t, &l, &live, 1), None);
    let mut off = plain_input();
    off.reanswer = Err("omp is busy — wait for it to finish");
    assert_eq!(
        reanswer_blocked(&t, &l, &off, 1),
        Some("omp is busy — wait for it to finish")
    );
}

#[test]
fn the_nearest_match_is_the_selection_itself_then_the_next_one_then_the_first() {
    let rows = [false, true, false, true, false];
    assert_eq!(nearest_match(&rows, Some(1)), Some(1));
    assert_eq!(nearest_match(&rows, Some(2)), Some(3));
    assert_eq!(
        nearest_match(&rows, Some(4)),
        Some(1),
        "nothing after it: the first"
    );
    assert_eq!(nearest_match(&rows, None), Some(1));
    assert_eq!(nearest_match(&[false, false], Some(0)), None);
}

#[test]
fn moves_skip_the_rows_a_query_excludes_and_stop_at_the_ends() {
    let rows = [false, true, false, true, true, false];
    let go = |cur, mv| match_target(&rows, cur, mv, 2);
    assert_eq!(go(Some(1), Move::Step(1)), Some(3));
    assert_eq!(go(Some(3), Move::Step(1)), Some(4));
    assert_eq!(go(Some(4), Move::Step(1)), Some(4), "no match below");
    assert_eq!(go(Some(3), Move::Step(-1)), Some(1));
    assert_eq!(go(Some(1), Move::Step(-1)), Some(1), "no match above");
    // From an excluded row the first step lands on the neighbouring match.
    assert_eq!(go(Some(2), Move::Step(1)), Some(3));
    assert_eq!(go(Some(2), Move::Step(-1)), Some(1));
    assert_eq!(go(Some(0), Move::Step(-1)), Some(1));
    // A page walks that many matches; the ends are the first and last match.
    assert_eq!(go(Some(1), Move::Page(1)), Some(4));
    assert_eq!(go(Some(4), Move::Page(-1)), Some(1));
    assert_eq!(go(Some(3), Move::Home), Some(1));
    assert_eq!(go(Some(3), Move::End), Some(4));
    assert_eq!(go(None, Move::Step(1)), Some(1));
    assert_eq!(go(None, Move::Step(-1)), Some(4));
    // Jumps are not list walks; nothing matching means no move at all.
    assert_eq!(go(Some(1), Move::Turn { forward: true }), None);
    assert_eq!(
        match_target(&[false, false], Some(0), Move::Step(1), 2),
        None
    );
}

#[test]
fn counts_get_thousands_separators() {
    assert_eq!(fmt_count(0), "0");
    assert_eq!(fmt_count(999), "999");
    assert_eq!(fmt_count(1_000), "1,000");
    assert_eq!(fmt_count(22_691), "22,691");
    assert_eq!(fmt_count(1_234_567), "1,234,567");
}

#[test]
fn long_labels_are_clipped_with_an_ellipsis() {
    assert_eq!(clip("short", 24), "short");
    assert_eq!(clip("abcdefghij", 5), "abcd…");
}
