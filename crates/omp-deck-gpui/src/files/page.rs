//! One file to read: its lines with syntax colours, what git calls changed, a search in it and a
//! selection that can go into the message.

use std::{cell::RefCell, ops::Range, path::PathBuf, sync::Arc};

use desktop::{
    Quote, Quoted,
    files::{FilesView, OpenFile},
    source::{Find, Mark as Change, Marks, Text},
};
use gpui::{prelude::*, *};

use super::message;
use crate::{
    Deck,
    changes::diff_document::{Hit, Lane, Mark, Offsets, Selection, token_color, word_bytes},
    chrome::{ink as rgb, *},
    inventory::tip,
    search::{Changed, Search},
};

const RED: u32 = 0xff8f8f;
const SURFACE: u32 = 0x101d30;
const ROW: Pixels = px(20.);
const GLYPH: Pixels = px(7.4);
/// Characters drawn of a line.
const COLUMNS: usize = 2000;

#[derive(Default)]
pub(super) struct Page {
    path: PathBuf,
    turn: u64,
    text: Option<Arc<Text>>,
    /// The jump last made.
    jumped: u64,
    /// The line (from 1) the last jump was for.
    at: Option<u32>,
    scroll: UniformListScrollHandle,
    offset: Pixels,
    widest: usize,
    selection: Option<Selection>,
    dragging: bool,
    autoscroll: bool,
    /// The search field, while it is open.
    find: Option<Entity<Search>>,
    needle: Option<Find>,
    /// What the file being opened was found by.
    wanted: Option<Find>,
    /// What `matches` was made for.
    matched: Option<(u64, Find)>,
    matches: Vec<(usize, Range<usize>)>,
    current: usize,
    named: RefCell<Option<Named>>,
    syntax: desktop::SyntaxCache,
    generation: u64,
    parsed: usize,
    colours: Option<desktop::Hl>,
}

/// The place the selection bar names, kept because all of a large file may be selected.
struct Named {
    turn: u64,
    selection: Selection,
    cwd: PathBuf,
    place: Option<SharedString>,
}

impl Page {
    pub(super) fn end_drag(&mut self) -> bool {
        std::mem::take(&mut self.dragging)
    }

    pub(super) fn clear_selection(&mut self) -> bool {
        self.selection.take().is_some()
    }

    pub(super) fn composing(&self, cx: &App) -> bool {
        self.find.as_ref().is_some_and(|f| f.read(cx).composing())
    }

    /// Marks these matches in the file that is about to be shown.
    pub(super) fn look_for(&mut self, find: Find) {
        self.wanted = Some(find);
    }

    /// Closes the search or drops the selection; false when there was neither.
    pub(super) fn escape(&mut self, w: &Window, cx: &App) -> bool {
        if let Some(find) = self.find.take_if(|f| {
            // A field left open goes with the second press.
            f.read(cx).focused(w) || self.selection.is_none()
        }) {
            drop(find);
            self.needle = None;
            return true;
        }
        self.clear_selection()
    }

    fn gutter(&self) -> Pixels {
        let lines = self.text.as_ref().map_or(1, |t| t.len()).max(10);
        GLYPH * (lines.ilog10() + 1) as f32 + px(20.)
    }

    fn view(&self) -> Bounds<Pixels> {
        self.scroll.0.borrow().base_handle.bounds()
    }

    fn max_offset(&self) -> Pixels {
        let room = self.view().size.width - self.gutter() - px(10.);
        (GLYPH * self.widest as f32 + px(28.) - room.max(px(60.))).max(px(0.))
    }

    /// The lines on screen, from 0.
    fn visible(&self) -> Range<usize> {
        let base = self.scroll.0.borrow().base_handle.clone();
        let top = (-base.offset().y / ROW).max(0.) as usize;
        top..top + (base.bounds().size.height / ROW).ceil().max(1.) as usize
    }

    fn show_line(&self, line: usize) {
        self.scroll
            .scroll_to_item_strict(line, ScrollStrategy::Center);
    }

