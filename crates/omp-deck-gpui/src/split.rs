pub(super) mod drag;

use crate::{
    Deck, NativeTab,
    chrome::{ink as rgb, *},
    live::Conversation,
};
use deck_core::config::SplitLayout;
use gpui::{prelude::*, *};
use std::collections::HashMap;

use self::drag::TabPreview;

const GUTTER: Pixels = px(8.);
const HEADER: Pixels = px(32.);

#[derive(Default)]
pub(super) struct Panes {
    pub others: HashMap<u64, Conversation>,
    divider_drag: Option<DividerDrag>,
    tab_drag: Option<WeakEntity<TabPreview>>,
}

#[derive(Clone, Copy)]
struct PaneSlot {
    layout: SplitLayout,
    index: usize,
    uid: Option<u64>,
}

impl PaneSlot {
    // Slot numbers describe a layout, not a tab. Recheck the displayed target
    // before acting if a session opened or a pane changed since the last paint.
    fn current(self, deck: &Deck) -> bool {
        deck.desktop.panes().is_some_and(|split| {
            split.layout() == self.layout && split.slots().get(self.index) == Some(&self.uid)
        })
    }
}

#[derive(Clone, Copy)]
struct DividerDrag {
    layout: SplitLayout,
    index: usize,
    horizontal: bool,
    start: Point<Pixels>,
    ratio: f32,
}

fn pane_status(tab: &NativeTab) -> (&'static str, u32) {
    if tab.exited {
        ("Exited", MUTED)
    } else if tab.attention {
        ("Needs you", GOLD)
    } else if tab.busy {
        ("Working", BLUE)
    } else {
        ("Ready", TEAL)
    }
}

/// Use measured pane bounds, not window dimensions, for omp's responsive layouts.
fn chat_geometry(uid: u64, active: bool, page: bool, cx: &Context<Deck>) -> impl IntoElement {
    let owner = cx.weak_entity();
    canvas(
        |_, _, _| (),
        move |bounds, (), w, cx| {
            let _ = owner.update(cx, |d, _| {
                let focused =
                    active && !d.was_modal && w.is_window_active() && w.visibility().is_visible();
                let size = w.rem_size();
                let scale = w.scale_factor();
                let term = if d.desktop.active() == Some(uid) {
                    d.desktop.terminal_mut(uid)
                } else {
                    d.desktop.pane_terminal(uid)
                };
                let Some(term) = term.filter(|t| t.tsp().live()) else {
                    return;
                };
                term.set_focused(focused);
                let width = if page {
                    bounds.size.width
                } else {
                    bounds.size.width.min(crate::workspace::CHAT_WIDTH)
                };
                let ts = w.text_system();
                let font = ts.resolve_font(&font("JetBrains Mono"));
                let advance = ts
                    .advance(font, size, 'M')
                    .map_or(f32::from(size) * 0.60, |a| f32::from(a.width));
                let cell_w = (advance * scale).round().max(1.);
                let cell_h = (f32::from(size) * 1.35 * scale).ceil().max(1.);
                term.native_resize(
                    (f32::from(width) * scale / cell_w) as usize,
                    (f32::from(bounds.size.height) * scale / cell_h) as usize,
                    cell_w as u16,
                    cell_h as u16,
                );
            });
        },
    )
    .absolute()
    .inset_0()
}
fn pane_mode(tab: &NativeTab) -> &'static str {
    if tab.terminal { "\u{e181}" } else { "\u{e40d}" }
}

impl Deck {
    /// Keep the same reader when a tab moves between a split, a single pane
    /// and the background. The terminal mirror remains the only writer.
    pub(super) fn sweep_readers(&mut self, hidden: bool) {
        if !hidden && self.panes.others.is_empty() {
            return;
        }
        let now = std::time::Instant::now();
        let ttl = self.desktop.chat_cache_lifetime();
        let split = self.desktop.split();
        let next = self
            .panes
            .others
            .iter_mut()
            .filter(|(uid, _)| hidden || !split.is_some_and(|s| s.slot_of(**uid).is_some()))
            .map(|(_, live)| live)
            .chain(hidden.then_some(&mut self.live))
            .filter_map(|live| live.trim_if_idle(now, ttl))
            .min();
        if let Some(delay) = next {
            self.desktop.wake_after(delay);
        }
    }

