use super::{Deck, chrome::*};
use crate::{
    chrome::ink as rgb,
    split::drag::{TabDrag, TabPreview},
    updates::UpdatePick,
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

pub(super) const RESIZE_EDGE: Pixels = px(5.);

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
                    Top | Bottom => d.left_0().w_full().h(RESIZE_EDGE),
                    Left | Right => d.top_0().h_full().w(RESIZE_EDGE),
                    _ => d.size(px(9.)),
                })
                .on_mouse_down(MouseButton::Left, move |_, win, _| {
                    win.start_window_resize(edge)
                }),
        );
    }
    surface
}

const TAB_GAP: f32 = 4.;
const TAB_LIST_WIDTH: f32 = 54.;
const REOPEN_WIDTH: f32 = 32.;

fn tab_slots(width: f32, count: usize) -> usize {
    let capacity = |space: f32| ((space + TAB_GAP) / (104. + TAB_GAP)) as usize;
    if count <= capacity(width) {
        count
    } else {
        capacity(width - TAB_LIST_WIDTH - TAB_GAP).max(1)
    }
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
        let scope = self
            .desktop
            .folder()
            .and_then(|p| p.file_name())
            .and_then(|s| s.to_str());
        let suffix = self.caption.strip_prefix(title);
        let unchanged = match scope {
            None => suffix == Some(""),
            Some(folder) => suffix.and_then(|s| s.strip_prefix(" — ")) == Some(folder),
        };
        if !unchanged {
            self.caption.clear();
            self.caption.push_str(title);
            if let Some(s) = scope {
                self.caption.push_str(" — ");
                self.caption.push_str(s);
            }
            window.set_window_title(&format!("{} — OmpDeck", self.caption));
        }
        let app_update = self.desktop.app_update_badge();
        let omp_update = self.desktop.available_omp();
        let backup = self.desktop.backup_badge();
        let pairing = self.desktop.pairing_badge();
        let span = window.viewport_size().width / window.rem_size();
        let button = |id: &'static str| {
            crate::chrome::button(id).when(span < 48., |b| b.px(px(4.)).gap(px(3.)))
        };
        let roomy = wide
            && span > 76.
            && app_update.is_none()
            && omp_update.is_none()
            && backup.is_none()
            && pairing.is_none()
            && self.questions.count() == 0;
        // GPUI returns the first matching native control. An absolute Drag hitbox
        // behind the buttons makes Windows treat their clicks as HTCAPTION.
        let drag = |area: Div| {
            area.h_full()
                .window_control_area(WindowControlArea::Drag)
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
                        && ((start.x - e.position.x).abs() + (start.y - e.position.y).abs())
                            > px(3.)
                    {
                        d.title_press = None;
                        w.start_window_move();
                    }
                }))
                .on_mouse_down(MouseButton::Right, |e, w, _| w.show_window_menu(e.position))
        };
        let unread = self.desktop.inbox_count();
        let mut header = row()
            .h(rems(2.5))
            .relative()
            .when(roomy || span > 102., |h| {
                h.child(
                    row().absolute().inset_0().justify_center().child(
                        session_heading(title)
                            .text_size(rems(0.93))
                            .max_w(relative(if span > 102. { 0.35 } else { 0.28 })),
                    ),
                )
            })
            .px_1()
            .flex_shrink_0()
            .gap_1()
            .child(
                row()
                    .map(drag)
                    .gap_2()
                    .when(span > 44., |r| r.pr_3())
                    .child(
                        div()
                            .bg(rgb(SELECT))
                            .rounded_lg()
                            .p_1()
                            .child(icon("\u{e40d}").text_size(px(20.)).text_color(rgb(BLUE))),
                    )
                    .when(span > 54., |r| {
                        r.child(heading("OmpDeck").text_size(rems(1.)))
                    }),
            )
            .child(
                button("projects-toggle")
                    .occlude()
                    .when(left, |b| b.text_color(rgb(BLUE)).bg(rgb(PANEL)))
                    .child(icon("\u{e098}"))
                    .when(roomy, |b| b.child("Projects"))
                    .tooltip(crate::inventory::tip("Toggle project navigator"))
                    .on_navigate(cx.listener(move |d, _, _, cx| {
                        d.sidebar = !left;
                        d.nav.dismiss();
                        if !wide {
                            d.insights.open = None;
                            d.inspector = Some(false);
                        }
                        cx.notify();
                    })),
            )
            .child(drag(div().flex_1()))
            .when_some(pairing, |h, p| {
                h.child(
                    button("pairing-status")
                        .text_color(rgb(if p.device.is_some() { GOLD } else { TEAL }))
                        .tooltip(crate::inventory::tip(&p.label))
                        .child(if span > 58. {
                            p.label
                        } else if p.device.is_some() {
                            "Approve".into()
                        } else {
                            p.expires
                        })
                        .on_click(cx.listener(|d, _, _, cx| {
                            d.desktop.mobile_restore();
                            cx.notify();
                        })),
                )
            })
            .when(self.questions.count() > 0, |h| {
                let (count, age) = (self.questions.count(), self.questions.age());
                h.child(
                    button("needs-you")
                        .text_color(rgb(GOLD))
                        .tooltip(crate::inventory::tip(&format!(
                            "Needs you · Ctrl+Shift+I\nNext waiting session · Ctrl+Shift+N{}",
                            age.as_ref()
                                .map(|age| format!("\nLongest wait: {age}"))
                                .unwrap_or_default()
                        )))
                        .child(match age {
                            Some(age) if span > 66. => format!("Needs you · {count} · {age}"),
                            _ if span > 59. => format!("Needs you · {count}"),
                            _ => format!("! {count}"),
                        })
                        .on_click(cx.listener(|d, _, _, cx| {
                            d.command(desktop::NativeAction::NeedsYou, cx)
                        })),
                )
            })
            .child(
                button("bell")
                    .tooltip(crate::inventory::tip(
                        "Activity · jobs, reviews and notifications",
                    ))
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
                    .role(Role::Button)
                    .tab_index(0)
                    .focus_visible(|s| s.border_color(rgb(BLUE)))
                    .tooltip(crate::inventory::tip("Tools and quick settings"))
                    .occlude()
                    .child(icon("\u{e1b1}"))
                    .when(roomy, |b| b.child("Tools"))
                    .on_click(cx.listener(|d, e: &ClickEvent, w, cx| {
                        d.tools = Some(crate::context_menu::Popup::open(
                            e.position(),
                            w.focused(cx),
                            w,
                            cx,
                            |d, _, _, cx| {
                                d.tools = None;
                                cx.notify();
                            },
                        ));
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
                        d.inspector = Some(d.insights.open.take().is_some() || !right);
                        cx.notify();
                    })),
            );
        let badge = |id, name: String, hint: String, pick: UpdatePick| {
            button(id)
                .occlude()
                .text_color(rgb(GOLD))
                .tooltip(crate::inventory::tip(&hint))
                .child(
                    div()
                        .max_w(rems(if span > 70. { 9. } else { 4.5 }))
                        .truncate()
                        .child(name),
                )
                .on_click(cx.listener(move |d, _, w, cx| {
                    d.apply_update_pick(pick.clone(), w, cx);
                    cx.notify();
                }))
        };
        if let Some(version) = omp_update {
            header = header.child(badge(
                "omp-update",
                format!("omp {version}"),
                format!("Update omp to {version} in a new tab"),
                UpdatePick::Command("omp.update"),
            ));
        }
        if let Some((name, action)) = app_update {
            let hint = if action.is_some() {
                format!("Update to {name} and restart OmpDeck")
            } else {
                format!("{name} — Open update manager")
            };
            header = header.child(badge(
                "app-update",
                name,
                hint,
                action.map_or(UpdatePick::Manager, UpdatePick::App),
            ));
        }
        if let Some(chip) = backup {
            let started = chip.started_unix_ms;
            let deck = cx.weak_entity();
            header = header.child(
                button("backup-activity")
                    .occlude()
                    .text_color(rgb(TEAL))
                    .child(icon("\u{e091}"))
                    .when(span > 76., |b| {
                        b.child(div().max_w(px(110.)).truncate().child(chip.label.clone()))
                    })
                    .child(
                        crate::backups::activity_bar(chip.fraction).w(px(if span > 62. {
                            56.
                        } else {
                            28.
                        })),
                    )
                    .when_some(chip.percent.filter(|_| span > 42.), |b, p| {
                        b.child(format!("{p}%"))
                    })
                    .when(!self.was_modal, |b| {
                        crate::controls::offset_tip(
                            b,
                            crate::controls::Side::Below,
                            move |_, cx| crate::backups::activity_tip(deck.clone(), started, cx),
                        )
                    })
                    .on_click(cx.listener(move |d, _, _, cx| {
                        if d.desktop
                            .backup_badge()
                            .is_some_and(|job| job.started_unix_ms == started)
                        {
                            d.desktop.open_backup_activity();
                            cx.notify();
                        }
                    })),
            );
        }
        if self.client_frame(window) && !window.is_fullscreen() {
            // Windows dispatches these native areas itself, including restore and
            // WM_CLOSE. A second click handler would also request a maximize.
            header = header
                .child(div().w(px(1.)).h(px(19.)).bg(rgb(LINE)).mx_1())
                .child(
                    button("minimize")
                        .window_control_area(WindowControlArea::Min)
                        .child(icon("\u{e11c}"))
                        .when(!cfg!(windows), |b| {
                            b.on_click(|_, w, _| w.minimize_window())
                        }),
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
                        .when(!cfg!(windows), |b| b.on_click(|_, w, _| w.zoom_window())),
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
                        .when(!cfg!(windows), |b| {
                            b.on_click(cx.listener(|d, _, _, cx| d.request_close(cx)))
                        }),
                );
        }
        header
    }

    pub(super) fn tab_strip(&self, width: Pixels, cx: &Context<Self>) -> Div {
        let reopen = self.desktop.can_reopen();
        let available = f32::from(width) - if reopen { REOPEN_WIDTH + TAB_GAP } else { 0. };
        let count = self.tabs.len();
        let slots = tab_slots(available, count);
        let overflow = count > slots;
        let space = available
            - if overflow {
                TAB_LIST_WIDTH + TAB_GAP
            } else {
                0.
            };
        let slot_width = (space + TAB_GAP) / slots.max(1) as f32 - TAB_GAP;
        let compact = slot_width < 180.;
        let mut tabs = row().flex_1().min_w_0().gap(px(TAB_GAP)).h_full();
        // Select on a completed click: selecting on press would move a hidden
        // tab into the focused pane before the drag even crossed its threshold.
        let owner = cx.entity();
        let review = self.desktop.pending_reviews();
        // Keep the leading tabs stable. Only the last slot needs to change
        // when the user picks a tab beyond the visible prefix.
        for slot in 0..slots {
            let i = if slot + 1 == slots {
                self.active
                    .filter(|&i| i >= slots && i < count)
                    .unwrap_or(slot)
            } else {
                slot
            };
            let s = &self.tabs[i];
            let active = self.active == Some(i);
            let mood = Mood::of(s);
            let project = s.path.as_deref().and_then(|p| self.nav.lookup(p));
            let uid = s.uid;
            let tone = rgb(mood.tone());
            // A response is required vs. a completed turn not yet read. Neither
            // should look like the theme's running dot or selected tab.
            let alert = matches!(mood, Mood::Attention | Mood::Unread);
            let (fill, edge) = if active {
                (rgb(PANEL), rgb(CONTROL_LINE))
            } else {
                match mood {
                    Mood::Attention => (rgb(0x3a2029), tone),
                    Mood::Unread => (rgb(0x2a2414), tone),
                    Mood::Working => (rgb(PANEL), tone.alpha(0.5)),
                    Mood::Idle | Mood::Exited => (rgb(PANEL), rgb(LINE)),
                }
            };
            let mut tab = row()
                .id(("tab", uid))
                .group("tab")
                .cursor_pointer()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .gap(px(if compact { 2. } else { 5. }))
                .h(rems(2.72))
                .min_h(px(34.))
                .max_h(px(46.))
                .pl(px(if compact { 4. } else { 8. }))
                .pr(px(3.))
                .max_w(px(272.))
                .bg(fill)
                .rounded_xl()
                .border_1()
                .border_color(edge)
                .shadow_sm()
                // The active tab wears the accent on its top edge, washing down into the tab.
                .when(active, |t| {
                    let accent = rgb(BLUE);
                    t.bg(linear_gradient(
                        180.,
                        linear_color_stop(fill.blend(accent.alpha(0.3)), 0.),
                        linear_color_stop(fill, 0.9),
                    ))
                    .shadow(vec![
                        BoxShadow::new(px(0.), px(2.), accent.into()).inset(),
                        BoxShadow::new(px(0.), px(-2.), accent.alpha(0.4).into())
                            .blur_radius(px(10.))
                            .spread_radius(px(-3.)),
                        BoxShadow::new(px(0.), px(3.), black().alpha(0.3)).blur_radius(px(8.)),
                    ])
                })
                .when(mood == Mood::Exited, |t| t.opacity(0.62))
                .hover(move |s| {
                    if active {
                        s.border_color(rgb(HOVER_LINE))
                    } else if alert {
                        crate::chrome::lift(s).border_color(edge)
                    } else {
                        crate::chrome::lift(s)
                    }
                })
                // The card would cover the menu opened from this tab.
                .when(self.menu.is_none(), |t| {
                    let owner = owner.clone();
                    t.tooltip(move |_, cx| {
                        let card = owner.read(cx).tab_card(uid).unwrap_or_default();
                        cx.new(|_| card).into()
                    })
                })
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
            if !compact && let Some((p, _)) = project {
                tab = tab.child(
                    div()
                        .rounded_md()
                        .p_1()
                        .bg(rgb(0x0d1929))
                        .border_1()
                        .border_color(rgb(LINE))
                        .child(self.nav.badge(p)),
                );
            }
            let mark = match mood {
                Mood::Working => busy_ring(),
                Mood::Attention | Mood::Unread => {
                    let glyph = if mood == Mood::Unread {
                        "\u{e059}"
                    } else {
                        "\u{e077}"
                    };
                    row()
                        .size(px(21.))
                        .flex_none()
                        .justify_center()
                        .rounded_md()
                        .bg(tone)
                        .text_color(rgb(0x241508))
                        .child(icon(glyph).text_size(px(15.)))
                }
                Mood::Idle => row()
                    .size(px(14.))
                    .flex_none()
                    .justify_center()
                    .child(div().size(px(7.)).rounded_full().bg(tone)),
                Mood::Exited => row().size(px(14.)).flex_none().justify_center().child(
                    div()
                        .size(px(7.))
                        .rounded_full()
                        .border_1()
                        .border_color(tone),
                ),
            };
            tab = tab
                .child(mark)
                .when_some(
                    self.desktop.split().and_then(|split| split.slot_of(uid)),
                    |b, i| {
                        b.child(
                            label(format!("{}", i + 1))
                                .text_size(px(11.))
                                .text_color(rgb(BLUE))
                                .bg(rgb(PANEL))
                                .px(px(if compact { 1. } else { 4. }))
                                .rounded_sm(),
                        )
                    },
                )
                .when(review.contains(&uid), |b| {
                    b.child(
                        label(if slot_width < 235. { "!" } else { "Review" })
                            .text_size(px(11.))
                            .text_color(rgb(GOLD)),
                    )
                })
                .child(
                    column()
                        .flex_1()
                        .justify_center()
                        .when(active, |c| {
                            let name = project.map_or_else(
                                || {
                                    s.cwd
                                        .file_name()
                                        .unwrap_or(s.cwd.as_os_str())
                                        .to_string_lossy()
                                        .into_owned()
                                },
                                |(p, _)| self.nav.groups[p].name.clone(),
                            );
                            c.child(
                                label(name)
                                    .truncate()
                                    .text_size(rems(0.76))
                                    .line_height(rems(0.85))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(BLUE)),
                            )
                        })
                        .when(!active && alert, |c| {
                            c.child(
                                label(mood.name())
                                    .truncate()
                                    .text_size(rems(0.76))
                                    .line_height(rems(0.85))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(INK)),
                            )
                        })
                        .child(
                            div()
                                .truncate()
                                .text_size(rems(0.93))
                                .line_height(rems(1.06))
                                .when(active, |t| t.font_weight(FontWeight::SEMIBOLD))
                                .text_color(rgb(if active { INK } else { 0xb8c9de }))
                                .child(session_title(&s.label)),
                        ),
                );
            if let Some((_, e)) = project {
                let (id, pinned) = (e.session.id.clone(), !e.bookmarked);
                tab = tab.child(
                    button(("tab-bookmark", uid))
                        .flex_none()
                        .px(px(if compact { 1. } else { 3. }))
                        .py(px(3.))
                        .text_color(rgb(if e.bookmarked { BLUE } else { MUTED }))
                        .when(!e.bookmarked, |b| {
                            b.invisible().group_hover("tab", |s| s.visible())
                        })
                        .tooltip(crate::inventory::tip(if e.bookmarked {
                            "Remove bookmark"
                        } else {
                            "Bookmark session"
                        }))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(icon("\u{e060}").text_size(px(13.)))
                        .on_click(cx.listener(move |d, _, _, cx| {
                            cx.stop_propagation();
                            d.desktop.sidebar_action(desktop::SidebarAction::Bookmark {
                                id: id.clone(),
                                pinned,
                            });
                            cx.notify();
                        })),
                );
            }
            tabs = tabs.child(
                tab.child(
                    button(("close", uid))
                        .flex_none()
                        .px(px(if compact { 1. } else { 3. }))
                        .py(px(3.))
                        .when(!active, |b| {
                            b.invisible().group_hover("tab", |s| s.visible())
                        })
                        .tooltip(crate::inventory::tip("Close tab"))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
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
            .gap(px(TAB_GAP))
            .h(rems(3.))
            .min_h(px(38.))
            .max_h(px(50.))
            .child(tabs)
            .when(overflow, |r| {
                r.child(
                    button("tab-list")
                        .flex_none()
                        .w(px(TAB_LIST_WIDTH))
                        .px_0()
                        .gap(px(2.))
                        .justify_center()
                        .role(Role::Button)
                        .aria_label("Show all open tabs")
                        .tooltip(crate::inventory::tip("Show all open tabs"))
                        .child(
                            label(format!("+{}", count - slots))
                                .text_size(px(11.))
                                .truncate(),
                        )
                        .child(icon(desktop::chat_glyph("down")).text_size(px(14.)))
                        .on_click(cx.listener(Self::open_tab_list)),
                )
            })
            .when(reopen, |r| {
                r.child(
                    button("reopen")
                        .w(px(REOPEN_WIDTH))
                        .flex_none()
                        .px_0()
                        .justify_center()
                        .aria_label("Reopen closed tab")
                        .tooltip(crate::inventory::tip("Reopen closed tab (Ctrl+Shift+T)"))
                        .child(icon("\u{e1f5}"))
                        .on_click(cx.listener(|d, _, _, cx| {
                            d.desktop.reopen();
                            cx.notify();
                        })),
                )
            })
    }

    /// A snapshot of what a tab is, for its hover card.
    fn tab_card(&self, uid: u64) -> Option<TabCard> {
        let tab = self.tabs.iter().find(|t| t.uid == uid)?;
        let mood = Mood::of(tab);
        let hit = tab.path.as_deref().and_then(|p| self.nav.lookup(p));
        let project = hit
            .map(|(p, _)| self.nav.groups[p].name.clone())
            .or_else(|| {
                tab.cwd
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
            })
            .unwrap_or_else(|| tab.cwd.display().to_string());
        let mut activity = match mood {
            Mood::Exited => "Process ended".to_owned(),
            Mood::Attention => "Waiting for you".to_owned(),
            Mood::Working => "Working on a turn".to_owned(),
            Mood::Unread => "Turn ended · unread".to_owned(),
            Mood::Idle => "Idle · ready for a prompt".to_owned(),
        };
        if let Some((_, e)) = hit {
            let age = crate::sidebar::age_label(
                e.session.modified.elapsed().unwrap_or_default().as_secs(),
            );
            activity.push_str(&if age == "now" {
                " · updated just now".to_owned()
            } else {
                format!(" · updated {age} ago")
            });
        }
        let model = if tab.terminal && tab.model.is_none() {
            "Plain terminal".to_owned()
        } else {
            let name = tab.model.as_deref().unwrap_or("Unknown model");
            match tab.thinking.as_deref().filter(|t| !t.is_empty()) {
                Some(effort) => format!("{name} · {effort}"),
                None => name.to_owned(),
            }
        };
        Some(TabCard {
            title: tab.label.clone().into(),
            state: mood.name(),
            tone: mood.tone(),
            project: project.into(),
            location: deck_core::sessions::abbreviate_home(&tab.cwd).into(),
            model: model.into(),
            activity: activity.into(),
            branch: hit.and_then(|(_, e)| e.branch.clone()).map(Into::into),
            progress: self
                .desktop
                .progress_badge(tab.path.as_deref(), None)
                .map(Into::into),
            session: hit.map(|(_, e)| {
                let id = &e.session.id;
                id.chars().take(8).collect::<String>().into()
            }),
            bookmarked: hit.is_some_and(|(_, e)| e.bookmarked),
        })
    }
}

