//! The transcript's blocks: user bubbles, assistant text, and one semantic card per tool kind
//! (todo lists, file writes, shell runs, searches, subagents, thinking). Everything is drawn from
//! the borrowed TSP props; nothing here copies a message body.
use super::{text::*, *};
use desktop::prop_value;
use serde_json::Value;

mod agent_facts;
mod bash;
pub(crate) mod media;
pub(super) use bash::{BashWindows, bash_fold};

pub(super) struct Pass<'a> {
    pub deck: &'a Entity<Deck>,
    pub cx: &'a App,
    pub uid: Option<u64>,
    pub in_action: bool,
}

#[derive(Clone, Copy, Default)]
pub(super) struct Flow {
    depth: u8,
    /// Thinking text: smaller and quieter.
    dim: bool,
    /// Inside a tool body, whose card already shows the elapsed time.
    tool: bool,
    /// The enclosing Eval cell already supplies the result frame and copy action.
    eval_output: bool,
    /// The surface behind a live thinking tail's fade.
    surface: Option<Rgba>,
}

// ---- small pieces ------------------------------------------------------------------------------

// Match the Todo phase labels. JetBrains Mono has a larger apparent size
// than the UI face; use the same adjustment for shaping and painting.
const BODY_SIZE: f32 = 12.5;
pub(crate) const MONO_SIZE: f32 = BODY_SIZE - 1.;

fn card_body() -> Div {
    column()
        .text_size(px(BODY_SIZE))
        .line_height(px(19.))
        .pl(px(15.))
        .pr(px(12.))
        .py(px(9.))
}

fn light() -> bool {
    let p = rgb(PANEL);
    p.r + p.g + p.b > 1.9
}

fn output_fill() -> Rgba {
    mixc(rgb(0x09111d), gpui::rgb(0x808080), 0.10)
}

/// A token as an accent: the raw hues darken on a light theme.
pub(crate) fn tint(token: u32) -> Rgba {
    let c = rgb(token);
    if light() && matches!(token, VIOLET | SKY | FILE_ACCENT) {
        Rgba {
            r: c.r * 0.6,
            g: c.g * 0.6,
            b: c.b * 0.6,
            a: c.a,
        }
    } else {
        c
    }
}

fn mixc(a: Rgba, b: Rgba, t: f32) -> Rgba {
    Rgba {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: a.a,
    }
}

pub(super) fn wash(c: Rgba, a: f32) -> Rgba {
    Rgba { a, ..c }
}

fn glyph_plain(code: &'static str, size: f32) -> Div {
    div()
        .flex_none()
        .font_family("lucide")
        .text_size(px(size))
        .line_height(px(size))
        .child(code)
}

fn glyph(code: &'static str, size: f32, color: Rgba) -> Div {
    glyph_plain(code, size).text_color(color)
}

fn pill(text: impl Into<SharedString>, token: u32) -> Div {
    crate::chrome::badge_face(token)
        .flex_none()
        .px(px(7.))
        .py(px(1.))
        .text_size(px(11.))
        .child(text.into())
}

fn tone_token(tone: Option<&str>) -> u32 {
    match tone {
        Some("success" | "ok") => TEAL,
        Some("warning" | "warn") => GOLD,
        Some("error" | "danger") => DANGER,
        Some("muted" | "dim") => MUTED,
        _ => BLUE,
    }
}

pub(super) fn fmt_ms(ms: f64) -> String {
    let s = ms / 1000.0;
    if ms < 1000.0 {
        format!("{}ms", ms.round() as i64)
    } else if s < 60.0 {
        format!("{s:.1}s")
    } else if s < 3600.0 {
        format!("{}m {:02}s", (s / 60.0) as i64, (s % 60.0) as i64)
    } else {
        format!(
            "{}h {:02}m",
            (s / 3600.0) as i64,
            ((s % 3600.0) / 60.0) as i64
        )
    }
}

fn fmt_tokens(n: f64) -> String {
    if n >= 1_000_000.0 {
        format!("{:.1}M", n / 1_000_000.0)
    } else if n >= 1000.0 {
        format!("{:.1}k", n / 1000.0)
    } else {
        format!("{}", n.round() as i64)
    }
}

fn split_path(p: &str) -> (&str, &str) {
    match p.rfind(['/', '\\']) {
        Some(i) if i + 1 < p.len() => p.split_at(i + 1),
        _ => ("", p),
    }
}

pub(super) fn title_case(id: &str) -> String {
    let s = id.replace(['-', '_'], " ");
    let mut c = s.chars();
    c.next()
        .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
        .unwrap_or_default()
}

fn chevron(open: bool, color: Rgba) -> Div {
    glyph(if open { "\u{e06d}" } else { "\u{e06f}" }, 13., color)
}

fn bar(frac: f32, width: f32, token: u32) -> Div {
    div()
        .flex_none()
        .w(px(width))
        .h(px(4.))
        .rounded_full()
        .bg(wash(rgb(LINE), 0.9))
        .child(
            div()
                .h_full()
                .w(relative(frac.clamp(0., 1.)))
                .rounded_full()
                .bg(tint(token)),
        )
}

/// Match the desktop checklist: a muted track and a clockwise arc from noon.
fn progress_ring(fraction: f32, color: Rgba) -> Div {
    let fraction = fraction.clamp(0., 1.);
    div().flex_none().size(px(16.)).child(
        canvas(
            |_, _, _| (),
            move |bounds, (), window, _| {
                let center = bounds.center();
                let radius = px(6.5);
                window.paint_quad(quad(
                    bounds,
                    px(8.),
                    transparent_black(),
                    px(1.5),
                    wash(color, 0.35),
                    BorderStyle::default(),
                ));
                if fraction == 0. {
                    return;
                }
                let mut path = PathBuilder::stroke(px(2.));
                path.move_to(point(center.x, center.y - radius));
                let angle = std::f32::consts::TAU * fraction;
                let end = point(
                    center.x + radius * angle.sin(),
                    center.y - radius * angle.cos(),
                );
                if fraction == 1. {
                    path.arc_to(
                        point(radius, radius),
                        px(0.),
                        false,
                        true,
                        point(center.x, center.y + radius),
                    );
                }
                path.arc_to(
                    point(radius, radius),
                    px(0.),
                    fraction > 0.5 && fraction < 1.,
                    true,
                    end,
                );
                if let Ok(path) = path.build() {
                    window.paint_path(path, color);
                }
            },
        )
        .size_full(),
    )
}

fn pulse(id: impl Into<ElementId>, el: Div) -> AnyElement {
    el.with_animation(id, running_pulse(), |el, t| el.opacity(t))
        .into_any_element()
}

pub(crate) fn spinner(id: impl Into<ElementId>) -> AnyElement {
    pulse(id, glyph("\u{e296}", 14., tint(BLUE)))
}

fn toggler(p: &Pass, id: &str) -> impl Fn(&Point<Pixels>, &mut Window, &mut App) + 'static {
    let deck = p.deck.clone();
    let uid = p.uid;
    let fence = uid.and_then(|_| {
        let snap = &deck.read(p.cx).live.snap;
        snap.get(id).map(|n| (snap.resets, n.gen_))
    });
    let id = id.to_owned();
    move |_, _, cx| {
        cx.stop_propagation();
        deck.update(cx, |d, cx| {
            if fence.is_some_and(|(reset, generation)| {
                d.live.snap.resets == reset
                    && d.live
                        .snap
                        .get(&id)
                        .is_some_and(|n| n.gen_ == generation && !n.hidden() && !n.flag("disabled"))
            }) {
                d.chat_toggle(uid, &id, cx);
            }
        });
    }
}

fn local_control(
    p: &Pass,
    snap: &Snap,
    n: &SNode,
    action: impl Fn(&mut Deck, u64, &str, &mut Context<Deck>) + 'static,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    let (uid, reset, id, generation) = (p.uid, snap.resets, n.id.clone(), n.gen_);
    let deck = p.deck.downgrade();
    move |_, _, cx| {
        cx.stop_propagation();
        let Some(uid) = uid else { return };
        let _ = deck.update(cx, |d, cx| {
            if d.desktop.active() == Some(uid)
                && d.live.snap.resets == reset
                && d.live
                    .snap
                    .get(&id)
                    .is_some_and(|n| n.gen_ == generation && !n.hidden())
            {
                action(d, uid, &id, cx);
            }
        });
    }
}

fn toggle_expanded(d: &mut Deck, id: &str, cx: &mut Context<Deck>) {
    if !d.live.expanded_blocks.remove(id) {
        d.live.expanded_blocks.insert(id.to_owned());
    }
    d.live.remeasure(id);
    cx.notify();
}

fn usage_values(label: String) -> StyledText {
    let spans = label
        .split_whitespace()
        .filter_map(|word| {
            let color = match word.as_bytes().first()? {
                b'0'..=b'9' | b'$' => rgb(INK),
                _ if word == "·" => wash(rgb(MUTED), 0.65),
                _ => return None,
            };
            let start = word.as_ptr() as usize - label.as_ptr() as usize;
            Some((
                start..start + word.len(),
                HighlightStyle {
                    color: Some(color.into()),
                    ..Default::default()
                },
            ))
        })
        .collect::<Vec<_>>();
    StyledText::new(label).with_highlights(spans)
}

