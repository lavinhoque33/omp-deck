use super::*;

pub(super) enum Gesture {
    Click,
    Fold,
    Zoom,
    Close,
    Outside,
    Models,
    /// Give the field omp's keys.
    Focus,
    Offered(String),
}

#[derive(Clone)]
pub(super) struct DocFence {
    sf: String,
    resets: u64,
    epoch: Option<u64>,
}

impl DocFence {
    pub(super) fn new(s: &Snap) -> Self {
        Self {
            sf: s.sf.clone(),
            resets: s.resets,
            epoch: s.stamp.map(|(_, epoch)| epoch),
        }
    }

    pub(super) fn matches(&self, s: &Snap) -> bool {
        self.sf == s.sf && self.resets == s.resets && self.epoch == s.stamp.map(|(_, epoch)| epoch)
    }
}

#[derive(Clone)]
pub(super) struct NodeFence {
    doc: DocFence,
    id: String,
    generation: u64,
}

impl NodeFence {
    pub(super) fn new(s: &Snap, n: &SNode) -> Self {
        Self {
            doc: DocFence::new(s),
            id: n.id.clone(),
            generation: n.gen_,
        }
    }

    pub(super) fn same_node(&self, s: &Snap, n: &SNode) -> bool {
        self.doc.matches(s) && self.id == n.id
    }

    pub(super) fn id(&self) -> &str {
        &self.id
    }

    pub(super) fn matches(&self, s: &Snap, n: &SNode) -> bool {
        self.same_node(s, n) && self.generation == n.gen_
    }

    pub(super) fn get<'s>(&self, s: &'s Snap) -> Option<&'s SNode> {
        s.get(&self.id)
            .filter(|n| self.matches(s, n) && !n.hidden() && !n.flag("disabled"))
    }
}

pub(super) struct Dismissal {
    uid: u64,
    doc: DocFence,
    node: Option<NodeFence>,
    redirect: bool,
    action: Option<String>,
}

fn front_layer(s: &Snap) -> Option<&SNode> {
    s.kids(s.region("layer")?)
        .filter(|n| !n.hidden() && matches!(n.kind.as_str(), "picker" | "overlay"))
        .last()
}

impl Dismissal {
    fn new(uid: u64, s: &Snap, node: Option<&SNode>, redirect: bool, action: Option<&str>) -> Self {
        Self {
            uid,
            doc: DocFence::new(s),
            node: node.map(|n| NodeFence::new(s, n)),
            redirect,
            action: action.map(str::to_owned),
        }
    }

    fn matches(&self, s: &Snap) -> bool {
        self.doc.matches(s)
            && match &self.node {
                Some(fence) => fence.get(s).is_some_and(|n| {
                    // An addressed close action cannot escape into a different surface.
                    // Unaddressed Escape only belongs to the same top layer.
                    self.action.is_some() || front_layer(s).is_some_and(|top| top.id == n.id)
                }),
                None => front_layer(s).is_none(),
            }
    }
}

/// Native controls remain reachable without taking Tab away from omp's editor.
pub(super) fn focusable(b: Stateful<Div>) -> Stateful<Div> {
    b.role(Role::Button)
        .tab_index(0)
        .focus_visible(|style| lift(style).text_color(rgb(INK)))
}

pub(super) fn glyph(name: &str) -> Div {
    icon(desktop::chat_glyph(name))
        .text_size(px(14.))
        .flex_none()
}

pub(super) fn tone(n: &SNode) -> u32 {
    tone_named(n.tone().or_else(|| n.str("status")))
}

pub(super) fn tone_named(tone: Option<&str>) -> u32 {
    match tone {
        Some("success" | "ok" | "done") => TEAL,
        Some("warning" | "warn") => GOLD,
        Some("error" | "danger" | "failed") => crate::live::DANGER,
        Some("muted" | "dim") => MUTED,
        _ => BLUE,
    }
}

impl Deck {
    pub(super) fn remote_doc(&self) -> &Snap {
        self.live.page.as_ref().unwrap_or(&self.live.snap)
    }

    fn can_dismiss_omp(&self, uid: u64) -> bool {
        self.desktop.active() == Some(uid)
            && self.active.is_some_and(|i| {
                let tab = &self.tabs[i];
                tab.uid == uid && !tab.exited && !tab.terminal
            })
    }

