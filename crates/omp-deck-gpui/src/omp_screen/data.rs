use super::*;
pub(super) use desktop::clean;
use serde_json::Value;
use std::{
    fmt::Write as _,
    time::{Duration, Instant},
};

pub(super) const MONO: &str = "JetBrains Mono";

/// Construct text from the same span tokens as the transcript. Table cells and card
/// headers can carry a string or spans (rather than their own text node).
pub(super) fn value_text(value: &Value) -> Option<AnyElement> {
    match value {
        Value::String(text) => {
            Some(SharedString::from(clean(text).into_owned()).into_any_element())
        }
        Value::Array(arr) => {
            let (text, styles) = crate::live::spans(arr);
            Some(
                StyledText::new(text)
                    .with_highlights(styles)
                    .into_any_element(),
            )
        }
        _ => None,
    }
}

pub(super) fn node_text(n: &SNode) -> Option<AnyElement> {
    if !n.arr("spans").is_empty() {
        let (text, styles) = crate::live::spans(n.arr("spans"));
        Some(
            StyledText::new(text)
                .with_highlights(styles)
                .into_any_element(),
        )
    } else {
        ["text", "label", "title", "placeholder"]
            .into_iter()
            .filter_map(|prop| n.get(prop))
            .find_map(|v| match v {
                Value::String(s) if s.is_empty() => None,
                _ => value_text(v),
            })
    }
}

pub(super) fn badge(text: impl IntoElement, tone: u32) -> Div {
    crate::chrome::badge_face(tone).flex_none().child(text)
}

pub(super) fn meter(n: &SNode) -> Div {
    let caption = n.get("label").and_then(value_text);
    let peaks = n.arr("peaks");
    if n.str("style") == Some("wave") && !peaks.is_empty() {
        let stride = peaks.len().div_ceil(32);
        return row()
            .h(px(24.))
            .gap(px(2.))
            .px_1()
            .children(peaks.chunks(stride).map(|part| {
                let peak = part
                    .iter()
                    .filter_map(Value::as_f64)
                    .fold(0_f64, f64::max)
                    .clamp(0., 1.) as f32;
                div()
                    .w(px(2.))
                    .h(px(2. + 18. * peak))
                    .rounded_full()
                    .bg(rgb(BLUE))
            }))
            .children(caption);
    }
    let value = n.num("value").map(|n| n.clamp(0., 1.) as f32);
    row().gap_2().children(caption).child(
        div()
            .h(px(5.))
            .w(rems(7.))
            .max_w_full()
            .rounded_full()
            .bg(rgb(LINE))
            .when_some(value, |track, value| {
                track.child(
                    div()
                        .h_full()
                        .w(relative(value))
                        .rounded_full()
                        .bg(rgb(TEAL)),
                )
            }),
    )
}

fn header(name: impl Into<SharedString>, glyph: &str) -> Div {
    row()
        .px_2()
        .py_1()
        .bg(code_wash())
        .border_b_1()
        .border_color(rgb(LINE))
        .child(
            icon(desktop::chat_glyph(glyph))
                .text_size(px(13.))
                .text_color(rgb(BLUE)),
        )
        .child(heading(name).text_size(px(12.)).flex_1())
}

fn cell(value: Option<&Value>, end: bool) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .px_2()
        .py_1p5()
        .whitespace_normal()
        .when(end, |d| d.text_right())
        .children(value.and_then(value_text))
}

