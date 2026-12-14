use crate::{
    Deck,
    chrome::{ink as rgb, *},
    search::Search,
};
use deck_service::gateway::protocol::PairingState;
use desktop::phone::{self, Action, Form};
use gpui::{prelude::*, *};
#[derive(Default)]
pub(super) struct Phone {
    pub open: bool,
    form: Option<Form>,
    value: Option<Entity<Search>>,
    secret: Option<Entity<Search>>,
    focus: Option<FocusHandle>,
}
fn action(name: &'static str, action: Action, cx: &Context<Deck>) -> Stateful<Div> {
    button(name)
        .child(name)
        .on_click(cx.listener(move |d, _, _, cx| {
            d.desktop.mobile_action(action.clone());
            cx.notify();
        }))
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
            .max_h(relative(0.9))
            .w(px(704.))
            .max_w(relative(0.94))
            .gap_3()
            .p_4()
            .child(
                row()
                    .flex_shrink_0()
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
                            .child("Close")
                            .on_click(cx.listener(|d, _, _, cx| d.phone_reply(None, cx))),
                    ),
            );
        let mut list = column().id("phone-body").overflow_y_scroll().gap_3();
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
                    list = list.child(input.clone());
                    if p.form == Form::Relay {
                        list=list.child(label("Relay URL · use wss:// unless the relay is on this computer")).child(self.phone.secret.get_or_insert_with(||cx.new(Search::masked)).clone()).child(label("Room key · stored on this computer only. Trust the relay host before using its web app."));
                    }
                }
                Form::Revoke(_) | Form::Clear => {
                    yes = if p.form == Form::Clear {
                        "Clear"
                    } else {
                        "Revoke"
                    };
                    list = list.child(p.value.to_owned());
                }
                Form::Permissions(_) => list = list.child(p.value.to_owned()),
                Form::Pair(pair) => {
                    list = list.child(
                        label(format!(
                            "Expires in {}",
                            phone::countdown(pair.expires_unix_ms, now)
                        ))
                        .text_color(rgb(GOLD)),
                    );
                    match &pair.state {
                        PairingState::Approval {
                            name,
                            platform,
                            fingerprint,
                        } => {
                            yes = "Approve";
                            no = "Deny";
                            list=list.child(heading(format!("{name} · {platform}"))).child(heading(fingerprint.clone()).text_color(rgb(TEAL))).child(label("Approve only if the fingerprint on your phone matches exactly.").text_color(rgb(GOLD)));
                        }
                        PairingState::Waiting => {
                            yes = "Copy pairing link";
                            no = "Cancel pairing";
                            list = list
                                .child("Scan with the phone, then compare fingerprints.")
                                .child(p.value.to_owned());
                            if let Some(grid) = p.grid {
                                let total = grid.total();
                                let weak = cx.weak_entity();
                                let id = pair.pairing.clone();
                                let scale = w.scale_factor();
                                let module = (342. * scale / total as f32).floor().max(1.) / scale;
                                list = list.child(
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
                        }
                    }
                }
            }
            if let Some(perms) = p.permissions {
                list = list.child(label(phone::EXPLANATIONS[0]));
                for (i, name, on) in [(1, "Control", perms.control), (2, "Manage", perms.manage)] {
                    let expected = p.form.clone();
                    list = list.child(
                        row()
                            .child(
                                button(name)
                                    .child(format!("{name} · {}", if on { "On" } else { "Off" }))
                                    .when(on, |b| b.bg(rgb(SELECT)))
                                    .on_click(cx.listener(move |d, _, _, cx| {
                                        d.desktop.mobile_toggle(&expected, i == 2);
                                        cx.notify();
                                    })),
                            )
                            .child(label(phone::EXPLANATIONS[i]).flex_1()),
                    );
                }
            }
            if let Some(err) = p.error {
                list = list.child(label(err.to_owned()).text_color(rgb(GOLD)));
            }
            if !p.busy {
                list =
                    list.child(
                        row()
                            .justify_end()
                            .child(button("phone-no").child(no).on_click(
                                cx.listener(|d, _, _, cx| d.phone_reply(Some(false), cx)),
                            ))
                            .when(yes != "Copy pairing link" || p.value.is_empty(), |r| {
                                r.child(button("phone-yes").child(yes).bg(rgb(SELECT)).on_click(
                                    cx.listener(|d, _, _, cx| d.phone_reply(Some(true), cx)),
                                ))
                            }),
                    );
            } else {
                list = list.child("Waiting for gateway…");
            }
        } else if let Some(v) = view.as_deref() {
            let link = phone::link_label(&v.link, off);
            list = list
                .child(heading(link.text))
                .when_some(link.detail, |l, t| l.child(label(t)))
                .child(label(v.fingerprint.clone()));
            if let Some(r) = &v.relay {
                list = list.child(r.url.clone()).child(label(r.room_id.clone()));
            }
            list =
                list.child(
                    row()
                        .flex_wrap()
                        .child(action("Set relay…", Action::EditRelay, cx))
                        .when(v.relay.is_some(), |r| {
                            r.child(action("Clear relay…", Action::ClearRelay, cx))
                        })
                        .when(phone::can_reconnect(Some(v), off) && up, |r| {
                            r.child(action("Reconnect", Action::Reconnect, cx))
                        })
                        .when(phone::pair_block(Some(v), off, up).is_none(), |r| {
                            r.child(action("Pair device", Action::Pair, cx))
                        })
                        .when(v.pairing.is_some(), |r| {
                            r.child(button("restore-pair").child("Show pairing").on_click(
                                cx.listener(|d, _, _, cx| {
                                    d.desktop.mobile_restore();
                                    cx.notify();
                                }),
                            ))
                        }),
                );
            for device in &v.devices {
                let id = &device.id;
                list = list.child(
                    column()
                        .id(id.clone())
                        .gap_1()
                        .border_t_1()
                        .border_color(rgb(LINE))
                        .py_2()
                        .child(heading(format!("{} · {}", device.name, device.platform)))
                        .child(label(device.fingerprint.clone()))
                        .child(
                            row()
                                .flex_wrap()
                                .child(if device.online {
                                    "Connected"
                                } else {
                                    "Offline"
                                })
                                .child(action("Rename…", Action::Rename(id.clone()), cx))
                                .child(action("Permissions…", Action::Permissions(id.clone()), cx))
                                .child(action("Revoke…", Action::Revoke(id.clone()), cx)),
                        ),
                );
            }
        } else {
            list = list.child("Waiting for mobile access status…");
        }
        b = b.child(list);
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