    pub(super) fn hosted_input(&self, uid: u64) -> bool {
        self.can_dismiss_omp(uid)
            && !self.was_modal
            && !self.questions.open
            && self.live.hosted.hidden.is_none()
    }

    pub(crate) fn omp_redirect(&mut self, hidden: Option<desktop::RedirectSurface>, esc: bool) {
        self.live.hosted.hidden = hidden;
        if self.live.hosted_page().is_none() {
            self.live.hosted.rewind.clear();
        }
        if self.live.hosted.hud.as_ref().is_some_and(|hud| {
            let doc = self.remote_doc();
            !hud.doc.matches(doc) || doc.get(&hud.id).is_none_or(|n| n.hidden())
        }) {
            self.live.hosted.hud = None;
        }
        if !esc {
            return;
        }
        let Some(uid) = self
            .desktop
            .active()
            .filter(|&uid| self.can_dismiss_omp(uid))
        else {
            return;
        };
        let doc = self.remote_doc();
        let node = match &self.live.hosted.hidden {
            Some(desktop::RedirectSurface::Page(sf)) if sf == &doc.sf => front_layer(doc),
            Some(desktop::RedirectSurface::Node(id)) => {
                let Some(n) = doc.get(id) else { return };
                Some(n)
            }
            _ => return,
        };
        self.live.hosted.dismissal = Some(Dismissal::new(uid, doc, node, true, None));
    }

    /// Keep only the explicitly requested dismissal while an injected command owns input.
    /// A changed session, display mode, document, top layer, or node invalidates it.
    pub(crate) fn flush_omp_dismissal(&mut self) {
        let Some(request) = self.live.hosted.dismissal.take() else {
            return;
        };
        let uid = request.uid;
        if !self.can_dismiss_omp(uid)
            || (!request.redirect && !self.hosted_input(uid))
            || (request.redirect && self.live.hosted.hidden.is_none())
            || !request.matches(self.remote_doc())
        {
            return;
        }
        let Some(term) = self.desktop.terminal_mut(uid) else {
            return;
        };
        if !term.tsp().live() {
            return;
        }
        if term.input_held() {
            self.live.hosted.dismissal = Some(request);
            return;
        }
        if let Some(act) = request.action {
            let Some(node) = request.node else { return };
            self.desktop
                .chat_event(uid, chat_events::action(&request.doc.sf, &node.id, &act));
        } else {
            self.send_omp_key(uid, "escape", None, Mods::default(), false);
        }
    }

    pub(super) fn dismiss_omp(&mut self, uid: u64) {
        if !self.hosted_input(uid) {
            return;
        }
        if self.live.hosted.hud.take().is_some() {
            return;
        }
        let doc = self.remote_doc();
        let node = front_layer(doc);
        if node.is_some() || self.live.hosted_page().is_some() {
            self.live.hosted.dismissal = Some(Dismissal::new(uid, doc, node, false, None));
            self.flush_omp_dismissal();
        } else {
            // A composer Escape can interrupt a turn, so never replay it later.
            self.omp_key(uid, "escape", None, Mods::default(), false);
        }
    }

