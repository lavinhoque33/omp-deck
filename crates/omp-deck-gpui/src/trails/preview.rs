//! The selected history entry and same-session or new-session actions on it.

use desktop::trails::{
    PreviewData, Row, RowClass, RowGates, TrailsInput, TreeInput, clip, clock, cost_amount,
    entry_title, parse_iso, short_id,
};
use gpui::{prelude::*, *};

use super::{Deck, Open, badge};
use crate::chrome::{
    BLUE, GOLD, INK, LINE, MUTED, PANEL, TEAL, button, column, heading, icon, ink as rgb, label,
    row,
};
use crate::inventory::tip;

const DANGER: u32 = 0xff8e9e;

/// The source can advance from a tree snippet to the real entry without the preview being
/// rebuilt every frame. While the selected id is unchanged, the shared item allocation is the
/// identity of the loaded content.
pub(super) fn sync(open: &mut Open, input: &TrailsInput) {
    let selected = input.tree.as_deref().and_then(|tree| {
        let index = open.state.selected_row(tree)?;
        let layout = open.state.layout()?;
        tree.nodes.get(layout.rows.get(index)?.node)
    });
    let id = selected.map(|node| node.id.as_str());
    let changed = id != open.shown.as_deref();
    if changed {
        open.shown = id.map(str::to_owned);
    }
    let data = id.and_then(|id| open.state.preview(id));
    let items = data.filter(|d| !d.items.is_empty()).map(|d| &d.items);
    let fallback = data
        .map(|d| d.row_text.as_str())
        .or_else(|| selected.map(|n| n.text.as_str()));
    open.history
        .show(changed, items, fallback.unwrap_or_default());
}

pub(super) fn move_title(row: &Row) -> &'static str {
    if row.is_leaf {
        "At current entry"
    } else if row.on_path {
        "Rewind here"
    } else {
        "Switch branch"
    }
}

pub(super) fn move_hint(row: &Row) -> &'static str {
    if row.on_path {
        "Move this session back to this point. Later entries stay in history."
    } else {
        "Move this session to the selected point on another branch."
    }
}

pub(super) fn fork_hint(row: &Row) -> &'static str {
    if row.class == RowClass::User {
        "Create a new session before this prompt. This session stays where it is."
    } else {
        "Create a new session from this entry. This session stays where it is."
    }
}

