use super::{A, Load, PageKey, UsageUi, action, button, disabled, group, reports};
use crate::{
    Deck,
    chrome::{ink as rgb, *},
    inventory::{DANGER, tip},
    search::{Changed, Search},
};
use deck_core::{
    ctl::LiveAccount,
    omp::auth::LoginProvider,
    sessions::abbreviate_home,
    usage::{LimitStatus, PolicyState},
};
use deck_service::gateway::protocol::OmpAccountsView;
use desktop::{
    Desktop,
    usage::{
        self, AccountGroup, AccountRow, CredentialIssue, DraftRow, KeyGroup, QuotaPill, StoreGroup,
        Summary,
    },
};
use gpui::{prelude::*, *};
use std::{path::Path, rc::Rc};

#[derive(Default)]
pub(super) struct AccountCenter {
    search: Option<Entity<Search>>,
    selected: Option<SharedString>,
}

impl AccountCenter {
    pub(super) fn search_focused(&self, w: &Window, cx: &App) -> bool {
        self.search.as_ref().is_some_and(|s| s.read(cx).focused(w))
    }
}

/// Keep aliases together without conflating their usage reports or duplicating stored credentials.
struct Provider<'a> {
    id: &'a str,
    name: &'a str,
    aliases: Vec<&'a LoginProvider>,
    stored: Option<StoreGroup<'a>>,
    routing: Vec<&'a AccountGroup>,
    keys: Vec<&'a KeyGroup>,
    issues: Vec<&'a CredentialIssue>,
}

impl<'a> Provider<'a> {
    fn get<'p>(providers: &'p mut Vec<Self>, id: &'a str, name: &'a str) -> &'p mut Self {
        let i = providers
            .iter()
            .position(|p| p.id == id)
            .unwrap_or_else(|| {
                providers.push(Self {
                    id,
                    name,
                    aliases: Vec::new(),
                    stored: None,
                    routing: Vec::new(),
                    keys: Vec::new(),
                    issues: Vec::new(),
                });
                providers.len() - 1
            });
        &mut providers[i]
    }

    fn matches_id(&self, id: &str) -> bool {
        self.id == id || self.aliases.iter().any(|p| p.id == id)
    }

    fn reported<'p>(providers: &'p mut Vec<Self>, id: &'a str, name: &'a str) -> &'p mut Self {
        if let Some(i) = providers
            .iter()
            .position(|p| p.id == id)
            .or_else(|| providers.iter().position(|p| p.matches_id(id)))
        {
            &mut providers[i]
        } else {
            Self::get(providers, id, name)
        }
    }

    fn matches_query(&self, query: &str) -> bool {
        query.split_whitespace().all(|word| {
            let matches = |text: &str| text.to_lowercase().contains(word);
            matches(self.name)
                || matches(self.id)
                || self
                    .aliases
                    .iter()
                    .any(|p| matches(&p.name) || matches(&p.id))
                || self.stored.as_ref().is_some_and(|s| {
                    s.accounts.iter().any(|a| matches(&a.label))
                        || s.external.as_deref().is_some_and(matches)
                })
                || self
                    .routing
                    .iter()
                    .any(|g| g.rows.iter().any(|r| matches(&r.label)))
                || self
                    .keys
                    .iter()
                    .any(|g| g.rows.iter().any(|r| matches(&r.label)))
        })
    }

    fn login_id(&self) -> Option<&str> {
        let preferred = self.stored.as_ref().map_or(self.id, |s| s.login_id);
        self.aliases
            .iter()
            .copied()
            .filter(|p| p.available && !p.disabled)
            .min_by_key(|p| p.id != preferred)
            .map(|p| p.id.as_str())
    }

    fn connected(&self) -> bool {
        self.stored.is_some()
            || !self.routing.is_empty()
            || !self.keys.is_empty()
            || !self.issues.is_empty()
    }

    fn contains_draft(&self, st: &usage::ViewState) -> bool {
        self.routing.iter().any(|g| {
            st.drafts.get(&g.provider).is_some_and(|draft| {
                usage::merged_draft(g, Some(draft)) != usage::merged_draft(g, None)
            })
        })
    }
}