    fn sync_matches(&mut self) {
        let Some(find) = self.needle.clone().filter(|f| !f.text.is_empty()) else {
            self.matches.clear();
            self.matched = None;
            return;
        };
        let of = (self.turn, find);
        if self.matched.as_ref() == Some(&of) {
            return;
        }
        self.matches = (self.text.as_ref())
            .map(|text| text.matches(&of.1))
            .unwrap_or_default();
        self.matched = Some(of);
        // The match nearest to where the reader is.
        let from = self
            .at
            .map_or(self.visible().start, |line| line as usize - 1);
        self.current = self
            .matches
            .iter()
            .position(|(line, _)| *line >= from)
            .unwrap_or(0);
    }

    fn next_match(&mut self, back: bool) {
        let n = self.matches.len();
        if n == 0 {
            return;
        }
        self.current = if back {
            (self.current + n - 1) % n
        } else {
            (self.current + 1) % n
        };
        let (line, range) = self.matches[self.current].clone();
        self.at = None;
        self.show_line(line);
        self.show_column(line, range);
    }

    /// Scrolls sideways until `range` of `line` is on screen.
    fn show_column(&mut self, line: usize, range: Range<usize>) {
        let Some(text) = self.text.as_ref().and_then(|t| t.line(line)) else {
            return;
        };
        let column = |byte: usize| text[..byte].chars().count() as f32 * GLYPH;
        let room = self.view().size.width - self.gutter() - px(40.);
        let (a, b) = (column(range.start), column(range.end));
        if a < self.offset || b > self.offset + room {
            self.offset = (a - room / 3.).clamp(px(0.), self.max_offset());
        }
    }

    /// The next or previous change git has in the file.
    fn next_change(&mut self, marks: &Marks, back: bool) {
        let here = self
            .at
            .unwrap_or_else(|| (self.visible().start + self.visible().len() / 2) as u32 + 1);
        let mut starts = marks.starts.iter().copied();
        let next = if back {
            starts.rfind(|&s| s < here).or(marks.starts.last().copied())
        } else {
            (starts.find(|&s| s > here)).or(marks.starts.first().copied())
        };
        if let Some(line) = next {
            self.at = Some(line);
            self.show_line(line as usize - 1);
        }
    }

    /// The selected lines in order: `(line, its text, the part selected)`.
    fn selected(&self) -> impl Iterator<Item = (usize, &str, Range<usize>)> {
        self.selection
            .zip(self.text.as_ref())
            .into_iter()
            .flat_map(|(selection, text)| {
                let (a, b) = selection.bounds();
                (a.slot..=b.slot).filter_map(move |line| {
                    let shown = text.line(line)?;
                    Some((line, shown, selection.range(line, shown)?))
                })
            })
    }

    fn selected_text(&self) -> Option<(usize, String)> {
        let mut out = String::new();
        let mut first = None;
        for (line, text, range) in self.selected() {
            if first.is_some() {
                out.push('\n');
            }
            first.get_or_insert(line);
            out.push_str(&text[range]);
        }
        Some((first?, out))
    }
}

