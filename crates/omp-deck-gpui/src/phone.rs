use crate::inventory::{pill, tip};
use crate::{
    Deck,
    chrome::{ink as rgb, *},
    search::Search,
};
use deck_service::gateway::protocol::{DeviceView, MobileView, PairingState, RelayLink};
use desktop::phone::{self, Action, Form};
use gpui::{prelude::*, *};
#[derive(Default)]
pub(super) struct Phone {
    pub open: bool,
    form: Option<Form>,
    value: Option<Entity<Search>>,
    secret: Option<Entity<Search>>,
    focus: Option<FocusHandle>,
    expanded: std::collections::HashSet<String>,
    timer: Option<Task<()>>,
}

fn panel_state_key(form: Option<&Form>) -> &'static str {
    match form {
        None => "device-overview",
        Some(Form::Pair(pair)) if matches!(pair.state, PairingState::Waiting) => "device-scan",
        Some(Form::Pair(_)) => "device-verify",
        Some(_) => "device-edit",
    }
}

const DANGER: u32 = 0xff7b86;
const SURFACE: u32 = 0x192a3f;

fn card() -> Div {
    column()
        .flex_shrink_0()
        .p_3()
        .gap_2()
        .rounded_xl()
        .bg(rgb(PANEL))
        .border_1()
        .border_color(rgb(LINE))
}

fn key_value(key: &'static str, value: &str) -> Div {
    column()
        .gap_1()
        .flex_1()
        .min_w(px(210.))
        .rounded_lg()
        .p_2()
        .bg(rgb(SURFACE))
        .child(label(key))
        .child(
            div()
                .font_family("JetBrains Mono")
                .text_size(px(13.))
                .text_color(rgb(INK))
                .child(value.to_owned()),
        )
}

fn notice(text: impl Into<SharedString>, color: u32) -> Div {
    row()
        .items_start()
        .rounded_lg()
        .p_3()
        .bg(rgb(color).alpha(0.08))
        .border_1()
        .border_color(rgb(color).alpha(0.45))
        .child(icon("\u{e193}").text_color(rgb(color)))
        .child(label(text).min_w_0().flex_1().text_color(rgb(color)))
}

fn action(name: &'static str, action: Action, cx: &Context<Deck>) -> Stateful<Div> {
    let tone = match action {
        Action::Revoke(_) | Action::ClearRelay => DANGER,
        Action::Pair | Action::Reconnect => BLUE,
        _ => INK,
    };
    button(name)
        .text_color(rgb(tone))
        .border_color(rgb(LINE))
        .shadow_sm()
        .when(action == Action::Pair, |b| {
            b.bg(rgb(SELECT)).border_color(rgb(BLUE))
        })
        .child(name)
        .on_click(cx.listener(move |d, _, _, cx| {
            d.desktop.mobile_action(action.clone());
            cx.notify();
        }))
}
impl Phone {
    fn device(&self, device: &DeviceView, now: u64, cx: &Context<Deck>) -> Stateful<Div> {
        let id = &device.id;
        let expanded = self.expanded.contains(id);
        let toggle = id.clone();
        let perms = device.permissions;
        let status = if device.online { TEAL } else { MUTED };
        card()
            .id(id.clone())
            .child(
                button("device-details")
                    .px_1()
                    .py_1()
                    .text_color(rgb(INK))
                    .child(icon(if expanded { "\u{e06d}" } else { "\u{e06f}" }))
                    .child(heading(device.name.clone()).min_w_0().flex_1())
                    .child(label(device.platform.clone()).truncate())
                    .child(pill(phone::presence_text(device, now), status))
                    .on_click(cx.listener(move |d, _, _, cx| {
                        if !d.phone.expanded.remove(&toggle) {
                            d.phone.expanded.insert(toggle.clone());
                        }
                        cx.notify();
                    })),
            )
            .child(
                row()
                    .flex_wrap()
                    .gap_y_2()
                    .child(pill("View", BLUE))
                    .when(perms.control, |r| r.child(pill("Control", GOLD)))
                    .when(perms.manage, |r| r.child(pill("Manage", DANGER)))
                    .child(if device.push {
                        pill("Push on", TEAL)
                    } else {
                        pill("Push off", MUTED)
                    })
                    .child(div().flex_1())
                    .child(action("Rename…", Action::Rename(id.clone()), cx))
                    .child(action("Permissions…", Action::Permissions(id.clone()), cx))
                    .child(action("Revoke…", Action::Revoke(id.clone()), cx)),
            )
            .when(expanded, |c| {
                c.child(row().child(key_value("Device fingerprint", &device.fingerprint)))
            })
    }

