use super::{A, Load, Page, PageKey, UsageUi, action, button, forecast, group, page_link};
use crate::{
    Deck,
    chrome::{ink as rgb, *},
    inventory::{DANGER, tip},
};
use deck_core::{ctl::LiveAccount, usage::LimitStatus};
use desktop::usage::Usage;
use gpui::{prelude::*, *};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_OVERVIEW_WINDOWS: usize = 4;

fn status_tone(status: LimitStatus) -> u32 {
    match status {
        LimitStatus::Ok => TEAL,
        LimitStatus::Warning => GOLD,
        LimitStatus::Exhausted => DANGER,
        LimitStatus::Unknown => MUTED,
    }
}

fn status_label(status: LimitStatus) -> &'static str {
    match status {
        LimitStatus::Ok => "Available",
        LimitStatus::Warning => "Low quota",
        LimitStatus::Exhausted => "Exhausted",
        LimitStatus::Unknown => "Unmeasured",
    }
}

pub(super) fn badge(text: impl Into<SharedString>, tone: u32) -> Div {
    crate::chrome::badge_face(tone)
        .flex_shrink_0()
        .child(text.into())
}

fn section(title: &'static str, subtitle: &'static str) -> Div {
    column()
        .gap_1()
        .child(heading(title))
        .child(label(subtitle))
}

pub(super) fn refresh_status(usage: &Usage, page: Page, refreshing: bool) -> SharedString {
    if page == Page::Resets {
        return "Banked rate-limit resets".into();
    }
    if refreshing {
        return "Reading current provider quotas".into();
    }
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_millis()).ok());
    let Some(age) = now_ms.and_then(|ms| usage.age_secs(ms)) else {
        return "Provider quotas and local activity".into();
    };
    let now = match age {
        0..=59 => "less than a minute ago".into(),
        60..=3599 => format!("{}m ago", age / 60),
        3600..=86399 => format!("{}h ago", age / 3600),
        _ => format!("{}d ago", age / 86400),
    };
    let status = if usage.summary().is_some_and(|s| s.warning.is_some()) {
        format!("Checked {now} · no quota data")
    } else {
        format!("Quotas updated {now}")
    };
    status.into()
}

pub(super) fn disclosure(
    ui: &UsageUi,
    kind: PageKey,
    id: SharedString,
    title: impl Into<SharedString>,
    trailing: impl IntoElement,
    cx: &Context<Deck>,
) -> (Stateful<Div>, bool) {
    let key = (kind, id);
    let folded = ui.collapsed.contains(&key);
    let title = title.into();
    let toggle = section_header("toggle-card")
        .tab_index(0)
        .focus_visible(|s| s.border_color(rgb(BLUE)))
        .w_full()
        .min_w_0()
        .py_2()
        .aria_label(format!(
            "{} {title}",
            if folded { "Expand" } else { "Collapse" }
        ))
        .tooltip(tip(if folded {
            "Expand card"
        } else {
            "Collapse card"
        }))
        .child(
            div()
                .w(px(10.))
                .flex_shrink_0()
                .text_color(rgb(BLUE))
                .child(if folded { "›" } else { "⌄" }),
        )
        .child(heading(title).min_w_0().flex_1())
        .child(trailing)
        .on_click(cx.listener(move |d, _, _, cx| {
            if !d.usage.collapsed.remove(&key) {
                d.usage.collapsed.insert(key.clone());
            }
            if kind == PageKey::Activity {
                d.usage.calendar.clear_hover();
            }
            cx.notify();
        }));
    (toggle, folded)
}

fn meter(value: f32, tone: u32, height: Pixels) -> Div {
    div()
        .w_full()
        .h(height)
        .rounded_full()
        .overflow_hidden()
        .bg(rgb(LINE))
        .child(
            div()
                .h_full()
                .w(relative(value.clamp(0., 1.)))
                .rounded_full()
                .bg(rgb(tone)),
        )
}

