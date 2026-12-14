use crate::{
    Deck,
    chrome::{ink as rgb, *},
    search::{Changed, Search},
};
use deck_service::gateway::protocol::{LoginOutcome, OmpAccountsView, SecretText};
use desktop::usage::{self, Load, LoginAction as L, Page, Step, UsageAction as A};
use gpui::{prelude::*, *};
use std::collections::{HashMap, HashSet};

mod calendar;
mod reports;

#[derive(Default)]
pub(super) struct UsageUi {
    focus: Option<FocusHandle>,
    providers: Option<Entity<Search>>,
    answer: Option<(u64, u64, Entity<Search>)>,
    sent: Option<(u64, u64, std::time::Instant)>,
    collapsed: HashSet<(PageKey, SharedString)>,
    quota_accounts: HashMap<String, String>,
    calendar: calendar::CalendarUi,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum PageKey {
    Quota,
    Detail,
    Models,
    Activity,
}

fn button(id: impl Into<ElementId>) -> Stateful<Div> {
    crate::chrome::button(id)
        .tab_index(0)
        .focus_visible(|s| s.border_color(rgb(BLUE)))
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
    button(name)
        .child(name)
        .on_click(cx.listener(move |d, _, w, cx| {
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
        .bg(rgb(0x0b1523))
        .border_1()
        .border_color(rgb(LINE))
        .gap_2()
        .flex_shrink_0()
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
                f.focus(w, cx);
                f
            })
            .clone();
        let width = (w.viewport_size().width * 0.94).min(px(932.));
        let padding = if width >= px(540.) { px(16.) } else { px(10.) };
        let content_width = width - padding * 2. - px(2.);
        let view = self.desktop.account_view();
        let login = self.desktop.login_step(view.as_deref());
        let wizard = login.is_some();
        let page = self.desktop.usage_ui().page;
        let u = self.desktop.usage();
        let refreshing = if page == Page::Resets {
            self.desktop.usage_ui().resets.loading
        } else {
            u.fetching()
        };
        let mut card = panel()
            .id("usage-dialog")
            .w(width)
            .h(relative(0.88))
            .shadow_lg()
            .gap_3()
            .p(padding)
            .occlude()
            .track_focus(&focus)
            .tab_group()
            .tab_stop(false)
            .on_key_down(cx.listener(move |d, e: &KeyDownEvent, w, cx| {
                let key = &e.keystroke;
                match key.key.as_str() {
                    "tab"
                        if !key.modifiers.control
                            && !key.modifiers.alt
                            && !key.modifiers.platform =>
                    {
                        if key.modifiers.shift {
                            w.focus_prev(cx);
                        } else {
                            w.focus_next(cx);
                        }
                    }
                    "r" if !wizard && !refreshing && key.modifiers == Modifiers::none() => {
                        d.desktop.usage_action(if page == Page::Resets {
                            A::LoadResets
                        } else {
                            A::Refresh
                        });
                        cx.notify();
                    }
                    _ => return,
                }
                cx.stop_propagation();
            }));
        let top = row()
            .flex_wrap()
            .justify_between()
            .child(
                column()
                    .gap_1()
                    .child(
                        heading(if wizard { "Provider login" } else { "Usage" })
                            .text_size(rems(1.28)),
                    )
                    .when(!wizard, |header| {
                        header.child(label(reports::refresh_status(u, page, refreshing)))
                    }),
            )
            .child(
                row()
                    .when(!wizard, |controls| {
                        if refreshing {
                            controls.child(reports::badge("Refreshing…", BLUE))
                        } else {
                            controls.child(
                                action(
                                    "Refresh",
                                    if page == Page::Resets {
                                        A::LoadResets
                                    } else {
                                        A::Refresh
                                    },
                                    cx,
                                )
                                .tooltip(crate::inventory::tip("Refresh (R)")),
                            )
                        }
                    })
                    .child(
                        button("dismiss-usage")
                            .child("Close")
                            .tooltip(crate::inventory::tip("Close (Esc)"))
                            .on_click(cx.listener(|d, _, _, cx| d.close_usage(cx))),
                    ),
            );
        card = card.child(
            column()
                .flex_shrink_0()
                .gap_3()
                .pb_2()
                .border_b_1()
                .border_color(rgb(LINE))
                .child(top)
                .when(!wizard, |header| {
                    header.child(
                        row().flex_wrap().gap_1().children(
                            [
                                ("Overview", Page::Overview),
                                ("Details", Page::Details),
                                ("Accounts", Page::Accounts),
                                ("Saved resets", Page::Resets),
                            ]
                            .into_iter()
                            .map(|(name, tab)| {
                                button(name)
                                    .child(name)
                                    .on_click(cx.listener(move |d, _, _, cx| {
                                        d.desktop.usage_page(tab);
                                        d.usage.calendar.clear_hover();
                                        cx.notify();
                                    }))
                                    .px_3()
                                    .when(tab == page, |b| {
                                        b.bg(rgb(SELECT))
                                            .border_color(rgb(LINE))
                                            .text_color(rgb(INK))
                                    })
                            }),
                        ),
                    )
                }),
        );
        if let Some(step) = login {
            card = card.child(self.usage.login(
                step,
                view.as_deref(),
                self.desktop.login_error(),
                w,
                cx,
            ));
        } else {
            self.usage.answer = None;
            self.usage.providers = None;
            let u = self.desktop.usage();
            let mut body = column()
                .id(("usage-page", page as usize))
                .overflow_y_scroll()
                .flex_1()
                .gap_3();
            let session = self.desktop.account();
            match page {
                Page::Overview => {
                    body = body.child(reports::overview(
                        u,
                        &mut self.usage,
                        session.as_ref(),
                        content_width,
                        cx,
                    ));
                }
                Page::Details => {
                    body = body.child(reports::details(u, &self.usage, content_width, cx));
                }
                Page::Accounts => {
                    if u.load() == Load::OmpMissing {
                        body = body.child(action("Install omp", A::InstallOmp, cx));
                    }
                    if let Some(error) = u.error() {
                        body = body.child(label(error.to_owned()).text_color(rgb(GOLD)));
                    }
                    if let Some(summary) = u.summary() {
                        for g in &summary.accounts {
                            let state = self.desktop.usage_ui();
                            let draft = state.drafts.get(&g.provider);
                            let order =
                                std::rc::Rc::new(usage::merged_draft(g, draft.map(Vec::as_slice)));
                            let mut rules = group()
                                .id(format!("policy-{}", g.provider))
                                .child(heading(format!("{} · routing order", g.name)));
                            for (i, d) in order.iter().enumerate() {
                                let Some(a) = g.rows.iter().find(|r| r.identity == d.identity)
                                else {
                                    continue;
                                };
                                let mut r = row()
                                    .id(("routing", i))
                                    .flex_wrap()
                                    .child(heading(format!("{}. {}", i + 1, a.label)));
                                if let Some(key) = &a.key {
                                    for (name, project) in [
                                        ("Prefer globally", None),
                                        (
                                            "Prefer here",
                                            self.active.map(|i| self.tabs[i].cwd.clone()),
                                        ),
                                    ] {
                                        if name == "Prefer here" && project.is_none() {
                                            continue;
                                        }
                                        r = r.child(action(
                                            name,
                                            A::Prefer {
                                                provider: g.provider.clone(),
                                                name: g.name.clone(),
                                                account: key.clone(),
                                                label: a.label.clone(),
                                                project,
                                            },
                                            cx,
                                        ));
                                    }
                                    if let Some(live) = session
                                        .as_ref()
                                        .filter(|l| l.provider == g.provider && !state.pinning)
                                        && let Some(credential) = live
                                            .credentials
                                            .iter()
                                            .find(|c| c.identity.same_account(&a.identity))
                                    {
                                        let pinned = live.pinned
                                            && live
                                                .identity
                                                .as_ref()
                                                .is_some_and(|v| v.same_account(&a.identity));
                                        r = r.child(action(
                                            if pinned { "Unpin" } else { "Pin" },
                                            A::Pin {
                                                provider: g.provider.clone(),
                                                credential: (!pinned)
                                                    .then(|| credential.id.clone()),
                                                label: (!pinned).then(|| a.label.clone()),
                                            },
                                            cx,
                                        ));
                                    }
                                    for (name, delta) in [("↑", -1), ("↓", 1)] {
                                        if let Some(j) =
                                            i.checked_add_signed(delta).filter(|j| *j < order.len())
                                        {
                                            let provider = g.provider.clone();
                                            let order = order.clone();
                                            r = r.child(button(name).child(name).on_click(
                                                cx.listener(move |d, _, _, cx| {
                                                    let mut rows = (*order).clone();
                                                    rows.swap(i, j);
                                                    d.desktop.usage_draft(provider.clone(), rows);
                                                    cx.notify();
                                                }),
                                            ));
                                        }
                                    }
                                    if g.usage_capable {
                                        for (key, v) in
                                            [("Reserve", d.reserve), ("Reclaim", d.reclaim)]
                                        {
                                            r = r.child(label(format!(
                                                "{key} {}",
                                                v.map_or_else(
                                                    || "auto".into(),
                                                    |n| format!("{n}%")
                                                )
                                            )));
                                            for (name, delta) in [("−", -1), ("+", 1), ("Auto", 0)]
                                            {
                                                let order = order.clone();
                                                let provider = g.provider.clone();
                                                let new = (delta != 0).then(|| {
                                                    v.unwrap_or(self.desktop.usage_reserve())
                                                        .saturating_add_signed(delta)
                                                        .min(100)
                                                });
                                                r = r.child(
                                                    button(format!("{key}-{name}"))
                                                        .child(name)
                                                        .on_click(cx.listener(
                                                            move |d, _, _, cx| {
                                                                let mut rows = (*order).clone();
                                                                if key == "Reserve" {
                                                                    rows[i].reserve = new;
                                                                } else {
                                                                    rows[i].reclaim = new;
                                                                }
                                                                d.desktop.usage_draft(
                                                                    provider.clone(),
                                                                    rows,
                                                                );
                                                                cx.notify();
                                                            },
                                                        )),
                                                );
                                            }
                                        }
                                    }
                                }
                                rules = rules.child(r);
                            }
                            if state.saving.is_none() {
                                if draft.is_some() {
                                    rules = rules.child(action(
                                        "Save order",
                                        A::SaveAccounts {
                                            provider: g.provider.clone(),
                                            name: g.name.clone(),
                                            policies: usage::account_policies(
                                                g,
                                                &order,
                                                self.desktop.usage_reserve(),
                                            ),
                                        },
                                        cx,
                                    ));
                                }
                                if g.has_policies {
                                    rules = rules.child(action(
                                        "Use automatic order",
                                        A::SaveAccounts {
                                            provider: g.provider.clone(),
                                            name: g.name.clone(),
                                            policies: vec![],
                                        },
                                        cx,
                                    ));
                                }
                            }
                            body = body.child(rules);
                        }
                        for issue in &summary.issues {
                            body = body.child(
                                label(format!("{} · {} · {}", issue.name, issue.who, issue.reason))
                                    .text_color(rgb(GOLD)),
                            );
                        }
                    }
                }
                Page::Resets => {
                    if u.load() == Load::OmpMissing {
                        body = body.child(action("Install omp", A::InstallOmp, cx));
                    }
                }
            }
            if page == Page::Accounts {
                body = body.child(action("Add account", A::Login(None), cx));
                if let Some(accounts) = &view {
                    if let Some(err) = &accounts.error {
                        body = body.child(err.clone());
                    }
                    for provider in accounts.providers.iter().filter(|p| !p.accounts.is_empty()) {
                        let mut box_ = group().id(format!("login-{}", provider.id)).child(
                            row()
                                .child(heading(provider.name.clone()).flex_1())
                                .child(action(
                                    "Log in again",
                                    A::Login(Some(provider.id.clone())),
                                    cx,
                                )),
                        );
                        for (i, a) in provider.accounts.iter().enumerate() {
                            box_ = box_.child(
                                row()
                                    .id(("stored", i))
                                    .flex_wrap()
                                    .child(a.label.clone())
                                    .child(label(a.detail.clone()).flex_1())
                                    .child(label(a.kind.clone()))
                                    .child(action(
                                        "Log out",
                                        A::Logout {
                                            provider: provider.id.clone(),
                                            credential_id: a.credential_id,
                                            label: a.label.clone(),
                                            name: provider.name.clone(),
                                        },
                                        cx,
                                    )),
                            );
                        }
                        body = body.child(box_);
                    }
                } else {
                    body = body.child("Loading login providers…");
                }
            }
            if page == Page::Resets {
                let st = &self.desktop.usage_ui().resets;
                if st.loading {
                    body = body.child("Reading saved resets…");
                }
                if let Some(error) = &st.error {
                    body = body.child(error.clone());
                }
                if let Some(list) = &st.accounts {
                    if let Some(msg) = usage::empty_message(list) {
                        body = body.child(msg);
                    }
                    for (i, r) in usage::rows(list, session.as_ref()).into_iter().enumerate() {
                        let mut tile = group().id(("reset", i)).child(heading(format!(
                            "{} · {} · {} available",
                            r.provider_label, r.label, r.available
                        )));
                        for t in r.error.iter().chain(&r.reason).chain(&r.soonest) {
                            tile = tile.child(label(t.clone()));
                        }
                        if r.spendable && st.spending.is_none() {
                            tile = tile.child(action(
                                "Spend reset…",
                                A::SpendReset {
                                    question: r.spend_question(),
                                    provider: r.provider,
                                    credential: r.credential,
                                },
                                cx,
                            ));
                        }
                        body = body.child(tile);
                    }
                }
            }
            card = card.child(body);
        }
        div()
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .id("usage-scrim")
                    .absolute()
                    .inset_0()
                    .bg(rgba(0x020710ba))
                    .on_click(cx.listener(|d, _, _, cx| d.close_usage(cx))),
            )
            .child(card)
    }
}
impl UsageUi {
    fn login(
        &mut self,
        step: Step<'_>,
        view: Option<&OmpAccountsView>,
        error: Option<&str>,
        w: &mut Window,
        cx: &mut Context<Deck>,
    ) -> Stateful<Div> {
        let mut body = column()
            .id("login-steps")
            .overflow_y_scroll()
            .gap_3()
            .flex_1();
        if !matches!(step, Step::Flow(_)) {
            self.answer = None;
        }
        match step {
            Step::Pick => {
                let search = self.providers.get_or_insert_with(|| {
                    let field = cx.new(|cx| Search::new("Find a provider", cx));
                    cx.subscribe(&field, |_, _, _: &Changed, cx| cx.notify())
                        .detach();
                    field.update(cx, |f, cx| f.focus(w, cx));
                    field
                });
                let query = search.read(cx).value().to_lowercase();
                body = body.child(search.clone());
                if let Some(view) = view {
                    if let Some(error) = &view.error {
                        body = body.child(error.clone());
                    }
                    if view.loading {
                        body = body.child("Loading…");
                    }
                    for p in view.providers.iter().filter(|p| {
                        p.name.to_lowercase().contains(&query)
                            || p.id.to_lowercase().contains(&query)
                    }) {
                        let id = p.id.clone();
                        body = body.child(
                            button(format!("provider-{id}"))
                                .flex_shrink_0()
                                .child(p.name.clone())
                                .child(label(id.clone()))
                                .when_some(usage::origin_badge(p), |b, t| b.child(label(t)))
                                .when(p.available && !p.disabled, |b| {
                                    b.on_click(cx.listener(move |d, _, _, cx| {
                                        d.desktop.login_action(L::Start(id.clone()));
                                        cx.notify();
                                    }))
                                })
                                .when(!p.available || p.disabled, |b| {
                                    b.opacity(0.5).child("Unavailable")
                                }),
                        );
                    }
                }
                body = body.child(button("refresh-login").child("Reload providers").on_click(
                    cx.listener(|d, _, _, cx| {
                        d.desktop.login_action(L::Reload);
                        cx.notify();
                    }),
                ));
            }
            Step::Starting => body = body.child("Starting login…"),
            Step::Refused => body = body.child(error.unwrap_or("Login refused").to_owned()),
            Step::Gone => body = body.child("This login is no longer active."),
            Step::Result(l, outcome) => {
                body = body.child(heading(l.name.clone())).child(match outcome {
                    LoginOutcome::Done { label } => {
                        format!("Signed in · {}", label.as_deref().unwrap_or(&l.name))
                    }
                    LoginOutcome::Failed(e) => e.clone(),
                    LoginOutcome::Cancelled => "Cancelled".into(),
                })
            }
            Step::Flow(l) => {
                body = body.child(heading(l.name.clone()));
                if let Some(auth) = &l.auth {
                    let url = usage::browser_url(auth).to_owned();
                    let copy = auth.url.clone();
                    body = body
                        .when_some(auth.instructions.clone(), |b, t| b.child(t))
                        .child(
                            row()
                                .child(button("oauth").child("Open browser").on_click(cx.listener(
                                    move |d, _, _, _| {
                                        d.desktop.login_action(L::OpenUrl(url.clone()))
                                    },
                                )))
                                .child(button("copy-login").child("Copy login URL").on_click(
                                    cx.listener(move |d, _, _, _| {
                                        d.desktop.login_action(L::Copy(copy.clone(), "login URL"))
                                    }),
                                )),
                        );
                }
                for line in &l.progress {
                    body = body.child(line.clone());
                }
                let last = self
                    .sent
                    .filter(|(job, _, _)| *job == l.job)
                    .map(|(_, seq, when)| (seq, when));
                if let Some(seq) =
                    l.prompt.as_ref().map(|p| p.seq).or(l.manual).filter(|seq| {
                        !usage::LoginUi::waiting(last, *seq, std::time::Instant::now())
                    })
                {
                    let job = l.job;
                    if self
                        .answer
                        .as_ref()
                        .is_none_or(|(j, s, _)| (*j, *s) != (job, seq))
                    {
                        let field = cx.new(|cx| {
                            if l.prompt.as_ref().is_none_or(|p| p.masked) {
                                Search::masked(cx)
                            } else {
                                Search::new("Your answer", cx)
                            }
                        });
                        field.update(cx, |e, cx| e.focus(w, cx));
                        self.answer = Some((job, seq, field));
                    }
                    if let Some((_, _, e)) = &self.answer {
                        let allow_empty = l.prompt.as_ref().is_some_and(|p| p.allow_empty);
                        body = body
                            .child(
                                l.prompt
                                    .as_ref()
                                    .map_or("Paste the authorization code or URL", |p| {
                                        p.message.as_str()
                                    })
                                    .to_owned(),
                            )
                            .child(e.clone())
                            .child(
                                button("login-answer")
                                    .child("Continue")
                                    .on_click(cx.listener(move |d, _, _, cx| {
                                        if let Some((j, s, e)) = &d.usage.answer
                                            && (*j, *s) == (job, seq)
                                        {
                                            let value = e.read(cx).value();
                                            if !allow_empty && value.trim().is_empty() {
                                                return;
                                            }
                                            d.desktop.login_action(L::Answer {
                                                job,
                                                seq,
                                                value: SecretText::new(value),
                                            });
                                            d.usage.answer = None;
                                            d.usage.sent =
                                                Some((job, seq, std::time::Instant::now()));
                                            cx.notify();
                                        }
                                    })),
                            );
                    }
                } else {
                    self.answer = None;
                }
                let job = l.job;
                body = body.child(button("cancel-login").child("Cancel login").on_click(
                    cx.listener(move |d, _, _, cx| {
                        d.desktop.login_action(L::Cancel(job));
                        cx.notify();
                    }),
                ));
            }
        }
        body
    }
}