fn target_spans(value: &[Value], kind: &str, displayed: &str) -> Highlights {
    if value.is_empty() {
        return Vec::new();
    }
    let (raw, marks) = spans(value);
    if marks.is_empty() || raw == displayed {
        return marks;
    }
    if kind == "path" {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut start = usize::from(matches!(kind, "pattern" | "query"));
    let mut first = 0;
    for word in raw.split_whitespace() {
        let offset = word.as_ptr() as usize - raw.as_ptr() as usize;
        let end = start + word.len();
        if displayed.get(start..end) != Some(word) {
            return Vec::new();
        }
        while marks.get(first).is_some_and(|(r, _)| r.end <= offset) {
            first += 1;
        }
        for (span, style) in marks[first..]
            .iter()
            .take_while(|(r, _)| r.start < offset + word.len())
        {
            let lower = span.start.max(offset);
            let upper = span.end.min(offset + word.len());
            if lower < upper {
                out.push((start + lower - offset..start + upper - offset, *style));
            }
        }
        start = end + 1;
    }
    out
}

fn turn_rule(color: Rgba, strong: f32) -> Div {
    div()
        .w_full()
        .h(px(1.))
        .mt(px(3.))
        .mb(px(2.))
        .bg(linear_gradient(
            90.,
            linear_color_stop(wash(color, strong), 0.),
            linear_color_stop(wash(color, 0.), 1.),
        ))
}

pub(super) fn more_lines(p: &Pass, ord: u32, owner: &str, hidden: Option<usize>) -> AnyElement {
    line_control(ord, hidden, false)
        .on_navigate(toggler(p, owner))
        .into_any_element()
}

fn block_control(ord: u32) -> Stateful<Div> {
    div()
        .id(("more", ord as usize))
        .px_3()
        .py(px(4.))
        .border_1()
        .rounded_md()
        .border_color(rgb(CONTROL_LINE))
        .bg(button_face(PANEL))
        .text_size(px(11.5))
        .text_color(rgb(MUTED))
        .cursor_pointer()
        .hover(|s| crate::chrome::lift(s).text_color(rgb(INK)))
}

fn line_control(ord: u32, hidden: Option<usize>, tail: bool) -> Stateful<Div> {
    let direction = if tail { "earlier" } else { "more" };
    block_control(ord).child(hidden.map_or_else(
        || "Show less".to_owned(),
        |n| {
            format!(
                "{n} {direction} line{} · expand",
                if n == 1 { "" } else { "s" }
            )
        },
    ))
}

fn phase_items(phase: &Value) -> &[Value] {
    phase
        .get("items")
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

fn item_status(item: &Value) -> &str {
    item.get("status")
        .and_then(Value::as_str)
        .unwrap_or("pending")
}

fn current_item(phases: &[Value]) -> Option<&Value> {
    let items = || phases.iter().flat_map(phase_items);
    items()
        .find(|it| item_status(it) == "active")
        .or_else(|| items().find(|it| item_status(it) == "pending"))
}

/// `(closed, total)` of a checklist; dropped items count as closed.
fn counts(phases: &[Value]) -> (usize, usize) {
    let mut closed = 0;
    let mut total = 0;
    for it in phases.iter().flat_map(phase_items) {
        total += 1;
        closed += matches!(item_status(it), "done" | "dropped") as usize;
    }
    (closed, total)
}

// ---- rows ----------------------------------------------------------------------------------------

impl Conversation {
    pub(super) fn row(
        &self,
        n: &SNode,
        i: usize,
        uid: Option<u64>,
        deck: &Entity<Deck>,
        cx: &App,
    ) -> AnyElement {
        let p = Pass {
            deck,
            cx,
            uid,
            in_action: false,
        };
        let user = n.kind == "card" && n.role() == "omp.user";
        let assistant = n.kind == "col" && n.role() == "omp.assistant";
        let body = if user {
            self.user(n, &p)
        } else if assistant {
            // The line above a run of work already says who is speaking.
            let byline = self.work.shown(i).line.is_none().then(|| self.byline(i));
            self.assistant(n, &p, byline.flatten())
        } else {
            self.node(n, &p, Flow::default())
                .unwrap_or_else(|| div().into_any_element())
        };
        let body = if user || assistant {
            self.hosted.anchors.watch(&self.snap, n, body)
        } else {
            body
        };
        let surface = div().w_full().min_w_0().py(px(if user { 7. } else { 3. }));
        if let Some(uid) = p.uid
            && (user || assistant)
            && menu::has_menu(n)
        {
            menu::wire_card(
                surface
                    .id(("chat-message-card", n.ord as usize))
                    .children(menu::hover_actions(self, n, &p))
                    .child(body),
                deck,
                uid,
                n,
                false,
            )
            .into_any_element()
        } else {
            surface.child(body).into_any_element()
        }
    }

    fn user(&self, n: &SNode, p: &Pass) -> AnyElement {
        let group = SharedString::from(format!("user-{}", n.ord));
        let mut time = None;
        let mut acts = Vec::new();
        for tools in self.snap.kids(n).filter(|c| c.role() == "omp.user.tools") {
            for c in self.snap.kids(tools) {
                if c.role() == "omp.user.time" {
                    time = Some(desktop::node_plain(c));
                } else if c.kind == "icon" && c.click().is_some() {
                    acts.push(self.icon_button(c, p));
                }
            }
        }
        let head = row()
            .gap(px(6.))
            .child(glyph("\u{e19f}", 12., tint(BLUE)))
            .child(
                div()
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(tint(BLUE))
                    .child("You"),
            )
            .child(div().flex_1())
            .when(!acts.is_empty(), |h| {
                h.child(
                    div()
                        .flex()
                        .gap(px(2.))
                        .opacity(0.)
                        .group_hover(group.clone(), |s| s.opacity(1.))
                        .children(acts),
                )
            })
            .when_some(time, |h, t| {
                h.child(div().text_size(px(11.)).text_color(rgb(MUTED)).child(t))
            });
        let flow = Flow::default();
        let mut bubble = column()
            .group(group)
            .gap(px(3.))
            .px_3()
            .py(px(6.))
            .rounded_xl()
            .bg(rgb(SELECT))
            .border_1()
            .border_color(rgb(0x40658d))
            .shadow_sm()
            .child(head);
        for c in self.snap.kids(n).filter(|c| c.role() != "omp.user.tools") {
            if let Some(e) = self.node(c, p, flow) {
                bubble = bubble.child(e);
            }
        }
        div()
            .w_full()
            .flex()
            .justify_end()
            .pl(px(24.))
            .child(bubble.min_w_0())
            .into_any_element()
    }

    /// Who is speaking, above the first thing omp says or does in a turn; `None` for later rows.
    pub(super) fn byline(&self, i: usize) -> Option<Div> {
        let mut prompt = "";
        for (j, (id, _)) in self.rows[..i].iter().enumerate().rev() {
            if self.work.lined(j) {
                return None;
            }
            match self.snap.get(id).map(|n| n.role()) {
                Some("omp.user") => {
                    prompt = id;
                    break;
                }
                Some("omp.assistant") => return None,
                _ => {}
            }
        }
        let model = self
            .bylines
            .borrow_mut()
            .entry(prompt.to_owned())
            .or_insert_with(|| self.model_name().unwrap_or_default())
            .clone();
        let teal = tint(TEAL);
        Some(
            column()
                .gap(px(8.))
                .child(
                    row()
                        .gap(px(7.))
                        .child(
                            div()
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_center()
                                .size(px(20.))
                                .rounded(px(6.))
                                .bg(wash(teal, 0.16))
                                .border_1()
                                .border_color(wash(teal, 0.4))
                                .child(glyph("\u{e1bb}", 12., teal)),
                        )
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(teal)
                                .child("omp"),
                        )
                        .when(!model.is_empty(), |r| {
                            r.child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .px(px(6.))
                                    .py(px(1.))
                                    .rounded(px(5.))
                                    .border_1()
                                    .border_color(rgb(LINE))
                                    .text_size(px(11.))
                                    .text_color(rgb(MUTED))
                                    .child(model),
                            )
                        }),
                )
                .child(turn_rule(teal, 0.7)),
        )
    }

    fn assistant(&self, n: &SNode, p: &Pass, byline: Option<Div>) -> AnyElement {
        column()
            .w_full()
            .gap(px(8.))
            .children(byline)
            .children(self.grouped_children(n, p, Flow::default()))
            .into_any_element()
    }

    fn grouped_children(&self, n: &SNode, p: &Pass, flow: Flow) -> Vec<AnyElement> {
        let mut children = self.snap.kids(n).peekable();
        let mut body = Vec::new();
        while let Some(first) = children.next() {
            if n.kind == "agent" && matches!(first.role(), "omp.agent.tail" | "omp.agent.out") {
                let output = (first.role() == "omp.agent.tail")
                    .then(|| children.next_if(|c| c.role() == "omp.agent.out"))
                    .flatten();
                let stream = [Some(first), output]
                    .into_iter()
                    .flatten()
                    .filter(|c| !blank(&self.snap, c));
                if let Some(stream) = self.agent_stream(n, stream, p, flow) {
                    body.push(stream);
                }
                continue;
            }
            let tool = |node: &SNode| find_source::is_tool(node) && !node.hidden();
            if tool(first) && children.peek().is_some_and(|node| tool(node)) {
                let mut run = vec![first];
                while children.peek().is_some_and(|node| tool(node)) {
                    run.extend(children.next());
                }
                let key = first.id.clone();
                let uid = p.uid;
                let reset = self.snap.resets;
                let closed = self.nested_tools.contains(&key);
                let head = work::nested_line(
                    ("nested-tool-run", first.ord as usize),
                    run.len(),
                    closed,
                    p.deck.downgrade(),
                    move |d, cx| {
                        if uid.is_some()
                            && d.desktop.active() == uid
                            && d.live.snap.resets == reset
                            && d.live.snap.get(&key).is_some_and(find_source::is_tool)
                        {
                            if !d.live.nested_tools.remove(&key) {
                                d.live.nested_tools.insert(key.clone());
                            }
                            d.live.remeasure(&key);
                            cx.notify();
                        }
                    },
                );
                body.push(
                    column()
                        .gap_1()
                        .child(head)
                        .when(!closed, |r| {
                            r.children(run.into_iter().filter_map(|c| self.node(c, p, flow)))
                        })
                        .into_any_element(),
                );
            } else {
                let child = if first.role() == "omp.turn.usage" {
                    self.usage(first, p)
                } else {
                    self.node(first, p, flow)
                };
                body.extend(child);
            }
        }
        body
    }

    /// Keep the supplied order and separators. Omp can emit either one label or
    /// separate text nodes for its parts, with a copy icon between them.
    fn usage(&self, n: &SNode, p: &Pass) -> Option<AnyElement> {
        let mut content = row().gap(px(5.)).pt(px(2.)).flex_wrap();
        let mut used = false;
        for c in self.snap.kids(n).filter(|c| !c.hidden()) {
            if c.kind == "icon" && c.click().is_some() {
                content = content.child(self.icon_button(c, p));
                used = true;
            } else if c.kind == "text" {
                let text = desktop::node_plain(c);
                if !text.trim().is_empty() {
                    content = content.child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11.5))
                            .text_color(rgb(MUTED))
                            .child(usage_values(text.trim().to_owned())),
                    );
                    used = true;
                }
            }
        }
        used.then(|| {
            column()
                .w_full()
                .child(content)
                .child(turn_rule(rgb(LINE), 0.95))
                .into_any_element()
        })
    }

    fn icon_button(&self, n: &SNode, p: &Pass) -> AnyElement {
        let name = n.str("name").unwrap_or_default();
        let code = desktop::chat_glyph(name);
        let caption = n
            .str("title")
            .or_else(|| n.str("aria"))
            .filter(|s| !s.is_empty());
        if n.click().is_none() {
            let color = n.tone().map_or(MUTED, |tone| tone_token(Some(tone)));
            return glyph(code, 14., tint(color))
                .id(("indicator", n.ord as usize))
                .when_some(caption, |d, t| d.tooltip(crate::inventory::tip(t)))
                .into_any_element();
        }
        let id = n.id.clone();
        let stamp = n.gen_;
        let deck = p.deck.clone();
        let uid = p.uid;
        glyph_plain(code, 13.)
            .id(("icon", n.ord as usize))
            .flex()
            .items_center()
            .justify_center()
            .size(px(22.))
            .rounded_md()
            .border_1()
            .border_color(transparent_black())
            .text_color(rgb(MUTED))
            .cursor_pointer()
            .tooltip(crate::inventory::tip(caption.unwrap_or(name)))
            .hover(|s| crate::chrome::lift(s).text_color(rgb(INK)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                deck.update(cx, |d, cx| d.chat_click(uid, &id, stamp, cx));
            })
            .into_any_element()
    }

    // ---- generic nodes ---------------------------------------------------------------------------

    pub(super) fn node(&self, n: &SNode, p: &Pass, f: Flow) -> Option<AnyElement> {
        if blank(&self.snap, n) {
            return None;
        }
        let owns_click = matches!(
            n.kind.as_str(),
            "tool"
                | "agent"
                | "section"
                | "button"
                | "icon"
                | "image"
                | "editor"
                | "input"
                | "checklist"
        ) || matches!(
            n.role(),
            "omp.job.tile"
                | "omp.error.action"
                | "omp.ask.fold"
                | "omp.ask.well"
                | "omp.ask.well.multi"
                | "omp.ask.options"
        ) || matches!(n.kind.as_str(), "tabs" | "list" | "picker")
            && matches!(n.click(), Some("select" | "activate"));
        let generic_fold = !owns_click
            && !n.flag("disabled")
            && collapsible(n)
            && (self.collapsed(n) || self.snap.kids(n).any(|c| !blank(&self.snap, c)));
        let generic_click = !owns_click
            && !n.flag("disabled")
            && !generic_fold
            && n.click().is_some_and(|c| c != "toggle");
        let action_pass = Pass {
            in_action: p.in_action || generic_click,
            ..*p
        };
        let p = &action_pass;
        let body = if n.role() == "omp.turn.usage" {
            self.usage(n, p)
        } else if let Some((caption, tone)) = side::note_kind(n) {
            Some(self.side_card(n, p, f, caption, tone))
        } else if matches!(n.role(), "omp.btw.question" | "omp.btw.followup") && n.kind == "md" {
            Some(
                row()
                    .items_start()
                    .child(pill("Q", VIOLET))
                    .child(div().flex_1().min_w_0().child(self.text_block(n, p, f)))
                    .into_any_element(),
            )
        } else {
            match n.kind.as_str() {
                "spinner" => Some(
                    row()
                        .child(spinner(("live-spinner", n.ord as usize)))
                        .when_some(n.str("label").or_else(|| n.str("title")), |r, text| {
                            r.child(label(text.to_owned()))
                        })
                        .into_any_element(),
                ),
                "tool" => Some(self.tool(n, p, f)),
                "agent" => Some(self.agent(n, p, f)),
                "editor" | "input" => p.uid.map(|uid| {
                    p.deck
                        .read(p.cx)
                        .remote_editor_for(self, uid, &self.snap, n, p.deck.downgrade())
                        .into_any_element()
                }),
                "list" if n.role() == "omp.ask.options" => Some(
                    p.deck
                        .read(p.cx)
                        .choice_list(self, p.uid, &self.snap, n, p.deck.downgrade(), |child| {
                            div().flex_shrink_0().children(self.node(child, p, f))
                        })
                        .into_any_element(),
                ),
                "checklist" => self.checklist(n, p),
                "image" => Some(self.inline_image(n, p)),
                "diff" | "json" => Some(self.text_block(n, p, f)),
                "item" if n.get("label").is_some() && n.click().is_none() => {
                    Some(self.text_block(n, p, f))
                }
                "col" if n.role() == "omp.job.tile" => {
                    let deck = p.deck.read(p.cx);
                    let meta = p
                        .uid
                        .and_then(|uid| {
                            deck.tabs.iter().find(|tab| tab.uid == uid)?.path.as_deref()
                        })
                        .and_then(|path| deck.desktop.chat_agent(path, &self.snap, n));
                    let mut tile = column()
                        .id(("job-tile", n.ord as usize))
                        .w_full()
                        .gap(px(2.))
                        .px_2()
                        .py_1()
                        .border_1()
                        .border_color(rgb(CONTROL_LINE))
                        .rounded_md()
                        .bg(mixc(rgb(PANEL), rgb(BLUE), 0.035))
                        .when_some(
                            if n.click().is_some_and(|a| a.starts_with("fleet.open=")) {
                                Some("Open transcript in Agents")
                            } else {
                                n.str("title")
                            },
                            |d, title| d.tooltip(crate::inventory::tip(title)),
                        );
                    let tile_pass = Pass {
                        in_action: n.click().is_some() && !n.flag("disabled"),
                        ..*p
                    };
                    if tile_pass.in_action {
                        let target = p.deck.clone();
                        let uid = p.uid;
                        let id = n.id.clone();
                        let stamp = n.gen_;
                        tile = tile.cursor_pointer().hover(lift).on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            target.update(cx, |d, cx| d.chat_click(uid, &id, stamp, cx))
                        });
                    }
                    for child in self.snap.kids(n) {
                        if let Some(content) = self.node(child, &tile_pass, f) {
                            if child.role() == "omp.job.tile.head"
                                && let Some(meta) = meta
                            {
                                let identity = row()
                                    .min_w_0()
                                    .max_w_full()
                                    .flex_wrap()
                                    .gap_1()
                                    .when_some(meta.agent.as_deref(), |r, s| {
                                        r.child(pill(s.to_owned(), MUTED).max_w_full().truncate())
                                    })
                                    .when_some(meta.model.as_deref(), |r, s| {
                                        r.child(label(s.to_owned()).min_w_0().truncate())
                                    })
                                    .when_some(
                                        meta.thinking
                                            .as_deref()
                                            .map(desktop::thinking_level)
                                            .filter(|s| !s.is_empty()),
                                        |r, s| r.child(pill(s.to_owned(), MUTED)),
                                    );
                                tile = tile.child(
                                    row()
                                        .flex_wrap()
                                        .gap_y(px(2.))
                                        .justify_between()
                                        .child(content)
                                        .child(identity),
                                );
                            } else {
                                tile = tile.child(content);
                            }
                        }
                    }
                    Some(tile.into_any_element())
                }
                "row"
                    if n.role() == "omp.tool.eval.status"
                        && self
                            .snap
                            .kids(n)
                            .any(|c| c.kind == "icon" && c.str("name") == Some("cmd.globe")) =>
                {
                    Some(self.browser_call(n, p, f))
                }
                "row" if n.role() == "omp.recap" => self.recap(n, p),
                "row" if n.role_under("omp.notice") => {
                    let tone = n.role().strip_prefix("omp.notice.").or(n.tone());
                    let color = tint(tone_token(tone));
                    let icon = self.snap.kids(n).find(|c| c.kind == "icon");
                    let code = match tone {
                        Some("success") => "\u{e076}",
                        _ => {
                            desktop::chat_glyph(icon.and_then(|c| c.str("name")).unwrap_or("info"))
                        }
                    };
                    let lines = self
                        .snap
                        .kids(n)
                        .filter(|c| c.kind != "icon")
                        .filter_map(|c| self.node(c, p, f));
                    Some(
                        row()
                            .items_start()
                            .gap_2()
                            .py_1()
                            .child(div().mt(px(3.)).flex_none().child(glyph(code, 14., color)))
                            .child(column().flex_1().gap_1().children(lines))
                            .into_any_element(),
                    )
                }
                "meter" => {
                    let v = n.num("value")?.clamp(0., 1.) as f32;
                    let label = n
                        .str("label")
                        .map(str::to_owned)
                        .unwrap_or_else(|| format!("{:.0}%", v * 100.));
                    Some(
                        row()
                            .id(("meter", n.ord as usize))
                            .gap_1()
                            .child(progress_ring(v, tint(BLUE)))
                            .child(div().text_size(px(11.5)).child(label))
                            .when_some(n.str("title"), |d, title| {
                                d.tooltip(crate::inventory::tip(title))
                            })
                            .into_any_element(),
                    )
                }
                "chart" if n.str("kind") == Some("bars") => {
                    let low = n.num("min").unwrap_or_default();
                    let range = (n.num("max").unwrap_or(1.) - low).max(f64::EPSILON);
                    let bars = n.arr("series").iter().filter_map(|s| {
                        let height = ((s.get("value")?.as_f64()? - low) / range).clamp(0., 1.);
                        Some(
                            div()
                                .flex_1()
                                .h(px(2. + 20. * height as f32))
                                .bg(tint(BLUE)),
                        )
                    });
                    Some(
                        row()
                            .id(("chart", n.ord as usize))
                            .items_end()
                            .gap(px(2.))
                            .h(px(22.))
                            .w_full()
                            .children(bars)
                            .when_some(n.str("summary"), |d, text| {
                                d.tooltip(crate::inventory::tip(text))
                            })
                            .into_any_element(),
                    )
                }
                "section" => self.section(n, p, f),
                "card" => self.panel(n, p, f),
                "badge" => {
                    Some(pill(desktop::node_plain(n), tone_token(n.tone())).into_any_element())
                }
                "icon" => Some(self.icon_button(n, p)),
                "elapsed" => {
                    if f.tool {
                        return None;
                    }
                    let ms = n.num("age")?;
                    let live = if n.num("stopped").is_some() || n.flag("stopped") {
                        ms
                    } else {
                        ms + n.changed.elapsed().as_secs_f64() * 1000.0
                    };
                    Some(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(MUTED))
                            .child(fmt_ms(live))
                            .into_any_element(),
                    )
                }
                "rule" => {
                    let label = n.get("label").map(prop_value).filter(|s| !s.is_empty());
                    let line = || div().flex_1().h(px(1.)).bg(rgb(LINE));
                    Some(
                        row()
                            .w_full()
                            .gap_2()
                            .child(line())
                            .when_some(label, |r, l| {
                                r.child(div().text_size(px(11.5)).text_color(rgb(MUTED)).child(l))
                                    .child(line())
                            })
                            .into_any_element(),
                    )
                }
                "progress" => {
                    let label = n.get("label").map(prop_value).filter(|s| !s.is_empty());
                    Some(
                        row()
                            .gap_2()
                            .child(bar(n.num("value").unwrap_or(0.) as f32, 140., BLUE))
                            .when_some(label, |r, l| {
                                r.child(div().text_size(px(11.5)).text_color(rgb(MUTED)).child(l))
                            })
                            .into_any_element(),
                    )
                }
                "kv" => {
                    let items = n.arr("items");
                    if items.is_empty() {
                        return None;
                    }
                    Some(
                        column()
                            .gap(px(2.))
                            .children(items.iter().map(|it| {
                                let k = it.get("k").map(prop_value).unwrap_or_default();
                                let v = it.get("v").map(prop_value).unwrap_or_default();
                                row()
                                    .items_start()
                                    .gap(px(10.))
                                    .text_size(px(12.5))
                                    .child(
                                        div()
                                            .flex_none()
                                            .min_w(px(70.))
                                            .text_color(rgb(MUTED))
                                            .child(k),
                                    )
                                    .child(div().min_w_0().flex_1().child(v))
                            }))
                            .into_any_element(),
                    )
                }
                "shell" => bash::command(self, n, p),
                _ => self.generic(n, p, f),
            }
        }?;
        if let Some(uid) = p.uid
            && !matches!(n.kind.as_str(), "tool" | "agent" | "section")
            && (menu::has_menu(n)
                || generic_click
                || generic_fold
                || n.kind == "image" && n.str("href").is_some())
        {
            let mut controls = menu::hover_actions(self, n, p);
            // A line of its own above a single row would read as a blank one.
            let body = match controls.take_if(|_| n.kind == "row" && !generic_fold) {
                Some(actions) => row()
                    .items_start()
                    .child(div().min_w_0().flex_1().child(body))
                    .child(actions)
                    .into_any_element(),
                None => body,
            };
            let card = column()
                .id(("chat-card-surface", n.ord as usize))
                .w_full()
                .children(controls.map(|actions| row().justify_end().child(actions)));
            let card = if generic_fold {
                card.child(
                    row()
                        .gap_1()
                        .items_start()
                        .child(
                            div()
                                .id(("generic-fold", n.ord as usize))
                                .cursor_pointer()
                                .p_1()
                                .tooltip(crate::inventory::tip(if self.collapsed(n) {
                                    "Expand"
                                } else {
                                    "Collapse"
                                }))
                                .hover(|s| s.bg(crate::chrome::hover_wash()).rounded_sm())
                                .on_navigate(toggler(p, &n.id))
                                .child(chevron(!self.collapsed(n), rgb(MUTED))),
                        )
                        .child(div().min_w_0().flex_1().child(body)),
                )
            } else {
                card.child(body)
            };
            let card = if generic_click {
                card.cursor_pointer()
                    .rounded_md()
                    .hover(|s| s.bg(wash(rgb(INK), 0.08)))
                    .when_some(
                        if n.role() == "omp.wait.agent" {
                            Some("Open transcript in Agents")
                        } else {
                            n.str("title").or_else(|| n.str("aria"))
                        },
                        |d, title| d.tooltip(crate::inventory::tip(title)),
                    )
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(self.node_click(n, p, true))
            } else {
                card
            };
            Some(self.hosted.anchors.watch(
                &self.snap,
                n,
                menu::wire_card(card, p.deck, uid, n, generic_fold),
            ))
        } else {
            Some(self.hosted.anchors.watch(&self.snap, n, body))
        }
    }

    /// A later, idle-time summary from omp, not another assistant turn.
    fn recap(&self, n: &SNode, p: &Pass) -> Option<AnyElement> {
        let content = self.snap.find(n, &|c| {
            matches!(c.kind.as_str(), "text" | "md") && !blank(&self.snap, c)
        })?;
        let folded = self.folded_recaps.contains(&n.id);
        let deck = p.deck.downgrade();
        let (uid, id, reset) = (p.uid, n.id.clone(), self.snap.resets);
        let accent = rgb(BLUE);
        let header = row()
            .id(("recap", n.ord as usize))
            .w_full()
            .gap_1()
            .px_2()
            .py_1()
            .cursor_pointer()
            .bg(accent.alpha(0.08))
            .hover(move |s| s.bg(accent.alpha(0.16)))
            .child(glyph(desktop::chat_glyph("history"), 13., accent))
            .child(
                heading(
                    n.str("title")
                        .unwrap_or("Recap while you were away")
                        .to_owned(),
                )
                .flex_1()
                .min_w_0()
                .text_size(rems(0.86))
                .text_color(accent),
            )
            .child(chevron(!folded, rgb(MUTED)))
            .on_navigate(move |_, _, cx| {
                cx.stop_propagation();
                let _ = deck.update(cx, |d, cx| {
                    if d.desktop.active() != uid
                        || d.live.snap.resets != reset
                        || !d
                            .live
                            .snap
                            .get(&id)
                            .is_some_and(|r| r.role() == "omp.recap")
                    {
                        return;
                    }
                    if !d.live.folded_recaps.remove(&id) {
                        d.live.folded_recaps.insert(id.clone());
                    }
                    d.live.clear_selection();
                    d.live.remeasure(&id);
                    cx.notify();
                });
            });
        Some(
            column()
                .w_full()
                .mt_1()
                .rounded_md()
                .overflow_hidden()
                .border_1()
                .border_color(rgb(CONTROL_LINE))
                .bg(rgb(PANEL))
                .child(header)
                .when(!folded, |card| {
                    let body = div()
                        .px_2()
                        .py_1()
                        .min_w_0()
                        .text_size(rems(0.94))
                        .line_height(rems(1.4))
                        .italic()
                        .text_color(rgb(MUTED));
                    card.child(
                        if let Some(prose) = self.prose(content)
                            && !self.prose_uses_raw(content, &prose)
                        {
                            self.semantic_markdown(content, &prose, body, p)
                        } else {
                            self.selectable(content, body, p).0
                        },
                    )
                })
                .into_any_element(),
        )
    }

    pub(super) fn tool_of<'a>(&'a self, n: &SNode) -> Option<&'a SNode> {
        let mut cur = self.snap.parent_of(&n.id);
        while let Some(p) = cur {
            if p.kind == "tool" {
                return Some(p);
            }
            cur = self.snap.parent_of(&p.id);
        }
        None
    }

    /// The command a shell tool ran, as the tool prop carries it (the node has no text).
    fn command_block(&self, n: &SNode, p: &Pass) -> Option<AnyElement> {
        let command = self.command_text(n)?;
        let compact = self
            .tool_of(n)
            .is_some_and(|tool| bash_fold(tool) && self.collapsed(tool));
        Some(
            div()
                .id(("shell-command", n.ord as usize))
                .tooltip(crate::inventory::tip(command))
                .w_full()
                .flex()
                .gap(px(8.))
                .when(!compact, |command| {
                    command
                        .px_3()
                        .py(px(6.))
                        .rounded_md()
                        .bg(rgb(0x09111d))
                        .border_1()
                        .border_color(wash(rgb(LINE), 0.8))
                })
                .font_family(output_family())
                .text_size(px(MONO_SIZE))
                .line_height(px(if compact { 17. } else { 19. }))
                .child(div().flex_none().text_color(tint(TEAL)).child("$"))
                .child(
                    self.select_shown(
                        n,
                        div().min_w_0().flex_1().whitespace_normal(),
                        Shown {
                            text: command.to_owned(),
                            spans: Vec::new(),
                            links: Vec::new(),
                            hidden: 0,
                        },
                        p,
                    )
                    .0,
                )
                .into_any_element(),
        )
    }

    fn browser_call(&self, n: &SNode, p: &Pass, f: Flow) -> AnyElement {
        let mut badge = row()
            .flex_shrink_0()
            .gap_1()
            .px_2()
            .py(px(2.))
            .rounded_md()
            .bg(rgb(BLUE).alpha(0.09))
            .text_color(rgb(BLUE))
            .text_size(px(12.))
            .font_weight(FontWeight::SEMIBOLD)
            .child(glyph(tool_style("browser").0, 13., rgb(BLUE)));
        let mut details = row().flex_1().min_w_0().flex_wrap().gap_1();
        for child in self.snap.kids(n) {
            match child.role() {
                "omp.tool.eval.status.icon" => {}
                "omp.tool.eval.status.verb" => badge = badge.children(self.node(child, p, f)),
                "omp.tool.eval.status.target" => {
                    let line = div()
                        .min_w_0()
                        .whitespace_normal()
                        .font_family(output_family())
                        .text_size(px(MONO_SIZE))
                        .line_height(px(19.));
                    details = details.child(self.selectable(child, line, p).0);
                }
                _ => details = details.children(self.node(child, p, f)),
            }
        }
        row()
            .pl_3()
            .pr_2()
            .gap_2()
            .items_start()
            .child(badge)
            .child(details)
            .into_any_element()
    }

    fn node_click(
        &self,
        n: &SNode,
        p: &Pass,
        selectable: bool,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let (reset, generation, id) = (self.snap.resets, n.gen_, n.id.clone());
        let (deck, uid) = (p.deck.downgrade(), p.uid);
        move |e, window, cx| {
            cx.stop_propagation();
            let _ = deck.update(cx, |d, cx| {
                if uid.is_none()
                    || d.desktop.active() != uid
                    || d.was_modal
                    || d.questions.open
                    || d.live.snap.resets != reset
                    || (selectable && matches!(e, ClickEvent::Mouse(_)) && d.live.has_selection())
                    || !d
                        .live
                        .snap
                        .get(&id)
                        .is_some_and(|n| n.gen_ == generation && !n.hidden() && !n.flag("disabled"))
                {
                    return;
                }
                d.return_to_omp(e, window, cx);
                d.chat_click(uid, &id, generation, cx);
            });
        }
    }

    fn generic(&self, n: &SNode, p: &Pass, f: Flow) -> Option<AnyElement> {
        let mut parts: Vec<AnyElement> = Vec::new();
        let question = matches!(
            n.role(),
            "omp.ask.fold" | "omp.ask.well" | "omp.ask.well.multi"
        ) && n.click().is_some();
        // omp draws a failed request's actions as rows of a label and its keys.
        let row_action = n.role() == "omp.error.action";
        if n.kind == "button" || row_action {
            let action = n.click().unwrap_or_default();
            let label = self.snap.kids(n).find(|c| row_action && c.kind == "text");
            let name = n
                .get("label")
                .or_else(|| n.get("title").filter(|_| label.is_none()))
                .map(prop_value)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| {
                    let text = desktop::node_plain(label.unwrap_or(n));
                    if text.trim().is_empty() {
                        menu::action_label(action)
                    } else {
                        text
                    }
                });
            let key = ("chat-action", n.ord as usize);
            let enabled = !action.is_empty() && !n.flag("disabled") && p.uid.is_some();
            let button = if action.starts_with("tray.kill=")
                || action.starts_with("tray.stop=")
                || n.str("variant") == Some("danger")
            {
                toned_button(key, DANGER)
            } else if enabled {
                raised_button(key)
            } else {
                crate::chrome::neutral_button(key)
            }
            .map(crate::chrome::compact);
            let keys = self
                .snap
                .kids(n)
                .filter(|c| row_action && c.kind == "kbd")
                .filter_map(|c| self.node(c, p, f));
            return Some(
                button
                    .child(name)
                    .children(keys)
                    .when_some(
                        label.and_then(|_| n.str("title")).map(str::to_owned),
                        |b, title| b.tooltip(crate::inventory::tip(&title)),
                    )
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .when(enabled, |b| b.on_click(self.node_click(n, p, false)))
                    .when(!enabled, |b| b.cursor_not_allowed().opacity(0.6))
                    .into_any_element(),
            );
        }
        if n.kind == "table"
            && let Some(table) = self.selectable_table(n, p)
        {
            parts.push(table.into_any_element());
        } else if !n.text().is_empty() || !n.arr("spans").is_empty() || !n.arr("lines").is_empty() {
            parts.push(self.text_block(n, p, f));
        }
        let cell = n.role() == "omp.run" && self.tool_of(n).is_some_and(eval_tool);
        let mut output = None;
        for c in self.snap.kids(n) {
            if self.hides(n, c) && !question {
                continue;
            }
            let eval_output = cell && eval_result(c);
            let Some(element) = self.node(c, p, Flow { eval_output, ..f }) else {
                continue;
            };
            if eval_output {
                let block = output.take().unwrap_or_else(|| {
                    column()
                        .w_full()
                        .min_w_0()
                        .rounded_md()
                        .overflow_hidden()
                        .bg(output_fill())
                        .px_3()
                        .py(px(7.))
                });
                output = Some(block.child(element));
            } else {
                parts.extend(output.take().map(IntoElement::into_any_element));
                parts.push(element);
            }
        }
        parts.extend(output.map(IntoElement::into_any_element));
        if question {
            let (uid, id, stamp) = (p.uid, n.id.clone(), n.gen_);
            let deck = p.deck.clone();
            return Some(
                column()
                    .id(("ask-question", n.ord as usize))
                    .w_full()
                    .gap_1()
                    .p_2()
                    .rounded_md()
                    .border_1()
                    .border_color(rgb(LINE))
                    .cursor_pointer()
                    .hover(crate::chrome::lift)
                    .children(parts)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |e, w, cx| {
                        cx.stop_propagation();
                        deck.update(cx, |d, cx| {
                            if d.desktop.active() == uid && !d.was_modal && !d.questions.open {
                                d.return_to_omp(e, w, cx);
                                d.chat_click(uid, &id, stamp, cx);
                            }
                        });
                    })
                    .into_any_element(),
            );
        }
        match parts.len() {
            0 if n.click().is_some() && !n.flag("disabled") => {
                let label = n
                    .get("head")
                    .or_else(|| n.get("label"))
                    .or_else(|| n.get("title"))
                    .map(prop_value)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| menu::action_label(n.click().unwrap_or_default()));
                Some(div().child(label).into_any_element())
            }
            0 => None,
            1 if n.kind != "row" => parts.pop(),
            _ if n.kind == "row" => Some(
                row()
                    .flex_wrap()
                    .gap_x(px(8.))
                    .gap_y(px(2.))
                    .children(parts)
                    .into_any_element(),
            ),
            _ => Some(column().gap(px(6.)).children(parts).into_any_element()),
        }
    }

    /// The tool whose card folds the lines `n` shows, for the "N more lines" footer.
    fn text_block(&self, n: &SNode, p: &Pass, f: Flow) -> AnyElement {
        if let Some(child) = bash::child(self, n, p) {
            return child;
        }
        let prose = self.prose(n);
        let omitted = prose.as_ref().map_or(0, |prose| {
            Self::prose_omitted(&prose.source, self.clamp_of(n))
        });
        let raw = prose
            .as_ref()
            .is_some_and(|prose| self.prose_uses_raw(n, prose));
        let mono = if prose.is_some() {
            raw
        } else {
            line_kind(&n.kind)
        };
        let mut line = div().whitespace_normal().min_w_0();
        if mono {
            line = line
                .font_family(output_family())
                .text_size(px(MONO_SIZE))
                .line_height(px(19.));
        } else if f.dim {
            line = line
                .text_size(px(BODY_SIZE))
                .line_height(px(media::THINK_LINE))
                .text_color(rgb(MUTED))
                .italic();
        } else if !f.tool {
            line = line.line_height(rems(1.5));
            if prose.is_some() {
                line = line.text_size(rems(1.));
            }
        }
        match n.tone() {
            Some("danger" | "error") => line = line.text_color(rgb(DANGER)),
            Some("success") => line = line.text_color(rgb(TEAL)),
            Some("warning") => line = line.text_color(rgb(GOLD)),
            Some("muted" | "dim") => {
                line = line
                    .text_color(rgb(MUTED))
                    .when(!mono && !f.tool && !f.dim, |l| l.text_size(px(12.)));
            }
            _ => {}
        }
        if let Some(prose) = &prose
            && omitted == 0
        {
            let body = if raw {
                self.selectable(n, line, p).0
            } else {
                self.semantic_markdown(n, prose, line, p)
            };
            if prose.switchable {
                let change = self.change_prose_view(n, p);
                let deck = p.deck.downgrade();
                let uid = p.uid;
                let (id, reset) = (n.id.clone(), self.snap.resets);
                return column()
                    .rounded_md()
                    .bg(output_fill())
                    .w_full()
                    .child(
                        crate::transcript::preview_actions(
                            ("markdown-actions", n.ord as usize),
                            raw,
                            move |cx| {
                                let deck = deck.upgrade()?;
                                let d = deck.read(cx);
                                if uid.is_none()
                                    || d.desktop.active() != uid
                                    || d.live.snap.resets != reset
                                {
                                    return None;
                                }
                                Some(d.live.prose(d.live.snap.get(&id)?)?.source.into_owned())
                            },
                            move |cx| change(super::prose::RAW_VIEW, usize::from(!raw), cx),
                        )
                        .px_2()
                        .pt_1(),
                    )
                    .child(div().px_3().py(px(7.)).child(body))
                    .into_any_element();
            }
            return body.into_any_element();
        }
        if !mono {
            return self.selectable(n, line, p).0.into_any_element();
        }
        let scroll = n.get("wrap") == Some(&Value::Bool(false));
        let mut line = if scroll {
            line.whitespace_nowrap()
        } else {
            line
        };
        let owner = self.tool_of(n);
        let bash_folded = owner.is_some_and(|tool| bash_fold(tool) && self.collapsed(tool));
        if bash_folded {
            line = line.line_height(px(17.));
        }
        if n.kind == "diff" {
            return self.diff_card(n, owner, p, line, scroll);
        }
        let expanded = self.expanded_blocks.contains(&n.id);
        let json = self.compact_json(n);
        let (line, hidden) = if json && !expanded {
            (line, 0)
        } else {
            self.selectable(n, line, p)
        };
        let mut tail = false;
        let control = if json {
            let summary = match n.get("value") {
                Some(Value::Array(items)) => format!("Array · {} items", items.len()),
                Some(Value::Object(fields)) => format!("Object · {} keys", fields.len()),
                Some(Value::String(s)) => format!("String · {} bytes", s.len()),
                _ => "JSON".to_owned(),
            };
            Some(
                row()
                    .id(("more", n.ord as usize))
                    .gap_1()
                    .py(px(2.))
                    .text_size(px(12.))
                    .text_color(rgb(MUTED))
                    .cursor_pointer()
                    .hover(|s| s.text_color(rgb(BLUE)))
                    .child(chevron(expanded, rgb(MUTED)))
                    .child(summary),
            )
        } else {
            (hidden != 0 || expanded)
                .then(|| self.folded_clamp(n))
                .flatten()
                .map(|limit| {
                    tail = matches!(limit, Clamp::Tail(_));
                    line_control(n.ord, (!expanded).then_some(hidden), tail)
                })
        }
        .map(|button| {
            if let Some(tool) = owner.filter(|t| preview_of(t.get("preview")) != Preview::Children)
            {
                return button.on_navigate(toggler(p, &tool.id));
            }
            let deck = p.deck.downgrade();
            let (uid, reset, id) = (p.uid, self.snap.resets, n.id.clone());
            button.on_navigate(move |_, _, cx| {
                let _ = deck.update(cx, |d, cx| {
                    if uid.is_some()
                        && d.desktop.active() == uid
                        && d.live.snap.resets == reset
                        && d.live.snap.get(&id).is_some()
                    {
                        if !d.live.expanded_blocks.remove(&id) {
                            d.live.expanded_blocks.insert(id.clone());
                        }
                        d.live.clear_selection();
                        d.live.remeasure(&id);
                        cx.notify();
                    }
                });
            })
        });
        let line = if scroll {
            div()
                .id(("scroll", n.ord as usize))
                .map(crate::scrollbar::horizontal)
                .child(line)
                .into_any_element()
        } else {
            line.into_any_element()
        };
        if f.eval_output {
            if let Some(control) = control {
                let block = column().min_w_0().w_full();
                return if json && !expanded {
                    block.child(control)
                } else if tail || json {
                    block.child(control).child(line)
                } else {
                    block.child(line).child(control)
                }
                .into_any_element();
            }
            return line;
        }
        if bash_folded && !expanded && !json && control.is_none() {
            return line;
        }
        let copy = p.uid.map(|uid| {
            let deck = p.deck.downgrade();
            let id = n.id.clone();
            let generation = n.gen_;
            let reset = self.snap.resets;
            let title = match n.kind.as_str() {
                "ansi" | "rows" => "Copy output",
                "json" => "Copy JSON",
                _ => "Copy code",
            };
            copy_block(("copy-block", n.ord), title, move |cx| {
                let deck = deck.upgrade()?;
                let d = deck.read(cx);
                if d.desktop.active() != Some(uid) || d.live.snap.resets != reset {
                    return None;
                }
                let node = d
                    .live
                    .snap
                    .get(&id)
                    .filter(|node| node.gen_ == generation)?;
                Some(
                    d.live
                        .prose(node)
                        .map_or_else(|| full_text(node), |prose| prose.source)
                        .into_owned(),
                )
            })
        });
        if json {
            let actions = row().justify_between().children(control).children(copy);
            return if expanded {
                column()
                    .w_full()
                    .gap_1()
                    .child(actions)
                    .child(line)
                    .into_any_element()
            } else {
                actions.into_any_element()
            };
        }
        let eval = owner.is_some_and(eval_tool);
        let body = div().px_3().py(px(7.)).child(line);
        let shaded = match n.kind.as_str() {
            // Eval can run shell commands too. Shade results, not the cell source.
            "ansi" | "rows" | "pre" | "json" if eval => true,
            "code" if n.role() == "omp.tool.eval.status.preview" => true,
            "ansi" | "rows" => matches!(
                owner.and_then(|t| t.str("name")),
                Some("bash" | "shell" | "cmd")
            ),
            "code" | "pre" | "json" => {
                n.str("path").is_some()
                    || matches!(
                        owner.and_then(|t| t.str("name")),
                        Some(
                            "read"
                                | "cat"
                                | "view"
                                | "grep"
                                | "ast_grep"
                                | "search"
                                | "write"
                                | "create"
                        )
                    )
            }
            _ => false,
        };
        let frame = column()
            .w_full()
            .rounded_md()
            .overflow_hidden()
            .bg(if shaded { output_fill() } else { rgb(0x09111d) })
            .border_1()
            .border_color(wash(rgb(LINE), 0.8));
        if eval {
            let actions = row().gap_1().pr_1();
            return match control {
                Some(button) => {
                    let actions = actions.child(button.flex_1()).children(copy);
                    if tail {
                        frame.child(actions).child(body)
                    } else {
                        frame.child(body).child(actions)
                    }
                }
                None => frame.child(
                    actions
                        .items_start()
                        .child(body.flex_1().min_w_0())
                        .children(copy),
                ),
            }
            .into_any_element();
        }
        frame
            .when_some(copy, |c, copy| {
                c.child(row().justify_end().px_2().pt_1().child(copy))
            })
            .map(|c| match control {
                Some(button) if tail => c.child(button).child(body),
                Some(button) => c.child(body).child(button),
                None => c.child(body),
            })
            .into_any_element()
    }

    fn panel(&self, n: &SNode, p: &Pass, f: Flow) -> Option<AnyElement> {
        let irc = n.role_under("omp.irc") || n.role_under("omp.agentMessage");
        let mut body = Vec::new();
        for c in self.snap.kids(n).filter(|c| !self.hides(n, c)) {
            if let Some(e) = self.node(c, p, f) {
                body.push(e);
            }
        }
        if body.is_empty() {
            return self.generic(n, p, f);
        }
        let gold = tint(GOLD);
        let (edge, fill) = if irc {
            (gold, wash(gold, 0.06))
        } else if n.role() == "omp.error" {
            let danger = tint(DANGER);
            (wash(danger, 0.7), wash(danger, 0.07))
        } else {
            (rgb(LINE), rgb(PANEL))
        };
        Some(
            column()
                .w_full()
                .gap(px(6.))
                .px_3()
                .py(px(8.))
                .rounded_lg()
                .border_1()
                .border_color(edge)
                .bg(fill)
                .when(irc, |c| {
                    c.child(
                        row().gap(px(6.)).child(glyph("\u{e40d}", 12., gold)).child(
                            div()
                                .text_size(px(11.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(gold)
                                .child("irc"),
                        ),
                    )
                })
                .children(body)
                .into_any_element(),
        )
    }

    // ---- folds -------------------------------------------------------------------------------------

    fn section(&self, n: &SNode, p: &Pass, f: Flow) -> Option<AnyElement> {
        let thinking = n.role_under("omp.thinking");
        let divider = matches!(n.role(), "omp.compaction" | "omp.handoff" | "omp.branch");
        let kids: Vec<&SNode> = self.snap.kids(n).collect();
        let head_child = n
            .str("head")
            .and_then(|h| kids.iter().copied().find(|k| k.id == h))
            .or_else(|| {
                (thinking && n.get("head").is_none())
                    .then(|| kids.first().copied())
                    .flatten()
            });
        let body: Vec<&SNode> = kids
            .iter()
            .copied()
            .filter(|k| head_child.is_none_or(|h| h.id != k.id) && !blank(&self.snap, k))
            .collect();
        let mut label = match head_child {
            Some(h) => desktop::node_plain(h),
            None => n.get("head").map(prop_value).unwrap_or_default(),
        };
        if label.trim().is_empty() && thinking {
            label = "Thinking".into();
        }
        let foldable = collapsible(n);
        let collapsed = foldable && self.collapsed(n);
        let can_fold = foldable && (collapsed || !body.is_empty());
        if body.is_empty() && label.trim().is_empty() {
            return None;
        }
        let took = n.num("took").filter(|t| *t > 0.).map(fmt_ms);
        let color = if thinking { rgb(MUTED) } else { rgb(INK) };
        let mut head = if divider {
            row()
                .w_full()
                .gap_2()
                .child(div().flex_1().h(px(1.)).bg(rgb(LINE)))
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(rgb(MUTED))
                        .when(can_fold, |d| d.child(chevron(!collapsed, rgb(MUTED))))
                        .child(label),
                )
                .child(div().flex_1().h(px(1.)).bg(rgb(LINE)))
                .into_any_element()
        } else {
            row()
                .gap(px(6.))
                .when(can_fold, |r| r.child(chevron(!collapsed, rgb(MUTED))))
                .when(thinking, |r| r.child(glyph("\u{e3c6}", 13., rgb(MUTED))))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.5))
                        .text_color(color)
                        .when(thinking, |d| d.italic())
                        .when(!thinking, |d| d.font_weight(FontWeight::SEMIBOLD))
                        .child(label),
                )
                .when_some(took, |r, t| {
                    r.child(div().text_size(px(11.)).text_color(rgb(MUTED)).child(t))
                })
                .into_any_element()
        };
        if can_fold {
            head = div()
                .id(("fold", n.ord as usize))
                .py(px(2.))
                .cursor_pointer()
                .on_navigate(toggler(p, &n.id))
                .child(head)
                .into_any_element();
        } else if n.click().is_some_and(|c| c != "toggle") && !n.flag("disabled") && p.uid.is_some()
        {
            head = div()
                .id(("section-action", n.ord as usize))
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(self.node_click(n, p, false))
                .child(head)
                .into_any_element();
        }
        let flow = Flow {
            depth: f.depth + 1,
            dim: thinking || f.dim,
            ..f
        };
        let mut shown: Vec<AnyElement> = Vec::new();
        if !collapsed {
            for c in body {
                if let Some(e) = self.node(c, p, flow) {
                    shown.push(e);
                }
            }
        }
        let mut col = column()
            .w_full()
            .gap(px(4.))
            .children(
                menu::hover_actions(self, n, p).map(|actions| row().justify_end().child(actions)),
            )
            .child(head);
        if !shown.is_empty() {
            let content = column()
                .w_full()
                .gap(px(4.))
                .flex_shrink_0()
                .children(shown);
            let body = if n.role() == "omp.thinking.live" {
                let expanded = self.expanded_blocks.contains(&n.id);
                let control = row()
                    .w_full()
                    .h(px(media::THINK_CONTROL))
                    .justify_end()
                    .child(
                        block_control(n.ord)
                            .py_0()
                            .h(px(media::THINK_CONTROL))
                            .child(if expanded {
                                "Show less"
                            } else {
                                "Show earlier"
                            })
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(local_control(p, &self.snap, n, |d, _, id, cx| {
                                toggle_expanded(d, id, cx);
                            })),
                    );
                media::ThinkingTail {
                    body: content.into_any_element(),
                    control: control.into_any_element(),
                    expanded,
                    background: f.surface.unwrap_or_else(|| rgb(PANEL)),
                }
                .into_any_element()
            } else {
                content.into_any_element()
            };
            col = col.child(
                column()
                    .pl(px(12.))
                    .border_l_2()
                    .border_color(rgb(LINE))
                    .child(body),
            );
        }
        Some(
            if let Some(uid) = p.uid
                && (can_fold || menu::has_menu(n))
            {
                menu::wire_card(
                    col.id(("section-card", n.ord as usize)),
                    p.deck,
                    uid,
                    n,
                    can_fold,
                )
                .into_any_element()
            } else {
                col.into_any_element()
            },
        )
    }

    // ---- tools ---------------------------------------------------------------------------------------

    /// Whether folding `n` would hide anything more than its preview already does.
    pub(super) fn hides_more(&self, n: &SNode, pv: Preview) -> bool {
        fn walk(
            this: &Conversation,
            n: &SNode,
            pv: Preview,
            shared_diff: bool,
            eval: bool,
        ) -> bool {
            for c in this.snap.kids(n) {
                if blank(&this.snap, c) {
                    continue;
                }
                if (eval && (c.flag("collapsible") || large_json(c)))
                    || (c.kind == "text" && desktop::counts_left_out(&desktop::node_plain(c)))
                {
                    return true;
                }
                match c.kind.as_str() {
                    "tool" | "agent" => {}
                    "diff" if shared_diff => {}
                    k if line_kind(k) || matches!(k, "md" | "text") => {
                        if let Some(prose) = this.prose(c) {
                            if Conversation::prose_omitted(&prose.source, preview_clamp(pv, c)) != 0
                            {
                                return true;
                            }
                        } else if line_kind(k)
                            && let Some(Clamp::Head(k) | Clamp::Tail(k)) = preview_clamp(pv, c)
                        {
                            let lines = match c.kind.as_str() {
                                "diff" => diff_line_count(c),
                                "json" => structured_text(c).map_or(0, |text| line_count(&text)),
                                "ansi" | "rows" if !c.arr("lines").is_empty() => {
                                    c.arr("lines").len()
                                }
                                _ if !c.arr("spans").is_empty() => {
                                    line_count(&desktop::node_plain(c))
                                }
                                _ => line_count(c.text()),
                            };
                            if lines > k {
                                return true;
                            }
                        }
                    }
                    _ => {
                        if walk(this, c, pv, shared_diff, eval) {
                            return true;
                        }
                    }
                }
            }
            false
        }
        let shared = edit_diff_limit(n);
        pv == Preview::None
            || shared.is_some_and(|k| self.edit_diff_rows(n, u32::MAX, k.saturating_add(1)) > k)
            || walk(self, n, pv, shared.is_some(), eval_tool(n))
    }

    pub(super) fn has_shell(&self, n: &SNode) -> bool {
        n.str("command").is_some() && self.snap.find(n, &|c| c.kind == "shell").is_some()
    }

    // Before shell presentation is ready, omp streams the same command as a code block.
    // Neither representation needs the first line repeated as a header target.
    pub(super) fn has_command_body(&self, n: &SNode) -> bool {
        n.str("command").is_some()
            && self
                .snap
                .find(n, &|c| {
                    !c.hidden()
                        && (c.kind == "shell"
                            || c.kind == "code" && c.role() == "omp.tool.bash.command")
                })
                .is_some()
    }

    pub(super) fn progress_of(&self, n: &SNode) -> Option<(usize, usize)> {
        if let Some(list) = self.snap.find(n, &|c| c.kind == "checklist") {
            let c = counts(list.arr("phases"));
            if c.1 > 0 {
                return Some(c);
            }
        }
        let (a, b) = n.str("target")?.split_once('/')?;
        Some((a.trim().parse().ok()?, b.trim().parse().ok()?))
    }

    fn tool(&self, n: &SNode, p: &Pass, f: Flow) -> AnyElement {
        let name = n.str("name").unwrap_or_default();
        let status = n.str("status").unwrap_or("done");
        let running = status == "running";
        let errored = status == "error";
        let title = find_source::tool_title(n);
        let irc = desktop::irc_tool(n.role(), Some(name), n.get("title"));
        let (code, token) = if irc {
            tool_style("irc")
        } else {
            tool_style(name)
        };
        let accent = tint(if errored && !irc { DANGER } else { token });
        let highlighted = irc || matches!(token, BLUE | FILE_ACCENT);
        let compact = f.depth > 0 || n.str("frame") == Some("inline");
        let foldable = n.flag("collapsible");
        let collapsed = foldable && self.collapsed(n);
        let has_body = self.snap.kids(n).any(|c| !blank(&self.snap, c));
        let body_hidden = self.tool_body_hidden(n);
        let show_body = has_body && !body_hidden;
        let grouped = self
            .snap
            .kids(n)
            .any(|c| !blank(&self.snap, c) && matches!(c.kind.as_str(), "agent" | "checklist"));
        let preview = preview_of(n.get("preview"));
        let bash_folded = collapsed && bash_fold(n);
        let can_fold = foldable
            && ((collapsed && body_hidden)
                || (has_body
                    && (grouped
                        || self.hides_more(n, preview)
                        || bash::is_bash(n) && bash::can_fold(self, n, preview))));
        let has_command_body = self.has_command_body(n);
        let identity =
            agent_facts::lone_task_agent(&self.snap, n).map(|agent| self.agent_identity(agent, p));

        let ms = if running {
            n.num("age")
                .map(|a| a + n.changed.elapsed().as_secs_f64() * 1000.0)
        } else {
            n.num("took").or_else(|| n.num("age"))
        };
        let mut meta = String::new();
        for text in n
            .arr("meta")
            .iter()
            .map(prop_value)
            .filter(|s| !s.trim().is_empty())
        {
            if !meta.is_empty() {
                meta.push_str(" · ");
            }
            meta.push_str(&text);
        }
        let progress = self.progress_of(n);
        let title_spans = target_spans(n.arr("title"), "path", &title);
        let title_tip = crate::inventory::tip(&title);
        let mut facts = row().gap(px(5.)).min_w_0().overflow_hidden();
        if !meta.is_empty() {
            facts = facts.child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(11.5))
                    .text_color(rgb(MUTED))
                    .id(("tool-meta", n.ord as usize))
                    .tooltip(crate::inventory::tip(&meta))
                    .child(meta),
            );
        }
        facts = facts
            .children(n.arr("badges").iter().filter_map(|b| {
                let t = b.get("text").and_then(Value::as_str)?;
                Some(
                    pill(
                        clean(t).into_owned(),
                        tone_token(b.get("tone").and_then(Value::as_str)),
                    )
                    .min_w_0()
                    .flex_shrink_1()
                    .truncate(),
                )
            }))
            .when_some(
                n.get("note")
                    .map(prop_value)
                    .filter(|s| !s.trim().is_empty()),
                |r, note| r.child(pill(note, GOLD).min_w_0().flex_shrink_1().truncate()),
            );
        let tile = div()
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .size(px(if compact { 18. } else { 20. }))
            .rounded(px(7.))
            .bg(wash(accent, 0.16))
            .border_1()
            .border_color(wash(accent, 0.42))
            .child(glyph(code, 12.5, accent));
        let head = div()
            .id(("tool-head", n.ord as usize))
            .flex()
            .items_center()
            .gap(px(8.))
            .h(px(if compact { 28. } else { 32. }))
            .when(highlighted, |h| h.bg(wash(accent, 0.08)))
            .pl(px(14.))
            .pr_3()
            .when(can_fold, |h| {
                h.on_navigate(toggler(p, &n.id))
                    .cursor_pointer()
                    .hover(|s| s.bg(wash(rgb(INK), 0.08)))
            })
            .when(
                !can_fold
                    && p.uid.is_some()
                    && n.click().is_some_and(|c| c != "toggle")
                    && !n.flag("disabled"),
                |h| {
                    h.cursor_pointer()
                        .hover(|s| s.bg(wash(rgb(INK), 0.08)))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(self.node_click(n, p, false))
                },
            )
            .when(can_fold, |h| h.child(chevron(!collapsed, rgb(MUTED))))
            .child(tile)
            .child(
                row()
                    .flex_1()
                    .min_w_0()
                    .gap(px(6.))
                    .child(
                        self.match_text_styled(
                            n,
                            0,
                            title,
                            div()
                                .flex_shrink_0()
                                .max_w(relative(0.48))
                                .truncate()
                                .text_size(px(13.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(if highlighted { accent } else { rgb(INK) }),
                            title_spans,
                            p.deck,
                        )
                        .id(("tool-title", n.ord as usize))
                        .map(|title| {
                            if let Some(preview) = self.image_hover(&self.snap, n) {
                                title.tooltip(preview)
                            } else {
                                title.tooltip(title_tip)
                            }
                        }),
                    )
                    .children(if progress.is_none() && identity.is_none() {
                        self.target(n, accent, has_command_body, p)
                    } else {
                        None
                    })
                    .children(identity),
            )
            .when_some(progress, |h, (done, total)| {
                let token = if done == total { TEAL } else { BLUE };
                h.child(
                    row()
                        .min_w_0()
                        .gap_1()
                        .child(pill(format!("{done}/{total}"), token))
                        .when(total > 0, |r| {
                            r.child(
                                bar(done as f32 / total as f32, 44., token)
                                    .flex_shrink_1()
                                    .min_w_0(),
                            )
                        }),
                )
            })
            .when(
                !n.arr("meta").is_empty() || !n.arr("badges").is_empty() || n.get("note").is_some(),
                |h| h.child(facts.max_w(relative(0.22))),
            )
            .when_some(n.num("exit").filter(|c| *c != 0.0), |h, code| {
                h.child(pill(format!("exit {}", code as i64), DANGER))
            })
            .children(menu::hover_actions(self, n, p))
            .child(self.status_view(n, status, ms));

        let stripe = div()
            .absolute()
            .left_0()
            .top_0()
            .bottom_0()
            .w(px(3.))
            .bg(accent);
        let stripe = if running {
            pulse(("stripe", n.ord as usize), stripe)
        } else {
            stripe.into_any_element()
        };

        let fill = if errored || matches!(token, GOLD | TASK_ROSE | BLUE) {
            mixc(rgb(PANEL), accent, if compact { 0.04 } else { 0.07 })
        } else {
            rgb(0x09111d)
        };
        let sep = mixc(rgb(LINE), accent, 0.22);
        let flow = Flow {
            depth: f.depth + 1,
            tool: true,
            surface: Some(fill),
            ..f
        };
        let body = show_body.then(|| {
            let mut col = card_body()
                .gap(px(if bash_folded { 3. } else { 6. }))
                .border_t_1()
                .border_color(sep);
            if let Some(intent) = find_source::tool_intent(n) {
                col = col.child(self.match_text(
                    n,
                    1,
                    intent.into_owned(),
                    div().text_color(rgb(MUTED)).italic(),
                    p.deck,
                ));
            }
            col = if bash_folded && let Some(body) = bash::body(self, n, p) {
                col.child(body)
            } else {
                col.children(self.grouped_children(n, p, flow))
            };
            if can_fold && let Some(limit) = edit_diff_limit(n) {
                let max = if collapsed {
                    usize::MAX
                } else {
                    limit.saturating_add(1)
                };
                let hidden = self.edit_diff_rows(n, u32::MAX, max).saturating_sub(limit);
                if hidden != 0 {
                    col = col.child(more_lines(p, n.ord, &n.id, collapsed.then_some(hidden)));
                }
            }
            col
        });
        column()
            .id(("tool-card", n.ord as usize))
            .relative()
            .w_full()
            .min_w_0()
            .overflow_hidden()
            .rounded_lg()
            .border_1()
            .border_color(if irc {
                accent
            } else {
                mixc(rgb(LINE), accent, if running { 0.5 } else { 0.28 })
            })
            .bg(fill)
            .when(!irc, |card| {
                card.hover(|s| s.border_color(rgb(crate::chrome::HOVER_LINE)))
            })
            .when_some(p.uid, |c, uid| menu::wire_card(c, p.deck, uid, n, can_fold))
            .child(stripe)
            .child(head)
            .children(body)
            .into_any_element()
    }

    /// The primary argument of a tool call, styled by its kind.
    fn target(
        &self,
        n: &SNode,
        accent: Rgba,
        has_command_body: bool,
        p: &Pass,
    ) -> Option<AnyElement> {
        let (kind, plain) = find_source::tool_target(n, has_command_body)?;
        let full = if kind == "command" {
            n.str("command").map(clean).map(|s| s.into_owned())
        } else {
            None
        }
        .or_else(|| n.get("target").map(prop_value))
        .filter(|s| !s.trim().is_empty());
        let mut marks = target_spans(n.arr("target"), kind, &plain);
        let tip = crate::inventory::tip(full.as_deref().unwrap_or(&plain));
        let base = div()
            .id(("tool-target", n.ord as usize))
            .min_w_0()
            .tooltip(tip);
        let chip = |d: Stateful<Div>| {
            d.px(px(7.))
                .py(px(2.))
                .rounded_md()
                .border_1()
                .border_color(wash(accent, 0.3))
                .bg(wash(accent, 0.10))
        };
        if kind == "path" {
            let (dir, _) = split_path(&plain);
            if !dir.is_empty() {
                marks = combine_highlights(
                    vec![(
                        0..dir.len(),
                        HighlightStyle {
                            color: Some(rgb(MUTED).into()),
                            ..Default::default()
                        },
                    )],
                    marks,
                )
                .collect();
            }
            // Keep the unbroken path aligned against the right edge of the
            // clipped space. Shrinking drops directories before the basename.
            let path = self.match_text_styled(
                n,
                2,
                plain,
                div()
                    .flex_none()
                    .whitespace_nowrap()
                    .font_weight(FontWeight::MEDIUM),
                marks,
                p.deck,
            );
            let link = chip(base).text_size(px(12.5)).overflow_hidden().child(
                div()
                    .flex()
                    .min_w_0()
                    .overflow_hidden()
                    .justify_end()
                    .child(path),
            );
            return Some(
                link.when(menu::target_link(n).is_some() && p.uid.is_some(), |d| {
                    d.cursor_pointer()
                        .hover(|s| {
                            s.border_color(rgb(crate::chrome::HOVER_LINE))
                                .bg(wash(accent, 0.2))
                        })
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(local_control(p, &self.snap, n, |d, _, id, cx| {
                            if let Some(url) = d.live.snap.get(id).and_then(menu::target_link) {
                                crate::links::open(url, cx);
                            }
                        }))
                })
                .into_any_element(),
            );
        }
        let body = |line| self.match_text_styled(n, 2, plain, line, marks, p.deck);
        Some(match kind {
            "command" => base
                .flex()
                .items_center()
                .gap(px(6.))
                .overflow_hidden()
                .font_family(output_family())
                .text_size(px(12.))
                .child(div().flex_none().text_color(tint(TEAL)).child("$"))
                .child(body(div().min_w_0().truncate()))
                .into_any_element(),
            "pattern" | "query" => chip(base)
                .font_family(output_family())
                .text_size(px(12.))
                .text_color(accent)
                .child(body(div().min_w_0().truncate()))
                .into_any_element(),
            _ => base
                .text_size(px(12.5))
                .child(body(div().min_w_0().truncate()))
                .into_any_element(),
        })
    }

    fn status_view(&self, n: &SNode, status: &str, ms: Option<f64>) -> AnyElement {
        let (code, token, label) = match status {
            "running" => ("\u{e345}", BLUE, "running"),
            "pending" => ("\u{e076}", GOLD, "pending"),
            "error" => ("\u{e084}", DANGER, "error"),
            "cancelled" => ("\u{e051}", MUTED, "cancelled"),
            _ if n.flag("expired") => ("\u{e076}", MUTED, "timed out"),
            _ => ("\u{e06c}", TEAL, ""),
        };
        let c = tint(token);
        let mark = glyph(code, 13., c);
        let mark = if status == "running" {
            pulse(("status", n.ord as usize), mark)
        } else {
            mark.into_any_element()
        };
        row()
            .flex_none()
            .gap(px(6.))
            .text_size(px(11.5))
            .when(!label.is_empty(), |r| {
                r.child(div().text_color(c).child(label))
            })
            .when_some(ms, |r, ms| {
                r.child(div().text_color(rgb(MUTED)).child(fmt_ms(ms)))
            })
            .child(mark)
            .into_any_element()
    }

    // ---- subagents -------------------------------------------------------------------------------------

    fn agent_stream<'a>(
        &self,
        agent: &SNode,
        blocks: impl Iterator<Item = &'a SNode>,
        p: &Pass,
        flow: Flow,
    ) -> Option<AnyElement> {
        let live = agent.str("status") == Some("running");
        let accent = if live { TASK_ROSE } else { MUTED };
        let mut stream = column()
            .w_full()
            .min_w_0()
            .rounded_md()
            .border_1()
            .border_color(mixc(rgb(LINE), rgb(accent), 0.3))
            .bg(wash(rgb(accent), 0.04))
            .child(
                row()
                    .gap_1p5()
                    .px_2()
                    .py_1()
                    .border_b_1()
                    .border_color(rgb(LINE))
                    .text_size(px(11.5))
                    .text_color(rgb(accent))
                    .font_weight(FontWeight::SEMIBOLD)
                    .when(live, |r| r.child(spinner(("stream", agent.ord as usize))))
                    .child(if live {
                        "Live agent output"
                    } else {
                        "Agent output"
                    }),
            );
        let mut visible = false;
        for block in blocks {
            visible = true;
            if block.role() == "omp.agent.out" {
                stream = stream.child(
                    card_body()
                        .gap(px(2.))
                        .font_family(output_family())
                        .text_size(px(MONO_SIZE))
                        .bg(rgb(0x0b1523))
                        .children(self.snap.kids(block).filter_map(|c| self.node(c, p, flow))),
                );
                continue;
            }
            for event in self.snap.kids(block).filter(|c| !blank(&self.snap, c)) {
                if event.role() != "omp.agent.ev" {
                    stream = stream.children(self.node(event, p, flow));
                    continue;
                }
                let (symbol, color) = match event.str("state") {
                    Some("ok") => ("\u{e06c}", TEAL),
                    Some("err") => ("\u{e084}", DANGER),
                    Some("run") => ("\u{e345}", BLUE),
                    _ => ("\u{e076}", MUTED),
                };
                let mut line = row()
                    .min_w_0()
                    .px_2()
                    .py_1()
                    .gap_2()
                    .text_size(px(12.5))
                    .child(glyph(symbol, 13., rgb(color)));
                for (i, child) in self.snap.kids(event).enumerate() {
                    if child.hidden() {
                        continue;
                    }
                    if i == 0 && child.kind == "text" {
                        let tool = div()
                            .font_family(output_family())
                            .text_size(px(11.5))
                            .text_color(rgb(BLUE))
                            .px_1()
                            .rounded_sm()
                            .bg(wash(rgb(BLUE), 0.1));
                        line = line.child(self.selectable(child, tool, p).0);
                    } else if child.kind == "elapsed" {
                        line = line.children(self.node(
                            child,
                            p,
                            Flow {
                                tool: false,
                                ..flow
                            },
                        ));
                    } else if let Some(text) = self.node(child, p, flow) {
                        line = line.child(div().flex_1().min_w_0().child(text));
                    }
                }
                stream = stream.child(line);
            }
        }
        visible.then(|| stream.into_any_element())
    }
    fn agent(&self, n: &SNode, p: &Pass, f: Flow) -> AnyElement {
        let status = n.str("status").unwrap_or("pending");
        let running = status == "running";
        let (code, token, label) = match status {
            "running" => ("\u{e345}", BLUE, "running"),
            "done" => ("\u{e06c}", TEAL, "done"),
            "failed" => ("\u{e084}", DANGER, "failed"),
            "aborted" => ("\u{e051}", MUTED, "aborted"),
            "parked" => ("\u{e12e}", MUTED, "parked"),
            "idle" => ("\u{e076}", MUTED, "idle"),
            _ => ("\u{e076}", GOLD, "pending"),
        };
        let accent = tint(if status == "failed" {
            DANGER
        } else {
            TASK_ROSE
        });
        let sc = tint(token);
        let foldable = n.flag("collapsible");
        let collapsed = foldable && self.collapsed(n);
        let has_body = self.snap.kids(n).any(|c| !blank(&self.snap, c));
        let can_fold = foldable && has_body;
        let indent = n.num("depth").unwrap_or(0.).clamp(0., 4.) as f32 * 14.;
        let identity = self.agent_identity(n, p);
        let task = n
            .get("task")
            .filter(|_| collapsed || !has_assignment(&self.snap, n))
            .map(prop_value)
            .filter(|s| !s.trim().is_empty());
        let facts = n.obj("stats");
        let stats = facts.map(agent_facts::stats_line).filter(|s| !s.is_empty());
        let ms = facts.and_then(|stats| agent_facts::clock(stats, running));
        let progress = facts
            .filter(|_| running)
            .and_then(|s| s.get("done"))
            .and_then(Value::as_f64)
            .map(|done| done.clamp(0., 1.) as f32);
        let tool = running.then(|| agent_facts::current_tool(n)).flatten();
        let retry = agent_facts::retry(n);
        let head = div()
            .id(("agent-head", n.ord as usize))
            .flex()
            .items_center()
            .gap(px(8.))
            .h(px(30.))
            .pl(px(14.))
            .pr_3()
            .when(can_fold, |h| {
                h.on_navigate(toggler(p, &n.id))
                    .cursor_pointer()
                    .hover(|s| s.bg(wash(rgb(INK), 0.08)))
            })
            .when(can_fold, |h| h.child(chevron(!collapsed, rgb(MUTED))))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(22.))
                    .rounded(px(7.))
                    .bg(wash(accent, 0.16))
                    .border_1()
                    .border_color(wash(accent, 0.42))
                    .child(glyph("\u{e1bb}", 12.5, accent)),
            )
            .child(identity)
            .child(div().flex_1())
            .children(menu::hover_actions(self, n, p))
            .when(!n.arr("badges").is_empty(), |h| {
                h.child(
                    row()
                        .min_w_0()
                        .max_w(relative(0.18))
                        .gap_1()
                        .overflow_hidden()
                        .children(n.arr("badges").iter().filter_map(|b| {
                            let t = b.get("text").and_then(Value::as_str)?;
                            Some(
                                pill(
                                    clean(t).into_owned(),
                                    tone_token(b.get("tone").and_then(Value::as_str)),
                                )
                                .flex_shrink_1()
                                .min_w_0()
                                .truncate(),
                            )
                        })),
                )
            })
            .child(
                row()
                    .flex_none()
                    .gap(px(6.))
                    .text_size(px(11.5))
                    .child(div().text_color(sc).child(label))
                    .when_some(ms, |r, ms| {
                        r.child(agent_facts::elapsed(
                            n,
                            div().text_color(rgb(MUTED)),
                            ms,
                            running,
                        ))
                    })
                    .child(if running {
                        pulse(("agent-status", n.ord as usize), glyph(code, 13., sc))
                    } else {
                        glyph(code, 13., sc).into_any_element()
                    }),
            );
        let flow = Flow {
            depth: f.depth + 1,
            tool: true,
            surface: Some(rgb(PANEL)),
            ..f
        };
        let detail = task.is_some()
            || stats.is_some()
            || tool.is_some()
            || progress.is_some()
            || retry.is_some();
        let body = (has_body && !collapsed).then(|| {
            let col =
                card_body()
                    .gap(px(8.))
                    .border_t_1()
                    .border_color(mixc(rgb(LINE), accent, 0.22));
            col.children(self.grouped_children(n, p, flow))
        });
        column()
            .id(("agent-card", n.ord as usize))
            .relative()
            .w_full()
            .min_w_0()
            .ml(px(indent))
            .overflow_hidden()
            .rounded_lg()
            .border_1()
            .border_color(mixc(rgb(LINE), accent, if running { 0.5 } else { 0.28 }))
            .bg(rgb(PANEL))
            .hover(|s| s.border_color(rgb(crate::chrome::HOVER_LINE)))
            .when_some(p.uid, |c, uid| menu::wire_card(c, p.deck, uid, n, can_fold))
            .child(
                div()
                    .absolute()
                    .left_0()
                    .top_0()
                    .bottom_0()
                    .w(px(3.))
                    .bg(accent),
            )
            .child(head)
            .when(detail, |c| {
                c.child(
                    column()
                        .gap(px(2.))
                        .pl(px(14.))
                        .pr_3()
                        .pb(px(8.))
                        .when_some(task, |c, t| {
                            c.child(
                                self.match_text(
                                    n,
                                    1,
                                    t,
                                    div()
                                        .text_size(px(12.5))
                                        .text_color(rgb(MUTED))
                                        .when(collapsed && !self.finder.borrow().painting(), |d| {
                                            d.line_clamp(2)
                                        }),
                                    p.deck,
                                ),
                            )
                        })
                        .children(tool)
                        .when_some(stats, |c, s| {
                            c.child(div().text_size(px(11.5)).text_color(rgb(MUTED)).child(s))
                        })
                        .when_some(progress, |c, fraction| {
                            c.child(
                                row()
                                    .gap_2()
                                    .child(bar(fraction, 170., BLUE).max_w(relative(0.65)))
                                    .child(crate::chrome::label(format!(
                                        "{:.0}%",
                                        fraction * 100.
                                    ))),
                            )
                        })
                        .children(retry),
                )
            })
            .children(body)
            .into_any_element()
    }

    // ---- todo lists --------------------------------------------------------------------------------------

    fn checklist(&self, n: &SNode, p: &Pass) -> Option<AnyElement> {
        let phases = n.arr("phases");
        let (closed, total) = counts(phases);
        match n.str("mode") {
            Some("hud") => {
                if total == 0 {
                    return None;
                }
                let expanded = self.expanded_blocks.contains(&n.id);
                let fraction = closed as f32 / total as f32;
                let accent = if closed == total { TEAL } else { BLUE };
                let current = current_item(phases)
                    .and_then(|item| item.get("text"))
                    .map(prop_value)
                    .filter(|text| !text.trim().is_empty());
                let hud = row()
                    .id(("checklist-hud", n.ord as usize))
                    .self_start()
                    .min_w_0()
                    .max_w_full()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .border_1()
                    .border_color(wash(tint(accent), 0.45))
                    .rounded_md()
                    .bg(button_face(PANEL))
                    .when(p.uid.is_some(), |r| r.cursor_pointer().hover(lift))
                    .child(progress_ring(fraction, tint(accent)))
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("Todo {closed}/{total}")),
                    )
                    .when_some(current, |r, text| {
                        r.child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.))
                                .text_color(rgb(MUTED))
                                .child(text),
                        )
                    })
                    .when(p.uid.is_some(), |r| r.child(chevron(expanded, rgb(MUTED))))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(local_control(p, &self.snap, n, |d, uid, id, cx| {
                        d.desktop.chat_event(
                            uid,
                            desktop::chat_events::activate(&d.live.snap.sf, id, "hud"),
                        );
                        toggle_expanded(d, id, cx);
                    }));
                Some(
                    column()
                        .gap_2()
                        .child(hud)
                        .when(expanded, |r| {
                            r.child(
                                column()
                                    .p_2()
                                    .rounded_md()
                                    .border_1()
                                    .border_color(rgb(LINE))
                                    .bg(rgb(PANEL))
                                    .child(self.checklist_full(n, p, false)),
                            )
                        })
                        .into_any_element(),
                )
            }
            Some("reminder") => {
                let open: Vec<&Value> = phases
                    .iter()
                    .flat_map(phase_items)
                    .filter(|it| !matches!(item_status(it), "done" | "dropped"))
                    .collect();
                if open.is_empty() {
                    return None;
                }
                let gold = tint(GOLD);
                Some(
                    column()
                        .w_full()
                        .gap(px(5.))
                        .px_3()
                        .py(px(8.))
                        .rounded_lg()
                        .border_1()
                        .border_color(wash(gold, 0.5))
                        .bg(wash(gold, 0.07))
                        .child(
                            row().gap(px(6.)).child(glyph("\u{e193}", 13., gold)).child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(gold)
                                    .child(format!(
                                        "{} incomplete {}",
                                        open.len(),
                                        if open.len() == 1 { "todo" } else { "todos" }
                                    )),
                            ),
                        )
                        .children(
                            open.into_iter()
                                .enumerate()
                                .map(|(i, it)| self.todo_item(it, i, false)),
                        )
                        .into_any_element(),
                )
            }
            _ => {
                if total == 0 {
                    return None;
                }
                let running = self
                    .snap
                    .parent_of(&n.id)
                    .is_some_and(|t| t.kind == "tool" && t.str("status") == Some("running"));
                Some(self.checklist_full(n, p, running).into_any_element())
            }
        }
    }

    fn checklist_full(&self, n: &SNode, p: &Pass, running: bool) -> Stateful<Div> {
        let phases = n.arr("phases");
        let multi = phases.len() > 1;
        column()
            .id(("checklist-full", n.ord as usize))
            .w_full()
            .gap(px(10.))
            .children(phases.iter().enumerate().map(|(i, ph)| {
                let title = ph
                    .get("title")
                    .map(prop_value)
                    .filter(|t| !t.trim().is_empty());
                let titled = multi || title.as_deref().is_some_and(|t| t != "Tasks");
                let default_open =
                    !titled || ph.get("collapsed").and_then(Value::as_bool) != Some(true);
                let flipped = self.phases.iter().any(|(id, k)| *id == n.id && *k == i);
                let open = !titled || default_open != flipped;
                let (c, t) = counts(std::slice::from_ref(ph));
                let accent = if c == t && t > 0 { TEAL } else { BLUE };
                column()
                    .id(("phase", i))
                    .gap_1()
                    .when(titled, |b| {
                        b.child(
                            row()
                                .id("phase-toggle")
                                .gap(px(7.))
                                .px_1()
                                .py(px(2.))
                                .rounded_sm()
                                .when(p.uid.is_some(), |r| {
                                    r.cursor_pointer()
                                        .hover(|s| s.bg(crate::chrome::hover_wash()))
                                })
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(local_control(p, &self.snap, n, move |d, _, id, cx| {
                                    d.live.flip_phase(id, i);
                                    cx.notify();
                                }))
                                .child(chevron(open, rgb(MUTED)))
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(BODY_SIZE))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(title.unwrap_or_else(|| format!("Phase {}", i + 1))),
                                )
                                .child(pill(format!("{c}/{t}"), accent))
                                .when(t > 0, |r| r.child(bar(c as f32 / t as f32, 46., accent))),
                        )
                    })
                    .when(open, |b| {
                        b.child(
                            column()
                                .gap(px(6.))
                                .when(titled, |c| c.pl(px(18.)))
                                .children(
                                    phase_items(ph)
                                        .iter()
                                        .enumerate()
                                        .map(|(i, it)| self.todo_item(it, i, running)),
                                ),
                        )
                    })
            }))
    }

    fn todo_item(&self, it: &Value, index: usize, live: bool) -> Div {
        let status = item_status(it);
        let text = it.get("text").map(prop_value).unwrap_or_default();
        let note = it
            .get("note")
            .map(prop_value)
            .filter(|s| !s.trim().is_empty());
        let (token, strike) = match status {
            "done" => (MUTED, true),
            "dropped" => (MUTED, true),
            "active" => (BLUE, false),
            "blocked" => (GOLD, false),
            _ => (INK, false),
        };
        let mark: AnyElement = match status {
            "done" => {
                let c = tint(TEAL);
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(17.))
                    .rounded_full()
                    .bg(wash(c, 0.2))
                    .border_1()
                    .border_color(wash(c, 0.6))
                    .child(glyph("\u{e06c}", 10., c))
                    .into_any_element()
            }
            "active" => {
                let ring = progress_ring(0.5, tint(BLUE));
                if live {
                    pulse(("todo-active", index), ring)
                } else {
                    ring.into_any_element()
                }
            }
            "blocked" => div()
                .flex()
                .items_center()
                .justify_center()
                .size(px(17.))
                .child(glyph("\u{e193}", 14., tint(GOLD)))
                .into_any_element(),
            "dropped" => div()
                .flex()
                .items_center()
                .justify_center()
                .size(px(17.))
                .child(glyph("\u{e11c}", 14., rgb(MUTED)))
                .into_any_element(),
            _ => div()
                .size(px(17.))
                .rounded_full()
                .border_1()
                .border_color(wash(rgb(MUTED), 0.7))
                .into_any_element(),
        };
        let color = tint(token);
        row()
            .items_start()
            .gap(px(9.))
            .child(div().flex_none().mt(px(1.)).child(mark))
            .child(
                column()
                    .min_w_0()
                    .flex_1()
                    .gap(px(1.))
                    .child(
                        div()
                            .text_size(px(BODY_SIZE))
                            .line_height(px(19.))
                            .text_color(color)
                            .when(status == "active", |d| d.font_weight(FontWeight::MEDIUM))
                            .when(strike, |d| d.line_through())
                            .child(rich_markdown::inline(&text)),
                    )
                    .when_some(note, |c, note| {
                        c.child(
                            div()
                                .text_size(px(12.))
                                .text_color(if status == "blocked" {
                                    tint(GOLD)
                                } else {
                                    rgb(MUTED)
                                })
                                .child(rich_markdown::inline(&note)),
                        )
                    }),
            )
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use deck_tsp::{
        mirror::Mirror,
        stream::{Verb, encode_message},
    };
    use serde_json::json;
    use std::prelude::v1::test;
    use std::time::Instant;

    pub(in crate::live) fn conversation(ops: Value) -> Conversation {
        let now = Instant::now();
        let mut mirror = Mirror::new();
        mirror.feed(
            &encode_message(
                Verb::Open,
                &[],
                br#"{"id":"s","mode":"inline","role":"omp.session"}"#,
            ),
            now,
        );
        let mut frame =
            json!({"sf":"s","s":1,"ops":[["add","main","s",null,{"id":"main","k":"col"}]]});
        frame["ops"]
            .as_array_mut()
            .unwrap()
            .extend(ops.as_array().unwrap().iter().cloned());
        mirror.feed(
            &encode_message(Verb::Frame, &[], &serde_json::to_vec(&frame).unwrap()),
            now,
        );
        let mut live = Conversation::default();
        let doc = mirror.document();
        live.snap.sync(doc, doc.revision(), 0);
        live
    }

    #[test]
    fn a_call_is_found_by_its_card_or_by_when_its_reads_returned() {
        let live = conversation(json!([
            ["add","r1","main",null,{"id":"r1","k":"tool","p":{"name":"read","at":10_000}}],
            ["add","b1","main",null,{"id":"b1","k":"tool","p":{"name":"bash","key":"c1","at":12_000}}],
            ["add","r2","main",null,{"id":"r2","k":"tool","p":{"name":"read","at":20_000}}],
            ["add","b2","main",null,{"id":"b2","k":"tool","p":{"name":"bash","key":"c2","at":22_000}}]
        ]));
        let card = |id: &str, tool: &str, end: Option<u64>| {
            let call = desktop::fleet::Call {
                id: id.into(),
                tool: tool.into(),
                end: end.map(|ms| std::time::UNIX_EPOCH + std::time::Duration::from_millis(ms)),
            };
            find_source::card_of(&live.snap, &call).map(|n| n.id.as_str())
        };
        assert_eq!(card("c1", "bash", None), Some("b1"));
        assert_eq!(card("gone", "bash", Some(22_000)), None);
        // Written to the file just before its neighbour, which the card is dated by.
        assert_eq!(card("x", "read", Some(9_990)), Some("r1"));
        // One the first card took up later.
        assert_eq!(card("x", "read", Some(15_000)), Some("r1"));
        assert_eq!(card("x", "read", Some(20_010)), Some("r2"));
        assert_eq!(card("x", "read", None), Some("r2"));
        assert_eq!(card("x", "read", Some(2_000)), None);
    }

    #[test]
    fn task_head_names_only_a_single_agent() {
        let live = conversation(json!([
            ["add","one","main",null,{"id":"one","k":"tool","p":{"role":"omp.tool.task","name":"task"}}],
            ["add","a","one",null,{"id":"a","k":"agent","p":{"name":"reviewer"}}],
            ["add","two","main",null,{"id":"two","k":"tool","p":{"role":"omp.tool.task","name":"task"}}],
            ["add","b","two",null,{"id":"b","k":"agent","p":{"name":"implementer"}}],
            ["add","c","two",null,{"id":"c","k":"agent","p":{"name":"reviewer"}}]
        ]));
        let get = |id| live.snap.get(id).unwrap();
        assert_eq!(
            agent_facts::lone_task_agent(&live.snap, get("one")).map(|n| n.id.as_str()),
            Some("a")
        );
        assert!(agent_facts::lone_task_agent(&live.snap, get("two")).is_none());
    }

    #[test]
    fn streaming_bash_header_only_falls_back_to_commands_without_a_body() {
        let live = conversation(json!([
            ["add","bash","main",null,{"id":"bash","k":"tool","p":{"name":"bash","command":"echo first\npwd"},
                "c":[{"id":"run","k":"col","c":[{"id":"cmd","k":"code",
                    "p":{"role":"omp.tool.bash.command","text":"echo first"}}]}]}],
            ["add","bare","main",null,{"id":"bare","k":"tool","p":{"name":"bash","command":"echo first\npwd"}}],
            ["add","named","main",null,{"id":"named","k":"tool","p":{"name":"bash","target":"Check build","command":"cargo check"},
                "c":[{"id":"sh","k":"shell"}]}]
        ]));
        let target = |id: &str| {
            let n = live.snap.get(id).unwrap();
            find_source::tool_target(n, live.has_command_body(n)).map(|(_, text)| text)
        };
        assert_eq!(target("bash"), None);
        assert_eq!(target("bare").as_deref(), Some("echo first"));
        assert_eq!(target("named").as_deref(), Some("Check build"));
    }

    #[test]
    fn non_eval_preview_detects_omissions_but_not_a_short_result() {
        let live = conversation(json!([
            ["add","find","main",null,{"id":"find","k":"tool","p":{"name":"find","preview":"children"}}],
            ["add","more","find",null,{"id":"more","k":"text","p":{"text":"+3 more files"}}],
            ["add","head","main",null,{"id":"head","k":"tool","p":{"name":"bash","preview":{"lines":1}}}],
            ["add","out","head",null,{"id":"out","k":"pre","p":{"text":"first\nsecond"}}],
            ["add","tail","main",null,{"id":"tail","k":"tool","p":{"name":"bash","preview":{"tail":2}}}],
            ["add","short","tail",null,{"id":"short","k":"pre","p":{"text":"one\ntwo"}}]
        ]));
        let hides = |id| {
            let n = live.snap.get(id).unwrap();
            live.hides_more(n, preview_of(n.get("preview")))
        };
        assert!(hides("find"));
        assert!(hides("head"));
        assert!(!hides("tail"));
    }

    #[test]
    fn checklist_hud_prefers_running_work_in_a_later_phase() {
        let phases = json!([
            {"items":[{"status":"pending","text":"next"},{"status":"dropped","text":"old"}]},
            {"items":[{"status":"active","text":"now"},{"status":"done","text":"finished"}]}
        ]);
        let phases = phases.as_array().unwrap();
        assert_eq!(
            current_item(phases)
                .and_then(|item| item.get("text"))
                .and_then(Value::as_str),
            Some("now")
        );
        assert_eq!(counts(phases), (2, 4));
    }

    #[test]
    fn semantic_target_ranges_stay_on_their_words_after_fitting() {
        let target = json!([{"t":"  café", "s":"strong"},{"t":"\n\tnom", "s":"em"}]);
        let shown = "\"café nom\"";
        let marks = target_spans(target.as_array().unwrap(), "pattern", shown);
        assert_eq!(
            (&shown[marks[0].0.clone()], marks[0].1.font_weight),
            ("café", Some(FontWeight::SEMIBOLD))
        );
        assert_eq!(
            (&shown[marks[1].0.clone()], marks[1].1.font_style),
            ("nom", Some(FontStyle::Italic))
        );
        assert_eq!(
            split_path("C:\\src\\utility.rs:7"),
            ("C:\\src\\", "utility.rs:7")
        );
        assert_eq!(
            split_path("/src/long/utility.rs:7"),
            ("/src/long/", "utility.rs:7")
        );
    }
}