fn stat(
    id: &'static str,
    caption: &'static str,
    value: &str,
    sub: &str,
    tone: u32,
) -> Stateful<Div> {
    group()
        .id(id)
        .gap_1()
        .min_w_0()
        .child(label(caption).font_weight(FontWeight::SEMIBOLD))
        .child(
            heading(value.to_owned())
                .text_size(rems(1.34))
                .text_color(rgb(tone)),
        )
        .child(label(sub.to_owned()).truncate())
        .when(!sub.is_empty(), |tile| tile.tooltip(tip(sub)))
}

fn stats(usage: &Usage, width: Pixels) -> Div {
    let quota = usage
        .summary()
        .and_then(|s| s.chip.as_ref())
        .filter(|q| !q.tight.is_empty());
    let activity = usage.activity().filter(|a| !a.empty);
    let none = if usage.activity_loading() {
        "Reading activity…"
    } else {
        "No activity recorded"
    };
    let cols = if width >= px(740.) {
        4
    } else if width >= px(420.) {
        2
    } else {
        1
    };
    let gap = px(10.);
    let tile_width = (width - gap * (cols - 1) as f32) / cols as f32;
    row().flex_wrap().items_stretch().gap(gap).children(
        [
            stat(
                "tight-quota",
                "Tightest quota",
                quota.map_or("—", |q| &q.text),
                quota.map_or("No quota data", |q| &q.tight),
                quota.map_or(MUTED, |q| status_tone(q.status)),
            ),
            stat(
                "past-year",
                "Past year",
                activity.map_or("—", |a| &a.past_year.value),
                activity.map_or(none, |a| &a.past_year.sub),
                INK,
            ),
            stat(
                "last-month",
                "Last 30 days",
                activity.map_or("—", |a| &a.last30.value),
                activity.map_or(none, |a| &a.last30.sub),
                INK,
            )
            .when_some(activity, |tile, activity| {
                tile.child(super::calendar::sparkline(&activity.heatmap.last30.daily))
            }),
            stat(
                "busiest-day",
                "Busiest day",
                activity
                    .and_then(|a| a.busiest.as_ref())
                    .map_or("—", |d| &d.value),
                activity
                    .and_then(|a| a.busiest.as_ref())
                    .map_or(none, |d| &d.sub),
                INK,
            ),
        ]
        .map(|tile| tile.w(tile_width)),
    )
}

fn message(title: impl Into<SharedString>, copy: impl Into<SharedString>, tone: u32) -> Div {
    group()
        .child(heading(title).whitespace_normal().text_color(rgb(tone)))
        .child(label(copy))
}

fn quota_notice(usage: &Usage, cx: &Context<Deck>) -> Option<Div> {
    match usage.load() {
        Load::OmpMissing => Some(message("omp was not found", "OmpDeck reads quotas from omp. Install it or add it to your PATH and restart OmpDeck.", GOLD)
            .child(row().child(action("Install omp", A::InstallOmp, cx)))),
        Load::Loading => Some(message("Reading quotas", "Waiting for the first provider reports…", BLUE)),
        Load::Failed => Some(message("Could not read quotas", usage.error().unwrap_or("The provider reports could not be loaded.").to_owned(), DANGER)
            .child(row().child(action("Retry", A::Refresh, cx)))),
        Load::Ready => usage.error().map(|error| message("Refresh failed · showing the last report", error.to_owned(), GOLD)
            .child(row().child(action("Retry", A::Refresh, cx)))),
    }
}

fn no_provider(usage: &Usage, cx: &Context<Deck>) -> Option<Div> {
    let warning = usage.summary()?.warning.as_ref()?;
    Some(
        message(
            warning.title.clone(),
            "No provider returned measurable usage. The available reasons are listed below.",
            GOLD,
        )
        .children(warning.accounts.iter().cloned().map(label))
        .child(
            row()
                .flex_wrap()
                .child(action("Retry", A::Refresh, cx))
                .child(action("Add account", A::Login(None), cx)),
        ),
    )
}

