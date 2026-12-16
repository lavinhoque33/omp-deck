//! The list of the tree window: the branch graph painted in the gutter and one card per row on
//! the right. Rows have two heights (messages, tool results), so the list lays itself out from
//! the prefix sums of [`TrailsState::offsets`] and builds only the rows in view.

use deck_core::tree::SessionTree;
use desktop::trails::{
    CARD_GAP, CARD_PAD, Layout, PAD_L, RowClass, RowGates, TOOL_INDENT, TrailsInput, TreeInput,
    Want, age, clip, gutter, highlight_spans, kind_name, row_height, visible_range,
};
use gpui::{prelude::*, *};

use super::{Deck, Open, preview};
use crate::chrome::{
    BLUE, GOLD, INK, LINE, MUTED, PANEL, SELECT, TEAL, button, column, icon, ink as rgb, label,
};

/// A typical slot (message card plus gap): turns a viewport height into a page.
pub(super) const SLOT_AVG: f32 = 43.;
/// Rows built beyond the viewport on both sides.
const OVERSCAN: f32 = 240.;
/// Space right of the cards.
const RIGHT_PAD: f32 = 12.;
/// Width of the hover buttons of a row, and of the right-click menu.
const MENU_W: f32 = 210.;
const MENU_ITEM_H: f32 = 28.;
/// Violet of the branches off the active path.
const VIOLET: u32 = 0xa98bff;
const LANES: [u32; 6] = [VIOLET, 0xff8eb4, GOLD, 0x6cc8ff, 0x9bd36c, 0xffb885];

pub(super) fn lane_color(lane: u16) -> u32 {
    LANES[usize::from(lane) % LANES.len()]
}

fn with_alpha(token: u32, alpha: f32) -> Rgba {
    let mut c = rgb(token);
    c.a = alpha;
    c
}

/// Runs the pending scroll request once the list has been measured: the leaf centered, or the
/// selected row brought into view.
pub(super) fn settle(open: &mut Open) {
    let want = open.state.take_want();
    if want != Want::None {
        open.want = want;
    }
    if open.want == Want::None {
        return;
    }
    let vh = f32::from(open.scroll.bounds().size.height);
    if vh < 1. {
        return;
    }
    let target = {
        let Some(layout) = open.state.layout() else {
            open.want = Want::None;
            return;
        };
        let row = match open.want {
            Want::Leaf => layout.leaf_row,
            _ => open
                .tree
                .as_deref()
                .and_then(|tree| open.state.selected_row(tree)),
        };
        row.map(|r| (open.state.offsets()[r], row_height(layout.rows[r].class)))
    };
    let Some((t, h)) = target else {
        open.want = Want::None;
        return;
    };
    let total = open.state.offsets().last().copied().unwrap_or(0.);
    let top = -f32::from(open.scroll.offset().y);
    let next = match open.want {
        Want::Leaf => t + h / 2. - vh / 2.,
        _ if t < top + 6. => t - 6.,
        _ if t + h > top + vh - 6. => t + h - vh + 6.,
        _ => top,
    }
    .clamp(0., (total - vh).max(0.));
    open.scroll.set_offset(point(px(0.), px(-next)));
    open.want = Want::None;
}

/// One branch line of the graph, in coordinates of the list content.
struct Edge {
    from: (f32, f32),
    to: (f32, f32),
    width: f32,
    color: Rgba,
}

/// One node marker.
struct Node {
    at: (f32, f32),
    on_path: bool,
    is_leaf: bool,
    fork: bool,
    color: Rgba,
}