pub(super) fn pane(
    open: &Open,
    input: &TrailsInput,
    view: &TreeInput<'_>,
    window: &Window,
    cx: &Context<Deck>,
) -> Div {
    let focus = open.preview_focus.clone();
    let focused = focus.is_focused(window);
    let frame = column()
        .flex_shrink_0()
        .min_w_0()
        .min_h_0()
        .overflow_hidden()
        .rounded_lg()
        .border_1()
        .border_color(rgb(if focused { BLUE } else { 0x527fab }))
        .bg(rgb(0x0e1724))
        .track_focus(&focus)
        .on_mouse_down(MouseButton::Left, move |_, w, cx| {
            if !w.default_prevented() {
                focus.focus(w, cx);
            }
            cx.stop_propagation();
        });
    let selected = input.tree.as_deref().and_then(|tree| {
        let index = open.state.selected_row(tree)?;
        let branch = &open.state.layout()?.rows[index];
        Some((tree, index, branch, &tree.nodes[branch.node]))
    });
    let Some((tree, index, branch, node)) = selected else {
        return frame.child(eyebrow("ENTRY PREVIEW")).child(
            column()
                .flex_1()
                .items_center()
                .justify_center()
                .p_4()
                .child(
                label(
                    "Select an entry in the graph to read it. Selection does not move the session.",
                )
                .whitespace_normal(),
            ),
        );
    };
    let data = open.state.preview(&node.id);
    let gates = open.state.row_gates(view, index);
    let tag = tree.labels.get(&node.id).filter(|l| !l.is_empty());
    let title = column()
        .flex_1()
        .min_w_0()
        .child(eyebrow("ENTRY PREVIEW"))
        .child(
            row()
                .min_w_0()
                .gap_2()
                .child(icon(class_glyph(branch.class)).text_color(rgb(BLUE)))
                .child(heading(entry_title(node)).min_w_0().truncate()),
        );
    let head = row()
        .gap_2()
        .child(title)
        .when_some(tag, |h, name| h.child(badge(clip(name, 24), GOLD)))
        .child(if branch.is_leaf {
            badge("● Current position".into(), TEAL)
        } else if branch.on_path {
            badge("Active branch".into(), BLUE)
        } else {
            badge("Other branch".into(), super::graph::lane_color(branch.lane))
        });
    let time = node.timestamp.as_deref().and_then(parse_iso).map(clock);
    let cost = (node.cost_before.total > 0. || node.cost_before.incomplete)
        .then(|| cost_amount(node.cost_before));
    let model = data.and_then(PreviewData::model);
    let meta = row()
        .flex_wrap()
        .gap_x_3()
        .gap_y_1()
        .text_size(rems(0.76))
        .when_some(time, |m, t| m.child(fact("Time", t)))
        .when_some(cost, |m, c| m.child(fact("Cost before", c)))
        .when_some(model, |m, v| m.child(fact("Model", v.to_owned())))
        .child(
            button(("trails-id", index))
                .px_1()
                .py_0()
                .text_size(rems(0.76))
                .child(label("Entry"))
                .child(
                    div()
                        .font_family("JetBrains Mono")
                        .text_color(rgb(INK))
                        .child(short_id(&node.id)),
                )
                .child(icon("\u{e09e}").text_size(px(11.)))
                .tooltip(tip("Copy entry ID"))
                .on_click(cx.listener(move |d, _, _, cx| d.trails_copy_id(index, cx))),
        )
        .when(!open.history.is_empty(), |m| {
            m.child(
                crate::chrome::raised_button("history-select-all")
                    .px_1()
                    .py_0()
                    .text_size(rems(0.76))
                    .child("Select all text")
                    .tooltip(tip(
                        "Select the entire preview, including text offscreen (Ctrl+A).",
                    ))
                    .on_click(cx.listener(|d, _, _, cx| {
                        if let Some(open) = d.trails.open.as_mut()
                            && open.history.select_all()
                        {
                            cx.notify();
                        }
                    })),
            )
        });
    let notice = if let Some(d) = data {
        if let Some(error) = &d.error {
            Some((format!("Could not read the full entry: {error}"), DANGER))
        } else if d.truncated {
            Some((
                "The source entry exceeds the session file reader’s size limit.".into(),
                GOLD,
            ))
        } else {
            None
        }
    } else if node.line.is_none() {
        Some((
            "Full content needs an updated OmpDeck gateway. Restart OmpDeck.".into(),
            GOLD,
        ))
    } else if open.state.preview_gave_up(&node.id) {
        Some((
            "The session file changed while reading this entry.".into(),
            GOLD,
        ))
    } else if open.state.preview_loading(&node.id) {
        Some(("Reading the full entry…".into(), MUTED))
    } else {
        Some(("Waiting for the session index to refresh…".into(), MUTED))
    };
    let reading = column()
        .flex_1()
        .min_h_0()
        .overflow_hidden()
        .bg(rgb(0x09111d))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|d, event: &MouseDownEvent, _, cx| {
                if !event.modifiers.shift
                    && let Some(open) = d.trails.open.as_mut()
                    && open.history.selection.clear()
                {
                    cx.notify();
                }
            }),
        )
        .child(if open.history.is_empty() {
            div()
                .p_3()
                .child(label("No recorded text for this entry."))
                .into_any()
        } else {
            open.history.render(input, cx).into_any_element()
        });
    frame
        .child(
            column()
                .flex_shrink_0()
                .px_3()
                .py_2()
                .gap_1()
                .bg(rgb(PANEL))
                .border_b_1()
                .border_color(rgb(LINE))
                .child(head)
                .child(meta),
        )
        .when_some(notice, |p, (text, color)| {
            p.child(
                label(text)
                    .flex_shrink_0()
                    .px_3()
                    .py_1()
                    .text_color(rgb(color)),
            )
        })
        .child(reading)
        .child(actions(
            index,
            branch,
            gates.as_ref(),
            open.history.selection.selected(),
            cx,
        ))
}

