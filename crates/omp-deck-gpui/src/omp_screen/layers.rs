use super::*;

pub(super) fn caret_field(n: &SNode) -> Option<&str> {
    n.get("anchor")?.get("caret")?.as_str()
}

pub(super) fn modal(n: &SNode) -> bool {
    n.kind == "picker"
        || (n.kind == "overlay"
            && caret_field(n).is_none()
            && (n.flag("modal") || n.str("anchor").is_none_or(|anchor| anchor == "center")))
}

pub(super) fn close_action(n: &SNode) -> &str {
    n.arr("actions")
        .iter()
        .find_map(|action| {
            let keys = action.get("keys")?.as_array()?;
            keys.iter()
                .filter_map(|v| v.as_str())
                .any(|key| key.eq_ignore_ascii_case("esc") || key.eq_ignore_ascii_case("escape"))
                .then(|| action.get("id")?.as_str())
                .flatten()
        })
        .unwrap_or("close")
}

impl Surface<'_> {
    pub(super) fn omp_layer(
        &self,
        s: &Snap,
        n: &SNode,
        viewport: Size<Pixels>,
        cx: &Context<Deck>,
    ) -> AnyElement {
        let content = self.omp_node(s, n, cx);
        let size = match n.str("size") {
            Some("lg") => rems(47.5),
            Some("screen") => rems(62.5),
            _ => rems(36.25),
        };
        if let Some(field) = caret_field(n) {
            let caret = self
                .live
                .remote_caret
                .borrow()
                .as_ref()
                .filter(|(sf, id, _)| sf == &s.sf && id == field)
                .map(|(_, _, point)| *point);
            let surface = panel()
                .id(("omp-completions", n.ord as usize))
                .shadow_lg()
                .occlude()
                .w(rems(23.5))
                .max_w(viewport.width * 0.85)
                .max_h(viewport.height * 0.46)
                .overflow_y_scroll()
                .p_1()
                .child(content);
            return if let Some(caret) = caret {
                div()
                    .absolute()
                    .child(deferred(
                        anchored()
                            .anchor(Anchor::BottomLeft)
                            .attach(
                                Bounds::new(caret, gpui::size(px(1.), px(18.))),
                                Anchor::TopLeft,
                            )
                            .offset(point(px(0.), px(5.)))
                            .child(surface),
                    ))
                    .into_any_element()
            } else if s.get(field).is_some() {
                // The editor will supply the caret on its first paint.
                div().into_any_element()
            } else {
                div().child(surface).into_any_element()
            };
        }
        if !modal(n) {
            return content.into_any_element();
        }
        let dismissed = self.screen_gesture(s, n, Gesture::Close, cx);
        let backdrop = div()
            .id(("omp-modal-backdrop", n.ord as usize))
            .absolute()
            .inset_0()
            .occlude()
            .bg(rgba(0x02060ab3))
            .on_click(dismissed);
        let sheet = panel()
            .id(("omp-sheet", n.ord as usize))
            .occlude()
            .w(size)
            .max_w(viewport.width * 0.90)
            .max_h(viewport.height * 0.80)
            .min_h_0()
            .shadow_lg()
            .overflow_hidden()
            .child(
                row()
                    .px_3()
                    .py_2()
                    .bg(rgb(SELECT))
                    .flex_shrink_0()
                    .border_b_1()
                    .border_color(rgb(LINE))
                    .child(
                        heading(n.str("title").unwrap_or("Session controls").to_owned()).flex_1(),
                    )
                    .child(
                        self.bind_screen_action(
                            button(("omp-layer-close", n.ord as usize))
                                .aria_label("Close")
                                .tooltip(crate::inventory::tip("Close · Esc"))
                                .child(glyph("x")),
                            s,
                            n,
                            Gesture::Close,
                            cx,
                        ),
                    ),
            )
            .child(
                column()
                    .id("omp-sheet-body")
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_3()
                    .child(content),
            );
        div()
            .absolute()
            .child(deferred(
                anchored().position(point(px(0.), px(0.))).child(
                    div()
                        .w(viewport.width)
                        .h(viewport.height)
                        .relative()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(backdrop)
                        .child(sheet),
                ),
            ))
            .into_any_element()
    }

    pub(super) fn git_page(&self, s: &Snap, root: &SNode, wide: bool, cx: &Context<Deck>) -> Div {
        let mut panes = if wide {
            row().items_stretch()
        } else {
            column()
        };
        for (i, pane) in s.kids(root).filter(|n| !n.hidden()).enumerate() {
            let mut children = s.kids(pane).filter(|n| !n.hidden()).peekable();
            let bar = if children.peek().is_some_and(|n| n.role().ends_with(".bar")) {
                children.next().map(|bar| self.omp_node(s, bar, cx))
            } else {
                None
            };
            let body = column()
                .id(("omp-git-scroll", pane.ord as usize))
                .w_full()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .gap_2()
                .p_2()
                .overflow_y_scroll();
            let body = if pane.children.is_empty() {
                body.child(self.omp_node(s, pane, cx))
            } else {
                body.children(children.map(|n| self.omp_node(s, n, cx)))
            };
            panes = panes.child(
                panel()
                    .min_h_0()
                    .min_w_0()
                    .overflow_hidden()
                    .when(!wide || i == 0, |d| d.flex_1())
                    .when(wide && i != 0, |d| {
                        d.w(relative(0.35)).min_w(rems(15.)).max_w(rems(27.))
                    })
                    .when_some(bar, |d, bar| {
                        d.child(
                            div()
                                .flex_shrink_0()
                                .px_2()
                                .py_1()
                                .bg(rgb(SELECT))
                                .border_b_1()
                                .border_color(rgb(LINE))
                                .child(bar),
                        )
                    })
                    .child(body),
            );
        }
        panes.w_full().min_w_0().min_h_0().flex_1().gap_2()
    }
}
