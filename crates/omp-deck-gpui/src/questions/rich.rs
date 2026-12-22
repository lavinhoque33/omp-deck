use crate::{
    chrome::{ink as rgb, *},
    live::rich_markdown::linked,
};
use deck_core::ctl::{UiFormBlock as Block, UiSpan};
use gpui::{prelude::*, *};
use serde_json::Value;
use std::ops::Range;

const MONO: &str = "JetBrains Mono";

type Marks = Vec<(Range<usize>, HighlightStyle)>;
type Links = Vec<(Range<usize>, String)>;

/// Form text. omp's spans carry no address: a link is Markdown or a bare URL inside the text.
pub(super) fn spans(spans: &[UiSpan]) -> Div {
    let mut text = String::with_capacity(spans.iter().map(|span| span.text.len()).sum());
    let (mut marks, mut links, mut code) = (Vec::new(), Vec::new(), Vec::new());
    for span in spans {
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
                code_run(&span.text, &mut text, &mut marks, &mut code);
                continue;
            }
            Some("mark") => HighlightStyle {
                background_color: Some(rgb(GOLD).alpha(0.24).into()),
                ..Default::default()
            },
            _ => HighlightStyle::default(),
        };
        link_text(&span.text, style, &mut text, &mut marks, &mut links);
    }
    draw(text, marks, links, code)
}

/// An option's label as omp draws it: inline code and links, everything else literal.
pub(super) fn option_label(label: &str) -> Div {
    let mut text = String::with_capacity(label.len());
    let (mut marks, mut links, mut code) = (Vec::new(), Vec::new(), Vec::new());
    let mut rest = label;
    while let Some((before, tail)) = rest.split_once('`')
        && let Some((run, after)) = tail.split_once('`')
        && !run.is_empty()
    {
        link_text(
            before,
            HighlightStyle::default(),
            &mut text,
            &mut marks,
            &mut links,
        );
        code_run(run, &mut text, &mut marks, &mut code);
        rest = after;
    }
    link_text(
        rest,
        HighlightStyle::default(),
        &mut text,
        &mut marks,
        &mut links,
    );
    draw(text, marks, links, code)
}

/// The same for a text property of omp's own ask card: a string or styled spans.
pub(crate) fn value(value: &Value) -> Div {
    let values = match value {
        Value::Array(values) => values.as_slice(),
        single => std::slice::from_ref(single),
    };
    let mut text = String::new();
    let (mut marks, mut links, mut code) = (Vec::new(), Vec::new(), Vec::new());
    for span in values {
        let Some((run, style)) = crate::live::text::span(span) else {
            continue;
        };
        let tokens = span.get("s").and_then(Value::as_str).unwrap_or_default();
        if tokens.split_whitespace().any(|token| token == "code") {
            code_run(&run, &mut text, &mut marks, &mut code);
        } else {
            link_text(&run, style, &mut text, &mut marks, &mut links);
        }
    }
    draw(text, marks, links, code)
}

fn draw(text: String, marks: Marks, links: Links, code: Vec<Range<usize>>) -> Div {
    linked(text, marks, links, |text| {
        if code.is_empty() {
            text
        } else {
            text.with_font_family_overrides(code.into_iter().map(|range| (range, MONO.into())))
        }
    })
}

fn code_run(run: &str, out: &mut String, marks: &mut Marks, code: &mut Vec<Range<usize>>) {
    let range = out.len()..out.len() + run.len();
    if range.is_empty() {
        return;
    }
    out.push_str(run);
    code.push(range.clone());
    marks.push((
        range,
        HighlightStyle {
            color: Some(rgb(TEAL).into()),
            background_color: Some(code_wash().into()),
            ..Default::default()
        },
    ));
}

/// `text` with every `[label](url)` and bare URL as a link, the rest in `style`.
fn link_text(
    mut text: &str,
    style: HighlightStyle,
    out: &mut String,
    marks: &mut Marks,
    links: &mut Links,
) {
    let mut push = |piece: &str, url: Option<&str>| {
        let range = out.len()..out.len() + piece.len();
        if range.is_empty() {
            return;
        }
        out.push_str(piece);
        let style = if let Some(url) = url {
            links.push((range.clone(), url.to_owned()));
            HighlightStyle {
                color: Some(rgb(BLUE).into()),
                underline: Some(UnderlineStyle {
                    thickness: px(1.),
                    ..Default::default()
                }),
                ..style
            }
        } else {
            style
        };
        if style != HighlightStyle::default() {
            marks.push((range, style));
        }
    };
    while let Some(&(start, end)) = desktop::url_ranges(text).first() {
        let label = text[..start].strip_suffix("](").and_then(|before| {
            let at = before.rfind(['[', ']', '\n'])?;
            before[at..]
                .strip_prefix('[')
                .filter(|label| !label.is_empty())
                .zip(Some(at))
        });
        // As a Markdown target the URL ends at the first bracket.
        let close = text[start..].find(')').map(|at| start + at);
        if let Some((label, open)) = label
            && let Some(close) = close
            && !text[start..close].contains(char::is_whitespace)
        {
            push(&text[..open], None);
            push(label, Some(&text[start..close]));
            text = &text[close + 1..];
        } else {
            push(&text[..start], None);
            push(&text[start..end], Some(&text[start..end]));
            text = &text[end..];
        }
    }
    push(text, None);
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

#[cfg(test)]
mod tests {
    use super::link_text;
    use gpui::HighlightStyle;

    #[test]
    fn links_in_question_text_keep_their_address() {
        for (source, shown, urls) in [
            (
                "Read [the docs](https://a.dev/x) or https://b.dev/y.",
                "Read the docs or https://b.dev/y.",
                &[
                    ("the docs", "https://a.dev/x"),
                    ("https://b.dev/y", "https://b.dev/y"),
                ][..],
            ),
            (
                "[a](https://a.dev)[b](https://b.dev), done",
                "ab, done",
                &[("a", "https://a.dev"), ("b", "https://b.dev")][..],
            ),
            (
                "[x] (see https://a.dev)",
                "[x] (see https://a.dev)",
                &[("https://a.dev", "https://a.dev")][..],
            ),
            (
                "[local](notes.md) stays",
                "[local](notes.md) stays",
                &[][..],
            ),
        ] {
            let (mut out, mut marks, mut links) = (String::new(), Vec::new(), Vec::new());
            link_text(
                source,
                HighlightStyle::default(),
                &mut out,
                &mut marks,
                &mut links,
            );
            assert_eq!(out, shown);
            let found: Vec<_> = links
                .iter()
                .map(|(range, url)| (&out[range.clone()], url.as_str()))
                .collect();
            assert_eq!(found, urls, "{source}");
        }
    }
}