/// The visible rows' edges: branches off the active path first, so the path draws on top.
fn edges(layout: &Layout, offsets: &[f32], step: f32, first: usize, last: usize) -> Vec<Edge> {
    let x = |lane: u16| PAD_L + (f32::from(lane) + 0.5) * step;
    let y = |r: usize| offsets[r] + row_height(layout.rows[r].class) / 2.;
    let from = first.saturating_sub(1);
    let mut rows: Vec<usize> = (from..last).collect();
    // Long edges whose child row lies below the window but whose span crosses it.
    for &r in &layout.long_edges {
        let r = r as usize;
        if (from..last).contains(&r) {
            continue;
        }
        if let Some(parent) = layout.rows[r].parent
            && (parent as usize) < last
            && r >= from
        {
            rows.push(r);
        }
    }
    let path = rgb(BLUE);
    let mut out = Vec::with_capacity(rows.len());
    for pass in [false, true] {
        for &r in &rows {
            let row = &layout.rows[r];
            if row.on_path != pass {
                continue;
            }
            let Some(parent) = row.parent else {
                continue;
            };
            let p = parent as usize;
            out.push(Edge {
                from: (x(layout.rows[p].lane), y(p)),
                to: (x(row.lane), y(r)),
                width: if pass { 3.5 } else { 2.6 },
                color: if pass {
                    path
                } else {
                    with_alpha(lane_color(row.lane), 0.91)
                },
            });
        }
    }
    out
}

fn nodes(layout: &Layout, offsets: &[f32], step: f32, first: usize, last: usize) -> Vec<Node> {
    (first..last)
        .map(|r| {
            let row = &layout.rows[r];
            Node {
                at: (
                    PAD_L + (f32::from(row.lane) + 0.5) * step,
                    offsets[r] + row_height(row.class) / 2.,
                ),
                on_path: row.on_path,
                is_leaf: row.is_leaf,
                fork: row.children > 1,
                color: rgb(lane_color(row.lane)),
            }
        })
        .collect()
}

fn circle(window: &mut Window, at: Point<Pixels>, radius: f32, fill: Rgba) {
    window.paint_quad(quad(
        Bounds::centered_at(at, size(px(radius * 2.), px(radius * 2.))),
        px(radius),
        fill,
        px(0.),
        transparent_black(),
        BorderStyle::default(),
    ));
}

fn ring(window: &mut Window, at: Point<Pixels>, radius: f32, width: f32, color: Rgba) {
    window.paint_quad(quad(
        Bounds::centered_at(at, size(px(radius * 2.), px(radius * 2.))),
        px(radius),
        transparent_black(),
        px(width),
        color,
        BorderStyle::default(),
    ));
}

/// Parent → child: straight within a lane, else an S-curve into the child's lane over the first
/// slot, then straight down to the child.
fn paint_edge(window: &mut Window, origin: Point<Pixels>, e: &Edge) {
    let at = |p: (f32, f32)| point(origin.x + px(p.0), origin.y + px(p.1));
    let mut path = PathBuilder::stroke(px(e.width));
    path.move_to(at(e.from));
    if (e.from.0 - e.to.0).abs() < 0.5 {
        path.line_to(at(e.to));
    } else {
        let end_y = (e.from.1 + (row_height(RowClass::Assistant) + CARD_GAP) / 2.).min(e.to.1);
        let h = end_y - e.from.1;
        path.cubic_bezier_to(
            at((e.to.0, end_y)),
            at((e.from.0, e.from.1 + h * 0.62)),
            at((e.to.0, end_y - h * 0.62)),
        );
        if e.to.1 > end_y {
            path.line_to(at(e.to));
        }
    }
    if let Ok(path) = path.build() {
        window.paint_path(path, e.color);
    }
}

fn paint_node(window: &mut Window, origin: Point<Pixels>, n: &Node, base: Rgba, accent: Rgba) {
    let at = point(origin.x + px(n.at.0), origin.y + px(n.at.1));
    if n.is_leaf {
        let current = rgb(TEAL);
        circle(window, at, 14., Rgba { a: 0.20, ..current });
        ring(window, at, 11., 1.8, current);
        circle(window, at, 7., base);
        circle(window, at, 5.5, current);
        circle(window, at, 2.1, base);
        return;
    }
    if n.fork {
        ring(
            window,
            at,
            8.5,
            1.4,
            Rgba {
                a: 0.8,
                ..rgb(VIOLET)
            },
        );
    }
    if n.on_path {
        circle(window, at, 6.2, base);
        circle(window, at, 4.6, accent);
        ring(window, at, 5.4, 1., Rgba { a: 0.55, ..accent });
    } else {
        circle(window, at, 6., base);
        circle(window, at, 4.4, n.color);
        ring(window, at, 5.2, 1., n.color);
        circle(window, at, 2.1, base);
    }
}