fn providers<'a>(
    view: Option<&'a OmpAccountsView>,
    summary: Option<&'a Summary>,
) -> Vec<Provider<'a>> {
    let mut out = Vec::new();
    if let Some(view) = view {
        for p in &view.providers {
            let group = Provider::get(&mut out, &p.store, &p.name);
            if p.id == p.store {
                group.name = &p.name;
            }
            group.aliases.push(p);
        }
        for store in usage::store_groups(&view.providers) {
            let p = Provider::get(&mut out, store.store, store.name);
            p.name = store.name;
            p.stored = Some(store);
        }
    }
    if let Some(summary) = summary {
        for g in &summary.accounts {
            Provider::reported(&mut out, &g.provider, &g.name)
                .routing
                .push(g);
        }
        for g in &summary.keys {
            Provider::reported(&mut out, &g.provider, &g.name)
                .keys
                .push(g);
        }
        for issue in &summary.issues {
            Provider::reported(&mut out, &issue.provider, &issue.name)
                .issues
                .push(issue);
        }
    }
    out.sort_by_key(|p| !p.connected());
    out
}

pub(super) fn render(
    ui: &mut UsageUi,
    desktop: &Desktop,
    view: Option<&OmpAccountsView>,
    session: Option<&LiveAccount>,
    width: Pixels,
    cx: &mut Context<Deck>,
) -> Div {
    let search = ui
        .accounts
        .search
        .get_or_insert_with(|| {
            let search = cx.new(|cx| Search::new("Find a provider or account", cx));
            cx.subscribe(&search, |_, _, _: &Changed, cx| cx.notify())
                .detach();
            search
        })
        .clone();
    let usage = desktop.usage();
    let summary = usage.summary().map(|s| s.as_ref());
    let all = providers(view, summary);
    let query = search.read(cx).value().to_lowercase();
    let visible: Vec<_> = all.iter().filter(|p| p.matches_query(&query)).collect();
    if ui
        .accounts
        .selected
        .as_ref()
        .is_none_or(|id| !all.iter().any(|p| p.id == id.as_ref()))
    {
        ui.accounts.selected = all.first().map(|p| p.id.to_owned().into());
    }
    let selected = visible
        .iter()
        .copied()
        .find(|p| {
            ui.accounts
                .selected
                .as_ref()
                .is_some_and(|id| p.id == id.as_ref())
        })
        .or_else(|| visible.first().copied());
    let narrow = width < px(670.) || desktop.preferences().ui_scale >= 1.35;
    let state = desktop.usage_ui();
    let list = column()
        .id("account-provider-rail")
        .map(crate::scrollbar::vertical)
        .min_h_0()
        .gap_1();
    let list = if narrow {
        list.flex_none().max_h(px(72.)).flex_row().flex_wrap()
    } else {
        list.flex_1()
    };
    let list = list.children(visible.iter().map(|p| {
        let id: SharedString = p.id.to_owned().into();
        let active = selected.is_some_and(|s| s.id == p.id);
        let draft = p.contains_draft(state);
        let status = if draft {
            Some(("Draft", GOLD))
        } else if p.stored.as_ref().is_some_and(|s| !s.accounts.is_empty()) {
            Some(("Stored", TEAL))
        } else if p.stored.as_ref().is_some_and(|s| s.external.is_some()) {
            Some(("External", BLUE))
        } else if p.login_id().is_none() && !p.aliases.is_empty() {
            Some(("Unavailable", GOLD))
        } else {
            None
        };
        button(id.clone())
            .flex_shrink_0()
            .min_w_0()
            .justify_between()
            .when(!narrow, |b| b.w_full())
            .bg(button_face(PANEL))
            .when(active, crate::chrome::chosen_row)
            .border_color(rgb(if active { CHOSEN_LINE } else { CONTROL_LINE }))
            .child(heading(p.name.to_owned()).min_w_0().text_color(rgb(INK)))
            .when_some(status, |b, (text, tone)| {
                b.child(reports::badge(text, tone))
            })
            .on_click(cx.listener(move |d, _, _, cx| {
                d.usage.accounts.selected = Some(id.clone());
                cx.notify();
            }))
    }));
    let rail = group()
        .flex_shrink_0()
        .when(!narrow, |b| b.w(px(216.)).h_full())
        .p_2()
        .child(search)
        .child(list);
    let mut content = column()
        .id(selected.map_or("account-empty".into(), |p| {
            SharedString::from(format!("account-pane-{}", p.id))
        }))
        .map(crate::scrollbar::vertical)
        .flex_1()
        .min_w_0()
        .gap_2();
    if let Some(error) = usage.error() {
        content = content.child(label(error.to_owned()).text_color(rgb(GOLD)));
    }
    if let Some(error) = view.and_then(|v| v.error.as_ref()) {
        content = content.child(
            label(format!("Could not read omp’s credentials: {error}")).text_color(rgb(GOLD)),
        );
    }
    if let Some(p) = selected {
        let mut title = column()
            .flex_shrink_0()
            .gap_1()
            .px_1()
            .pb_2()
            .border_b_1()
            .border_color(rgb(LINE))
            .child(
                row()
                    .flex_wrap()
                    .justify_between()
                    .child(heading(p.name.to_owned()))
                    .when_some(p.login_id(), |r, id| {
                        r.child(action(
                            if p.connected() {
                                "Add account to provider"
                            } else {
                                "Log in"
                            },
                            A::Login(Some(id.to_owned())),
                            cx,
                        ))
                    }),
            )
            .child(label(format!("Credential store · {}", p.id)));
        if p.aliases.iter().any(|a| a.id != p.id) {
            title = title.child(row().flex_wrap().child(label("Aliases")).children(
                p.aliases.iter().filter(|a| a.id != p.id).map(|a| {
                    let unavailable = !a.available || a.disabled;
                    reports::badge(
                        if unavailable {
                            format!("{} · unavailable", a.id)
                        } else {
                            a.id.clone()
                        },
                        if unavailable { GOLD } else { MUTED },
                    )
                }),
            ));
        }
        if p.login_id().is_none() && !p.aliases.is_empty() {
            title = title.child(
                label("Login is unavailable for this provider on this system.")
                    .text_color(rgb(GOLD)),
            );
        }
        content = content.child(title);
        if let Some(inv) = inventory(ui, p, state, session, cx) {
            content = content.child(inv);
        }
        for g in &p.routing {
            content = content.child(routing(ui, desktop, g, session, cx));
        }
        for g in &p.keys {
            content = content.child(api_keys(ui, p, g, summary, cx));
        }
        if p.keys.is_empty()
            && let Some(card) = single_key_quota(ui, p, summary, cx)
        {
            content = content.child(card);
        }
        if let Some(issues) = unmatched_issues(ui, p, cx) {
            content = content.child(issues);
        }
        if !p.connected() {
            content = content.child(label(if view.is_some_and(|v| v.loading) {
                "Reading credentials…"
            } else {
                "No stored or external credentials reported for this provider."
            }));
        }
    } else {
        content = content.child(label(if !query.trim().is_empty() {
            "No provider or account matches your search."
        } else if view.is_none_or(|v| v.loading) {
            "Reading omp’s provider list…"
        } else {
            "No providers are available."
        }));
    }
    if usage.load() == Load::OmpMissing {
        content = content.child(row().child(action("Install omp", A::InstallOmp, cx)));
    }
    column()
        .flex_1()
        .gap_2()
        .child(
            row()
                .flex_shrink_0()
                .child(action("Add account", A::Login(None), cx)),
        )
        .child(
            column()
                .when(!narrow, |b| b.flex_row())
                .gap_2()
                .flex_1()
                .child(rail)
                .child(content),
        )
}

