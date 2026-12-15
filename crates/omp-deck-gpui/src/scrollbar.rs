//! Overlay the virtual list, not the centered message column or its composer.
use crate::chrome::{BLUE, MUTED, column, ink};
use gpui::{prelude::*, *};
use std::cell::Cell;

struct Drag {
    list: ListState,
    grab: Pixels,
}

impl Drop for Drag {
    fn drop(&mut self) {
        self.list.scrollbar_drag_ended();
    }
}

#[derive(Default)]
struct Bar {
    drag: Option<Drag>,
    hinted: Cell<usize>,
}

#[derive(Clone, Copy)]
struct Track {
    top: Pixels,
    travel: Pixels,
    thumb: Pixels,
    max: Pixels,
}

impl Track {
    fn seek(self, list: &ListState, y: Pixels, grab: Pixels) {
        let fraction = ((y - self.top - grab) / self.travel).clamp(0., 1.);
        list.set_offset_from_scrollbar(point(px(0.), -self.max * fraction));
    }
}

pub(super) fn scrollable(
    id: impl Into<ElementId>,
    list: &ListState,
    items: impl IntoElement,
) -> Stateful<Div> {
    let list = list.clone();
    let old_width = list.viewport_bounds().size.width;
    let overlay = canvas(
        move |bounds, w, cx| {
            // The list prepaints first. GPUI clears all height hints on first layout
            // and width changes. Seed unseen rows *after* that, without rendering them.
            let mut max = list.max_offset_for_scrollbar().y;
            let height = bounds.size.height;
            if max <= px(0.) || height < px(12.) {
                return None;
            }
            let bar = w.use_state(cx, |_, _| Bar::default());
            let hinted = &bar.read(cx).hinted;
            let count = list.item_count();
            if !list.is_scrollbar_dragging()
                && (old_width != list.viewport_bounds().size.width
                    || hinted.get() == 0
                    || count.abs_diff(hinted.get()) >= 64.max(count / 4))
            {
                hinted.set(count);
                if list.is_scrolled_to_end().is_none() {
                    list.clone().with_uniform_item_height(px(80.));
                    max = list.max_offset_for_scrollbar().y;
                }
            }
            let thumb = (height * (height / (height + max)))
                .max(px(26.))
                .min(height * 0.9);
            let track = Track {
                top: bounds.top(),
                travel: height - thumb,
                thumb,
                max,
            };
            let hit = w.insert_hitbox(bounds, HitboxBehavior::BlockMouseExceptScroll);
            Some((list, bar, track, hit))
        },
        |bounds, data, w, _| {
            let Some((list, bar, track, hit)) = data else {
                return;
            };
            let view = w.current_view();
            let hover = hit.is_hovered(w);
            let dragging = list.is_scrollbar_dragging();
            let active = hover || dragging;
            let fraction = (-list.scroll_px_offset_for_scrollbar().y / track.max).clamp(0., 1.);
            let top = track.top + track.travel * fraction;
            let width = px(if active { 7. } else { 4. });
            let thumb = Bounds::new(
                point(bounds.right() - width - px(2.), top),
                size(width, track.thumb),
            );
            let color = if active {
                ink(BLUE)
            } else {
                ink(MUTED).alpha(0.56)
            };
            w.paint_quad(fill(thumb, color).corner_radii(width * 0.5));
            w.set_cursor_style(CursorStyle::PointingHand, &hit);
            let down = bar.clone();
            let id = hit.id;
            w.on_mouse_event(move |e: &MouseDownEvent, phase, w, cx| {
                if phase != DispatchPhase::Bubble
                    || e.button != MouseButton::Left
                    || !id.is_hovered(w)
                {
                    return;
                }
                let y = e.position.y;
                let grab = if y >= top && y <= top + track.thumb {
                    y - top
                } else {
                    let half = track.thumb * 0.5;
                    track.seek(&list, y, half);
                    half
                };
                down.update(cx, |state, _| {
                    state.drag = Some(Drag {
                        list: list.clone(),
                        grab,
                    });
                    list.scrollbar_drag_started();
                });
                w.prevent_default();
                cx.stop_propagation();
                cx.notify(view);
            });
            let moved = bar.clone();
            w.on_mouse_event(move |e: &MouseMoveEvent, phase, w, cx| {
                if phase != DispatchPhase::Capture {
                    return;
                }
                if let Some(drag) = &moved.read(cx).drag {
                    if e.pressed_button == Some(MouseButton::Left) {
                        track.seek(&drag.list, e.position.y, drag.grab);
                        cx.stop_propagation();
                    } else {
                        moved.update(cx, |s, _| s.drag = None);
                    }
                    cx.notify(view);
                } else if hover != id.is_hovered(w) {
                    cx.notify(view);
                }
            });
            w.on_mouse_event(move |e: &MouseUpEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture
                    && e.button == MouseButton::Left
                    && bar.read(cx).drag.is_some()
                {
                    bar.update(cx, |s, _| s.drag = None);
                    cx.stop_propagation();
                    cx.notify(view);
                }
            });
        },
    )
    .absolute()
    .right_0()
    .top_0()
    .bottom_0()
    .w(px(11.));
    column()
        .id(id)
        .relative()
        .flex_1()
        .min_h_0()
        .child(items)
        .child(overlay)
}
