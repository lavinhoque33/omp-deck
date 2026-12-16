use crate::chrome::{ink as rgb, *};
use deck_core::ctl::{UiFormBlock as Block, UiSpan};
use gpui::{prelude::*, *};

const MONO: &str = "JetBrains Mono";

pub(super) fn spans(spans: &[UiSpan]) -> StyledText {
    let mut text = String::with_capacity(spans.iter().map(|span| span.text.len()).sum());
    let mut highlights = Vec::new();
    let mut code = Vec::new();
    for span in spans.iter().filter(|span| !span.text.is_empty()) {
        let start = text.len();
        text.push_str(&span.text);
        let range = start..text.len();
        let style = match span.style.as_deref() {
            Some("strong") => HighlightStyle {
                font_weight: Some(FontWeight::BOLD),
                ..Default::default()
            },
            Some("em") => HighlightStyle {
                font_style: Some(FontStyle::Italic),
                ..Default::default()
            },
            Some("code") => {
                code.push(range.clone());
                HighlightStyle {
                    color: Some(rgb(TEAL).into()),
                    background_color: Some(code_wash().into()),
                    ..Default::default()
                }
            }
            _ => continue,
        };
        highlights.push((range, style));
    }
    let styled = StyledText::new(text).with_highlights(highlights);
    if code.is_empty() {
        styled
    } else {
        styled.with_font_family_overrides(code.into_iter().map(|range| (range, MONO.into())))
    }
}

pub(super) fn matches_text(spans: &[UiSpan], mut text: &str) -> bool {
    for span in spans {
        let Some(rest) = text.strip_prefix(span.text.as_str()) else {
            return false;
        };
        text = rest;
    }
    text.is_empty()
}

pub(super) fn code(id: impl Into<ElementId>, text: &str) -> Div {
    column()
        .bg(rgb(0x09111d))
        .border_1()
        .border_color(rgb(LINE))
        .rounded_md()
        .overflow_hidden()
        .child(
            div().id(id).map(crate::scrollbar::horizontal).p_2().child(
                div()
                    .whitespace_nowrap()
                    .font_family(MONO)
                    .text_size(rems(0.75))
                    .line_height(rems(1.125))
                    .child(text.to_owned()),
            ),
        )
}

fn table(id: usize, rows: &[Vec<Vec<UiSpan>>], header_rows: u32) -> Option<Div> {
    let columns = rows.iter().map(Vec::len).max()?;
    if columns == 0 {
        return None;
    }
    let grid =
        column()
            .w_full()
            .min_w(px(112. * columns as f32))
            .children(rows.iter().enumerate().map(|(i, cells)| {
                let header = i < header_rows as usize;
                div()
                    .flex()
                    .when(i > 0, |r| r.border_t_1().border_color(rgb(LINE)))
                    .when(header, |r| {
                        r.bg(rgb(SELECT)).font_weight(FontWeight::SEMIBOLD)
                    })
                    .when(!header && i % 2 == 1, |r| r.bg(rgb(PANEL)))
                    .children((0..columns).map(|j| {
                        div()
                            .flex_1()
                            .min_w_0()
                            .px_2()
                            .py_1()
                            .text_size(rems(0.75))
                            .line_height(rems(1.125))
                            .border_l_1()
                            .border_color(rgb(LINE).alpha(if j > 0 { 1. } else { 0. }))
                            .when_some(cells.get(j), |c, runs| c.child(spans(runs)))
                    }))
            }));
    Some(
        column()
            .border_1()
            .border_color(rgb(LINE))
            .bg(rgb(0x09111d))
            .rounded_md()
            .overflow_hidden()
            .child(
                div()
                    .id(("decision-table", id))
                    .map(crate::scrollbar::horizontal)
                    .child(grid),
            ),
    )
}

pub(super) fn block(block: &Block, i: usize) -> Option<Div> {
    Some(match block {
        Block::Text {
            spans: runs,
            heading,
        } => div()
            .line_height(rems(1.2))
            .when(*heading, |c| {
                c.font_weight(FontWeight::SEMIBOLD).text_color(rgb(INK))
            })
            .child(spans(runs)),
        Block::List { items, ordered } => {
            column()
                .gap_1()
                .children(items.iter().enumerate().map(|(i, runs)| {
                    row()
                        .items_start()
                        .gap_2()
                        .line_height(rems(1.2))
                        .child(
                            div()
                                .flex_shrink_0()
                                .min_w(px(18.))
                                .text_color(rgb(BLUE))
                                .child(if *ordered {
                                    format!("{}.", i + 1)
                                } else {
                                    "•".to_owned()
                                }),
                        )
                        .child(div().flex_1().min_w_0().child(spans(runs)))
                }))
        }
        Block::Pre { text } => code(("decision-code", i), text),
        Block::Table { rows, header_rows } => return table(i, rows, *header_rows),
        Block::Image { alt } => row()
            .p_2()
            .items_start()
            .bg(rgb(PANEL))
            .border_1()
            .border_color(rgb(LINE))
            .rounded_md()
            .child(
                label("IMAGE")
                    .flex_shrink_0()
                    .font_weight(FontWeight::SEMIBOLD),
            )
            .when(!alt.is_empty(), |c| {
                c.child(div().min_w_0().child(alt.clone()))
            }),
        Block::Field { .. } | Block::Other => return None,
    })
}