fn card(
    ui: &UsageUi,
    id: String,
    title: impl Into<SharedString>,
    note: impl Into<SharedString>,
    cx: &Context<Deck>,
) -> (Stateful<Div>, bool) {
    let id: SharedString = id.into();
    let (header, folded) = reports::disclosure(
        ui,
        PageKey::Account,
        id.clone(),
        title,
        reports::badge(note, MUTED),
        cx,
    );
    (group().id(id).child(header), folded)
}

fn account_line() -> Div {
    column()
        .gap_1()
        .p_2()
        .min_w_0()
        .rounded_md()
        .border_1()
        .border_color(rgb(LINE))
        .bg(rgb(PANEL))
}

fn live_match(session: Option<&LiveAccount>, p: &Provider<'_>, credential_id: i64) -> Option<bool> {
    let s = session.filter(|s| p.matches_id(&s.provider))?;
    let current = s.identity.as_ref()?;
    let mut matches = s
        .credentials
        .iter()
        .filter(|c| c.identity.same_account(current));
    let match_ = matches.next()?;
    (matches.next().is_none() && match_.id.parse::<i64>().ok() == Some(credential_id))
        .then_some(s.pinned)
}

fn live_badges(mut r: Div, pinned: Option<bool>) -> Div {
    if let Some(pinned) = pinned {
        r = r.child(reports::badge("In use · this tab", BLUE));
        if pinned {
            r = r.child(reports::badge("Pinned · this tab", TEAL));
        }
    }
    r
}

fn stored_issue<'a>(issue: &CredentialIssue, p: &Provider<'a>) -> Option<i64> {
    let store = p.stored.as_ref()?;
    let lone_key = store
        .accounts
        .iter()
        .filter(|a| a.kind == "api_key")
        .count()
        == 1;
    let mut matched = store.accounts.iter().filter(|a| {
        issue.kind.as_deref().is_none_or(|kind| kind == a.kind)
            && issue.matches(&issue.provider, &a.label, &a.kind, lone_key)
    });
    let a = matched.next()?;
    matched.next().is_none().then_some(a.credential_id)
}