fn eyebrow(text: &'static str) -> Div {
    div()
        .text_size(rems(0.67))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(MUTED))
        .child(text)
}

fn class_glyph(class: RowClass) -> &'static str {
    match class {
        RowClass::User => "\u{e19f}",
        RowClass::Assistant => "\u{e412}",
        RowClass::Tool => "\u{e1b1}",
        RowClass::Compaction => "\u{e43c}",
        RowClass::Summary => "\u{e45f}",
        RowClass::Other => "\u{e408}",
    }
}

fn fact(key: &'static str, value: String) -> Div {
    row()
        .min_w_0()
        .gap_1()
        .child(label(key))
        .child(div().truncate().text_color(rgb(INK)).child(value))
}

fn actions(
    index: usize,
    branch: &Row,
    gates: Option<&RowGates<'_>>,
    selected: bool,
    cx: &Context<Deck>,
) -> Div {
    let go = gates.and_then(|g| g.go);
    let fork = gates.and_then(|g| g.fork);
    let label_gate = gates.and_then(|g| g.label);
    let ask = gates.is_some_and(|g| g.ask);
    let reanswer = gates.and_then(|g| g.reanswer);
    let act = |id: &'static str,
               glyph: &'static str,
               text: &'static str,
               why: Option<&str>,
               hint: &str| {
        button((id, index))
            .flex_shrink_0()
            .gap_1()
            .text_size(rems(0.8))
            .when(why.is_some(), |b| b.opacity(0.58))
            .tooltip(tip(why.unwrap_or(hint)))
            .child(icon(glyph).text_size(px(12.)))
            .child(text)
    };
    row()
        .flex_shrink_0()
        .flex_wrap()
        .gap_1()
        .px_2()
        .py_2()
        .bg(rgb(PANEL))
        .border_t_1()
        .border_color(rgb(LINE))
        .child(
            act(
                "pv-go",
                "\u{e049}",
                move_title(branch),
                go,
                move_hint(branch),
            )
            .border_color(rgb(TEAL))
            .text_color(rgb(TEAL))
            .on_click(cx.listener(move |d, _, _, cx| d.trails_go(index, false, cx))),
        )
        .child(
            act(
                "pv-sum",
                "\u{e45f}",
                "Summarize & move",
                go,
                "Summarize the current branch before moving this session.",
            )
            .on_click(cx.listener(move |d, _, _, cx| d.trails_go(index, true, cx))),
        )
        .child(
            act(
                "pv-fork",
                "\u{e28d}",
                "Fork new session",
                fork,
                fork_hint(branch),
            )
            .text_color(rgb(BLUE))
            .on_click(cx.listener(move |d, _, _, cx| d.trails_fork(index, cx))),
        )
        .child(
            act(
                "pv-label",
                "\u{e1f9}",
                "Label",
                label_gate,
                "Add or edit the entry label.",
            )
            .on_click(cx.listener(move |d, _, w, cx| d.trails_label(index, w, cx))),
        )
        .when(ask, |a| {
            a.child(
                act(
                    "pv-re",
                    "\u{e148}",
                    "Re-answer",
                    reanswer,
                    "Answer this question again in the session.",
                )
                .text_color(rgb(GOLD))
                .on_click(cx.listener(move |d, _, _, cx| d.trails_reanswer(index, cx))),
            )
        })
        .child(if selected {
            act(
                "pv-copy-selection",
                "\u{e09e}",
                "Copy selection",
                None,
                "Copy the highlighted text (Ctrl+C).",
            )
            .on_click(cx.listener(|d, _, _, cx| d.trails_reader_copy(cx)))
        } else {
            act(
                "pv-copy",
                "\u{e09e}",
                "Copy entry",
                None,
                "Copy the stored entry text.",
            )
            .on_click(cx.listener(move |d, _, _, cx| d.trails_copy(index, cx)))
        })
}
