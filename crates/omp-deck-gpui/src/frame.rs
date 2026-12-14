use super::{Deck, chrome::*};
use crate::{
    chrome::ink as rgb,
    split::drag::{TabDrag, TabPreview},
};
use gpui::{prelude::*, *};

// GPUI falls back to server decorations on X11 without a compositor. An opaque
// frame needs no compositing: ask the WM to omit its frame, retaining normal
// window management (move, resize, snapping and the system menu).
#[cfg(target_os = "linux")]
fn opaque_x11_frame(window: &Window) -> anyhow::Result<bool> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use x11rb::protocol::xproto::{ConnectionExt, PropMode};
    use x11rb::wrapper::ConnectionExt as _;

    let RawWindowHandle::Xcb(handle) = HasWindowHandle::window_handle(window)?.as_raw() else {
        return Ok(false);
    };
    let (conn, _) = x11rb::connect(None)?;
    let hints = conn.intern_atom(false, b"_MOTIF_WM_HINTS")?.reply()?.atom;
    const MWM_HINTS_DECORATIONS: u32 = 1 << 1;
    conn.change_property32(
        PropMode::REPLACE,
        handle.window.get(),
        hints,
        hints,
        &[MWM_HINTS_DECORATIONS, 0, 0, 0, 0],
    )?
    .check()?;
    Ok(true)
}

pub(super) fn frame_override(window: &Window, native: bool) -> bool {
    if native || matches!(window.window_decorations(), Decorations::Client { .. }) {
        return false;
    }
    #[cfg(target_os = "linux")]
    match opaque_x11_frame(window) {
        Ok(enabled) => return enabled,
        Err(e) => eprintln!("Could not request an integrated X11 frame: {e}"),
    }
    cfg!(windows)
}

pub(super) fn resizable(mut surface: Div, window: &Window) -> Div {
    if window.is_maximized() || window.is_fullscreen() || cfg!(windows) {
        return surface;
    }
    use ResizeEdge::*;
    for (idx, edge) in [
        Top,
        Bottom,
        Left,
        Right,
        TopLeft,
        TopRight,
        BottomLeft,
        BottomRight,
    ]
    .into_iter()
    .enumerate()
    {
        let cursor = match edge {
            Top | Bottom => CursorStyle::ResizeUpDown,
            Left | Right => CursorStyle::ResizeLeftRight,
            TopLeft | BottomRight => CursorStyle::ResizeUpLeftDownRight,
            TopRight | BottomLeft => CursorStyle::ResizeUpRightDownLeft,
        };
        surface = surface.child(
            div()
                .id(("resize", idx))
                .absolute()
                .occlude()
                .cursor(cursor)
                .when(matches!(edge, Top | TopLeft | TopRight), |d| d.top_0())
                .when(matches!(edge, Bottom | BottomLeft | BottomRight), |d| {
                    d.bottom_0()
                })
                .when(matches!(edge, Left | TopLeft | BottomLeft), |d| d.left_0())
                .when(matches!(edge, Right | TopRight | BottomRight), |d| {
                    d.right_0()
                })
                .map(|d| match edge {
                    Top | Bottom => d.left_0().w_full().h(px(5.)),
                    Left | Right => d.top_0().h_full().w(px(5.)),
                    _ => d.size(px(9.)),
                })
                .on_mouse_down(MouseButton::Left, move |_, win, _| {
                    win.start_window_resize(edge)
                }),
        );
    }
    surface
}

impl Deck {
    pub(super) fn client_frame(&self, window: &Window) -> bool {
        self.frame_override || matches!(window.window_decorations(), Decorations::Client { .. })
    }