pub(super) fn overview(
    usage: &Usage,
    ui: &mut UsageUi,
    live: Option<&LiveAccount>,
    width: Pixels,
    cx: &Context<Deck>,
) -> Div {
    column()
        .flex_shrink_0()
        .gap_4()
        .child(stats(usage, width))
        .child(quotas(usage, ui, live, width, cx))
        .child(super::calendar::activity(usage, ui, width, cx))
}

fn quotas(
    usage: &Usage,
    ui: &UsageUi,
    live: Option<&LiveAccount>,
    width: Pixels,
    cx: &Context<Deck>,
) -> Div {
    let mut content = column()
        .gap_3()
        .child(section(
            "Provider quotas",
            "Remaining limits and reset times by account",
        ))
        .children(quota_notice(usage, cx));
    if usage.load() != Load::Ready {
        return content;
    }
    let Some(summary) = usage.summary() else {
        return content;
    };
    if let Some(warning) = no_provider(usage, cx) {
        return content.child(warning);
    }
    let active = summary.cards.iter().filter(|c| !c.idle);
    let two_columns = width >= px(690.) && active.clone().take(2).count() == 2;
    let mut cols = [column().flex_1().gap_3(), column().flex_1().gap_3()];
    let mut weights = [0., 0.];
    for c in active {
        let in_use = c.in_use(live);
        let index = if let Some(pick) = ui.quota_accounts.get(&c.provider) {
            c.page_index(Some(pick))
        } else {
            in_use.unwrap_or(0)
        };
        let page = &c.pages[index];
        let provider = SharedString::from(c.provider.clone());
        let (toggle, folded) = disclosure(
            ui,
            PageKey::Quota,
            provider.clone(),
            c.name.clone(),
            badge(status_label(page.status), status_tone(page.status)),
            cx,
        );
        let mut tile = group().id(provider).child(toggle);
        if !folded {
            let current = in_use == Some(index);
            let owner = if current && page.account.is_empty() {
                live.and_then(|s| s.identity.as_ref())
                    .and_then(|id| {
                        [&id.email, &id.account_id, &id.project_id, &id.org_id]
                            .into_iter()
                            .find_map(|v| v.as_deref().filter(|v| !v.is_empty()))
                    })
                    .unwrap_or("")
            } else {
                &page.account
            };
            let mut account = row().flex_wrap().justify_between();
            if !owner.is_empty() || current || c.accounts.is_some() {
                let mut identity = row().flex_wrap().min_w_0();
                if !owner.is_empty() {
                    identity = identity.child(label(owner.to_owned()).text_color(rgb(INK)));
                }
                if current {
                    identity = identity.child(badge(
                        if live.is_some_and(|s| s.pinned) {
                            "Pinned to this tab"
                        } else {
                            "In use by this tab"
                        },
                        TEAL,
                    ));
                }
                if let Some(accounts) = &c.accounts {
                    identity = identity.child(badge(accounts.clone(), MUTED));
                }
                account = account.child(identity);
            }
            if c.pages.len() > 1 {
                let pager = row()
                    .gap_1()
                    .flex_shrink_0()
                    .child(pager(
                        c.provider.as_str(),
                        index
                            .checked_sub(1)
                            .and_then(|i| c.pages.get(i))
                            .map(|p| p.account.as_str()),
                        -1,
                        cx,
                    ))
                    .child(label(format!("{} / {} accounts", index + 1, c.pages.len())))
                    .child(pager(
                        c.provider.as_str(),
                        c.pages.get(index + 1).map(|p| p.account.as_str()),
                        1,
                        cx,
                    ));
                account = account.child(pager);
            }
            if !owner.is_empty() || current || c.accounts.is_some() || c.pages.len() > 1 {
                tile = tile.child(account);
            }
            if page.unlimited {
                tile = tile.child(row().child(badge("Unlimited", TEAL)));
            } else if page.rows.is_empty() {
                tile = tile.child(label("No quota windows reported for this account."));
            }
            for (i, q) in page.rows.iter().take(MAX_OVERVIEW_WINDOWS).enumerate() {
                let tone = status_tone(q.status);
                tile = tile.child(
                    column()
                        .id(("limit", i))
                        .p_2()
                        .gap_1()
                        .rounded_md()
                        .bg(rgb(PANEL))
                        .child(
                            row()
                                .flex_wrap()
                                .justify_between()
                                .child(
                                    row()
                                        .min_w_0()
                                        .flex_wrap()
                                        .gap_1()
                                        .child(div().text_size(rems(0.88)).child(q.label.clone()))
                                        .when_some(q.tag.as_ref(), |r, tag| {
                                            r.child(badge(tag.clone(), BLUE))
                                        }),
                                )
                                .when_some(q.value.as_ref(), |r, value| {
                                    r.child(badge(
                                        value.clone(),
                                        if q.measured { tone } else { MUTED },
                                    ))
                                }),
                        )
                        .when_some(q.remaining, |r, fraction| {
                            r.child(meter(fraction, tone, px(5.)))
                        })
                        .when_some(q.reset.as_ref(), |r, reset| r.child(label(reset.clone())))
                        .when_some(q.forecast.as_ref(), |r, line| {
                            r.child(forecast(line).id("forecast").tooltip(tip(&line.basis)))
                        }),
                );
            }
            if page.rows.len() > MAX_OVERVIEW_WINDOWS || page.reset_credits.is_some() {
                tile = tile.child(
                    row()
                        .flex_wrap()
                        .gap_1()
                        .when(page.rows.len() > MAX_OVERVIEW_WINDOWS, |r| {
                            r.child(
                                page_link("View all limits", Page::Details, cx)
                                    .tooltip(tip("Open the complete per-account limit tables")),
                            )
                        })
                        .when_some(page.reset_credits.as_ref(), |r, credits| {
                            r.child(
                                page_link("Saved resets", Page::Resets, cx)
                                    .tooltip(tip("View saved resets and availability"))
                                    .child(badge(credits.clone(), BLUE)),
                            )
                        }),
                );
            }
            tile = tile.children(
                c.unavailable
                    .iter()
                    .chain(&page.daybreak)
                    .chain(&page.notes)
                    .cloned()
                    .map(label),
            );
        }
        if two_columns {
            let n = usize::from(weights[1] < weights[0]);
            weights[n] += c.weight;
            cols[n].extend([tile.into_any_element()]);
        } else {
            content = content.child(tile);
        }
    }
    if two_columns {
        content = content.child(row().items_start().gap_3().children(cols));
    }
    if summary.cards.is_empty() {
        content = content.child(
            message(
                "No quota reports yet",
                "Sign in to a provider to see its reported limits.",
                BLUE,
            )
            .child(row().child(action("Add account", A::Login(None), cx))),
        );
    }
    content
        .when(!summary.untouched.is_empty(), |node| {
            node.child(label(summary.untouched.clone()))
        })
        .children(summary.orphans.iter().cloned().map(label))
}

