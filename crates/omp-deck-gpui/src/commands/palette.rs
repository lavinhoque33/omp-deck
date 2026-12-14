//! The palette's and the switcher's list: a search box, then the desktop's ranked rows.

use std::ops::Range;

use super::{Commands, View};
use crate::{Deck, chrome::ink as rgb, chrome::*, search::Search};
use desktop::{NativePalette, PaletteRow};
use gpui::{prelude::*, *};

const ROW: f32 = 34.;
/// Rows the list shows before it scrolls.
const VISIBLE: usize = 11;
const SEARCH: &str = "\u{e151}";
const HIT: u32 = BLUE;

impl Deck {
    pub(super) fn palette_panel(
        &self,
        list: &NativePalette,
        search: &Entity<Search>,
        scroll: &UniformListScrollHandle,
        cx: &Context<Self>,
    ) -> Div {
        let len = list.len();
        let body = if len == 0 {
            column()
                .h(px(64.))
                .items_center()
                .justify_center()
                .child(label("No matches"))
        } else {
            column().h(px(ROW * len.min(VISIBLE) as f32)).child(
                uniform_list(
                    "palette-rows",
                    len,
                    cx.processor(|d, range: Range<usize>, _, cx| d.palette_rows(range, cx)),
                )
                .track_scroll(scroll)
                .flex_1(),
            )
        };
        panel()
            .shadow_lg()
            .w(px(640.))
            .max_w_full()
            .p_3()
            .gap_2()
            .child(
                row()
                    .px_1()
                    .child(icon(SEARCH).text_color(rgb(MUTED)))
                    .child(div().flex_1().min_w_0().child(search.clone())),
            )
            .child(div().h(px(1.)).flex_shrink_0().bg(rgb(LINE)))
            .child(body)
    }

    fn palette_rows(&self, range: Range<usize>, cx: &Context<Self>) -> Vec<Stateful<Div>> {
        let Some(Commands {
            view: View::Palette { list, .. },
            ..
        }) = &self.commands
        else {
            return Vec::new();
        };
        range
            .filter_map(|pos| {
                list.row(pos)
                    .map(|r| self.palette_row(pos, r, pos == list.selected(), cx))
            })
            .collect()
    }

    fn palette_row(
        &self,
        pos: usize,
        r: PaletteRow,
        selected: bool,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let disabled = r.disabled.is_some();
        let tint = if disabled {
            MUTED
        } else if r.running {
            TEAL
        } else {
            BLUE
        };
        let mut line = row()
            .id(("command-row", pos))
            .h(px(ROW))
            .flex_shrink_0()
            .px_2()
            .rounded_lg()
            .border_1()
            .border_color(transparent_black())
            .child(
                icon(r.icon)
                    .w(px(20.))
                    .flex_shrink_0()
                    .text_color(rgb(tint)),
            )
            .child(
                div()
                    .truncate()
                    .flex_shrink_1()
                    .max_w(px(380.))
                    .text_color(rgb(if disabled { MUTED } else { INK }))
                    .child(highlighted(&r.label, &r.label_hits)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.))
                    .text_color(rgb(MUTED))
                    .child(highlighted(&r.detail, &r.detail_hits)),
            );
        match (r.disabled, r.hint) {
            (Some(why), _) if why != r.detail => {
                line = line.child(label(why).flex_shrink_0());
            }
            (None, Some(hint)) => {
                line = line.child(
                    label(hint)
                        .flex_shrink_0()
                        .font_family("JetBrains Mono")
                        .text_size(px(11.)),
                );
            }
            _ => {}
        }
        line.when(selected, |d| d.bg(rgb(SELECT)).border_color(rgb(0x5282b8)))
            .when(disabled, |d| d.opacity(0.55))
            .when(!disabled, |d| d.cursor_pointer())
            .on_mouse_move(cx.listener(move |d, _, _, cx| d.hover_row(pos, cx)))
            .on_click(cx.listener(move |d, _, _, cx| d.run_row(pos, cx)))
    }

    fn hover_row(&mut self, pos: usize, cx: &mut Context<Self>) {
        if let Some(Commands {
            view: View::Palette { list, .. },
            ..
        }) = &mut self.commands
            && list.selected() != pos
        {
            list.select(pos);
            cx.notify();
        }
    }
}

/// `text` with the query's matched chars (`hits`: ascending char indices) in the accent colour,
/// underlined.
fn highlighted(text: &str, hits: &[usize]) -> StyledText {
    let style = HighlightStyle {
        color: Some(rgb(HIT).into()),
        underline: Some(UnderlineStyle {
            thickness: px(1.),
            color: Some(rgb(HIT).into()),
            wavy: false,
        }),
        ..Default::default()
    };
    let mut runs: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
    let mut hits = hits.iter().copied().peekable();
    let mut open: Option<usize> = None;
    for (n, (at, _)) in text.char_indices().enumerate() {
        let hit = hits.next_if_eq(&n).is_some();
        match (hit, open) {
            (true, None) => open = Some(at),
            (false, Some(start)) => {
                runs.push((start..at, style));
                open = None;
            }
            _ => {}
        }
    }
    if let Some(start) = open {
        runs.push((start..text.len(), style));
    }
    StyledText::new(text.to_owned()).with_highlights(runs)
}
