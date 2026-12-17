use super::*;

impl Deck {
    pub(super) fn show_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.nav.mode = Mode::Picker;
        self.nav.project_search.update(cx, |s, cx| {
            s.clear(cx);
            s.focus(window, cx);
        });
        cx.notify();
    }

    fn rail_hover(&mut self, inside: &bool, _: &mut Window, cx: &mut Context<Self>) {
        let n = &mut self.nav;
        if n.mode == Mode::Picker
            || matches!(self.menu, Some(crate::context_menu::Menu::Sidebar(_)))
        {
            return;
        }
        if !inside {
            n.dismiss();
            cx.notify();
        } else if n.mode == Mode::Compact {
            n.mode = Mode::Hover;
            cx.notify();
        }
    }

    fn project_row(&self, i: usize, expanded: bool, cx: &Context<Self>) -> Div {
        let n = &self.nav;
        let p = &n.groups[i];
        let tint = n.identities[i].color;
        let mut mark = div()
            .size(px(30.))
            .flex_shrink_0()
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .rounded_lg()
            .bg(rgb(0x18283e))
            .when(n.scope == i, crate::chrome::chosen)
            .border_1()
            .border_color(rgb(if n.scope == i { tint } else { LINE }))
            .child(n.badge(i));
        if p.running > 0 || p.attention > 0 {
            mark = mark.child(
                div()
                    .absolute()
                    .top(px(-3.))
                    .right(px(-3.))
                    .size(px(10.))
                    .rounded_full()
                    .border_1()
                    .border_color(rgb(PANEL))
                    .bg(rgb(if p.attention > 0 { GOLD } else { TEAL })),
            );
        }
        if p.pinned {
            mark = mark.child(
                icon("\u{e176}")
                    .absolute()
                    .bottom(px(-5.))
                    .left(px(-3.))
                    .text_size(px(11.))
                    .text_color(rgb(GOLD))
                    .bg(rgb(PANEL))
                    .rounded_full(),
            );
        }
        let snapshot = n.groups.clone();
        let context = snapshot.clone();
        let key = super::row_key(&p.path);
        let mut target = button(("project", key))
            .px(px(3.))
            .py_0()
            .min_h(px(48.))
            .flex_1()
            .min_w_0()
            .child(mark)
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |d, e: &MouseDownEvent, w, cx| {
                    d.project_menu(&context[i], e.position, w, cx);
                }),
            )
            .on_navigate(cx.listener(move |d, _, window, cx| {
                if let Some(index) = d
                    .nav
                    .groups
                    .iter()
                    .position(|project| project.path == snapshot[i].path)
                {
                    window.blur(cx);
                    d.nav.browse(index, cx);
                }
            }));
        if !expanded {
            return row().flex_shrink_0().child(target);
        }
        let mut summary = row()
            .gap_2()
            .text_size(px(11.))
            .text_color(rgb(MUTED))
            .child(total(p))
            .child(icon("\u{e060}").text_size(px(12.)).text_color(rgb(BLUE)))
            .child(p.bookmarks.to_string())
            .child(div().size(px(6.)).rounded_full().bg(rgb(if p.running > 0 {
                TEAL
            } else {
                MUTED
            })))
            .child(format!("{} running", p.running));
        if p.attention > 0 {
            summary = summary
                .child(icon("\u{e077}").text_size(px(12.)).text_color(rgb(GOLD)))
                .child(p.attention.to_string());
        }
        let mut text = column().flex_1().min_w_0().gap_0().child(
            div()
                .truncate()
                .text_color(rgb(if n.scope == i { tint } else { INK }))
                .font_weight(FontWeight::SEMIBOLD)
                .child(p.name.clone()),
        );
        if n.mode == Mode::Picker || n.identities[i].duplicate {
            text = text.child(
                label(deck_core::sessions::abbreviate_home(&p.path))
                    .truncate()
                    .text_size(px(11.)),
            );
        }
        let hovered = n.hovered_project.as_ref() == Some(&p.path);
        // Reserve the same second line in both states so moving onto a shortcut
        // never moves the row or triggers the enclosing press-to-browse target.
        let detail = if hovered {
            self.project_shortcuts(i, false, cx)
        } else {
            summary.overflow_hidden().whitespace_nowrap()
        };
        target = target
            .child(text.child(detail.h(rems(1.45)).min_h(px(23.))))
            .when(hovered, |b| b.border_color(rgb(BLUE)).bg(rgb(SELECT)))
            .when(n.mode == Mode::Picker, |b| {
                b.tab_index(0).focus_visible(lift)
            });
        let path = p.path.clone();
        let tracked = n.groups.clone();
        div().child(
            row()
                .id(("rail-project", key))
                .on_hover(cx.listener(move |d, inside: &bool, _, cx| {
                    let path = &tracked[i].path;
                    if *inside {
                        d.nav.hovered_project = Some(path.clone());
                    } else if d.nav.hovered_project.as_ref() == Some(path) {
                        d.nav.hovered_project = None;
                    }
                    cx.notify();
                }))
                .gap_0()
                .flex_shrink_0()
                .rounded_lg()
                .when(n.scope == i, crate::chrome::chosen_row)
                .child(target)
                .child(self.project_menu_button(i, cx))
                .child(
                    button(("pin", i))
                        .px_1()
                        .text_color(rgb(if p.pinned { GOLD } else { MUTED }))
                        .child(icon("\u{e176}"))
                        .on_click(
                            cx.listener(move |d, _, _, _| d.sessions.toggle_pin(path.clone())),
                        ),
                ),
        )
    }

    pub(super) fn project_rail(&self, cx: &Context<Self>) -> impl IntoElement {
        let n = &self.nav;
        let expanded = n.mode != Mode::Compact;
        let picker = n.mode == Mode::Picker;
        // The same hitbox widens in place. It owns the pointer across the overlay,
        // including the gutter and star buttons; the chat never changes width.
        let mut rail = column()
            .id("project-rail")
            .absolute()
            .top_0()
            .left_0()
            .h_full()
            .occlude()
            .bg(rgb(0x0d1929))
            .border_r_1()
            .border_color(rgb(LINE))
            .overflow_hidden()
            .when(expanded, |r| r.w_full().shadow_lg())
            .when(!expanded, |r| r.w(px(48.)))
            .on_hover(cx.listener(Self::rail_hover))
            .when(picker, |r| {
                r.on_mouse_down_out(cx.listener(|d, _, _, cx| {
                    if d.menu.is_some() {
                        return;
                    }
                    d.nav.dismiss();
                    cx.notify();
                }))
                .on_key_down(cx.listener(|d, e: &KeyDownEvent, w, cx| {
                    if e.keystroke.key == "escape" {
                        d.nav.dismiss();
                        w.blur(cx);
                        cx.stop_propagation();
                        cx.notify();
                    }
                }))
            });
        let mut top = row()
            .flex_shrink_0()
            .h(px(42.))
            .px_2()
            .border_b_1()
            .border_color(rgb(LINE));
        if picker {
            top = top
                .child(div().flex_1().min_w_0().child(n.project_search.clone()))
                .child(
                    crate::chrome::neutral_button("hide-rail")
                        .px_1()
                        .child(if n.hidden { "Show rail" } else { "Hide rail" })
                        .on_click(cx.listener(|d, _, _, cx| {
                            d.nav.hidden = !d.nav.hidden;
                            d.nav.dismiss();
                            cx.notify();
                        })),
                )
                .child(
                    crate::chrome::icon_button("close-picker", "\u{e1b2}")
                        .size(px(24.))
                        .on_click(cx.listener(|d, _, _, cx| {
                            d.nav.dismiss();
                            cx.notify();
                        })),
                );
        } else {
            top = top.child(
                button("lookup")
                    .child(icon("\u{e151}"))
                    .on_navigate(cx.listener(|d, _, w, cx| d.show_picker(w, cx))),
            );
            if expanded {
                top = top
                    .child(heading("Projects"))
                    .child(label(n.rail_indices.len().to_string()))
                    .child(div().flex_1())
                    .child(label("Star to pin"));
            }
        }
        rail = rail.child(top);
        if !picker {
            rail = rail.child(
                row().flex_none().h(px(44.)).px(px(8.)).child(
                    button("new-session-folder")
                        .tab_index(0)
                        .focus_visible(lift)
                        .w_full()
                        .h(px(32.))
                        .px(px(5.))
                        .py_0()
                        .justify_center()
                        .map(crate::chrome::raised)
                        .child(icon("\u{e13d}").text_size(px(17.)).flex_none())
                        .when(expanded, |b| {
                            b.child(heading("New session in folder…").text_size(rems(0.88)))
                        })
                        .tooltip(tip("Choose a folder and start a new session"))
                        .on_click(cx.listener(|d, _, w, cx| {
                            if d.desktop.picker_available() {
                                d.nav.dismiss();
                                d.desktop.new_session_in_folder(None);
                                cx.notify();
                            } else {
                                d.show_picker(w, cx);
                            }
                        })),
                ),
            );
            // Compact and hover share a scroll anchor. Keep the same row pitch
            // so expanding under the pointer never changes the project hit.
            return rail.child(crate::scrollbar::uniform(
                "rail-list-scroll",
                &n.rail,
                uniform_list(
                    "rail-scroll",
                    n.rail_indices.len(),
                    cx.processor(move |d, range: std::ops::Range<usize>, _, cx| {
                        range
                            .map(|i| {
                                let index = d.nav.rail_indices[i];
                                column()
                                    .w_full()
                                    .h(rems(3.6))
                                    .min_h(px(58.))
                                    .justify_center()
                                    .px(px(5.))
                                    .child(d.project_row(index, expanded, cx))
                            })
                            .collect()
                    }),
                )
                .track_scroll(&n.rail)
                .w_full()
                .flex_1()
                .min_h_0(),
            ));
        }
        let mut list = column()
            .flex_1()
            .id("picker-scroll")
            .map(crate::scrollbar::vertical)
            .px(px(5.))
            .py_1();
        let query = n.project_search.read(cx).value().trim().to_lowercase();
        {
            let path = n.project_search.read(cx).value().to_owned();
            list = list.child(
                row()
                    .flex_wrap()
                    .child(
                        crate::chrome::raised_button("browse-folder")
                            .tab_index(0)
                            .focus_visible(lift)
                            .child("Open folder…")
                            .when(self.desktop.picker_available(), |b| {
                                b.on_click(cx.listener(|d, _, _, cx| {
                                    d.desktop.sidebar_action(A::BrowseScope);
                                    cx.notify();
                                }))
                            })
                            .when(!self.desktop.picker_available(), |b| {
                                b.opacity(0.56)
                                    .cursor_not_allowed()
                                    .tooltip(tip("Native folder picker unavailable. Enter a folder path instead."))
                            }),
                    )
                    .when(!path.is_empty(), |r| {
                        let session_path = path.clone();
                        r.child(
                            crate::chrome::raised_button("new-session-path")
                                .tab_index(0)
                                .focus_visible(lift)
                                .child(icon("\u{e13d}"))
                                .child("New session here")
                                .on_click(cx.listener(move |d, _, _, cx| {
                                    d.desktop.new_session_in_folder(Some(session_path.clone()));
                                    cx.notify();
                                })),
                        ).child(
                            crate::chrome::raised_button("typed-folder")
                                .tab_index(0)
                                .focus_visible(lift)
                                .child("Use path")
                                .on_click(cx.listener(move |d, _, _, cx| {
                                    d.desktop.sidebar_action(desktop::SidebarAction::TypedScope(
                                        path.clone(),
                                    ));
                                    cx.notify();
                                })),
                        )
                    }),
            );
            if let Some(e) = self.desktop.folder_error() {
                list = list.child(label(e.to_owned()).text_color(rgb(GOLD)));
            }
            for (i, dir) in self.desktop.preferences().recent_folders.iter().enumerate() {
                if !query.is_empty() && !dir.to_string_lossy().to_lowercase().contains(&query) {
                    continue;
                }
                let dir = dir.clone();
                list = list.child(
                    button(("recent-folder", i))
                        .tab_index(0)
                        .focus_visible(lift)
                        .child(label(dir.display().to_string()).truncate())
                        .on_click(cx.listener(move |d, _, _, cx| {
                            d.desktop
                                .sidebar_action(desktop::SidebarAction::SetScope(Some(
                                    dir.clone(),
                                )));
                            cx.notify();
                        })),
                );
            }
        }
        let mut count = 0;
        let mut projects = column().flex_none();
        for &i in &n.rail_indices {
            let p = &n.groups[i];
            if query.is_empty()
                || p.name.to_lowercase().contains(&query)
                || p.path.to_string_lossy().to_lowercase().contains(&query)
            {
                count += 1;
                projects = projects.child(self.project_row(i, expanded, cx));
            }
        }
        list = list.child(
            row()
                .px_2()
                .pt_2()
                .child(heading(if self.desktop.folder().is_some() {
                    "Projects in scope"
                } else {
                    "All projects"
                }))
                .child(label(count.to_string())),
        );
        if count == 0 {
            list = list.child(label("No matching projects").p_3());
        } else {
            list = list.child(projects);
        }
        rail.child(list)
    }
}