    pub(crate) fn return_to_omp(&self, e: &ClickEvent, w: &mut Window, cx: &mut Context<Self>) {
        if matches!(e, ClickEvent::Mouse(_))
            && let Some(focus) = &self.live.remote_focus
        {
            focus.focus(w, cx);
        }
    }
}
impl Surface<'_> {
    pub(super) fn back_action(
        &self,
        s: &Snap,
        cx: &Context<Deck>,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static + use<> {
        let owner = cx.weak_entity();
        let uid = self.uid;
        let fence = Dismissal::new(uid, s, front_layer(s), false, None);
        move |_, _, cx| {
            let _ = owner.update(cx, |d, cx| {
                if d.hosted_input(uid) && fence.matches(d.remote_doc()) {
                    d.live.hosted.hud = None;
                    d.dismiss_omp(uid);
                    cx.stop_propagation();
                    cx.notify();
                }
            });
        }
    }

    pub(super) fn screen_gesture(
        &self,
        s: &Snap,
        n: &SNode,
        gesture: Gesture,
        cx: &Context<Deck>,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static + use<> {
        let uid = self.uid;
        let fence = NodeFence::new(s, n);
        let owner = cx.weak_entity();
        move |e, w, cx| {
            let _ = owner.update(cx, |d, cx| {
                if !d.hosted_input(uid) || d.plan_waits_for(&fence.id, cx) {
                    return;
                }
                let doc = d.remote_doc();
                let Some(n) = fence
                    .get(doc)
                    .filter(|n| !d.live.hosted.hides_branch(doc, n))
                else {
                    return;
                };
                if matches!(gesture, Gesture::Close | Gesture::Outside) {
                    let outside = n
                        .obj("actions")
                        .and_then(|actions| actions.get("outside"))
                        .and_then(serde_json::Value::as_str);
                    let action = if matches!(gesture, Gesture::Outside) {
                        outside.or_else(|| super::layers::close_action(n))
                    } else {
                        super::layers::close_action(n).or(outside)
                    };
                    d.live.hosted.dismissal =
                        Some(Dismissal::new(uid, doc, Some(n), false, action));
                    cx.stop_propagation();
                    d.return_to_omp(e, w, cx);
                    d.flush_omp_dismissal();
                    cx.notify();
                    return;
                }
                if matches!(gesture, Gesture::Focus) {
                    cx.stop_propagation();
                    d.desktop
                        .chat_event(uid, chat_events::focus_field(&doc.sf, &n.id));
                    d.return_to_omp(e, w, cx);
                    cx.notify();
                    return;
                }
                let act = match &gesture {
                    Gesture::Click => {
                        let name = if e.click_count() == 2 {
                            n.dblclick().or_else(|| n.click())
                        } else {
                            n.click()
                        };
                        let Some(name) = name else { return };
                        name
                    }
                    Gesture::Fold => "toggle",
                    Gesture::Zoom => "zoom",
                    Gesture::Close | Gesture::Outside | Gesture::Focus => return,
                    Gesture::Models => "status.model",
                    Gesture::Offered(act) => act.as_str(),
                };
                cx.stop_propagation();
                d.return_to_omp(e, w, cx);
                match act {
                    "status.model" => return d.command(desktop::NativeAction::Models, cx),
                    "status.cost" => return d.command(desktop::NativeAction::Usage, cx),
                    "agents.open" => return d.command(desktop::NativeAction::Agents, cx),
                    _ => {}
                }
                match chat_events::resolve_click(doc, n, act, n.flag("collapsed")) {
                    Click::Toggle(event) | Click::Send(event) => {
                        if act == "dictation.toggle"
                            && !d.needs_omp_controls()
                            && !d.prepare_dictation(uid, cx)
                        {
                            return;
                        }
                        if let deck_tsp::wire::Event::Action { ref act, .. } = event
                            && act == "open-editor"
                        {
                            d.live.hosted.doc = None;
                        }
                        d.desktop.chat_event(uid, event);
                    }
                    Click::Copy => {
                        let text = data::copy_text(doc, n);
                        if !text.is_empty() {
                            cx.write_to_clipboard(ClipboardItem::new_string(text));
                        }
                    }
                    Click::Open => {
                        if let Some(url) = n
                            .str("href")
                            .or_else(|| n.str("text"))
                            .filter(|url| crate::links::opens(url))
                        {
                            crate::links::open(url, cx);
                        }
                    }
                    Click::Zoom => {
                        let image = n.str("blob").and_then(|id| d.live.surface_image(doc, id));
                        d.live.zoom = image.map(Into::into);
                    }
                }
                cx.notify();
            });
        }
    }

    pub(super) fn bind_screen_action(
        &self,
        b: Stateful<Div>,
        s: &Snap,
        n: &SNode,
        gesture: Gesture,
        cx: &Context<Deck>,
    ) -> Stateful<Div> {
        focusable(b).on_click(self.screen_gesture(s, n, gesture, cx))
    }

    pub(super) fn screen_button(&self, s: &Snap, n: &SNode, cx: &Context<Deck>) -> Stateful<Div> {
        let enabled = (n.click().is_some() || n.dblclick().is_some()) && !n.flag("disabled");
        let toggle = n.click() == Some("toggle");
        let pressed = n.role().ends_with(".set") || n.flag("on") || n.flag("pressed");
        let symbol = if n.kind == "icon" {
            n.str("name")
        } else if n.role() == "omp.composer.send" {
            Some("send")
        } else {
            n.str("icon")
        };
        let tip = n
            .str("aria")
            .or_else(|| n.str("title"))
            .filter(|s| !s.is_empty());
        // For icon-only buttons, title is a hover hint, not the visible caption.
        let name = if n.kind == "icon" {
            None
        } else {
            desktop::prop(n, "text")
                .or_else(|| desktop::prop(n, "label"))
                .or_else(|| {
                    (!n.arr("spans").is_empty())
                        .then(|| desktop::node_plain(n))
                        .filter(|s| !s.is_empty())
                })
        };
        // omp also sends named actions (including the subagent composer's Stop)
        // as clickable text, not just button nodes.
        let labeled = name.is_some() && matches!(n.kind.as_str(), "button" | "text");
        let semantic = if n.str("variant") == Some("danger") || n.role() == "omp.composer.stop" {
            Some(crate::live::DANGER)
        } else if labeled
            && matches!(
                n.tone(),
                Some("success" | "ok" | "warning" | "warn" | "danger" | "error")
            )
        {
            Some(tone(n))
        } else {
            None
        };
        // The choice Enter takes: omp's `primary`, which it also names by an accent tone.
        let primary = n.kind == "button"
            && !pressed
            && enabled
            && (n.str("variant") == Some("primary") || n.tone() == Some("accent"));
        let mut b = if primary {
            accent_button(("omp-action", n.ord as usize))
        } else if let Some(color) = semantic.filter(|_| enabled && !pressed) {
            toned_button(("omp-action", n.ord as usize), color)
        } else if enabled {
            button(("omp-action", n.ord as usize))
        } else {
            row()
                .id(("omp-action", n.ord as usize))
                .px_2()
                .py_1()
                .rounded_lg()
                .border_1()
                .border_color(transparent_black())
                .when(n.flag("disabled"), |b| b.opacity(0.5).cursor_not_allowed())
        };
        b = b
            .flex_none()
            .when(
                !toggle
                    && !primary
                    && (pressed
                        || (semantic.is_none()
                            && (labeled
                                || (n.kind == "button" && n.str("variant") != Some("quiet"))))),
                |b| {
                    if pressed {
                        chosen(b)
                    } else if enabled {
                        raised(b)
                    } else {
                        crate::chrome::neutral(b)
                    }
                },
            )
            .when(n.role() == "omp.composer.send" && enabled, raised)
            // Full pages keep full-size controls, and the composer's match its own row.
            .when(
                self.live.hosted_page().is_none() && !n.role_under("omp.composer"),
                crate::chrome::compact,
            )
            .when(toggle, |b| {
                let collapsed = n.flag("collapsed");
                b.aria_expanded(!collapsed).child(glyph(if collapsed {
                    "chevron-right"
                } else {
                    "chevron-down"
                }))
            })
            .when_some(symbol, |b, symbol| b.child(glyph(symbol)));
        if let Some(tip) = tip.or(symbol) {
            b = b.tooltip(crate::inventory::tip(&data::clean(tip)));
        }
        let fallback = || {
            tip.map(str::to_owned)
                .or_else(|| {
                    n.click()
                        .or_else(|| n.dblclick())
                        .map(crate::live::action_label)
                })
                .or_else(|| symbol.map(str::to_owned))
                .unwrap_or_default()
        };
        let accessible = tip
            .map(str::to_owned)
            .or_else(|| name.clone())
            .unwrap_or_else(fallback);
        b = b.aria_label(data::clean(&accessible).into_owned());
        if let Some(name) = name.or_else(|| (symbol.is_none() && !toggle).then(fallback)) {
            b = b.child(div().min_w_0().whitespace_normal().child(name));
        }
        if n.kind == "button"
            && !primary
            && s.parent_of(&n.id)
                .is_some_and(|p| p.role() == "omp.actions")
            && !n.arr("keys").is_empty()
        {
            b = b.child(data::keycaps(n.arr("keys")));
        }
        if enabled {
            b = self.bind_screen_action(b, s, n, Gesture::Click, cx);
        }
        b
    }

    pub(super) fn offered_controls(
        &self,
        s: &Snap,
        n: &SNode,
        cx: &Context<Deck>,
    ) -> Option<Stateful<Div>> {
        let dock_job = n.role() == "omp.hud.job";
        let mut actions = crate::live::offered_actions(n)
            .filter(|a| !a.id.is_empty() && (dock_job || Some(a.id) != n.click()))
            .peekable();
        actions.peek()?;
        Some(
            row()
                .id(("omp-offers", n.ord as usize))
                .gap_1()
                .flex_wrap()
                .children(actions.enumerate().map(|(i, a)| {
                    let enabled = !a.disabled && !n.flag("disabled");
                    let name = a.id.split_once('=').map_or(a.id, |(name, _)| name);
                    let text =
                        a.label
                            .map(str::to_owned)
                            .unwrap_or_else(|| match (dock_job, name) {
                                (true, "job.show" | "show") => "Show job details".into(),
                                (true, "job.cancel" | "cancel") => "Cancel job".into(),
                                _ => crate::live::action_label(a.id),
                            });
                    let tip = a
                        .keys
                        .map_or_else(|| text.clone(), |keys| format!("{text} · {keys}"));
                    let id = ("omp-offered", i);
                    let mut control = if enabled {
                        button(id)
                    } else {
                        row().id(id).opacity(0.5).cursor_not_allowed()
                    };
                    control = control
                        .size(px(24.))
                        .p_0()
                        .justify_center()
                        .text_color(rgb(if a.danger || (dock_job && name.ends_with("cancel")) {
                            crate::live::DANGER
                        } else {
                            MUTED
                        }))
                        .aria_label(text)
                        .tooltip(crate::inventory::tip(&tip))
                        .child(glyph(
                            a.glyph.unwrap_or_else(|| crate::live::action_glyph(a.id)),
                        ));
                    if enabled {
                        control = self.bind_screen_action(
                            control,
                            s,
                            n,
                            Gesture::Offered(a.id.to_owned()),
                            cx,
                        );
                    }
                    control
                })),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::prelude::v1::test;

    #[test]
    fn only_holders_that_show_and_offer_nothing_are_skipped() {
        let (_, s) = super::super::hosted_fixture(json!([
            ["add","empty","layer",null,{"id":"empty","k":"col","c":[
                {"id":"empty/a","k":"row"},
                {"id":"empty/b","k":"col","c":[{"id":"empty/b/c","k":"row"}]}
            ]}],
            ["add","deep","layer",null,{"id":"deep","k":"col","c":[
                {"id":"deep/a","k":"row","c":[{"id":"deep/a/t","k":"text","p":{"text":"3 jobs"}}]}
            ]}],
            ["add","click","layer",null,{"id":"click","k":"row","p":{"actions":{"click":"open"}}}],
            ["add","menu","layer",null,{"id":"menu","k":"row","p":{"tools":["job.cancel=1"]}}],
            ["add","image","layer",null,{"id":"image","k":"image"}]
        ]));
        let skipped: Vec<_> = s
            .region("layer")
            .into_iter()
            .flat_map(|root| s.kids(root))
            .filter(|n| super::super::hollow(&s, n))
            .map(|n| n.id.as_str())
            .collect();
        assert_eq!(skipped, ["empty"]);
    }

    #[test]
    fn held_escape_cannot_reach_a_replaced_layer_or_another_surface_epoch() {
        let (mut mirror, mut s) = super::super::hosted_fixture(json!([
            ["add","jobs","layer",null,{"id":"jobs","k":"overlay","p":{"role":"omp.overlay.jobs"}}]
        ]));
        let req = Dismissal::new(13, &s, front_layer(&s), false, None);
        super::super::fixture_frame(
            &mut mirror,
            &mut s,
            2,
            json!([
                ["add","update","jobs",null,{"id":"update","k":"text","p":{"text":"Still running"}}]
            ]),
        );
        assert!(
            req.matches(&s),
            "job updates within the same sheet must not lose the click"
        );
        super::super::fixture_frame(
            &mut mirror,
            &mut s,
            3,
            json!([
                ["add","cover","layer",null,{"id":"cover","k":"picker","p":{"title":"Confirm"}}]
            ]),
        );
        assert!(
            !req.matches(&s),
            "a delayed Esc must not close the new top layer"
        );
        super::super::fixture_frame(
            &mut mirror,
            &mut s,
            4,
            json!([
                ["del","cover"], ["del","jobs"],
                ["add","jobs","layer",null,{"id":"jobs","k":"overlay","p":{"title":"Different jobs"}}]
            ]),
        );
        assert!(
            !req.matches(&s),
            "a reused node id is not the original sheet"
        );

        let new = Dismissal::new(13, &s, front_layer(&s), false, None);
        let doc = mirror.document();
        s.sync(doc, doc.revision(), 1);
        assert!(!new.matches(&s), "a replay must not inherit a queued close");
    }
}
