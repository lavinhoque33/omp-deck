use std::{borrow::Cow, ops::Range};

use gpui::{prelude::*, *};

use super::chrome::{BLUE, INK, LINE, MUTED, icon};
use crate::chrome::ink as rgb;

const KEY_CONTEXT: &str = "SessionSearch";
const FONT_SIZE: Pixels = px(13.);
const LINE_HEIGHT: Pixels = px(18.);

#[derive(Action, Clone, Copy, PartialEq)]
#[action(namespace = session_search, no_json, no_register)]
enum Command {
    Left,
    Right,
    SelectLeft,
    SelectRight,
    Home,
    End,
    SelectHome,
    SelectEnd,
    SelectAll,
    Backspace,
    Delete,
    Copy,
    Cut,
    Paste,
}

pub(super) struct Changed;

pub(super) struct Search {
    focus: FocusHandle,
    placeholder: SharedString,
    value: SharedString,
    // GPUI's line geometry and Rust strings both use UTF-8 byte offsets.
    anchor: usize,
    caret: usize,
    marked: Option<Range<usize>>,
    dragging: bool,
    layout: Option<Line>,
    masked: bool,
    glyph: &'static str,
}

impl EventEmitter<Changed> for Search {}

impl Search {
    pub(super) fn new(placeholder: &'static str, cx: &mut Context<Self>) -> Self {
        Self {
            focus: cx.focus_handle(),
            placeholder: single_line(placeholder).into(),
            value: "".into(),
            anchor: 0,
            caret: 0,
            marked: None,
            dragging: false,
            layout: None,
            masked: false,
            glyph: "\u{e151}",
        }
    }

