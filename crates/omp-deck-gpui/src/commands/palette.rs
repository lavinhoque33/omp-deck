//! The command center and quick switcher: one ranked list over a contextual selection card.

use std::{ops::Range, time::Duration};

use super::{Commands, View};
use crate::{Deck, NativeAction, chrome::ink as rgb, chrome::*, search::Search};
use desktop::{NativePalette, PalettePreview, PaletteRow};
use gpui::{prelude::*, *};

const ROW: f32 = 33.;
const SECTION: f32 = 25.;
const MAX_RESULTS_HEIGHT: f32 = 240.;
const OUTLINE: u32 = 0x5282b8;
const PREVIEW_DELAY: Duration = Duration::from_millis(140);

/// Only headings occupy extra display indices; all actions still take the original rank index.
pub(super) struct Palette {
    pub(super) list: NativePalette,
    pub(super) search: Entity<Search>,
    results: ListState,
    sections: Vec<usize>,
    searching: bool,
    expanded: bool,
    files: SessionPreview,
    revision: u64,
    pending: Option<Task<()>>,
}

#[derive(Default)]
struct SessionPreview {
    model: Option<SharedString>,
    branch: Option<SharedString>,
    latest_response: Option<SharedString>,
}

impl Palette {
    pub(super) fn new(list: NativePalette, search: Entity<Search>) -> Self {
        let mut palette = Self {
            list,
            search,
            results: ListState::new(0, ListAlignment::Top, px(360.)),
            sections: Vec::new(),
            searching: false,
            expanded: true,
            files: SessionPreview::default(),
            revision: 0,
            pending: None,
        };
        palette.index_sections();
        palette
    }

    pub(super) fn set_query(&mut self, query: &str) {
        self.list.set_query(query);
        self.searching = !query.trim().is_empty();
        self.index_sections();
    }

    fn index_sections(&mut self) {
        self.sections.clear();
        if self.searching {
            if !self.list.is_empty() {
                self.sections.push(0);
            }
        } else {
            let mut last = None;
            for pos in 0..self.list.len() {
                let group = self.list.group(pos);
                if group != last && group.is_some() {
                    self.sections.push(pos + self.sections.len());
                }
                last = group;
            }
        }
        self.results.reset(self.list.len() + self.sections.len());
    }

    pub(super) fn step(&mut self, step: isize) -> bool {
        if self.list.is_empty() {
            return false;
        }
        let before = self.list.selected();
        self.list.step(step);
        let selected = self.list.selected();
        // Each successive heading's display index is its rank index plus its section index.
        // Walk only the section starts (never construct rows to locate the selected item).
        let preceding = self
            .sections
            .iter()
            .enumerate()
            .take_while(|&(i, &start)| start - i <= selected)
            .count();
        self.results.scroll_to_reveal_item(selected + preceding);
        before != selected
    }
}

impl Deck {
    pub(super) fn refresh_palette_preview(&mut self, cx: &mut Context<Self>) {
        let Some(Commands {
            view: View::Palette(palette),
            ..
        }) = &mut self.commands
        else {
            return;
        };
        palette.pending = None;
        palette.files = SessionPreview::default();
        palette.revision += 1;
        if !palette.expanded {
            return;
        }
        let pos = palette.list.selected();
        let Some((cwd, session)) = self.desktop.preview_source(&palette.list, pos) else {
            return;
        };
        let search_id = palette.search.entity_id();
        let revision = palette.revision;
        palette.pending = Some(cx.spawn(async move |deck, cx| {
            cx.background_executor().timer(PREVIEW_DELAY).await;
            let preview = cx
                .background_executor()
                .spawn(async move { PalettePreview::read(&cwd, session.as_deref()) })
                .await;
            let _ = deck.update(cx, |deck, cx| {
                let Some(Commands {
                    view: View::Palette(palette),
                    ..
                }) = &mut deck.commands
                else {
                    return;
                };
                // A different query can reuse the same row index. A different overlay can reuse
                // the same revision. Accept the result only for the exact originating selection.
                if palette.search.entity_id() != search_id || palette.revision != revision {
                    return;
                }
                if let Some(task) = palette.pending.take() {
                    task.detach();
                }
                palette.files = SessionPreview {
                    model: preview.model.map(Into::into),
                    branch: preview.branch.map(Into::into),
                    latest_response: preview.latest_response.map(Into::into),
                };
                cx.notify();
            });
        }));
    }

