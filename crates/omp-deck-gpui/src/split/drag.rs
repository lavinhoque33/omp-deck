use crate::{
    Deck,
    chrome::{ink as rgb, *},
};
use desktop::Side;
use gpui::{prelude::*, *};

use super::PaneSlot;

/// A local tab gesture, never an external file or terminal drop.
#[derive(Clone, Copy)]
pub(crate) struct TabDrag {
    pub uid: u64,
}

pub(crate) struct TabPreview {
    tab: TabDrag,
    title: SharedString,
}

impl TabPreview {
    pub(crate) fn start(deck: &mut Deck, tab: TabDrag, cx: &mut Context<Deck>) -> Entity<Self> {
        let title = deck
            .tabs
            .iter()
            .find(|t| t.uid == tab.uid)
            .map(|t| SharedString::from(t.label.as_str()))
            .unwrap_or_default();
        let view = cx.new(|_| Self { tab, title });
        deck.panes.tab_drag = Some(view.downgrade());
        view
    }
}

impl Render for TabPreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        row()
            .max_w(px(240.))
            .h(px(36.))
            .px_3()
            .bg(rgb(SELECT))
            .text_color(rgb(INK))
            .font(Font {
                fallbacks: Some(symbol_fallbacks()),
                ..font(family())
            })
            .text_size(px(13.))
            .rounded_xl()
            .border_1()
            .border_color(rgb(BLUE))
            .shadow_lg()
            .child(icon("\u{e098}").flex_none().text_color(rgb(BLUE)))
            .child(session_heading(&self.title).min_w_0())
    }
}

fn drop_zone(
    id: impl Into<ElementId>,
    title: &'static str,
    glyph: &'static str,
    named: bool,
) -> Stateful<Div> {
    row()
        .id(id)
        .absolute()
        .gap_1()
        .justify_center()
        .overflow_hidden()
        .rounded_xl()
        .border_1()
        .border_color(rgb(BLUE).alpha(0.62))
        .bg(rgb(SELECT).alpha(0.31))
        .drag_over::<TabDrag>(|s, _, _, _| {
            s.bg(rgb(SELECT).alpha(0.77))
                .border_color(rgb(TEAL))
                .shadow_md()
        })
        .child(
            row()
                .gap_1()
                .max_w_full()
                .px_2()
                .py_1()
                .rounded_lg()
                .bg(rgb(PANEL))
                .border_1()
                .border_color(rgb(BLUE))
                .shadow_sm()
                .child(icon(glyph).flex_none().text_color(rgb(BLUE)))
                .when(named, |b| b.child(heading(title).min_w_0())),
        )
}

impl Deck {
    pub(super) fn pane_drag(&self, cx: &App) -> Option<TabDrag> {
        if self.was_modal || !cx.has_active_drag() {
            return None;
        }
        // The weak handle expires with GPUI's drag view, including when the
        // gesture is cancelled or released outside the workspace.
        let tab = self.panes.tab_drag.as_ref()?.upgrade()?.read(cx).tab;
        self.desktop.can_split_tab(tab.uid).then_some(tab)
    }

    pub(super) fn pane_drop_zone(
        &self,
        slot: PaneSlot,
        tab: TabDrag,
        narrow: bool,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let title = match slot.uid {
            Some(uid) if uid == tab.uid => "Focus pane",
            Some(_)
                if self
                    .desktop
                    .split()
                    .is_some_and(|s| s.slot_of(tab.uid).is_some()) =>
            {
                "Swap panes"
            }
            Some(_) => "Show tab here",
            None => "Move tab here",
        };
        drop_zone(("pane-drop", slot.index), title, "\u{e098}", !narrow)
            .inset_0()
            .on_drop(cx.listener(move |d, from: &TabDrag, _, cx| {
                d.place_in_slot(slot, from.uid, cx);
            }))
    }

    pub(super) fn single_drop_zones(&self, surface: Div, width: Pixels, cx: &Context<Self>) -> Div {
        let Some(tab) = self.pane_drag(cx) else {
            return surface;
        };
        let Some(active) = self.desktop.active() else {
            return surface;
        };
        if active == tab.uid || !self.desktop.can_split_tab(active) {
            return surface;
        }
        surface
            .relative()
            .child(
                drop_zone(
                    "split-right-drop",
                    "Split right",
                    "\u{e098}",
                    width >= px(330.),
                )
                .top_1()
                .right_1()
                .bottom(relative(0.29))
                .w(relative(0.31))
                .on_drop(cx.listener(move |d, from: &TabDrag, _, cx| {
                    d.split_tab_drop(active, from.uid, Side::Right, cx);
                })),
            )
            .child(
                drop_zone(
                    "split-down-drop",
                    "Split down",
                    "\u{e439}",
                    width >= px(150.),
                )
                .bottom_1()
                .left_1()
                .right_1()
                .h(relative(0.27))
                .on_drop(cx.listener(move |d, from: &TabDrag, _, cx| {
                    d.split_tab_drop(active, from.uid, Side::Down, cx);
                })),
            )
    }

    fn split_tab_drop(&mut self, active: u64, source: u64, side: Side, cx: &mut Context<Self>) {
        if self.desktop.split().is_some()
            || self.desktop.active() != Some(active)
            || active == source
            || !self.desktop.can_split_tab(source)
        {
            return;
        }
        self.desktop.split_tab(source, side);
        self.request_focus = true;
        cx.notify();
    }
}