fn pager(provider: &str, to: Option<&str>, delta: i8, cx: &Context<Deck>) -> Div {
    let (name, glyph) = if delta < 0 {
        ("Previous account", "‹")
    } else {
        ("Next account", "›")
    };
    let Some(account) = to else {
        return div()
            .w(px(26.))
            .text_center()
            .text_color(rgb(MUTED))
            .opacity(0.42)
            .child(glyph);
    };
    let provider = provider.to_owned();
    let account = account.to_owned();
    div().w(px(26.)).child(
        button(name)
            .w_full()
            .justify_center()
            .px_1()
            .child(glyph)
            .aria_label(name)
            .tooltip(tip(name))
            .on_click(cx.listener(move |d, _, _, cx| {
                d.usage
                    .quota_accounts
                    .insert(provider.clone(), account.clone());
                cx.notify();
            })),
    )
}

const LIMIT_COLS: [f32; 4] = [0.28, 0.23, 0.18, 0.31];
const MODEL_COLS: [f32; 5] = [0.34, 0.20, 0.14, 0.16, 0.16];

fn cell(width: f32, element: impl IntoElement) -> Div {
    div()
        .w(relative(width))
        .flex_shrink_0()
        .min_w_0()
        .pr_2()
        .child(element)
}

fn table_header<const N: usize>(widths: [f32; N], titles: [&str; N], numeric_from: usize) -> Div {
    row()
        .gap_0()
        .w_full()
        .px_2()
        .py_1()
        .border_b_1()
        .border_color(rgb(LINE))
        .children(
            widths
                .into_iter()
                .zip(titles)
                .enumerate()
                .map(|(i, (width, title))| {
                    cell(
                        width,
                        label(title.to_owned())
                            .font_weight(FontWeight::SEMIBOLD)
                            .when(i >= numeric_from, |text| text.text_right()),
                    )
                }),
        )
}

