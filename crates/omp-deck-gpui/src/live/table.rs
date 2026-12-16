//! Text cells share a TSV coordinate space, so a drag through a table can
//! continue into the neighboring chat blocks without copying UI decoration.
use super::{
    cards::Pass,
    text::{Highlights, Shown, clean, spans},
    *,
};
use serde_json::Value;
use std::borrow::Cow;

struct Column<'a> {
    id: &'a str,
    head: Option<&'a Value>,
    right: bool,
}

impl<'a> Column<'a> {
    fn value(&self, row: Option<&'a Value>) -> (Cow<'a, str>, Highlights) {
        let value = match row {
            Some(row) => row.get("cells").and_then(|cells| cells.get(self.id)),
            None => self.head,
        };
        match value {
            Some(Value::String(text)) => (clean(text), Vec::new()),
            Some(Value::Array(values)) => {
                let (text, styles) = spans(values);
                (Cow::Owned(text), styles)
            }
            None if row.is_none() => (Cow::Borrowed(self.id), Vec::new()),
            _ => (Cow::Borrowed(""), Vec::new()),
        }
    }
}

fn columns(n: &SNode) -> Vec<Column<'_>> {
    n.arr("cols")
        .iter()
        .filter_map(|c| {
            Some(Column {
                id: c.get("id")?.as_str()?,
                head: c.get("head"),
                right: c.get("align").and_then(Value::as_str) == Some("end"),
            })
        })
        .collect()
}

fn rows(n: &SNode) -> impl Iterator<Item = Option<&Value>> {
    std::iter::once(None).chain(n.arr("rows").iter().map(Some))
}

pub(super) fn plain(n: &SNode) -> Option<String> {
    let columns = columns(n);
    if columns.is_empty() {
        return None;
    }
    let mut text = String::new();
    for (i, row) in rows(n).enumerate() {
        if i != 0 {
            text.push('\n');
        }
        for (j, col) in columns.iter().enumerate() {
            if j != 0 {
                text.push('\t');
            }
            text.push_str(&col.value(row).0);
        }
    }
    Some(text)
}

impl Conversation {
    pub(super) fn selectable_table(&self, n: &SNode, p: &Pass) -> Option<Div> {
        let columns = columns(n);
        if columns.is_empty() {
            return None;
        }
        let finder = self.finder.borrow();
        let place = finder.painting().then(|| self.place_of(n, 0)).flatten();
        let hits = place
            .map(|at| finder.highlights(at, usize::MAX, None))
            .unwrap_or_default();
        let pending = place.and_then(|at| finder.pending(at));
        let mut offset = 0;
        let body =
            column()
                .min_w(px(92. * columns.len() as f32))
                .children(rows(n).enumerate().map(|(i, row)| {
                    offset += usize::from(i != 0);
                    div()
                        .flex()
                        .when(i == 0, |d| {
                            d.bg(rgb(SELECT))
                                .text_color(rgb(MUTED))
                                .font_weight(FontWeight::SEMIBOLD)
                        })
                        .when(i != 0, |d| d.border_t_1().border_color(rgb(LINE)))
                        .when(i > 0 && i % 2 == 0, |d| d.bg(rgb(SELECT).alpha(0.3)))
                        .children(columns.iter().enumerate().map(|(j, col)| {
                            offset += usize::from(j != 0);
                            let (text, styles) = col.value(row);
                            let start = offset;
                            offset += text.len();
                            let line = div()
                                .flex_1()
                                .min_w_0()
                                .px_2()
                                .py_1p5()
                                .whitespace_normal()
                                .when(col.right, |d| d.text_right());
                            if text.is_empty() {
                                return line;
                            }
                            let end = start + text.len();
                            let matches = hits[hits.partition_point(|(r, _)| r.end <= start)..]
                                .iter()
                                .take_while(|(r, _)| r.start < end)
                                .map(|(r, s)| {
                                    (r.start.saturating_sub(start)..r.end.min(end) - start, *s)
                                });
                            let styles = if hits.is_empty() {
                                styles
                            } else {
                                combine_highlights(styles, matches).collect()
                            };
                            let spans = self.selection_highlight(n, (0, start), &text, styles);
                            let pending = pending
                                .filter(|(_, at)| (start..end).contains(&at.start))
                                .map(|(stamp, mut at)| {
                                    at.start -= start;
                                    (stamp, at)
                                });
                            self.select_fragment(
                                n,
                                line,
                                Shown {
                                    text: text.into_owned(),
                                    spans,
                                    links: Vec::new(),
                                    hidden: 0,
                                },
                                (0, start),
                                pending,
                                p,
                            )
                            .0
                        }))
                }));
        Some(
            panel().w_full().text_size(px(12.)).child(
                div()
                    .id(("live-table", n.ord as usize))
                    .map(crate::scrollbar::horizontal)
                    .child(body),
            ),
        )
    }
}
