//! Surfaces owned by omp (including a restored draft) keep their input in omp.
use crate::{
    Deck,
    chrome::{ink as rgb, *},
};
use deck_term::{input::Mods, native::KeyEvent};
use desktop::{
    chat_events::{self, Click},
    snap::{SNode, Snap},
};
use gpui::{prelude::*, *};
mod action;
mod data;
mod editor;
mod picker;

use action::{Gesture, glyph};
pub(crate) use data::{copy_text, table};

impl Deck {
    pub(super) fn omp_key(
        &mut self,
        uid: u64,
        name: &str,
        text: Option<&str>,
        mods: Mods,
        repeat: bool,
    ) {
        let Some(term) = self.desktop.terminal_mut(uid) else {
            return;
        };
        if !term.tsp().live() || term.input_held() {
            return;
        }
        self.live.keys.route(
            term,
            &[
                KeyEvent::Key {
                    name,
                    pressed: true,
                    repeat,
                    mods,
                    text,
                },
                KeyEvent::Key {
                    name,
                    pressed: false,
                    repeat: false,
                    mods,
                    text: None,
                },
            ],
            mods,
        );
    }
    pub(super) fn omp_escape(&mut self) {
        if let Some(uid) = self.desktop.active() {
            self.omp_key(uid, "escape", None, Mods::default(), false);
        }
    }
    pub(super) fn omp_dock(&self, cx: &Context<Self>) -> Div {
        let snap = &self.live.snap;
        let mut body = column().gap_1();
        if let Some(dock) = snap.region("dock") {
            fn append(
                deck: &Deck,
                snap: &Snap,
                root: &SNode,
                mut body: Div,
                cx: &Context<Deck>,
            ) -> Div {
                for n in snap
                    .kids(root)
                    .filter(|n| !n.hidden() && !matches!(n.kind.as_str(), "spacer" | "toast"))
                {
                    if n.role_under("omp.working")
                        || n.role_under("omp.queue")
                        || n.role_under("omp.jobs")
                        || n.kind == "jobs"
                    {
                        body = body.child(deck.omp_node(snap, n, cx));
                    } else if !n.role_under("omp.editor") {
                        body = append(deck, snap, n, body, cx);
                    }
                }
                body
            }
            body = append(self, snap, dock, body, cx);
        }
        div().child(body.id("omp-jobs").max_h(px(156.)).overflow_y_scroll())
    }
    pub(super) fn omp_screen(&mut self, w: &mut Window, cx: &mut Context<Self>) -> Div {
        let Some(uid) = self.desktop.active() else {
            return div();
        };
        let focus = self.live.remote_focus.get_or_insert_with(|| {
            let f = cx.focus_handle();
            if !self.was_modal {
                f.focus(w, cx);
            }
            f
        });
        if !self.was_modal && std::mem::take(&mut self.request_focus) {
            focus.focus(w, cx);
        }
        let focus = focus.clone();
        let page = self.live.page.is_some();
        let snap = self.live.page.as_ref().unwrap_or(&self.live.snap);
        let mut content = column()
            .id(("omp-controls", uid))
            .gap_2()
            .overflow_y_scroll()
            .px_3()
            .py_2()
            .min_h_0();
        for region in ["main", "layer", "dock"] {
            if !page && region == "main" {
                continue;
            }
            if let Some(root) = snap.region(region) {
                for n in snap
                    .kids(root)
                    .filter(|n| !n.hidden() && n.kind != "spacer")
                {
                    content = content.child(self.omp_node(snap, n, cx));
                }
            }
        }
        let name = if page {
            if snap.title.trim().is_empty() {
                snap.region("main")
                    .and_then(|m| {
                        snap.kids(m)
                            .find_map(|c| c.role().strip_prefix("omp.app.")?.split('.').next())
                    })
                    .filter(|r| !r.is_empty())
                    .map_or_else(
                        || "Session page".to_owned(),
                        |r| {
                            let mut chars = r.chars();
                            let mut title: String = chars
                                .next()
                                .into_iter()
                                .flat_map(char::to_uppercase)
                                .collect();
                            title.push_str(chars.as_str());
                            title
                        },
                    )
            } else {
                snap.title.clone()
            }
        } else if let Some(agent) = chat_events::viewing(snap) {
            format!("Viewing · {agent}")
        } else if snap.composer().is_some_and(|e| !e.text().is_empty()) {
            "Session draft".into()
        } else {
            "Session controls".into()
        };
        let take = focus.clone();
        let keys = focus.clone();
        column()
            .track_focus(&focus)
            .tab_group()
            .tab_index(0)
            .tab_stop(false)
            .border_color(rgb(LINE))
            .bg(rgb(PANEL))
            .min_h_0()
            .when(page, |d| d.flex_1().border_t_1())
            .when(!page, |d| {
                d.max_h(relative(0.58))
                    .mt_2()
                    .rounded_xl()
                    .border_1()
                    .shadow_md()
                    .overflow_hidden()
            })
            .on_mouse_down(MouseButton::Left, move |_, w, cx| take.focus(w, cx))
            .on_key_down(cx.listener(move |d, e: &KeyDownEvent, w, cx| {
                if d.was_modal
                    || d.questions.open
                    || d.preferences.is_some()
                    || d.commands.is_some()
                    || d.picker.is_some()
                {
                    return;
                }
                // A later keystroke supersedes a pending synthetic Tab.
                d.live.completion = None;
                let k = &e.keystroke;
                let m = &k.modifiers;
                let at_omp = keys.is_focused(w);
                if !m.control && !m.alt && !m.platform {
                    if k.key == "f6" {
                        // Tab belongs to omp (completion, fields and page navigation).
                        // F6 explicitly enters or leaves the native controls.
                        if at_omp {
                            w.focus_next(cx);
                        } else {
                            keys.focus(w, cx);
                        }
                        cx.stop_propagation();
                        return;
                    }
                    if !at_omp {
                        match k.key.as_str() {
                            "tab" => {
                                if m.shift {
                                    w.focus_prev(cx);
                                } else {
                                    w.focus_next(cx);
                                }
                                cx.stop_propagation();
                                return;
                            }
                            // GPUI turns these into a click on key release.
                            "enter" | "space" => return,
                            _ => {}
                        }
                    }
                }
                if k.key == "enter"
                    && !m.control
                    && !m.alt
                    && !m.shift
                    && !m.platform
                    && d.live.page.is_none()
                    && let Some(models) = d.desktop.completion_screen(uid, &d.live.snap)
                {
                    if models {
                        d.open_models(cx);
                    }
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                if d.field_key(uid, k, cx) {
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                if e.prefer_character_input && k.key_char.is_some() {
                    return;
                }
                if k.key_char.is_some() {
                    d.live.preedit.clear();
                }
                d.omp_key(
                    uid,
                    &k.key,
                    k.key_char.as_deref(),
                    Mods {
                        ctrl: m.control,
                        alt: m.alt,
                        shift: m.shift,
                    },
                    e.is_held,
                );
                cx.stop_propagation();
                cx.notify();
            }))
            .child(
                row()
                    .px_2()
                    .flex_shrink_0()
                    .py_1()
                    .bg(rgb(SELECT))
                    .border_b_1()
                    .border_color(rgb(LINE))
                    .child(icon(if page { "\u{e181}" } else { "\u{e1f9}" }).text_color(rgb(BLUE)))
                    .child(heading(name).text_size(px(13.)).flex_1())
                    .child(
                        action::focusable(button("omp-back"))
                            .child(if page { "Back to chat · Esc" } else { "Esc" })
                            .tooltip(crate::inventory::tip(
                                "Close this screen (Esc) · Focus controls (F6)",
                            ))
                            .on_click(cx.listener(move |d, _, _, cx| {
                                if d.desktop.active() == Some(uid) && !d.was_modal {
                                    d.omp_key(uid, "escape", None, Mods::default(), false);
                                    cx.notify();
                                }
                            })),
                    ),
            )
            .child(content)
    }
    fn omp_node(&self, s: &Snap, n: &SNode, cx: &Context<Self>) -> Div {
        if n.hidden() || matches!(n.kind.as_str(), "spacer" | "toast") {
            return div();
        }
        // In a restored draft omp sends a second copy of the status strip.
        // Keep the editor actions here; the session dock already owns the facts.
        if self.live.page.is_none() {
            match n.role() {
                "omp.composer.context" | "omp.composer.usage" => return div(),
                "omp.composer.extras" => {
                    let mut extras = row().flex_1().min_w_0().flex_wrap();
                    for child in s.kids(n).filter(|c| {
                        !matches!(
                            c.click(),
                            Some("status.git" | "status.context" | "status.cost")
                        )
                    }) {
                        extras = extras.child(self.omp_node(s, child, cx));
                    }
                    return extras;
                }
                "omp.composer.model" => {
                    let bar = self.desktop.bar();
                    let model = s
                        .kids(n)
                        .find(|c| c.kind == "text" && !c.text().is_empty())
                        .map_or(bar.model_name.as_str(), SNode::text);
                    let effort = s
                        .kids(n)
                        .find_map(|c| c.str("level"))
                        .or(bar.level.as_deref());
                    let b = button("draft-model")
                        .bg(rgb(SELECT))
                        .border_color(rgb(LINE))
                        .child(icon("\u{e412}").text_color(rgb(BLUE)))
                        .child(
                            heading(if model.is_empty() { "Model" } else { model }.to_owned())
                                .text_size(px(13.)),
                        )
                        .when_some(effort, |b, e| {
                            b.child(label(e.to_owned()).text_color(rgb(TEAL)))
                        })
                        .child(icon("\u{e06d}").text_size(px(13.)));
                    return row().min_w_0().child(if n.flag("disabled") {
                        b.opacity(0.5).cursor_not_allowed()
                    } else {
                        self.bind_screen_action(b, s, n, Gesture::Models, cx)
                    });
                }
                _ => {}
            }
        }
        if n.kind == "list" && s.kids(n).all(|it| it.kind == "item") {
            return self.remote_list(s, n, cx);
        }
        if matches!(n.kind.as_str(), "tabs" | "picker") {
            return self.remote_picker(s, n, cx);
        }
        if matches!(n.kind.as_str(), "editor" | "input") {
            return self.remote_editor(s, n, cx);
        }
        let action = n.click().is_some() || n.dblclick().is_some();
        let offered = self.offered_controls(s, n, cx);
        if n.kind == "rule" {
            return div().w_full().h(px(1.)).my_1().flex_none().bg(rgb(LINE));
        }
        if n.kind == "icon" {
            let content = if action {
                self.screen_button(s, n, cx)
            } else {
                let Some(name) = n.str("name") else {
                    return div();
                };
                glyph(name)
                    .id(("omp-icon", n.ord as usize))
                    .text_color(rgb(n.tone().map_or(MUTED, |_| action::tone(n))))
                    .when_some(n.str("title").or_else(|| n.str("aria")), |d, text| {
                        d.tooltip(crate::inventory::tip(&data::clean(text)))
                    })
            };
            return row().flex_none().gap_1().child(content).children(offered);
        }
        if n.kind == "button" {
            return row()
                .gap_1()
                .min_w_0()
                .child(self.screen_button(s, n, cx))
                .children(offered);
        }
        if n.kind == "image" {
            let alt = n.str("alt").unwrap_or("Image");
            let image = n.str("blob").and_then(|id| self.live.surface_image(s, id));
            let content = div()
                .id(("omp-image", n.ord as usize))
                .self_start()
                .max_w_full()
                .rounded_lg()
                .overflow_hidden()
                .border_1()
                .border_color(rgb(LINE))
                .aria_label(alt.to_owned())
                .tooltip(crate::inventory::tip(alt));
            let content = if let Some(image) = image {
                let height = n.num("h").map_or(200., |h| (h as f32).clamp(24., 220.));
                let body = img(image)
                    .object_fit(ObjectFit::Contain)
                    .max_w_full()
                    .h(px(height));
                let content = content.child(body);
                if n.flag("disabled") {
                    content.opacity(0.5)
                } else {
                    self.bind_screen_action(
                        content.cursor_pointer().hover(lift),
                        s,
                        n,
                        if action {
                            Gesture::Click
                        } else {
                            Gesture::Zoom
                        },
                        cx,
                    )
                }
            } else {
                content.p_2().child(label(alt.to_owned()))
            };
            return column().gap_1().child(content).children(offered);
        }

        let data = match n.kind.as_str() {
            "table" => data::table(n),
            "kv" => data::key_values(n),
            "diff" => data::diff(n),
            "json" | "code" | "pre" | "ansi" | "rows" => data::code(n),
            _ => None,
        };
        let framed = matches!(
            n.kind.as_str(),
            "card" | "section" | "overlay" | "tool" | "agent"
        );
        let fold =
            n.flag("collapsible") || n.role_under("omp.thinking") || n.click() == Some("toggle");
        let collapsed = fold && n.flag("collapsed");
        let selected = n.flag("selected") || s.focus.as_deref() == Some(&n.id);
        let picked = n.str("mark") == Some("pick");
        let mut body = if matches!(n.kind.as_str(), "row" | "status") {
            row().flex_wrap()
        } else {
            column()
        };
        body = body
            .min_w_0()
            .flex_shrink_0()
            .gap_1()
            .when(selected || picked, |d| d.bg(rgb(SELECT)).rounded_md())
            .when(picked, |d| d.border_1().border_color(rgb(BLUE)).p_1())
            .when(n.str("mark") == Some("drop"), |d| d.opacity(0.56));

        if framed || fold {
            let edge = if n.tone().is_some()
                || matches!(n.str("status"), Some("error" | "pending" | "running"))
            {
                action::tone(n)
            } else {
                LINE
            };
            let section = n.kind == "section";
            let modal_layer = n.kind == "overlay"
                && s.region("layer")
                    .is_some_and(|layer| n.parent.as_deref() == Some(&layer.id))
                && n.get("anchor").and_then(|a| a.get("caret")).is_none()
                && (n.flag("modal") || n.str("anchor").is_none_or(|a| a == "center"));
            let head_ref = n
                .str("head")
                .and_then(|id| s.kids(n).find(|c| c.id == id && !c.hidden()))
                .or_else(|| {
                    (n.get("head").is_none() && n.role_under("omp.thinking"))
                        .then(|| s.kids(n).find(|c| !c.hidden()))
                        .flatten()
                });
            let kids = || {
                s.kids(n)
                    .filter(|c| !c.hidden() && head_ref.is_none_or(|h| c.id != h.id))
            };
            let can_fold = fold
                && (collapsed || kids().any(|c| !matches!(c.kind.as_str(), "spacer" | "toast")));
            let caption = head_ref
                .is_none()
                .then(|| {
                    n.get("head")
                        .and_then(data::value_text)
                        .or_else(|| data::node_text(n))
                })
                .flatten();
            let mut frame = body.gap_0().when(n.str("variant") != Some("bare"), |d| {
                d.w_full()
                    .rounded_lg()
                    .border_1()
                    .border_color(rgb(edge))
                    .bg(rgb(PANEL))
            });
            let has_caption = caption.is_some() || head_ref.is_some();
            if has_caption || can_fold || action || offered.is_some() || modal_layer {
                let mut bar = row()
                    .min_w_0()
                    .gap_1()
                    .px_2()
                    .py_1()
                    .bg(rgb(SELECT))
                    .rounded_t_lg();
                if !collapsed && (data.is_some() || kids().next().is_some()) {
                    bar = bar.border_b_1().border_color(rgb(LINE));
                }
                let caption = div()
                    .min_w_0()
                    .flex_1()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(12.))
                    .children(caption);
                if can_fold {
                    let tip = if collapsed { "Expand" } else { "Collapse" };
                    let control = button(("omp-fold", n.ord as usize))
                        .aria_expanded(!collapsed)
                        .aria_label(tip)
                        .tooltip(crate::inventory::tip(tip))
                        .when(head_ref.is_none(), |d| d.flex_1())
                        .child(glyph(if collapsed {
                            "chevron-right"
                        } else {
                            "chevron-down"
                        }))
                        .children(head_ref.is_none().then_some(caption));
                    bar = bar.child(if n.flag("disabled") {
                        control.opacity(0.5).cursor_not_allowed()
                    } else {
                        self.bind_screen_action(control, s, n, Gesture::Fold, cx)
                    });
                } else if head_ref.is_none() {
                    bar = bar.child(caption);
                }
                if let Some(head) = head_ref {
                    bar = bar.child(div().min_w_0().flex_1().child(self.omp_node(s, head, cx)));
                }
                if action && n.click() != Some("toggle") {
                    bar = bar.child(self.screen_button(s, n, cx));
                }
                if modal_layer && !n.flag("disabled") {
                    let close = button(("omp-close", n.ord as usize))
                        .p_1()
                        .aria_label("Close")
                        .tooltip(crate::inventory::tip("Close"))
                        .child(glyph("x"));
                    bar = bar.child(self.bind_screen_action(close, s, n, Gesture::Close, cx));
                }
                frame = frame.child(bar.children(offered));
            }
            if !collapsed {
                frame = frame.child(
                    column()
                        .gap_2()
                        .when(section, |d| d.p_1())
                        .when(!section, |d| d.p_2())
                        .children(data)
                        .children(kids().map(|c| self.omp_node(s, c, cx))),
                );
            }
            return frame;
        }
        if action {
            body = body.child(self.screen_button(s, n, cx));
        }
        if let Some(data) = data {
            body = body.child(data);
        } else if !action {
            let text = if n.kind == "md" && !n.text().is_empty() {
                let (text, spans) = crate::live::markdown(n.text());
                Some(
                    StyledText::new(text)
                        .with_highlights(spans)
                        .into_any_element(),
                )
            } else {
                data::node_text(n)
            };
            if let Some(text) = text {
                body = body.child(match n.kind.as_str() {
                    "badge" | "kbd" => data::badge(text, action::tone(n)),
                    "seg" => row().gap_1().children(n.str("icon").map(glyph)).child(text),
                    _ => div().min_w_0().whitespace_normal().child(text),
                });
            }
        }
        body.children(offered)
            .children(s.kids(n).map(|c| self.omp_node(s, c, cx)))
    }
}