    pub(super) fn pane_area(
        &mut self,
        window: &mut Window,
        width: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let Some(split) = self.desktop.split() else {
            self.panes.divider_drag = None;
            let shell = self.shell_panel(width, window, cx);
            let mut area = column()
                .flex_1()
                .when(self.desktop.preferences().separated_panels, |p| p.gap_2());
            if shell.is_none() || !self.shell.expanded {
                let single = self.conversation(window, width, cx);
                let surface = column().relative().flex_1().child(single).when_some(
                    self.active
                        .filter(|&i| !self.tabs[i].terminal && !self.raw_fallback),
                    |p, i| {
                        p.child(chat_geometry(
                            self.tabs[i].uid,
                            true,
                            self.live.page.is_some(),
                            cx,
                        ))
                    },
                );
                area = area.child(match self.desktop.panes() {
                    Some(split) => {
                        let slot = PaneSlot {
                            layout: split.layout(),
                            index: split.focused(),
                            uid: split.focused_uid(),
                        };
                        let header = self.pane_header(slot, self.active, true, width, cx);
                        column().flex_1().child(header).child(surface)
                    }
                    None => self.single_drop_zones(surface, width, cx),
                });
            }
            return area.children(shell).when(self.active.is_some(), |p| {
                p.child(self.status_strip(width, cx))
            });
        };
        let layout = split.layout();
        let focused = split.focused();
        let mut slots = [None; 4];
        let slots = &mut slots[..split.slots().len()];
        slots.copy_from_slice(split.slots());
        let ratios = split.ratios();
        let (xs, ys): (&[_], &[_]) = match layout {
            SplitLayout::Columns2 => (&[0., ratios[0], 1.], &[0., 1.]),
            SplitLayout::Columns3 => (&[0., ratios[0], ratios[1], 1.], &[0., 1.]),
            SplitLayout::Grid4 => (&[0., ratios[0], 1.], &[0., ratios[1], 1.]),
            SplitLayout::Rows2 => (&[0., 1.], &[0., ratios[0], 1.]),
            SplitLayout::Single => (&[0., 1.], &[0., 1.]),
        };
        if !window.is_window_active()
            || self.was_modal
            || self.panes.divider_drag.is_some_and(|d| d.layout != layout)
        {
            self.panes.divider_drag = None;
        }
        let separated = self.desktop.preferences().separated_panels;
        let shell = self.shell_panel(width, window, cx);
        if shell.is_some() && self.shell.expanded {
            return column()
                .flex_1()
                .when(separated, |p| p.gap_2())
                .children(shell)
                .child(self.status_strip(width, cx));
        }

        let dragged_tab = self.pane_drag(cx);
        let mut body = column().relative().flex_1().overflow_hidden();
        for (y, yr) in ys.windows(2).enumerate() {
            for (x, xr) in xs.windows(2).enumerate() {
                let index = y * (xs.len() - 1) + x;
                let slot = PaneSlot {
                    layout,
                    index,
                    uid: slots[index],
                };
                let occupied = slot
                    .uid
                    .and_then(|id| self.tabs.iter().position(|t| t.uid == id));
                // A slot with a uid not found in tabs is a pending launch, not
                // an empty slot that can be filled by a click or drop.
                let opening = occupied.is_none() && slot.uid.is_some();
                let focus = index == focused;
                let inner_width = (width * (xr[1] - xr[0]) - GUTTER - px(2.)).max(px(0.));
                let header = self.pane_header(slot, occupied, focus, inner_width, cx);
                let content = match occupied {
                    Some(i) if focus && self.active == Some(i) => self
                        .conversation(window, inner_width, cx)
                        .into_any_element(),
                    Some(i) => self.inactive_pane(slot, i, window, cx).into_any_element(),
                    None if opening => column()
                        .flex_1()
                        .justify_center()
                        .items_center()
                        .gap_2()
                        .child(busy_ring())
                        .child(label("Starting session…"))
                        .into_any_element(),
                    None => self
                        .empty_pane(slot, slots, focus, inner_width, cx)
                        .into_any_element(),
                };
                body = body.child(
                    column()
                        .absolute()
                        .top(relative(yr[0]))
                        .left(relative(xr[0]))
                        .w(relative(xr[1] - xr[0]))
                        .h(relative(yr[1] - yr[0]))
                        .p(GUTTER * 0.5)
                        .child(
                            panel()
                                .relative()
                                .flex_1()
                                .border_color(rgb(if focus { BLUE } else { LINE }))
                                .bg(rgb(0x0b1523))
                                .shadow_sm()
                                .child(header)
                                .child(
                                    column()
                                        .id(match slot.uid {
                                            Some(uid) => ("pane-content", uid),
                                            None => ("empty-pane-content", index as u64),
                                        })
                                        .flex_1()
                                        .overflow_hidden()
                                        .child(content)
                                        .when_some(
                                            occupied.filter(|&i| !self.tabs[i].terminal),
                                            |p, i| {
                                                let uid = self.tabs[i].uid;
                                                let page = if self.active == Some(i) {
                                                    self.live.page.is_some()
                                                } else {
                                                    self.panes
                                                        .others
                                                        .get(&uid)
                                                        .is_some_and(|v| v.page.is_some())
                                                };
                                                p.child(chat_geometry(uid, focus, page, cx))
                                            },
                                        ),
                                )
                                .when_some(dragged_tab.filter(|_| !opening), |p, tab| {
                                    p.child(self.pane_drop_zone(
                                        slot,
                                        tab,
                                        inner_width < px(135.),
                                        cx,
                                    ))
                                }),
                        ),
                );
            }
        }
        for (i, (horizontal, &cut)) in xs[1..xs.len() - 1]
            .iter()
            .map(|v| (false, v))
            .chain(ys[1..ys.len() - 1].iter().map(|v| (true, v)))
            .enumerate()
        {
            body = body.child(self.divider_grip(layout, i, horizontal, cut, cx));
        }
        if let Some(drag) = self.panes.divider_drag {
            body = body.child(self.capture_divider(drag.horizontal, cx));
        }
        column()
            .flex_1()
            .when(separated, |p| p.gap_2())
            .child(body)
            .children(shell)
            .child(self.status_strip(width, cx))
    }

