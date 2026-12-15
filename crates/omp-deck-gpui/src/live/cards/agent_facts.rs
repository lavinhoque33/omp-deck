use super::*;
use std::time::{Duration, Instant};

pub(super) fn lone_task_agent<'a>(snap: &'a Snap, task: &'a SNode) -> Option<&'a SNode> {
    if task.role() != "omp.tool.task" {
        return None;
    }
    let mut agents = snap.kids(task).filter(|c| c.kind == "agent");
    let (Some(agent), None) = (agents.next(), agents.next()) else {
        return None;
    };
    agent
        .str("name")
        .filter(|name| !clean(name).trim().is_empty())?;
    Some(agent)
}

impl Conversation {
    pub(super) fn agent_identity(&self, n: &SNode, p: &Pass) -> Div {
        let deck = p.deck.read(p.cx);
        let meta = p
            .uid
            .and_then(|uid| deck.tabs.iter().find(|tab| tab.uid == uid)?.path.as_deref())
            .and_then(|path| deck.desktop.chat_agent(path, &self.snap, n));
        let kind = present(n.str("agent"), meta.and_then(|a| a.agent.as_deref()));
        let model = present(n.str("model"), meta.and_then(|a| a.model.as_deref()));
        let thinking = present(n.str("thinking"), meta.and_then(|a| a.thinking.as_deref()))
            .map(desktop::thinking_level)
            .filter(|t| !t.is_empty());
        let name = n.str("name").map(clean).unwrap_or_default().into_owned();
        row()
            .min_w_0()
            .max_w_full()
            .gap(px(5.))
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
            .when_some(kind, |r, kind| {
                r.child(
                    pill(kind.to_owned(), MUTED)
                        .flex_shrink_1()
                        .min_w_0()
                        .truncate(),
                )
            })
            .when_some(model, |r, model| {
                let short = model.rsplit('/').next().unwrap_or(model);
                r.child(
                    pill(short.to_owned(), MUTED)
                        .flex_shrink_1()
                        .min_w_0()
                        .truncate()
                        .id(("agent-identity-model", n.ord as usize))
                        .tooltip(crate::inventory::tip(model)),
                )
            })
            .when_some(thinking, |r, level| {
                r.child(pill(
                    deck_service::statusfmt::thinking_short(level).to_owned(),
                    BLUE,
                ))
            })
    }
}

fn present<'a>(wire: Option<&'a str>, transcript: Option<&'a str>) -> Option<&'a str> {
    wire.filter(|s| !s.trim().is_empty())
        .or(transcript.filter(|s| !s.trim().is_empty()))
}

pub(super) fn stats_line(s: &snap::Props) -> String {
    let num = |key: &str| s.get(key).and_then(Value::as_f64);
    let mut parts = Vec::new();
    if let Some(t) = num("tools") {
        let t = t as i64;
        parts.push(format!("{t} {}", if t == 1 { "tool" } else { "tools" }));
    }
    if let Some(r) = num("requests") {
        parts.push(format!("{} req", r as i64));
    }
    if let Some(t) = num("tokens") {
        parts.push(format!("{} tok", fmt_tokens(t)));
    }
    if let Some(l) = s
        .get("contextLabel")
        .and_then(Value::as_str)
        .filter(|l| !l.trim().is_empty())
    {
        parts.push(format!("{} ctx", clean(l)));
    } else if let Some(c) = num("context") {
        parts.push(if c <= 1.0 {
            format!("{:.0}% ctx", c * 100.0)
        } else {
            format!("{} ctx", fmt_tokens(c))
        });
    }
    if let Some(c) = num("cost") {
        parts.push(if c > 0. && c < 0.01 {
            format!("${c:.3}")
        } else {
            format!("${c:.2}")
        });
    }
    parts.join(" · ")
}

pub(super) fn clock(s: &snap::Props, running: bool) -> Option<f64> {
    let num = |key: &str| s.get(key).and_then(Value::as_f64);
    if running {
        num("age")
    } else {
        num("took").or_else(|| num("age"))
    }
}

fn ticked(
    id: impl Into<ElementId>,
    line: Div,
    changed: Instant,
    for_ms: Option<f64>,
    text: impl Fn(f64) -> String + 'static,
) -> AnyElement {
    let mut animation = Animation::new(Duration::from_secs_f64(
        for_ms.unwrap_or(1000.).max(1.) / 1000.,
    ))
    .with_max_fps(10.);
    if for_ms.is_none() {
        animation = animation.repeat();
    }
    line.with_animation(id, animation, move |line, _| {
        line.child(text(changed.elapsed().as_secs_f64() * 1000.))
    })
    .into_any_element()
}

