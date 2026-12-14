//! Compatibility and health: runtime versions, the session host, live-control drift and the
//! relay/device link, as collapsible cards with a roll-up status each.

use super::focusable;
use crate::{
    Deck,
    chrome::{ink as rgb, *},
    inventory::{DANGER, OK, action_button, pill},
};
use desktop::advanced as model;
use desktop::phone::{self, Action};
use gpui::{prelude::*, *};
use model::Hue;

const CARD: u32 = 0x0b1523;
const HEAD: u32 = 0x1b3049;

fn color(hue: Hue) -> u32 {
    match hue {
        Hue::Rose => DANGER,
        Hue::Green | Hue::Teal => OK,
        Hue::Orange | Hue::Amber => GOLD,
        Hue::Blue | Hue::Violet => BLUE,
    }
}

/// Problems first, then entries worth a look. Unknown or pending is not a clean bill of health.
fn summary(entries: &[model::Diagnostic]) -> (String, u32) {
    let bad = entries.iter().filter(|e| e.hue == Hue::Rose).count();
    if bad > 0 {
        return (
            format!("{bad} issue{}", if bad == 1 { "" } else { "s" }),
            DANGER,
        );
    }
    let warn = entries
        .iter()
        .filter(|e| matches!(e.hue, Hue::Amber | Hue::Orange))
        .count();
    if warn > 0 {
        return (format!("{warn} to review"), GOLD);
    }
    if entries
        .iter()
        .all(|e| matches!(e.hue, Hue::Green | Hue::Teal))
    {
        ("OK".to_owned(), OK)
    } else {
        ("Info".to_owned(), BLUE)
    }
}

