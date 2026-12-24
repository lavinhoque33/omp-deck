//! The place beside the conversation, for the Changes panel, the agent's browser or the project's
//! files: one at a time, docked at a width the user sets or filling the window.

use gpui::{prelude::*, *};

use crate::{
    Deck,
    chrome::{BLUE, ink as rgb},
};

const NARROWEST: Pixels = px(476.);
/// Windows narrower than this have the docked panel over the conversation, not beside it.
pub(super) const DRAWER: Pixels = px(950.);
pub(super) const CANVAS: u32 = 0x0e1724;

#[derive(Default)]
pub(super) struct SidePane {
    pub(super) expanded: bool,
    width: Option<Pixels>,
    /// Where the drag of its edge started, and the width then.
    resize: Option<(Pixels, Pixels)>,
}

impl SidePane {
    pub(super) fn extent(&self, window: Pixels) -> Pixels {
        clamp(self.width.unwrap_or(window * 0.43), window)
    }

    pub(super) fn drag(&mut self, x: Pixels, window: Pixels) -> bool {
        if let Some((start, width)) = self.resize {
            self.width = Some(clamp(width + start - x, window));
        }
        self.resize.is_some()
    }

    pub(super) fn end_drag(&mut self) {
        self.resize = None;
    }

    pub(super) fn close(&mut self) {
        self.expanded = false;
        self.resize = None;
    }

    /// The frame of a panel in this place.
    pub(super) fn frame(&self, width: Pixels, cx: &Context<Deck>) -> Div {
        if self.expanded {
            div()
                .absolute()
                .inset_0()
                .p(px(if width < px(970.) { 9. } else { 20. }))
                .bg(rgb(CANVAS).alpha(0.78))
        } else {
            div().relative().flex_none().h_full().w(width).pl(px(6.))
        }
        .occlude()
        // The window's own handler does not see moves over the panel.
        .on_mouse_move(cx.listener(|d, e: &MouseMoveEvent, w, cx| {
            if e.pressed_button == Some(MouseButton::Left)
                && d.side.drag(e.position.x, w.viewport_size().width)
            {
                cx.notify();
            }
        }))
    }

    /// The edge a docked panel is resized at.
    pub(super) fn grip(&self, width: Pixels, cx: &Context<Deck>) -> Option<Stateful<Div>> {
        (!self.expanded).then(|| {
            div()
                .id("side-grip")
                .absolute()
                .left_0()
                .top_0()
                .bottom_0()
                .w(px(7.))
                .cursor(CursorStyle::ResizeLeftRight)
                .hover(|s| s.bg(rgb(BLUE).alpha(0.5)))
                .tooltip(crate::inventory::tip(
                    "Drag to resize · double-click to reset",
                ))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |d, e: &MouseDownEvent, _, cx| {
                        if e.click_count == 2 {
                            d.side.width = None;
                            d.side.resize = None;
                        } else {
                            d.side.resize = Some((e.position.x, width));
                        }
                        cx.stop_propagation();
                        cx.notify();
                    }),
                )
        })
    }
}

fn clamp(width: Pixels, window: Pixels) -> Pixels {
    width.clamp(NARROWEST, (window - px(410.)).max(NARROWEST))
}
