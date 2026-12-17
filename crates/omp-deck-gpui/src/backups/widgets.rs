//! Building blocks of the backup and sync views: dialog frame, buttons, switches, checkboxes,
//! badges, key/value lines and the text input wrapper.

use crate::{
    Deck,
    chrome::{ink as rgb, *},
    search::Search,
};
use gpui::{prelude::*, *};

pub(super) const DANGER: u32 = 0xff8e9e;
pub(super) const SURFACE: u32 = 0x0b1523;
pub(super) const CANVAS: u32 = 0x09111d;

/// The dimmed backdrop every dialog stands on; it keeps clicks from reaching what is below.
pub(super) fn scrim() -> Div {
    div()
        .absolute()
        .inset_0()
        .occlude()
        .bg(rgba(0x030813aa))
        .flex()
        .items_center()
        .justify_center()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
}

/// A dialog: padded header with an icon tile, a scrolling body, footer buttons. `key` names the
/// body's scroll state, `tone` colors the outline.
#[allow(clippy::too_many_arguments)]
pub(super) fn modal(
    key: &'static str,
    width: f32,
    glyph: &'static str,
    title: impl Into<SharedString>,
    subtitle: impl Into<SharedString>,
    tone: u32,
    rail: Option<Div>,
    body: Div,
    footer: Div,
) -> Div {
    scrim().child(
        panel()
            .w(px(width))
            .max_w(relative(0.94))
            .max_h(relative(0.92))
            .shadow_lg()
            .bg(rgb(PANEL))
            .border_color(rgb(tone).alpha(0.52))
            .child(
                title_tile(glyph, title, subtitle, tone)
                    .px_5()
                    .py_4()
                    .bg(rgb(PANEL))
                    .border_b_1()
                    .border_color(rgb(LINE)),
            )
            .children(rail.map(|rail| {
                rail.px_5()
                    .py_2()
                    .bg(rgb(SURFACE))
                    .border_b_1()
                    .border_color(rgb(LINE))
            }))
            .child(
                column()
                    .id(key)
                    .map(crate::scrollbar::vertical)
                    .flex_1()
                    .child(body.flex_shrink_0().px_5().py_4().gap_3()),
            )
            .child(
                footer
                    .flex_shrink_0()
                    .flex_wrap()
                    .px_5()
                    .py_3()
                    .gap_2()
                    .justify_end()
                    .border_t_1()
                    .border_color(rgb(LINE))
                    .bg(rgb(PANEL)),
            ),
    )
}

pub(super) fn title_tile(
    glyph: &'static str,
    title: impl Into<SharedString>,
    subtitle: impl Into<SharedString>,
    tone: u32,
) -> Div {
    row()
        .flex_shrink_0()
        .gap_3()
        .child(tile(glyph, tone, 42.))
        .child(
            column()
                .gap_0p5()
                .flex_1()
                .child(
                    text(title)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(21.)),
                )
                .child(note(subtitle)),
        )
}

fn tile(glyph: &'static str, tone: u32, size: f32) -> Div {
    row()
        .size(px(size))
        .flex_none()
        .justify_center()
        .rounded_lg()
        .border_1()
        .border_color(rgb(tone).alpha(0.42))
        .bg(rgb(tone).alpha(0.10))
        .text_color(rgb(tone))
        .child(icon(glyph).text_size(px(if size > 30. { 19. } else { 14. })))
}

pub(super) fn text(s: impl Into<SharedString>) -> Div {
    div()
        .min_w_0()
        .whitespace_normal()
        .text_color(rgb(INK))
        .child(s.into())
}