    pub(super) fn toggle_palette_preview(&mut self, cx: &mut Context<Self>) {
        if let Some(Commands {
            view: View::Palette(palette),
            ..
        }) = &mut self.commands
            && !palette.list.is_empty()
        {
            palette.expanded = !palette.expanded;
            self.refresh_palette_preview(cx);
            cx.notify();
        }
    }

    pub(super) fn palette_panel(
        &self,
        action: NativeAction,
        palette: &Palette,
        viewport: Size<Pixels>,
        cx: &Context<Self>,
    ) -> Div {
        let switching = action == NativeAction::Switcher;
        let (title, chord, glyph) = if switching {
            ("Quick switcher", "Ctrl+Shift+E", "\u{e408}")
        } else {
            ("Command center", "Ctrl+Shift+K", "\u{e106}")
        };
        let selected = palette.list.row(palette.list.selected());
        let wide = viewport.width >= px(940.) && viewport.height >= px(580.);
        let enter = match selected.as_ref() {
            Some(r) if r.disabled.is_some() => "Unavailable",
            Some(_) if switching => "Go to",
            Some(_) => "Run",
            None => "",
        };
        let results = if palette.list.is_empty() {
            column()
                .h(px(88.))
                .items_center()
                .justify_center()
                .gap_1()
                .child(label("No matches").text_color(rgb(INK)))
                .child(label("Try a different search"))
        } else {
            let height = ROW * palette.list.len() as f32 + SECTION * palette.sections.len() as f32;
            column()
                .h(if wide {
                    (viewport.height * 0.52).min(px(400.))
                } else {
                    px((height + 10.).min(MAX_RESULTS_HEIGHT))
                })
                .min_h(px(60.))
                .flex_shrink_1()
                .child(crate::scrollbar::scrollable(
                    "palette-scroll",
                    &palette.results,
                    list(
                        palette.results.clone(),
                        cx.processor(|d, index, _, cx| d.palette_item(index, cx)),
                    )
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .px_1()
                    .py_1(),
                ))
        }
        .rounded_lg()
        .border_1()
        .border_color(rgb(LINE))
        .bg(rgb(PANEL))
        .overflow_hidden();

        let content = if wide {
            row()
                .items_stretch()
                .min_h_0()
                .child(results.flex_1())
                .when_some(selected, |r, item| {
                    r.child(self.palette_selection(palette, item, true, cx).w(px(336.)))
                })
        } else {
            column()
                .gap_2()
                .child(results)
                .when_some(selected, |c, item| {
                    c.child(self.palette_selection(palette, item, false, cx))
                })
        };
        panel()
            .shadow_lg()
            .w(px(if wide { 988. } else { 648. }))
            .max_w_full()
            .max_h_full()
            .p_2()
            .gap_2()
            .child(
                row()
                    .flex_shrink_0()
                    .px_1()
                    .child(icon(glyph).text_color(rgb(BLUE)))
                    .child(heading(title).flex_1().text_size(px(14.)))
                    .child(keycaps(chord)),
            )
            .child(palette.search.clone())
            .child(content)
            .child(
                row()
                    .px_1()
                    .gap_3()
                    .flex_wrap()
                    .flex_shrink_0()
                    .when(!enter.is_empty(), |footer| {
                        footer
                            .child(key_hint("↑+↓", "Navigate"))
                            .child(key_hint("Enter", enter))
                            .child(key_hint("F1", "Preview"))
                    })
                    .child(div().flex_1())
                    .child(key_hint("Esc", "Close")),
            )
    }

