use super::*;
use serde_json::Value;
use std::{borrow::Cow, fmt::Write as _};

const MONO: &str = "JetBrains Mono";

/// Construct text from the same span tokens as the transcript. Table cells and card
/// headers can carry a string or spans (rather than their own text node).
pub(super) fn value_text(value: &Value) -> Option<AnyElement> {
    match value {
        Value::String(text) => {
            Some(SharedString::from(clean(text).into_owned()).into_any_element())
        }
        Value::Array(arr) => {
            let (text, styles) = crate::live::spans(arr);
            Some(
                StyledText::new(text)
                    .with_highlights(styles)
                    .into_any_element(),
            )
        }
        _ => None,
    }
}

pub(super) fn clean(text: &str) -> Cow<'_, str> {
    if text.chars().any(is_pua) {
        Cow::Owned(text.chars().filter(|c| !is_pua(*c)).collect())
    } else {
        Cow::Borrowed(text)
    }
}

pub(super) fn node_text(n: &SNode) -> Option<AnyElement> {
    if !n.arr("spans").is_empty() {
        let (text, styles) = crate::live::spans(n.arr("spans"));
        Some(
            StyledText::new(text)
                .with_highlights(styles)
                .into_any_element(),
        )
    } else {
        ["text", "label", "title", "placeholder"]
            .into_iter()
            .filter_map(|prop| n.get(prop))
            .find_map(|v| match v {
                Value::String(s) if s.is_empty() => None,
                _ => value_text(v),
            })
    }
}

pub(super) fn badge(text: impl IntoElement, tone: u32) -> Div {
    div()
        .text_size(rems(0.8))
        .child(text)
        .flex_none()
        .px_1p5()
        .py_0p5()
        .rounded_md()
        .bg(rgb(tone).alpha(0.10))
        .border_1()
        .border_color(rgb(tone).alpha(0.35))
        .text_color(rgb(tone))
}

fn header(name: impl Into<SharedString>, glyph: &str) -> Div {
    row()
        .px_2()
        .py_1()
        .bg(code_wash())
        .border_b_1()
        .border_color(rgb(LINE))
        .child(
            icon(desktop::chat_glyph(glyph))
                .text_size(px(13.))
                .text_color(rgb(BLUE)),
        )
        .child(heading(name).text_size(px(12.)).flex_1())
}

fn cell(value: Option<&Value>, end: bool) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .px_2()
        .py_1p5()
        .whitespace_normal()
        .when(end, |d| d.text_right())
        .children(value.and_then(value_text))
}

pub(crate) fn table(n: &SNode) -> Option<Div> {
    let cols: Vec<_> = n
        .arr("cols")
        .iter()
        .filter_map(|c| {
            Some((
                c.get("id")?.as_str()?,
                c.get("head"),
                c.get("align").and_then(Value::as_str) == Some("end"),
            ))
        })
        .collect();
    if cols.is_empty() {
        return None;
    }
    let head = div()
        .flex()
        .bg(rgb(SELECT))
        .text_color(rgb(MUTED))
        .font_weight(FontWeight::SEMIBOLD)
        .children(cols.iter().map(|(id, head, end)| {
            cell(*head, *end).when(head.is_none(), |d| d.child((*id).to_owned()))
        }));
    let body = column()
        .min_w(px(92. * cols.len() as f32))
        .child(head)
        .children(n.arr("rows").iter().enumerate().map(|(i, entry)| {
            let values = entry.get("cells");
            div()
                .flex()
                .border_t_1()
                .border_color(rgb(LINE))
                .when(i % 2 == 1, |d| d.bg(rgb(SELECT).alpha(0.30)))
                .children(
                    cols.iter()
                        .map(|(id, _, end)| cell(values.and_then(|v| v.get(*id)), *end)),
                )
        }));
    Some(
        panel().w_full().text_size(px(12.)).child(
            div()
                .id(("tsp-table", n.ord as usize))
                .overflow_x_scroll()
                .child(body),
        ),
    )
}

pub(super) fn key_values(n: &SNode) -> Option<Div> {
    let items = n.arr("items");
    (!items.is_empty()).then(|| {
        panel()
            .w_full()
            .text_size(px(12.))
            .children(items.iter().enumerate().map(|(i, item)| {
                div()
                    .flex()
                    .when(i > 0, |d| d.border_t_1().border_color(rgb(LINE)))
                    .child(
                        cell(item.get("k"), false)
                            .max_w(relative(0.36))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(MUTED)),
                    )
                    .child(cell(item.get("v"), false))
            }))
    })
}

fn code_body(n: &SNode, entries: impl IntoIterator<Item = AnyElement>) -> Stateful<Div> {
    div()
        .id(("tsp-code", n.ord as usize))
        .flex()
        .gap_2()
        .overflow_x_scroll()
        .font_family(MONO)
        .text_size(px(12.))
        .line_height(px(18.))
        .whitespace_nowrap()
        .p_2()
        .children(entries)
}

use crate::live::ansi_source;

fn diff_line(out: &mut String, context: bool, line: &str) {
    if context && !line.starts_with(' ') {
        out.push(' ');
    }
    out.push_str(line);
}