    fn overview(&self, v: &MobileView, off: bool, up: bool, now: u64, cx: &Context<Deck>) -> Div {
        let link = phone::link_label(&v.link, off);
        let color = match v.link {
            RelayLink::Up if up => TEAL,
            RelayLink::Refused { .. } => DANGER,
            _ => GOLD,
        };
        let block = phone::pair_block(Some(v), off, up);
        let connection = card()
            .child(
                row()
                    .flex_wrap()
                    .child(heading("Connection").flex_1())
                    .child(if !up {
                        pill("Gateway offline", DANGER)
                    } else if off {
                        pill("Mobile access off", GOLD)
                    } else {
                        pill("Gateway online", TEAL)
                    })
                    .child(pill(format!("Relay · {}", link.text), color)),
            )
            .when_some(link.detail, |c, why| c.child(notice(why, color)))
            .when_some(v.relay.as_ref(), |c, r| {
                c.child(
                    row()
                        .items_stretch()
                        .flex_wrap()
                        .child(key_value("Relay address", &r.url))
                        .child(key_value("Room ID", &r.room_id)),
                )
            })
            .when(!v.fingerprint.is_empty(), |c| {
                c.child(row().child(key_value("This desktop’s fingerprint", &v.fingerprint)))
            })
            .child(
                row()
                    .flex_wrap()
                    .child(
                        button("mobile-settings")
                            .border_color(rgb(LINE))
                            .child(icon("\u{e154}"))
                            .child(if off {
                                "Enable mobile access…"
                            } else {
                                "Gateway settings…"
                            })
                            .on_click(cx.listener(|d, _, _, cx| d.mobile_preferences(cx))),
                    )
                    .child(action(
                        if v.relay.is_some() {
                            "Change relay…"
                        } else {
                            "Set relay…"
                        },
                        Action::EditRelay,
                        cx,
                    ))
                    .when(v.relay.is_some(), |r| {
                        r.child(action("Clear relay…", Action::ClearRelay, cx))
                    })
                    .when(phone::can_reconnect(Some(v), off) && up, |r| {
                        r.child(action("Reconnect", Action::Reconnect, cx))
                    }),
            );
        let mut content = column().gap_3().child(connection)
            .child(row().mt_1().flex_wrap().child(heading("Paired devices"))
                .child(pill(v.devices.len().to_string(),BLUE)).child(div().flex_1())
                .when(block.is_none(), |r| r.child(action("Pair device",Action::Pair,cx)))
                .when(v.pairing.is_some(), |r| r.child(section_header("restore-pair").child("Show pairing")
                    .on_click(cx.listener(|d,_,_,cx| {d.desktop.mobile_restore();cx.notify();})))))
            .when_some(block.filter(|_| v.pairing.is_none()), |c,why| c.child(label(why.text())))
            .when(v.devices.is_empty(), |c| c.child(card().items_center().py_5()
                .child(heading("No devices paired"))
                .child(label("Pair your phone to view sessions through your encrypted relay connection."))));
        for device in &v.devices {
            content = content.child(self.device(device, now, cx));
        }
        content
    }
}