impl Deck {
    /// Brings the page up to date with the file the panel has open.
    pub(super) fn sync_file(&mut self, cx: &mut Context<Self>) {
        let Some(file) = self
            .desktop
            .files()
            .filter(|v| v.reading)
            .and_then(|v| v.file.as_ref())
        else {
            return;
        };
        let page = &mut self.files.page;
        if page.path != file.path {
            *page = Page {
                path: file.path.clone(),
                jumped: page.jumped,
                wanted: page.wanted.take(),
                ..Page::default()
            };
        }
        if let Some(find) = page.wanted.take() {
            page.needle = Some(find);
            page.find = None;
        }
        if page.turn != file.turn {
            page.turn = file.turn;
            page.text = match &file.text {
                Some(Ok(text)) => Some(Arc::clone(text)),
                _ => None,
            };
            page.widest = (page.text.as_ref()).map_or(0, |t| t.widest.min(COLUMNS));
            page.selection = None;
            page.end_drag();
            page.generation += 1;
            page.parsed = 0;
        }
        let jump = (file.jump).filter(|j| page.text.is_some() && j.nr > page.jumped);
        if let Some(jump) = jump {
            page.jumped = jump.nr;
            page.at = jump.mark.then_some(jump.line);
            page.matched = None;
            let line = jump.line.saturating_sub(1) as usize;
            if jump.mark {
                page.show_line(line);
            } else {
                // Back to where it was read.
                page.scroll.scroll_to_item_strict(line, ScrollStrategy::Top);
            }
        }
        page.sync_matches();
        page.offset = page.offset.min(page.max_offset());
        let visible = page.visible();
        let Some(text) = page.text.clone() else {
            return;
        };
        page.colours =
            self.desktop
                .file_syntax(&page.syntax, page.generation, || desktop::Source {
                    path: file.name.clone(),
                    lang: String::new(),
                    lines: desktop::SourceLines::File(Arc::clone(&text)),
                    resets: Vec::new(),
                });
        // The worker stops after a while. It goes on when the reader gets that far.
        if let Some(done) = page.colours.as_ref().and_then(|c| c.parsed())
            && done > page.parsed
            && done < text.len()
            && visible.end + 200 > done
        {
            page.parsed = done;
            page.generation += 1;
            cx.notify();
        }
        // Where the list is drawn follows a jump only with this frame.
        let at = jump.map_or(visible.start as u32 + 1, |j| j.line);
        self.desktop.files_at(at);
    }

    /// Keys of the file on screen; false when it has no use for one.
    pub(super) fn page_key(
        &mut self,
        k: &Keystroke,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let m = k.modifiers;
        let primary = (m.control || m.platform) && !m.alt;
        let finding = (self.files.page.find.as_ref()).is_some_and(|f| f.read(cx).focused(w));
        let page = &mut self.files.page;
        match k.key.as_str() {
            "f" if primary && !m.shift => self.find_in_file(w, cx),
            "enter" if finding && !primary && !m.alt => page.next_match(m.shift),
            "f3" if !primary && !m.alt => page.next_match(m.shift),
            "f7" if !primary && !m.alt => {
                let marks = (self.desktop.files())
                    .and_then(|v| v.file.as_ref())
                    .map(|f| &f.marks);
                if let Some(marks) = marks {
                    page.next_change(marks, m.shift);
                }
            }
            _ if finding => return false,
            "c" if primary && !m.shift => return self.copy_file_selection(cx),
            "a" if primary && !m.shift => {
                let Some(last) = page.text.as_ref().map(|t| t.len() - 1) else {
                    return false;
                };
                page.selection = Some(Selection {
                    lane: Lane::Unified,
                    anchor: Mark { slot: 0, byte: 0 },
                    head: Mark {
                        slot: last,
                        byte: usize::MAX,
                    },
                });
            }
            key @ ("up" | "down" | "pageup" | "pagedown" | "home" | "end")
                if !m.alt && !m.shift =>
            {
                let height = page.view().size.height;
                let base = page.scroll.0.borrow().base_handle.clone();
                let max = base.max_offset().y;
                let step = match key {
                    "up" => -ROW * 2.,
                    "down" => ROW * 2.,
                    "pageup" => ROW - height,
                    "pagedown" => height - ROW,
                    "home" => -max,
                    _ => max,
                };
                let y = (base.offset().y - step).clamp(-max, px(0.));
                base.set_offset(point(base.offset().x, y));
            }
            _ => return false,
        }
        true
    }

    fn find_in_file(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let page = &mut self.files.page;
        // The search starts with what is selected, or with what the file was found by.
        let seed = page
            .selected_text()
            .map(|(_, text)| text)
            .filter(|t| !t.is_empty() && !t.contains('\n'))
            .or_else(|| page.needle.as_ref().map(|f| f.text.clone()));
        let field = page
            .find
            .get_or_insert_with(|| {
                let field = cx.new(|cx| Search::new("Find in this file", cx));
                cx.subscribe(&field, |d, field, _: &Changed, cx| {
                    let text = field.read(cx).value().to_owned();
                    let page = &mut d.files.page;
                    page.needle = Some(Find {
                        // Capitals are meant.
                        case: text.chars().any(char::is_uppercase),
                        text,
                        ..Find::default()
                    });
                    page.sync_matches();
                    if let Some((line, _)) = page.matches.get(page.current) {
                        page.show_line(*line);
                    }
                    cx.notify();
                })
                .detach();
                field
            })
            .clone();
        field.update(cx, |f, cx| {
            if let Some(seed) = seed {
                f.populate(&seed, cx);
                cx.emit(Changed);
            }
            f.focus_and_select(w, cx);
        });
    }

