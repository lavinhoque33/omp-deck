//! The Timeline tab: what the main session, its subagents and their background jobs did when, one
//! lane under the other. `desktop::fleet::TimelineState` owns the lanes and the stretch of time on
//! screen; this draws them and turns pointer and keys into moves.

use super::*;
use crate::inventory::tip;
use deck_core::agents::{Span, SpanKind, SpanState};
use desktop::fleet::{Block, Call, Lane, MAIN, Pick, Place, Step, TimelineState, View};
use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

const STRIDE: f32 = 2.5;
const NAMES: Rems = rems(13.);
/// Room above and below the blocks of a lane.
const GAP: f32 = 6.;

#[derive(Default)]
pub(super) struct Tape {
    /// The session on screen; another one starts at its top with nothing under the pointer.
    session: Option<PathBuf>,
    scroll: UniformListScrollHandle,
    pub(super) focus: Option<FocusHandle>,
    /// Where the lanes are, without their names.
    area: Rc<Cell<Bounds<Pixels>>>,
    /// The stretch of time drawn there.
    view: Option<View>,
    shown: Rc<Vec<usize>>,
    hover: Option<Pick>,
    /// The pointer went down on a lane here.
    drag: Option<Pixels>,
    moved: bool,
}

/// A tool call to show once the conversation of its session is on screen.
pub(super) struct Sought {
    session: PathBuf,
    call: Call,
    until: Instant,
}

fn color(kind: SpanKind, state: SpanState) -> (u32, f32) {
    match (state, kind) {
        (SpanState::Failed, _) => (DANGER, 0.42),
        (SpanState::Stopped, _) => (GOLD, 0.26),
        (_, SpanKind::Model) => (MUTED, 0.20),
        (_, SpanKind::Tool) => (TEAL, 0.30),
        (_, SpanKind::Wait) => (BLUE, 0.26),
        (_, SpanKind::Job) => (TEAL, 0.16),
    }
}

/// The start or the end of the span is not in the transcript.
fn estimated(s: &Span) -> bool {
    !s.start_known || (s.end.is_some() && !s.end_known)
}

fn title(s: &Span) -> &str {
    if s.label.is_empty() {
        &s.title
    } else {
        &s.label
    }
}