impl Deck {
    pub(super) fn phone_reply(&mut self, answer: Option<bool>, cx: &mut Context<Self>) {
        if let Some(form) = &self.phone.form {
            let value = self.phone.value.as_ref().map_or("", |e| e.read(cx).value());
            let key = self
                .phone
                .secret
                .as_ref()
                .map_or("", |e| e.read(cx).value());
            self.desktop.mobile_reply(form, answer, value, key);
            if let Some(e) = self.phone.secret.take() {
                e.update(cx, |e, cx| e.clear(cx));
            }
            if self.desktop.mobile_form().is_none() {
                self.phone.form = None;
                self.phone.value = None;
                self.phone.focus = None;
            }
        } else {
            self.phone = Default::default();
            self.request_focus = true;
        }
        cx.notify();
    }
    pub(super) fn phone_panel(&mut self, w: &mut Window, cx: &mut Context<Self>) -> Div {
        let (view, off, up, now) = self.desktop.mobile_state();
        let panel_state = self.desktop.mobile_form();
        let form = panel_state.as_ref().map(|p| &p.form);
        let focus = self.phone.focus.get_or_insert_with(|| {
            let f = cx.focus_handle();
            f.focus(w, cx);
            f
        });
        let mut b = panel()
            .track_focus(focus)
            .max_h(relative(0.92))
            .w(px(808.))
            .max_w(relative(0.94))
            .shadow_lg()
            .child(
                row()
                    .p_4()
                    .border_b_1()
                    .border_color(rgb(LINE))
                    .flex_shrink_0()
                    .child(
                        div()
                            .rounded_lg()
                            .p_2()
                            .bg(rgb(SELECT))
                            .child(icon("\u{e10b}").text_color(rgb(BLUE))),
                    )
                    .child(
                        heading(
                            panel_state
                                .as_ref()
                                .map_or("Mobile access", |p| p.title)
                                .to_owned(),
                        )
                        .flex_1(),
                    )
                    .child(
                        button("dismiss-phone")
                            .tooltip(tip(if matches!(form, Some(Form::Pair(_))) {
                                "Hide pairing"
                            } else {
                                "Close"
                            }))
                            .child(icon("\u{e1b2}"))
                            .on_click(cx.listener(|d, _, _, cx| d.phone_reply(None, cx))),
                    ),
            );
        let mut list = column().gap_3();
        let mut footer = None;
        if matches!(form, Some(Form::Pair(_))) {
            if self.phone.timer.is_none() {
                self.phone.timer = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_secs(1))
                        .await;
                    let _ = this.update(cx, |d, cx| {
                        d.phone.timer = None;
                        cx.notify();
                    });
                }));
            }
        } else {
            self.phone.timer = None;
        }
        if self.phone.form.as_ref() != form {
            self.phone.form = form.cloned();
            self.phone.value = None;
            self.phone.secret = None;
        }
        if let Some(p) = panel_state {
            let mut yes = "Save";
            let mut no = "Cancel";
            match &p.form {
                Form::Relay | Form::Rename(_) => {
                    let input = self.phone.value.get_or_insert_with(|| {
                        let e = cx.new(|cx| Search::new("Enter a value", cx));
                        e.update(cx, |f, cx| {
                            f.populate(p.value, cx);
                            f.focus(w, cx);
                        });
                        e
                    });
                    let relay = p.form == Form::Relay;
                    list = list.child(card()
                        .child(heading(if relay { "Relay URL" } else { "Device name" }))
                        .when(relay, |c| c.child(label("Use wss:// for remote connections. Plain ws:// is limited to this computer.")))
                        .child(input.clone()));
                    if relay {
                        let key = self
                            .phone
                            .secret
                            .get_or_insert_with(|| cx.new(Search::masked))
                            .clone();
                        list = list.child(card()
                            .child(row().child(heading("Room key")).child(pill("Write only", GOLD)))
                            .child(key)
                            .child(label("Enter the room key each time you change the relay. It stays on this computer.")))
                            .child(notice("Only use a relay host you trust. It serves the web app that runs on your phone.",GOLD));
                    }
                }
                Form::Revoke(_) | Form::Clear => {
                    yes = if p.form == Form::Clear {
                        "Clear"
                    } else {
                        "Revoke"
                    };
                    list = list.child(notice(p.value.to_owned(), DANGER));
                }
                Form::Permissions(_) => list = list.child(heading(p.value.to_owned())),
                Form::Pair(pair) => {
                    let waiting = matches!(pair.state, PairingState::Waiting);
                    list = list.child(
                        row()
                            .flex_wrap()
                            .child(pill("1   Scan code", if waiting { BLUE } else { TEAL }))
                            .child(pill(
                                "2   Verify & allow",
                                if waiting { MUTED } else { BLUE },
                            ))
                            .child(div().flex_1())
                            .child(pill(
                                format!(
                                    "Expires in {}",
                                    phone::countdown(pair.expires_unix_ms, now)
                                ),
                                GOLD,
                            )),
                    );
                    match &pair.state {
                        PairingState::Approval {
                            name,
                            platform,
                            fingerprint,
                        } => {
                            yes = "Approve";
                            no = "Deny";
                            let mut keys = row()
                                .flex_wrap()
                                .items_stretch()
                                .child(key_value("Phone · compare this code", fingerprint));
                            if let Some(v) = view.as_deref().filter(|v| !v.fingerprint.is_empty()) {
                                keys = keys
                                    .child(key_value("Desktop · for reference", &v.fingerprint));
                            }
                            list = list.child(card().child(row().child(heading(name.clone()).flex_1())
                                .child(pill(platform.clone(), BLUE))).child(keys))
                                .child(notice("Deny if the phone codes don’t match or you didn’t start pairing.", GOLD));
                        }
                        PairingState::Waiting => {
                            yes = "Copy pairing link";
                            no = "Cancel pairing";
                            let instructions = column().min_w(px(210.)).flex_1().gap_3()
                                .child(heading("Connect your phone"))
                                .child(label("Open the companion on your phone and scan this code, or copy the pairing link to your phone."))
                                .child(label("Keep this window open. You’ll compare the phone fingerprint before granting access."))
                                .child(notice("Keep the code and link private. They are single-use credentials.",GOLD));
                            let mut scan = row().flex_wrap().justify_center().gap_4();
                            if let Some(grid) = p.grid {
                                let total = grid.total();
                                let weak = cx.weak_entity();
                                let id = pair.pairing.clone();
                                let scale = w.scale_factor();
                                let module = (314. * scale / total as f32).floor().max(1.) / scale;
                                scan = scan.child(
                                    canvas(
                                        |_, _, _| {},
                                        move |bounds, _, window, cx| {
                                            let Some(deck) = weak.upgrade() else { return };
                                            let Some(panel) = deck.read(cx).desktop.mobile_form()
                                            else {
                                                return;
                                            };
                                            let Some(q) = panel.grid else { return };
                                            if !matches!(&panel.form,Form::Pair(p) if p.pairing==id)
                                            {
                                                return;
                                            }
                                            window.paint_quad(fill(bounds, gpui::rgb(0xffffff)));
                                            let pad = (q.total() - q.size()) / 2;
                                            for y in 0..q.size() {
                                                let mut x = 0;
                                                while x < q.size() {
                                                    if !q.is_dark(x, y) {
                                                        x += 1;
                                                        continue;
                                                    }
                                                    let start = x;
                                                    while x < q.size() && q.is_dark(x, y) {
                                                        x += 1;
                                                    }
                                                    let origin = bounds.origin
                                                        + point(
                                                            px((pad + start) as f32 * module),
                                                            px((pad + y) as f32 * module),
                                                        );
                                                    window.paint_quad(fill(
                                                        Bounds::new(
                                                            origin,
                                                            size(
                                                                px((x - start) as f32 * module),
                                                                px(module),
                                                            ),
                                                        ),
                                                        gpui::rgb(0),
                                                    ));
                                                }
                                            }
                                        },
                                    )
                                    .size(px(module * total as f32))
                                    .flex_shrink_0(),
                                );
                            }
                            list = list.child(card().child(if p.value.is_empty() {
                                scan.child(instructions)
                            } else {
                                scan.child(label(p.value.to_owned()))
                            }));
                        }
                    }
                }
            }
            if let Some(perms) = p.permissions {
                list = list
                    .child(
                        row()
                            .child(heading("Access"))
                            .child(pill("View always on", BLUE)),
                    )
                    .child(label(phone::EXPLANATIONS[0]));
                for (i, name, on) in [(1, "Control", perms.control), (2, "Manage", perms.manage)] {
                    let expected = p.form.clone();
                    list = list.child(
                        card()
                            .when(on, |c| c.border_color(rgb(GOLD)))
                            .child(
                                row().child(heading(name).flex_1()).child(
                                    button(name)
                                        .border_color(rgb(LINE))
                                        .child(if on { "Enabled" } else { "Disabled" })
                                        .when(on, |b| b.bg(rgb(SELECT)).text_color(rgb(BLUE)))
                                        .on_click(cx.listener(move |d, _, _, cx| {
                                            d.desktop.mobile_toggle(&expected, i == 2);
                                            cx.notify();
                                        })),
                                ),
                            )
                            .child(label(phone::EXPLANATIONS[i]).text_color(rgb(if on {
                                GOLD
                            } else {
                                MUTED
                            }))),
                    );
                }
            }
            if let Some(err) = p.error {
                list = list.child(label(err.to_owned()).text_color(rgb(GOLD)));
            }
            if !p.busy {
                let expired = matches!(&p.form,Form::Pair(pair) if now >= pair.expires_unix_ms);
                let destructive = matches!(p.form, Form::Revoke(_) | Form::Clear);
                footer =
                    Some(
                        row()
                            .flex_wrap()
                            .justify_end()
                            .child(button("phone-no").child(no).on_click(
                                cx.listener(|d, _, _, cx| d.phone_reply(Some(false), cx)),
                            ))
                            .when(
                                !expired && (yes != "Copy pairing link" || p.value.is_empty()),
                                |r| {
                                    r.child(
                                        section_header("phone-yes")
                                            .child(yes)
                                            .when(destructive, |b| {
                                                b.bg(rgb(0x3a2029))
                                                    .text_color(rgb(DANGER))
                                                    .border_color(rgb(DANGER))
                                            })
                                            .on_click(cx.listener(|d, _, _, cx| {
                                                d.phone_reply(Some(true), cx)
                                            })),
                                    )
                                },
                            ),
                    );
            } else {
                footer = Some(
                    row()
                        .child(busy_ring())
                        .child(label("Waiting for gateway…")),
                );
            }
        } else if let Some(v) = view.as_deref() {
            list = self.phone.overview(v, off, up, now, cx);
        } else if !up {
            list = list.child(notice(
                "Gateway is offline. Device information is unavailable.",
                GOLD,
            ));
        } else {
            list = list.child("Waiting for mobile access status…");
        }
        b = b
            .child(
                column()
                    .id(panel_state_key(self.phone.form.as_ref()))
                    .overflow_y_scroll()
                    .bg(rgb(0x09111d))
                    .child(list.flex_shrink_0().p_4()),
            )
            .when_some(footer, |b, f| {
                b.child(
                    f.flex_shrink_0()
                        .px_4()
                        .py_3()
                        .border_t_1()
                        .border_color(rgb(LINE)),
                )
            });
        div()
            .absolute()
            .inset_0()
            .occlude()
            .bg(rgba(0x020714bb))
            .flex()
            .items_center()
            .justify_center()
            .child(b)
    }
}
