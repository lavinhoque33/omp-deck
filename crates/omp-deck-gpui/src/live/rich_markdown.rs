//! One Markdown projection for painting, copy and search. Code and table slices use
//! byte ranges in the same text as the virtualized transcript, not separate documents.
use super::{
    text::{Highlights, Links, parse_markdown},
    *,
};
use pulldown_cmark::Alignment;
use std::{cell::Cell, ops::Range};

pub(super) enum Block {
    Code {
        range: Range<usize>,
        language: String,
    },
    Table {
        range: Range<usize>,
        alignment: Vec<Alignment>,
        rows: Vec<Vec<Range<usize>>>,
    },
}

pub(super) struct Markdown {
    pub text: String,
    pub spans: Highlights,
    pub links: Links,
    pub blocks: Vec<Block>,
}

impl Markdown {
    pub fn new(source: &str) -> Self {
        let mut blocks = Vec::new();
        let (text, spans, links) = parse_markdown(source, Some(&mut blocks));
        Self {
            text,
            spans,
            links,
            blocks,
        }
    }

    pub fn render(
        self,
        node: u32,
        mut text_view: impl FnMut(Div, String, Highlights, Links, Range<usize>) -> (Div, TextLayout),
    ) -> Div {
        let Self {
            text,
            spans,
            links,
            blocks,
        } = self;
        if blocks.is_empty() {
            let len = text.len();
            return text_view(
                div().min_w_0().whitespace_normal(),
                text,
                spans,
                links,
                0..len,
            )
            .0;
        }
        let mut fragment = |view: Div, range: Range<usize>| {
            let clip = |span: &Range<usize>| {
                let start = span.start.max(range.start);
                let end = span.end.min(range.end);
                (end > start).then(|| start - range.start..end - range.start)
            };
            let spans = spans[spans.partition_point(|(span, _)| span.end <= range.start)..]
                .iter()
                .take_while(|(span, _)| span.start < range.end)
                .filter_map(|(span, style)| clip(span).map(|span| (span, *style)))
                .collect();
            let links = links[links.partition_point(|(span, _)| span.end <= range.start)..]
                .iter()
                .take_while(|(span, _)| span.start < range.end)
                .filter_map(|(span, url)| clip(span).map(|span| (span, url.clone())))
                .collect();
            text_view(view, text[range.clone()].to_owned(), spans, links, range)
        };
        let prose = |range: Range<usize>| {
            let section = &text[range.clone()];
            let trimmed = section.trim_matches('\n');
            let start = range.start + section.len() - section.trim_start_matches('\n').len();
            start..start + trimmed.len()
        };
        let mut body = column().min_w_0().w_full().gap_2();
        let mut next = 0;
        for (i, block) in blocks.into_iter().enumerate() {
            let range = match &block {
                Block::Code { range, .. } | Block::Table { range, .. } => range,
            };
            let before = prose(next..range.start.min(text.len()));
            if !before.is_empty() {
                body = body.child(fragment(div().min_w_0().whitespace_normal(), before).0);
            }
            next = range.end.min(text.len());
            match block {
                Block::Code { range, language } => {
                    let (line, layout) = fragment(
                        div()
                            .font_family("JetBrains Mono")
                            .whitespace_nowrap()
                            .text_size(rems(0.82))
                            .line_height(rems(1.25))
                            .p_2(),
                        range.start.min(text.len())..range.end.min(text.len()),
                    );
                    body = body.child(
                        panel()
                            .overflow_hidden()
                            .min_w_0()
                            .child(
                                row()
                                    .bg(code_wash())
                                    .px_2()
                                    .py_1()
                                    .border_b_1()
                                    .border_color(rgb(LINE))
                                    .child(icon("\u{e181}").text_color(rgb(BLUE)))
                                    .child(
                                        label(if language.is_empty() {
                                            "Code".into()
                                        } else {
                                            language
                                        })
                                        .truncate()
                                        .flex_1(),
                                    )
                                    .child(copy_block(
                                        format!("copy-code-{node}-{i}"),
                                        "Copy code",
                                        move |_| Some(layout.text()),
                                    )),
                            )
                            .child(
                                div()
                                    .id(format!("markdown-code-{node}-{i}"))
                                    .overflow_x_scroll()
                                    .child(line),
                            ),
                    );
                }
                Block::Table {
                    alignment, rows, ..
                } => {
                    let columns = alignment.len();
                    let grid = column().min_w(rems(5.25 * columns as f32)).children(
                        rows.into_iter().enumerate().map(|(r, cells)| {
                            div()
                                .flex()
                                .w_full()
                                .items_stretch()
                                .when(r == 0, |d| {
                                    d.bg(rgb(SELECT)).font_weight(FontWeight::SEMIBOLD)
                                })
                                .when(r != 0, |d| d.border_t_1().border_color(rgb(LINE)))
                                .when(r % 2 == 1, |d| d.bg(rgb(SELECT).alpha(0.28)))
                                .children(cells.into_iter().enumerate().map(|(c, range)| {
                                    let cell = div()
                                        .w_full()
                                        .min_w_0()
                                        .whitespace_normal()
                                        .text_size(rems(0.83))
                                        .line_height(rems(1.2))
                                        .when(alignment.get(c) == Some(&Alignment::Right), |d| {
                                            d.text_right()
                                        })
                                        .when(alignment.get(c) == Some(&Alignment::Center), |d| {
                                            d.text_center()
                                        });
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .p_2()
                                        .when(c != 0, |d| d.border_l_1().border_color(rgb(LINE)))
                                        .child(fragment(cell, range).0)
                                }))
                        }),
                    );
                    body = body.child(
                        panel().min_w_0().overflow_hidden().child(
                            div()
                                .id(format!("markdown-table-{node}-{i}"))
                                .overflow_x_scroll()
                                .child(grid),
                        ),
                    );
                }
            }
        }
        let after = prose(next..text.len());
        if after.is_empty() {
            body
        } else {
            body.child(fragment(div().min_w_0().whitespace_normal(), after).0)
        }
    }
}