pub(crate) fn table(n: &SNode) -> Option<Div> {
    let cols: Vec<_> = n
        .arr("cols")
        .iter()
        .filter_map(|c| {
            Some((
                c.get("id")?.as_str()?,
                c.get("head"),
                c.get("align").and_then(Value::as_str) == Some("end"),
            ))
        })
        .collect();
    if cols.is_empty() {
        return None;
    }
    let head = div()
        .flex()
        .bg(rgb(SELECT))
        .text_color(rgb(MUTED))
        .font_weight(FontWeight::SEMIBOLD)
        .children(cols.iter().map(|(id, head, end)| {
            cell(*head, *end).when(head.is_none(), |d| d.child((*id).to_owned()))
        }));
    let body = column()
        .min_w(px(92. * cols.len() as f32))
        .child(head)
        .children(n.arr("rows").iter().enumerate().map(|(i, entry)| {
            let values = entry.get("cells");
            div()
                .flex()
                .border_t_1()
                .border_color(rgb(LINE))
                .when(i % 2 == 1, |d| d.bg(rgb(SELECT).alpha(0.30)))
                .children(
                    cols.iter()
                        .map(|(id, _, end)| cell(values.and_then(|v| v.get(*id)), *end)),
                )
        }));
    Some(
        panel().w_full().text_size(px(12.)).child(
            div()
                .id(("tsp-table", n.ord as usize))
                .map(crate::scrollbar::horizontal)
                .child(body),
        ),
    )
}

fn fact_row(key: Div, value: Div, separated: bool) -> Div {
    div()
        .flex()
        .when(separated, |d| d.border_t_1().border_color(rgb(LINE)))
        .child(
            key.max_w(relative(0.36))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(MUTED)),
        )
        .child(value)
}

pub(super) fn in_jobs_sheet<'a>(s: &'a Snap, mut n: &'a SNode) -> bool {
    while n.role() != "omp.overlay.jobs" {
        let Some(parent) = s.parent_of(&n.id) else {
            return false;
        };
        n = parent;
    }
    true
}

pub(super) fn task_job_id<'a>(list: &SNode, n: &'a SNode) -> Option<&'a str> {
    if n.kind == "item" && n.str("icon") == Some("agent") {
        n.id.strip_prefix(list.id.as_str())?.strip_prefix('/')
    } else {
        None
    }
}

pub(super) struct JobIdentity<'a> {
    kind: Option<&'a str>,
    model: Option<&'a str>,
    effort: &'a str,
}

impl JobIdentity<'_> {
    pub(super) fn badges(&self) -> Div {
        row()
            .min_w_0()
            .gap_1()
            .pl_4()
            .flex_wrap()
            .children(self.kind.map(|k| badge(k.to_owned(), MUTED)))
            .children(self.model.map(model_badge))
            .children((!self.effort.is_empty()).then(|| badge(self.effort.to_owned(), TEAL)))
    }
}

fn model_badge(model: &str) -> Div {
    badge(model.to_owned(), BLUE)
        .max_w_full()
        .truncate()
        .font_family(MONO)
}

impl Deck {
    pub(super) fn job_identity(&self, uid: u64, name: &str) -> Option<JobIdentity<'_>> {
        let path = self.tabs.iter().find(|t| t.uid == uid)?.path.as_deref()?;
        let agents = self.desktop.inspector_agents(path)?.metas();
        let agent = agents.iter().find(|a| a.id == name).or_else(|| {
            agents.iter().find(|a| {
                a.id.chars()
                    .map(|c| if c == '.' { '>' } else { c })
                    .eq(name.chars())
            })
        })?;
        let kind = agent.agent.as_deref().filter(|s| !s.is_empty());
        let model = agent.model.as_deref().filter(|s| !s.is_empty());
        let level = agent
            .thinking
            .as_deref()
            .map_or("", desktop::thinking_level);
        let effort = deck_service::statusfmt::thinking_short(level);
        (kind.is_some() || model.is_some() || !effort.is_empty()).then_some(JobIdentity {
            kind,
            model,
            effort,
        })
    }
}