    /// A one-line value field led by `glyph` instead of the magnifier.
    pub(super) fn with_glyph(
        placeholder: &'static str,
        glyph: &'static str,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            glyph,
            ..Self::new(placeholder, cx)
        }
    }

    pub(super) fn masked(cx: &mut Context<Self>) -> Self {
        Self {
            masked: true,
            ..Self::new("Enter a private value", cx)
        }
    }

    pub(super) fn value(&self) -> &str {
        &self.value
    }

    /// Update from the owning model without feeding its own change back into validation.
    pub(super) fn populate(&mut self, text: &str, cx: &mut Context<Self>) {
        self.value = single_line(text).into();
        self.anchor = self.value.len();
        self.caret = self.anchor;
        self.marked = None;
        self.dragging = false;
        cx.notify();
    }

    /// Shows a text that is too long for the field from its start.
    pub(super) fn rewind(&mut self) {
        self.anchor = 0;
        self.caret = 0;
    }

    pub(super) fn clear(&mut self, cx: &mut Context<Self>) {
        if !self.value.is_empty() {
            self.value = "".into();
            self.anchor = 0;
            self.caret = 0;
            self.marked = None;
            self.dragging = false;
            cx.emit(Changed);
            cx.notify();
        }
    }

    pub(super) fn focused(&self, window: &Window) -> bool {
        self.focus.is_focused(window)
    }

    pub(super) fn composing(&self) -> bool {
        self.marked.is_some()
    }

    pub(super) fn focus(&self, window: &mut Window, cx: &mut App) {
        self.focus.focus(window, cx);
    }

    pub(super) fn focus_and_select(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus(window, cx);
        self.set_selection(0, self.value.len(), window, cx);
    }

    pub(super) fn bind(cx: &mut App) {
        use Command::*;
        let [all, copy, cut, paste] = if cfg!(target_os = "macos") {
            ["cmd-a", "cmd-c", "cmd-x", "cmd-v"]
        } else {
            ["ctrl-a", "ctrl-c", "ctrl-x", "ctrl-v"]
        };
        cx.bind_keys(
            [
                ("left", Left),
                ("right", Right),
                ("shift-left", SelectLeft),
                ("shift-right", SelectRight),
                ("home", Home),
                ("end", End),
                ("shift-home", SelectHome),
                ("shift-end", SelectEnd),
                ("backspace", Backspace),
                ("delete", Delete),
                (all, SelectAll),
                (copy, Copy),
                (cut, Cut),
                (paste, Paste),
            ]
            .map(|(key, command)| KeyBinding::new(key, command, Some(KEY_CONTEXT))),
        );
    }

    fn selection(&self) -> Range<usize> {
        self.anchor.min(self.caret)..self.anchor.max(self.caret)
    }

    fn set_selection(
        &mut self,
        anchor: usize,
        caret: usize,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if (self.anchor, self.caret) != (anchor, caret) {
            self.anchor = anchor;
            self.caret = caret;
            window.notify_text_selection_changed(&self.focus);
            cx.notify();
        }
    }

    fn previous(&self) -> usize {
        self.value[..self.caret]
            .char_indices()
            .next_back()
            .map_or(0, |(offset, _)| offset)
    }

    fn next(&self) -> usize {
        self.caret
            + self.value[self.caret..]
                .chars()
                .next()
                .map_or(0, char::len_utf8)
    }

    fn command(&mut self, command: &Command, window: &mut Window, cx: &mut Context<Self>) {
        use Command::*;
        let range = self.selection();
        let (anchor, caret) = match *command {
            Left => {
                let next = if range.is_empty() {
                    self.previous()
                } else {
                    range.start
                };
                (next, next)
            }
            Right => {
                let next = if range.is_empty() {
                    self.next()
                } else {
                    range.end
                };
                (next, next)
            }
            SelectLeft => (self.anchor, self.previous()),
            SelectRight => (self.anchor, self.next()),
            Home => (0, 0),
            End => (self.value.len(), self.value.len()),
            SelectHome => (self.anchor, 0),
            SelectEnd => (self.anchor, self.value.len()),
            SelectAll => (0, self.value.len()),
            Backspace | Delete => {
                let range = if !range.is_empty() {
                    range
                } else if *command == Backspace {
                    self.previous()..self.caret
                } else {
                    self.caret..self.next()
                };
                self.replace(range, "", None, window, cx);
                return;
            }
            Copy | Cut => {
                if !self.masked && !range.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(
                        self.value[range.clone()].into(),
                    ));
                    if *command == Cut {
                        self.replace(range, "", None, window, cx);
                    }
                }
                return;
            }
            Paste => {
                if let Some(item) = cx.read_from_clipboard() {
                    self.paste(item, window, cx);
                }
                return;
            }
        };
        self.set_selection(anchor, caret, window, cx);
    }

    fn replace(
        &mut self,
        range: Range<usize>,
        text: &str,
        composition_selection: Option<Range<usize>>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let text = single_line(text);
        let start = range.start;
        let end = start + text.len();
        let (marked, anchor, caret) = match composition_selection {
            Some(selection) if start < end => (
                Some(start..end),
                start + byte_offset(&text, selection.start),
                start + byte_offset(&text, selection.end),
            ),
            _ => (None, end, end),
        };

        let changed = self.value[range.clone()] != *text;
        if changed {
            let mut value = String::with_capacity(self.value.len() - range.len() + text.len());
            value.push_str(&self.value[..start]);
            value.push_str(&text);
            value.push_str(&self.value[range.end..]);
            self.value = value.into();
        }
        if changed || self.marked != marked {
            self.anchor = anchor;
            self.caret = caret;
            self.marked = marked;
            window.notify_text_input_changed(&self.focus);
            if changed {
                cx.emit(Changed);
            }
            cx.notify();
        } else {
            self.set_selection(anchor, caret, window, cx);
        }
    }

    fn replacement(&self, range: Option<Range<usize>>) -> Range<usize> {
        range
            .map(|range| byte_range(&self.value, range))
            .or_else(|| self.marked.clone())
            .unwrap_or_else(|| self.selection())
    }

    fn current_layout(&self) -> Option<&Line> {
        self.layout.as_ref().filter(|layout| {
            layout.text.text == self.value
                || (self.masked && layout.text.text.len() == self.value.len())
        })
    }

    fn hit(&self, position: Point<Pixels>) -> usize {
        self.current_layout().map_or(self.value.len(), |layout| {
            self.value.floor_char_boundary(
                layout
                    .text
                    .closest_index_for_x(position.x - layout.origin().x),
            )
        })
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus(window, cx);
        window.request_virtual_keyboard();
        self.dragging = true;
        let caret = self.hit(event.position);
        let anchor = if event.modifiers.shift {
            self.anchor
        } else {
            caret
        };
        self.set_selection(anchor, caret, window, cx);
    }

    fn layout_line(&self, viewport: Bounds<Pixels>, window: &Window) -> Line {
        let empty = self.value.is_empty();
        let mask;
        let value = if empty {
            &self.placeholder
        } else if self.masked {
            // Shape only the mask. One ASCII glyph per byte preserves byte offsets.
            mask = SharedString::from("*".repeat(self.value.len()));
            &mask
        } else {
            &self.value
        };
        let run = TextRun {
            len: value.len(),
            font: font(crate::chrome::family()),
            color: rgb(if empty { MUTED } else { INK }).into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let text = window
            .text_system()
            .shape_line(value.clone(), FONT_SIZE, &[run], None);
        let scroll = if empty {
            px(0.)
        } else {
            let width = (viewport.size.width - px(1.)).max(px(0.));
            let caret = text.x_for_index(self.caret);
            let previous = self.layout.as_ref().map_or(px(0.), |line| line.scroll);
            previous
                .max(caret - width)
                .min(caret)
                .min((text.width - width).max(px(0.)))
        };
        Line {
            text,
            viewport,
            scroll,
        }
    }
}

