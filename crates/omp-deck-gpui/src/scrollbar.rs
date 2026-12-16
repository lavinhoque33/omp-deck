//! Overlay the scroll viewport, never its moving contents. Native divs, virtual lists
//! and editors keep their own wheel, focus, keyboard and scroll-anchor behavior.
use crate::chrome::{BLUE, MUTED, column, ink};
use gpui::{prelude::*, *};
use std::cell::Cell;

struct Drag {
    list: Option<ListState>,
    grab: Pixels,
}

impl Drop for Drag {
    fn drop(&mut self) {
        if let Some(list) = &self.list {
            list.scrollbar_drag_ended();
        }
    }
}

#[derive(Default)]
struct Bar {
    drag: Option<Drag>,
    hinted: Cell<usize>,
}

#[derive(Clone)]
enum Target {
    List(ListState),
    Scroll(ScrollHandle),
    Editor(Entity<crate::Composer>),
}

#[derive(Clone, Copy)]
struct Track {
    axis: Axis,
    start: Pixels,
    travel: Pixels,
    thumb: Pixels,
    max: Pixels,
}

impl Track {
    fn seek(self, target: &Target, pos: Pixels, grab: Pixels, cx: &mut App) {
        let fraction = ((pos - self.start - grab) / self.travel).clamp(0., 1.);
        let offset = self.max * fraction;
        match target {
            Target::List(list) => list.set_offset_from_scrollbar(point(px(0.), -offset)),
            Target::Scroll(handle) => {
                handle.set_offset(handle.offset().apply_along(self.axis, |_| -offset))
            }
            Target::Editor(editor) => editor.update(cx, |e, cx| e.scroll_to(offset, cx)),
        }
    }
}

pub(super) struct Overlay {
    target: Target,
    bar: Entity<Bar>,
    track: Track,
    hit: Hitbox,
    position: Pixels,
}

impl Overlay {
    fn new(
        bounds: Bounds<Pixels>,
        axis: Axis,
        max: Pixels,
        offset: Pixels,
        target: Target,
        bar: Entity<Bar>,
        w: &mut Window,
    ) -> Option<Self> {
        let length = bounds.size.along(axis);
        if max <= px(0.) || length < px(12.) || bounds.size.along(axis.invert()) < px(11.) {
            return None;
        }
        let thumb = (length * (length / (length + max)))
            .max(px(26.))
            .min(length * 0.9);
        let track = Track {
            axis,
            start: bounds.origin.along(axis),
            travel: length - thumb,
            thumb,
            max,
        };
        let position = track.start + track.travel * (offset / max).clamp(0., 1.);
        let cross = axis.invert();
        // Full-window pages (Backup & sync) run flush to the resize hitbox.
        let end = bounds
            .bottom_right()
            .along(cross)
            .min(w.viewport_size().along(cross) - crate::frame::RESIZE_EDGE);
        let rail = Bounds::new(
            bounds.origin.apply_along(cross, |_| end - px(11.)),
            bounds.size.apply_along(cross, |_| px(11.)),
        );
        let hit = w.insert_hitbox(rail, HitboxBehavior::BlockMouseExceptScroll);
        Some(Self {
            target,
            bar,
            track,
            hit,
            position,
        })
    }

    pub(super) fn editor(
        bounds: Bounds<Pixels>,
        max: Pixels,
        offset: Pixels,
        editor: &Entity<crate::Composer>,
        w: &mut Window,
        cx: &mut App,
    ) -> Option<Self> {
        if max <= px(0.) {
            return None;
        }
        Self::new(
            bounds,
            Axis::Vertical,
            max,
            offset,
            Target::Editor(editor.clone()),
            w.use_state(cx, |_, _| Bar::default()),
            w,
        )
    }

