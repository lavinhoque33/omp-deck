use crate::{
    Deck,
    chrome::{ink as rgb, *},
    inventory::tip,
};
use desktop::usage::{self, Load, Page, UsageAction as A};
use gpui::{prelude::*, *};
use std::collections::{HashMap, HashSet};

mod accounts;
mod calendar;
mod login;
mod reports;

#[derive(Default)]
pub(super) struct UsageUi {
    focus: Option<FocusHandle>,
    accounts: accounts::AccountCenter,
    login: login::Wizard,
    collapsed: HashSet<(PageKey, SharedString)>,
    quota_accounts: HashMap<String, String>,
    calendar: calendar::CalendarUi,
}

/// Whether a limit lasts until its reset, under its reset time.
pub(crate) fn forecast(line: &usage::ForecastLine) -> Div {
    label(line.text.clone())
        .min_w_0()
        .whitespace_normal()
        .text_color(rgb(match line.tone {
            usage::ForecastTone::Quiet => MUTED,
            usage::ForecastTone::Fine => TEAL,
            usage::ForecastTone::Short => GOLD,
        }))
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum PageKey {
    Quota,
    Detail,
    Models,
    Activity,
    Account,
    Resets,
}

fn button(id: impl Into<ElementId>) -> Stateful<Div> {
    crate::chrome::raised_button(id)
        .tab_index(0)
        .focus_visible(|s| s.border_color(rgb(BLUE)))
}

fn close_button(id: &'static str) -> Stateful<Div> {
    crate::chrome::danger_button(id)
        .tab_index(0)
        .focus_visible(|s| s.border_color(rgb(INK)))
        .child("Close")
        .tooltip(tip("Close (Esc)"))
}

fn disabled(id: impl Into<ElementId>, name: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .rounded_lg()
        .border_1()
        .border_color(rgb(LINE))
        .px_2()
        .py_1()
        .text_color(rgb(MUTED))
        .child(name)
}

fn action(name: &'static str, a: A, cx: &Context<Deck>) -> Stateful<Div> {
    button(name)
        .child(name)
        .on_click(cx.listener(move |d, _, _, cx| {
            d.desktop.usage_action(a.clone());
            cx.notify();
        }))
}

fn page_link(name: &'static str, page: Page, cx: &Context<Deck>) -> Stateful<Div> {
    page_target(button(name).child(name), page, cx)
}

fn page_target(control: Stateful<Div>, page: Page, cx: &Context<Deck>) -> Stateful<Div> {
    control.on_click(cx.listener(move |d, _, w, cx| {
        d.desktop.usage_page(page);
        if let Some(focus) = &d.usage.focus {
            focus.focus(w, cx);
        }
        cx.notify();
    }))
}

fn group() -> Div {
    column()
        .p_3()
        .rounded_xl()
        .bg(rgb(PANEL))
        .border_1()
        .border_color(rgb(LINE))
        .gap_2()
        .flex_shrink_0()
}

fn overlay(scrim: &'static str, card: Stateful<Div>) -> Div {
    div()
        .absolute()
        .inset_0()
        .occlude()
        .flex()
        .items_center()
        .justify_center()
        .child(div().id(scrim).absolute().inset_0().bg(rgba(0x020710ba)))
        .child(card)
}

fn cycle_tab(key: &Keystroke, w: &mut Window, cx: &mut App) -> bool {
    if key.key != "tab" || key.modifiers.control || key.modifiers.alt || key.modifiers.platform {
        return false;
    }
    if key.modifiers.shift {
        w.focus_prev(cx);
    } else {
        w.focus_next(cx);
    }
    true
}

impl Deck {
    pub(super) fn close_usage(&mut self, cx: &mut Context<Self>) {
        self.desktop.close_usage();
        self.usage = Default::default();
        self.request_focus = true;
        cx.notify();
    }

    pub(super) fn usage_panel(&mut self, w: &mut Window, cx: &mut Context<Self>) -> Div {
        self.desktop.update_usage();
        let focus = self
            .usage
            .focus
            .get_or_insert_with(|| {
                let f = cx.focus_handle();
                if !self.desktop.login_open() {
                    f.focus(w, cx);
                }
                f
            })
            .clone();
        let width = (w.viewport_size().width * 0.94).min(px(960.));
        let padding = if width >= px(540.) { px(16.) } else { px(10.) };
        let content_width = width - padding * 2. - px(2.);
        let page = self.desktop.usage_ui().page;
        let u = self.desktop.usage();
        let refreshing = if page == Page::Resets {
            self.desktop.usage_ui().resets.loading
        } else {
            u.fetching()
        };
        let refresh = if page == Page::Resets {
            A::LoadResets
        } else {
            A::Refresh
        };
        let mut card = panel()
            .id("usage-dialog")
            .w(width)
            .h(relative(0.90))
            .shadow_lg()
            .gap_3()
            .p(padding)
            .occlude()
            .track_focus(&focus)
            .tab_group()
            .tab_stop(false)
            .on_key_down(cx.listener(move |d, e: &KeyDownEvent, w, cx| {
                if cycle_tab(&e.keystroke, w, cx) {
                    cx.stop_propagation();
                } else if !refreshing
                    && e.keystroke.key == "r"
                    && e.keystroke.modifiers == Modifiers::none()
                    && !d.usage.accounts.search_focused(w, cx)
                {
                    d.desktop.usage_action(refresh.clone());
                    cx.notify();
                    cx.stop_propagation();
                }
            }));
        let top = row()
            .flex_wrap()
            .justify_between()
            .child(
                column()
                    .gap_1()
                    .child(
                        heading(if page == Page::Accounts {
                            "Account Center"
                        } else {
                            "Usage"
                        })
                        .text_size(rems(1.28)),
                    )
                    .child(label(reports::refresh_status(u, page, refreshing))),
            )
            .child(
                row()
                    .flex_wrap()
                    .child(if refreshing {
                        reports::badge("Refreshing…", BLUE).into_any_element()
                    } else {
                        action(
                            "Refresh",
                            if page == Page::Resets {
                                A::LoadResets
                            } else {
                                A::Refresh
                            },
                            cx,
                        )
                        .tooltip(tip("Refresh (R)"))
                        .into_any_element()
                    })
                    .child(
                        close_button("dismiss-usage")
                            .on_click(cx.listener(|d, _, _, cx| d.close_usage(cx))),
                    ),
            );
        card = card.child(
            column()
                .flex_shrink_0()
                .gap_2()
                .border_b_1()
                .border_color(rgb(LINE))
                .child(top)
                .child(
                    row()
                        .id("usage-tabs")
                        .role(Role::TabList)
                        .flex_wrap()
                        .gap_1()
                        .children(
                            [
                                ("Overview", Page::Overview),
                                ("Details", Page::Details),
                                ("Accounts", Page::Accounts),
                                ("Saved resets", Page::Resets),
                            ]
                            .into_iter()
                            .map(|(name, tab)| {
                                page_target(
                                    page_tab(("usage-tab", tab as usize), tab == page, name),
                                    tab,
                                    cx,
                                )
                            }),
                        ),
                ),
        );
        let session = self.desktop.account();
        if page == Page::Accounts {
            let view = self.desktop.account_view();
            return overlay(
                "usage-scrim",
                card.child(accounts::render(
                    &mut self.usage,
                    &self.desktop,
                    view.as_deref(),
                    session.as_ref(),
                    content_width,
                    cx,
                )),
            );
        }
        let body = column()
            .id(("usage-page", page as usize))
            .map(crate::scrollbar::vertical)
            .flex_1()
            .gap_3();
        let body = match page {
            Page::Overview => body.child(reports::overview(
                u,
                &mut self.usage,
                session.as_ref(),
                content_width,
                cx,
            )),
            Page::Details => body.child(reports::details(u, &self.usage, content_width, cx)),
            Page::Resets => self.saved_resets(body, session.as_ref(), cx),
            Page::Accounts => unreachable!("Accounts uses its own split scroll views"),
        };
        overlay("usage-scrim", card.child(body))
    }

    fn saved_resets(
        &self,
        mut body: crate::scrollbar::Area,
        session: Option<&deck_core::ctl::LiveAccount>,
        cx: &Context<Self>,
    ) -> crate::scrollbar::Area {
        if self.desktop.usage().load() == Load::OmpMissing {
            return body.child(action("Install omp", A::InstallOmp, cx));
        }
        let st = &self.desktop.usage_ui().resets;
        body = body.child(label(
            "Spending a saved reset clears its covered limit immediately. It cannot be undone.",
        ));
        if st.loading && st.accounts.is_none() {
            body = body.child(label("Reading saved resets…"));
        }
        if let Some(error) = &st.error {
            body = body.child(label(error.clone()).text_color(rgb(GOLD)));
        }
        if let Some(list) = &st.accounts {
            if let Some(msg) = usage::empty_message(list) {
                body = body.child(label(msg));
            }
            for r in usage::rows(list, session) {
                let id: SharedString = format!("{}:{}", r.provider, r.credential).into();
                let (header, folded) = reports::disclosure(
                    &self.usage,
                    PageKey::Resets,
                    id.clone(),
                    format!("{} · {}", r.provider_label, r.label),
                    reports::badge(
                        format!("{} banked", r.available),
                        if r.available > 0 { TEAL } else { MUTED },
                    ),
                    cx,
                );
                let mut tile = group().id(id).child(header);
                if !folded {
                    tile = tile.child(
                        row()
                            .flex_wrap()
                            .child(label(format!("{} redeemable now", r.redeemable)))
                            .when(r.in_use, |r| {
                                r.child(reports::badge("In use · this tab", BLUE))
                            }),
                    );
                    if let Some(date) = &r.soonest {
                        tile = tile.child(label(format!("Next expiry · {date}")));
                    }
                    if let Some(reason) = &r.reason {
                        tile = tile.child(label(reason.clone()).text_color(rgb(GOLD)));
                    }
                    if let Some(error) = &r.error {
                        tile = tile.child(label(error.clone()).text_color(rgb(GOLD)));
                    }
                    if st.is_spending(&r.provider, &r.credential) {
                        tile = tile.child(reports::badge("Spending…", BLUE));
                    } else if r.spendable && st.spending.is_none() {
                        tile = tile.child(row().child(action(
                            "Spend reset…",
                            A::SpendReset {
                                question: r.spend_question(),
                                provider: r.provider,
                                credential: r.credential,
                            },
                            cx,
                        )));
                    }
                }
                body = body.child(tile);
            }
        }
        body
    }
}