fn issue_line(issue: &CredentialIssue) -> Div {
    row()
        .flex_wrap()
        .child(reports::badge(
            if issue.disabled {
                "Unavailable"
            } else {
                "Quota unavailable"
            },
            if issue.disabled { DANGER } else { GOLD },
        ))
        .child(label(issue.reason.clone()))
}

fn inventory(
    ui: &UsageUi,
    p: &Provider<'_>,
    state: &usage::ViewState,
    session: Option<&LiveAccount>,
    cx: &Context<Deck>,
) -> Option<Stateful<Div>> {
    let store = p.stored.as_ref()?;
    let (mut c, folded) = card(
        ui,
        format!("inventory-{}", p.id),
        "Credentials",
        format!("{} stored", store.accounts.len()),
        cx,
    );
    if folded {
        return Some(c);
    }
    let editable = !p.contains_draft(state)
        && !state.saving.as_ref().is_some_and(|id| p.matches_id(id))
        && !state.saved.as_ref().is_some_and(|(id, _)| p.matches_id(id));
    for a in store.accounts {
        let issues = p
            .issues
            .iter()
            .copied()
            .filter(|issue| stored_issue(issue, p) == Some(a.credential_id));
        let relog = issues.clone().any(|i| i.disabled);
        let head = live_badges(
            row()
                .flex_wrap()
                .child(heading(a.label.clone()))
                .child(reports::badge(
                    match a.kind.as_str() {
                        "api_key" => "API key",
                        "oauth" => "OAuth",
                        _ => "Stored",
                    },
                    MUTED,
                )),
            (a.kind == "oauth")
                .then(|| live_match(session, p, a.credential_id))
                .flatten(),
        );
        let mut item = account_line()
            .id(format!("stored-account-{}", a.credential_id))
            .child(head);
        if !a.detail.is_empty() {
            item = item.child(label(a.detail.clone()));
        }
        item = item.children(issues.map(issue_line));
        let mut controls = row().flex_wrap();
        if relog && let Some(id) = p.login_id() {
            controls = controls.child(action("Log in again", A::Login(Some(id.to_owned())), cx));
        }
        if editable {
            controls = controls.child(action(
                "Log out…",
                A::Logout {
                    provider: store.login_id.to_owned(),
                    credential_id: a.credential_id,
                    label: a.label.clone(),
                    name: store.name.to_owned(),
                },
                cx,
            ));
        } else {
            controls = controls.child(
                disabled("logout-blocked", "Log out…")
                    .tooltip(tip("Finish the routing edit before removing an account")),
            );
        }
        c = c.child(item.child(controls));
    }
    if let Some(source) = &store.external {
        c = c.child(account_line().child(row().flex_wrap().child(reports::badge("External", BLUE)).child(heading(source.clone())))
            .child(label(if source.starts_with("env") {
                "omp reads this credential from the environment. Unset the variable to remove it."
            } else {
                "omp reads this credential from its config. It cannot be logged out here."
            })));
    }
    Some(c)
}

fn quota_badges<'a>(pills: &'a [QuotaPill]) -> impl Iterator<Item = Div> + 'a {
    pills
        .iter()
        .map(|p| reports::badge(format!("{} · {}", p.tag, p.text), quota_color(p.status)))
}

/// The limits of an account that would run out before their reset.
fn short_quotas<'a>(pills: &'a [QuotaPill]) -> impl Iterator<Item = Stateful<Div>> + 'a {
    pills.iter().enumerate().filter_map(|(i, p)| {
        let line = p
            .forecast
            .as_ref()
            .filter(|line| line.tone == usage::ForecastTone::Short)?;
        Some(
            label(format!("{} · {}", p.tag, line.text))
                .whitespace_normal()
                .text_color(rgb(GOLD))
                .id(("short-quota", i))
                .tooltip(tip(&line.basis)),
        )
    })
}

fn quota_color(status: LimitStatus) -> u32 {
    match status {
        LimitStatus::Ok => TEAL,
        LimitStatus::Warning => GOLD,
        LimitStatus::Exhausted => DANGER,
        LimitStatus::Unknown => MUTED,
    }
}