pub(crate) fn copy_text(s: &Snap, n: &SNode) -> String {
    match n.kind.as_str() {
        "json" | "table" | "item" => {
            crate::live::structured_text(n).unwrap_or_else(|| n.text().to_owned())
        }
        "rows" | "ansi" => crate::live::ansi(&ansi_source(n)).0,
        "diff" => {
            let mut out = String::new();
            crate::live::diff_rows(n, |row, line| {
                if !out.is_empty() {
                    out.push('\n');
                }
                diff_line(&mut out, row.kind == desktop::DiffKind::Ctx, line);
            });
            out
        }
        "tool" | "agent" => {
            if let Some(text) = n
                .str("command")
                .map(str::to_owned)
                .or_else(|| desktop::prop(n, "task"))
                .or_else(|| {
                    (n.str("targetKind") == Some("command"))
                        .then(|| desktop::prop(n, "target"))
                        .flatten()
                })
            {
                return text;
            }
            fn output(s: &Snap, n: &SNode, out: &mut String) {
                for child in s.kids(n).filter(|n| !n.hidden()) {
                    if matches!(
                        child.kind.as_str(),
                        "json" | "diff" | "rows" | "ansi" | "code" | "md"
                    ) && !child.role().ends_with(".command")
                        && !child.role().ends_with(".input")
                    {
                        let piece = copy_text(s, child);
                        if !piece.is_empty() {
                            if !out.is_empty() {
                                out.push('\n');
                            }
                            out.push_str(piece.trim_end_matches('\n'));
                        }
                    } else {
                        output(s, child, out);
                    }
                }
            }
            let mut out = String::new();
            output(s, n, &mut out);
            out
        }
        _ => desktop::node_plain(n),
    }
}

pub(super) fn code(n: &SNode) -> Option<Div> {
    let ((text, highlights), name, glyph) = match n.kind.as_str() {
        "json" => (
            (
                crate::live::structured_text(n).unwrap_or_else(|| n.text().to_owned()),
                Vec::new(),
            ),
            "JSON",
            "code",
        ),
        "rows" | "ansi" => (crate::live::ansi(&ansi_source(n)), "Output", "terminal"),
        _ => ((n.text().to_owned(), Vec::new()), "Code", "code"),
    };
    if text.is_empty() {
        return None;
    }
    let title = n.str("path").or(n.str("title")).unwrap_or(name).to_owned();
    let head = header(title, glyph).when_some(n.str("lang"), |d, lang| {
        d.child(badge(lang.to_owned(), MUTED))
    });
    let text: SharedString = text.into();
    let styled = StyledText::new(text.clone()).with_highlights(highlights);
    Some(
        panel()
            .w_full()
            .child(
                head.child(copy_block(("copy-block", n.ord), "Copy block", move |_| {
                    Some(text.to_string())
                })),
            )
            .child(code_body(n, [styled.into_any_element()])),
    )
}

pub(super) fn diff(n: &SNode) -> Option<Div> {
    use desktop::DiffKind;
    let (mut text, mut gutter, mut styles) = (String::new(), String::new(), Vec::new());
    let (mut count, mut added, mut removed) = (0, 0, 0);
    crate::live::diff_rows(n, |row, line| {
        if count > 0 {
            text.push('\n');
            gutter.push('\n');
        }
        count += 1;
        match row.kind {
            DiffKind::Add => added += 1,
            DiffKind::Del => removed += 1,
            _ => {}
        }
        if let Some(number) = row.number {
            let _ = write!(&mut gutter, "{number}");
        } else {
            gutter.push(' ');
        }
        let start = text.len();
        diff_line(&mut text, row.kind == DiffKind::Ctx, line);
        if let Some(token) = row
            .accent()
            .or_else(|| matches!(row.kind, DiffKind::Meta | DiffKind::NoEol).then_some(MUTED))
            && text.len() > start
        {
            styles.push((
                start..text.len(),
                HighlightStyle {
                    color: Some(rgb(token).into()),
                    background_color: matches!(row.kind, DiffKind::Add | DiffKind::Del)
                        .then(|| rgb(token).alpha(0.09).into()),
                    ..Default::default()
                },
            ));
        }
    });
    if count == 0 {
        return None;
    }
    let title = n
        .str("path")
        .or(n.str("title"))
        .unwrap_or("Changes")
        .to_owned();
    let head = header(title, "diff")
        .when(added > 0, |d| d.child(badge(format!("+{added}"), TEAL)))
        .when(removed > 0, |d| {
            d.child(badge(format!("−{removed}"), crate::live::DANGER))
        });
    let gutter = div()
        .flex_none()
        .min_w(px(28.))
        .pr_2()
        .text_right()
        .text_color(rgb(MUTED))
        .border_r_1()
        .border_color(rgb(LINE))
        .child(gutter);
    let text: SharedString = text.into();
    let lines = div()
        .flex_none()
        .child(StyledText::new(text.clone()).with_highlights(styles));
    let head = head.child(copy_block(("copy-diff", n.ord), "Copy diff", move |_| {
        Some(text.to_string())
    }));
    Some(panel().w_full().child(head).child(code_body(
        n,
        [gutter.into_any_element(), lines.into_any_element()],
    )))
}
