//! Overlay the scroll viewport, never its moving contents. Native divs, virtual lists
//! and editors keep their own wheel, focus, keyboard and scroll-anchor behavior.
use crate::chrome::{BLUE, INK, MUTED, column, ink};
use gpui::{prelude::*, *};
use std::{
    cell::Cell,
    time::{Duration, Instant},
};

/// A quiet bar stays this long after the pointer left its pane or its content stopped moving,
const LINGER: Duration = Duration::from_millis(700);
/// then fades out over this long.
const FADE: Duration = Duration::from_millis(220);
/// The free margin a pane keeps beside its list when the bar sits outside the rows.
const MARGIN: Pixels = px(8.);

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
    /// Scroll offset at the last paint. Content that moved shows its bar.
    offset: Cell<Option<Pixels>>,
    /// Whether the pointer kept the bar visible at the last paint.
    held: Cell<bool>,
    /// When the bar was last held or moved. It lingers and fades from here.
    released: Cell<Option<Instant>>,
    wake: Option<Task<()>>,
}

/// Where a bar sits and whether it hides at rest.
#[derive(Clone, Copy, Default)]
struct Look {
    /// The conversation keeps its bar in view.
    pinned: bool,
    /// Distance past the viewport's edge, into the pane's own margin.
    outset: Pixels,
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
    /// The scroll viewport of a bar that hides at rest. The pointer inside it shows the bar.
    pane: Option<Hitbox>,
    position: Pixels,
    offset: Pixels,
}

impl Overlay {
    #[allow(clippy::too_many_arguments)]
    fn new(
        bounds: Bounds<Pixels>,
        axis: Axis,
        max: Pixels,
        offset: Pixels,
        target: Target,
        bar: Entity<Bar>,
        look: Look,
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
        let end = (bounds.bottom_right().along(cross) + look.outset)
            .min(w.viewport_size().along(cross) - crate::frame::RESIZE_EDGE);
        let rail = Bounds::new(
            bounds.origin.apply_along(cross, |_| end - px(11.)),
            bounds.size.apply_along(cross, |_| px(11.)),
        );
        // Under the rail, and transparent to everything in the pane.
        let pane = (!look.pinned).then(|| w.insert_hitbox(bounds, HitboxBehavior::Normal));
        let hit = w.insert_hitbox(rail, HitboxBehavior::BlockMouseExceptScroll);
        Some(Self {
            target,
            bar,
            track,
            hit,
            pane,
            position,
            offset,
        })
    }

    /// Opacity of a bar that hides at rest. Schedules the repaint that takes it away.
    fn presence(
        bar: &Entity<Bar>,
        held: bool,
        offset: Pixels,
        view: EntityId,
        w: &mut Window,
        cx: &mut App,
    ) -> f32 {
        let now = Instant::now();
        let state = bar.read(cx);
        let moved = state.offset.replace(Some(offset)) != Some(offset);
        let was = state.held.replace(held);
        if held || was || moved {
            state.released.set(Some(now));
        }
        if held {
            return 1.;
        }
        let Some(idle) = state.released.get().map(|at| now - at) else {
            return 0.;
        };
        if idle < LINGER {
            bar.update(cx, |state, cx| {
                state.wake = Some(cx.spawn(async move |_, cx| {
                    cx.background_executor().timer(LINGER - idle).await;
                    cx.update(|cx| cx.notify(view));
                }));
            });
            1.
        } else if idle < LINGER + FADE {
            w.request_animation_frame();
            1. - (idle - LINGER).as_secs_f32() / FADE.as_secs_f32()
        } else {
            0.
        }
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
            Look::default(),
            w,
        )
    }

    pub(super) fn paint(self, w: &mut Window, cx: &mut App) {
        let Self {
            target,
            bar,
            track,
            hit,
            pane,
            position,
            offset,
        } = self;
        let view = w.current_view();
        let hover = hit.is_hovered(w);
        let dragging = bar.read(cx).drag.is_some();
        let active = hover || dragging;
        let pane = pane.map(|pane| (pane.id, pane.is_hovered(w)));
        let presence = match pane {
            Some((_, near)) => Self::presence(&bar, near || active, offset, view, w, cx),
            None => 1.,
        };
        let width = px(if active {
            7.
        } else if pane.is_some() {
            3.
        } else {
            4.
        });
        let axis = track.axis;
        let thumb = Bounds::new(
            hit.bounds
                .origin
                .apply_along(axis, |_| position)
                .apply_along(axis.invert(), |v| v + px(9.) - width),
            size(width, width).apply_along(axis, |_| track.thumb),
        );
        // Accent marks the drag, a state. Hover stays neutral.
        let color = if dragging {
            ink(BLUE)
        } else if hover {
            ink(INK).alpha(0.62)
        } else {
            ink(MUTED).alpha(0.56 * presence)
        };
        if presence > 0. {
            w.paint_quad(fill(thumb, color).corner_radii(width * 0.5));
        }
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
            } else if hover != id.is_hovered(w)
                || pane.is_some_and(|(pane, near)| near != pane.is_hovered(w))
            {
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
    look: Look,
    from_end: bool,
}

