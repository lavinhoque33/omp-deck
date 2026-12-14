//! Native preferences panel: the app's own settings (theme, fonts, scale, notifications, agent
//! tools, device memory, updates, mobile access) as searchable, grouped, collapsible cards.
//! Every change goes through [`Desktop::change_preference`], the same guarded handlers as the
//! stable desktop. Health, backup, project sync, extensions and omp's own catalog each
//! have a dedicated GPUI panel backed by the shared settings state.

mod catalog;
mod memory;
mod rows;
mod widgets;

use super::{
    Deck,
    chrome::*,
    search::{Changed, Search},
};
use crate::chrome::ink as rgb;
use catalog::{ITEMS, Section, applies};
use desktop::{PreferenceChange, PreferencePage, PreferenceStatus};
use gpui::{prelude::*, *};
use std::{cell::Cell, collections::HashSet, rc::Rc, time::Duration};
use widgets::{action, card_header};

/// How long the app scale waits for a further click before it is applied: it re-lays out the
/// whole app, which would move the control from under the pointer on every step.
const SCALE_DEBOUNCE: Duration = Duration::from_millis(350);

pub(super) struct Preferences {
    search: Entity<Search>,
    section: Section,
    /// Cards folded to their header, by group title.
    collapsed: HashSet<&'static str>,
    /// The app scale shown while its change waits out [`SCALE_DEBOUNCE`].
    scale: Option<f32>,
    /// Dropping the task cancels the pending application.
    _commit: Option<Task<()>>,
    /// The search field takes the keyboard on the next paint.
    focus: Rc<Cell<bool>>,
    scroll: ScrollHandle,
}

/// What every row of one frame reads.
struct Env<'a> {
    cfg: &'a deck_core::config::AppConfig,
    status: PreferenceStatus<'a>,
    scale: f32,
}

