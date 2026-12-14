//! The preview pane of the tree window: what the selected entry holds, read from the session
//! file by the desktop's preview store, and the actions on it.

use deck_core::agents::TranscriptItem as Item;
use desktop::trails::{
    PreviewData, RowClass, RowGates, TrailsInput, TreeInput, clip, clock, cost_amount, entry_title,
    parse_iso, short_id,
};
use gpui::{prelude::*, *};

use super::{Deck, Open, badge};
use crate::chrome::{
    BLUE, GOLD, INK, LINE, MUTED, PANEL, TEAL, button, column, heading, icon, ink as rgb, label,
    row,
};

/// Bodies are cut here when drawn: the reading area is for reading, Copy has the whole text.
const BODY_CHARS: usize = 24_000;
const DANGER: u32 = 0xff8e9e;

/// Shown when nothing is selected or nothing is loaded yet.
fn empty(text: &'static str, width: f32) -> Div {
    column()
        .w(px(width))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .p_6()
        .child(label(text))
}

pub(super) fn pane(
    open: &Open,
    input: &TrailsInput,
    view: &TreeInput<'_>,
    width: f32,
    cx: &Context<Deck>,
) -> Div {
    let (Some(tree), Some(layout)) = (input.tree.as_deref(), open.state.layout()) else {
        return empty("Nothing to preview yet", width);
    };
    let Some(r) = open.state.selected_row(tree) else {
        return empty("Select an entry to read it", width);
    };
    let tree_row = &layout.rows[r];
    let node = &tree.nodes[tree_row.node];
    let data = open.state.preview(&node.id);
    let gates = open.state.row_gates(view, r);
    let tag = tree.labels.get(&node.id).filter(|l| !l.is_empty());

    let head = row()
        .flex_shrink_0()
        .gap_2()
        .child(icon(class_glyph(tree_row.class)).text_color(rgb(BLUE)))
        .child(heading(entry_title(node)).min_w_0())
        .when_some(tag, |h, l| {
            h.child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .flex_shrink_0()
                    .px_2()
                    .rounded_md()
                    .border_1()
                    .border_color(rgb(GOLD))
                    .text_size(px(11.))
                    .text_color(rgb(GOLD))
                    .child(icon("\u{e060}").text_size(px(11.)))
                    .child(clip(l, 28)),
            )
        })
        .when(tree_row.is_leaf, |h| {
            h.child(badge("you are here".to_owned(), TEAL))
        });

    let time = node.timestamp.as_deref().and_then(parse_iso).map(clock);
    let cost = (node.cost_before.total > 0. || node.cost_before.incomplete)
        .then(|| cost_amount(node.cost_before));
    let model = data.and_then(PreviewData::model).map(str::to_owned);
    let meta = row()
        .flex_shrink_0()
        .flex_wrap()
        .gap_3()
        .text_size(px(11.))
        .when_some(time, |m, t| m.child(fact("Time", t)))
        .when_some(cost, |m, c| m.child(fact("Cost before", c)))
        .when_some(model, |m, v| m.child(fact("Model", v)))
        .child(
            button(("trails-id", r))
                .px_1()
                .py_0()
                .text_size(px(11.))
                .child(label("Entry"))
                .child(
                    div()
                        .font_family("JetBrains Mono")
                        .text_color(rgb(INK))
                        .child(short_id(&node.id)),
                )
                .child(icon("\u{e09e}").text_size(px(11.)))
                .on_click(cx.listener(move |d, _, _, cx| d.trails_copy_id(r, cx))),
        );

    let reading = column()
        .id("trails-reading")
        .flex_1()
        .min_h_0()
        .gap_2()
        .overflow_y_scroll()
        .track_scroll(&open.reading)
        .children(reading_body(
            open,
            node.line.is_some(),
            &node.text,
            data,
            cx,
        ));

    column()
        .w(px(width))
        .flex_shrink_0()
        .min_h_0()
        .p_3()
        .gap_2()
        .child(head)
        .child(meta)
        .child(reading)
        .child(actions(r, gates.as_ref(), cx))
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