/// The one state a tab is in; drives its outline, indicator and hover card.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mood {
    Exited,
    Attention,
    Working,
    Unread,
    Idle,
}

impl Mood {
    fn of(tab: &desktop::NativeTab) -> Self {
        if tab.exited {
            Self::Exited
        } else if tab.attention {
            Self::Attention
        } else if tab.busy {
            Self::Working
        } else if tab.bell {
            Self::Unread
        } else {
            Self::Idle
        }
    }
    fn tone(self) -> u32 {
        match self {
            Self::Exited => MUTED,
            Self::Attention => 0xff766b,
            Self::Working => BLUE,
            Self::Unread => 0xffc04a,
            Self::Idle => TEAL,
        }
    }
    fn name(self) -> &'static str {
        match self {
            Self::Exited => "Exited",
            Self::Attention => "Needs you",
            Self::Working => "Working",
            Self::Unread => "Finished",
            Self::Idle => "Idle",
        }
    }
}

/// Hover card for a tab: who it is, where it lives, what model runs it and
/// what it is doing.
#[derive(Default)]
struct TabCard {
    title: SharedString,
    state: &'static str,
    tone: u32,
    project: SharedString,
    location: SharedString,
    model: SharedString,
    activity: SharedString,
    branch: Option<SharedString>,
    progress: Option<SharedString>,
    session: Option<SharedString>,
    bookmarked: bool,
}