impl Surface<'_> {
    pub(super) fn key_values(&self, s: &Snap, n: &SNode) -> Option<Div> {
        let items = n.arr("items");
        let enrich = n.role() == "omp.jobs.facts" && in_jobs_sheet(s, n);
        if items.is_empty() {
            return None;
        }
        let mut body = panel().w_full().text_size(px(12.));
        for (i, item) in items.iter().enumerate() {
            body = body.child(fact_row(
                cell(item.get("k"), false),
                cell(item.get("v"), false),
                i > 0,
            ));
            if enrich
                && item.get("k").and_then(Value::as_str) == Some("Agent")
                && let Some(agent) = item
                    .get("v")
                    .and_then(|v| {
                        v.as_str()
                            .or_else(|| v.as_array()?.first()?.get("t")?.as_str())
                    })
                    .and_then(|id| self.deck.job_identity(self.uid, id.trim()))
            {
                for (name, value) in [
                    ("Model", agent.model.map(model_badge)),
                    (
                        "Thinking",
                        (!agent.effort.is_empty() && agent.effort != "auto")
                            .then(|| badge(agent.effort.to_owned(), TEAL)),
                    ),
                ] {
                    if let Some(value) = value {
                        body = body.child(fact_row(
                            cell(None, false).child(name),
                            cell(None, false).child(value),
                            true,
                        ));
                    }
                }
            }
        }
        Some(body)
    }

    pub(super) fn compaction_chip(&self, s: &Snap, n: &SNode, cx: &Context<Deck>) -> Div {
        let mark = n.compaction_mark();
        let mut chip = toned_button(("compact-on-send", n.ord as usize), BLUE)
            .map(crate::chrome::compact)
            .self_start()
            .flex_wrap()
            .child(glyph("x"))
            .child("Compact on send")
            .children(mark.map(|what| label(what.to_owned())))
            .children(s.kids(n).map(|c| self.omp_node(s, c, cx)));
        if mark.is_some() {
            chip = chip.tooltip(crate::inventory::tip("Cancel compact on send"));
        } else if let Some(title) = n.str("title") {
            chip = chip.tooltip(crate::inventory::tip(&clean(title)));
        }
        if n.flag("disabled") {
            chip = chip.opacity(0.5).cursor_not_allowed();
        } else {
            let cancel = Gesture::Offered(desktop::snap::CANCEL_COMPACTION.to_owned());
            chip = self.bind_screen_action(chip, s, n, cancel, cx);
        }
        row().w_full().min_w_0().child(chip)
    }

    /// A shell engine's presentation as text. Its rows restate the command (idioms, unwrapped
    /// scripts), so an approval shows the command it was asked for whenever the session's own
    /// request carries it.
    pub(super) fn shell(&self, s: &Snap, n: &SNode) -> Option<Div> {
        let asked = || {
            let mut up = n;
            while up.role() != "omp.approval" {
                up = s.parent_of(&up.id)?;
            }
            let tab = self.deck.tabs.iter().find(|t| t.uid == self.uid)?;
            self.deck.questions.approval_command(&tab.target)
        };
        let text = asked().map_or_else(|| shell_text(n), str::to_owned);
        code_panel(n, (text, Vec::new()), "Command", "terminal", true)
    }
}

/// The rows of a `shell` node, spelled out where the engine shortened them.
fn shell_text(n: &SNode) -> String {
    let rows = n
        .obj("presentation")
        .and_then(|p| p.get("rows"))
        .and_then(Value::as_array);
    let mut out = String::new();
    for (i, line) in rows.into_iter().flatten().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        let depth = line.get("depth").and_then(Value::as_u64).unwrap_or(0);
        out.extend(std::iter::repeat_n("  ", depth.min(16) as usize));
        let segments = line.get("segments").and_then(Value::as_array);
        for part in segments.into_iter().flatten() {
            let text = part.get("expanded").or_else(|| part.get("text"));
            out.push_str(text.and_then(Value::as_str).unwrap_or_default());
        }
    }
    out
}