    pub(crate) fn copy_file_selection(&self, cx: &mut Context<Self>) -> bool {
        let Some((_, text)) = self
            .files
            .page
            .selected_text()
            .filter(|(_, t)| !t.is_empty())
        else {
            return false;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        true
    }

    /// The selected lines as part of the next message, the file named relative to `cwd`.
    pub(crate) fn quote_file(&self, cwd: &std::path::Path) -> Option<Quoted> {
        self.desktop.files().filter(|v| v.reading)?;
        let page = &self.files.page;
        let (first, text) = page.selected_text()?;
        let mut quote = Quote::new(cwd);
        quote.code(Some(&page.path.to_string_lossy()), None, &text, |i| {
            Some((first + i) as u32 + 1)
        });
        quote.finish()
    }

    fn file_bar(&self, view: &FilesView, file: &OpenFile, cx: &Context<Self>) -> Div {
        let marks = &file.marks;
        let page = &self.files.page;
        let glyph = |id: &'static str, glyph: &'static str, hint: &str| {
            icon_button(id, glyph).flex_none().tooltip(tip(hint))
        };
        let changes = marks.starts.len();
        row()
            .flex_shrink_0()
            .gap_1()
            .px_2()
            .py_1()
            .border_b_1()
            .border_color(rgb(LINE))
            .when(!self.files.rows.is_empty() || view.searching, |r| {
                r.child(
                    raised_button("file-results")
                        .map(compact)
                        .child(icon("\u{e048}").text_size(px(12.5)))
                        .child("Results")
                        .tooltip(tip("Back to the results · Escape"))
                        .on_click(cx.listener(|d, _, _, cx| {
                            d.desktop.files_reading(false);
                            cx.notify();
                        })),
                )
            })
            .child(
                div()
                    .id("file-path")
                    .min_w_0()
                    .flex_1()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis_start()
                    .font_family("JetBrains Mono")
                    .text_size(px(12.))
                    .child(file.name.clone())
                    .tooltip(tip(&file.path.display().to_string())),
            )
            .when(page.text.as_ref().is_some_and(|t| t.lossy), |r| {
                r.child(info_badge("not UTF-8").flex_none())
            })
            .when(marks.untracked, |r| {
                r.child(info_badge("untracked").flex_none())
            })
            .when(changes > 0, |r| {
                r.child(
                    info_badge(match changes {
                        1 => "1 change".to_owned(),
                        n => format!("{n} changes"),
                    })
                    .flex_none(),
                )
                .child(
                    glyph("file-previous", "\u{e070}", "Previous change · Shift+F7")
                        .on_click(cx.listener(|d, _, _, cx| d.step_change(true, cx))),
                )
                .child(
                    glyph("file-next", "\u{e06d}", "Next change · F7")
                        .on_click(cx.listener(|d, _, _, cx| d.step_change(false, cx))),
                )
            })
            .when(changes > 0 || marks.untracked, |r| {
                r.child(
                    glyph(
                        "file-diff",
                        "\u{e0e4}",
                        "Show its changes in the Changes panel",
                    )
                    .on_click(cx.listener(|d, _, _, cx| {
                        d.desktop.files_changes();
                        cx.notify();
                    })),
                )
            })
            .child(
                glyph("file-find", "\u{e151}", "Find in this file · Ctrl+F").on_click(cx.listener(
                    |d, _, w, cx| {
                        d.find_in_file(w, cx);
                        cx.notify();
                    },
                )),
            )
            .child(
                glyph("file-copy", "\u{e09e}", "Copy the path").on_click(cx.listener(
                    |d, _, _, cx| {
                        d.desktop.files_copy_path();
                        cx.notify();
                    },
                )),
            )
            .child(
                glyph("file-reveal", "\u{e247}", "Show it in the file manager")
                    .on_click(cx.listener(|d, _, _, _| d.desktop.files_reveal())),
            )
            .child(
                glyph(
                    "file-external",
                    "\u{e0b9}",
                    "Open with the program your desktop has for it",
                )
                .on_click(cx.listener(|d, _, _, _| d.desktop.files_external())),
            )
    }

    fn step_change(&mut self, back: bool, cx: &mut Context<Self>) {
        if let Some(file) = self.desktop.files().and_then(|v| v.file.as_ref()) {
            self.files.page.next_change(&file.marks, back);
            cx.notify();
        }
    }

    fn find_bar(&self, cx: &Context<Self>) -> Option<Div> {
        let page = &self.files.page;
        let field = page.find.clone()?;
        let empty = page.needle.as_ref().is_none_or(|f| f.text.is_empty());
        let count = match page.matches.len() {
            _ if empty => String::new(),
            0 => "No match".to_owned(),
            n => format!("{} of {n}", page.current + 1),
        };
        let step = |id: &'static str, glyph: &'static str, hint: &str, back: bool| {
            icon_button(id, glyph)
                .flex_none()
                .tooltip(tip(hint))
                .on_click(cx.listener(move |d, _, _, cx| {
                    d.files.page.next_match(back);
                    cx.notify();
                }))
        };
        Some(
            row()
                .flex_shrink_0()
                .gap_1()
                .px_2()
                .py_1()
                .border_b_1()
                .border_color(rgb(LINE))
                .child(div().flex_1().min_w_0().child(field))
                .child(label(count).flex_none())
                .child(step(
                    "find-previous",
                    "\u{e070}",
                    "Previous match · Shift+Enter",
                    true,
                ))
                .child(step("find-next", "\u{e06d}", "Next match · Enter", false))
                .child(
                    icon_button("find-close", "\u{e1b2}")
                        .flex_none()
                        .tooltip(tip("Close · Escape"))
                        .on_click(cx.listener(|d, _, w, cx| {
                            d.files.page.find = None;
                            d.files.page.needle = None;
                            d.focus_file(w, cx);
                            cx.notify();
                        })),
                ),
        )
    }

    pub(super) fn file_page(&self, view: &FilesView, file: &OpenFile, cx: &Context<Self>) -> Div {
        let page = &self.files.page;
        let shell = panel()
            .rounded_lg()
            .shadow_sm()
            .flex_1()
            .child(self.file_bar(view, file, cx));
        let text = match &file.text {
            None => {
                return shell.child(
                    row()
                        .flex_1()
                        .justify_center()
                        .child(busy_ring())
                        .child(label("Reading the file…")),
                );
            }
            Some(Err(why)) => {
                return shell.child(
                    message("\u{e0c0}", "Not shown here", why.clone()).child(
                        raised_button("file-elsewhere")
                            .child("Open with another program")
                            .on_click(cx.listener(|d, _, _, _| d.desktop.files_external())),
                    ),
                );
            }
            Some(Ok(text)) if text.is_empty() => {
                return shell.child(message("\u{e0c0}", "This file is empty", ""));
            }
            Some(Ok(text)) => text,
        };
        let lines = crate::scrollbar::uniform(
            "file-scroll",
            &page.scroll,
            uniform_list(
                "file-lines",
                text.len(),
                cx.processor(|d, range: Range<usize>, _, cx| {
                    range.map(|i| d.file_line(i, cx)).collect::<Vec<_>>()
                }),
            )
            .track_scroll(&page.scroll)
            .w_full()
            .flex_1()
            .min_h_0(),
        );
        let bar = self.file_selection_bar(cx).map(|bar| {
            column()
                .absolute()
                .left(px(10.))
                .right(px(10.))
                .bottom(px(10.))
                .items_center()
                .child(bar)
        });
        shell.children(self.find_bar(cx)).child(
            column()
                .relative()
                .flex_1()
                .on_scroll(cx.listener(|d, e: &ScrollEvent, _, cx| {
                    let delta = e.delta.pixel_delta(px(24.));
                    let dx = if e.modifiers.shift && delta.x == px(0.) {
                        delta.y
                    } else {
                        delta.x
                    };
                    let page = &mut d.files.page;
                    let next = (page.offset - dx).clamp(px(0.), page.max_offset());
                    if dx != px(0.) && next != page.offset {
                        page.offset = next;
                        cx.notify();
                    }
                }))
                .child(lines)
                .children(bar),
        )
    }

    fn file_line(&self, i: usize, cx: &mut Context<Self>) -> AnyElement {
        let page = &self.files.page;
        let blank = div().h(ROW).w_full();
        let Some(text) = page.text.as_ref().and_then(|t| t.line(i)) else {
            return blank.into_any_element();
        };
        let number = i as u32 + 1;
        let marks = (self.desktop.files())
            .and_then(|v| v.file.as_ref())
            .map(|f| &f.marks);
        let mark = marks.and_then(|m| m.of(number));
        // Lines gone from the start have no line above them.
        let top = i == 0 && marks.is_some_and(|m| m.of(0).is_some());
        let (display, offsets) = Offsets::show(text, COLUMNS);
        let mut spans = Vec::new();
        if let Some(tokens) = page.colours.as_ref().and_then(|c| c.line(i, text)) {
            let mut start = 0;
            for token in tokens {
                let end = token.end as usize;
                if end > start && end <= text.len() && text.is_char_boundary(end) {
                    let (a, b) = (offsets.display(start), offsets.display(end));
                    if a < b
                        && let Some(color) = token_color(token.tok)
                    {
                        spans.push((
                            a..b,
                            HighlightStyle {
                                color: Some(rgb(color).into()),
                                ..Default::default()
                            },
                        ));
                    }
                    start = end;
                }
            }
        }
        let first = page.matches.partition_point(|(line, _)| *line < i);
        let found: Vec<_> = page.matches[first..]
            .iter()
            .enumerate()
            .take_while(|(_, (line, _))| *line == i)
            .filter_map(|(k, (_, range))| {
                let (a, b) = (offsets.display(range.start), offsets.display(range.end));
                let strong = first + k == page.current;
                (a < b).then(|| {
                    (
                        a..b,
                        HighlightStyle {
                            background_color: Some(
                                rgb(GOLD).alpha(if strong { 0.55 } else { 0.24 }).into(),
                            ),
                            ..Default::default()
                        },
                    )
                })
            })
            .collect();
        if !found.is_empty() {
            spans = combine_highlights(spans, found).collect();
        }
        let selected = page.selection.and_then(|s| s.range(i, text));
        if let Some(range) = &selected {
            let (a, b) = (offsets.display(range.start), offsets.display(range.end));
            if a < b {
                spans = selected_spans(spans, a..b);
            }
        }
        let styled = StyledText::new(display).with_highlights(spans);
        let hit = std::rc::Rc::new(Hit::new(styled.layout().clone(), offsets));
        let pressed = hit.clone();
        blank
            .id(("file-line", i))
            .flex()
            .items_center()
            .font_family("JetBrains Mono")
            .text_size(px(12.))
            .line_height(px(17.))
            .when(page.at == Some(number), |d| d.bg(rgb(BLUE).alpha(0.13)))
            .child(
                div()
                    .relative()
                    .flex_none()
                    .h_full()
                    .w(page.gutter())
                    .pr(px(9.))
                    .flex()
                    .items_center()
                    .justify_end()
                    .bg(rgb(SURFACE))
                    .text_color(rgb(if page.at == Some(number) { INK } else { MUTED }))
                    .child(number.to_string())
                    .children(mark.map(|mark| {
                        let bar = div().absolute().right_0();
                        match mark {
                            Change::Added => bar.top_0().h_full().w(px(3.)).bg(rgb(TEAL)),
                            Change::Changed => bar.top_0().h_full().w(px(3.)).bg(rgb(GOLD)),
                            Change::Removed => bar.bottom_0().h(px(3.)).w(px(9.)).bg(rgb(RED)),
                        }
                    }))
                    .when(top, |d| {
                        d.child(
                            div()
                                .absolute()
                                .right_0()
                                .top_0()
                                .h(px(3.))
                                .w(px(9.))
                                .bg(rgb(RED)),
                        )
                    }),
            )
            .child(
                div()
                    .id(("file-code", i))
                    .relative()
                    .min_w_0()
                    .flex_1()
                    .h_full()
                    .overflow_hidden()
                    .cursor(CursorStyle::IBeam)
                    .child(
                        div()
                            .absolute()
                            .left(-page.offset)
                            .top(px(1.5))
                            .pl(px(7.))
                            .whitespace_nowrap()
                            .child(styled),
                    )
                    .when(
                        selected.is_some_and(|r| r.is_empty()) && text.is_empty(),
                        |d| {
                            d.child(
                                div()
                                    .absolute()
                                    .left(px(7.))
                                    .top_0()
                                    .h_full()
                                    .w(GLYPH)
                                    .bg(selection_fill()),
                            )
                        },
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |d, e: &MouseDownEvent, w, cx| {
                            let byte = pressed.byte_at(e.position.x);
                            d.start_file_selection(Mark { slot: i, byte }, e, w, cx);
                        }),
                    ),
            )
            .on_mouse_move(cx.listener(move |d, e: &MouseMoveEvent, _, cx| {
                let page = &mut d.files.page;
                if e.pressed_button == Some(MouseButton::Left)
                    && page.dragging
                    && let Some(selection) = &mut page.selection
                {
                    let head = Mark {
                        slot: i,
                        byte: hit.byte_at(e.position.x),
                    };
                    if selection.head != head {
                        selection.head = head;
                        cx.notify();
                    }
                }
            }))
            .into_any_element()
    }

