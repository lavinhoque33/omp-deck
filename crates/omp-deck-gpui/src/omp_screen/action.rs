use super::*;

pub(super) enum Gesture {
    Click,
    Fold,
    Zoom,
    Close,
    Models,
    Offered(String),
}

/// Native controls remain reachable without taking Tab away from omp's editor.
pub(super) fn focusable(b: Stateful<Div>) -> Stateful<Div> {
    b.role(Role::Button)
        .tab_index(0)
        .focus_visible(|style| lift(style).bg(rgb(SELECT)).text_color(rgb(INK)))
}

pub(super) fn glyph(name: &str) -> Div {
    icon(desktop::chat_glyph(match name {
        "icon.git" => "git-branch",
        "tool.bash" => "terminal",
        other => other,
    }))
    .text_size(px(14.))
    .flex_none()
}

pub(super) fn tone(n: &SNode) -> u32 {
    match n.tone().or_else(|| n.str("status")) {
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

    pub(crate) fn return_to_omp(&self, e: &ClickEvent, w: &mut Window, cx: &mut Context<Self>) {
        if matches!(e, ClickEvent::Mouse(_))
            && let Some(focus) = &self.live.remote_focus
        {
            focus.focus(w, cx);
        }
    }
}
impl Surface<'_> {
    pub(super) fn screen_gesture(
        &self,
        s: &Snap,
        n: &SNode,
        gesture: Gesture,
        cx: &Context<Deck>,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static + use<> {
        let uid = self.uid;
        let (id, sf, stamp, resets) = (n.id.clone(), s.sf.clone(), n.gen_, s.resets);
        let owner = cx.weak_entity();
        move |e, w, cx| {
            let _ = owner.update(cx, |d, cx| {
                if d.desktop.active() != Some(uid) || d.was_modal {
                    return;
                }
                let doc = d.remote_doc();
                let Some(n) = doc.get(&id).filter(|n| {
                    doc.sf == sf
                        && doc.resets == resets
                        && n.gen_ == stamp
                        && !n.hidden()
                        && !n.flag("disabled")
                }) else {
                    return;
                };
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
                    Gesture::Close => super::layers::close_action(n),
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
                    Click::Toggle(event) | Click::Send(event) => d.desktop.chat_event(uid, event),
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
                            .filter(|url| url.starts_with("https://") || url.starts_with("http://"))
                        {
                            cx.open_url(url);
                        }
                    }
                    Click::Zoom => {
                        let image = n.str("blob").and_then(|id| d.live.surface_image(doc, id));
                        d.live.zoom = image;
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
        let mut b = if let Some(color) = semantic.filter(|_| enabled && !pressed) {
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
                    && (pressed
                        || (semantic.is_none()
                            && (labeled
                                || (n.kind == "button" && n.str("variant") != Some("quiet"))))),
                |b| if pressed { chosen(b) } else { raised(b) },
            )
            .when(n.role() == "omp.composer.send" && enabled, raised)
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
        let mut actions = crate::live::offered_actions(n)
            .filter(|a| !a.id.is_empty() && Some(a.id) != n.click())
            .peekable();
        actions.peek()?;
        Some(
            row()
                .id(("omp-offers", n.ord as usize))
                .gap_1()
                .flex_wrap()
                .children(actions.enumerate().map(|(i, a)| {
                    let enabled = !a.disabled && !n.flag("disabled");
                    let text = a
                        .label
                        .map(str::to_owned)
                        .unwrap_or_else(|| crate::live::action_label(a.id));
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
                        .text_color(rgb(if a.danger { crate::live::DANGER } else { MUTED }))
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