fn table_row(index: usize) -> Stateful<Div> {
    row()
        .id(("report-row", index))
        .gap_0()
        .w_full()
        .px_2()
        .py_2()
        .rounded_md()
        .when(index.is_multiple_of(2), |r| r.bg(rgb(SELECT).alpha(0.24)))
        .hover(|r| r.bg(crate::chrome::hover_wash()))
}

fn metric(caption: &'static str, value: &str, tone: u32) -> Div {
    column()
        .gap_1()
        .child(label(caption))
        .child(badge(value.to_owned(), tone))
}

pub(super) fn details(usage: &Usage, ui: &UsageUi, width: Pixels, cx: &Context<Deck>) -> Div {
    let wide = width >= px(642.);
    let mut body = column()
        .flex_shrink_0()
        .gap_3()
        .child(section(
            "Account limits",
            "All reported windows, remaining quota and reset times",
        ))
        .children(quota_notice(usage, cx));
    if usage.load() == Load::Ready
        && let Some(summary) = usage.summary()
    {
        if let Some(warning) = no_provider(usage, cx) {
            body = body.child(warning);
        } else if summary.details.is_empty() {
            body = body.child(message(
                "No limits reported",
                "No signed-in provider reported usage limits.",
                BLUE,
            ));
        }
        for (i, block) in summary.details.iter().enumerate() {
            let (header, folded) = disclosure(
                ui,
                PageKey::Detail,
                block.name.clone().into(),
                block.name.clone(),
                label(format!("{} limits", block.rows.len())),
                cx,
            );
            let tile = group().id(("detail-provider", i)).child(header);
            body = body.child(if folded {
                tile
            } else {
                tile.when(!block.meta.is_empty(), |c| {
                    c.child(label(block.meta.clone()))
                })
                .when(wide, |c| {
                    c.child(table_header(
                        LIMIT_COLS,
                        ["Limit", "Account", "Remaining", "Resets and forecast"],
                        4,
                    ))
                })
                .children(block.rows.iter().enumerate().map(|(i, q)| {
                    let tone = status_tone(q.status);
                    let mut hint = format!(
                        "{} · {}\nRemaining: {}\nResets: {}",
                        q.limit, q.account, q.left, q.resets
                    );
                    if let Some(line) = &q.forecast {
                        hint.push_str(&format!("\n{}\n{}", line.text, line.basis));
                    }
                    let limit = table_row(i).tooltip(tip(&hint));
                    let lasts = q.forecast.as_ref().map(forecast);
                    let remaining = column()
                        .gap_1()
                        .child(
                            label(q.left.clone())
                                .text_color(rgb(tone))
                                .font_weight(FontWeight::SEMIBOLD),
                        )
                        .when_some(q.left_frac, |col, f| col.child(meter(f, tone, px(4.))));
                    if wide {
                        limit
                            .child(cell(LIMIT_COLS[0], div().truncate().child(q.limit.clone())))
                            .child(cell(LIMIT_COLS[1], label(q.account.clone()).truncate()))
                            .child(cell(LIMIT_COLS[2], remaining))
                            .child(cell(
                                LIMIT_COLS[3],
                                column()
                                    .gap_1()
                                    .child(label(q.resets.clone()))
                                    .children(lasts),
                            ))
                    } else {
                        limit
                            .flex_col()
                            .items_start()
                            .gap_2()
                            .child(heading(q.limit.clone()).whitespace_normal())
                            .child(label(q.account.clone()))
                            .child(
                                row()
                                    .w_full()
                                    .flex_wrap()
                                    .justify_between()
                                    .child(
                                        column()
                                            .min_w(px(84.))
                                            .gap_1()
                                            .child(label("Remaining"))
                                            .child(remaining),
                                    )
                                    .child(metric("Resets", &q.resets, MUTED)),
                            )
                            .children(lasts)
                    }
                }))
            });
        }
    }
    body.child(models(usage, ui, wide, cx))
}