fn key_label(key: &str) -> String {
    match key.to_ascii_lowercase().as_str() {
        "enter" | "return" => "⏎",
        "escape" | "esc" => "Esc",
        "alt" | "option" => "Alt",
        "ctrl" | "control" => "Ctrl",
        "shift" => "⇧",
        "up" => "↑",
        "down" => "↓",
        "left" => "←",
        "right" => "→",
        "tab" => "Tab",
        "space" => "Space",
        "backspace" => "⌫",
        other => return other.to_uppercase(),
    }
    .to_owned()
}

pub(super) fn keycap(key: &str) -> Div {
    div()
        .flex_none()
        .px_1()
        .rounded_sm()
        .bg(rgb(MUTED).alpha(0.10))
        .border_1()
        .border_color(rgb(MUTED).alpha(0.35))
        .text_color(rgb(MUTED))
        .text_size(rems(0.68))
        .line_height(rems(0.95))
        .font_family(MONO)
        .child(key_label(key))
}

pub(super) fn keycaps(keys: &[Value]) -> Div {
    row()
        .gap_1()
        .flex_none()
        .children(keys.iter().filter_map(Value::as_str).map(keycap))
}

fn elapsed_text(ms: f64, clock: bool) -> String {
    let s = (ms / 1000.).max(0.);
    if clock {
        let s = s as u64;
        return if s < 3600 {
            format!("{:02}:{:02}", s / 60, s % 60)
        } else {
            format!("{:02}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
        };
    }
    if ms < 1000. {
        format!("{:.0}ms", ms.max(0.))
    } else if s < 60. {
        format!("{s:.1}s")
    } else if s < 3600. {
        format!("{}m {:02}s", (s / 60.) as u64, (s % 60.) as u64)
    } else {
        format!("{}h {:02}m", (s / 3600.) as u64, ((s / 60.) % 60.) as u64)
    }
}

/// The countdown of a timed dialog, which omp sends as an `elapsed` with a negative age.
fn time_left(ms: f64) -> String {
    let s = (ms / 1000.).ceil().max(0.) as u64;
    if s < 60 {
        format!("{s}s")
    } else {
        format!("{}m {:02}s", s / 60, s % 60)
    }
}

impl Surface<'_> {
    pub(super) fn elapsed(&self, s: &Snap, n: &SNode, cx: &Context<Deck>) -> Div {
        let Some(age) = n.num("age") else {
            return div();
        };
        let clock = n.str("format") == Some("clock");
        let finished = |node: &SNode| {
            node.str("status")
                .is_some_and(|st| !matches!(st, "running" | "pending"))
        };
        let mut ancestor = s.parent_of(&n.id);
        while let Some(p) = ancestor {
            if p.kind == "tool" {
                break;
            }
            ancestor = s.parent_of(&p.id);
        }
        if n.flag("stopped") || finished(n) || ancestor.is_some_and(finished) {
            return label(elapsed_text(age, clock)).flex_none();
        }

        // All visible clocks for this pane share one wake; their values still advance
        // when decorative motion is disabled.
        let now = Instant::now();
        let mut wake = self.live.hosted.clock_wake.borrow_mut();
        if wake.as_ref().is_none_or(|(due, _)| *due <= now) {
            let due = now + Duration::from_millis(200);
            *wake = Some((
                due,
                cx.spawn(async move |deck, cx| {
                    cx.background_executor()
                        .timer(due.saturating_duration_since(Instant::now()))
                        .await;
                    let _ = deck.update(cx, |_, cx| cx.notify());
                }),
            ));
        }
        let ms = age + now.saturating_duration_since(n.changed).as_secs_f64() * 1000.;
        label(if age < 0. {
            time_left(-ms)
        } else {
            elapsed_text(ms, clock)
        })
        .flex_none()
    }
}

pub(super) fn rate(n: &SNode) -> Div {
    n.num("value").map_or_else(div, |v| {
        label(format!("{v:.0} {}", n.str("unit").unwrap_or("tok/s"))).flex_none()
    })
}