pub(super) fn web_link(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://") || url.starts_with("mailto:")
}

/// Match the click handler's byte ranges even when a link wraps. The text
/// still owns presses and drags; only a cursor change needs a repaint.
pub(crate) fn link_cursor<T: 'static>(
    line: Div,
    layout: TextLayout,
    links: Rc<Vec<(Range<usize>, T)>>,
) -> Div {
    line.relative().child(
        canvas(
            |bounds, w, _| w.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |_, hit, w, _| {
                let on_link = move |pos| {
                    layout
                        .index_for_position(pos)
                        .is_ok_and(|byte| links.iter().any(|(range, _)| range.contains(&byte)))
                };
                let pointed = on_link(w.mouse_position());
                if pointed {
                    w.set_cursor_style(CursorStyle::PointingHand, &hit);
                }
                let view = w.current_view();
                w.on_mouse_event(move |e: &MouseMoveEvent, phase, w, cx| {
                    if phase == DispatchPhase::Bubble
                        && hit.is_hovered(w)
                        && pointed != on_link(e.position)
                    {
                        cx.notify(view);
                    }
                });
            },
        )
        .absolute()
        .inset_0(),
    )
}

pub(crate) fn hosted(source: &str, ord: u32) -> Div {
    Markdown::new(source).render(ord, |line, text, spans, links, _| {
        let styled = StyledText::new(text).with_highlights(spans);
        let layout = styled.layout().clone();
        if links.is_empty() {
            return (line.child(styled), layout);
        }
        let down_layout = layout.clone();
        let up_layout = layout.clone();
        let links = Rc::new(links);
        let line = link_cursor(line.child(styled), layout.clone(), links.clone());
        let down = Rc::new(Cell::new(None));
        let up = down.clone();
        let line = line
            .on_mouse_down(MouseButton::Left, move |event, _, _| {
                down.set(down_layout.index_for_position(event.position).ok());
            })
            .on_mouse_up(MouseButton::Left, move |event, _, cx| {
                if let Some(start) = up.take()
                    && let Ok(end) = up_layout.index_for_position(event.position)
                    && let Some((_, url)) = links
                        .iter()
                        .find(|(range, _)| range.contains(&start) && range.contains(&end))
                {
                    cx.open_url(url);
                }
            });
        (line, layout)
    })
}

#[cfg(test)]
mod tests {
    use super::{Block, Markdown};

    #[test]
    fn table_cells_and_code_use_the_offsets_of_copied_markdown() {
        let source = "Intro\n\n| Name | Link |\n| --- | ---: |\n| 🦉 | [site](https://example.com) |\n\n```rust\nx += 1;  \n```";
        let document = Markdown::new(source);
        let [Block::Table { rows, .. }, Block::Code { range, .. }] = &document.blocks[..] else {
            panic!("expected a table followed by code");
        };
        assert_eq!(&document.text[rows[1][0].clone()], "🦉");
        assert_eq!(&document.text[rows[1][1].clone()], "site");
        assert_eq!(document.links[0].0, rows[1][1]);
        assert_eq!(&document.text[range.clone()], "x += 1;  ");
        assert_eq!(document.text, super::super::markdown(source).0);
    }
}