impl Area {
    /// Keeps the bar in view, for content whose hidden part must not go unnoticed.
    pub(crate) fn pinned(mut self) -> Self {
        self.look.pinned = true;
        self
    }

    /// Shows the end of the content first. Not together with a handle of the caller's.
    pub(crate) fn start_at_end(mut self) -> Self {
        self.from_end = true;
        self
    }
}

pub(crate) fn vertical(inner: Stateful<Div>) -> Area {
    Area {
        inner: inner.overflow_y_scroll(),
        axis: Axis::Vertical,
        handle: None,
        look: Look::default(),
        from_end: false,
    }
}

pub(crate) fn horizontal(inner: Stateful<Div>) -> Area {
    Area {
        inner: inner.overflow_x_scroll(),
        axis: Axis::Horizontal,
        handle: None,
        look: Look::default(),
        from_end: false,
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
            w.use_keyed_state(id.clone(), cx, |_, _| {
                let handle = ScrollHandle::new();
                if self.from_end {
                    handle.scroll_to_bottom();
                }
                handle
            })
            .read(cx)
            .clone()
        });
        Surface {
            inner: self.inner.track_scroll(&handle).into_any_element(),
            handle,
            id,
            axis: self.axis,
            look: self.look,
        }
    }
}

struct Surface {
    inner: AnyElement,
    handle: ScrollHandle,
    id: ElementId,
    axis: Axis,
    look: Look,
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
            self.look,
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
    uniform_at(id, handle, items, Look::default())
}

/// A list whose rows reach its edge, in a pane that keeps [`MARGIN`] free beside it.
/// The bar sits in that margin, clear of the rows.
pub(super) fn uniform_outside(
    id: impl Into<ElementId>,
    handle: &UniformListScrollHandle,
    items: impl IntoElement,
) -> Stateful<Div> {
    uniform_at(
        id,
        handle,
        items,
        Look {
            pinned: false,
            outset: MARGIN,
        },
    )
}

fn uniform_at(
    id: impl Into<ElementId>,
    handle: &UniformListScrollHandle,
    items: impl IntoElement,
    look: Look,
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
            look,
            w,
        )
    })
}

pub(super) fn scrollable(
    id: impl Into<ElementId>,
    list: &ListState,
    items: impl IntoElement,
) -> Stateful<Div> {
    listed(id, list, items, Look::default())
}

/// The conversation of a tab. Its bar stays in view.
pub(super) fn conversation(
    id: impl Into<ElementId>,
    list: &ListState,
    items: impl IntoElement,
) -> Stateful<Div> {
    listed(
        id,
        list,
        items,
        Look {
            pinned: true,
            outset: px(0.),
        },
    )
}

fn listed(
    id: impl Into<ElementId>,
    list: &ListState,
    items: impl IntoElement,
    look: Look,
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
            look,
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