pub(super) fn shimmer(n: &SNode) -> Div {
    let text = SharedString::from(desktop::node_plain(n));
    let chars = text.chars().count();
    if chars == 0 {
        return div();
    }
    let animation = Animation::new(Duration::from_secs_f32((chars as f32 + 10.) / 9.))
        .repeat_synced()
        .with_steps(chars + 10);
    let working = n.role() == "omp.working.label";
    div().min_w_0().child(
        div()
            .min_w_0()
            .text_color(rgb(BLUE))
            .when(working, |d| d.truncate())
            .with_animation(
                ("omp-shimmer", n.ord as usize),
                animation,
                move |d, phase| {
                    let center = ((chars + 10) as f32 * phase) as isize - 5;
                    let start = (center - 3).max(0) as usize;
                    let end = (center + 4).max(0) as usize;
                    let styles = text
                        .char_indices()
                        .enumerate()
                        .skip(start)
                        .take(end - start)
                        .map(|(i, (offset, c))| {
                            let high = 1. - (i as isize - center).unsigned_abs() as f32 * 0.25;
                            (
                                offset..offset + c.len_utf8(),
                                HighlightStyle {
                                    color: Some(rgb(BLUE).blend(rgb(INK).alpha(high)).into()),
                                    ..Default::default()
                                },
                            )
                        });
                    d.child(StyledText::new(text.clone()).with_highlights(styles))
                },
            ),
    )
}

fn code_body(
    n: &SNode,
    wrap: bool,
    entries: impl IntoIterator<Item = AnyElement>,
) -> crate::scrollbar::Area {
    div()
        .id(("tsp-code", n.ord as usize))
        .flex()
        .gap_2()
        .map(crate::scrollbar::horizontal)
        .font_family(MONO)
        .text_size(px(12.))
        .line_height(px(18.))
        .when(wrap, |d| d.whitespace_normal().w_full())
        .when(!wrap, |d| d.whitespace_nowrap())
        .p_2()
        .children(entries)
}

use crate::live::ansi_source;

fn diff_line(out: &mut String, context: bool, line: &str) {
    if context && !line.starts_with(' ') {
        out.push(' ');
    }
    out.push_str(line);
}

pub(crate) fn copy_text(s: &Snap, n: &SNode) -> String {
    match n.kind.as_str() {
        "json" | "table" | "item" => {
            crate::live::structured_text(n).unwrap_or_else(|| n.text().to_owned())
        }
        "rows" | "ansi" => crate::live::ansi(&ansi_source(n)).0,
        "diff" => {
            let mut out = String::new();
            crate::live::diff_rows(n, |row, line| {
                if !out.is_empty() {
                    out.push('\n');
                }
                diff_line(&mut out, row.kind == desktop::DiffKind::Ctx, line);
            });
            out
        }
        "tool" | "agent" => {
            if let Some(text) = n
                .str("command")
                .map(str::to_owned)
                .or_else(|| desktop::prop(n, "task"))
                .or_else(|| {
                    (n.str("targetKind") == Some("command"))
                        .then(|| desktop::prop(n, "target"))
                        .flatten()
                })
            {
                return text;
            }
            fn output(s: &Snap, n: &SNode, out: &mut String) {
                for child in s.kids(n).filter(|n| !n.hidden()) {
                    if matches!(
                        child.kind.as_str(),
                        "json" | "diff" | "rows" | "ansi" | "code" | "md"
                    ) && !child.role().ends_with(".command")
                        && !child.role().ends_with(".input")
                    {
                        let piece = copy_text(s, child);
                        if !piece.is_empty() {
                            if !out.is_empty() {
                                out.push('\n');
                            }
                            out.push_str(piece.trim_end_matches('\n'));
                        }
                    } else {
                        output(s, child, out);
                    }
                }
            }
            let mut out = String::new();
            output(s, n, &mut out);
            out
        }
        _ => desktop::node_plain(n),
    }
}