fn api_keys(
    ui: &UsageUi,
    p: &Provider<'_>,
    g: &KeyGroup,
    summary: Option<&Summary>,
    cx: &Context<Deck>,
) -> Stateful<Div> {
    let (mut c, folded) = card(
        ui,
        format!("keys-{}", g.provider),
        format!("API key quotas · {}", g.provider),
        format!("{} keys", g.rows.len()),
        cx,
    );
    if folded {
        return c;
    }
    c = c.child(label(
        "omp chooses a key per request. Order, preference and pinning apply only to OAuth.",
    ));
    let pages = summary
        .and_then(|s| s.cards.iter().find(|c| c.provider == g.provider))
        .map(|c| c.pages.as_slice())
        .unwrap_or_default();
    for key in &g.rows {
        let mut item = account_line().child(heading(key.label.clone()));
        if let Some(note) = &key.note {
            item = item.child(label(note.clone()).text_color(rgb(GOLD)));
        } else if let Some(page) = pages
            .iter()
            .find(|page| page.account == key.label && !page.rows.is_empty())
        {
            item = item.children(page.rows.iter().map(|q| {
                row()
                    .flex_wrap()
                    .child(label(q.label.clone()))
                    .when_some(q.value.as_ref(), |r, value| {
                        r.child(reports::badge(value.clone(), quota_color(q.status)))
                    })
                    .when_some(q.reset.as_ref(), |r, reset| r.child(label(reset.clone())))
                    .children(q.forecast.as_ref().map(super::forecast))
            }));
        } else if key.pills.is_empty() {
            item = item.child(reports::badge("Quota not measured", MUTED));
        } else {
            item = item
                .child(row().flex_wrap().children(quota_badges(&key.pills)))
                .children(short_quotas(&key.pills));
        }
        item = item.children(
            p.issues
                .iter()
                .copied()
                .filter(|i| {
                    key_issue(i, g) == Some(key.label.as_str())
                        && Some(&i.reason) != key.note.as_ref()
                })
                .map(issue_line),
        );
        c = c.child(item);
    }
    c
}

fn key_issue<'a>(i: &CredentialIssue, g: &'a KeyGroup) -> Option<&'a str> {
    if i.provider != g.provider || i.kind.as_deref() != Some("api_key") {
        return None;
    }
    let mut found = g
        .rows
        .iter()
        .filter(|r| i.matches(&g.provider, &r.label, "api_key", false));
    let r = found.next()?;
    found.next().is_none().then_some(r.label.as_str())
}

fn single_key_quota(
    ui: &UsageUi,
    p: &Provider<'_>,
    summary: Option<&Summary>,
    cx: &Context<Deck>,
) -> Option<Stateful<Div>> {
    let store = p.stored.as_ref()?;
    let [account] = store.accounts else {
        return None;
    };
    if account.kind != "api_key" || store.external.is_some() {
        return None;
    }
    let report = summary?
        .cards
        .iter()
        .find(|c| p.matches_id(&c.provider) && c.account_count == 1 && c.pages.len() == 1)?;
    let page = report.pages.first()?;
    if page.rows.is_empty() {
        return None;
    }
    let (c, folded) = card(
        ui,
        format!("single-key-{}", p.id),
        "API key quota",
        "1 key",
        cx,
    );
    Some(if folded {
        c
    } else {
        c.child(heading(account.label.clone()))
            .children(page.rows.iter().map(|q| {
                account_line().child(
                    row()
                        .flex_wrap()
                        .child(heading(q.label.clone()))
                        .when_some(q.value.as_ref(), |r, value| {
                            r.child(reports::badge(value.clone(), quota_color(q.status)))
                        })
                        .when_some(q.reset.as_ref(), |r, reset| r.child(label(reset.clone())))
                        .children(q.forecast.as_ref().map(super::forecast)),
                )
            }))
    })
}

fn unmatched_issues(ui: &UsageUi, p: &Provider<'_>, cx: &Context<Deck>) -> Option<Stateful<Div>> {
    let issues = p.issues.iter().copied().filter(|i| {
        stored_issue(i, p).is_none() && !p.keys.iter().any(|g| key_issue(i, g).is_some())
    });
    let count = issues.clone().count();
    if count == 0 {
        return None;
    }
    let (c, folded) = card(
        ui,
        format!("issues-{}", p.id),
        "Credential issues",
        format!("{count} reported"),
        cx,
    );
    Some(if folded {
        c
    } else {
        c.children(issues.map(|i| {
            account_line()
                .child(heading(i.who.clone()))
                .child(issue_line(i))
        }))
    })
}

// The shared writer has one in-flight slot and one waiting-for-refresh slot, both window-wide.
fn write_pending(st: &usage::ViewState) -> bool {
    st.saving.is_some() || st.saved.is_some()
}