impl Deck {
    pub(super) fn open_updates(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let f = cx.focus_handle();
        f.focus(w, cx);
        self.updates = Some(f);
        cx.notify();
    }
    pub(super) fn update_panel(&self, cx: &Context<Self>) -> Div {
        use desktop::{UpdateAction as A, UpdatePhase as Phase};
        let Some(f) = &self.updates else { return div() };
        let status = self.desktop.preference_status();
        let info = self.desktop.update_detail();
        let action = |name: &'static str, a: A| {
            button(name)
                .child(name)
                .on_click(cx.listener(move |d, _, _, cx| {
                    d.desktop.update_action(a.clone());
                    cx.notify();
                }))
        };
        let run = |name: &'static str, id: &'static str| {
            button(id)
                .child(name)
                .on_click(cx.listener(move |d, _, _, cx| {
                    d.desktop.run_command_id(id);
                    cx.notify();
                }))
        };
        let mut body = column()
            .id("update-body")
            .gap_3()
            .overflow_y_scroll()
            .child(heading(format!("OmpDeck · {}", status.app_version)))
            .child(status.app_update)
            .child(
                row()
                    .flex_wrap()
                    .when(!status.app_busy, |r| r.child(action("Check now", A::Check)))
                    .when(status.app_install.is_some(), |r| {
                        r.child(action("Update and restart", A::Install))
                    })
                    .when_some(info.available, |r, v| {
                        r.child(action("Release notes", A::OpenPage(v.page_url.clone())))
                            .when(!status.app_busy, |r| {
                                r.child(action("Skip this version", A::Skip(v.version.clone())))
                            })
                    }),
            );
        match info.phase {
            Phase::Downloading { done, total } => {
                body = body.child(
                    row()
                        .child(format!(
                            "{done} / {} bytes",
                            total.map_or_else(|| "?".into(), |v| v.to_string())
                        ))
                        .child(action("Cancel download", A::Cancel)),
                )
            }
            Phase::NeedsManual { command } => {
                body = body
                    .child(command.clone())
                    .child(action("Copy command", A::CopyCommand(command.clone())))
            }
            _ => {}
        }
        body = body
            .child(heading(format!(
                "omp · {}",
                status.omp_version.unwrap_or("Not installed")
            )))
            .child(status.omp_update);
        if status.omp_found {
            body = body.child(
                row()
                    .flex_wrap()
                    .child(run("Check omp", "omp.check"))
                    .child(run("Update omp", "omp.update"))
                    .child(run("Update plugins", "omp.update_plugins"))
                    .child(if self.desktop.canary() {
                        run("Switch to stable…", "omp.stable")
                    } else {
                        run("Switch to canary…", "omp.canary")
                    }),
            );
        } else {
            body = body.child(run("Install omp", "omp.install"));
        }
        if let Some(relay) = info.relay {
            body = body
                .child(heading(format!(
                    "Relay · {}",
                    relay.version.as_deref().unwrap_or("Unknown")
                )))
                .when_some(relay.latest.as_ref(), |d, v| {
                    d.child(format!("Latest · {v}"))
                })
                .when_some(relay.error.as_ref(), |d, e| d.child(e.clone()))
                .when_some(relay.update.as_ref(), |d, u| {
                    d.child(format!(
                        "{:?} · {}",
                        u.state,
                        u.message.as_deref().unwrap_or_default()
                    ))
                })
                .child(
                    row()
                        .child(button("refresh-relay").child("Refresh relay").on_click(
                            cx.listener(|d, _, _, cx| {
                                d.desktop.refresh_relay();
                                cx.notify();
                            }),
                        ))
                        .child(run("Update relay", "relay.update")),
                );
        }
        div()
            .absolute()
            .inset_0()
            .occlude()
            .track_focus(f)
            .flex()
            .items_center()
            .justify_center()
            .bg(rgba(0x030714bb))
            .child(
                panel()
                    .w(px(700.))
                    .max_w(relative(0.92))
                    .max_h(relative(0.88))
                    .p_4()
                    .gap_3()
                    .child(row().child(heading("Updates").flex_1()).child(
                        button("close-updates").child("Close").on_click(cx.listener(
                            |d, _, _, cx| {
                                d.updates = None;
                                d.request_focus = true;
                                cx.notify();
                            },
                        )),
                    ))
                    .child(body),
            )
    }
    pub(super) fn open_preferences(&mut self, cx: &mut Context<Self>) {
        self.tools = false;
        self.picker = None;
        if let Some(p) = &self.preferences {
            p.focus.set(true);
            cx.notify();
            return;
        }
        let search = cx.new(|cx| Search::new("Search settings", cx));
        cx.subscribe(&search, |d, _, _: &Changed, cx| {
            if let Some(p) = &d.preferences {
                p.scroll.set_offset(point(px(0.), px(0.)));
            }
            cx.notify();
        })
        .detach();
        self.preferences = Some(Preferences {
            search,
            section: Section::General,
            collapsed: HashSet::new(),
            scale: None,
            _commit: None,
            focus: Rc::new(Cell::new(true)),
            scroll: ScrollHandle::new(),
        });
        cx.notify();
    }

    /// Closes the panel, first applying an app scale that is still waiting for its debounce.
    pub(super) fn close_preferences(&mut self, cx: &mut Context<Self>) {
        if let Some(p) = self.preferences.take() {
            if let Some(scale) = p.scale {
                self.desktop
                    .change_preference(PreferenceChange::AppScale(scale));
            }
            self.request_focus = true;
            cx.notify();
        }
    }

    pub(super) fn mobile_preferences(&mut self, cx: &mut Context<Self>) {
        self.phone = Default::default();
        self.open_preferences(cx);
        self.select_section(Section::Mobile, cx);
    }

    pub(super) fn preferences_page(&mut self, page: PreferencePage, cx: &mut Context<Self>) {
        self.open_preferences(cx);
        self.select_section(
            match page {
                PreferencePage::Notifications => Section::Notifications,
                PreferencePage::Updates => Section::Updates,
                PreferencePage::Appearance => Section::Appearance,
                PreferencePage::AgentTools => Section::AgentTools,
                _ => Section::General,
            },
            cx,
        );
    }
    fn open_full(&mut self, page: Option<PreferencePage>, cx: &mut Context<Self>) {
        self.close_preferences(cx);
        if page == Some(PreferencePage::General) {
            self.phone.open = true;
            cx.notify();
            return;
        }
        match page {
            Some(PreferencePage::Updates) => {
                self.updates = Some(cx.focus_handle());
            }
            Some(page) => self.desktop.open_full_settings(page),
            None => {
                self.open_preferences(cx);
                self.select_section(Section::FullSettings, cx);
            }
        }
        self.request_focus = true;
        cx.notify();
    }

    fn pref(&mut self, change: PreferenceChange, cx: &mut Context<Self>) {
        if let PreferenceChange::AppScale(scale) = change {
            self.schedule_scale(scale, cx);
            return;
        }
        self.desktop.change_preference(change);
        cx.notify();
    }

    fn schedule_scale(&mut self, scale: f32, cx: &mut Context<Self>) {
        let Some(p) = &mut self.preferences else {
            return;
        };
        p.scale = Some(scale);
        p._commit = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SCALE_DEBOUNCE).await;
            let _ = this.update(cx, |deck, cx| deck.commit_scale(cx));
        }));
        cx.notify();
    }

    fn commit_scale(&mut self, cx: &mut Context<Self>) {
        if let Some(p) = &mut self.preferences
            && let Some(scale) = p.scale.take()
        {
            self.desktop
                .change_preference(PreferenceChange::AppScale(scale));
            cx.notify();
        }
    }

    pub(super) fn preference_key(
        &mut self,
        k: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(p) = &self.preferences else { return };
        let m = k.modifiers;
        let ctrl = m.control && !m.shift && !m.alt && !m.platform;
        match k.key.as_str() {
            "escape" if !p.search.read(cx).value().is_empty() => {
                p.search.update(cx, |s, cx| {
                    s.clear(cx);
                    s.focus(window, cx);
                });
            }
            "escape" => self.close_preferences(cx),
            "," if ctrl => self.close_preferences(cx),
            "f" if ctrl => p.search.update(cx, |s, cx| s.focus(window, cx)),
            "pageup" | "pagedown" if ctrl => {
                let sections = Section::ALL;
                let pos = sections
                    .iter()
                    .position(|s| *s == p.section)
                    .unwrap_or_default();
                let delta = if k.key == "pageup" {
                    sections.len() - 1
                } else {
                    1
                };
                self.select_section(sections[(pos + delta) % sections.len()], cx);
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    fn select_section(&mut self, section: Section, cx: &mut Context<Self>) {
        if let Some(p) = &mut self.preferences {
            p.section = section;
            p.scroll.set_offset(point(px(0.), px(0.)));
            let search = p.search.clone();
            search.update(cx, |s, cx| s.clear(cx));
            cx.notify();
        }
    }

    /// The full-window overlay; empty while the panel is closed.
    pub(super) fn preferences_panel(&self, cx: &Context<Self>) -> Div {
        let Some(p) = &self.preferences else {
            return div();
        };
        let cfg = self.desktop.preferences();
        let env = Env {
            cfg,
            status: self.desktop.preference_status(),
            scale: p.scale.unwrap_or(cfg.ui_scale),
        };
        let query = p.search.read(cx).value().to_lowercase();
        let terms = query.split_whitespace().collect::<Vec<_>>();
        let body = if terms.is_empty() {
            self.section_view(p, &env, cx)
        } else {
            self.search_view(&terms, p.search.read(cx).value(), &env, cx)
        };
        let focus = p.focus.clone();
        let search = p.search.clone();
        // Focus needs the window, which only paint callbacks see.
        let focuser = canvas(
            |_, _, _| (),
            move |_, _, window, cx| {
                if focus.take() {
                    let search = search.clone();
                    window.defer(cx, move |window, cx| {
                        search.update(cx, |s, cx| s.focus(window, cx));
                    });
                }
            },
        )
        .absolute()
        .w(px(0.))
        .h(px(0.));
        let header = row()
            .h(px(54.))
            .flex_shrink_0()
            .px_4()
            .gap_3()
            .border_b_1()
            .border_color(rgb(LINE))
            .bg(rgb(0x192a3f))
            .child(icon("\u{e154}").text_color(rgb(BLUE)))
            .child(heading("Preferences").flex_1())
            .child(div().w(px(300.)).child(p.search.clone()))
            .child(
                action("prefs-full", Some("\u{e0b9}"), "Full settings", true)
                    .on_click(cx.listener(|d, _, _, cx| d.open_full(None, cx))),
            )
            .child(
                widgets::step("prefs-close", "\u{e1b2}", true)
                    .on_click(cx.listener(|d, _, _, cx| d.close_preferences(cx))),
            );
        let mut nav = column()
            .w(px(200.))
            .flex_shrink_0()
            .p_2()
            .gap_1()
            .border_r_1()
            .border_color(rgb(LINE));
        for (i, section) in Section::ALL.into_iter().enumerate() {
            let current = terms.is_empty() && p.section == section;
            nav = nav.child(
                button(("prefs-nav", i))
                    .px_3()
                    .py_2()
                    .when(current, |b| {
                        b.bg(rgb(SELECT))
                            .border_color(rgb(BLUE))
                            .text_color(rgb(INK))
                    })
                    .child(icon(section.glyph()).text_size(px(15.)))
                    .child(section.title())
                    .on_click(cx.listener(move |d, _, _, cx| d.select_section(section, cx))),
            );
        }
        let content = column()
            .id("prefs-body")
            .track_scroll(&p.scroll)
            .overflow_y_scroll()
            .flex_1()
            .p_4()
            .gap_3()
            .child(body.flex_shrink_0());
        let panel = panel()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .relative()
            .occlude()
            .shadow_lg()
            .w(px(1000.))
            .max_w_full()
            .h(px(680.))
            .max_h_full()
            .child(focuser)
            .child(header)
            .child(div().flex().flex_1().min_h_0().child(nav).child(content));
        div()
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .justify_center()
            .items_center()
            .p_4()
            .bg(rgba(0x030813bb))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|d, _, _, cx| d.close_preferences(cx)),
            )
            .child(panel)
    }

    /// The selected section: its settings as collapsible cards by group.
    fn section_view(&self, p: &Preferences, env: &Env<'_>, cx: &Context<Self>) -> Div {
        let section = p.section;
        let gateway_on = env.status.gateway_mode.enabled();
        let mut groups: Vec<(&'static str, Vec<(usize, &'static catalog::Item)>)> = Vec::new();
        for (i, item) in ITEMS.iter().enumerate() {
            if item.section != section || !applies(item.id, env.cfg, gateway_on) {
                continue;
            }
            if let Some((group, items)) = groups.last_mut()
                && *group == item.group
            {
                items.push((i, item));
                continue;
            }
            groups.push((item.group, vec![(i, item)]));
        }
        let mut view = column()
            .gap_3()
            .child(heading(section.title()).text_size(px(20.)))
            .child(label(section.blurb()));
        for (n, (group, items)) in groups.into_iter().enumerate() {
            let open = !p.collapsed.contains(group);
            let mut card = panel().flex_shrink_0().child(
                card_header(("prefs-card", n), group, open).on_click(cx.listener(
                    move |d, _, _, cx| {
                        if let Some(p) = &mut d.preferences
                            && !p.collapsed.remove(group)
                        {
                            p.collapsed.insert(group);
                        }
                        cx.notify();
                    },
                )),
            );
            if open {
                for (i, item) in items {
                    card = card.child(self.pref_row(i, item, env, cx));
                }
            }
            view = view.child(card);
        }
        view
    }

    /// Settings of every section that match the search, then the way on into omp's own catalog.
    fn search_view(&self, terms: &[&str], raw: &str, env: &Env<'_>, cx: &Context<Self>) -> Div {
        let gateway_on = env.status.gateway_mode.enabled();
        let mut view = column().gap_3();
        let mut found = 0;
        for section in Section::ALL {
            let hits = ITEMS
                .iter()
                .enumerate()
                .filter(|(_, item)| {
                    item.section == section
                        && applies(item.id, env.cfg, gateway_on)
                        && item.matches(terms)
                })
                .collect::<Vec<_>>();
            if hits.is_empty() {
                continue;
            }
            found += hits.len();
            let mut card = panel().flex_shrink_0().child(
                row()
                    .px_3()
                    .py_2()
                    .bg(rgb(0x192a3f))
                    .child(icon(section.glyph()).text_color(rgb(BLUE)))
                    .child(heading(section.title()).flex_1()),
            );
            for (i, item) in hits {
                card = card.child(self.pref_row(i, item, env, cx));
            }
            view = view.child(card);
        }
        if found == 0 {
            view = view.child(label(format!("No setting here matches “{}”.", raw.trim())));
        }
        let query = raw.trim().to_owned();
        view.child(
            panel().flex_shrink_0().p_3().gap_2().child(
                row()
                    .gap_3()
                    .child(
                        column()
                            .flex_1()
                            .child(div().child("Search omp's own settings"))
                            .child(label(format!(
                                "omp's catalog (models, interaction, context, tools, providers…) opens in the full settings, searched for “{query}”."
                            ))),
                    )
                    .child(
                        action("prefs-omp-search", Some("\u{e0b9}"), "Search in full settings", true)
                            .on_click(cx.listener(move |d, _, _, cx| {
                                d.open_full(Some(PreferencePage::OmpSearch(query.clone())), cx);
                            })),
                    ),
            ),
        )
    }
}