    pub(super) fn paint(self, w: &mut Window, cx: &mut App) {
        let Self {
            target,
            bar,
            track,
            hit,
            position,
        } = self;
        let view = w.current_view();
        let hover = hit.is_hovered(w);
        let active = hover || bar.read(cx).drag.is_some();
        let width = px(if active { 7. } else { 4. });
        let axis = track.axis;
        let thumb = Bounds::new(
            hit.bounds
                .origin
                .apply_along(axis, |_| position)
                .apply_along(axis.invert(), |v| v + px(9.) - width),
            size(width, width).apply_along(axis, |_| track.thumb),
        );
        let color = if active {
            ink(BLUE)
        } else {
            ink(MUTED).alpha(0.56)
        };
        w.paint_quad(fill(thumb, color).corner_radii(width * 0.5));
        w.set_cursor_style(CursorStyle::PointingHand, &hit);
        let down = bar.clone();
        let clicked = target.clone();
        let id = hit.id;
        w.on_mouse_event(move |e: &MouseDownEvent, phase, w, cx| {
            if phase != DispatchPhase::Bubble || e.button != MouseButton::Left || !id.is_hovered(w)
            {
                return;
            }
            let pos = e.position.along(axis);
            let grab = if pos >= position && pos <= position + track.thumb {
                pos - position
            } else {
                let half = track.thumb * 0.5;
                track.seek(&clicked, pos, half, cx);
                half
            };
            down.update(cx, |state, _| {
                let list = match &clicked {
                    Target::List(list) => Some(list.clone()),
                    _ => None,
                };
                state.drag = Some(Drag { list, grab });
                if let Target::List(list) = &clicked {
                    list.scrollbar_drag_started();
                }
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
                    track.seek(&target, e.position.along(axis), drag.grab, cx);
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
    }
}

/// The original Div remains the layout node. An extra child would alter content bounds,
/// scroll-to-item indices, and (for nested scroll areas) the clipping and wheel target.
#[derive(IntoElement)]
pub(crate) struct Area {
    inner: Stateful<Div>,
    axis: Axis,
    handle: Option<ScrollHandle>,
}

pub(crate) fn vertical(inner: Stateful<Div>) -> Area {
    Area {
        inner: inner.overflow_y_scroll(),
        axis: Axis::Vertical,
        handle: None,
    }
}

pub(crate) fn horizontal(inner: Stateful<Div>) -> Area {
    Area {
        inner: inner.overflow_x_scroll(),
        axis: Axis::Horizontal,
        handle: None,
    }
}

impl Styled for Area {
    fn style(&mut self) -> &mut StyleRefinement {
        self.inner.style()
    }
}
impl ParentElement for Area {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.inner.extend(elements);
    }
}
impl InteractiveElement for Area {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.inner.interactivity()
    }
}
impl StatefulInteractiveElement for Area {
    fn track_scroll(mut self, handle: &ScrollHandle) -> Self {
        self.handle = Some(handle.clone());
        self
    }
}

impl RenderOnce for Area {
    fn render(self, w: &mut Window, cx: &mut App) -> impl IntoElement {
        // Stateful<Div> is constructed by assigning an id.
        let id = Element::id(&self.inner).expect("scroll area has an id");
        let handle = self.handle.unwrap_or_else(|| {
            w.use_keyed_state(id.clone(), cx, |_, _| ScrollHandle::new())
                .read(cx)
                .clone()
        });
        Surface {
            inner: self.inner.track_scroll(&handle).into_any_element(),
            handle,
            id,
            axis: self.axis,
        }
    }
}

struct Surface {
    inner: AnyElement,
    handle: ScrollHandle,
    id: ElementId,
    axis: Axis,
}
impl Element for Surface {
    type RequestLayoutState = ();
    type PrepaintState = Option<Overlay>;
    fn id(&self) -> Option<ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }
    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        w: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.inner.request_layout(w, cx), ())
    }
    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        w: &mut Window,
        cx: &mut App,
    ) -> Option<Overlay> {
        self.inner.prepaint(w, cx);
        let max = self.handle.max_offset().along(self.axis);
        if max <= px(0.) {
            return None;
        }
        Overlay::new(
            bounds,
            self.axis,
            max,
            -self.handle.offset().along(self.axis),
            Target::Scroll(self.handle.clone()),
            w.use_keyed_state(self.id.clone(), cx, |_, _| Bar::default()),
            w,
        )
    }
    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        bar: &mut Option<Overlay>,
        w: &mut Window,
        cx: &mut App,
    ) {
        self.inner.paint(w, cx);
        if let Some(bar) = bar.take() {
            bar.paint(w, cx);
        }
    }
}

pub(super) fn uniform(
    id: impl Into<ElementId>,
    handle: &UniformListScrollHandle,
    items: impl IntoElement,
) -> Stateful<Div> {
    let scroll = handle.0.borrow().base_handle.clone();
    list_panel(id, items, move |bounds, w, cx| {
        let max = scroll.max_offset().y;
        if max <= px(0.) {
            return None;
        }
        // Anchor to the visible pane, even for a horizontally scrolled table.
        let bounds = bounds
            .intersect(&scroll.bounds())
            .intersect(&w.content_mask().bounds);
        Overlay::new(
            bounds,
            Axis::Vertical,
            max,
            -scroll.offset().y,
            Target::Scroll(scroll),
            w.use_state(cx, |_, _| Bar::default()),
            w,
        )
    })
}

pub(super) fn scrollable(
    id: impl Into<ElementId>,
    list: &ListState,
    items: impl IntoElement,
) -> Stateful<Div> {
    let list = list.clone();
    let old_width = list.viewport_bounds().size.width;
    list_panel(id, items, move |bounds, w, cx| {
        // Seed unseen rows after the list has cleared its height hints on resize.
        let mut max = list.max_offset_for_scrollbar().y;
        if max <= px(0.) {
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
        Overlay::new(
            bounds,
            Axis::Vertical,
            max,
            -list.scroll_px_offset_for_scrollbar().y,
            Target::List(list),
            bar,
            w,
        )
    })
}

fn list_panel(
    id: impl Into<ElementId>,
    items: impl IntoElement,
    prepare: impl FnOnce(Bounds<Pixels>, &mut Window, &mut App) -> Option<Overlay> + 'static,
) -> Stateful<Div> {
    let overlay = canvas(prepare, |_, data, w, cx| {
        if let Some(bar) = data {
            bar.paint(w, cx);
        }
    })
    .absolute()
    .inset_0();
    column()
        .id(id)
        .relative()
        .flex_1()
        .min_h_0()
        .child(items)
        .child(overlay)
}