fn routing(
    ui: &UsageUi,
    desktop: &Desktop,
    g: &AccountGroup,
    session: Option<&LiveAccount>,
    cx: &Context<Deck>,
) -> Stateful<Div> {
    let st = desktop.usage_ui();
    let saved = usage::merged_draft(g, None);
    let raw = st.drafts.get(&g.provider);
    let order = raw.map_or_else(|| saved.clone(), |d| usage::merged_draft(g, Some(d)));
    let dirty = order != saved;
    let pending = write_pending(st);
    let global = desktop.usage_reserve();
    let project = desktop.usage_project();
    let session = session.filter(|s| s.provider == g.provider);
    let (mut c, folded) = card(
        ui,
        format!("routing-{}", g.provider),
        format!("OAuth routing · {}", g.provider),
        if st.saving.as_deref() == Some(&g.provider) {
            "Saving…"
        } else if st.saved.as_ref().is_some_and(|(p, _)| p == &g.provider) {
            "Refreshing…"
        } else if dirty {
            "Unsaved"
        } else if g.has_policies {
            "Global · custom"
        } else {
            "Global · automatic"
        },
        cx,
    );
    if folded {
        return c;
    }
    let mut scopes = account_line().child(
        row()
            .flex_wrap()
            .child(reports::badge("Global order", BLUE))
            .child(label(
                "Applies to projects without an override. Moves and levels edit this order.",
            )),
    );
    if let Some(path) = project {
        scopes = scopes.child(row().flex_wrap()
            .child(reports::badge("Project override", GOLD))
            .child(heading(abbreviate_home(path))))
            .child(label("Project preferences write the account identity, never tokens, to that project’s omp config. Keep that entry out of shared commits."));
    } else {
        scopes = scopes.child(label("Open a session tab to set a project preference."));
    }
    c = c.child(scopes);
    if session.is_some_and(|s| s.identity.is_none()) {
        c = c.child(label(
            "omp has not yet confirmed which account this tab uses.",
        ));
    }
    c = c.child(label("Reserve moves an account behind others when quota is low. Reclaim sets when a session can move back to it. Pinning affects only the current tab."));
    let edit = Rc::new(RoutingEdit {
        provider: g.provider.clone(),
        base: saved,
        original_draft: raw.cloned(),
        order,
    });
    // Keep the report-row lookup separate from the draft order; status must describe what is live.
    let report_rows: Vec<_> = edit
        .order
        .iter()
        .enumerate()
        .map(|(i, d)| {
            let prior = edit.order[..i]
                .iter()
                .filter(|o| o.identity == d.identity)
                .count();
            g.rows
                .iter()
                .filter(|a| a.identity == d.identity)
                .nth(prior)
        })
        .collect();
    let active = session.and_then(|s| s.identity.as_ref()).and_then(|id| {
        let mut found = report_rows
            .iter()
            .enumerate()
            .filter(|(_, a)| a.is_some_and(|a| a.identity.same_account(id)));
        let (i, _) = found.next()?;
        found.next().is_none().then_some(i)
    });
    if session.is_some_and(|s| s.identity.is_some()) && active.is_none() {
        c = c.child(label(
            "This tab’s account cannot be matched to a unique row in this usage report.",
        ));
    }
    let preferred = g
        .has_policies
        .then(|| g.rows.first())
        .flatten()
        .filter(|a| a.state.is_some() && a.key.is_some());
    for (i, (d, account)) in edit.order.iter().zip(report_rows.iter()).enumerate() {
        let Some(a) = *account else { continue };
        let in_use = (active == Some(i)).then(|| session.is_some_and(|s| s.pinned));
        let actual_preferred = preferred.is_some_and(|p| std::ptr::eq(a, p));
        let mut title = live_badges(
            row()
                .flex_wrap()
                .child(heading(format!("{}. {}", i + 1, a.label))),
            in_use,
        );
        if actual_preferred {
            title = title.child(reports::badge("Preferred · global", TEAL));
        } else if g.has_policies && a.key.is_some() {
            title = title.child(reports::badge("Fallback · global", MUTED));
        } else if a.key.is_none() {
            title = title.child(reports::badge("Automatic · identity not unique", MUTED));
        }
        if let Some((text, tone)) = match a.state {
            Some(PolicyState::InsideReserve) => Some(("Inside reserve", GOLD)),
            Some(PolicyState::Exhausted) => Some(("Quota exhausted", DANGER)),
            _ => None,
        } {
            title = title.child(reports::badge(text, tone));
        }
        let mut item = account_line().id(("routing-row", i)).child(title);
        if !a.pills.is_empty() {
            item = item
                .child(row().flex_wrap().children(quota_badges(&a.pills)))
                .children(short_quotas(&a.pills));
        }
        if let Some(note) = &a.note {
            item = item.child(label(note.clone()).text_color(rgb(GOLD)));
        }
        let mut controls = row().flex_wrap();
        if let Some(key) = &a.key {
            let neighbors = [
                (
                    "Move up",
                    report_rows[..i]
                        .iter()
                        .rposition(|r| r.is_some_and(|a| a.key.is_some())),
                ),
                (
                    "Move down",
                    report_rows[i + 1..]
                        .iter()
                        .position(|r| r.is_some_and(|a| a.key.is_some()))
                        .map(|j| j + i + 1),
                ),
            ];
            for (name, neighbor) in neighbors {
                if let Some(j) = neighbor.filter(|_| !pending) {
                    let edit = edit.clone();
                    controls = controls.child(button(name).child(name).on_click(cx.listener(
                        move |d, _, _, cx| {
                            apply_edit(d, &edit, |rows| rows.swap(i, j), cx);
                        },
                    )));
                }
            }
            for (name, scope) in [
                ("Prefer globally", Some(None)),
                ("Prefer in project", project.map(Some)),
            ] {
                let Some(scope) = scope else { continue };
                if pending || dirty {
                    controls = controls.child(disabled(name, name).tooltip(tip(if pending {
                        "Wait for the routing write to finish"
                    } else {
                        "Save or discard the global order draft first"
                    })));
                } else {
                    let mut b = routing_action(
                        name,
                        edit.clone(),
                        A::Prefer {
                            provider: g.provider.clone(),
                            name: g.name.clone(),
                            account: key.clone(),
                            label: a.label.clone(),
                            project: scope.map(Path::to_path_buf),
                        },
                        cx,
                    );
                    if let Some(path) = scope {
                        b = b.tooltip(tip(&format!(
                            "Prefer {} only in {}",
                            a.label,
                            abbreviate_home(path)
                        )));
                    }
                    controls = controls.child(b);
                }
            }
            if g.usage_capable {
                item = item.child(levels(d, global, edit.clone(), i, pending, cx));
            }
        }
        if let Some(s) = session
            && let Some(pin) = pin_action(s, a, in_use == Some(true))
        {
            let name = if in_use == Some(true) {
                "Unpin this tab"
            } else {
                "Pin this tab"
            };
            let target = desktop.active();
            controls = controls.child(if st.pinning {
                disabled(name, name)
            } else {
                button(name)
                    .child(name)
                    .on_click(cx.listener(move |d, _, _, cx| {
                        if !d.desktop.usage_ui().pinning && d.desktop.active() == target {
                            d.desktop.usage_action(pin.clone());
                            cx.notify();
                        }
                    }))
            });
        }
        c = c.child(item.child(controls));
    }
    if pending {
        c = c.child(
            label("Routing actions are paused while omp’s order is being written or refreshed.")
                .text_color(rgb(BLUE)),
        );
    } else if dirty {
        let mut rows = edit.order.clone();
        if g.usage_capable {
            for r in &mut rows {
                normalize_levels(r, global);
            }
        }
        let provider = g.provider.clone();
        c = c.child(
            row()
                .flex_wrap()
                .child(routing_action(
                    "Save global order",
                    edit.clone(),
                    A::SaveAccounts {
                        provider: provider.clone(),
                        name: g.name.clone(),
                        policies: usage::account_policies(g, &rows, global),
                    },
                    cx,
                ))
                .child(
                    button("discard-routing")
                        .child("Discard")
                        .on_click(cx.listener(move |d, _, _, cx| {
                            if !write_pending(d.desktop.usage_ui()) {
                                d.desktop.usage_discard(&provider);
                                cx.notify();
                            }
                        })),
                ),
        );
    } else if g.has_policies {
        c = c.child(row().child(routing_action(
            "Restore automatic global order",
            edit.clone(),
            A::SaveAccounts {
                provider: g.provider.clone(),
                name: g.name.clone(),
                policies: vec![],
            },
            cx,
        )));
    }
    c
}