fn models(usage: &Usage, ui: &UsageUi, wide: bool, cx: &Context<Deck>) -> Stateful<Div> {
    let activity = usage.activity();
    let count = activity.map_or(0, |a| a.models.len().min(12));
    let (header, folded) = disclosure(
        ui,
        PageKey::Models,
        "top-models".into(),
        "Top models",
        badge("Last 30 days", BLUE),
        cx,
    );
    let mut tile = group().id("top-models").child(header);
    if folded {
        return tile;
    }
    if let Some(err) = usage.activity_error() {
        tile = tile.child(label(format!("Could not read activity: {err}")).text_color(rgb(GOLD)));
    }
    let Some(a) = activity else {
        return tile.child(label(if usage.activity_loading() {
            "Reading activity…"
        } else {
            "Activity data is unavailable."
        }));
    };
    if count == 0 {
        return tile.child(label("No model usage in the last 30 days."));
    }
    tile.child(label(
        "Bars compare models by cost, or by request count when no cost is recorded.",
    ))
    .when(wide, |c| {
        c.child(table_header(
            MODEL_COLS,
            ["Model", "Provider", "Cost", "Requests", "Tokens"],
            2,
        ))
    })
    .children(a.models.iter().take(count).enumerate().map(|(i, m)| {
        let model = table_row(i).tooltip(tip(&format!(
            "{} · {}\nCost: {} · Requests: {} · Tokens: {}",
            m.model, m.provider, m.cost, m.requests, m.tokens
        )));
        let name = column()
            .min_w_0()
            .gap_1()
            .child(heading(m.model.clone()).when(!wide, |t| t.whitespace_normal()))
            .child(meter(m.share, BLUE, px(3.)));
        if wide {
            model
                .child(cell(MODEL_COLS[0], name))
                .child(cell(MODEL_COLS[1], label(m.provider.clone()).truncate()))
                .child(cell(
                    MODEL_COLS[2],
                    label(m.cost.clone()).text_right().text_color(rgb(GOLD)),
                ))
                .child(cell(
                    MODEL_COLS[3],
                    label(m.requests.clone()).text_right().text_color(rgb(INK)),
                ))
                .child(cell(MODEL_COLS[4], label(m.tokens.clone()).text_right()))
        } else {
            model
                .flex_col()
                .items_start()
                .gap_2()
                .child(name.w_full())
                .child(label(m.provider.clone()))
                .child(
                    row()
                        .flex_wrap()
                        .w_full()
                        .justify_between()
                        .child(metric("Cost", &m.cost, GOLD))
                        .child(metric("Requests", &m.requests, BLUE))
                        .child(metric("Tokens", &m.tokens, TEAL)),
                )
        }
    }))
}