/// Labeled steps, with completed steps and the current step differentiated.
pub(super) fn steps(labels: &[&'static str], current: usize) -> Div {
    let mut rail = row().flex_wrap().gap_2().flex_shrink_0();
    for (i, name) in labels.iter().enumerate() {
        let tone = if i == current {
            BLUE
        } else if i < current {
            TEAL
        } else {
            MUTED
        };
        rail = rail.child(
            row()
                .px_2()
                .py_1()
                .rounded_lg()
                .border_1()
                .border_color(rgb(if i == current { tone } else { LINE }))
                .bg(rgb(SURFACE))
                .when(i == current, chosen)
                .child(
                    div()
                        .size(px(20.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .bg(rgb(tone).alpha(0.14))
                        .text_color(rgb(tone))
                        .text_size(px(11.))
                        .child((i + 1).to_string()),
                )
                .child(label(*name).text_color(rgb(tone))),
        );
    }
    rail
}

pub(super) fn group(
    glyph: &'static str,
    title: impl Into<SharedString>,
    detail: impl Into<SharedString>,
) -> Div {
    block().child(
        row().gap_3().child(tile(glyph, BLUE, 28.)).child(
            column()
                .flex_1()
                .child(text(title).font_weight(FontWeight::SEMIBOLD))
                .child(note(detail)),
        ),
    )
}

pub(super) fn alert(
    title: impl Into<SharedString>,
    detail: impl Into<SharedString>,
    tone: u32,
) -> Div {
    column()
        .flex_shrink_0()
        .gap_2()
        .rounded_lg()
        .border_1()
        .border_color(rgb(tone).alpha(0.52))
        .bg(rgb(tone).alpha(0.07))
        .p_3()
        .child(
            row().gap_3().child(tile(g::ALERT, tone, 28.)).child(
                column()
                    .flex_1()
                    .child(
                        text(title)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(tone)),
                    )
                    .child(note(detail)),
            ),
        )
}

/// A bar of compact, labeled details that can wrap without clipping the values.
pub(super) fn details() -> Div {
    row().items_stretch().flex_wrap().gap_2().flex_shrink_0()
}

pub(super) fn detail(title: &'static str, value: impl Into<SharedString>, tone: u32) -> Div {
    column()
        .flex_grow(1.)
        .max_w_full()
        .gap_0p5()
        .px_3()
        .py_2()
        .rounded_lg()
        .border_1()
        .border_color(rgb(LINE))
        .bg(rgb(SURFACE))
        .child(section(title))
        .child(text(value).text_color(rgb(tone)))
}

/// A compact list row with a visible selected state, independent of title length.
pub(super) fn item(selected: bool) -> Div {
    row()
        .min_w_0()
        .flex_shrink_0()
        .flex_wrap()
        .gap_x_3()
        .gap_y_1()
        .px_3()
        .py_2()
        .rounded_lg()
        .border_1()
        .border_color(rgb(CONTROL_LINE))
        .bg(rgb(SURFACE))
        .when(selected, chosen)
}

pub(super) fn marker(selected: bool) -> Div {
    row()
        .size(px(16.))
        .flex_none()
        .justify_center()
        .rounded_full()
        .border_1()
        .border_color(rgb(if selected { BLUE } else { LINE }))
        .when(selected, |d| {
            d.child(div().size(px(6.)).rounded_full().bg(rgb(BLUE)))
        })
}

/// A hover hint on a button-like element (why it is disabled, what it does).
pub(super) fn hint(el: Stateful<Div>, text: &str) -> Stateful<Div> {
    el.tooltip(crate::inventory::tip(text))
}

/// A list that scrolls on its own inside a dialog once it is taller than `max_h`, so the
/// controls after it (target folder, parts, totals) stay within reach.
pub(super) fn scroll_list(id: &'static str, max_h: f32, list: Div) -> crate::scrollbar::Area {
    list.id(id)
        .flex_shrink_0()
        .max_h(px(max_h))
        .map(crate::scrollbar::vertical)
}

/// A text button with an optional leading glyph; a disabled one carries no handler.
pub(super) fn action(
    id: impl Into<ElementId>,
    glyph: Option<&'static str>,
    text: impl Into<SharedString>,
    enabled: bool,
) -> Stateful<Div> {
    styled_action(id, glyph, text, enabled, None)
}

pub(super) fn primary(
    id: impl Into<ElementId>,
    glyph: Option<&'static str>,
    text: impl Into<SharedString>,
    enabled: bool,
    tone: u32,
    cx: &Context<Deck>,
    f: impl Fn(&mut Deck, &mut Context<Deck>) + 'static,
) -> Stateful<Div> {
    on(
        styled_action(id, glyph, text, enabled, Some(tone)),
        enabled,
        cx,
        f,
    )
}

fn styled_action(
    id: impl Into<ElementId>,
    glyph: Option<&'static str>,
    text: impl Into<SharedString>,
    enabled: bool,
    primary: Option<u32>,
) -> Stateful<Div> {
    let tone = primary.unwrap_or(CONTROL_LINE);
    let text = text.into();
    let dismiss = matches!(text.as_ref(), "Cancel" | "Back");
    let close = text.as_ref() == "Close";
    let base = row()
        .id(id)
        .flex_shrink_0()
        .px_3()
        .py_1p5()
        .rounded_lg()
        .border_1()
        .border_color(rgb(tone).alpha(if primary.is_some() { 0.45 } else { 1. }))
        .bg(button_face(PANEL))
        .text_color(rgb(primary.unwrap_or(INK)))
        .when(primary.is_some(), |d| d.font_weight(FontWeight::SEMIBOLD))
        .when_some(glyph, |d, g| {
            d.child(icon(g).text_size(px(14.)).flex_none())
        })
        .child(text);
    if enabled && close {
        crate::chrome::toned(base.cursor_pointer(), DANGER)
    } else if enabled && let Some(tone) = primary {
        crate::chrome::toned(base.cursor_pointer(), tone)
    } else if enabled {
        base.shadow_sm()
            .when(!dismiss, crate::chrome::raised)
            .cursor_pointer()
            .hover(crate::chrome::lift)
    } else {
        base.when(close || tone == DANGER, crate::chrome::danger_face)
            .opacity(0.4)
    }
}

/// A square glyph button (trash, close).
pub(super) fn tool(
    id: impl Into<ElementId>,
    glyph: &'static str,
    enabled: bool,
    tone: u32,
) -> Stateful<Div> {
    let base = row()
        .id(id)
        .size(px(28.))
        .flex_shrink_0()
        .justify_center()
        .rounded_lg()
        .border_1()
        .border_color(rgb(CONTROL_LINE))
        .bg(button_face(PANEL))
        .text_color(rgb(tone))
        .child(icon(glyph));
    if enabled && (tone == DANGER || glyph == g::X) {
        crate::chrome::toned(base.cursor_pointer(), DANGER)
    } else if enabled {
        base.cursor_pointer().hover(crate::chrome::lift)
    } else {
        base.when(tone == DANGER, crate::chrome::danger_face)
            .opacity(0.4)
    }
}

/// Attaches `f` to a button when it is enabled; the view redraws afterwards.
pub(super) fn on(
    b: Stateful<Div>,
    enabled: bool,
    cx: &Context<Deck>,
    f: impl Fn(&mut Deck, &mut Context<Deck>) + 'static,
) -> Stateful<Div> {
    if enabled {
        b.on_click(cx.listener(move |d, _, _, cx| {
            f(d, cx);
            if !d.desktop.backups_open() {
                d.request_focus = true;
            }
            cx.notify();
        }))
    } else {
        b
    }
}

pub(super) fn switch(id: impl Into<ElementId>, on: bool, enabled: bool) -> Stateful<Div> {
    let track = row()
        .id(id)
        .w(px(40.))
        .h(px(22.))
        .flex_shrink_0()
        .px(px(3.))
        .rounded_full()
        .border_1()
        .border_color(rgb(CONTROL_LINE))
        .bg(rgb(PANEL))
        .when(on, crate::chrome::switched)
        .when(on, |d| d.justify_end())
        .child(
            div()
                .size(px(14.))
                .rounded_full()
                .shadow_sm()
                .bg(rgb(if on { BLUE } else { MUTED })),
        );
    if enabled {
        track
            .cursor_pointer()
            .hover(|s| s.border_color(rgb(crate::chrome::HOVER_LINE)))
    } else {
        track.opacity(0.4)
    }
}

/// A checkbox with its label.
pub(super) fn check(
    id: impl Into<ElementId>,
    on: bool,
    enabled: bool,
    text: impl Into<SharedString>,
) -> Stateful<Div> {
    let tick = div()
        .size(px(16.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded_sm()
        .border_1()
        .border_color(rgb(CONTROL_LINE))
        .bg(rgb(PANEL))
        .when(on, crate::chrome::ticked)
        .text_color(rgb(BLUE))
        .when(on, |d| d.child(icon("\u{e06c}").text_size(px(12.))));
    let line = row()
        .id(id)
        .gap_2()
        .min_w_0()
        .child(tick)
        .child(div().min_w_0().whitespace_normal().child(text.into()));
    if enabled {
        line.cursor_pointer().hover(|s| s.text_color(rgb(INK)))
    } else {
        line.opacity(0.4)
    }
}

/// One choice of a segmented group.
pub(super) fn chip(
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
    selected: bool,
    enabled: bool,
) -> Stateful<Div> {
    chip_toned(id, text, selected, enabled, BLUE)
}

/// A choice whose selected state is drawn in `tone` (red for the one that overwrites).
pub(super) fn chip_toned(
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
    selected: bool,
    enabled: bool,
    tone: u32,
) -> Stateful<Div> {
    if !enabled {
        return row()
            .id(id)
            .px_3()
            .py_1()
            .rounded_sm()
            .border_1()
            .border_color(rgb(if selected { tone } else { LINE }))
            .text_color(rgb(MUTED))
            .opacity(0.4)
            .child(text.into());
    }
    crate::chrome::choice(id, selected)
        .px_3()
        .when(selected && tone != BLUE, |b| b.text_color(rgb(tone)))
        .when(selected, |b| {
            b.font_weight(FontWeight::SEMIBOLD)
                .child(icon(g::OK).text_size(px(12.)).flex_none())
        })
        .child(text.into())
}

/// An information value, badge-like, in a tone.
pub(super) fn badge(text: impl Into<SharedString>, tone: u32) -> Div {
    div()
        .px_2()
        .py_0p5()
        .rounded_md()
        .bg(rgb(SELECT))
        .border_1()
        .border_color(rgb(tone))
        .text_color(rgb(tone))
        .text_size(px(12.))
        .child(text.into())
}

/// A neutral information value.
pub(super) fn value(s: impl Into<SharedString>) -> Div {
    text(s)
        .px_2()
        .py_1()
        .rounded_md()
        .bg(rgb(CANVAS))
        .border_1()
        .border_color(rgb(LINE))
        .text_size(px(12.))
}

/// A muted key against its value.
pub(super) fn fact(key: &'static str, value: impl IntoElement) -> Div {
    row()
        .items_start()
        .gap_3()
        .child(label(key).w(px(84.)).flex_shrink_0().pt_0p5())
        .child(column().flex_1().gap_1().child(value))
}

pub(super) fn section(text: &'static str) -> Div {
    label(text)
        .text_size(px(11.))
        .font_weight(FontWeight::SEMIBOLD)
}

pub(super) fn warn(text: impl Into<SharedString>) -> Div {
    note(text).text_color(rgb(GOLD))
}

pub(super) fn danger(text: impl Into<SharedString>) -> Div {
    note(text).text_color(rgb(DANGER))
}

/// A wrapped explanation.
pub(super) fn note(text: impl Into<SharedString>) -> Div {
    label(text).min_w_0().whitespace_normal()
}

/// A progress bar; `None` shows nothing (the label alone tells).
pub(super) fn bar(fraction: Option<f32>) -> Option<Div> {
    fraction.map(|f| {
        div()
            .w_full()
            .h(px(5.))
            .rounded_full()
            .bg(rgb(SELECT))
            .child(
                div()
                    .h_full()
                    .rounded_full()
                    .w(relative(f.clamp(0., 1.)))
                    .bg(rgb(TEAL)),
            )
    })
}

/// A running job's label with its bar.
pub(super) fn progress(label_text: impl Into<SharedString>, fraction: Option<f32>) -> Div {
    block().child(text(label_text)).children(bar(fraction))
}

/// A card of the Settings pages: title bar, then rows.
pub(super) fn card(title: &'static str, glyph: &'static str) -> Div {
    column()
        .flex_shrink_0()
        .rounded_xl()
        .border_1()
        .border_color(rgb(LINE))
        .bg(rgb(PANEL))
        .overflow_hidden()
        .child(
            row()
                .gap_3()
                .px_4()
                .py_3()
                .bg(rgb(SURFACE))
                .child(tile(glyph, BLUE, 28.))
                .child(text(title).font_weight(FontWeight::SEMIBOLD)),
        )
}

/// A row of one setting: title and explanation on the left, the control on the right.
pub(super) fn setting(
    title: impl Into<SharedString>,
    detail: impl Into<SharedString>,
    control: impl IntoElement,
) -> Div {
    let detail = detail.into();
    // On a narrow window the control drops under the text instead of squeezing it.
    row()
        .flex_wrap()
        .px_4()
        .py_3()
        .gap_x_4()
        .gap_y_2()
        .border_t_1()
        .border_color(rgb(LINE))
        .child(
            column()
                .flex_1()
                .min_w(px(200.))
                .gap_1()
                .child(text(title).font_weight(FontWeight::MEDIUM))
                .when(!detail.is_empty(), |d| d.child(note(detail))),
        )
        .child(
            row()
                .max_w_full()
                .ml_auto()
                .flex_wrap()
                .justify_end()
                .child(control),
        )
}

/// A row with free content (a form line, a note) inside a card.
pub(super) fn pane() -> Div {
    column()
        .px_4()
        .py_3()
        .gap_2()
        .border_t_1()
        .border_color(rgb(LINE))
}

/// A bordered block inside a dialog.
pub(super) fn block() -> Div {
    column()
        .gap_3()
        .p_3()
        .rounded_xl()
        .border_1()
        .border_color(rgb(LINE))
        .bg(rgb(PANEL))
        .flex_shrink_0()
}

/// A text input (the single-line field shared with the search boxes).
pub(super) fn field(input: &Entity<Search>, width: Option<f32>) -> Div {
    div()
        .min_w_0()
        .max_w_full()
        .when_some(width, |d, w| d.w(px(w)))
        .when(width.is_none(), |d| d.w_full())
        .child(input.clone())
}

/// Lucide glyphs of the views.
pub(super) mod g {
    pub const RESTORE: &str = "\u{e2cd}";
    pub const CLOUD: &str = "\u{e088}";
    pub const UPLOAD: &str = "\u{e091}";
    pub const FOLDER: &str = "\u{e0d7}";
    pub const FOLDER_OPEN: &str = "\u{e247}";
    pub const FOLDER_PLUS: &str = "\u{e0d9}";
    pub const LIST: &str = "\u{e1d0}";
    pub const LOCK: &str = "\u{e10b}";
    pub const LOGIN: &str = "\u{e10d}";
    pub const LOGOUT: &str = "\u{e10e}";
    pub const EDIT: &str = "\u{e1f9}";
    pub const REFRESH: &str = "\u{e145}";
    pub const SETTINGS: &str = "\u{e154}";
    pub const TRASH: &str = "\u{e18e}";
    pub const ALERT: &str = "\u{e193}";
    pub const X: &str = "\u{e1b2}";
    pub const OK: &str = "\u{e226}";
}