impl EntityInputHandler for Search {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = byte_range(&self.value, range);
        *actual = Some(utf16_range(&self.value, range.clone()));
        (!self.masked).then(|| self.value[range].into())
    }

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.value.encode_utf16().count())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: utf16_range(&self.value, self.selection()),
            reversed: self.caret < self.anchor,
        })
    }

    fn set_selected_text_range(
        &mut self,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = byte_range(&self.value, range);
        self.set_selection(range.start, range.end, window, cx);
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked
            .clone()
            .map(|range| utf16_range(&self.value, range))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.marked.take().is_some() {
            window.notify_text_input_changed(&self.focus);
            cx.notify();
        }
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.replace(self.replacement(range), text, None, window, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selection: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let selection = selection.unwrap_or_else(|| {
            let end = text.encode_utf16().count();
            end..end
        });
        self.replace(self.replacement(range), text, Some(selection), window, cx);
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        mut bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        if self.value.is_empty() {
            bounds.size.width = px(0.);
            return Some(bounds);
        }
        Some(
            self.current_layout()?
                .bounds(byte_range(&self.value, range)),
        )
    }

    fn selection_bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Bounds<Pixels>> {
        self.bounds_for_range(range, bounds, window, cx)
            .into_iter()
            .collect()
    }

    fn character_index_for_point(
        &mut self,
        position: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        self.layout.as_ref()?.viewport.localize(&position)?;
        Some(utf16_offset(&self.value, self.hit(position)))
    }
}