/// A key / value pair of the meta row: the key muted, the value plain.
fn fact(key: &'static str, value: String) -> Div {
    row()
        .gap_1()
        .child(label(key).text_size(px(11.)))
        .child(div().text_color(rgb(INK)).child(value))
}

/// The cards of the entry, or the state that stands in for them.
fn reading_body(
    open: &Open,
    has_line: bool,
    row_text: &str,
    data: Option<&PreviewData>,
    cx: &Context<Deck>,
) -> Vec<Div> {
    let plain = |text: &str| {
        column()
            .p_3()
            .rounded_lg()
            .border_1()
            .border_color(rgb(LINE))
            .bg(rgb(PANEL))
            .whitespace_normal()
            .child(clip(text, BODY_CHARS))
    };
    let note = |text: &'static str, color: u32| {
        div()
            .px_3()
            .py_1()
            .text_size(px(11.))
            .text_color(rgb(color))
            .child(text)
    };
    let Some(data) = data else {
        let mut out = vec![plain(row_text)];
        out.push(if !has_line {
            note(
                "Full content needs the updated OmpDeck gateway — restart OmpDeck.",
                GOLD,
            )
        } else {
            note("Reading the entry…", MUTED)
        });
        return out;
    };
    if let Some(error) = &data.error {
        return vec![
            plain(&data.row_text),
            div()
                .px_3()
                .py_1()
                .text_size(px(11.))
                .text_color(rgb(DANGER))
                .child(format!("The entry could not be read: {error}")),
        ];
    }
    if data.items.is_empty() {
        return vec![plain(&data.row_text)];
    }
    let mut out: Vec<Div> = data
        .items
        .iter()
        .enumerate()
        .map(|(i, item)| item_card(i, item, open.expanded.contains(&i), cx))
        .collect();
    if data.truncated {
        out.push(note(
            "This entry is longer than the preview: the rest is cut.",
            MUTED,
        ));
    }
    out
}

/// Title, body, accent and whether the card starts collapsed, as the chat transcript shows each
/// kind of item.
fn item_look(item: &Item) -> (String, &str, u32, bool) {
    match item {
        Item::User {
            text,
            from_agent,
            images,
            ..
        } => (
            if *from_agent {
                "Agent".to_owned()
            } else if images.is_empty() {
                "You".to_owned()
            } else {
                format!("You · {} images", images.len())
            },
            text.as_str(),
            if *from_agent { GOLD } else { BLUE },
            false,
        ),
        Item::Assistant { text, model, .. } => (
            model
                .as_ref()
                .map_or_else(|| "omp".to_owned(), |m| format!("omp   /   {m}")),
            text.as_str(),
            TEAL,
            false,
        ),
        Item::ToolCall {
            name,
            args,
            intent,
            summary,
            ..
        } => (
            format!("{name}   ·   {}", intent.as_ref().unwrap_or(summary)),
            args.as_str(),
            BLUE,
            true,
        ),
        Item::ToolResult {
            name,
            text,
            is_error,
            truncated,
            ..
        } => (
            format!(
                "{name}   /   {}{}",
                if *is_error { "Error" } else { "Result" },
                if *truncated { " · truncated" } else { "" }
            ),
            text.as_str(),
            if *is_error { DANGER } else { TEAL },
            true,
        ),
        Item::Thinking { text } => ("Thinking".to_owned(), text.as_str(), MUTED, true),
        Item::Irc {
            text, agent, from, ..
        } => (
            format!(
                "irc   /   {}",
                agent
                    .as_ref()
                    .or(from.as_ref())
                    .map_or("Agent", String::as_str)
            ),
            text.as_str(),
            GOLD,
            false,
        ),
        Item::Notice { kind, text } => (kind.clone(), text.as_str(), MUTED, false),
        Item::Compaction { summary, .. } => {
            ("Compaction".to_owned(), summary.as_str(), MUTED, true)
        }
        Item::Error { message } => ("Error".to_owned(), message.as_str(), DANGER, false),
        Item::Exit { reason } => ("Exited".to_owned(), reason.as_str(), MUTED, false),
        Item::ModelChange { model } => ("Model".to_owned(), model.as_str(), MUTED, false),
    }
}