    pub(super) fn title_strip(
        &mut self,
        window: &mut Window,
        left: bool,
        right: bool,
        wide: bool,
        cx: &Context<Self>,
    ) -> Div {
        let entry = self.active.map(|i| &self.tabs[i]);
        let title = entry.map_or("Workspace", |s| s.label.as_str());
        if self.caption != title {
            self.caption.clear();
            self.caption.push_str(title);
            window.set_window_title(&format!("{title} — OmpDeck"));
        }
        let update = self.desktop.update_badge();
        let backup = self.desktop.backup_badge();
        let roomy = wide && update.is_none() && backup.is_none() && self.questions.count() == 0;
        let drag = row()
            .id("title-drag")
            .absolute()
            .inset_0()
            .justify_center()
            .window_control_area(WindowControlArea::Drag)
            .child(
                session_heading(title)
                    .text_size(px(13.))
                    .max_w(relative(0.42)),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|d, e: &MouseDownEvent, w, _| {
                    if !cfg!(windows) {
                        d.title_press = (e.click_count != 2).then_some(e.position);
                        if e.click_count == 2 {
                            w.zoom_window();
                        }
                    }
                }),
            )
            .on_mouse_move(cx.listener(|d, e: &MouseMoveEvent, w, _| {
                if e.pressed_button != Some(MouseButton::Left) {
                    d.title_press = None;
                } else if let Some(start) = d.title_press
                    && ((start.x - e.position.x).abs() + (start.y - e.position.y).abs()) > px(3.)
                {
                    d.title_press = None;
                    w.start_window_move();
                }
            }))
            .on_mouse_down(MouseButton::Right, |e, w, _| w.show_window_menu(e.position));
        let unread = self.desktop.inbox_count();
        let mut header = row()
            .h(px(34.))
            .relative()
            .child(drag)
            .px_1()
            .flex_shrink_0()
            .gap_1()
            .child(
                row()
                    .gap_2()
                    .pr_3()
                    .child(
                        div()
                            .bg(rgb(SELECT))
                            .rounded_lg()
                            .p_1()
                            .child(icon("\u{e40d}").text_size(px(20.)).text_color(rgb(BLUE))),
                    )
                    .child(heading("OmpDeck").text_size(px(14.))),
            )
            .child(
                button("projects-toggle")
                    .occlude()
                    .when(left, |b| b.text_color(rgb(BLUE)).bg(rgb(PANEL)))
                    .child(icon("\u{e098}"))
                    .when(wide, |b| b.child("Projects"))
                    .on_navigate(cx.listener(move |d, _, _, cx| {
                        d.sidebar = !left;
                        d.nav.dismiss();
                        if !wide {
                            d.inspector = Some(false);
                        }
                        cx.notify();
                    })),
            )
            .child(div().flex_1())
            .when(self.questions.count() > 0, |h| {
                h.child(
                    button("needs-you")
                        .text_color(rgb(GOLD))
                        .child(format!("Needs you · {}", self.questions.count()))
                        .on_click(cx.listener(|d, _, _, cx| {
                            d.command(desktop::NativeAction::NeedsYou, cx)
                        })),
                )
            })
            .child(
                button("bell")
                    .child(icon("\u{e059}"))
                    .when(unread > 0, |b| {
                        b.child(label(unread.to_string()).text_color(rgb(GOLD)))
                    })
                    .on_click(cx.listener(|d, _, _, cx| {
                        d.command(desktop::NativeAction::Notifications, cx)
                    })),
            )
            .child(button("settings").child(icon("\u{e154}")).on_click(
                cx.listener(|d, _, _, cx| d.command(desktop::NativeAction::Settings, cx)),
            ))
            .child(
                button("tools")
                    .occlude()
                    .child(icon("\u{e1b1}"))
                    .when(roomy, |b| b.child("Tools"))
                    .on_navigate(cx.listener(|d, _, _, cx| {
                        d.tools = !d.tools;
                        cx.notify();
                    })),
            )
            .child(
                button("details-toggle")
                    .occlude()
                    .when(right, |b| b.text_color(rgb(TEAL)).bg(rgb(PANEL)))
                    .child(icon("\u{e1bb}"))
                    .when(roomy, |b| b.child("Details"))
                    .on_navigate(cx.listener(move |d, _, _, cx| {
                        d.inspector = Some(!right);
                        cx.notify();
                    })),
            );
        if let Some(name) = update {
            header = header.child(
                button("updates")
                    .text_color(rgb(GOLD))
                    .child(div().max_w(px(134.)).truncate().child(name))
                    .on_click(cx.listener(|d, _, w, cx| d.open_updates(w, cx))),
            );
        }
        if let Some(chip) = backup {
            header = header.child(
                button("backup-activity")
                    .text_color(rgb(TEAL))
                    .child(icon("\u{e091}"))
                    .when(wide, |b| {
                        b.child(div().max_w(px(110.)).truncate().child(chip.label.clone()))
                    })
                    .when_some(chip.percent, |b, p| b.child(format!("{p}%")))
                    .on_click(cx.listener(|d, _, _, cx| {
                        d.desktop.open_backup_activity();
                        cx.notify();
                    })),
            );
        }
        if self.client_frame(window) && !window.is_fullscreen() {
            header = header
                .child(div().w(px(1.)).h(px(19.)).bg(rgb(LINE)).mx_1())
                .child(
                    button("minimize")
                        .window_control_area(WindowControlArea::Min)
                        .child(icon("\u{e11c}"))
                        .on_click(|_, w, _| w.minimize_window()),
                )
                .child(
                    button("maximize")
                        .window_control_area(WindowControlArea::Max)
                        .child(
                            icon(if window.is_maximized() {
                                "\u{e09e}"
                            } else {
                                "\u{e167}"
                            })
                            .text_size(px(13.5)),
                        )
                        .on_click(|_, w, _| w.zoom_window()),
                )
                .child(
                    row()
                        .id("quit")
                        .px_2()
                        .py_1()
                        .rounded_lg()
                        .cursor_pointer()
                        .window_control_area(WindowControlArea::Close)
                        .hover(|s| s.bg(rgb(0xb13348)))
                        .child(icon("\u{e1b2}"))
                        .on_click(cx.listener(|d, _, _, cx| d.request_close(cx))),
                );
        }
        header
    }

    pub(super) fn tab_strip(&self, cx: &Context<Self>) -> Div {
        let mut tabs = row()
            .id("tabs")
            .flex_1()
            .min_w_0()
            .track_scroll(&self.nav.tabs)
            .overflow_x_scroll()
            .gap_2()
            .h_full();
        // Select on a completed click: selecting on press would move a hidden
        // tab into the focused pane before the drag even crossed its threshold.
        let owner = cx.entity();
        for (i, s) in self.tabs.iter().enumerate() {
            let active = self.active == Some(i);
            let project = s.path.as_deref().and_then(|p| self.nav.lookup(p));
            let uid = s.uid;
            let mut tab = row()
                .id(("tab", uid))
                .cursor_pointer()
                .flex_shrink_0()
                .gap_2()
                .h(px(38.))
                .px_2()
                .max_w(px(254.))
                .bg(rgb(PANEL))
                .rounded_xl()
                .border_1()
                .border_color(rgb(LINE))
                .shadow_sm()
                .when(active, |t| {
                    t.bg(rgb(SELECT)).border_color(rgb(BLUE)).shadow_md()
                })
                .hover(|s| crate::chrome::lift(s).bg(rgb(0x213a55)))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |d, e: &MouseDownEvent, w, cx| {
                        d.tab_menu(uid, e.position, w, cx)
                    }),
                )
                .on_click(cx.listener(move |d, _, _, cx| {
                    if let Some(i) = d.tabs.iter().position(|tab| tab.uid == uid) {
                        d.select(Some(i), cx);
                    }
                }))
                .on_mouse_up(
                    MouseButton::Middle,
                    cx.listener(move |d, _, _, cx| {
                        if !cx.has_active_drag() {
                            d.desktop.close(uid);
                            cx.notify();
                        }
                    }),
                )
                .on_drag(TabDrag { uid }, {
                    let owner = owner.clone();
                    move |drag, _, _, cx| owner.update(cx, |d, cx| TabPreview::start(d, *drag, cx))
                })
                .drag_over::<TabDrag>(move |s, from, _, _| {
                    if from.uid == uid {
                        s
                    } else {
                        s.bg(rgb(SELECT)).border_color(rgb(TEAL)).shadow_md()
                    }
                })
                .on_drop(cx.listener(move |d, from: &TabDrag, _, cx| {
                    if from.uid != uid {
                        d.desktop.reorder_tab(from.uid, uid);
                        cx.notify();
                    }
                }));
            if let Some((p, e)) = project {
                tab = tab
                    .child(
                        div()
                            .rounded_md()
                            .p_1()
                            .bg(rgb(0x0d1929))
                            .child(self.nav.badge(p)),
                    )
                    .when(e.bookmarked, |t| {
                        t.child(icon("\u{e060}").text_size(px(13.)).text_color(rgb(BLUE)))
                    });
            }
            tabs = tabs.child(
                tab.when(!s.exited, |t| {
                    t.child(if s.busy {
                        busy_ring()
                    } else {
                        row().size(px(14.)).flex_none().justify_center().child(
                            div().size(px(7.)).rounded_full().bg(rgb(if s.attention {
                                GOLD
                            } else {
                                TEAL
                            })),
                        )
                    })
                })
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(13.))
                        .text_color(rgb(if active { INK } else { 0xb8c9de }))
                        .child(session_title(&s.label)),
                )
                .child(
                    button(("close", uid))
                        .flex_none()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .px(px(3.))
                        .py(px(3.))
                        .child(icon("\u{e1b2}").text_size(px(13.)))
                        .on_click(cx.listener(move |d, _, _, cx| {
                            cx.stop_propagation();
                            d.desktop.close(uid);
                            cx.notify();
                        })),
                ),
            )
        }
        row()
            .flex_shrink_0()
            .h(px(42.))
            .child(tabs)
            .when(self.desktop.can_reopen(), |r| {
                r.child(
                    button("reopen")
                        .child(icon("\u{e1f5}"))
                        .child(label("Reopen"))
                        .on_click(cx.listener(|d, _, _, cx| {
                            d.desktop.reopen();
                            cx.notify();
                        })),
                )
            })
    }
}
