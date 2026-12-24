use super::*;
use serde_json::Value;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

#[derive(Default)]
pub(super) struct Rewind(RefCell<Option<RewindPage>>);

struct RewindPage {
    doc: action::DocFence,
    stamp: Option<(u64, u64)>,
    handle: ScrollHandle,
    pick: Option<Pick>,
}

struct Pick {
    id: String,
    reveal: Rc<Cell<Reveal>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Reveal {
    Pending,
    Queued,
    Done,
}

impl Drop for Pick {
    fn drop(&mut self) {
        self.reveal.set(Reveal::Done);
    }
}

fn picked_under<'a>(s: &'a Snap, n: &'a SNode) -> Option<&'a SNode> {
    if n.hidden() || matches!(n.kind.as_str(), "spacer" | "toast") {
        None
    } else if n.str("mark") == Some("pick") {
        Some(n)
    } else if n.flag("collapsed") {
        None
    } else {
        s.kids(n).find_map(|child| picked_under(s, child))
    }
}

fn reveal_offset(viewport: Bounds<Pixels>, mark: Bounds<Pixels>) -> Pixels {
    if mark.top() < viewport.top() || mark.size.height > viewport.size.height {
        viewport.top() - mark.top()
    } else if mark.bottom() > viewport.bottom() {
        viewport.bottom() - mark.bottom()
    } else {
        px(0.)
    }
}

impl Rewind {
    pub(super) fn clear(&self) {
        self.0.borrow_mut().take();
    }

    pub(super) fn update(&self, s: Option<&Snap>) -> Option<ScrollHandle> {
        let Some(s) = s else {
            self.clear();
            return None;
        };
        let mut state = self.0.borrow_mut();
        if state.as_ref().is_none_or(|p| !p.doc.matches(s)) {
            *state = Some(RewindPage {
                doc: action::DocFence::new(s),
                stamp: None,
                handle: ScrollHandle::new(),
                pick: None,
            });
        }
        let page = state.as_mut()?;
        if page.stamp != s.stamp {
            page.stamp = s.stamp;
            let picked = s.region("main").and_then(|root| picked_under(s, root));
            if page.pick.as_ref().map(|p| p.id.as_str()) != picked.map(|n| n.id.as_str()) {
                page.pick = picked.map(|n| Pick {
                    id: n.id.clone(),
                    reveal: Rc::new(Cell::new(Reveal::Pending)),
                });
            }
        }
        Some(page.handle.clone())
    }

    pub(super) fn marker(&self, s: &Snap, n: &SNode) -> Option<impl IntoElement + use<>> {
        let state = self.0.borrow();
        let page = state.as_ref().filter(|p| p.doc.matches(s))?;
        let pick = page
            .pick
            .as_ref()
            .filter(|p| p.id == n.id && p.reveal.get() == Reveal::Pending)?;
        let reveal = pick.reveal.clone();
        let handle = page.handle.clone();
        Some(
            canvas(
                move |mark, w, _| {
                    let viewport = handle.bounds();
                    if viewport.size.height <= px(0.) {
                        return;
                    }
                    let delta = reveal_offset(viewport, mark);
                    if delta == px(0.) {
                        reveal.set(Reveal::Done);
                        return;
                    }
                    reveal.set(Reveal::Queued);
                    let before = handle.offset();
                    w.on_next_frame(move |w, _| {
                        if reveal.replace(Reveal::Done) == Reveal::Queued
                            && handle.offset() == before
                        {
                            handle.set_offset(point(before.x, before.y + delta));
                            w.refresh();
                        }
                    });
                },
                |_, (), _, _| {},
            )
            .absolute()
            .inset_0(),
        )
    }
}

pub(super) fn caret_field(n: &SNode) -> Option<&str> {
    n.get("anchor")?.get("caret")?.as_str()
}

fn node_anchor(n: &SNode) -> Option<(&str, Side)> {
    let anchor = n.obj("anchor")?;
    let id = anchor.get("node")?.as_str()?;
    let side = if anchor.get("side").and_then(Value::as_str) == Some("below") {
        Side::Below
    } else {
        Side::Above
    };
    Some((id, side))
}

pub(super) fn floating(n: &SNode) -> bool {
    n.kind == "picker"
        || (n.kind == "overlay"
            && (caret_field(n).is_some()
                || node_anchor(n).is_some()
                || n.flag("modal")
                || n.str("anchor").is_none_or(|anchor| anchor == "center")))
}

#[derive(Clone, Copy)]
enum Side {
    Above,
    Below,
}

type AnchorBounds = std::rc::Rc<RefCell<std::collections::HashMap<String, Bounds<Pixels>>>>;

#[derive(Default)]
pub(crate) struct Anchors(AnchorBounds);

fn watches(s: &Snap, n: &SNode) -> bool {
    s.region("layer").is_some_and(|root| {
        s.kids(root)
            .any(|layer| !layer.hidden() && node_anchor(layer).is_some_and(|(id, _)| id == n.id))
    })
}

impl Anchors {
    pub(super) fn clear(&self) {
        self.0.borrow_mut().clear();
    }