    fn palette_item(&self, index: usize, cx: &Context<Self>) -> AnyElement {
        let Some(Commands {
            action,
            view: View::Palette(palette),
        }) = &self.commands
        else {
            return div().into_any_element();
        };
        match palette.sections.binary_search(&index) {
            Ok(section) => {
                let title = if palette.searching {
                    "Search results"
                } else {
                    palette.list.group(index - section).unwrap_or_default()
                };
                row()
                    .h(px(SECTION))
                    .px_2()
                    .gap_2()
                    .flex_shrink_0()
                    .child(
                        label(title.to_owned())
                            .text_size(px(11.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(if title == "Recent" { BLUE } else { MUTED }))
                            .flex_shrink_0(),
                    )
                    .child(div().h(px(1.)).flex_1().bg(rgb(LINE)))
                    .into_any_element()
            }
            Err(prior_sections) => {
                let pos = index - prior_sections;
                let Some(mut r) = palette.list.row(pos) else {
                    return div().into_any_element();
                };
                if *action == NativeAction::Palette
                    && !palette.searching
                    && let Some((prefix, command)) = r.label.split_once(':')
                    && palette.list.group(pos) == Some(prefix)
                {
                    let command = command.trim_start();
                    let prefix_len = r.label.len() - command.len();
                    r.label.drain(..prefix_len);
                }
                self.palette_row(pos, r, pos == palette.list.selected(), cx)
                    .into_any_element()
            }
        }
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
        let detail_is_reason = r.disabled.is_some_and(|why| why == r.detail);
        let detail = if let Some(why) = r.disabled.filter(|_| r.detail.is_empty()) {
            Some(label(why).text_color(rgb(GOLD)))
        } else if r.detail.is_empty() {
            None
        } else {
            Some(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(if detail_is_reason { GOLD } else { MUTED }))
                    .child(highlighted(r.detail, &r.detail_hits)),
            )
        };
        row()
            .id(("command-row", pos))
            .h(px(ROW))
            .flex_shrink_0()
            .px_2()
            .rounded_md()
            .border_1()
            .border_color(transparent_black())
            .child(
                row()
                    .size(px(23.))
                    .flex_shrink_0()
                    .justify_center()
                    .rounded_sm()
                    .bg(rgb(PANEL))
                    .child(icon(r.icon).text_size(px(14.)).text_color(rgb(tint))),
            )
            .child(
                div()
                    .truncate()
                    .min_w_0()
                    .max_w(px(360.))
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(if disabled { MUTED } else { INK }))
                    .child(highlighted(r.label, &r.label_hits)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .when_some(detail, |d, detail| d.child(detail.truncate())),
            )
            .when_some(r.hint, |d, hint| d.child(keycaps(hint)))
            .when(selected, crate::chrome::chosen_row)
            .when_some(r.disabled, |d, why| d.tooltip(crate::inventory::tip(why)))
            .on_mouse_move(cx.listener(move |d, _, _, cx| d.hover_row(pos, cx)))
            .when(!disabled, |d| {
                d.cursor_pointer()
                    .on_click(cx.listener(move |d, _, _, cx| d.run_row(pos, cx)))
            })
    }

    fn palette_selection(
        &self,
        palette: &Palette,
        r: PaletteRow,
        wide: bool,
        cx: &Context<Self>,
    ) -> Div {
        let header = section_header("launcher-preview")
            .px_2()
            .child(label("Preview").text_color(rgb(BLUE)).flex_shrink_0())
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .when(!wide || !palette.expanded, |d| {
                        d.child(heading(r.label.clone()).text_size(px(13.)))
                    }),
            )
            .child(
                icon(if palette.expanded {
                    "\u{e06d}"
                } else {
                    "\u{e06f}"
                })
                .text_size(px(14.))
                .flex_shrink_0(),
            )
            .on_click(cx.listener(|d, _, _, cx| d.toggle_palette_preview(cx)));
        let card = column().flex_shrink_0().child(header);
        if !palette.expanded {
            return card;
        }