struct RoutingEdit {
    provider: String,
    base: Vec<DraftRow>,
    original_draft: Option<Vec<DraftRow>>,
    order: Vec<DraftRow>,
}

impl RoutingEdit {
    fn still_current(&self, state: &usage::ViewState) -> bool {
        !write_pending(state) && state.drafts.get(&self.provider) == self.original_draft.as_ref()
    }
}

fn routing_action(
    name: &'static str,
    edit: Rc<RoutingEdit>,
    command: A,
    cx: &Context<Deck>,
) -> Stateful<Div> {
    button(name)
        .child(name)
        .on_click(cx.listener(move |d, _, _, cx| {
            if edit.still_current(d.desktop.usage_ui())
                && !matches!(&command, A::Prefer { project: Some(path), .. }
                if d.desktop.usage_project() != Some(path.as_path()))
            {
                d.desktop.usage_action(command.clone());
                cx.notify();
            }
        }))
}

fn pin_action(s: &LiveAccount, a: &AccountRow, pinned: bool) -> Option<A> {
    let credential = if pinned {
        None
    } else {
        let mut matches = s
            .credentials
            .iter()
            .filter(|c| c.identity.same_account(&a.identity));
        let pin = matches.next()?;
        if matches.next().is_some() {
            return None;
        }
        Some(pin.id.clone())
    };
    Some(A::Pin {
        provider: s.provider.clone(),
        credential,
        label: (!pinned).then(|| a.label.clone()),
    })
}