impl Render for Search {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let prepaint_entity = cx.entity();
        let paint_entity = prepaint_entity.clone();
        let text = canvas(
            move |bounds, window, cx| prepaint_entity.read(cx).layout_line(bounds, window),
            move |bounds, line, window, cx| {
                let search = paint_entity.read(cx);
                let focus = search.focus.clone();
                let selection = search.selection();
                let marked = search.marked.clone();
                window.handle_input(
                    &focus,
                    ElementInputHandler::new(bounds, paint_entity.clone()),
                    cx,
                );
                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                    if !selection.is_empty() {
                        window.paint_quad(fill(
                            line.bounds(selection.clone()),
                            crate::chrome::selection_fill(),
                        ));
                    }
                    if let Err(error) = line.text.paint(
                        line.origin(),
                        LINE_HEIGHT,
                        TextAlign::Left,
                        None,
                        window,
                        cx,
                    ) {
                        eprintln!("Painting search text: {error}");
                    }
                    if let Some(range) = marked {
                        let mut underline = line.bounds(range);
                        underline.origin.y = underline.bottom() - px(1.);
                        underline.size.height = px(1.);
                        window.paint_quad(fill(underline, rgb(BLUE)));
                    }
                    if focus.is_focused(window) && selection.is_empty() {
                        let mut caret = line.bounds(selection);
                        caret.size.width = px(1.);
                        window.paint_quad(fill(caret, rgb(BLUE)));
                    }
                });
                paint_entity.update(cx, |search, _| search.layout = Some(line));
            },
        )
        .flex_1()
        .min_w_0()
        .h(LINE_HEIGHT);

        div()
            .id("session-search")
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus)
            .w_full()
            .h(px(32.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .px_2()
            .gap_2()
            .rounded_md()
            .border_1()
            .border_color(rgb(LINE))
            .focus(|style| style.border_color(rgb(BLUE)))
            .bg(rgb(0x0b1523))
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::command))
            .on_key_down(cx.listener(|s, e: &KeyDownEvent, w, cx| {
                if e.keystroke.key == "escape" && s.marked.is_none() && !s.value.is_empty() {
                    s.clear(cx);
                    w.notify_text_input_changed(&s.focus);
                    cx.stop_propagation();
                }
            }))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|search, _, _, _| search.dragging = false),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|search, _, _, _| search.dragging = false),
            )
            .on_mouse_move(cx.listener(|search, event: &MouseMoveEvent, window, cx| {
                if search.dragging {
                    search.set_selection(search.anchor, search.hit(event.position), window, cx);
                }
            }))
            .child(
                icon(self.glyph)
                    .flex_shrink_0()
                    .text_size(FONT_SIZE)
                    .text_color(rgb(MUTED)),
            )
            .child(text)
            .when(!self.value.is_empty(), |field| {
                field.child(
                    div()
                        .id("clear-search")
                        .size(px(20.))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_sm()
                        .text_color(rgb(MUTED))
                        .cursor_pointer()
                        .hover(|style| style.bg(crate::chrome::hover_wash()).text_color(rgb(INK)))
                        .child(icon("\u{e1b2}").text_size(FONT_SIZE))
                        .on_click(cx.listener(|search, _, window, cx| {
                            search.focus(window, cx);
                            search.clear(cx);
                            window.notify_text_input_changed(&search.focus);
                        })),
                )
            })
    }
}

struct Line {
    text: ShapedLine,
    viewport: Bounds<Pixels>,
    scroll: Pixels,
}

impl Line {
    fn origin(&self) -> Point<Pixels> {
        point(self.viewport.left() - self.scroll, self.viewport.top())
    }

    fn bounds(&self, range: Range<usize>) -> Bounds<Pixels> {
        let origin = self.origin();
        let start = self.text.x_for_index(range.start);
        let end = self.text.x_for_index(range.end);
        Bounds::new(
            point(origin.x + start.min(end), origin.y),
            size(start.max(end) - start.min(end), self.viewport.size.height),
        )
    }
}

fn single_line(text: &str) -> Cow<'_, str> {
    fn space(ch: char) -> bool {
        matches!(
            ch,
            '\t' | '\n' | '\r' | '\u{b}' | '\u{c}' | '\u{85}' | '\u{2028}' | '\u{2029}'
        )
    }
    if text.contains(space) {
        Cow::Owned(
            text.chars()
                .map(|ch| if space(ch) { ' ' } else { ch })
                .collect(),
        )
    } else {
        Cow::Borrowed(text)
    }
}

fn byte_offset(text: &str, mut utf16: usize) -> usize {
    for (offset, ch) in text.char_indices() {
        if utf16 == 0 {
            return offset;
        }
        utf16 = utf16.saturating_sub(ch.len_utf16());
    }
    text.len()
}

fn byte_range(text: &str, range: Range<usize>) -> Range<usize> {
    byte_offset(text, range.start)..byte_offset(text, range.end)
}

fn utf16_offset(text: &str, offset: usize) -> usize {
    text[..offset].encode_utf16().count()
}

fn utf16_range(text: &str, range: Range<usize>) -> Range<usize> {
    let start = utf16_offset(text, range.start);
    start..start + text[range].encode_utf16().count()
}
