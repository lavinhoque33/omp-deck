//! Small building blocks of the preferences panel: switch, chips, stepper buttons, collapsible
//! card header, and the key/value badge. Handlers are attached by the caller.

use crate::chrome::{
    BLUE, GOLD, INK, LINE, MUTED, PANEL, SELECT, TEAL, button, column, heading, icon, ink as rgb,
    label, row,
};
use gpui::{prelude::*, *};

/// Element id of control `k` (0..64) of the item at `index`.
pub(super) fn eid(index: usize, k: usize) -> (&'static str, usize) {
    ("pref", index * 64 + k)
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
        .border_color(rgb(crate::chrome::CONTROL_LINE))
        .bg(rgb(PANEL))
        .when(on, crate::chrome::chosen)
        .role(Role::Switch)
        .when(enabled, |d| {
            d.tab_index(0).focus_visible(|s| s.border_color(rgb(BLUE)))
        })
        .when(on, |d| d.justify_end())
        .child(
            div()
                .size(px(14.))
                .rounded_full()
                .shadow_sm()
                .bg(rgb(if on { BLUE } else { MUTED })),
        );
    if enabled {
        track.cursor_pointer().hover(|s| s.border_color(rgb(INK)))
    } else {
        track.opacity(0.4)
    }
}

/// One choice of a segmented group or a wrapped list.
pub(super) fn chip(
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
    selected: bool,
    enabled: bool,
) -> Stateful<Div> {
    if !enabled {
        return row()
            .id(id)
            .px_3()
            .py_1()
            .rounded_lg()
            .border_1()
            .border_color(rgb(LINE))
            .text_color(rgb(MUTED))
            .opacity(0.4)
            .child(text.into());
    }
    button(id)
        .role(Role::Button)
        .tab_index(0)
        .focus_visible(|s| s.border_color(rgb(BLUE)))
        .px_3()
        .shadow_sm()
        .border_color(rgb(crate::chrome::CONTROL_LINE))
        .bg(crate::chrome::button_face(PANEL))
        .when(selected, crate::chrome::chosen)
        .child(text.into())
}

/// A square glyph button of a stepper (or a reset).
pub(super) fn step(id: impl Into<ElementId>, glyph: &'static str, enabled: bool) -> Stateful<Div> {
    if !enabled {
        return row()
            .id(id)
            .size(px(28.))
            .justify_center()
            .rounded_lg()
            .border_1()
            .border_color(rgb(LINE))
            .text_color(rgb(MUTED))
            .opacity(0.4)
            .child(icon(glyph));
    }
    button(id)
        .role(Role::Button)
        .tab_index(0)
        .focus_visible(|s| s.border_color(rgb(BLUE)))
        .size(px(28.))
        .justify_center()
        .shadow_sm()
        .border_color(rgb(crate::chrome::CONTROL_LINE))
        .bg(crate::chrome::button_face(PANEL))
        .child(icon(glyph))
}

/// A text button with an optional leading glyph.
pub(super) fn action(
    id: impl Into<ElementId>,
    glyph: Option<&'static str>,
    text: impl Into<SharedString>,
    enabled: bool,
) -> Stateful<Div> {
    let body = row()
        .gap_2()
        .when_some(glyph, |d, g| d.child(icon(g).text_size(px(14.))))
        .child(text.into());
    if !enabled {
        return row()
            .id(id)
            .px_3()
            .py_1()
            .rounded_lg()
            .border_1()
            .border_color(rgb(LINE))
            .text_color(rgb(MUTED))
            .opacity(0.4)
            .child(body);
    }
    button(id)
        .role(Role::Button)
        .tab_index(0)
        .focus_visible(|s| s.border_color(rgb(BLUE)))
        .px_3()
        .shadow_sm()
        .border_color(rgb(crate::chrome::CONTROL_LINE))
        .bg(crate::chrome::button_face(PANEL))
        .child(body)
}

/// Header of a collapsible card; the arrow tells whether the body is shown.
pub(super) fn card_header(
    id: impl Into<ElementId>,
    title: &'static str,
    open: bool,
) -> Stateful<Div> {
    crate::chrome::section_header(id)
        .px_3()
        .py_2()
        .child(icon(if open { "\u{e06d}" } else { "\u{e06f}" }).text_color(rgb(MUTED)))
        .child(heading(title).flex_1().text_color(rgb(INK)))
}

/// The name an agent calls a tool by.
pub(super) fn tag(text: &'static str) -> Div {
    div()
        .px_1()
        .rounded_sm()
        .border_1()
        .border_color(rgb(TEAL))
        .text_color(rgb(TEAL))
        .text_size(px(10.5))
        .font_family("JetBrains Mono")
        .child(text)
}

/// An information value: badge-like, against its muted key.
pub(super) fn badge(text: impl Into<SharedString>) -> Div {
    div()
        .px_2()
        .py_0p5()
        .rounded_md()
        .bg(rgb(SELECT))
        .border_1()
        .border_color(rgb(LINE))
        .text_color(rgb(INK))
        .text_size(px(12.))
        .child(text.into())
}

/// One key/value line of an information block.
pub(super) fn fact(key: &'static str, value: String) -> Div {
    row()
        .flex_wrap()
        .items_start()
        .gap_x_3()
        .gap_y_1()
        .child(
            label(key)
                .w(rems(12.))
                .max_w_full()
                .flex_shrink_0()
                .pt_0p5(),
        )
        .child(badge(value).min_w_0().max_w_full().whitespace_normal())
}

/// A row of one setting: its title (with an optional tag), explanation and extra lines on the
/// left, its control on the right (or beneath, for wide controls).
pub(super) fn setting(
    title: &'static str,
    tag_text: Option<&'static str>,
    detail: &'static str,
    modified: bool,
    extra: Option<AnyElement>,
    control: AnyElement,
    stacked: bool,
) -> Div {
    let text = column()
        .flex_1()
        .min_w(px(185.))
        .gap_1()
        .child(
            row()
                .flex_wrap()
                .gap_2()
                .child(div().text_color(rgb(INK)).child(title))
                .when(modified, |r| {
                    r.child(label("Modified").text_color(rgb(GOLD)))
                })
                .when_some(tag_text, |d, t| d.child(tag(t))),
        )
        .when(!detail.is_empty(), |d| d.child(label(detail)))
        .when_some(extra, |d, e| d.child(e));
    let line = div()
        .flex()
        .px_3()
        .py_2()
        .border_t_1()
        .border_color(rgb(LINE));
    if stacked {
        line.flex_col().gap_2().child(text).child(control)
    } else {
        line.items_center()
            .flex_wrap()
            .gap_2()
            .child(text)
            .child(div().max_w_full().child(control))
    }
}

/// A warning line.
pub(super) fn warn(text: impl Into<SharedString>) -> Div {
    label(text).text_color(rgb(GOLD))
}