/// What every row card needs besides its own row.
struct Ctx<'a> {
    open: &'a Open,
    input: &'a TrailsInput,
    view: &'a TreeInput<'a>,
    tree: &'a SessionTree,
    layout: &'a Layout,
    offsets: &'a [f32],
    selected: Option<usize>,
    matches: Option<&'a [bool]>,
    card_x: f32,
}

/// The list: graph, cards, and the empty / error states.
pub(super) fn list(
    open: &Open,
    input: &TrailsInput,
    view: &TreeInput<'_>,
    cx: &Context<Deck>,
) -> Div {
    let frame = column()
        .flex_1()
        .min_h_0()
        .min_w_0()
        .relative()
        .overflow_hidden()
        .rounded_lg()
        .border_1()
        .border_color(rgb(0x527fab))
        .bg(rgb(PANEL));
    let (Some(tree), Some(layout)) = (input.tree.as_deref(), open.state.layout()) else {
        return frame
            .items_center()
            .justify_center()
            .p_6()
            .child(match &input.error {
                Some(error) => label(format!("The tree could not be read: {error}"))
                    .text_color(rgb(0xff8e9e))
                    .whitespace_normal(),
                None => label("Reading the session…"),
            });
    };
    if layout.rows.is_empty() {
        return frame.items_center().justify_center().p_6().child(label(
            "Nothing in this session matches the filter. Pick another one above.",
        ));
    }
    let offsets = open.state.offsets();
    let total = offsets.last().copied().unwrap_or(0.);
    let measured = f32::from(open.scroll.bounds().size.height);
    let vh = if measured > 1. { measured } else { 640. };
    let top = (-f32::from(open.scroll.offset().y)).max(0.);
    let (first, last) = visible_range(offsets, top - OVERSCAN, top + vh + OVERSCAN);
    let (step, graph_w) = gutter(layout.lanes);
    let ctx = Ctx {
        open,
        input,
        view,
        tree,
        layout,
        offsets,
        selected: open.state.selected_row(tree),
        matches: open.state.matches(),
        card_x: PAD_L + graph_w + CARD_PAD,
    };

    let edge_list = edges(layout, offsets, step, first, last);
    let node_list = nodes(layout, offsets, step, first, last);
    let (base, accent) = (rgb(PANEL), rgb(BLUE));
    let graph = canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            for e in &edge_list {
                paint_edge(window, bounds.origin, e);
            }
            for n in &node_list {
                paint_node(window, bounds.origin, n, base, accent);
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full();

    let mut content = div().relative().w_full().h(px(total + 8.)).child(graph);
    for r in first..last {
        content = content.child(card(&ctx, r, cx));
    }
    frame
        .child(
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap_2()
                .px_3()
                .py_1()
                .border_b_1()
                .border_color(rgb(LINE))
                .bg(rgb(PANEL))
                .text_size(rems(0.7))
                .child(
                    div()
                        .flex_1()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(MUTED))
                        .child("BRANCH GRAPH"),
                )
                .child(legend(BLUE, "Active path"))
                .child(legend(VIOLET, "Other branches"))
                .child(legend(
                    TEAL,
                    if layout.leaf_row.is_some() {
                        "Current position"
                    } else {
                        "Current entry hidden"
                    },
                )),
        )
        .child(
            div()
                .id("trails-list")
                .flex_1()
                .min_h_0()
                .map(crate::scrollbar::vertical)
                .track_scroll(&open.scroll)
                .on_scroll(cx.listener(|_, _, _, cx| cx.notify()))
                .child(content),
        )
}

fn legend(color: u32, text: &'static str) -> Div {
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap_1()
        .text_color(rgb(MUTED))
        .child(div().size(px(7.)).rounded_full().bg(rgb(color)))
        .child(text)
}