        let preview = self
            .desktop
            .palette_preview(&palette.list, palette.list.selected());
        let mut body = column().gap_2().p_2().flex_shrink_0().when(wide, |b| {
            b.p_3()
                .gap_3()
                .child(div().font_weight(FontWeight::SEMIBOLD).child(r.label))
        });
        if let Some(why) = r.disabled {
            body = body.child(
                row()
                    .items_start()
                    .child(icon("\u{e077}").text_size(px(14.)).text_color(rgb(GOLD)))
                    .child(
                        label(why)
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.))
                            .text_color(rgb(GOLD)),
                    ),
            );
        }
        let (mut model, mut branch, mut latest_response) = (None, None, None);
        let mut facts = row().gap_1().flex_wrap();
        let mut has_facts = false;
        if let Some(preview) = preview {
            if let Some(summary) = preview.summary {
                body = body.child(label(summary).text_size(px(12.)).text_color(rgb(INK)));
            }
            if let Some(context) = preview.context {
                body = body.child(
                    row()
                        .child(label("Target").text_size(px(11.)).flex_shrink_0())
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.))
                                .text_color(rgb(INK))
                                .child(context),
                        ),
                );
            }
            for (key, value) in [("Project", preview.project), ("Activity", preview.activity)] {
                if let Some(value) = value {
                    facts = facts.child(preview_fact(key, value.into()));
                    has_facts = true;
                }
            }
            model = preview.model.map(Into::into);
            branch = preview.branch.map(Into::into);
            latest_response = preview.latest_response.map(Into::into);
        }
        for (key, value, cached) in [
            ("Model", model, &palette.files.model),
            ("Branch", branch, &palette.files.branch),
        ] {
            if let Some(value) = value.or_else(|| cached.clone()) {
                facts = facts.child(preview_fact(key, value));
                has_facts = true;
            }
        }
        body = body.when(has_facts, |d| d.child(facts));
        if let Some(response) = latest_response.or_else(|| palette.files.latest_response.clone()) {
            body = body.child(
                column()
                    .gap(px(2.))
                    .pt_1()
                    .border_t_1()
                    .border_color(rgb(LINE))
                    .child(
                        label("Latest response")
                            .text_size(px(11.))
                            .text_color(rgb(BLUE)),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(INK))
                            .whitespace_normal()
                            .child(response),
                    ),
            );
        }
        card.rounded_lg()
            .bg(rgb(PANEL))
            .border_1()
            .border_color(rgb(LINE))
            .child(
                column()
                    .id("launcher-preview-body")
                    .when(wide, |c| c.flex_1())
                    .when(!wide, |c| c.max_h(px(152.)))
                    .map(crate::scrollbar::vertical)
                    .child(body),
            )
    }

    fn hover_row(&mut self, pos: usize, cx: &mut Context<Self>) {
        if let Some(Commands {
            view: View::Palette(palette),
            ..
        }) = &mut self.commands
            && palette.list.selected() != pos
        {
            palette.list.select(pos);
            self.refresh_palette_preview(cx);
            cx.notify();
        }
    }
}

fn keycaps(chord: &'static str) -> Div {
    row()
        .gap(px(3.))
        .flex_shrink_0()
        .children(chord.split('+').map(|key| {
            row()
                .h(px(20.))
                .min_w(px(20.))
                .justify_center()
                .px(px(4.))
                .rounded_sm()
                .border_1()
                .border_color(rgb(OUTLINE))
                .bg(rgb(SELECT))
                .shadow_sm()
                .text_color(rgb(INK))
                .text_size(px(11.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(key)
        }))
}

fn key_hint(chord: &'static str, name: &'static str) -> Div {
    row()
        .gap(px(5.))
        .flex_shrink_0()
        .child(keycaps(chord))
        .child(label(name).text_size(px(11.)))
}

fn preview_fact(key: &'static str, value: SharedString) -> Div {
    row()
        .gap_1()
        .max_w(px(255.))
        .min_w_0()
        .px_2()
        .py(px(2.))
        .rounded_md()
        .bg(rgb(PANEL))
        .border_1()
        .border_color(rgb(LINE))
        .child(label(key).text_size(px(11.)).flex_shrink_0())
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_size(px(12.))
                .text_color(rgb(INK))
                .child(value),
        )
}

/// `text` with the query's matched chars (`hits`: ascending char indices) in the accent colour,
/// underlined.
fn highlighted(text: String, hits: &[usize]) -> StyledText {
    if hits.is_empty() {
        return StyledText::new(text);
    }
    let style = HighlightStyle {
        color: Some(rgb(BLUE).into()),
        underline: Some(UnderlineStyle {
            thickness: px(1.),
            color: Some(rgb(BLUE).into()),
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
    StyledText::new(text).with_highlights(runs)
}