    fn start_file_selection(
        &mut self,
        at: Mark,
        e: &MouseDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus_file(w, cx);
        let page = &mut self.files.page;
        let Some(text) = page.text.as_ref().and_then(|t| t.line(at.slot)) else {
            return;
        };
        if e.modifiers.shift
            && let Some(selection) = &mut page.selection
        {
            selection.head = at;
        } else {
            let (a, b) = match e.click_count {
                0 | 1 => (at.byte, at.byte),
                2 => word_bytes(text, at.byte),
                _ => (0, text.len()),
            };
            let mark = |byte| Mark {
                slot: at.slot,
                byte,
            };
            page.selection = Some(Selection {
                lane: Lane::Unified,
                anchor: mark(a),
                head: mark(b),
            });
        }
        page.at = None;
        page.dragging = true;
        w.prevent_default();
        cx.notify();
    }

    /// `frame` following drags in the file inside it.
    pub(super) fn page_drag_area(&self, frame: Div, cx: &Context<Self>) -> Div {
        frame
            .capture_any_mouse_down(cx.listener(|d, e: &MouseDownEvent, _, cx| {
                if e.button == MouseButton::Left
                    && !e.modifiers.shift
                    && !d.on_selection_bar(e.position)
                    && d.files.clear_selection()
                {
                    cx.notify();
                }
            }))
            .on_mouse_move(cx.listener(|d, e: &MouseMoveEvent, w, cx| {
                if e.pressed_button != Some(MouseButton::Left) {
                    if d.files.end_drag() {
                        cx.notify();
                    }
                    return;
                }
                let page = &mut d.files.page;
                let bounds = page.view();
                let outside = e.position.y < bounds.top() || e.position.y >= bounds.bottom();
                if page.dragging && !page.autoscroll && outside {
                    page.autoscroll = true;
                    cx.on_next_frame(w, Self::scroll_file_selection);
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|d, _, _, cx| {
                    if d.files.end_drag() {
                        cx.notify();
                    }
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|d, _, _, cx| {
                    if d.files.end_drag() {
                        cx.notify();
                    }
                }),
            )
    }

    /// A drag beyond the file's edge goes on selecting.
    fn scroll_file_selection(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let page = &mut self.files.page;
        page.autoscroll = false;
        if !page.dragging {
            return;
        }
        let base = page.scroll.0.borrow().base_handle.clone();
        let (bounds, y) = (base.bounds(), w.mouse_position().y);
        let down = y >= bounds.bottom();
        if !down && y >= bounds.top() {
            return;
        }
        let spill = if down {
            y - bounds.bottom()
        } else {
            bounds.top() - y
        };
        let step = (px(12.) + spill * 0.3).min(px(54.));
        let old = base.offset();
        let next = (old.y + if down { -step } else { step }).clamp(-base.max_offset().y, px(0.));
        base.set_offset(point(old.x, next));
        let last = page.text.as_ref().map_or(0, |t| t.len() - 1);
        let visible = page.visible();
        if let Some(selection) = &mut page.selection {
            selection.head = if down {
                Mark {
                    slot: (visible.end - 1).min(last),
                    byte: usize::MAX,
                }
            } else {
                Mark {
                    slot: visible.start,
                    byte: 0,
                }
            };
        }
        if next != old.y {
            page.autoscroll = true;
            cx.on_next_frame(w, Self::scroll_file_selection);
        }
        cx.notify();
    }

    fn file_selection_bar(&self, cx: &Context<Self>) -> Option<Stateful<Div>> {
        let page = &self.files.page;
        let selection = page
            .selection
            .filter(|s| !page.dragging && s.anchor != s.head)?;
        let cwd = (self.tabs.iter())
            .find(|tab| Some(tab.uid) == self.desktop.active())
            .map(|tab| &tab.cwd);
        let mut named = page.named.borrow_mut();
        let fresh = (named.as_ref()).is_some_and(|named| {
            named.turn == page.turn && named.selection == selection && Some(&named.cwd) == cwd
        });
        if !fresh {
            *named = cwd.map(|cwd| {
                let place = self.quote_file(cwd).and_then(|quoted| quoted.place);
                Named {
                    turn: page.turn,
                    selection,
                    cwd: cwd.clone(),
                    place: place.map(SharedString::from),
                }
            });
        }
        let place = named.as_ref().and_then(|named| named.place.clone());
        Some(self.selection_bar(crate::selection_bar::Source::File, place, cx))
    }
}

#[cfg(test)]
mod tests {
    use super::{Arc, Find, Lane, Mark, Page, Selection, Text};

    fn page(text: &str) -> Page {
        Page {
            text: Some(Arc::new(Text::new(text.into(), false, None))),
            turn: 1,
            ..Page::default()
        }
    }

    #[test]
    fn a_selection_made_upwards_keeps_its_blank_lines_and_its_first_line() {
        let mut page = page("one\ntwo é\n\nfour\n");
        let mark = |slot, byte| Mark { slot, byte };
        page.selection = Some(Selection {
            lane: Lane::Unified,
            anchor: mark(3, 2),
            head: mark(1, 4),
        });
        let (first, text) = page.selected_text().expect("selected");
        assert_eq!((first, text.as_str()), (1, "é\n\nfo"));
        // Select all.
        page.selection = Some(Selection {
            lane: Lane::Unified,
            anchor: mark(0, 0),
            head: mark(3, usize::MAX),
        });
        let (first, text) = page.selected_text().expect("selected");
        assert_eq!((first, text.as_str()), (0, "one\ntwo é\n\nfour"));
        assert!(page.clear_selection() && page.selected_text().is_none());
    }

    #[test]
    fn a_search_starts_where_the_reader_is_and_goes_round() {
        let mut page = page("x\nx x\n\nx\n");
        page.at = Some(2);
        page.needle = Some(Find {
            text: "x".into(),
            ..Find::default()
        });
        page.sync_matches();
        assert_eq!((page.matches.len(), page.current), (4, 1));
        for expected in [2, 3, 0] {
            page.next_match(false);
            assert_eq!(page.current, expected);
        }
        page.next_match(true);
        assert_eq!(page.current, 3);
        // An empty field finds nothing.
        page.needle = Some(Find::default());
        page.sync_matches();
        page.next_match(false);
        assert!(page.matches.is_empty());
    }
}