fn snippet(source: &str, limit: usize) -> String {
    let mut out = String::new();
    let mut remaining = limit;
    for word in source.split_whitespace() {
        if !out.is_empty() && remaining > 0 {
            out.push(' ');
            remaining -= 1;
        }
        for c in word.chars() {
            if remaining == 0 {
                while out.ends_with(' ') {
                    out.pop();
                }
                out.push('…');
                return out;
            }
            remaining -= 1;
            out.push(c);
        }
    }
    out
}

/// Glyph and tint of a row class.
fn class_look(class: RowClass) -> (&'static str, u32) {
    match class {
        RowClass::User => ("\u{e19f}", BLUE),
        RowClass::Assistant => ("\u{e412}", TEAL),
        RowClass::Tool => ("\u{e1b1}", MUTED),
        RowClass::Compaction => ("\u{e43c}", GOLD),
        RowClass::Summary => ("\u{e45f}", GOLD),
        RowClass::Other => ("\u{e408}", MUTED),
    }
}

/// One row's card.
fn card(ctx: &Ctx<'_>, r: usize, cx: &Context<Deck>) -> Stateful<Div> {
    let row = &ctx.layout.rows[r];
    let node = &ctx.tree.nodes[row.node];
    let selected = ctx.selected == Some(r);
    let dim = ctx
        .matches
        .is_some_and(|m| !m.get(r).copied().unwrap_or(false));
    let tool = row.class == RowClass::Tool;
    let (glyph, tint) = class_look(row.class);
    let text = snippet(&node.text, 320);
    let tokens = ctx.open.state.tokens();
    let spans = if tokens.is_empty() {
        Vec::new()
    } else {
        highlight_spans(&text, tokens)
    };
    let found = HighlightStyle {
        background_color: Some(rgba(0xffcb7844).into()),
        color: Some(rgb(INK).into()),
        font_weight: Some(FontWeight::SEMIBOLD),
        ..Default::default()
    };
    let styled = StyledText::new(text).with_highlights(spans.into_iter().map(|s| (s, found)));
    let prefix = match row.class {
        RowClass::Tool => Some(node.tool_name.as_deref().unwrap_or("tool")),
        RowClass::Other => Some(kind_name(&node.kind)),
        _ => None,
    };
    let tag = ctx.tree.labels.get(&node.id).filter(|l| !l.is_empty());
    let when = row.ts.map(|ts| age(ctx.input.now, ts));
    let gates = ctx.open.state.row_gates(ctx.view, r);
    let left = ctx.card_x + if tool { TOOL_INDENT } else { 0. };
    let path_color = if row.is_leaf {
        TEAL
    } else if row.on_path {
        BLUE
    } else {
        lane_color(row.lane)
    };

    let mut card = div()
        .id(("trails-row", r))
        .group("trails-row")
        .absolute()
        .top(px(ctx.offsets[r]))
        .left(px(left))
        .right(px(RIGHT_PAD))
        .h(px(row_height(row.class)))
        .flex()
        .items_center()
        .gap_2()
        .px_2()
        .rounded_lg()
        .border_1()
        .border_color(rgb(if selected || row.is_leaf {
            path_color
        } else {
            LINE
        }))
        .bg(rgb(if selected || row.is_leaf {
            SELECT
        } else {
            PANEL
        }))
        .text_size(px(if tool { 12. } else { 13. }))
        .cursor_pointer()
        .hover(|s| crate::chrome::lift(s).bg(rgb(0x1a304a)))
        .when(dim, |c| c.opacity(0.38))
        .child(
            div()
                .absolute()
                .left(px(2.))
                .top(px(5.))
                .bottom(px(5.))
                .w(px(if selected || row.is_leaf { 3. } else { 2. }))
                .rounded_full()
                .bg(rgb(path_color).alpha(if selected || row.is_leaf { 1. } else { 0.72 })),
        )
        .child(
            icon(glyph)
                .text_size(px(14.))
                .text_color(rgb(tint))
                .flex_shrink_0(),
        );
    if let Some(prefix) = prefix {
        card = card.child(
            label(prefix.to_owned())
                .flex_shrink_0()
                .max_w(px(90.))
                .truncate()
                .text_size(px(11.)),
        );
    }
    card = card
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(rgb(if row.on_path || selected { INK } else { MUTED }))
                .child(styled),
        )
        .when(row.is_leaf, |c| {
            c.child(tag_pill("Current position".to_owned(), TEAL, false))
        })
        .when(row.children > 1, |c| {
            c.child(tag_pill(format!("{} paths", row.children), VIOLET, false))
        })
        .when_some(tag, |c, l| c.child(tag_pill(clip(l, 24), GOLD, true)))
        .when_some(when, |c, a| {
            c.child(label(a).flex_shrink_0().w(px(30.)).text_size(px(11.)))
        });
    if let Some(gates) = gates {
        card = card.child(hover_actions(r, row, &gates, cx));
    }
    card.on_mouse_down(
        MouseButton::Left,
        cx.listener(move |d, _, _, cx| d.trails_select(r, cx)),
    )
    .on_mouse_down(
        MouseButton::Right,
        cx.listener(move |d, event: &MouseDownEvent, w, cx| {
            if let Some(open) = d.trails.open.as_ref() {
                open.focus.focus(w, cx);
            }
            d.trails_menu(r, event.position, cx);
            cx.stop_propagation();
        }),
    )
}