fn paint_lane(
    lane: &Lane,
    view: &View,
    marked: [Option<usize>; 2],
    area: Bounds<Pixels>,
    w: &mut Window,
    cx: &mut App,
) {
    let width = f32::from(area.size.width);
    if width < 8. {
        return;
    }
    let height = area.size.height - px(GAP * 2.);
    let place = |x: f32, wide: f32| {
        Bounds::new(
            point(area.left() + px(x), area.top() + px(GAP)),
            size(px(wide), height),
        )
    };
    let face = w.text_style().font();
    let text = px(11.5);
    let line = px(16.);
    for Block {
        x,
        w: wide,
        span,
        kind,
        state,
        guess,
    } in fleet::blocks(lane, view, width)
    {
        let (hue, strength) = color(kind, state);
        let hue = rgb(hue);
        let at = place(x, wide);
        w.paint_quad(quad(
            at,
            px(if wide > 6. { 3. } else { 1. }),
            hue.alpha(strength),
            px(if wide > 4. { 1. } else { 0. }),
            hue.alpha(0.75),
            if guess {
                BorderStyle::Dashed
            } else {
                BorderStyle::Solid
            },
        ));
        if state == SpanState::Running {
            let edge = Bounds::new(
                point(at.right() - px(2.), at.top()),
                size(px(2.), at.size.height),
            );
            w.paint_quad(fill(edge, hue));
        }
        if wide < 34. {
            continue;
        }
        let s = &lane.spans[span];
        let room = (wide / 5.5) as usize;
        let mut words: String = title(s)
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .take(room)
            .collect();
        if title(s).chars().nth(room).is_some() {
            words.pop();
            words.push('…');
        }
        let run = TextRun {
            len: words.len(),
            font: face.clone(),
            color: rgb(INK).into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let shaped = w.text_system().shape_line(words.into(), text, &[run], None);
        let clip = Bounds::new(at.origin, size(at.size.width - px(4.), at.size.height));
        w.with_content_mask(Some(ContentMask { bounds: clip }), |w| {
            let from = point(at.left() + px(6.), at.top() + (at.size.height - line) / 2.);
            let _ = shaped.paint(from, line, TextAlign::Left, None, w, cx);
        });
    }
    for (span, hue) in marked.into_iter().zip([rgb(GOLD), rgb(INK).alpha(0.6)]) {
        let Some(s) = span.and_then(|i| lane.spans.get(i)) else {
            continue;
        };
        let left = view.x(s.start, width).clamp(0., width);
        let right = view.x(s.end.unwrap_or(view.now), width).clamp(left, width);
        w.paint_quad(quad(
            place(left - 1., (right - left).max(2.) + 2.),
            px(3.),
            transparent_black(),
            px(1.5),
            hue,
            BorderStyle::Solid,
        ));
    }
}

/// The names of the times, over the lanes they belong to.
fn axis(view: View) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |area, (), w, cx| {
            let face = w.text_style().font();
            for (x, name) in view.ticks(area.size.width.into()) {
                let run = TextRun {
                    len: name.len(),
                    font: face.clone(),
                    color: rgb(MUTED).into(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let shaped = w
                    .text_system()
                    .shape_line(name.into(), px(11.), &[run], None);
                let left = (area.left() + px(x) - shaped.width() / 2.)
                    .clamp(area.left(), area.right() - shaped.width());
                let at = point(left, area.top() + px(2.));
                let _ = shaped.paint(at, px(14.), TextAlign::Left, None, w, cx);
            }
        },
    )
    .h(px(18.))
    .flex_1()
}

/// Lines under the lanes, one per name on the axis.
fn grid(view: View) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |area, (), w, _| {
            for (x, _) in view.ticks(area.size.width.into()) {
                let at = point(area.left() + px(x), area.top());
                w.paint_quad(fill(
                    Bounds::new(at, size(px(1.), area.size.height)),
                    rgb(LINE).alpha(0.55),
                ));
            }
        },
    )
    .absolute()
    .inset_0()
}

fn swatch(kind: SpanKind, state: SpanState, name: &str) -> Div {
    let (hue, strength) = color(kind, state);
    row()
        .gap_1()
        .flex_shrink_0()
        .child(
            div()
                .size(px(10.))
                .rounded_xs()
                .border_1()
                .border_color(rgb(hue).alpha(0.75))
                .bg(rgb(hue).alpha(strength)),
        )
        .child(label(name.to_owned()))
}

fn range(len: Option<Duration>) -> &'static str {
    match len.map(|l| l.as_secs()) {
        Some(300) => "5 min",
        Some(1800) => "30 min",
        Some(7200) => "2 hours",
        _ => "All",
    }
}