    pub(super) fn hosted(&self, s: &Snap, n: &SNode, child: Div) -> Div {
        if !watches(s, n) {
            return child;
        }
        let target = n.id.clone();
        let bounds = self.0.clone();
        child.relative().child(
            canvas(
                move |extent, w, _| record(&bounds, target, extent, w),
                |_, (), _, _| {},
            )
            .absolute()
            .inset_0(),
        )
    }

    pub(crate) fn watch<E: IntoElement>(&self, s: &Snap, n: &SNode, child: E) -> AnyElement {
        let child = child.into_any_element();
        if !watches(s, n) {
            return child;
        }
        WatchAnchor {
            child,
            target: n.id.clone(),
            bounds: self.0.clone(),
        }
        .into_any_element()
    }
}

fn record(bounds: &AnchorBounds, target: String, extent: Bounds<Pixels>, w: &Window) {
    let visible = extent.intersect(&w.content_mask().bounds);
    if visible.size.width > px(0.) && visible.size.height > px(0.) {
        bounds.borrow_mut().insert(target, visible);
    }
}

struct WatchAnchor {
    child: AnyElement,
    target: String,
    bounds: AnchorBounds,
}

impl Element for WatchAnchor {
    type RequestLayoutState = ();
    type PrepaintState = ();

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
        (self.child.request_layout(w, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        w: &mut Window,
        cx: &mut App,
    ) {
        record(&self.bounds, self.target.clone(), bounds, w);
        self.child.prepaint(w, cx);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        w: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(w, cx);
    }
}

fn sheet_origin(
    pane: Bounds<Pixels>,
    sheet: Size<Pixels>,
    anchor: Option<(Bounds<Pixels>, Side)>,
) -> Point<Pixels> {
    let gap = px(6.);
    let mut at = pane.center() - point(sheet.width * 0.5, sheet.height * 0.5);
    if let Some((target, side)) = anchor {
        // Flip if the other side has more room, then keep the entire sheet inside its pane.
        let above = target.top() - pane.top();
        let below = pane.bottom() - target.bottom();
        let need = sheet.height + gap;
        let use_above = match side {
            Side::Above => above >= need || above >= below,
            Side::Below => below < need && above > below,
        };
        at = point(
            target.left(),
            if use_above {
                target.top() - need
            } else {
                target.bottom() + gap
            },
        );
    }
    point(
        at.x.clamp(pane.left(), (pane.right() - sheet.width).max(pane.left())),
        at.y.clamp(pane.top(), (pane.bottom() - sheet.height).max(pane.top())),
    )
}

pub(super) fn close_action(n: &SNode) -> Option<&str> {
    n.arr("actions").iter().find_map(|action| {
        if action.get("on") == Some(&Value::Bool(false))
            || action.get("disabled") == Some(&Value::Bool(true))
        {
            return None;
        }
        let keys = action.get("keys")?.as_array()?;
        keys.iter()
            .filter_map(|v| v.as_str())
            .any(|key| key.eq_ignore_ascii_case("esc") || key.eq_ignore_ascii_case("escape"))
            .then(|| action.get("id")?.as_str())
            .flatten()
    })
}

impl Surface<'_> {
    pub(super) fn omp_layer(&self, s: &Snap, n: &SNode, cx: &Context<Deck>) -> AnyElement {
        let end = n
            .str("end")
            .and_then(|id| s.kids(n).find(|child| child.id == id));
        let review = self.plan_review(s, n, cx);
        let content = if review.is_some() {
            div()
        } else if n.kind == "overlay" {
            column().gap_2().children(
                s.kids(n)
                    .filter(|child| end.is_none_or(|end| end.id != child.id))
                    .map(|c| self.omp_node(s, c, cx)),
            )
        } else {
            self.omp_node(s, n, cx)
        };
        let size = match n.str("size") {
            _ if review.is_some() => rems(62.5),
            Some("sm") => rems(25.),
            Some("lg") => rems(47.5),
            Some("full" | "screen") => rems(62.5),
            _ => rems(36.25),
        };
        let node = node_anchor(n).map(|(id, side)| (id.to_owned(), side));
        let caret = caret_field(n).map(|id| (s.sf.clone(), id.to_owned()));
        let node_bounds = self.live.hosted.anchors.0.clone();
        let caret_bounds = self.live.remote_caret.clone();
        let backdrop = (n.flag("modal") || (node.is_none() && caret.is_none())).then(|| {
            div()
                .id(("omp-modal-backdrop", n.ord as usize))
                .occlude()
                .when(node.is_none(), |d| d.bg(rgba(0x02060ab3)))
                .on_click(self.screen_gesture(s, n, Gesture::Outside, cx))
        });
        let sheet = panel()
            .id(("omp-sheet", n.ord as usize))
            .occlude()
            .w(if caret.is_some() { rems(23.5) } else { size })
            .min_h_0()
            .shadow_lg()
            .overflow_hidden()
            .when(caret.is_none(), |sheet| {
                sheet.child(
                    row()
                        .px_3()
                        .py_2()
                        .bg(rgb(SELECT))
                        .flex_shrink_0()
                        .border_b_1()
                        .border_color(rgb(LINE))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .font_weight(FontWeight::SEMIBOLD)
                                .truncate()
                                .child(
                                    n.get("title")
                                        .and_then(data::value_text)
                                        .or_else(|| n.get("head").and_then(data::value_text))
                                        .unwrap_or_else(|| "Session controls".into_any_element()),
                                ),
                        )
                        .when_some(n.get("meta").and_then(data::value_text), |r, meta| {
                            r.child(
                                div()
                                    .min_w_0()
                                    .text_color(rgb(MUTED))
                                    .text_size(px(12.))
                                    .truncate()
                                    .child(meta),
                            )
                        })
                        .when_some(end, |r, end| r.child(self.omp_node(s, end, cx)))
                        .child(
                            self.bind_screen_action(
                                crate::chrome::danger_button(("omp-layer-close", n.ord as usize))
                                    .aria_label("Close")
                                    .tooltip(crate::inventory::tip("Close · Esc"))
                                    .child(glyph("x")),
                                s,
                                n,
                                Gesture::Close,
                                cx,
                            ),
                        ),
                )
            })
            .child(match review {
                Some(review) => review.into_any_element(),
                None => column()
                    .id("omp-sheet-body")
                    .min_h_0()
                    .map(crate::scrollbar::vertical)
                    .when(caret.is_some(), |d| d.p_1())
                    .when(caret.is_none(), |d| d.p_3())
                    .child(content)
                    .into_any_element(),
            });
        canvas(
            move |_, w, cx| {
                let mask = w.content_mask();
                let pane = mask.bounds;
                let sheet = sheet
                    .max_w(pane.size.width * 0.90)
                    .max_h(pane.size.height * 0.80)
                    .into_any_element();
                let backdrop =
                    backdrop.map(|b| b.w(pane.size.width).h(pane.size.height).into_any_element());
                let portal = canvas(
                    move |_, w, cx| {
                        // Resolve after the pane's normal content and earlier sheets have prepainted.
                        let anchor = if let Some((id, side)) = node {
                            Some((node_bounds.borrow().get(&id).copied()?, side))
                        } else if let Some((sf, id)) = caret {
                            let previous = caret_bounds.borrow();
                            let (_, _, at) = previous.as_ref().filter(|(surface, field, at)| {
                                *surface == sf && *field == id && pane.contains(at)
                            })?;
                            Some((Bounds::new(*at, gpui::size(px(1.), px(18.))), Side::Below))
                        } else {
                            None
                        };
                        let mut sheet = sheet;
                        let mut backdrop = backdrop;
                        if let Some(backdrop) = &mut backdrop {
                            backdrop.prepaint_as_root(
                                pane.origin,
                                pane.size.map(AvailableSpace::Definite),
                                w,
                                cx,
                            );
                        }
                        let extent =
                            sheet.layout_as_root(pane.size.map(AvailableSpace::Definite), w, cx);
                        sheet.prepaint_at(sheet_origin(pane, extent, anchor), w, cx);
                        Some((sheet, backdrop))
                    },
                    |_, painted, w, cx| {
                        if let Some((mut sheet, backdrop)) = painted {
                            if let Some(mut backdrop) = backdrop {
                                backdrop.paint(w, cx);
                            }
                            sheet.paint(w, cx);
                        }
                    },
                );
                // defer_draw starts at prepaint, even for a canvas created outside the layout tree.
                let mut portal = portal.into_any_element();
                portal.layout_as_root(pane.size.map(AvailableSpace::Definite), w, cx);
                w.defer_draw(portal, Point::default(), 1, Some(mask));
            },
            |_, (), _, _| {},
        )
        .absolute()
        .into_any_element()
    }