fn apply_edit(
    d: &mut Deck,
    edit: &RoutingEdit,
    f: impl FnOnce(&mut Vec<DraftRow>),
    cx: &mut Context<Deck>,
) {
    if !edit.still_current(d.desktop.usage_ui()) {
        return;
    }
    let mut rows = edit.order.clone();
    f(&mut rows);
    if rows == edit.base {
        d.desktop.usage_discard(&edit.provider);
    } else {
        d.desktop.usage_draft(edit.provider.clone(), rows);
    }
    cx.notify();
}

fn normalize_levels(row: &mut DraftRow, global: u32) {
    row.reserve = row.reserve.map(|v| v.min(99));
    let floor = row.reserve.unwrap_or(global);
    row.reclaim = row
        .reclaim
        .filter(|_| floor < 100)
        .map(|r| r.clamp(floor + 1, 100));
}

fn levels(
    d: &DraftRow,
    global: u32,
    edit: Rc<RoutingEdit>,
    i: usize,
    pending: bool,
    cx: &Context<Deck>,
) -> Div {
    let mut current = d.clone();
    normalize_levels(&mut current, global);
    let reserve = current.reserve.unwrap_or(global);
    let display = |v: Option<u32>, empty: String| v.map_or(empty, |v| format!("{v}%"));
    let mut values = row().flex_wrap().gap_3();
    for (key, own, text, options) in [
        (
            "Reserve",
            true,
            display(current.reserve, format!("Default · {global}%")),
            [
                (
                    "−",
                    (reserve > 0).then_some(Some(reserve.saturating_sub(5).min(99))),
                ),
                (
                    "+",
                    (reserve < 99).then_some(Some(reserve.saturating_add(5).min(99))),
                ),
                ("Default", current.reserve.map(|_| None)),
            ],
        ),
        (
            "Reclaim above",
            false,
            display(current.reclaim, "Off".to_owned()),
            [
                (
                    "−",
                    current
                        .reclaim
                        .filter(|v| *v > reserve.saturating_add(1))
                        .map(|v| Some(v.saturating_sub(5).max(reserve + 1))),
                ),
                (
                    "+",
                    current
                        .reclaim
                        .filter(|v| *v < 100)
                        .map(|v| Some((v + 5).min(100))),
                ),
                if current.reclaim.is_some() {
                    ("Off", Some(None))
                } else {
                    (
                        "Set",
                        (reserve < 100).then_some(Some(reserve.saturating_add(1).max(50))),
                    )
                },
            ],
        ),
    ] {
        let mut level = row()
            .flex_wrap()
            .gap_1()
            .child(label(key))
            .child(reports::badge(text, BLUE));
        if !pending {
            for (name, value) in options {
                let Some(value) = value else { continue };
                let edit = edit.clone();
                level = level.child(
                    button(format!("{key}-{name}"))
                        .child(name)
                        .aria_label(format!("{key} {name}"))
                        .on_click(cx.listener(move |d, _, _, cx| {
                            apply_edit(
                                d,
                                &edit,
                                |rows| {
                                    if own {
                                        rows[i].reserve = value;
                                    } else {
                                        rows[i].reclaim = value;
                                    }
                                    normalize_levels(&mut rows[i], global);
                                },
                                cx,
                            );
                        })),
                );
            }
        }
        values = values.child(level);
    }
    values
}

#[cfg(test)]
mod tests {
    use super::{DraftRow, normalize_levels};

    #[test]
    fn changing_the_reserve_cannot_leave_an_invalid_reclaim() {
        let mut row = DraftRow {
            identity: Default::default(),
            reserve: Some(99),
            reclaim: Some(50),
        };
        normalize_levels(&mut row, 10);
        assert_eq!(row.reclaim, Some(100));
        row.reserve = None;
        normalize_levels(&mut row, 100);
        assert_eq!(row.reclaim, None);
    }
}