impl Deck {
    /// The controls between the search and the lanes, and the lanes themselves.
    pub(super) fn timeline_view(
        &mut self,
        mut card: Div,
        query: String,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        self.desktop.dashboard_mut().timeline.query = query;
        let sessions = self.desktop.timeline_sessions();
        let now = SystemTime::now();
        let t = &mut self.desktop.dashboard_mut().timeline;
        if self.fleet.tape.session != t.session {
            self.fleet.tape = Tape {
                session: t.session.clone(),
                focus: self.fleet.tape.focus.take(),
                area: Rc::clone(&self.fleet.tape.area),
                ..Tape::default()
            };
        }
        let view = t.view(now);
        let shown = t.shown(&view);
        if t.running() {
            // As often as the picture moves by a pixel; the clock of a chosen step ticks faster.
            let width = f32::from(self.fleet.tape.area.get().size.width).max(200.);
            let ticks = t
                .picked
                .as_ref()
                .and_then(|pick| t.find(pick))
                .is_some_and(|(_, s)| s.end.is_none());
            let pixel = view.at(1., width).duration_since(view.from);
            let slow = Duration::from_secs(if ticks { 1 } else { 15 });
            let pixel = pixel.unwrap_or_default();
            self.desktop
                .wake_after(pixel.clamp(Duration::from_millis(500), slow));
        }
        self.fleet.tape.view = Some(view);
        self.fleet.tape.shown = Rc::new(shown);
        let focus = self
            .fleet
            .tape
            .focus
            .get_or_insert_with(|| cx.focus_handle())
            .clone();
        let Some(dash) = self.desktop.dashboard() else {
            return div();
        };
        let t = &dash.timeline;

        let mut chips = row()
            .id("timeline-sessions")
            .map(crate::scrollbar::horizontal)
            .gap_2();
        for (i, (path, name)) in sessions.into_iter().enumerate() {
            let on = t.session.as_ref() == Some(&path);
            chips = chips.child(seg(("timeline-session", i), name, on).on_click(cx.listener(
                move |d, _, _, cx| {
                    d.desktop.dashboard_mut().timeline.show(path.clone());
                    cx.notify();
                },
            )));
        }
        card = card.child(chips);

        let minutes = |m: u64| Some(Duration::from_secs(m * 60));
        let mut tools = row().flex_wrap().gap_2();
        for len in [minutes(5), minutes(30), minutes(120), None] {
            tools = tools.child(
                seg(range(len), range(len), t.len() == len).on_click(cx.listener(
                    move |d, _, _, cx| {
                        d.desktop.dashboard_mut().timeline.set_len(len);
                        cx.notify();
                    },
                )),
            );
        }
        tools = tools
            .child(
                seg("timeline-follow", "Follow live", t.follows())
                    .tooltip(tip("Keep the newest step at the right edge"))
                    .on_click(cx.listener(|d, _, _, cx| {
                        d.desktop.dashboard_mut().timeline.follow();
                        cx.notify();
                    })),
            )
            .when(t.failed() > 0, |r| {
                let text = format!("{} failed", t.failed());
                r.child(
                    act("timeline-failed", g::X_CIRCLE, &text, true)
                        .tooltip(tip("Go to the failure before this one (F)"))
                        .on_click(cx.listener(|d, _, w, cx| {
                            if let Some(focus) = &d.fleet.tape.focus {
                                w.focus(focus, cx);
                            }
                            d.next_failure(cx);
                        })),
                )
            })
            .child(div().flex_1())
            .child(
                row()
                    .gap_3()
                    .flex_wrap()
                    .child(swatch(SpanKind::Model, SpanState::Done, "Thinking"))
                    .child(swatch(SpanKind::Tool, SpanState::Done, "Tool"))
                    .child(swatch(SpanKind::Wait, SpanState::Done, "Waiting"))
                    .child(swatch(SpanKind::Job, SpanState::Done, "Background"))
                    .child(swatch(SpanKind::Tool, SpanState::Failed, "Failed"))
                    .child(swatch(SpanKind::Tool, SpanState::Stopped, "Stopped")),
            );
        card = card.child(tools);

        let blank = |title: &str, hint: &str| Some(blank(g::ACTIVITY, title, hint));
        let nothing = if t.session.is_none() {
            blank("No session yet", "Open a session to see what it did when.")
        } else if t.reading() {
            blank("Reading the transcripts…", "")
        } else if t.lanes().is_empty() && !t.query.trim().is_empty() {
            blank("No matching steps", "Change the search.")
        } else if t.lanes().is_empty() {
            blank(
                "Nothing recorded yet",
                "Turns, tool calls and background jobs appear here.",
            )
        } else {
            None
        };
        if let Some(nothing) = nothing {
            return column().flex_1().min_h_0().child(card.child(nothing));
        }

        let caption = if t.running() {
            "before now".to_owned()
        } else {
            let ago = fleet::format_ago(now, view.now);
            format!("before the last step, {ago}")
        };
        let head = row()
            .flex_shrink_0()
            .child(label(caption).w(NAMES).truncate())
            .child(axis(view));
        let stride = w.rem_size() * STRIDE;
        let count = self.fleet.tape.shown.len();
        let lanes: AnyElement = if count == 0 {
            column()
                .flex_1()
                .items_center()
                .justify_center()
                .child(label("Nothing happened in this stretch of time."))
                .into_any_element()
        } else {
            crate::scrollbar::uniform(
                "timeline-scroll",
                &self.fleet.tape.scroll,
                uniform_list(
                    "timeline-lanes",
                    count,
                    cx.processor(move |d, range: std::ops::Range<usize>, _, cx| {
                        range.map(|i| d.lane_row(i, stride, cx)).collect::<Vec<_>>()
                    }),
                )
                .track_scroll(&self.fleet.tape.scroll)
                .size_full(),
            )
            .flex_1()
            .min_h_0()
            .into_any_element()
        };
        let body = column()
            .id("timeline")
            .relative()
            .flex_1()
            .min_h_0()
            .rounded_md()
            .border_1()
            .border_color(rgb(LINE))
            .bg(rgb(SURFACE))
            .track_focus(&focus)
            .tab_index(0)
            .focus_visible(|s| s.border_color(rgb(BLUE)))
            .on_key_down(cx.listener(Self::timeline_key))
            .on_hover(cx.listener(|d, over: &bool, _, cx| {
                if !over && d.fleet.tape.hover.take().is_some() {
                    cx.notify();
                }
            }))
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .pl(NAMES)
                    .child(div().relative().size_full().child(grid(view))),
            )
            .child(lanes)
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .pl(NAMES)
                    .child(div().relative().size_full().child(self.gestures(cx))),
            );
        let earlier = t.earlier();
        column().flex_1().min_h_0().child(
            card.child(head)
                .child(body)
                .when(earlier, |c| {
                    c.child(label(
                        "Only the latest part of the longer transcripts is read.",
                    ))
                })
                .child(self.step_strip(now, cx)),
        )
    }

    /// Records where the lanes are, draws the line at the chosen step, and moves the picture with
    /// the wheel and by dragging. Clicks go to the lanes underneath.
    fn gestures(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let deck = cx.weak_entity();
        let area = Rc::clone(&self.fleet.tape.area);
        let view = self.fleet.tape.view;
        let chosen = self.desktop.dashboard().and_then(|d| {
            let (_, s) = d.timeline.find(d.timeline.picked.as_ref()?)?;
            Some(s.start)
        });
        canvas(
            move |bounds, w, _| {
                area.set(bounds);
                w.insert_hitbox(bounds, HitboxBehavior::Normal)
            },
            move |bounds, hitbox, w, _| {
                let width = f32::from(bounds.size.width);
                if let Some((view, at)) = view.zip(chosen) {
                    let x = view.x(at, width);
                    if (0. ..=width).contains(&x) {
                        let top = point(bounds.left() + px(x), bounds.top());
                        let line = Bounds::new(top, size(px(1.), bounds.size.height));
                        w.paint_quad(fill(line, rgb(GOLD).alpha(0.8)));
                    }
                }
                let held = hitbox.clone();
                let wheel = deck.clone();
                w.on_mouse_event(move |e: &ScrollEvent, phase, w, cx| {
                    if phase != DispatchPhase::Capture || !hitbox.should_handle_scroll(w) {
                        return;
                    }
                    let by = e.delta.pixel_delta(px(20.));
                    let (x, y) = (f32::from(by.x), f32::from(by.y));
                    let zoom = e.modifiers.secondary(cx);
                    // Shift turns a plain wheel sideways where the system does not.
                    let side = if x == 0. && e.modifiers.shift { y } else { x };
                    if !zoom && side.abs() <= y.abs() && !e.modifiers.shift {
                        return;
                    }
                    let _ = wheel.update(cx, |d, cx| {
                        let t = &mut d.desktop.dashboard_mut().timeline;
                        let now = SystemTime::now();
                        if zoom {
                            let at = f32::from(e.position.x - bounds.left()) / width.max(1.);
                            t.zoom((-y / 160.).exp(), at.clamp(0., 1.), now);
                        } else {
                            t.pan(-side / width.max(1.), now);
                        }
                        cx.notify();
                    });
                    cx.stop_propagation();
                });
                let grab = deck.clone();
                w.on_mouse_event(move |e: &MouseDownEvent, phase, w, cx| {
                    if phase != DispatchPhase::Capture
                        || e.button != MouseButton::Left
                        || !held.is_hovered(w)
                    {
                        return;
                    }
                    let _ = grab.update(cx, |d, cx| {
                        d.fleet.tape.drag = Some(e.position.x);
                        d.fleet.tape.moved = false;
                        if let Some(focus) = &d.fleet.tape.focus {
                            w.focus(focus, cx);
                        }
                    });
                });
                let moved = deck.clone();
                w.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    let _ = moved.update(cx, |d, cx| {
                        let Some(from) = d.fleet.tape.drag else {
                            return;
                        };
                        if e.pressed_button != Some(MouseButton::Left) {
                            d.fleet.tape.drag = None;
                            return;
                        }
                        let by = e.position.x - from;
                        if !d.fleet.tape.moved && by.abs() < px(4.) {
                            return;
                        }
                        d.fleet.tape.moved = true;
                        d.fleet.tape.drag = Some(e.position.x);
                        d.fleet.tape.hover = None;
                        let part = -f32::from(by) / width.max(1.);
                        d.desktop
                            .dashboard_mut()
                            .timeline
                            .pan(part, SystemTime::now());
                        cx.notify();
                    });
                });
            },
        )
        .absolute()
        .inset_0()
    }

    fn lane_row(&self, i: usize, stride: Pixels, cx: &Context<Self>) -> Div {
        let slot = row()
            .w_full()
            .h(stride)
            .gap_0()
            .border_b_1()
            .border_color(rgb(LINE).alpha(0.5));
        let tape = &self.fleet.tape;
        let (Some(dash), Some(view)) = (self.desktop.dashboard(), tape.view) else {
            return slot;
        };
        let lanes = dash.timeline.lanes();
        let lane_at = |i: usize| tape.shown.get(i).and_then(|&n| Some((n, lanes.get(n)?)));
        let Some((n, lane)) = lane_at(i) else {
            return slot;
        };
        let more = i
            .checked_sub(1)
            .and_then(lane_at)
            .is_some_and(|(_, above)| above.joins(lane));
        let index = |pick: Option<&Pick>| {
            let pick = pick?;
            lane.spans.iter().position(|s| pick.is(lane, s))
        };
        let marked = [
            index(dash.timeline.picked.as_ref()),
            index(tape.hover.as_ref()),
        ];
        let drawn = Arc::clone(lane);
        slot.child(self.lane_name(dash, lane, more).w(NAMES).flex_shrink_0())
            .child(
                div()
                    .id(("lane", n))
                    .relative()
                    .flex_1()
                    .h_full()
                    .overflow_hidden()
                    .child(
                        canvas(
                            |_, _, _| (),
                            move |area, (), w, cx| paint_lane(&drawn, &view, marked, area, w, cx),
                        )
                        .absolute()
                        .inset_0(),
                    )
                    .when(tape.hover.is_some(), |s| s.cursor_pointer())
                    .on_mouse_move(cx.listener(move |d, e: &MouseMoveEvent, _, cx| {
                        let over = d.step_at(n, e.position.x);
                        if d.fleet.tape.drag.is_none() && d.fleet.tape.hover != over {
                            d.fleet.tape.hover = over;
                            cx.notify();
                        }
                    }))
                    .on_click(cx.listener(move |d, e: &ClickEvent, _, cx| {
                        d.fleet.tape.drag = None;
                        if std::mem::take(&mut d.fleet.tape.moved) {
                            return;
                        }
                        let pick = d.step_at(n, e.position().x);
                        d.desktop.dashboard_mut().timeline.picked = pick;
                        if e.click_count() == 2 {
                            d.open_step(cx);
                        }
                        cx.notify();
                    })),
            )
    }

    /// Whose lane it is; `more` = another one of the lane above.
    fn lane_name(&self, dash: &fleet::DashState, lane: &Lane, more: bool) -> Div {
        let name = if lane.agent == MAIN {
            "Main"
        } else {
            &lane.agent
        };
        let cell = column().h_full().justify_center().px_2().gap_0().min_w_0();
        if more {
            return cell.child(
                row()
                    .gap_1()
                    .opacity(0.6)
                    .child(icon(g::ELBOW).text_size(px(12.)).text_color(rgb(MUTED)))
                    .child(label(name.to_owned()).truncate()),
            );
        }
        let below = if lane.jobs {
            format!("of {name}")
        } else {
            self.agent_model(dash, &lane.agent)
        };
        let works = lane.spans.last().is_some_and(|s| s.end.is_none());
        let lead = if lane.jobs {
            icon(g::HOURGLASS)
                .text_size(px(12.))
                .text_color(rgb(if works { TEAL } else { MUTED }))
        } else {
            dot(if works { TEAL } else { MUTED })
        };
        let first = if lane.jobs { "Background jobs" } else { name };
        cell.child(
            row()
                .gap_2()
                .min_w_0()
                .child(lead)
                .child(heading(first.to_owned()).text_size(rems(0.82))),
        )
        .child(label(below).truncate().text_size(rems(0.72)))
    }

    /// `model · level` of the main session or a subagent.
    fn agent_model(&self, dash: &fleet::DashState, id: &str) -> String {
        let Some(session) = &dash.timeline.session else {
            return String::new();
        };
        let (model, level) = if id == MAIN {
            let card = dash
                .cards
                .iter()
                .find(|c| c.session.as_ref() == Some(session));
            match card.and_then(|c| c.metrics.as_ref()) {
                Some(m) => (m.model.as_str(), m.thinking.as_deref().unwrap_or_default()),
                None => return String::new(),
            }
        } else {
            let found = dash.sessions.get(session).and_then(|s| {
                let at = s.view.agents().iter().position(|a| a.id == id)?;
                s.view.cards.get(at)
            });
            match found {
                Some(c) => (c.short_model.as_str(), c.thinking.as_str()),
                None => return String::new(),
            }
        };
        match (model, level) {
            (model, "") => model.to_owned(),
            ("", level) => level.to_owned(),
            (model, level) => format!("{model} · {level}"),
        }
    }

    fn step_at(&self, lane: usize, x: Pixels) -> Option<Pick> {
        let tape = &self.fleet.tape;
        let area = tape.area.get();
        let lane = self.desktop.dashboard()?.timeline.lanes().get(lane)?;
        let x = f32::from(x - area.left());
        let at = fleet::span_at(lane, &tape.view?, area.size.width.into(), x)?;
        Some(Pick::of(lane, &lane.spans[at]))
    }

    /// The step under the pointer, else the chosen one, in full.
    fn step_strip(&self, now: SystemTime, cx: &Context<Self>) -> Div {
        let strip = inset()
            .h(rems(4.1))
            .flex_shrink_0()
            .justify_center()
            .gap_1();
        let Some(dash) = self.desktop.dashboard() else {
            return strip;
        };
        let t = &dash.timeline;
        let find = |pick: Option<&Pick>| pick.and_then(|p| t.find(p));
        let Some((lane, s)) =
            find(self.fleet.tape.hover.as_ref()).or_else(|| find(t.picked.as_ref()))
        else {
            return strip.child(label(
                "Choose a step to see it in full. Drag or scroll sideways to move, Ctrl+scroll to zoom.",
            ));
        };
        let (hue, _) = color(s.kind, s.state);
        let (glyph, state) = match (s.state, s.kind) {
            (SpanState::Running, SpanKind::Wait) => (None, "Waiting"),
            (SpanState::Running, _) => (None, "Running"),
            (SpanState::Failed, _) => (Some(g::X_CIRCLE), "Failed"),
            (SpanState::Stopped, _) => (Some(g::BAN), "Stopped"),
            (SpanState::Done, _) => (Some(g::CHECK_CIRCLE), "Done"),
        };
        let took = s
            .end
            .unwrap_or(now)
            .duration_since(s.start)
            .unwrap_or_default();
        let guess = estimated(s);
        let took = format!(
            "{}{}",
            if guess { "≈ " } else { "" },
            fleet::fmt_duration(took)
        );
        let who = if lane.agent == MAIN {
            "Main"
        } else {
            &lane.agent
        };
        let model = self.agent_model(dash, &lane.agent);
        let advisor = dash
            .timeline
            .session
            .as_ref()
            .and_then(|p| dash.sessions.get(p))
            .and_then(|v| v.view.agents().iter().find(|a| a.id == lane.agent))
            .is_some_and(|a| a.advisor);
        let blocked = dash
            .cards
            .iter()
            .find(|c| c.session == t.session)
            .and_then(|c| self.desktop.agent_chat_blocked(&c.key, advisor));
        let tool = s.title != title(s) || s.kind != SpanKind::Model;
        let begun = format!("started {}", fleet::format_ago(now, s.start));
        strip
            .child(
                row()
                    .gap_2()
                    .child(match glyph {
                        Some(glyph) => icon(glyph).text_size(px(14.)).text_color(rgb(hue)),
                        None => busy_ring(),
                    })
                    .child(
                        heading(title(s).to_owned())
                            .flex_initial()
                            .min_w_0()
                            .text_size(rems(0.86)),
                    )
                    .child(label(took).flex_shrink_0().text_color(rgb(INK)))
                    .child(tag(state, hue).flex_shrink_0())
                    .when(guess, |r| {
                        r.child(
                            div()
                                .id("timeline-guess")
                                .flex_shrink_0()
                                .child(tag("Estimated", MUTED))
                                .tooltip(tip(
                                    "The transcript does not say exactly when this began or ended",
                                )),
                        )
                    })
                    .child(div().flex_1())
                    .when(lane.agent != MAIN, |r| {
                        let open = act("timeline-chat", g::EYE, "", false);
                        r.child(match blocked {
                            Some(why) => open.opacity(0.55).tooltip(tip(why)),
                            None => open.tooltip(tip("Open in chat view")).on_click(cx.listener(
                                |d, _, _, cx| {
                                    let t = &d.desktop.dashboard_mut().timeline;
                                    if let Some((session, pick)) =
                                        t.session.clone().zip(t.picked.clone())
                                    {
                                        d.desktop.dashboard_action(A::OpenInChat {
                                            session,
                                            id: pick.agent,
                                        });
                                    }
                                    cx.notify();
                                },
                            )),
                        })
                    })
                    .child(
                        act(
                            "timeline-open",
                            g::OPEN,
                            if lane.agent == MAIN {
                                "Open conversation"
                            } else {
                                "Open transcript"
                            },
                            false,
                        )
                        .tooltip(tip("Show this step where it was made (Enter)"))
                        .on_click(cx.listener(|d, _, _, cx| d.open_step(cx))),
                    ),
            )
            .child(
                row()
                    .gap_2()
                    .min_w_0()
                    .child(label(who.to_owned()).flex_shrink_0().text_color(rgb(INK)))
                    .when(!model.is_empty(), |r| r.child(label(model).flex_shrink_0()))
                    .when(tool, |r| r.child(label(s.title.clone()).flex_shrink_0()))
                    .when(!begun.is_empty(), |r| r.child(label(begun).flex_shrink_0()))
                    .child(
                        label(s.detail.clone())
                            .min_w_0()
                            .truncate()
                            .font_family(output_family()),
                    ),
            )
    }

    /// Shows the chosen step where it was made.
    fn open_step(&mut self, cx: &mut Context<Self>) {
        let Some(dash) = self.desktop.dashboard() else {
            return;
        };
        let t = &dash.timeline;
        let Some(session) = t.session.clone() else {
            return;
        };
        let place = t.picked.as_ref().and_then(|pick| {
            let (_, span) = t.find(pick)?;
            Some(TimelineState::place(pick, span))
        });
        match place {
            Some(Place::Agent(id, anchor)) => self.desktop.dashboard_action(A::AgentAt {
                session,
                id,
                anchor,
            }),
            Some(Place::Session(call)) => {
                let card = dash
                    .cards
                    .iter()
                    .find(|c| c.session.as_ref() == Some(&session));
                let Some(key) = card.map(|c| c.key.clone()) else {
                    return;
                };
                self.desktop.dashboard_action(A::OpenCard(key));
                self.fleet.sought = call.map(|call| Sought {
                    session,
                    call,
                    until: Instant::now() + Duration::from_secs(6),
                });
            }
            None => return,
        }
        cx.notify();
    }

    /// Goes to the step chosen in the timeline once its conversation is loaded.
    pub(crate) fn reach_step(&mut self) {
        let Some(sought) = &self.fleet.sought else {
            return;
        };
        let tab = self.active.map(|i| &self.tabs[i]);
        let here = tab.is_some_and(|t| t.path.as_ref() == Some(&sought.session));
        let found = here && self.live.ready() && self.live.show_call(&sought.call);
        // A terminal shows its end; there is nowhere to go.
        if found || (here && tab.is_some_and(|t| t.terminal)) {
            self.fleet.sought = None;
        } else if Instant::now() < sought.until {
            self.desktop.wake_after(Duration::from_millis(100));
        } else {
            self.fleet.sought = None;
            if here {
                self.desktop
                    .note("That step isn't shown in the conversation.");
            }
        }
    }

    fn next_failure(&mut self, cx: &mut Context<Self>) {
        let t = &mut self.desktop.dashboard_mut().timeline;
        t.failure(SystemTime::now());
        self.show_picked(cx);
    }

    /// Scrolls to the lane of the chosen step.
    fn show_picked(&mut self, cx: &mut Context<Self>) {
        let t = &self.desktop.dashboard_mut().timeline;
        let shown = t.shown(&t.view(SystemTime::now()));
        let at = t.picked.as_ref().and_then(|pick| {
            shown.iter().position(|&n| {
                let lane = &t.lanes()[n];
                lane.spans.iter().any(|s| pick.is(lane, s))
            })
        });
        if let Some(at) = at {
            let scroll = &self.fleet.tape.scroll;
            scroll.scroll_to_item(at, ScrollStrategy::Nearest);
        }
        self.fleet.tape.hover = None;
        cx.notify();
    }

    fn timeline_key(&mut self, e: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let k = &e.keystroke;
        if k.modifiers.control || k.modifiers.alt || k.modifiers.platform {
            return;
        }
        let now = SystemTime::now();
        let t = &mut self.desktop.dashboard_mut().timeline;
        let step = match k.key.as_str() {
            "left" => Step::Earlier,
            "right" => Step::Later,
            "up" => Step::Up,
            "down" => Step::Down,
            other => {
                match other {
                    "enter" => self.open_step(cx),
                    "f" => self.next_failure(cx),
                    "end" => t.follow(),
                    "pageup" => t.pan(-0.8, now),
                    "pagedown" => t.pan(0.8, now),
                    "-" => t.zoom(1.5, 0.5, now),
                    "+" | "=" => t.zoom(1. / 1.5, 0.5, now),
                    _ => return,
                }
                cx.stop_propagation();
                cx.notify();
                return;
            }
        };
        t.step(step, now);
        self.show_picked(cx);
        cx.stop_propagation();
    }
}