    /// The composer under a dialog: one row with the kept draft. Pressing it hands the keys back
    /// to the composer, which omp then unfolds.
    pub(super) fn folded_composer(&self, s: &Snap, cx: &Context<Deck>) -> Div {
        let Some(field) = s.composer() else {
            return div();
        };
        let draft = field.text().lines().find(|line| !line.trim().is_empty());
        let text = draft
            .or_else(|| field.str("placeholder"))
            .unwrap_or("Write a message…");
        let line = crate::chrome::neutral_button("folded-composer")
            .w_full()
            .min_w_0()
            .aria_label("Return to the composer")
            .tooltip(crate::inventory::tip("Write a message instead"))
            .child(glyph("edit").text_color(rgb(MUTED)))
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .when(draft.is_none(), |d| d.text_color(rgb(MUTED)))
                    .child(data::clean(text).into_owned()),
            );
        div()
            .w_full()
            .min_w_0()
            .child(self.bind_screen_action(line, s, field, Gesture::Focus, cx))
    }

    pub(super) fn jobs_split(&self, s: &Snap, root: &SNode, cx: &Context<Deck>) -> Div {
        row()
            .w_full()
            .min_w_0()
            .items_start()
            .flex_wrap()
            .gap_2()
            .children(s.kids(root).filter(|n| self.shows(n)).map(|n| {
                let master = n.role() == "omp.jobs.master";
                div()
                    .min_w_0()
                    .max_w_full()
                    .when(master, |d| {
                        d.flex_grow_1().flex_basis(relative(0.36)).min_w(rems(10.))
                    })
                    .when(!master, |d| {
                        d.flex_grow_1().flex_basis(relative(0.59)).min_w(rems(14.))
                    })
                    .child(self.omp_node(s, n, cx))
            }))
    }

    pub(super) fn dock_job(&self, s: &Snap, n: &SNode, cx: &Context<Deck>) -> Div {
        let mut button = row()
            .id(("dock-job", n.ord as usize))
            .min_w_0()
            .gap_1()
            .rounded_md()
            .flex_1()
            .children(s.kids(n).map(|c| self.omp_node(s, c, cx)));
        if let Some(title) = n.str("title") {
            button = button.tooltip(crate::inventory::tip(&data::clean(title)));
        }
        if n.flag("disabled") {
            button = button.opacity(0.5).cursor_not_allowed();
        } else if n.click().is_some() || n.dblclick().is_some() {
            button = self.bind_screen_action(
                button.hover(lift).cursor_pointer(),
                s,
                n,
                Gesture::Click,
                cx,
            );
        }
        row()
            .w_full()
            .min_w_0()
            .group("dock-job-row")
            .child(button)
            .children(self.offered_controls(s, n, cx).map(|b| {
                b.flex_none()
                    .invisible()
                    .group_hover("dock-job-row", |d| d.visible())
            }))
    }

    pub(super) fn checklist_hud(&self, s: &Snap, n: &SNode, cx: &Context<Deck>) -> Div {
        let phases = n.arr("phases");
        let (closed, total) = todo_counts(phases);
        if total == 0 {
            return div();
        }
        let open = self
            .live
            .hosted
            .hud
            .as_ref()
            .is_some_and(|f| f.same_node(s, n));
        let current = todo_current(phases)
            .map(|mut text| {
                if let Some(end) = text.find(['\n', '\r']) {
                    text.truncate(end);
                }
                text
            })
            .filter(|t| !t.trim().is_empty());
        let tone = if closed == total { TEAL } else { BLUE };
        let uid = self.uid;
        let fence = NodeFence::new(s, n);
        let id = n.ord as usize;
        let mut chip = action::focusable(crate::chrome::neutral_button(("todo-hud", id)))
            .min_w_0()
            .max_w_full()
            .aria_expanded(open)
            .child(glyph("checklist").text_color(rgb(tone)))
            .child(heading(format!("Todo {closed}/{total}")).flex_none())
            .when_some(current, |d, text| {
                d.child(label(format!("· {}", text.trim())).min_w_0().truncate())
            })
            .on_click(cx.listener(move |d, _, _, cx| {
                if !d.hosted_input(uid) {
                    return;
                }
                let doc = d.remote_doc();
                let Some(n) = fence.get(doc) else { return };
                let event = chat_events::activate(&doc.sf, &n.id, "hud");
                if open {
                    d.live.hosted.hud = None;
                } else {
                    d.live.hosted.hud_phases.clear();
                    d.live.hosted.hud = Some(fence.clone());
                }
                d.desktop.chat_event(uid, event);
                cx.stop_propagation();
                cx.notify();
            }));
        if !open {
            return row().min_w_0().child(chip);
        }

        let trigger = Rc::new(Cell::new(Bounds::<Pixels>::default()));
        let trigger_hitbox = trigger.clone();
        chip = chip.relative().child(
            canvas(
                move |bounds, _, _| trigger_hitbox.set(bounds),
                |_, (), _, _| {},
            )
            .absolute()
            .inset_0(),
        );

        let mut body = column()
            .id(("todo-hud-body", id))
            .max_h(rems(16.))
            .map(crate::scrollbar::vertical)
            .gap_2()
            .p_2();
        for (i, phase) in phases.iter().enumerate() {
            let items = todo_items(phase);
            let title = phase
                .get("title")
                .map(desktop::prop_value)
                .filter(|t| !t.trim().is_empty());
            let titled = phases.len() > 1 || title.is_some();
            let expanded = !titled
                || self
                    .live
                    .hosted
                    .hud_phases
                    .get(&i)
                    .copied()
                    .unwrap_or_else(|| {
                        phase.get("collapsed").and_then(Value::as_bool) != Some(true)
                    });
            if titled {
                let (done, total) = todo_counts(std::slice::from_ref(phase));
                let fence = NodeFence::new(s, n);
                body = body.child(
                    action::focusable(crate::chrome::neutral_button(("todo-hud-phase", i)))
                        .w_full()
                        .aria_expanded(expanded)
                        .child(glyph(if expanded {
                            "chevron-down"
                        } else {
                            "chevron-right"
                        }))
                        .child(
                            heading(title.unwrap_or_else(|| format!("Phase {}", i + 1))).flex_1(),
                        )
                        .child(data::badge(
                            format!("{done}/{total}"),
                            if done == total { TEAL } else { BLUE },
                        ))
                        .on_click(cx.listener(move |d, _, _, cx| {
                            if !d.hosted_input(uid)
                                || fence.get(d.remote_doc()).is_none()
                                || d.live.hosted.hud.is_none()
                            {
                                return;
                            }
                            d.live.hosted.hud_phases.insert(i, !expanded);
                            cx.stop_propagation();
                            cx.notify();
                        })),
                );
            }
            if expanded {
                body = body.children(items.iter().map(todo_row));
            }
        }

        let fence = NodeFence::new(s, n);
        let popup = panel()
            .id(("todo-hud-popup", id))
            .occlude()
            .w(rems(25.))
            .max_w(relative(0.9))
            .shadow_lg()
            .on_mouse_down_out(cx.listener(move |d, e: &MouseDownEvent, _, cx| {
                if !trigger.get().contains(&e.position)
                    && d.desktop.active() == Some(uid)
                    && fence.get(d.remote_doc()).is_some()
                    && d.live.hosted.hud.take().is_some()
                {
                    cx.notify();
                }
            }))
            .child(
                row()
                    .px_2()
                    .py_1()
                    .border_b_1()
                    .border_color(rgb(LINE))
                    .bg(rgb(SELECT))
                    .child(heading("Checklist").flex_1())
                    .child(data::badge(format!("{closed}/{total}"), tone)),
            )
            .child(body);
        row().min_w_0().relative().child(chip).child(
            deferred(
                anchored()
                    .anchor(Anchor::BottomLeft)
                    .offset(point(px(0.), -px(6.)))
                    .snap_to_window_with_margin(px(6.))
                    .child(popup),
            )
            .with_priority(4),
        )
    }

    pub(super) fn git_page(&self, s: &Snap, root: &SNode, wide: bool, cx: &Context<Deck>) -> Div {
        let mut panes = if wide {
            row().items_stretch()
        } else {
            column()
        };
        for (i, pane) in s.kids(root).filter(|n| !n.hidden()).enumerate() {
            let mut children = s.kids(pane).filter(|n| !n.hidden()).peekable();
            let bar = if children.peek().is_some_and(|n| n.role().ends_with(".bar")) {
                children.next().map(|bar| self.omp_node(s, bar, cx))
            } else {
                None
            };
            let body = column()
                .id(("omp-git-scroll", pane.ord as usize))
                .w_full()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .gap_2()
                .p_2()
                .map(crate::scrollbar::vertical);
            let body = if pane.children.is_empty() {
                body.child(self.omp_node(s, pane, cx))
            } else {
                body.children(children.map(|n| self.omp_node(s, n, cx)))
            };
            panes = panes.child(
                panel()
                    .min_h_0()
                    .min_w_0()
                    .overflow_hidden()
                    .when(!wide || i == 0, |d| d.flex_1())
                    .when(wide && i != 0, |d| {
                        d.w(relative(0.35)).min_w(rems(15.)).max_w(rems(27.))
                    })
                    .when_some(bar, |d, bar| {
                        d.child(
                            div()
                                .flex_shrink_0()
                                .px_2()
                                .py_1()
                                .bg(rgb(SELECT))
                                .border_b_1()
                                .border_color(rgb(LINE))
                                .child(bar),
                        )
                    })
                    .child(body),
            );
        }
        panes.w_full().min_w_0().min_h_0().flex_1().gap_2()
    }
}