pub(super) fn code(n: &SNode) -> Option<Div> {
    let (body, name, glyph) = match n.kind.as_str() {
        "json" => (
            (
                crate::live::structured_text(n).unwrap_or_else(|| n.text().to_owned()),
                Vec::new(),
            ),
            "JSON",
            "code",
        ),
        "rows" | "ansi" => (crate::live::ansi(&ansi_source(n)), "Output", "terminal"),
        _ => ((n.text().to_owned(), Vec::new()), "Code", "code"),
    };
    code_panel(n, body, name, glyph, n.flag("wrap"))
}

fn code_panel(
    n: &SNode,
    (text, highlights): (String, Vec<(std::ops::Range<usize>, HighlightStyle)>),
    name: &str,
    glyph: &str,
    wrap: bool,
) -> Option<Div> {
    if text.is_empty() {
        return None;
    }
    let title = n.str("path").or(n.str("title")).unwrap_or(name).to_owned();
    let head = header(title, glyph).when_some(n.str("lang"), |d, lang| {
        d.child(badge(lang.to_owned(), MUTED))
    });
    let text: SharedString = text.into();
    let styled = StyledText::new(text.clone()).with_highlights(highlights);
    Some(
        panel()
            .w_full()
            .child(
                head.child(copy_block(("copy-block", n.ord), "Copy block", move |_| {
                    Some(text.to_string())
                })),
            )
            .child(code_body(n, wrap, [styled.into_any_element()])),
    )
}

pub(super) fn diff(n: &SNode) -> Option<Div> {
    use desktop::DiffKind;
    let (mut text, mut gutter, mut styles) = (String::new(), String::new(), Vec::new());
    let (mut count, mut added, mut removed) = (0, 0, 0);
    crate::live::diff_rows(n, |row, line| {
        if count > 0 {
            text.push('\n');
            gutter.push('\n');
        }
        count += 1;
        match row.kind {
            DiffKind::Add => added += 1,
            DiffKind::Del => removed += 1,
            _ => {}
        }
        if let Some(number) = row.number {
            let _ = write!(&mut gutter, "{number}");
        } else {
            gutter.push(' ');
        }
        let start = text.len();
        diff_line(&mut text, row.kind == DiffKind::Ctx, line);
        if let Some(token) = row
            .accent()
            .or_else(|| matches!(row.kind, DiffKind::Meta | DiffKind::NoEol).then_some(MUTED))
            && text.len() > start
        {
            styles.push((
                start..text.len(),
                HighlightStyle {
                    color: Some(rgb(token).into()),
                    background_color: matches!(row.kind, DiffKind::Add | DiffKind::Del)
                        .then(|| rgb(token).alpha(0.09).into()),
                    ..Default::default()
                },
            ));
        }
    });
    if count == 0 {
        return None;
    }
    let title = n
        .str("path")
        .or(n.str("title"))
        .unwrap_or("Changes")
        .to_owned();
    let head = header(title, "diff")
        .when(added > 0, |d| {
            d.child(info_badge(format!("+{added}")).text_color(rgb(TEAL)))
        })
        .when(removed > 0, |d| {
            d.child(info_badge(format!("−{removed}")).text_color(rgb(crate::live::DANGER)))
        });
    let gutter = div()
        .flex_none()
        .min_w(px(28.))
        .pr_2()
        .text_right()
        .text_color(rgb(MUTED))
        .border_r_1()
        .border_color(rgb(LINE))
        .child(gutter);
    let text: SharedString = text.into();
    let lines = div()
        .flex_none()
        .child(StyledText::new(text.clone()).with_highlights(styles));
    let head = head.child(copy_block(("copy-diff", n.ord), "Copy diff", move |_| {
        Some(text.to_string())
    }));
    Some(panel().w_full().child(head).child(code_body(
        n,
        false,
        [gutter.into_any_element(), lines.into_any_element()],
    )))
}