fn fact(key: &'static str, value: impl IntoElement) -> Div {
    row()
        .items_start()
        .gap_3()
        .child(label(key).w(px(62.)).flex_none())
        .child(column().flex_1().whitespace_normal().child(value))
}

impl Render for TabCard {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        if self.title.is_empty() {
            return div().into_any_element();
        }
        let tone = rgb(self.tone);
        let mut body = column()
            .gap_2()
            .p_3()
            .child(fact(
                "Project",
                column()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(self.project.clone()),
                    )
                    .child(
                        label(self.location.clone())
                            .font_family("JetBrains Mono")
                            .text_size(px(11.))
                            .whitespace_normal(),
                    ),
            ))
            .child(fact(
                "Model",
                info_badge(self.model.clone()).self_start().max_w_full(),
            ))
            .child(fact(
                "Activity",
                div().text_color(tone).child(self.activity.clone()),
            ));
        if let Some(progress) = &self.progress {
            body = body.child(fact(
                "Progress",
                info_badge(progress.clone()).self_start().max_w_full(),
            ));
        }
        if let Some(branch) = &self.branch {
            body = body.child(fact(
                "Branch",
                info_badge(branch.clone()).self_start().max_w_full(),
            ));
        }
        if let Some(id) = &self.session {
            body = body.child(fact(
                "Session",
                row()
                    .gap_2()
                    .child(info_badge(id.clone()))
                    .when(self.bookmarked, |r| {
                        r.child(
                            row()
                                .gap_1()
                                .text_color(rgb(BLUE))
                                .child(icon("\u{e060}").text_size(px(12.)))
                                .child("Bookmarked"),
                        )
                    }),
            ));
        }
        column()
            .w(px(330.))
            .font(ui_face())
            .text_size(px(12.))
            .text_color(rgb(INK))
            .bg(rgb(PANEL))
            .border_1()
            .border_color(rgb(0x405f80))
            .rounded_lg()
            .shadow_lg()
            .overflow_hidden()
            .child(
                row()
                    .items_start()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .bg(rgb(0x1b3049))
                    .border_b_1()
                    .border_color(rgb(LINE))
                    .child(
                        div()
                            .mt(px(5.))
                            .size(px(8.))
                            .flex_none()
                            .rounded_full()
                            .bg(tone),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .whitespace_normal()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(13.))
                            .child(session_title(&self.title)),
                    )
                    .child(info_badge(self.state).flex_none()),
            )
            .child(body)
            .into_any_element()
    }
}
