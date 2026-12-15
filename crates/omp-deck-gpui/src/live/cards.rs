//! The transcript's blocks: user bubbles, assistant text, and one semantic card per tool kind
//! (todo lists, file writes, shell runs, searches, subagents, thinking). Everything is drawn from
//! the borrowed TSP props; nothing here copies a message body.
use super::{text::*, *};
use desktop::prop_value;
use serde_json::Value;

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
}

// ---- small pieces ------------------------------------------------------------------------------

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
    let c = tint(token);
    div()
        .flex_none()
        .px(px(6.))
        .py(px(1.))
        .rounded(px(5.))
        .border_1()
        .border_color(wash(c, 0.38))
        .bg(wash(c, 0.14))
        .text_color(c)
        .text_size(px(11.))
        .font_weight(FontWeight::MEDIUM)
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

fn fmt_ms(ms: f64) -> String {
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
        format!("{}", n as i64)
    }
}

fn split_path(p: &str) -> (&str, &str) {
    match p.rfind('/') {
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
    let id = id.to_owned();
    move |_, _, cx| {
        deck.update(cx, |d, cx| d.chat_toggle(uid, &id, cx));
    }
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
        .hover(|s| crate::chrome::lift(s).bg(rgb(SELECT)).text_color(rgb(INK)))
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
        // The first answer of a turn carries the byline; later segments after tools do not.
        let first_answer = || {
            self.rows[..i]
                .iter()
                .rev()
                .filter_map(|(id, _)| self.snap.get(id))
                .find(|r| r.role() == "omp.user" || r.role() == "omp.assistant")
                .is_none_or(|r| r.role() == "omp.user")
        };
        let user = n.kind == "card" && n.role() == "omp.user";
        let assistant = n.kind == "col" && n.role() == "omp.assistant";
        let body = if user {
            self.user(n, &p)
        } else if assistant {
            self.assistant(n, &p, first_answer())
        } else {
            self.node(n, &p, Flow::default())
                .unwrap_or_else(|| div().into_any_element())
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

    fn assistant(&self, n: &SNode, p: &Pass, byline: bool) -> AnyElement {
        let mut col = column().w_full().gap(px(8.));
        if byline {
            let model = self
                .bylines
                .borrow_mut()
                .entry(n.id.clone())
                .or_insert_with(|| self.model_name().unwrap_or_default())
                .clone();
            let teal = tint(TEAL);
            col = col.child(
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
            );
        }
        col.children(self.grouped_children(n, p, Flow::default()))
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
                let head = explorer::tool_group(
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

    /// The footer under an answer: copy button and the turn's numbers, without the separator dot.
    fn usage(&self, n: &SNode, p: &Pass) -> Option<AnyElement> {
        let mut acts = Vec::new();
        let mut label = String::new();
        for c in self.snap.kids(n) {
            if c.kind == "icon" && c.click().is_some() {
                acts.push(self.icon_button(c, p));
            } else if c.kind == "text" {
                let t = desktop::node_plain(c);
                if !t.trim().is_empty() && t.trim() != "·" {
                    if !label.is_empty() {
                        label.push_str(" · ");
                    }
                    label.push_str(t.trim());
                }
            }
        }
        if acts.is_empty() && label.is_empty() {
            return None;
        }
        Some(
            row()
                .gap(px(4.))
                .pt(px(2.))
                .children(acts)
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(11.5))
                        .text_color(rgb(MUTED))
                        .child(label),
                )
                .into_any_element(),
        )
    }

    fn icon_button(&self, n: &SNode, p: &Pass) -> AnyElement {
        let name = n.str("name").unwrap_or_default();
        let code = desktop::chat_glyph(match name {
            "icon.git" => "git-branch",
            "tool.bash" => "terminal",
            other => other,
        });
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
            .hover(|s| crate::chrome::lift(s).bg(rgb(SELECT)).text_color(rgb(INK)))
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
        let body = if let Some((caption, tone)) = side::note_kind(n) {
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
                "list"
                    if n.role() == "omp.ask.options"
                        && self.snap.kids(n).all(|c| c.kind == "item") =>
                {
                    Some(
                        p.deck
                            .read(p.cx)
                            .remote_list_for(self, p.uid, &self.snap, n, p.deck.downgrade())
                            .into_any_element(),
                    )
                }
                "checklist" => self.checklist(n, p),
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
                        tile = tile
                            .cursor_pointer()
                            .hover(|s| lift(s).bg(rgb(SELECT)))
                            .on_click(move |_, _, cx| {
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
                "shell" => self.command_block(n, p),
                _ => self.generic(n, p, f),
            }
        }?;
        if let Some(uid) = p.uid
            && !matches!(n.kind.as_str(), "tool" | "agent" | "section")
            && (menu::has_menu(n) || n.flag("collapsible") || n.click() == Some("toggle"))
        {
            let controls = menu::hover_actions(self, n, p);
            let card = column()
                .id(("chat-card-surface", n.ord as usize))
                .w_full()
                .children(controls.map(|actions| row().justify_end().child(actions)))
                .child(body);
            Some(menu::wire_card(card, p.deck, uid, n, collapsible(n)).into_any_element())
        } else {
            Some(body)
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
                    card.child(if content.kind == "md" {
                        self.semantic_markdown(content, body, p)
                    } else {
                        self.selectable(content, body, p).0
                    })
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
        Some(
            div()
                .w_full()
                .flex()
                .gap(px(8.))
                .px_3()
                .py(px(6.))
                .rounded_md()
                .bg(rgb(0x09111d))
                .border_1()
                .border_color(wash(rgb(LINE), 0.8))
                .font_family("JetBrains Mono")
                .text_size(px(12.5))
                .line_height(px(19.))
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
                        .font_family("JetBrains Mono")
                        .text_size(px(12.5))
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

    fn generic(&self, n: &SNode, p: &Pass, f: Flow) -> Option<AnyElement> {
        let mut parts: Vec<AnyElement> = Vec::new();
        let question = matches!(
            n.role(),
            "omp.ask.fold" | "omp.ask.well" | "omp.ask.well.multi"
        ) && n.click().is_some();
        if let Some(action) = n.click().filter(|_| n.kind != "image" && !question) {
            let id = n.id.clone();
            let name = (n.role() == "omp.wait.agent" && action.starts_with("fleet.open="))
                .then_some("Open transcript in Agents")
                .or_else(|| n.str("label"))
                .or_else(|| n.str("title"))
                .or_else(|| n.str("text"))
                .filter(|s| !s.is_empty())
                .unwrap_or(action);
            let target = p.deck.clone();
            let stamp = n.gen_;
            let uid = p.uid;
            let toggle = action == "toggle";
            let collapsed = toggle && self.collapsed(n);
            let key = ("chat-action", n.ord as usize);
            let b = if action.starts_with("tray.kill=")
                || action.starts_with("tray.stop=")
                || n.str("variant") == Some("danger")
            {
                toned_button(key, DANGER)
            } else {
                raised_button(key)
            }
            .when(toggle, |b| b.child(chevron(!collapsed, rgb(MUTED))))
            .child(name.to_owned())
            .on_click(move |e, w, cx| {
                cx.stop_propagation();
                target.update(cx, |d, cx| {
                    if uid == d.desktop.active() {
                        d.return_to_omp(e, w, cx);
                        d.chat_click(uid, &id, stamp, cx);
                    }
                });
            })
            .into_any_element();
            if n.kind == "button" || collapsed {
                return Some(b);
            }
            parts.push(b);
        }
        if n.kind == "image"
            && let Some(id) = n.str("blob")
            && let Some(image) = self.surface_image(&self.snap, id)
        {
            let target = p.deck.clone();
            parts.push(
                div()
                    .id(("zoom", n.ord as usize))
                    .cursor_pointer()
                    .self_start()
                    .rounded_lg()
                    .overflow_hidden()
                    .border_1()
                    .border_color(rgb(LINE))
                    .child(
                        img(image.clone())
                            .object_fit(ObjectFit::Contain)
                            .h(px(220.))
                            .max_w_full(),
                    )
                    .on_click(move |_, _, cx| {
                        target.update(cx, |d, cx| {
                            d.live.zoom = Some(image.clone());
                            cx.notify();
                        })
                    })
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
        for c in self.snap.kids(n) {
            if let Some(e) = self.node(c, p, f) {
                parts.push(e);
            }
        }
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
                    .hover(|s| crate::chrome::lift(s).bg(rgb(SELECT)))
                    .children(parts)
                    .on_click(move |e, w, cx| {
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
        let mono = line_kind(&n.kind);
        let mut line = div().whitespace_normal().min_w_0();
        if mono {
            line = line
                .font_family("JetBrains Mono")
                .text_size(px(12.5))
                .line_height(px(19.));
        } else {
            line = line.line_height(rems(if f.dim { 1.4 } else { 1.5 }));
            if f.dim {
                line = line.text_size(px(13.)).text_color(rgb(MUTED)).italic();
            } else if matches!(n.kind.as_str(), "md") {
                line = line.text_size(rems(1.));
            }
        }
        match n.tone() {
            Some("danger" | "error") => line = line.text_color(rgb(DANGER)),
            Some("success") => line = line.text_color(rgb(TEAL)),
            Some("warning") => line = line.text_color(rgb(GOLD)),
            Some("muted" | "dim") => line = line.text_color(rgb(MUTED)).text_size(px(12.)),
            _ => {}
        }
        if n.kind == "md" {
            let body = self.semantic_markdown(n, line, p);
            if f.tool
                && self
                    .tool_of(n)
                    .is_some_and(|tool| tool.str("name") == Some("read"))
            {
                return column()
                    .rounded_md()
                    .bg(output_fill())
                    .p_2()
                    .child(body)
                    .into_any_element();
            }
            return body.into_any_element();
        }
        if !mono {
            return self.selectable(n, line, p).0.into_any_element();
        }
        let scroll = n.get("wrap") == Some(&Value::Bool(false));
        let line = if scroll {
            line.whitespace_nowrap()
        } else {
            line
        };
        let owner = self.tool_of(n);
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
            Some(block_control(n.ord).child(if expanded { "Hide JSON" } else { "Show JSON" }))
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
                Some(full_text(node).into_owned())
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
        let body = div().px_3().py(px(if eval { 3. } else { 7. }));
        let body = if scroll {
            body.child(
                div()
                    .id(("scroll", n.ord as usize))
                    .overflow_x_scroll()
                    .child(line),
            )
        } else {
            body.child(line)
        };
        let shaded = match n.kind.as_str() {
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
            // A run can alternate many short prints and JSON views. Don't spend
            // a whole extra line on Copy for every fragment.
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
        for c in self.snap.kids(n) {
            if let Some(e) = self.node(c, p, f) {
                body.push(e);
            }
        }
        if body.is_empty() {
            return self.generic(n, p, f);
        }
        let gold = tint(GOLD);
        Some(
            column()
                .w_full()
                .gap(px(6.))
                .px_3()
                .py(px(8.))
                .rounded_lg()
                .border_1()
                .border_color(if irc { gold } else { rgb(LINE) })
                .bg(if irc { wash(gold, 0.06) } else { rgb(PANEL) })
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
        if foldable {
            head = div()
                .id(("fold", n.ord as usize))
                .py(px(2.))
                .when(can_fold, |d| d.cursor_pointer())
                .on_navigate(toggler(p, &n.id))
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
            col = col.child(
                column()
                    .gap(px(6.))
                    .pl(px(12.))
                    .border_l_2()
                    .border_color(rgb(LINE))
                    .children(shown),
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
                if eval
                    && (c.flag("collapsible")
                        || (c.kind == "json" && c.get("preview").is_none())
                        || (c.kind == "text" && desktop::counts_left_out(&desktop::node_plain(c))))
                {
                    return true;
                }
                match c.kind.as_str() {
                    "tool" | "agent" => {}
                    "diff" if shared_diff => {}
                    k if line_kind(k) => {
                        if let Some(Clamp::Head(k) | Clamp::Tail(k)) = preview_clamp(pv, c) {
                            let lines = match c.kind.as_str() {
                                "diff" => diff_line_count(c),
                                "json" => structured_text(c).map_or(0, |text| line_count(&text)),
                                "ansi" | "rows" if !c.arr("lines").is_empty() => {
                                    c.arr("lines").len()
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
        let show_body = has_body && !self.tool_body_hidden(n);
        let can_fold = foldable
            && has_body
            && (!eval_tool(n) || !collapsed || self.hides_more(n, preview_of(n.get("preview"))));
        let has_shell = self.has_shell(n);

        let ms = if running {
            n.num("age")
                .map(|a| a + n.changed.elapsed().as_secs_f64() * 1000.0)
        } else {
            n.num("took").or_else(|| n.num("age"))
        };
        let meta = n
            .arr("meta")
            .iter()
            .map(prop_value)
            .filter(|s| !s.trim().is_empty())
            .collect::<Vec<_>>()
            .join(" · ");
        let progress = self.progress_of(n);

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
                    .hover(|s| s.bg(wash(accent, 0.07)))
            })
            .when(can_fold, |h| h.child(chevron(!collapsed, rgb(MUTED))))
            .child(tile)
            .child(
                self.match_text(
                    n,
                    0,
                    title,
                    div()
                        .flex_none()
                        .text_size(px(13.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(if highlighted { accent } else { rgb(INK) }),
                    p.deck,
                ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .overflow_hidden()
                    .when(progress.is_none(), |d| {
                        d.children(self.target(n, accent, has_shell, p))
                    }),
            )
            .when(!meta.is_empty(), |h| {
                h.child(
                    div()
                        .flex_none()
                        .text_size(px(11.5))
                        .text_color(rgb(MUTED))
                        .child(meta),
                )
            })
            .when_some(progress, |h, (done, total)| {
                h.child(pill(
                    format!("{done}/{total}"),
                    if done == total { TEAL } else { BLUE },
                ))
                .child(bar(
                    if total == 0 {
                        0.
                    } else {
                        done as f32 / total as f32
                    },
                    44.,
                    if done == total { TEAL } else { BLUE },
                ))
            })
            .children(n.arr("badges").iter().filter_map(|b| {
                let t = b.get("text").and_then(Value::as_str)?;
                Some(pill(
                    clean(t).into_owned(),
                    tone_token(b.get("tone").and_then(Value::as_str)),
                ))
            }))
            .when_some(
                n.get("note")
                    .map(prop_value)
                    .filter(|s| !s.trim().is_empty()),
                |h, note| h.child(pill(note, GOLD)),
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

        let sep = mixc(rgb(LINE), accent, 0.22);
        let flow = Flow {
            depth: f.depth + 1,
            tool: true,
            ..f
        };
        let body = show_body.then(|| {
            let mut col = column()
                .gap(px(6.))
                .pl(px(11.))
                .pr_3()
                .py(px(6.))
                .border_t_1()
                .border_color(sep);
            if let Some(intent) = find_source::tool_intent(n) {
                col = col.child(self.match_text(
                    n,
                    1,
                    intent.into_owned(),
                    div().text_size(px(12.)).text_color(rgb(MUTED)).italic(),
                    p.deck,
                ));
            }
            col = col.children(self.grouped_children(n, p, flow));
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
        let fill = if errored || matches!(token, GOLD | TASK_ROSE | BLUE) {
            mixc(rgb(PANEL), accent, if compact { 0.04 } else { 0.07 })
        } else {
            rgb(0x09111d)
        };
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
                card.hover(|s| s.border_color(mixc(rgb(LINE), accent, 0.8)))
            })
            .when_some(p.uid, |c, uid| menu::wire_card(c, p.deck, uid, n, can_fold))
            .child(stripe)
            .child(head)
            .children(body)
            .into_any_element()
    }

    /// The primary argument of a tool call, styled by its kind.
    fn target(&self, n: &SNode, accent: Rgba, has_shell: bool, p: &Pass) -> Option<AnyElement> {
        let (kind, plain) = find_source::tool_target(n, has_shell)?;
        let text = |plain, line| self.match_text(n, 2, plain, line, p.deck);
        Some(match kind {
            "path" => {
                let (dir, _) = split_path(&plain);
                let prefix = dir.len();
                let href = n
                    .str("href")
                    .filter(|s| {
                        s.starts_with("file:///")
                            || s.starts_with("https://")
                            || s.starts_with("http://")
                    })
                    .map(str::to_owned);
                let chip = div()
                    .id(("path", n.ord as usize))
                    .flex()
                    .items_center()
                    .min_w_0()
                    .max_w_full()
                    .overflow_hidden()
                    .px(px(8.))
                    .py(px(2.))
                    .rounded_md()
                    .border_1()
                    .border_color(wash(accent, 0.3))
                    .bg(wash(accent, 0.10))
                    .text_size(px(12.5))
                    .child(
                        self.match_text_styled(
                            n,
                            2,
                            plain,
                            div()
                                .min_w_0()
                                .truncate()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(INK)),
                            if prefix == 0 {
                                Vec::new()
                            } else {
                                vec![(
                                    0..prefix,
                                    HighlightStyle {
                                        color: Some(rgb(MUTED).into()),
                                        ..Default::default()
                                    },
                                )]
                            },
                            p.deck,
                        ),
                    );
                match href {
                    Some(url) => chip
                        .cursor_pointer()
                        .hover(|s| s.border_color(wash(accent, 0.8)).bg(wash(accent, 0.2)))
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            cx.open_url(&url);
                        })
                        .into_any_element(),
                    None => chip.into_any_element(),
                }
            }
            "command" => div()
                .min_w_0()
                .truncate()
                .font_family("JetBrains Mono")
                .text_size(px(12.))
                .text_color(rgb(INK))
                .child(
                    div()
                        .flex()
                        .gap(px(6.))
                        .child(div().flex_none().text_color(tint(TEAL)).child("$"))
                        .child(text(plain, div().min_w_0().truncate())),
                )
                .into_any_element(),
            "pattern" | "query" => text(
                plain,
                div()
                    .min_w_0()
                    .truncate()
                    .px(px(8.))
                    .py(px(2.))
                    .rounded_md()
                    .border_1()
                    .border_color(wash(accent, 0.3))
                    .bg(wash(accent, 0.10))
                    .font_family("JetBrains Mono")
                    .text_size(px(12.))
                    .text_color(accent),
            )
            .into_any_element(),
            _ => text(
                plain,
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.5))
                    .text_color(rgb(INK)),
            )
            .into_any_element(),
        })
    }

    fn status_view(&self, n: &SNode, status: &str, ms: Option<f64>) -> AnyElement {
        let (code, token, label) = match status {
            "running" => ("\u{e345}", BLUE, "running"),
            "pending" => ("\u{e076}", GOLD, "pending"),
            "error" => ("\u{e084}", DANGER, "error"),
            "cancelled" => ("\u{e051}", MUTED, "cancelled"),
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
                    column()
                        .px_2()
                        .py_1()
                        .gap(px(2.))
                        .font_family("JetBrains Mono")
                        .text_size(px(12.5))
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
                            .font_family("JetBrains Mono")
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
        let name = n
            .str("name")
            .map(|s| clean(s).into_owned())
            .unwrap_or_default();
        let deck = p.deck.read(p.cx);
        let meta = p
            .uid
            .and_then(|uid| deck.tabs.iter().find(|tab| tab.uid == uid)?.path.as_deref())
            .and_then(|path| deck.desktop.chat_agent(path, &self.snap, n));
        let model = n
            .str("model")
            .or_else(|| meta.and_then(|a| a.model.as_deref()))
            .map(|m| m.rsplit('/').next().unwrap_or(m).to_owned());
        let thinking = n
            .str("thinking")
            .or_else(|| meta.and_then(|a| a.thinking.as_deref()))
            .map(desktop::thinking_level)
            .filter(|t| !t.is_empty());
        let task = n
            .get("task")
            .filter(|_| collapsed || !has_assignment(&self.snap, n))
            .map(prop_value)
            .filter(|s| !s.trim().is_empty());
        let stats = n.obj("stats").map(|s| {
            let num = |k: &str| s.get(k).and_then(Value::as_f64);
            let mut parts = Vec::new();
            if let Some(t) = num("tools") {
                let t = t as i64;
                parts.push(format!("{t} {}", if t == 1 { "tool" } else { "tools" }));
            }
            if let Some(t) = num("tokens") {
                parts.push(format!("{} tok", fmt_tokens(t)));
            }
            if let Some(c) = num("cost") {
                parts.push(format!("${c:.2}"));
            }
            parts.join(" · ")
        });
        let ms = n
            .obj("stats")
            .and_then(|s| s.get("age"))
            .and_then(Value::as_f64)
            .map(|a| {
                if running {
                    a + n.changed.elapsed().as_secs_f64() * 1000.0
                } else {
                    a
                }
            });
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
                    .hover(|s| s.bg(wash(accent, 0.07)))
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
            .child(
                self.match_text(
                    n,
                    0,
                    name,
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(13.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(INK)),
                    p.deck,
                ),
            )
            .when_some(model, |h, m| {
                h.child(
                    div()
                        .flex_none()
                        .font_family("JetBrains Mono")
                        .text_size(px(11.))
                        .text_color(rgb(MUTED))
                        .child(m),
                )
            })
            .when_some(thinking, |h, level| h.child(pill(level.to_owned(), BLUE)))
            .child(div().flex_1())
            .children(menu::hover_actions(self, n, p))
            .children(n.arr("badges").iter().filter_map(|b| {
                let t = b.get("text").and_then(Value::as_str)?;
                Some(pill(
                    clean(t).into_owned(),
                    tone_token(b.get("tone").and_then(Value::as_str)),
                ))
            }))
            .child(
                row()
                    .flex_none()
                    .gap(px(6.))
                    .text_size(px(11.5))
                    .child(div().text_color(sc).child(label))
                    .when_some(ms, |r, ms| {
                        r.child(div().text_color(rgb(MUTED)).child(fmt_ms(ms)))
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
            ..f
        };
        let detail = task.is_some() || stats.as_deref().is_some_and(|s| !s.is_empty());
        let body = (has_body && !collapsed).then(|| {
            let col = column()
                .gap(px(8.))
                .pl(px(14.))
                .pr_3()
                .py(px(9.))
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
            .hover(|s| s.border_color(mixc(rgb(LINE), accent, 0.8)))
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
                        .when_some(stats.filter(|s| !s.is_empty()), |c, s| {
                            c.child(div().text_size(px(11.5)).text_color(rgb(MUTED)).child(s))
                        }),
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
                Some(
                    row()
                        .gap_2()
                        .child(pill(format!("{closed}/{total}"), BLUE))
                        .child(bar(closed as f32 / total as f32, 90., BLUE))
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
                        .children(open.into_iter().map(|it| self.todo_item(it, false)))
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
                let multi = phases.len() > 1;
                let mut col = column().w_full().gap(px(10.));
                for (i, ph) in phases.iter().enumerate() {
                    let default_open = !ph
                        .get("collapsed")
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                        || !multi;
                    let flipped = self.phases.iter().any(|(id, k)| *id == n.id && *k == i);
                    let open = default_open != flipped;
                    let title = ph
                        .get("title")
                        .map(prop_value)
                        .filter(|t| !t.trim().is_empty());
                    let titled = multi || title.as_deref().is_some_and(|t| t != "Tasks");
                    let items = phase_items(ph);
                    let (c, t) = counts(std::slice::from_ref(ph));
                    let mut block = column().gap(px(6.));
                    if titled {
                        let deck = p.deck.clone();
                        let id = n.id.clone();
                        block = block.child(
                            div()
                                .id(("phase", n.ord as usize * 64 + i))
                                .flex()
                                .items_center()
                                .gap(px(7.))
                                .cursor_pointer()
                                .on_click(move |_, _, cx| {
                                    deck.update(cx, |d, cx| {
                                        d.live.flip_phase(&id, i);
                                        cx.notify();
                                    });
                                })
                                .child(chevron(open, rgb(MUTED)))
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgb(INK))
                                        .child(title.unwrap_or_default()),
                                )
                                .child(pill(
                                    format!("{c}/{t}"),
                                    if c == t && t > 0 { TEAL } else { BLUE },
                                ))
                                .when(t > 0, |r| {
                                    r.child(bar(
                                        c as f32 / t as f32,
                                        46.,
                                        if c == t { TEAL } else { BLUE },
                                    ))
                                }),
                        );
                    }
                    if open {
                        block = block.child(
                            column()
                                .gap(px(6.))
                                .when(titled, |c| c.pl(px(18.)))
                                .children(items.iter().map(|it| self.todo_item(it, running))),
                        );
                    }
                    col = col.child(block);
                }
                Some(col.into_any_element())
            }
        }
    }

    fn todo_item(&self, it: &Value, live: bool) -> Div {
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
                    pulse(("todo-active", 0usize), ring)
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
                            .text_size(px(13.5))
                            .line_height(px(19.))
                            .text_color(color)
                            .when(status == "active", |d| d.font_weight(FontWeight::MEDIUM))
                            .when(strike, |d| d.line_through())
                            .child(text),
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
                                .child(note),
                        )
                    }),
            )
    }
}
