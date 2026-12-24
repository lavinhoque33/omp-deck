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
mod doc;
mod editor;
pub(crate) mod layers;
mod picker;
mod plan;

use action::{Dismissal, Gesture, NodeFence, glyph};

#[derive(Default)]
pub(crate) struct HostedState {
    hidden: Option<desktop::RedirectSurface>,
    dismissal: Option<Dismissal>,
    hud: Option<NodeFence>,
    hud_phases: std::collections::HashMap<usize, bool>,
    rewind: layers::Rewind,
    pub(crate) anchors: layers::Anchors,
    doc: Option<doc::DocEdit>,
    plan: plan::Plan,
    clock_wake: std::cell::RefCell<Option<(std::time::Instant, Task<()>)>>,
}

impl HostedState {
    pub(crate) fn sync_doc(&mut self, snap: &Snap) {
        if self.doc.as_ref().is_some_and(|doc| !doc.valid(snap)) {
            self.doc = None;
        }
        self.plan.sync(snap);
    }

    pub(crate) fn hides(&self, n: &SNode) -> bool {
        matches!(&self.hidden, Some(desktop::RedirectSurface::Node(id)) if id == &n.id)
    }

    pub(crate) fn hides_branch<'s>(&self, s: &'s Snap, mut n: &'s SNode) -> bool {
        while !n.hidden() && !self.hides(n) {
            let Some(parent) = s.parent_of(&n.id) else {
                return false;
            };
            n = parent;
        }
        true
    }
}

impl crate::live::Conversation {
    pub(crate) fn hosted_page(&self) -> Option<&Snap> {
        self.page.as_ref().filter(|page| {
            !matches!(&self.hosted.hidden,
                Some(desktop::RedirectSurface::Page(sf)) if sf == &page.sf)
        })
    }
}

/// Rendering a split never changes the active session. Each callback captures
/// the displayed pane's uid and revalidates it after capture-phase activation.
struct Surface<'a> {
    deck: &'a Deck,
    live: &'a crate::live::Conversation,
    uid: u64,
}
pub(crate) use data::copy_text;
pub(crate) use editor::{editor_range, replace_selection, secret, select_field};

impl Deck {
    pub(super) fn needs_omp_controls(&self) -> bool {
        self.live
            .interactive_with(self.questions.replacement(&self.live.snap))
    }

    pub(super) fn local_composer_key(
        &mut self,
        uid: u64,
        key: &str,
        mods: Mods,
        cx: &mut Context<Self>,
    ) {
        if self.desktop.active() == Some(uid)
            && self.active.is_some_and(|i| {
                let tab = &self.tabs[i];
                tab.uid == uid && !tab.terminal && !tab.exited
            })
            && self.live.ready()
            && self.live.page.is_none()
            && !self.was_modal
            && !self.questions.open
            && self.menu.is_none()
            && !self.needs_omp_controls()
        {
            if key == "escape" {
                self.dismiss_omp(uid);
            } else {
                self.omp_key(uid, key, None, mods, false);
            }
            cx.notify();
        }
    }

    pub(super) fn omp_key(
        &mut self,
        uid: u64,
        name: &str,
        text: Option<&str>,
        mods: Mods,
        repeat: bool,
    ) {
        if self.live.hosted.hidden.is_some() {
            return;
        }
        self.send_omp_key(uid, name, text, mods, repeat);
    }