fn tag_pill(text: String, color: u32, bookmark: bool) -> Div {
    div()
        .flex()
        .items_center()
        .gap_1()
        .flex_shrink_0()
        .px_1()
        .rounded_md()
        .border_1()
        .border_color(rgb(color))
        .text_size(px(10.))
        .text_color(rgb(color))
        .when(bookmark, |p| p.child(icon("\u{e060}").text_size(px(10.))))
        .child(text)
}

/// Label, Re-answer, Fork and Go here, shown while the pointer is on the row. A refused one
/// still answers a click: it says why in a notice.
fn hover_actions(
    r: usize,
    row: &desktop::trails::Row,
    g: &RowGates<'_>,
    cx: &Context<Deck>,
) -> Stateful<Div> {
    let small =
        |id: &'static str, glyph: &'static str, why: Option<&str>, color: u32, hint: &str| {
            button((id, r))
                .px_1()
                .py_0()
                .text_color(rgb(color))
                .child(icon(glyph).text_size(px(13.)))
                .when(why.is_some(), |b| b.opacity(0.52))
                .tooltip(crate::inventory::tip(why.unwrap_or(hint)))
        };
    div()
        .id(("trails-actions", r))
        .absolute()
        .right(px(6.))
        .top(px(3.))
        .flex()
        .items_center()
        .gap_0p5()
        .px_1()
        .rounded_md()
        .bg(rgb(SELECT))
        .border_1()
        .border_color(rgb(0x527fab))
        .invisible()
        .group_hover("trails-row", |s| s.visible())
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            small("trails-label", "\u{e1f9}", g.label, MUTED, "Edit label").on_click(cx.listener(
                move |d, _, window, cx| {
                    cx.stop_propagation();
                    d.trails_label(r, window, cx)
                },
            )),
        )
        .when(g.ask, |a| {
            a.child(
                small("trails-reanswer", "\u{e148}", g.reanswer, GOLD, "Re-answer").on_click(
                    cx.listener(move |d, _, _, cx| {
                        cx.stop_propagation();
                        d.trails_reanswer(r, cx)
                    }),
                ),
            )
        })
        .child(
            small(
                "trails-fork",
                "\u{e28d}",
                g.fork,
                BLUE,
                preview::fork_hint(row),
            )
            .on_click(cx.listener(move |d, _, _, cx| {
                cx.stop_propagation();
                d.trails_fork(r, cx)
            })),
        )
        .child(
            small("trails-go", "\u{e049}", g.go, TEAL, preview::move_hint(row)).on_click(
                cx.listener(move |d, _, _, cx| {
                    cx.stop_propagation();
                    d.trails_go(r, false, cx)
                }),
            ),
        )
}