fn todo_items(phase: &Value) -> &[Value] {
    phase
        .get("items")
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

fn todo_status(item: &Value) -> &str {
    item.get("status")
        .and_then(Value::as_str)
        .unwrap_or("pending")
}

fn todo_counts(phases: &[Value]) -> (usize, usize) {
    phases
        .iter()
        .flat_map(todo_items)
        .fold((0, 0), |(closed, total), item| {
            (
                closed + usize::from(matches!(todo_status(item), "done" | "dropped")),
                total + 1,
            )
        })
}

fn todo_current(phases: &[Value]) -> Option<String> {
    let items = || phases.iter().flat_map(todo_items);
    items()
        .find(|it| todo_status(it) == "active")
        .or_else(|| items().find(|it| todo_status(it) == "pending"))?
        .get("text")
        .map(desktop::prop_value)
}

fn todo_row(it: &Value) -> Div {
    let (icon_name, color, strike) = match todo_status(it) {
        "done" => ("check", TEAL, true),
        "dropped" => ("x", MUTED, true),
        "active" => ("play", BLUE, false),
        "blocked" => ("warn", GOLD, false),
        _ => ("circle", MUTED, false),
    };
    row()
        .items_start()
        .gap_2()
        .min_w_0()
        .child(glyph(icon_name).text_color(rgb(color)))
        .child(
            column()
                .flex_1()
                .min_w_0()
                .gap_1()
                .child(
                    div()
                        .whitespace_normal()
                        .when(strike, |d| d.text_color(rgb(MUTED)).line_through())
                        .children(it.get("text").and_then(data::value_text)),
                )
                .when_some(it.get("note").and_then(data::value_text), |d, note| {
                    d.child(
                        div()
                            .text_size(rems(0.8))
                            .text_color(rgb(MUTED))
                            .child(note),
                    )
                }),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::prelude::v1::test;

    #[test]
    fn anchored_sheet_flips_and_clamps_inside_its_split_not_the_window() {
        let pane = Bounds::new(point(px(600.), px(120.)), size(px(320.), px(420.)));
        let sheet = size(px(230.), px(160.));
        let high = Bounds::new(point(px(830.), px(154.)), size(px(43.), px(25.)));
        assert_eq!(
            sheet_origin(pane, sheet, Some((high, Side::Above))),
            point(px(690.), px(185.))
        );
        let low = Bounds::new(point(px(642.), px(470.)), size(px(110.), px(24.)));
        assert_eq!(
            sheet_origin(pane, sheet, Some((low, Side::Above))),
            point(px(642.), px(304.))
        );
    }

    #[test]
    fn rewind_follows_nested_pick_only_when_the_mark_changes() {
        let (mut mirror, mut s) = super::super::hosted_fixture(
            json!([["add","history","main",null,{"id":"history","k":"col","c":[
                {"id":"first","k":"card","p":{"mark":"pick"}},
                {"id":"second","k":"card","p":{"mark":"drop"}}
            ]}]]),
        );
        let rewind = Rewind::default();
        let handle = rewind.update(Some(&s)).unwrap();
        assert!(rewind.marker(&s, s.get("first").unwrap()).is_some());
        {
            let stored = rewind.0.borrow();
            stored
                .as_ref()
                .unwrap()
                .pick
                .as_ref()
                .unwrap()
                .reveal
                .set(Reveal::Done);
        }
        handle.set_offset(point(px(0.), -px(225.)));
        super::super::fixture_frame(
            &mut mirror,
            &mut s,
            2,
            json!([["set","first",{"title":"Changed text"}]]),
        );
        let same = rewind.update(Some(&s)).unwrap();
        assert_eq!(same.offset().y, -px(225.));
        assert!(rewind.marker(&s, s.get("first").unwrap()).is_none());
        super::super::fixture_frame(
            &mut mirror,
            &mut s,
            3,
            json!([
                ["set","first",{"mark":"drop"}], ["set","second",{"mark":"pick"}]
            ]),
        );
        rewind.update(Some(&s));
        assert!(rewind.marker(&s, s.get("first").unwrap()).is_none());
        assert!(rewind.marker(&s, s.get("second").unwrap()).is_some());

        let viewport = Bounds::new(point(px(0.), px(300.)), size(px(500.), px(120.)));
        let mark = |y, h| Bounds::new(point(px(0.), px(y)), size(px(240.), px(h)));
        assert_eq!(reveal_offset(viewport, mark(563., 35.)), -px(178.));
        assert_eq!(reveal_offset(viewport, mark(302., 35.)), px(0.));
        assert_eq!(reveal_offset(viewport, mark(219., 240.)), px(81.));
    }

    #[test]
    fn hud_prefers_the_active_task_in_later_phases_over_the_first_pending_one() {
        let phases = json!([
            {"title":"Prepare","items":[{"text":"Pending work"},{"status":"dropped","text":"Obsolete"}]},
            {"title":"Verify","items":[
                {"status":"done","text":"Updated task list"},
                {"status":"active","text":[{"t":"Verify playlist order"}],"note":"After reconnecting"},
                {"status":"blocked","text":"Dependent task"}
            ]}
        ]);
        let phases = phases.as_array().unwrap();
        assert_eq!(todo_counts(phases), (2, 5));
        assert_eq!(
            todo_current(phases).as_deref(),
            Some("Verify playlist order")
        );
        assert_eq!(todo_current(&phases[..1]).as_deref(), Some("Pending work"));
    }
}