    fn pane_header(
        &self,
        slot: PaneSlot,
        index: Option<usize>,
        focus: bool,
        width: Pixels,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let tab = index.map(|i| &self.tabs[i]);
        let opening = tab.is_none() && slot.uid.is_some();
        let title = tab.map_or(
            if opening {
                "Opening session…"
            } else {
                "Empty pane"
            },
            |t| t.label.as_str(),
        );
        let (status, tone) = tab.map_or(("Opening", BLUE), pane_status);
        let enabled = !focus && !opening;
        let zoomed = self
            .desktop
            .panes()
            .filter(|split| split.zoomed())
            .map(|split| split.slots().len());
        row()
            .id(("pane-header", slot.index))
            .h(HEADER)
            .flex_none()
            .min_w_0()
            .overflow_hidden()
            .px_1()
            .gap_1()
            .bg(rgb(if focus { SELECT } else { PANEL }))
            .border_b_1()
            .border_color(if focus {
                rgb(BLUE).alpha(0.52)
            } else {
                rgb(LINE)
            })
            .when(enabled, |h| {
                h.cursor_pointer()
                    .hover(|s| s.bg(rgb(0x213a55)))
                    .on_navigate(cx.listener(move |d, _, _, cx| d.focus_split_slot(slot, cx)))
            })
            .when(tab.is_some(), |h| {
                h.on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |d, e: &MouseDownEvent, _, cx| {
                        if e.click_count == 2 {
                            d.zoom_slot(slot, cx);
                        }
                    }),
                )
            })
            .when(width >= px(134.), |h| {
                h.child(
                    div()
                        .flex_none()
                        .rounded_md()
                        .px_1()
                        .bg(rgb(if focus { BLUE } else { LINE }).alpha(0.20))
                        .text_color(rgb(if focus { BLUE } else { MUTED }))
                        .text_size(px(10.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child((slot.index + 1).to_string()),
                )
            })
            .when(width >= px(79.) && (tab.is_some() || opening), |h| {
                h.child(
                    row()
                        .id("pane-status")
                        .flex_none()
                        .gap_1()
                        .tooltip(crate::inventory::tip(status))
                        .child(div().size(px(6.)).rounded_full().bg(rgb(tone)))
                        .when(width >= px(134.), |b| {
                            b.child(
                                icon(tab.map_or("\u{e098}", pane_mode))
                                    .text_size(px(13.))
                                    .text_color(rgb(MUTED)),
                            )
                        }),
                )
            })
            .child(session_heading(title).flex_1().min_w_0().text_size(px(12.)))
            .when(width >= px(235.) && (tab.is_some() || opening), |h| {
                h.child(crate::chrome::info_badge(status).flex_none())
            })
            .when_some(zoomed.filter(|_| width >= px(300.)), |h, panes| {
                let at = format!("Pane {} of {panes}", slot.index + 1);
                h.child(crate::chrome::info_badge(at).flex_none())
            })
            .when(tab.is_some() && width >= px(110.), |h| {
                let (tip, glyph) = if zoomed.is_some() {
                    ("Show all panes again · Ctrl+Shift+M", "\u{e11b}")
                } else {
                    ("Zoom this pane · Ctrl+Shift+M", "\u{e113}")
                };
                h.child(
                    button(("pane-zoom", slot.index))
                        .flex_none()
                        .size(px(24.))
                        .p_0()
                        .justify_center()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .tooltip(crate::inventory::tip(tip))
                        .child(icon(glyph).text_size(px(13.)))
                        .on_click(cx.listener(move |d, _, _, cx| {
                            cx.stop_propagation();
                            d.zoom_slot(slot, cx);
                        })),
                )
            })
            .child(
                button(("pane-close", slot.index))
                    .flex_none()
                    .size(px(24.))
                    .p_0()
                    .justify_center()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .tooltip(crate::inventory::tip("Close pane · leave tab open"))
                    .child(icon("\u{e1b2}").text_size(px(13.)))
                    .on_click(cx.listener(move |d, _, _, cx| {
                        cx.stop_propagation();
                        if slot.current(d) {
                            d.desktop.pane(slot.index, true);
                            cx.notify();
                        }
                    })),
            )
    }

    fn focus_split_slot(&mut self, slot: PaneSlot, cx: &mut Context<Self>) {
        if slot.current(self) {
            self.desktop.pane(slot.index, false);
            self.request_focus = true;
            cx.notify();
        }
    }

    /// Fills the area with this pane, or shows the layout again.
    fn zoom_slot(&mut self, slot: PaneSlot, cx: &mut Context<Self>) {
        if slot.current(self) {
            self.desktop.pane(slot.index, false);
            self.desktop.run_command_id("pane.zoom");
            self.request_focus = true;
            cx.notify();
        }
    }

    fn place_in_slot(&mut self, slot: PaneSlot, uid: u64, cx: &mut Context<Self>) {
        if slot.current(self) && self.desktop.can_split_tab(uid) {
            self.desktop.place_tab(uid, slot.index);
            self.request_focus = true;
            cx.notify();
        }
    }

    fn inactive_pane(
        &mut self,
        slot: PaneSlot,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let tab = &self.tabs[index];
        let uid = tab.uid;
        let waiting = if tab.exited {
            "Process exited"
        } else {
            "Connecting to session…"
        };
        let placeholder = || {
            column()
                .flex_1()
                .justify_center()
                .items_center()
                .child(label(waiting))
        };
        let view =
            if tab.terminal || (!tab.exited && self.desktop.tsp(uid).is_some_and(|h| !h.live())) {
                let size = self.desktop.terminal_size();
                let pane = column().flex_1();
                if let Some(term) = self.desktop.pane_terminal(uid) {
                    pane.child(self.terminal.view(term, uid, size, false, window, cx))
                } else {
                    pane.child(placeholder())
                }
            } else {
                let mut lane = column().flex_1();
                if let Some(handle) = self.desktop.tsp(uid) {
                    // An empty slot may have keyboard focus without changing the active
                    // tab. Its visible neighbour still belongs to the active reader.
                    let live = if self.active == Some(index) {
                        &mut self.live
                    } else {
                        let reader = self.panes.others.entry(uid).or_default();
                        reader.sync(
                            &handle,
                            self.desktop.preferences().fold_work,
                            &self.tabs[index].cwd,
                        );
                        reader
                    };
                    if live
                        .hosted_page()
                        .is_none_or(|page| desktop::catch_page(page).is_some())
                    {
                        lane = lane.child(if live.ready() {
                            live.view(Some(uid), cx)
                        } else {
                            placeholder()
                        });
                    }
                    let live = if self.active == Some(index) {
                        Some(&self.live)
                    } else {
                        self.panes.others.get(&uid)
                    };
                    if let Some(live) = live {
                        lane = lane.child(self.pane_controls(live, uid, cx));
                    }
                } else {
                    lane = lane.child(placeholder());
                }
                if let Some(editor) = self.drafts.get(&uid)
                    && let Some(preview) = editor
                        .read(cx)
                        .value()
                        .lines()
                        .find(|line| !line.trim().is_empty())
                {
                    lane = lane.child(
                        row()
                            .mx_2()
                            .mt_1()
                            .p_1()
                            .flex_none()
                            .min_w_0()
                            .overflow_hidden()
                            .rounded_lg()
                            .border_1()
                            .border_color(rgb(LINE))
                            .bg(rgb(SELECT))
                            .child(icon("\u{e1f9}").flex_none().text_color(rgb(BLUE)))
                            .child(label("Draft").flex_none().text_color(rgb(BLUE)))
                            .child(
                                label(preview.chars().take(160).collect::<String>())
                                    .min_w_0()
                                    .truncate(),
                            ),
                    );
                }
                crate::workspace::chat_frame().child(lane)
            };
        column().flex_1().relative().child(
            column()
                .flex_1()
                .id(("activate-pane", uid))
                .capture_any_mouse_down(cx.listener(move |d, e: &MouseDownEvent, w, cx| {
                    if matches!(
                        e.button,
                        MouseButton::Left | MouseButton::Right | MouseButton::Middle
                    ) && slot.current(d)
                    {
                        if let Some(previous) = d.desktop.active()
                            && previous != uid
                        {
                            d.terminal.blur(previous, &mut d.desktop, w);
                        }
                        d.focus_split_slot(slot, cx);
                        d.sync_workspace(cx);
                    }
                }))
                .child(view)
                .drag_over::<ExternalPaths>(|s, _, _, _| {
                    s.border_color(rgb(TEAL)).bg(rgb(TEAL).alpha(0.09))
                })
                .border_1()
                .border_color(transparent_black())
                .on_drop(cx.listener(move |d, paths: &ExternalPaths, w, cx| {
                    if slot.current(d) {
                        d.drop_paths(uid, paths, w, cx);
                    }
                })),
        )
    }

    fn empty_pane(
        &self,
        slot: PaneSlot,
        slots: &[Option<u64>],
        focus: bool,
        width: Pixels,
        cx: &Context<Self>,
    ) -> crate::scrollbar::Area {
        let mut choices = column().gap_1();
        let mut has_choices = false;
        for tab in self
            .tabs
            .iter()
            .filter(|t| self.desktop.can_split_tab(t.uid))
        {
            has_choices = true;
            let uid = tab.uid;
            let from = slots.iter().position(|s| *s == Some(uid));
            choices = choices.child(
                button(("place-tab", uid))
                    .tab_index(0)
                    .focus_visible(|b| b.border_color(rgb(BLUE)))
                    .w_full()
                    .min_w_0()
                    .gap_1()
                    .bg(rgb(PANEL))
                    .border_color(rgb(LINE))
                    .overflow_hidden()
                    .child(
                        icon(pane_mode(tab))
                            .flex_none()
                            .text_size(px(13.))
                            .text_color(rgb(BLUE)),
                    )
                    .child(
                        session_heading(&tab.label)
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.)),
                    )
                    .when_some(from.filter(|_| width >= px(190.)), |r, from| {
                        r.child(label(format!("Pane {}", from + 1)).flex_none())
                    })
                    .on_click(cx.listener(move |d, _, _, cx| {
                        cx.stop_propagation();
                        d.place_in_slot(slot, uid, cx);
                    })),
            );
        }
        column()
            .id(("pane-picker", slot.index))
            .tab_group()
            .flex_1()
            .map(crate::scrollbar::vertical)
            .items_center()
            .p_2()
            .when(!focus, |p| {
                p.on_click(cx.listener(move |d, _, _, cx| d.focus_split_slot(slot, cx)))
            })
            .child(
                column()
                    .w_full()
                    .max_w(px(360.))
                    .gap_2()
                    .child(
                        column()
                            .gap_1()
                            .pb_2()
                            .border_b_1()
                            .border_color(rgb(LINE))
                            .child(heading("Choose a tab").text_size(px(13.)))
                            .child(
                                label(if has_choices {
                                    "Pick an open tab or drag one here."
                                } else {
                                    "Open a session from Projects to fill this pane."
                                })
                                .whitespace_normal(),
                            ),
                    )
                    .child(choices),
            )
    }

    fn divider_grip(
        &self,
        layout: SplitLayout,
        index: usize,
        horizontal: bool,
        cut: f32,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let resizing = self.panes.divider_drag.is_some_and(|d| d.index == index);
        let line = div()
            .rounded_full()
            .bg(rgb(if resizing { BLUE } else { LINE }));
        let grip = row()
            .id(("divider", index))
            .absolute()
            .justify_center()
            .rounded_full()
            .when(resizing, |s| s.bg(rgb(BLUE).alpha(0.46)))
            .hover(|s| s.bg(rgb(BLUE).alpha(0.36)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |d, e: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    if let Some(split) = d.desktop.split()
                        && split.layout() == layout
                        && let Some(&ratio) = split.ratios().get(index)
                    {
                        d.panes.divider_drag = Some(DividerDrag {
                            layout,
                            index,
                            horizontal,
                            start: e.position,
                            ratio,
                        });
                        cx.notify();
                    }
                }),
            );
        if horizontal {
            grip.top(relative(cut))
                .mt(-GUTTER * 0.5)
                .h(GUTTER)
                .w_full()
                .cursor(CursorStyle::ResizeUpDown)
                .child(line.h(px(1.)).w(px(26.)))
        } else {
            grip.left(relative(cut))
                .ml(-GUTTER * 0.5)
                .w(GUTTER)
                .h_full()
                .cursor(CursorStyle::ResizeLeftRight)
                .child(line.w(px(1.)).h(px(26.)))
        }
    }

    fn capture_divider(&self, horizontal: bool, cx: &Context<Self>) -> impl IntoElement {
        let owner = cx.weak_entity();
        canvas(
            |_, _, _| (),
            move |bounds, (), window, _| {
                window.set_window_cursor_style(if horizontal {
                    CursorStyle::ResizeUpDown
                } else {
                    CursorStyle::ResizeLeftRight
                });
                let moved = owner.clone();
                window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture {
                        let _ = moved.update(cx, |d, cx| {
                            if e.pressed_button == Some(MouseButton::Left) {
                                if d.panes.divider_drag.is_some() {
                                    cx.stop_propagation();
                                    d.resize_divider(e.position, bounds.size);
                                }
                            } else {
                                d.panes.divider_drag = None;
                            }
                            cx.notify();
                        });
                    }
                });
                window.on_mouse_event(move |e: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture && e.button == MouseButton::Left {
                        let _ = owner.update(cx, |d, cx| {
                            d.resize_divider(e.position, bounds.size);
                            d.panes.divider_drag = None;
                            cx.notify();
                        });
                    }
                });
            },
        )
        .absolute()
        .inset_0()
    }

    fn resize_divider(&mut self, point: Point<Pixels>, area: Size<Pixels>) {
        let Some(drag) = self.panes.divider_drag else {
            return;
        };
        let Some(split) = self.desktop.split().filter(|s| s.layout() == drag.layout) else {
            self.panes.divider_drag = None;
            return;
        };
        let delta = point - drag.start;
        let (offset, extent) = if drag.horizontal {
            (delta.y, area.height)
        } else {
            (delta.x, area.width)
        };
        if extent > px(0.) {
            let ratio = drag.ratio + offset / extent;
            if split.ratios()[drag.index] != ratio {
                self.desktop.divider(drag.index, ratio);
            }
        }
    }
}