/// Keep the menu inside the whole history panel, not inside the graph scroller. In the stacked
/// layout the visible graph can be shorter than the menu even at the default divider position.
pub(super) fn menu(
    open: &Open,
    input: &TrailsInput,
    view: &TreeInput<'_>,
    viewport: Size<Pixels>,
    panel: Size<Pixels>,
    cx: &Context<Deck>,
) -> Option<Div> {
    let menu = open.menu.as_ref()?;
    let tree = input.tree.as_deref()?;
    let &node_index = tree.index.get(menu.entry.as_str())?;
    let layout = open.state.layout()?;
    let r = layout.row_of_node(node_index)?;
    let branch = &layout.rows[r];
    let node = &tree.nodes[node_index];
    let gates = open.state.row_gates(view, r);
    let ask = gates.as_ref().is_some_and(|g| g.ask);
    let off = |why: Option<&str>| why.is_some();
    let item = |id: &'static str, glyph: &'static str, text: &'static str, off: bool| {
        button((id, r))
            .h(px(MENU_ITEM_H))
            .w_full()
            .gap_2()
            .when(off, |b| b.opacity(0.45))
            .child(icon(glyph).text_size(px(13.)))
            .child(text)
    };
    let mut items = vec![
        item(
            "menu-fork",
            "\u{e28d}",
            "Fork new session",
            gates.as_ref().is_some_and(|g| off(g.fork)),
        )
        .on_click(cx.listener(move |d, _, _, cx| {
            d.trails_close_menu();
            d.trails_fork(r, cx)
        })),
        item(
            "menu-go",
            "\u{e049}",
            preview::move_title(branch),
            gates.as_ref().is_some_and(|g| off(g.go)),
        )
        .on_click(cx.listener(move |d, _, _, cx| {
            d.trails_close_menu();
            d.trails_go(r, false, cx)
        })),
        item(
            "menu-label",
            "\u{e1f9}",
            "Edit label…",
            gates.as_ref().is_some_and(|g| off(g.label)),
        )
        .on_click(cx.listener(move |d, _, window, cx| {
            d.trails_close_menu();
            d.trails_label(r, window, cx)
        })),
    ];
    if ask {
        items.push(
            item(
                "menu-reanswer",
                "\u{e148}",
                "Re-answer…",
                gates.as_ref().is_some_and(|g| off(g.reanswer)),
            )
            .on_click(cx.listener(move |d, _, _, cx| {
                d.trails_close_menu();
                d.trails_reanswer(r, cx)
            })),
        );
    }
    items.push(
        item("menu-copy", "\u{e09e}", "Copy text", false).on_click(cx.listener(
            move |d, _, _, cx| {
                d.trails_close_menu();
                d.trails_copy(r, cx)
            },
        )),
    );
    items.push(
        item("menu-copy-id", "\u{e09e}", "Copy entry id", false).on_click(cx.listener(
            move |d, _, _, cx| {
                d.trails_close_menu();
                d.trails_copy_id(r, cx)
            },
        )),
    );
    let height = px(items.len() as f32 * (MENU_ITEM_H + 2.) + 40.);
    let pointer_x = menu.position.x - (viewport.width - panel.width) / 2.;
    let pointer_y = menu.position.y - (viewport.height - panel.height) / 2.;
    let x = pointer_x.min(panel.width - px(MENU_W + 6.)).max(px(6.));
    let y = pointer_y.min(panel.height - height - px(6.)).max(px(6.));
    let card = column()
        .absolute()
        .top(y)
        .left(x)
        .w(px(MENU_W))
        .p_2()
        .gap_0p5()
        .bg(rgb(PANEL))
        .border_1()
        .border_color(rgb(0x527fab))
        .rounded_lg()
        .shadow_lg()
        .child(
            label(snippet(&node.text, 26))
                .px_2()
                .py_1()
                .bg(rgb(SELECT))
                .rounded_md()
                .border_b_1()
                .border_color(rgb(LINE))
                .truncate(),
        )
        .children(items)
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation());
    Some(
        div()
            .absolute()
            .inset_0()
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|d, _, _, cx| {
                    d.trails_close_menu();
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|d, _, _, cx| {
                    d.trails_close_menu();
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .child(card),
    )
}