impl Deck {
    pub(super) fn health_body(
        &self,
        report: model::Diagnostics,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let mut list = column()
            .id("health")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .gap_3();
        for (i, (title, entries)) in [
            ("Runtime", report.runtime),
            ("Session controls", report.sessions),
            ("Relay and devices", report.mobile),
        ]
        .into_iter()
        .enumerate()
        {
            if entries.is_empty() {
                continue;
            }
            let collapsed = self.advanced.collapsed[i];
            let (roll, roll_color) = summary(&entries);
            let mut section = panel().flex_shrink_0().bg(rgb(CARD)).child(
                focusable(button(("health-section", i)))
                    .w_full()
                    .flex_wrap()
                    .py_2()
                    .px_3()
                    .gap_2()
                    .rounded_none()
                    .bg(rgb(HEAD))
                    .child(icon(if collapsed { "\u{e06f}" } else { "\u{e06d}" }))
                    .child(heading(title).text_color(rgb(INK)))
                    .child(label(entries.len().to_string()))
                    .child(div().flex_1())
                    .child(pill(roll, roll_color))
                    .on_click(cx.listener(move |d, _, _, cx| {
                        d.advanced.collapsed[i] = !collapsed;
                        cx.notify();
                    })),
            );
            if !collapsed {
                for (j, entry) in entries.into_iter().enumerate() {
                    section = section.child(
                        row()
                            .id((title, j))
                            .flex_shrink_0()
                            .flex_wrap()
                            .gap_3()
                            .px_3()
                            .py_2()
                            .border_t_1()
                            .border_color(rgb(LINE))
                            .child(
                                column()
                                    .flex_1()
                                    .min_w(rems(12.))
                                    .max_w_full()
                                    .gap_1()
                                    .child(session_heading(&entry.name).whitespace_normal())
                                    .child(label(entry.detail).whitespace_normal()),
                            )
                            .child(pill(entry.status, color(entry.hue)))
                            .when_some(entry.review, |r, index| {
                                r.child(
                                    focusable(button("review-health"))
                                        .border_color(rgb(LINE))
                                        .child("Restart…")
                                        .text_color(rgb(GOLD))
                                        .on_click(cx.listener(move |d, _, _, cx| {
                                            if d.desktop.health_review(index) {
                                                d.close_preferences(cx);
                                            } else {
                                                cx.notify();
                                            }
                                        })),
                                )
                            }),
                    );
                }
                let mut actions = row().flex_wrap().border_t_1().border_color(rgb(LINE)).p_2();
                if i == 0 {
                    actions = actions.child(
                        focusable(button("health-updates"))
                            .border_color(rgb(LINE))
                            .child("Updates")
                            .text_color(rgb(BLUE))
                            .on_click(cx.listener(|d, _, w, cx| {
                                d.leave_advanced(cx);
                                d.open_updates(w, cx);
                            })),
                    );
                    if self.desktop.needs_install() {
                        actions = actions.child(
                            focusable(button("health-install"))
                                .border_color(rgb(LINE))
                                .child("Install omp")
                                .on_click(cx.listener(|d, _, _, cx| {
                                    d.desktop.install_omp_from_settings();
                                    d.close_preferences(cx);
                                })),
                        );
                    }
                } else if i == 2 {
                    let (view, off, up, _) = self.desktop.mobile_state();
                    let status = self.desktop.preference_status();
                    actions = actions.child(
                        focusable(button("health-mobile"))
                            .border_color(rgb(LINE))
                            .child("Mobile access")
                            .text_color(rgb(BLUE))
                            .on_click(cx.listener(|d, _, _, cx| {
                                d.leave_advanced(cx);
                                d.phone.open = true;
                            })),
                    );
                    if let Some(m) = view.as_deref().filter(|_| up) {
                        let mobile = |name: &'static str, action: Action| {
                            focusable(button(name))
                                .border_color(rgb(LINE))
                                .child(name)
                                .on_click(cx.listener(move |d, _, _, cx| {
                                    d.desktop.mobile_action(action.clone());
                                    cx.notify();
                                }))
                        };
                        actions = actions
                            .child(mobile(
                                if m.relay.is_some() {
                                    "Change relay…"
                                } else {
                                    "Set relay…"
                                },
                                Action::EditRelay,
                            ))
                            .when(phone::can_reconnect(Some(m), off), |r| {
                                r.child(mobile("Reconnect", Action::Reconnect))
                            })
                            .when(phone::pair_block(Some(m), off, up).is_none(), |r| {
                                r.child(mobile("Pair device…", Action::Pair))
                            })
                            .when(m.relay.is_some(), |r| {
                                let check = action_button(
                                    "health-probe",
                                    "\u{e145}",
                                    "Check version",
                                    report.check_relay,
                                    false,
                                );
                                r.child(if report.check_relay {
                                    focusable(check).on_click(cx.listener(|d, _, _, cx| {
                                        d.desktop.refresh_relay();
                                        cx.notify();
                                    }))
                                } else {
                                    check
                                })
                            })
                            .when(off, |r| {
                                let enable = action_button(
                                    "health-enable",
                                    "\u{e088}",
                                    "Enable mobile access",
                                    status.gateway_editable,
                                    false,
                                );
                                r.child(if status.gateway_editable {
                                    focusable(enable).on_click(cx.listener(|d, _, _, cx| {
                                        d.desktop.change_preference(
                                            desktop::PreferenceChange::GatewayMode(
                                                deck_core::config::GatewayMode::Background,
                                            ),
                                        );
                                        cx.notify();
                                    }))
                                } else {
                                    enable
                                })
                            });
                    }
                    if let Some(error) = status.gateway_error {
                        actions = actions.child(label(error.to_owned()).text_color(rgb(GOLD)));
                    }
                }
                if i != 1 {
                    section = section.child(actions);
                }
            }
            list = list.child(section);
        }
        list
    }
}

#[cfg(test)]
mod tests {
    use super::{BLUE, Hue, OK, model, summary};

    #[test]
    fn a_waiting_or_unknown_diagnostic_does_not_claim_the_card_is_healthy() {
        let report = [
            model::Diagnostic {
                name: "Gateway".into(),
                detail: "Installed version matches the desktop".into(),
                status: "Matches".into(),
                hue: Hue::Green,
                review: None,
            },
            model::Diagnostic {
                name: "Relay version".into(),
                detail: "No version reported yet".into(),
                status: "Unknown".into(),
                hue: Hue::Blue,
                review: None,
            },
        ];

        assert_eq!(summary(&report).1, BLUE);
        assert_eq!(summary(&report[..1]).1, OK);
    }
}