/// One collapsible card of the entry. Tool calls, results, thinking and compactions start
/// collapsed; `toggled` flips the card's default.
fn item_card(i: usize, item: &Item, toggled: bool, cx: &Context<Deck>) -> Div {
    let (title, body, color, folded) = item_look(item);
    let open = folded == toggled;
    let mono = matches!(item, Item::ToolCall { .. } | Item::ToolResult { .. });
    column()
        .flex_shrink_0()
        .rounded_lg()
        .border_1()
        .border_color(rgb(if color == GOLD { GOLD } else { LINE }))
        .bg(rgb(PANEL))
        .child(
            button(("trails-item", i))
                .w_full()
                .px_3()
                .py_1()
                .text_color(rgb(color))
                .child(icon(if open { "\u{e06d}" } else { "\u{e06f}" }).text_size(px(13.)))
                .child(heading(title).text_size(px(12.)).flex_1())
                .on_click(cx.listener(move |d, _, _, cx| d.trails_toggle_item(i, cx))),
        )
        .when(open && !body.is_empty(), |c| {
            c.child(
                div()
                    .px_3()
                    .pb_2()
                    .whitespace_normal()
                    .line_height(px(20.))
                    .text_size(px(if mono { 12. } else { 13. }))
                    .when(mono, |b| b.font_family("JetBrains Mono"))
                    .child(clip(body, BODY_CHARS)),
            )
        })
}

/// Go here, Summarize & go, Fork, Label, Re-answer and Copy. A refused one still answers a
/// click with the reason, like the keys.
fn actions(r: usize, gates: Option<&RowGates<'_>>, cx: &Context<Deck>) -> Div {
    let go_off = gates.is_some_and(|g| g.go.is_some());
    let fork_off = gates.is_some_and(|g| g.fork.is_some());
    let label_off = gates.is_some_and(|g| g.label.is_some());
    let ask = gates.is_some_and(|g| g.ask);
    let re_off = gates.is_some_and(|g| g.reanswer.is_some());
    let act = |id: &'static str, glyph: &'static str, text: &'static str, off: bool| {
        button((id, r))
            .gap_1()
            .shadow_sm()
            .border_color(rgb(LINE))
            .when(off, |b| b.opacity(0.45))
            .child(icon(glyph).text_size(px(13.)))
            .child(text)
    };
    row()
        .flex_shrink_0()
        .flex_wrap()
        .gap_1()
        .pt_2()
        .border_t_1()
        .border_color(rgb(LINE))
        .child(
            act("pv-go", "\u{e049}", "Go here", go_off)
                .text_color(rgb(TEAL))
                .on_click(cx.listener(move |d, _, _, cx| d.trails_go(r, false, cx))),
        )
        .child(
            act("pv-sum", "\u{e45f}", "Summarize & go", go_off)
                .on_click(cx.listener(move |d, _, _, cx| d.trails_go(r, true, cx))),
        )
        .child(
            act("pv-fork", "\u{e28d}", "Fork", fork_off)
                .on_click(cx.listener(move |d, _, _, cx| d.trails_fork(r, cx))),
        )
        .child(
            act("pv-label", "\u{e1f9}", "Label", label_off)
                .on_click(cx.listener(move |d, _, window, cx| d.trails_label(r, window, cx))),
        )
        .when(ask, |a| {
            a.child(
                act("pv-re", "\u{e148}", "Re-answer", re_off)
                    .text_color(rgb(GOLD))
                    .on_click(cx.listener(move |d, _, _, cx| d.trails_reanswer(r, cx))),
            )
        })
        .child(
            act("pv-copy", "\u{e09e}", "Copy", false)
                .on_click(cx.listener(move |d, _, _, cx| d.trails_copy(r, cx))),
        )
}
