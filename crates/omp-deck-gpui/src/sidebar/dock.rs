use super::*;
use deck_service::statusfmt::Activity;

const ROW: f32 = 31.;
const CHROME: f32 = 46.;

fn clamp(height: Pixels, viewport: Pixels) -> Pixels {
    let min = px(CHROME + ROW);
    // Reserve space for project navigation even on short, high-density windows.
    height.clamp(min, ((viewport - px(320.)) * 0.65).max(px(90.)))
}

pub(super) fn progress(text: String) -> Div {
    label(text)
        .text_size(rems(0.8))
        .text_color(rgb(BLUE))
        .px_1()
        .rounded_md()
        .bg(rgb(SELECT))
}

impl Navigation {
    pub(crate) fn end_dock_drag(&mut self) {
        self.dock_drag = None;
    }
}

impl Deck {
    pub(crate) fn drag_dock(&mut self, y: Pixels, viewport: Pixels, _: &mut Context<Self>) -> bool {
        let Some((start, height)) = self.nav.dock_drag else {
            return false;
        };
        self.desktop
            .set_dock(false, clamp(height + start - y, viewport).into());
        true
    }

    pub(super) fn running_dock(&mut self, viewport: Pixels, cx: &Context<Self>) -> Div {
        let count = self.desktop.sync_dock();
        if count == 0 {
            return div();
        }
        let cfg = self.desktop.preferences();
        let closed = cfg.running_dock_collapsed;
        let saved = cfg.running_dock_height;
        let height = clamp(
            px(if saved > 0. {
                saved
            } else {
                CHROME + ROW * count.min(6) as f32
            }),
            viewport,
        );
        let mut dock = column()
            .flex_none()
            .border_t_1()
            .border_color(rgb(LINE))
            .px_2()
            .pb_1()
            .bg(rgb(0x0e1929));
        if !closed {
            dock = dock.child(
                row()
                    .id("dock-grip")
                    .h(px(9.))
                    .justify_center()
                    .cursor(CursorStyle::ResizeUpDown)
                    .group("dock-grip")
                    .child(
                        div()
                            .w(px(42.))
                            .h(px(3.))
                            .rounded_full()
                            .bg(rgb(LINE))
                            .group_hover("dock-grip", |s| s.bg(rgb(BLUE))),
                    )
                    .tooltip(tip("Drag to resize · Double-click to fit sessions"))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |d, e: &MouseDownEvent, _, cx| {
                            if e.click_count == 2 {
                                d.nav.end_dock_drag();
                                d.desktop.set_dock(false, 0.);
                                cx.notify();
                            } else {
                                d.nav.dock_drag = Some((e.position.y, height));
                            }
                            cx.stop_propagation();
                        }),
                    ),
            );
        }
        dock = dock.child(
            section_header("running-dock")
                .h(px(32.))
                .text_color(rgb(BLUE))
                .child(icon("\u{e038}"))
                .child(
                    heading("Running")
                        .border_b_1()
                        .border_color(rgb(BLUE))
                        .py_1(),
                )
                .child(progress(count.to_string()))
                .child(div().flex_1())
                .when(cfg.ui_scale <= 1.2, |r| {
                    r.child(label(if self.desktop.folder().is_some() {
                        "This folder"
                    } else {
                        "All projects"
                    }))
                })
                .child(icon(if closed { "\u{e070}" } else { "\u{e06d}" }))
                .on_navigate(cx.listener(move |d, _, _, cx| {
                    d.desktop.set_dock(!closed, saved);
                    cx.notify();
                })),
        );
        if !closed {
            dock = dock.child(
                crate::scrollbar::uniform_outside(
                    "live-list-scroll",
                    &self.nav.dock,
                    uniform_list(
                        "live-list",
                        count,
                        cx.processor(|d, range: std::ops::Range<usize>, _, cx| {
                            range.map(|i| d.dock_row(i, cx)).collect()
                        }),
                    )
                    .track_scroll(&self.nav.dock)
                    .w_full()
                    .h_full(),
                )
                .flex_none()
                .h(height - px(CHROME)),
            );
        }
        dock
    }

    fn dock_row(&self, index: usize, cx: &Context<Self>) -> Div {
        let shell = column().w_full().h(px(ROW)).justify_center();
        let Some(live) = self.desktop.dock_row(index) else {
            return shell;
        };
        let tab = live.tab.and_then(|i| self.tabs.get(i));
        let sessions = self.desktop.sessions();
        let file = live
            .location
            .and_then(|(p, i)| sessions.as_ref()?.get(p)?.sessions.get(i));
        let path = tab
            .and_then(|t| t.path.as_deref())
            .or_else(|| file.map(|s| s.path.as_path()));
        let entry = path.and_then(|p| self.nav.lookup(p)).map(|(_, e)| e);
        let title = tab
            .map(|t| t.label.as_str())
            .or_else(|| file.map(|s| s.label()))
            .unwrap_or(live.name);
        let folder = tab
            .map(|t| &t.cwd)
            .or_else(|| file.map(|s| &s.cwd))
            .and_then(|p| p.file_name()?.to_str());
        let (busy, attention) = tab.map_or_else(
            || {
                let activity = self
                    .desktop
                    .running()
                    .map_or(Activity::Unknown, |r| r.activity_of(live.name));
                (activity.is_busy(), activity == Activity::Attention)
            },
            |t| (!t.exited && t.busy, !t.exited && t.attention),
        );
        let parking = tab
            .is_none()
            .then(|| self.desktop.parking_label(live.name))
            .flatten();
        let mark = if busy {
            busy_ring()
        } else if attention {
            icon("\u{e077}").text_color(rgb(GOLD))
        } else {
            div().size(px(8.)).mx(px(3.)).rounded_full().bg(rgb(TEAL))
        };
        let mut line = button(("live", index))
            .group("live-actions")
            .min_w_0()
            .h(px(29.))
            .py_0()
            .gap_1()
            .text_size(rems(12. / 14.))
            .when(
                live.tab.is_some() && live.tab == self.active,
                crate::chrome::chosen_row,
            )
            .child(mark.flex_none())
            .when(entry.is_some_and(|e| e.bookmarked), |b| {
                b.child(icon("\u{e060}").text_color(rgb(BLUE)))
            })
            .child(div().flex_1().truncate().child(session_title(title)))
            .when_some(folder.filter(|_| parking.is_none()), |b, folder| {
                b.child(
                    label(folder.to_owned())
                        .truncate()
                        .max_w(px(75.))
                        .text_size(rems(0.8)),
                )
            })
            .when_some(
                self.desktop.progress_badge(path, Some(live.name)),
                |b, text| b.child(progress(text)),
            )
            .when_some(parking, |b, parking| {
                b.child(
                    div()
                        .id("parking-status")
                        .max_w(relative(0.43))
                        .min_w_0()
                        .rounded_md()
                        .border_1()
                        .border_color(rgb(LINE))
                        .bg(rgb(PANEL))
                        .px_1()
                        .tooltip(tip(&format!("Auto-park · {parking}")))
                        .child(label(parking).text_color(rgb(GOLD)).truncate()),
                )
            });
        if let Some(tab) = tab {
            let uid = tab.uid;
            line = line
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |d, e: &MouseDownEvent, w, cx| {
                        d.tab_menu(uid, e.position, w, cx)
                    }),
                )
                .on_mouse_down(
                    MouseButton::Middle,
                    cx.listener(move |d, _, _, cx| {
                        d.desktop.close(uid);
                        cx.notify();
                    }),
                )
                .when_some(self.view_change(tab), |b, change| {
                    b.child(
                        self.sidebar_shortcut(
                            "switch-live",
                            change,
                            Some((uid, tab.target.clone())),
                            cx,
                        )
                        .invisible()
                        .group_hover("live-actions", |s| s.visible()),
                    )
                })
                .child(
                    button("detach-live")
                        .px_1()
                        .py_0()
                        .tooltip(tip("Close tab · Keep session running"))
                        .child(icon("\u{e1b2}").text_size(px(13.)))
                        .on_click(cx.listener(move |d, _, _, cx| {
                            cx.stop_propagation();
                            d.desktop.close(uid);
                            cx.notify();
                        })),
                )
                .on_click(cx.listener(move |d, _, _, cx| {
                    d.desktop.activate(uid);
                    d.request_focus = true;
                    cx.notify();
                }));
        } else {
            let name: SharedString = live.name.to_owned().into();
            let target = name.clone();
            let location = live.location;
            let context = sessions.clone();
            line = line
                .when(file.is_none(), |line| {
                    line.child(
                        self.sidebar_shortcut(
                            "stop-detached",
                            (
                                "Stop session process…",
                                A::StopRunning {
                                    name: name.to_string(),
                                    label: name.to_string(),
                                },
                            ),
                            None,
                            cx,
                        )
                        .invisible()
                        .group_hover("live-actions", |s| s.visible()),
                    )
                })
                .child(
                    row()
                        .gap_1()
                        .px_1()
                        .rounded_md()
                        .bg(rgb(SELECT))
                        .text_color(rgb(TEAL))
                        .child(icon("\u{e13c}").text_size(px(11.)))
                        .child("Attach"),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |d, e: &MouseDownEvent, w, cx| {
                        let groups = d.nav.groups.clone();
                        let path = location.and_then(|(g, i)| {
                            Some(&context.as_ref()?.get(g)?.sessions.get(i)?.path)
                        });
                        if let Some(path) = path
                            && let Some((p, i)) = d.nav.offset(path)
                        {
                            d.entry_menu(&groups[p].sessions[i], e.position, w, cx);
                        } else {
                            d.detached_menu(&target, e.position, w, cx);
                        }
                    }),
                )
                .on_click(cx.listener(move |d, _, _, cx| {
                    if let Some(file) =
                        location.and_then(|(g, i)| sessions.as_ref()?.get(g)?.sessions.get(i))
                    {
                        d.open(file, cx);
                        return;
                    }
                    d.desktop.sidebar_action(A::AttachRunning {
                        name: name.to_string(),
                        title: name.to_string(),
                    });
                    d.request_focus = true;
                    cx.notify();
                }));
        }
        shell.child(line)
    }
}