    fn send_omp_key(&mut self, uid: u64, name: &str, text: Option<&str>, mods: Mods, repeat: bool) {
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
                    physical: None,
                    pressed: true,
                    repeat,
                    mods,
                    text,
                },
                KeyEvent::Key {
                    name,
                    physical: None,
                    pressed: false,
                    repeat: false,
                    mods,
                    text: None,
                },
            ],
            mods,
        );
    }
    /// In local-draft mode the native input replaces omp's entire composer.
    /// Keep its configured extras (including plan, goal and loop) in document order.
    pub(super) fn composer_status(&self, cx: &Context<Self>) -> Option<Div> {
        let uid = self.desktop.active()?;
        let s = &self.live.snap;
        if self.needs_omp_controls()
            || self.raw_fallback
            || self.active.is_none_or(|i| self.tabs[i].terminal)
        {
            return None;
        }
        let bar = s.find(s.region("dock")?, &|n| {
            n.role() == "omp.composer.bar" && !n.hidden()
        })?;
        let surface = Surface {
            deck: self,
            live: &self.live,
            uid,
        };
        let mut children = s
            .kids(bar)
            .filter(|n| {
                !n.hidden()
                    && matches!(
                        n.role(),
                        "omp.composer.extras" | "omp.composer.dictation" | "omp.composer.rate"
                    )
            })
            .peekable();
        children.peek()?;
        Some(
            row()
                .flex_shrink_0()
                .gap_1()
                .children(children.map(|n| surface.omp_node(s, n, cx))),
        )
    }

    pub(super) fn omp_dock(&self, cx: &Context<Self>) -> Div {
        let snap = &self.live.snap;
        let mut body = column().gap_1();
        if let Some(dock) = snap.region("dock") {
            fn append(
                deck: &Surface<'_>,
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
                        || n.role_under("omp.hud.job")
                        || n.kind == "jobs"
                        || (n.kind == "checklist" && n.str("mode") == Some("hud"))
                    {
                        body = body.child(deck.omp_node(snap, n, cx));
                    } else if !n.role_under("omp.editor") {
                        body = append(deck, snap, n, body, cx);
                    }
                }
                body
            }
            if let Some(uid) = self.desktop.active() {
                body = append(
                    &Surface {
                        deck: self,
                        live: &self.live,
                        uid,
                    },
                    snap,
                    dock,
                    body,
                    cx,
                );
            }
        }
        div().child(
            body.id("omp-jobs")
                .max_h(px(156.))
                .map(crate::scrollbar::vertical),
        )
    }
    pub(super) fn omp_screen(
        &mut self,
        width: Pixels,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let Some(uid) = self.desktop.active() else {
            return div();
        };
        self.settle_comment(cx);
        let refocus = std::mem::take(&mut self.live.hosted.plan.refocus);
        let focus = self.live.remote_focus.get_or_insert_with(|| {
            let f = cx.focus_handle();
            if !self.was_modal {
                f.focus(w, cx);
            }
            f
        });
        if !self.was_modal && (std::mem::take(&mut self.request_focus) || refocus) {
            focus.focus(w, cx);
        }
        let focus = focus.clone();
        let surface = Surface {
            deck: self,
            live: &self.live,
            uid,
        };
        let page = self.live.hosted_page();
        let snap = page.unwrap_or(&self.live.snap);
        let page_open = page.is_some();
        let main = page.and_then(|s| s.region("main"));
        let rewind = self.live.hosted.rewind.update(page);
        let git = main.and_then(|root| {
            snap.kids(root)
                .find(|n| n.role() == "omp.app.git" && n.kind == "row")
        });
        let shown = |n: &&SNode| surface.draws(snap, n);
        self.live.hosted.anchors.clear();
        let layer = snap.region("layer");
        let content = column()
            .id(("omp-controls", uid))
            .gap_2()
            .px_3()
            .py_2()
            .min_h_0()
            .when(page_open, |d| d.flex_1())
            .when_some(git, |d, root| {
                d.child(surface.git_page(snap, root, width >= w.rem_size() * 44., cx))
            })
            .children(
                main.into_iter()
                    .flat_map(|root| snap.kids(root))
                    .filter(shown)
                    .filter(|n| git.is_none_or(|git| n.id != git.id))
                    .map(|n| surface.omp_node(snap, n, cx)),
            )
            .children(
                layer
                    .into_iter()
                    .flat_map(|root| snap.kids(root))
                    .filter(shown)
                    .filter(|n| !layers::floating(n))
                    .map(|n| surface.omp_node(snap, n, cx)),
            )
            .when(!page_open, |d| {
                d.children(
                    snap.region("dock")
                        .into_iter()
                        .flat_map(|root| snap.kids(root))
                        .filter(shown)
                        .map(|n| surface.omp_node(snap, n, cx)),
                )
            });
        let content = if git.is_some() {
            content.into_any_element()
        } else {
            crate::scrollbar::vertical(content)
                .when_some(rewind, |d, handle| d.track_scroll(&handle))
                .into_any_element()
        };
        let overlays = layer
            .into_iter()
            .flat_map(|root| snap.kids(root))
            .filter(shown)
            .filter(|n| layers::floating(n))
            .filter(|_| !self.was_modal && !self.questions.open)
            .map(|n| surface.omp_layer(snap, n, cx));
        let name = if page_open {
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
            .when(page_open, |d| d.flex_1().border_t_1())
            .when(!page_open, |d| {
                d.max_h(relative(0.58))
                    .mt_2()
                    .rounded_xl()
                    .border_1()
                    .shadow_md()
            })
            .on_mouse_down(MouseButton::Left, move |_, w, cx| take.focus(w, cx))
            .on_key_down(cx.listener(move |d, e: &KeyDownEvent, w, cx| {
                if !d.hosted_input(uid)
                    || d.preferences.is_some()
                    || d.commands.is_some()
                    || d.picker.is_some()
                {
                    return;
                }
                let k = &e.keystroke;
                let m = &k.modifiers;
                let at_omp = keys.is_focused(w);
                if d.live
                    .hosted
                    .doc
                    .as_ref()
                    .is_some_and(|doc| doc.focused(w, cx))
                {
                    if k.key == "escape" && !m.modified() && !e.is_held {
                        d.live.hosted.doc = None;
                        keys.focus(w, cx);
                        cx.stop_propagation();
                        cx.notify();
                    }
                    return;
                }
                if d.plan_comment_focused(w, cx) {
                    if k.key == "escape" && !m.modified() && !e.is_held {
                        d.close_plan_part(w, cx);
                        cx.stop_propagation();
                        cx.notify();
                    }
                    return;
                }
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
                if at_omp
                    && (k.key == "enter" && !m.modified() && d.plan_waits(cx)
                        || k.key == "c" && m.control && !m.alt && d.copy_plan_selection(cx))
                {
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                if at_omp && d.field_key(uid, k, cx) {
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                if k.key == "escape"
                    && !m.control
                    && !m.alt
                    && !m.platform
                    && !m.shift
                    && !m.function
                {
                    if !e.is_held && !d.close_plan_part(w, cx) {
                        d.dismiss_omp(uid);
                    }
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
                    .child(
                        icon(if page_open { "\u{e181}" } else { "\u{e1f9}" }).text_color(rgb(BLUE)),
                    )
                    .child(heading(name).text_size(rems(0.93)).flex_1().truncate())
                    .child(
                        action::focusable(crate::chrome::neutral_button("omp-back"))
                            .child(if page_open {
                                "Back to chat · Esc"
                            } else {
                                "Esc"
                            })
                            .tooltip(crate::inventory::tip(
                                "Close this screen (Esc) · Focus controls (F6)",
                            ))
                            .on_click(surface.back_action(snap, cx)),
                    ),
            )
            .child(content)
            .when_some(snap.region("dock").filter(|_| page_open), |d, dock| {
                d.child(
                    column()
                        .id(("omp-page-dock", uid))
                        .gap_1()
                        .min_h_0()
                        .max_h(relative(0.30))
                        .map(crate::scrollbar::vertical)
                        .px_3()
                        .py_1()
                        .children(
                            snap.kids(dock)
                                .filter(shown)
                                .map(|n| surface.omp_node(snap, n, cx)),
                        ),
                )
            })
            .children(overlays)
    }
    pub(super) fn pane_controls(
        &self,
        live: &crate::live::Conversation,
        uid: u64,
        cx: &Context<Self>,
    ) -> Div {
        let surface = Surface {
            deck: self,
            live,
            uid,
        };
        let shown_page = live
            .hosted_page()
            .filter(|s| desktop::catch_page(s).is_none());
        let page = shown_page.is_some();
        let snap = shown_page.unwrap_or(&live.snap);
        // An inactive split does not run the active redirect latch, but still must not
        // paint its redirected screen. Actual Esc and native routing wait for activation.
        let caught_layer = (!page).then(|| desktop::catch_layer(snap)).flatten();
        let shown = |n: &&SNode| {
            surface.draws(snap, n) && !caught_layer.as_ref().is_some_and(|caught| {
                matches!(&caught.surface, desktop::RedirectSurface::Node(id) if id == &n.id)
            })
        };
        live.hosted.anchors.clear();
        let mut body = column()
            .id(("pane-controls", uid))
            .gap_1()
            .min_h_0()
            .when(page, |p| p.flex_1())
            .when(!page, |p| p.max_h(relative(0.55)))
            .map(crate::scrollbar::vertical)
            .when_some(live.hosted.rewind.update(shown_page), |p, scroll| {
                p.track_scroll(&scroll)
            });
        let interactive = live.interactive();
        if !page && !interactive && !snap.busy() && snap.region("dock").is_none() {
            return div();
        }
        for region in ["main", "layer", "dock"] {
            if region == "main" && !page {
                continue;
            }
            if let Some(root) = snap.region(region) {
                for node in snap.kids(root).filter(shown) {
                    if (region == "layer" && layers::floating(node))
                        || (!page && !interactive && node.role_under("omp.editor"))
                    {
                        continue;
                    }
                    body = body.child(surface.omp_node(snap, node, cx));
                }
            }
        }
        div()
            .flex()
            .flex_col()
            .min_h_0()
            .when(page, |d| d.flex_1())
            .child(body)
            .children(
                snap.region("layer")
                    .into_iter()
                    .flat_map(|root| snap.kids(root))
                    .filter(shown)
                    .filter(|n| layers::floating(n))
                    .filter(|_| !self.was_modal && !self.questions.open)
                    .map(|n| surface.omp_layer(snap, n, cx)),
            )
    }
}
impl Surface<'_> {
    fn shows(&self, n: &SNode) -> bool {
        !n.hidden() && !self.live.hosted.hides(n) && !matches!(n.kind.as_str(), "spacer" | "toast")
    }

    /// [`Self::shows`], and `n` is more than an empty holder, which would still take a gap.
    fn draws(&self, s: &Snap, n: &SNode) -> bool {
        self.shows(n) && !hollow(s, n)
    }

    fn omp_node(&self, s: &Snap, n: &SNode, cx: &Context<Deck>) -> Div {
        let body = self.omp_node_body(s, n, cx);
        self.live.hosted.anchors.hosted(s, n, body)
    }

    fn omp_node_body(&self, s: &Snap, n: &SNode, cx: &Context<Deck>) -> Div {
        if !self.shows(n)
            || (matches!(n.role(), "omp.ask.card" | "omp.editor.ask")
                && self.live.hosted_page().is_none()
                && self.deck.desktop.active() == Some(self.uid)
                && self.deck.questions.replacement(s) == Some(n.id.as_str()))
        {
            return div();
        }
        // In a restored draft omp sends a second copy of the status strip.
        // Keep the editor actions here; the session dock already owns the facts.
        if self.live.hosted_page().is_none() {
            match n.role() {
                "omp.composer.line" if s.kids(n).any(SNode::queues_compaction) => {
                    return column()
                        .w_full()
                        .gap_1()
                        .children(
                            s.kids(n)
                                .filter(|c| c.queues_compaction())
                                .map(|c| self.omp_node(s, c, cx)),
                        )
                        .children(
                            s.kids(n)
                                .filter(|c| !c.queues_compaction())
                                .map(|c| self.omp_node(s, c, cx)),
                        );
                }
                "omp.composer.mode" | "omp.composer.context" if n.queues_compaction() => {
                    return self.compaction_chip(s, n, cx);
                }
                "omp.editor" if n.flag("folded") && s.dock_dialog().is_some() => {
                    return self.folded_composer(s, cx);
                }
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
                    let bar = self.deck.desktop.bar();
                    let model = s
                        .kids(n)
                        .find(|c| c.kind == "text" && !c.text().is_empty())
                        .map_or(
                            if self.deck.desktop.active() == Some(self.uid) {
                                bar.model_name.as_str()
                            } else {
                                ""
                            },
                            SNode::text,
                        );
                    let effort = s.kids(n).find_map(|c| c.str("level")).or_else(|| {
                        bar.level
                            .as_deref()
                            .filter(|_| self.deck.desktop.active() == Some(self.uid))
                    });
                    let b = button("draft-model")
                        .bg(rgb(SELECT))
                        .border_color(rgb(LINE))
                        .child(icon("\u{e412}").text_color(rgb(BLUE)))
                        .child(
                            heading(if model.is_empty() { "Model" } else { model }.to_owned())
                                .text_size(rems(0.93)),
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
        if n.kind == "doc" {
            return self.document(s, n, cx);
        }
        if n.kind == "menu" && !n.arr("items").is_empty() {
            return self.menu(s, n, cx);
        }
        if n.kind == "list" {
            let list = self.grouped_list(s, n, cx);
            // The command to approve, character for character.
            return if n.role() == "omp.approval.code" {
                list.font_family(data::MONO)
            } else {
                list
            };
        }
        match n.role() {
            "omp.jobs.split" => return self.jobs_split(s, n, cx),
            "omp.dock.dialog" => {
                return column()
                    .w_full()
                    .min_w_0()
                    .gap_2()
                    .p_3()
                    .rounded_lg()
                    .border_1()
                    .border_color(rgb(GOLD).alpha(0.55))
                    .bg(rgb(PANEL))
                    .children(s.kids(n).map(|c| self.omp_node(s, c, cx)));
            }
            // The command panel's header names it already; its prompt sign only pushed it aside.
            "omp.approval.ps1" => return div(),
            "omp.actions" => {
                // omp pushes the buttons to the end with a growing spacer.
                return row()
                    .w_full()
                    .min_w_0()
                    .flex_wrap()
                    .gap_2()
                    .children(s.kids(n).map(|c| {
                        if c.kind == "spacer" && !c.hidden() {
                            div().flex_1()
                        } else {
                            self.omp_node(s, c, cx)
                        }
                    }));
            }
            "omp.hud.job" if n.kind == "row" => return self.dock_job(s, n, cx),
            "omp.hud.job.hook" => return div().flex_none().text_color(rgb(MUTED)).child("└"),
            "omp.hud.job.dot" | "omp.hud.job.dot.queued" => {
                let queued = n.role().ends_with(".queued");
                return div()
                    .flex_none()
                    .size(px(7.))
                    .rounded_full()
                    .when(queued, |d| d.border_1().border_color(rgb(MUTED)))
                    .when(!queued, |d| d.bg(rgb(BLUE)));
            }
            _ => {}
        }
        if n.kind == "checklist" && n.str("mode") == Some("hud") {
            return self.checklist_hud(s, n, cx);
        }
        if matches!(n.kind.as_str(), "tabs" | "picker") {
            return self.remote_picker(s, n, cx);
        }
        if matches!(n.kind.as_str(), "editor" | "input") {
            return self
                .deck
                .remote_editor_for(self.live, self.uid, s, n, cx.weak_entity());
        }
        let action = n.click().is_some() || n.dblclick().is_some();
        let offered = self.offered_controls(s, n, cx);
        // The working row's title repeats its text and keycap. Render the children
        // as one interrupt target instead of appending them to that title.
        if n.role() == "omp.working.stop" && n.click() == Some("interrupt") {
            let mut stop = toned_button(("omp-action", n.ord as usize), crate::live::DANGER)
                .map(crate::chrome::compact)
                .flex_none()
                .child("Stop");
            if s.kids(n).any(|c| {
                !c.hidden() && c.kind == "kbd" && c.arr("keys").iter().any(|key| key == "escape")
            }) {
                stop = stop.child(data::keycap("escape"));
            }
            let stop = if n.flag("disabled") {
                stop.cursor_not_allowed().opacity(0.5)
            } else {
                self.bind_screen_action(stop, s, n, Gesture::Click, cx)
            };
            return row().flex_none().child(stop).children(offered);
        }
        // Rows omp uses as buttons: their children are the label, and the title only repeats it.
        if n.kind == "row"
            && n.click().is_some()
            && matches!(
                n.role(),
                "omp.queue.edit"
                    | "omp.error.action"
                    | "omp.btn"
                    | "omp.composer.exit"
                    | "omp.info.copy"
                    | "omp.hud.seg"
            )
        {
            let mut b = raised_button(("omp-action", n.ord as usize))
                .map(crate::chrome::compact)
                .flex_none()
                .children(
                    // The label comes first, whatever side omp puts the key on.
                    s.kids(n)
                        .filter(|c| c.kind != "kbd")
                        .chain(s.kids(n).filter(|c| c.kind == "kbd"))
                        .map(|c| self.omp_node(s, c, cx)),
                )
                .when_some(
                    n.str("title").or_else(|| n.str("aria")).map(data::clean),
                    |b, title| b.tooltip(crate::inventory::tip(&title)),
                );
            b = if n.flag("disabled") {
                b.cursor_not_allowed().opacity(0.5)
            } else {
                self.bind_screen_action(b, s, n, Gesture::Click, cx)
            };
            return row().flex_none().child(b).children(offered);
        }
        match n.kind.as_str() {
            "elapsed" => return self.elapsed(s, n, cx),
            "rate" => return data::rate(n),
            "shimmer" => return data::shimmer(n),
            "progress" | "meter" => return data::meter(n),
            "kbd" if !action => return data::keycaps(n.arr("keys")),
            _ => {}
        }
        if n.kind == "spinner" {
            return row()
                .child(crate::live::spinner(("omp-spinner", n.ord as usize)))
                .when_some(n.str("label").or_else(|| n.str("title")), |r, message| {
                    r.child(label(message.to_owned()))
                });
        }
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
                .aria_label(alt.to_owned());
            let content = if let Some(preview) = self.live.image_hover(s, n) {
                content.tooltip(preview)
            } else {
                content.tooltip(crate::inventory::tip(alt))
            };
            let content = if let Some(image) = image {
                let (width, height) = crate::live::image_size(s, n, (480., 220.));
                let fallback: SharedString = alt.to_owned().into();
                let body = img(image.source())
                    .object_fit(ObjectFit::Contain)
                    .absolute()
                    .inset_0()
                    .size_full()
                    .with_fallback(move || label(fallback.clone()).truncate().into_any_element());
                let content = content
                    .relative()
                    .w(px(width))
                    .aspect_ratio(width / height)
                    .child(body);
                if n.flag("disabled") {
                    content.opacity(0.5)
                } else if !action
                    && s.parent_of(&n.id)
                        .is_some_and(|p| p.click() == Some("preview"))
                {
                    // An unannotatable picture on a chip opens the chip's preview, not a separate zoom.
                    content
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
            "kv" => self.key_values(s, n),
            "diff" => data::diff(n),
            "json" | "code" | "pre" | "ansi" | "rows" => data::code(n),
            "shell" => self.shell(s, n),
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
        let across = matches!(n.kind.as_str(), "row" | "status" | "buttons");
        let mut body = if across { row().flex_wrap() } else { column() };
        // Capped so that long text in a row wraps; shrinking would squeeze columns' heights too.
        body = body
            .min_w_0()
            .max_w_full()
            .flex_shrink_0()
            .gap_1()
            .when(selected || picked, |d| {
                d.map(crate::chrome::chosen_row).rounded_md()
            })
            .when(picked, |d| {
                d.border_1()
                    .border_color(rgb(CHOSEN_LINE))
                    .p_1()
                    .relative()
                    .children(self.live.hosted.rewind.marker(s, n))
            })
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
            if has_caption || can_fold || action || offered.is_some() {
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
                if action && !matches!(n.click(), Some("toggle" | "preview")) {
                    bar = bar.child(self.screen_button(s, n, cx));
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
            if n.click() == Some("preview") && !n.flag("disabled") {
                return row().min_w_0().max_w(rems(20.)).child(
                    self.bind_screen_action(
                        frame
                            .id(("omp-chip", n.ord as usize))
                            .cursor_pointer()
                            .hover(lift)
                            .aria_label(n.get("head").map(desktop::prop_value).unwrap_or_default()),
                        s,
                        n,
                        Gesture::Click,
                        cx,
                    ),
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
                let choices = self.live.markdown_choices(&n.id);
                let state = choices.clone();
                let view = cx.weak_entity();
                let controls = crate::live::rich_markdown::Controls::new(
                    n.ord,
                    &choices,
                    None,
                    move |id, value, cx| {
                        state.set(id, value);
                        let _ = view.update(cx, |_, cx| cx.notify());
                    },
                );
                Some(crate::live::rich_markdown::hosted(n.text(), controls).into_any_element())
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
        body.children(offered).children(
            s.kids(n)
                .filter(|c| across || self.draws(s, c))
                .map(|c| self.omp_node(s, c, cx)),
        )
    }
}

/// A plain row or column with nothing in it, at any depth. omp keeps such holders in its dock for
/// parts that come and go (downloads, compaction, tray, chips).
fn hollow(s: &Snap, n: &SNode) -> bool {
    matches!(n.kind.as_str(), "col" | "row")
        && n.click().is_none()
        && n.dblclick().is_none()
        && crate::live::offered_actions(n).next().is_none()
        && s.kids(n).all(|c| c.hidden() || hollow(s, c))
}

#[cfg(test)]
fn hosted_fixture(ops: serde_json::Value) -> (deck_tsp::mirror::Mirror, Snap) {
    use deck_tsp::stream::{Verb, encode_message};
    let mut mirror = deck_tsp::mirror::Mirror::new();
    mirror.feed(
        &encode_message(
            Verb::Open,
            &[],
            br#"{"id":"s","mode":"inline","role":"omp.session"}"#,
        ),
        std::time::Instant::now(),
    );
    let mut roots = serde_json::json!([
        ["add","main","s",null,{"id":"main","k":"col"}],
        ["add","layer","s",null,{"id":"layer","k":"col"}]
    ]);
    let serde_json::Value::Array(ops) = ops else {
        panic!("expected fixture operations")
    };
    roots.as_array_mut().unwrap().extend(ops);
    let mut snap = Snap::default();
    fixture_frame(&mut mirror, &mut snap, 1, roots);
    (mirror, snap)
}

#[cfg(test)]
fn fixture_frame(
    mirror: &mut deck_tsp::mirror::Mirror,
    snap: &mut Snap,
    seq: u64,
    ops: serde_json::Value,
) {
    use deck_tsp::stream::{Verb, encode_message};
    let frame = serde_json::json!({"sf":"s","s":seq,"ops":ops});
    mirror.feed(
        &encode_message(Verb::Frame, &[], &serde_json::to_vec(&frame).unwrap()),
        std::time::Instant::now(),
    );
    let doc = mirror.document();
    snap.sync(doc, doc.revision(), 0);
}