pub(super) fn elapsed(n: &SNode, line: Div, ms: f64, running: bool) -> AnyElement {
    if running {
        ticked(
            ("agent-clock", n.ord as usize),
            line,
            n.changed,
            None,
            move |elapsed| fmt_ms(ms + elapsed),
        )
    } else {
        line.child(fmt_ms(ms)).into_any_element()
    }
}

fn first_line(s: &str) -> String {
    let mut lines = s.lines().map(str::trim).filter(|s| !s.is_empty());
    let first = lines.next().unwrap_or_default();
    if lines.next().is_some() {
        format!("{first} …")
    } else {
        first.to_owned()
    }
}

pub(super) fn current_tool(n: &SNode) -> Option<Div> {
    let tool = n.obj("tool")?;
    let name = tool.get("name")?.as_str()?;
    let intent = tool
        .get("intent")
        .map(prop_value)
        .filter(|i| !i.trim().is_empty());
    let age = tool.get("age").and_then(Value::as_f64);
    Some(
        row()
            .min_w_0()
            .gap_2()
            .font_family("JetBrains Mono")
            .text_size(px(11.5))
            .child(glyph("\u{e06f}", 11., tint(BLUE)))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(clean(name).into_owned()),
            )
            .when_some(intent, |r, intent| {
                r.child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(rgb(MUTED))
                        .id(("agent-tool-intent", n.ord as usize))
                        .tooltip(crate::inventory::tip(&intent))
                        .child(first_line(&intent)),
                )
            })
            .when_some(age, |r, age| {
                r.child(ticked(
                    ("agent-tool-clock", n.ord as usize),
                    div().flex_none().text_color(rgb(MUTED)),
                    n.changed,
                    None,
                    move |delta| fmt_ms(age + delta),
                ))
            }),
    )
}

fn retry_label(attempt: f64, max: f64, remaining_ms: f64) -> String {
    let head = format!("retry {}/{}", attempt as i64, max as i64);
    if remaining_ms > 50. {
        format!("{head} in {}", fmt_ms(remaining_ms))
    } else {
        head
    }
}

pub(super) fn retry(n: &SNode) -> Option<Div> {
    let r = n.obj("retry")?;
    let num = |key: &str| r.get(key).and_then(Value::as_f64).unwrap_or_default();
    let (attempt, max) = (num("attempt"), num("max"));
    let duration = num("delay") - num("age");
    let remaining = duration - n.changed.elapsed().as_secs_f64() * 1000.;
    let line = div().flex_none();
    let countdown = if remaining > 50. {
        ticked(
            ("agent-retry", n.ord as usize),
            line,
            n.changed,
            Some(remaining),
            move |delta| retry_label(attempt, max, duration - delta),
        )
    } else {
        line.child(retry_label(attempt, max, remaining))
            .into_any_element()
    };
    Some(
        row()
            .min_w_0()
            .gap_1()
            .text_size(px(11.5))
            .text_color(tint(GOLD))
            .child(countdown)
            .when_some(
                r.get("error")
                    .and_then(Value::as_str)
                    .map(clean)
                    .filter(|s| !s.trim().is_empty()),
                |line, reason| {
                    line.child(
                        div()
                            .min_w_0()
                            .truncate()
                            .id(("agent-retry-reason", n.ord as usize))
                            .tooltip(crate::inventory::tip(&reason))
                            .child(format!("· {}", first_line(&reason))),
                    )
                },
            ),
    )
}

#[cfg(test)]
mod tests {
    use super::{clock, present, retry_label, stats_line};
    use serde_json::json;

    #[test]
    fn transcript_fills_missing_identity_without_replacing_wire_facts() {
        assert_eq!(
            present(Some("reviewer"), Some("implementer")),
            Some("reviewer")
        );
        assert_eq!(present(Some(""), Some("high")), Some("high"));
    }

    #[test]
    fn running_uses_age_and_finished_uses_took_even_if_both_arrive() {
        let stats = json!({"age":1250,"took":1000});
        let stats = stats.as_object().unwrap();
        assert_eq!(clock(stats, true), Some(1250.));
        assert_eq!(clock(stats, false), Some(1000.));
    }

    #[test]
    fn usage_keeps_requests_context_and_subcent_cost() {
        let stats = json!({"tools":1, "requests":7, "tokens":2900, "context":0.42,"cost":0.004});
        assert_eq!(
            stats_line(stats.as_object().unwrap()),
            "1 tool · 7 req · 2.9k tok · 42% ctx · $0.004"
        );
        let stats = json!({"context":4300,"contextLabel":"51%","cost":0.21});
        assert_eq!(stats_line(stats.as_object().unwrap()), "51% ctx · $0.21");
    }

    #[test]
    fn retry_count_stays_visible_after_the_countdown() {
        assert_eq!(retry_label(2., 3., 3400.), "retry 2/3 in 3.4s");
        assert_eq!(retry_label(2., 3., -150.), "retry 2/3");
    }
}
