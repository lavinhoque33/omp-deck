//! The control of every [`Id`], built from the live config. Handlers send an eagerly computed
//! [`Change`] (the next value), never a toggle of stale state.

use super::{
    Env,
    catalog::{Id, Item, TOOLS},
    memory,
    widgets::*,
};
use crate::{
    Deck,
    chrome::{BLUE, INK, PANEL, column, info_badge, ink as rgb, label, row},
};
use deck_core::{
    config::{
        GatewayMode, MAX_UI_SCALE, MIN_UI_SCALE, MemoryConfig, MemoryPolicy, MemoryProfile,
        SessionView, UiFont, UiFontKind, clamp_ui_scale,
    },
    mux::BackendChoice,
    theme::{NativeTheme, Rgba},
};
use desktop::{NotifyToggle, PreferenceChange as Change, UpdateAction, UpdatePhase};
use gpui::{prelude::*, *};

/// A switchable limit of the custom memory profile (stored as 0 while off).
struct Limit {
    value: u32,
    /// Smallest, largest and step of the stepper.
    range: (u32, u32, u32),
    /// What switching it on restores.
    default: u32,
    set: fn(&mut MemoryPolicy, u32),
    text: fn(u32) -> String,
}

fn tone(c: Rgba) -> gpui::Rgba {
    gpui::rgb(u32::from(c.r) << 16 | u32::from(c.g) << 8 | u32::from(c.b))
}

impl Deck {
    pub(super) fn pref_row(
        &self,
        index: usize,
        item: &'static Item,
        env: &Env<'_>,
        cx: &Context<Self>,
    ) -> Div {
        let (control, extra) = self.pref_control(index, item, env, cx);
        let modified = super::reset::change(item.id, env).is_some();
        // Each handoff rule has its own removal action; no one-click reset of every model.
        let control = if modified && item.id != Id::HandoffRules {
            let enabled = super::reset::enabled(item.id, env);
            let reset = action(eid(index, 63), None, "Reset", enabled).tooltip(
                crate::inventory::tip("Restore the default for this setting"),
            );
            let reset = if enabled {
                reset.on_click(cx.listener(move |d, _, w, cx| {
                    let env = d.preference_env();
                    if super::reset::enabled(item.id, &env)
                        && let Some(change) = super::reset::change(item.id, &env)
                    {
                        // Reset removes its own button. Keep keyboard events in its dialog.
                        if item.id.mobile_tab().is_some() {
                            d.focus_phone(w, cx);
                        } else {
                            d.focus_configuration(w, cx);
                        }
                        d.pref(change, cx);
                    }
                }))
            } else {
                reset
            };
            row()
                .flex_wrap()
                .gap_2()
                .child(control)
                .child(reset)
                .into_any_element()
        } else {
            control
        };
        let tag = match item.id {
            Id::Tool(n) => Some(TOOLS[n].name),
            Id::GuessWorktree => Some("fallback · not a tool"),
            _ => None,
        };
        setting(
            item.title,
            tag,
            item.detail,
            modified,
            extra,
            control,
            item.id.stacked(),
        )
    }

    fn pref_control(
        &self,
        i: usize,
        item: &'static Item,
        env: &Env<'_>,
        cx: &Context<Self>,
    ) -> (AnyElement, Option<AnyElement>) {
        let cfg = env.cfg;
        let st = &env.status;
        let notify = &cfg.notify;
        let mut extra: Option<AnyElement> = None;
        let control = match item.id {
            Id::SessionView => self
                .chips(
                    i,
                    vec![
                        (
                            "Terminal",
                            cfg.session_view == SessionView::Terminal,
                            Change::SessionView(SessionView::Terminal),
                        ),
                        (
                            "Chat view",
                            cfg.session_view == SessionView::Chat,
                            Change::SessionView(SessionView::Chat),
                        ),
                    ],
                    true,
                    cx,
                )
                .into_any_element(),
            Id::SessionBackend => {
                if cfg!(windows) {
                    info_badge("OmpDeck host").into_any_element()
                } else {
                    let missing = [(!st.tmux, "tmux"), (!st.host, "omp-deck-host")]
                        .into_iter()
                        .filter_map(|(gone, name)| gone.then_some(name))
                        .collect::<Vec<_>>();
                    if !missing.is_empty() {
                        extra = Some(
                            warn(format!("Not found: {}", missing.join(", "))).into_any_element(),
                        );
                    }
                    let b = cfg.session_backend;
                    self.chips(
                        i,
                        vec![
                            (
                                "Auto",
                                b == BackendChoice::Auto,
                                Change::SessionBackend(BackendChoice::Auto),
                            ),
                            (
                                "tmux",
                                b == BackendChoice::Tmux,
                                Change::SessionBackend(BackendChoice::Tmux),
                            ),
                            (
                                "OmpDeck host",
                                b == BackendChoice::Host,
                                Change::SessionBackend(BackendChoice::Host),
                            ),
                        ],
                        true,
                        cx,
                    )
                    .into_any_element()
                }
            }
            Id::NativeDecorations => self
                .toggle(
                    i,
                    cfg.native_decorations,
                    true,
                    Change::NativeDecorations(!cfg.native_decorations),
                    cx,
                )
                .into_any_element(),
            Id::Theme => {
                let mut grid = row().flex_wrap().items_start().gap_2();
                for (k, choice) in NativeTheme::ALL.into_iter().enumerate() {
                    grid = grid.child(self.theme_tile(i, k, choice, env, cx));
                }
                grid.into_any_element()
            }
            Id::AppScale => {
                let scale = env.scale;
                let next = |by: f32| {
                    Change::AppScale(clamp_ui_scale(((scale * 100.0).round() + by) / 100.0))
                };
                self.stepper(
                    i,
                    format!("{:.0} %", scale * 100.0),
                    (scale > MIN_UI_SCALE + 0.001).then(|| next(-5.0)),
                    (scale < MAX_UI_SCALE - 0.001).then(|| next(5.0)),
                    cx,
                )
                .into_any_element()
            }
            Id::TerminalFont => {
                let (lo, hi, _) = st.terminal_font;
                let size = cfg.font_size;
                self.stepper(
                    i,
                    if size.fract().abs() < 0.05 {
                        format!("{size:.0} pt")
                    } else {
                        format!("{size:.1} pt")
                    },
                    (size - lo > 0.001).then(|| Change::TerminalFont((size - 1.0).max(lo))),
                    (hi - size > 0.001).then(|| Change::TerminalFont((size + 1.0).min(hi))),
                    cx,
                )
                .into_any_element()
            }
            Id::UiFont | Id::ChatOutputFont => {
                let output = item.id == Id::ChatOutputFont;
                let (current, change): (_, fn(UiFont) -> Change) = if output {
                    (cfg.chat_output_font, Change::ChatOutputFont)
                } else {
                    (cfg.ui_font, Change::UiFont)
                };
                let mut groups = column().gap_2();
                if output {
                    groups = groups.child(
                        div()
                            .p_2()
                            .rounded_md()
                            .bg(rgb(PANEL))
                            .font_family(crate::chrome::output_family())
                            .text_size(px(crate::live::OUTPUT_SIZE))
                            .child("src/main.rs:42   10 passed, 0 failed"),
                    );
                }
                let mut k = 0;
                for (kind, caption) in [
                    (UiFontKind::Default, "Default"),
                    (UiFontKind::Sans, "Sans"),
                    (UiFontKind::Mono, "Mono"),
                ] {
                    let mut line = row().flex_wrap().gap_1();
                    for font in UiFont::ALL.into_iter().filter(|f| f.kind() == kind) {
                        let selected = current == font;
                        let name = if output && font == UiFont::Auto {
                            "Match UI font"
                        } else {
                            font.label()
                        };
                        let mut c = chip(eid(i, k), name, selected, true);
                        if kind != UiFontKind::Default {
                            c = c.font_family(font.label());
                        }
                        if !selected {
                            c = c
                                .on_click(cx.listener(move |d, _, _, cx| d.pref(change(font), cx)));
                        }
                        line = line.child(c);
                        k += 1;
                    }
                    groups = groups.child(label(caption)).child(line);
                }
                groups.into_any_element()
            }
            Id::FoldWork => self
                .toggle(i, cfg.fold_work, true, Change::FoldWork(!cfg.fold_work), cx)
                .into_any_element(),
            Id::Density => {
                use deck_core::config::Density;
                self.chips(
                    i,
                    vec![
                        (
                            "Compact",
                            cfg.density == Density::Compact,
                            Change::Density(Density::Compact),
                        ),
                        (
                            "Comfortable",
                            cfg.density == Density::Comfortable,
                            Change::Density(Density::Comfortable),
                        ),
                    ],
                    true,
                    cx,
                )
                .into_any_element()
            }
            Id::SeparatedPanels => self
                .toggle(
                    i,
                    cfg.separated_panels,
                    true,
                    Change::SeparatedPanels(!cfg.separated_panels),
                    cx,
                )
                .into_any_element(),
            Id::NotifyTurnFinished => self.notify_toggle(
                i,
                NotifyToggle::TurnFinished,
                notify.turn_finished,
                true,
                cx,
            ),
            Id::NotifyAttention => {
                self.notify_toggle(i, NotifyToggle::Attention, notify.attention, true, cx)
            }
            Id::NotifyExited => {
                self.notify_toggle(i, NotifyToggle::Exited, notify.exited, true, cx)
            }
            Id::NotifyAgentMessages => self.notify_toggle(
                i,
                NotifyToggle::AgentMessages,
                notify.agent_messages,
                true,
                cx,
            ),
            Id::NotifyGithubRuns => {
                self.notify_toggle(i, NotifyToggle::GithubRuns, notify.github_runs, true, cx)
            }
            Id::NotifyWhileViewing => self.notify_toggle(
                i,
                NotifyToggle::WhileViewing,
                notify.while_viewing,
                true,
                cx,
            ),
            Id::NotifyDesktop => {
                self.notify_toggle(i, NotifyToggle::Desktop, notify.desktop, true, cx)
            }
            Id::NotifyOnlyUnfocused => self.notify_toggle(
                i,
                NotifyToggle::OnlyWhenUnfocused,
                notify.only_when_unfocused,
                notify.desktop,
                cx,
            ),
            Id::NotifySound => {
                self.notify_toggle(i, NotifyToggle::Sound, notify.sound, notify.desktop, cx)
            }
            Id::NotifyTest => action(eid(i, 0), Some("\u{e059}"), "Send test notification", true)
                .on_click(cx.listener(|d, _, _, cx| d.pref(Change::TestNotification, cx)))
                .into_any_element(),
            Id::Tool(n) => {
                let tool = &TOOLS[n];
                let mut next = cfg.agent_tools.clone();
                let on = (tool.get)(&next);
                (tool.set)(&mut next, !on);
                self.toggle(i, on, true, Change::AgentTools(next), cx)
                    .into_any_element()
            }
            Id::GuessWorktree => self
                .toggle(
                    i,
                    cfg.follow_agent_worktree,
                    true,
                    Change::FollowAgentWorktree(!cfg.follow_agent_worktree),
                    cx,
                )
                .into_any_element(),
            Id::AnthropicRenewal => {
                if let Some(Err(message)) = env.renewal {
                    extra = Some(warn(message.clone()).into_any_element());
                }
                let on = matches!(env.renewal, Some(Ok(true)));
                self.toggle(
                    i,
                    on,
                    matches!(env.renewal, Some(Ok(_))),
                    Change::AnthropicRenewal(!on),
                    cx,
                )
                .into_any_element()
            }
            Id::HandoffEnabled => self
                .toggle(
                    i,
                    cfg.handoff.enabled,
                    true,
                    Change::HandoffEnabled(!cfg.handoff.enabled),
                    cx,
                )
                .into_any_element(),
            Id::HandoffFullContext => self
                .toggle(
                    i,
                    cfg.handoff.full_context,
                    true,
                    Change::HandoffFullContext(!cfg.handoff.full_context),
                    cx,
                )
                .into_any_element(),
            Id::HandoffRules => self.handoff_editor(cx).into_any_element(),
            Id::HonorSubagentEffort => self
                .toggle(
                    i,
                    cfg.honor_subagent_effort,
                    true,
                    Change::HonorSubagentEffort(!cfg.honor_subagent_effort),
                    cx,
                )
                .into_any_element(),
            Id::Checkpoints => self
                .toggle(
                    i,
                    cfg.checkpoints,
                    true,
                    Change::Checkpoints(!cfg.checkpoints),
                    cx,
                )
                .into_any_element(),
            Id::BrowserView => self
                .toggle(
                    i,
                    cfg.browser_view,
                    true,
                    Change::BrowserView(!cfg.browser_view),
                    cx,
                )
                .into_any_element(),
            Id::MemoryProfile => {
                let memory = cfg.memory;
                extra = Some(label(memory::blurb(memory.profile, memory)).into_any_element());
                self.chips(
                    i,
                    MemoryProfile::ALL
                        .into_iter()
                        .map(|profile| {
                            (
                                profile.label(),
                                memory.profile == profile,
                                Change::Memory(MemoryConfig { profile, ..memory }),
                            )
                        })
                        .collect(),
                    true,
                    cx,
                )
                .into_any_element()
            }
            Id::MemoryInheritParking => {
                let memory = cfg.memory;
                self.toggle(
                    i,
                    memory.inherit_parking,
                    true,
                    Change::Memory(MemoryConfig {
                        inherit_parking: !memory.inherit_parking,
                        ..memory
                    }),
                    cx,
                )
                .into_any_element()
            }
            Id::MemoryAgentIdle => self.limit(
                i,
                cfg.memory,
                Limit {
                    value: cfg.memory.custom.agent_idle_secs,
                    range: (1, 86_400, 15),
                    default: MemoryPolicy::default().agent_idle_secs,
                    set: |p, v| p.agent_idle_secs = v,
                    text: memory::secs,
                },
                cx,
            ),
            Id::MemoryAgentCap => self.limit(
                i,
                cfg.memory,
                Limit {
                    value: u32::from(cfg.memory.custom.max_idle_agents),
                    range: (1, 128, 1),
                    default: u32::from(MemoryPolicy::default().max_idle_agents),
                    set: |p, v| p.max_idle_agents = u16::try_from(v).unwrap_or(128),
                    text: |v| format!("{v} idle"),
                },
                cx,
            ),
            Id::MemoryDetached => self.limit(
                i,
                cfg.memory,
                Limit {
                    value: cfg.memory.custom.detached_secs,
                    range: (30, 86_400, 30),
                    default: MemoryPolicy::default().detached_secs,
                    set: |p, v| p.detached_secs = v,
                    text: memory::secs,
                },
                cx,
            ),
            Id::MemoryTrim => self.limit(
                i,
                cfg.memory,
                Limit {
                    value: cfg.memory.custom.trim_secs,
                    range: (15, 3600, 15),
                    default: MemoryPolicy::default().trim_secs,
                    set: |p, v| p.trim_secs = v,
                    text: memory::secs,
                },
                cx,
            ),
            Id::MemoryCache => {
                let memory = cfg.memory;
                let at = |secs: u32| {
                    let mut custom = memory.custom;
                    custom.cache_secs = secs;
                    Change::Memory(MemoryConfig { custom, ..memory }.normalized())
                };
                let now = memory.custom.cache_secs;
                self.stepper(
                    i,
                    memory::secs(now),
                    (now > 15).then(|| at(now.saturating_sub(15).max(15))),
                    (now < 3600).then(|| at((now + 15).min(3600))),
                    cx,
                )
                .into_any_element()
            }
            Id::MemoryPressure => {
                let memory = cfg.memory;
                let mut custom = memory.custom;
                custom.pressure = !custom.pressure;
                self.toggle(
                    i,
                    memory.custom.pressure,
                    true,
                    Change::Memory(MemoryConfig { custom, ..memory }),
                    cx,
                )
                .into_any_element()
            }
            Id::MemoryFacts => {
                let memory = cfg.memory;
                let configured = memory.policy(false);
                let effective = memory.policy(st.memory_pressure);
                let mut block = column().gap_1();
                for (key, value) in memory::facts(memory, configured, effective) {
                    block = block.child(fact(key, value));
                }
                if st.memory_pressure {
                    block = block.child(warn(if configured.pressure {
                        "Low memory now: the limits above are tightened for tasks started from now on."
                    } else {
                        "Low memory now; this profile keeps its limits."
                    }));
                }
                if configured.detached_secs > 0 {
                    block = block.child(warn(
                        "Parking a detached session ends its process. Reopening restores the \
                         conversation, not eval variables. Active work, drafts and pending input \
                         prevent parking.",
                    ));
                }
                block.child(label(if memory.profile == MemoryProfile::Inherit {
                    "OmpDeck leaves omp's subagent settings as they are."
                } else {
                    "Applies to new tasks in OmpDeck. Existing timers stay in effect. Agents with \
                     pending messages can exceed the target. Messaging a parked agent revives it."
                }))
                .into_any_element()
            }
            Id::GatewayAllow => {
                let on = st.gateway_mode.enabled();
                if let Some(e) = st.gateway_error {
                    extra = Some(warn(e.to_owned()).into_any_element());
                } else if !st.gateway_editable {
                    extra = Some(label(st.gateway_note).into_any_element());
                }
                self.toggle(
                    i,
                    on,
                    st.gateway_editable,
                    Change::GatewayMode(if on {
                        GatewayMode::Off
                    } else {
                        GatewayMode::ENABLED_DEFAULT
                    }),
                    cx,
                )
                .into_any_element()
            }
            Id::GatewayLifetime => {
                let mode = st.gateway_mode;
                self.chips(
                    i,
                    vec![
                        (
                            "While open",
                            mode == GatewayMode::WhileOpen,
                            Change::GatewayMode(GatewayMode::WhileOpen),
                        ),
                        (
                            "Always on",
                            mode == GatewayMode::Background,
                            Change::GatewayMode(GatewayMode::Background),
                        ),
                    ],
                    st.gateway_editable && mode.enabled(),
                    cx,
                )
                .into_any_element()
            }
            Id::GatewayStatus => {
                let mut facts = column().gap_1();
                if let Some(status) = self.desktop.gateway_lifetime() {
                    for entry in status {
                        facts = facts
                            .child(fact(entry.name, entry.value))
                            .when_some(entry.detail, |block, detail| {
                                block.child(label(detail).whitespace_normal())
                            });
                    }
                } else {
                    facts = facts.child(label(if st.link_up {
                        "Waiting for the gateway’s status…"
                    } else {
                        "Gateway disconnected."
                    }));
                }
                facts.into_any_element()
            }
            Id::AttachmentQuota => {
                let quota = cfg.attachment_quota_gib;
                self.stepper(
                    i,
                    format!("{quota} GiB"),
                    (quota > 1).then(|| Change::AttachmentQuota(quota - 1)),
                    (quota < 100).then(|| Change::AttachmentQuota(quota + 1)),
                    cx,
                )
                .into_any_element()
            }
            Id::CheckApp => self
                .toggle(
                    i,
                    cfg.check_app_updates,
                    true,
                    Change::CheckAppUpdates(!cfg.check_app_updates),
                    cx,
                )
                .into_any_element(),
            Id::AppVersion => {
                extra = Some(
                    label(st.app_update.clone())
                        .whitespace_normal()
                        .into_any_element(),
                );
                let line = row()
                    .flex_wrap()
                    .gap_2()
                    .child(info_badge(format!("v{}", st.app_version)));
                let phase = self.desktop.update_detail().phase;
                let line = match phase {
                    UpdatePhase::Downloading { .. } => line.child(
                        action(eid(i, 0), Some("\u{e1b2}"), "Cancel download", true).on_click(
                            cx.listener(|d, _, _, cx| {
                                d.desktop.update_action(UpdateAction::Cancel);
                                cx.notify();
                            }),
                        ),
                    ),
                    UpdatePhase::NeedsManual { .. } => line.child(
                        action(
                            eid(i, 0),
                            Some("\u{e0b9}"),
                            "Show update instructions",
                            true,
                        )
                        .on_click(cx.listener(|d, _, w, cx| {
                            d.close_preferences(cx);
                            d.open_updates(w, cx);
                        })),
                    ),
                    UpdatePhase::Idle | UpdatePhase::Failed(_) if st.link_up && !st.app_busy => {
                        line.when_some(st.app_install, |line, version| {
                            line.child(
                                action(
                                    eid(i, 1),
                                    Some("\u{e07b}"),
                                    format!("Update to {version} and restart"),
                                    true,
                                )
                                .on_click(
                                    cx.listener(|d, _, _, cx| d.pref(Change::InstallAppUpdate, cx)),
                                ),
                            )
                        })
                        .when(st.app_checkable, |line| {
                            line.child(
                                action(eid(i, 0), Some("\u{e145}"), "Check now", true).on_click(
                                    cx.listener(|d, _, _, cx| {
                                        d.pref(Change::CheckAppUpdatesNow, cx)
                                    }),
                                ),
                            )
                        })
                        .when_some(st.app_previous, |line, version| {
                            line.child(
                                action(
                                    eid(i, 2),
                                    Some("\u{e1f5}"),
                                    format!("Go back to {version}…"),
                                    true,
                                )
                                .on_click(cx.listener(
                                    |d, _, _, cx| {
                                        d.desktop.update_action(UpdateAction::GoBack);
                                        cx.notify();
                                    },
                                )),
                            )
                        })
                    }
                    _ => line,
                };
                line.into_any_element()
            }
            Id::CheckOmp => self
                .toggle(
                    i,
                    cfg.check_updates,
                    true,
                    Change::CheckOmpUpdates(!cfg.check_updates),
                    cx,
                )
                .into_any_element(),
            Id::OmpVersion => {
                extra = Some(label(st.omp_update.clone()).into_any_element());
                let enabled = st.link_up && st.omp_found && !st.omp_checking;
                let check = action(eid(i, 0), Some("\u{e145}"), "Check now", enabled);
                row()
                    .flex_wrap()
                    .gap_2()
                    .child(info_badge(
                        match (st.link_up, st.omp_found, st.omp_version) {
                            (false, _, _) => "Gateway disconnected".to_owned(),
                            (true, false, _) => "omp not found on PATH".to_owned(),
                            (true, true, Some(v)) => format!("omp {v}"),
                            (true, true, None) => "omp".to_owned(),
                        },
                    ))
                    .child(if enabled {
                        check.on_click(
                            cx.listener(|d, _, _, cx| d.pref(Change::CheckOmpUpdatesNow, cx)),
                        )
                    } else {
                        check
                    })
                    .into_any_element()
            }
            Id::UpdateDetails => action(eid(i, 0), Some("\u{e0b9}"), "Open", true)
                .on_click(
                    cx.listener(|d, _, _, cx| d.open_full(desktop::PreferencePage::Updates, cx)),
                )
                .into_any_element(),
        };
        (control, extra)
    }

    fn chips(
        &self,
        i: usize,
        options: Vec<(&'static str, bool, Change)>,
        enabled: bool,
        cx: &Context<Self>,
    ) -> Div {
        let mut line = row().flex_wrap().gap_1();
        for (k, (text, selected, change)) in options.into_iter().enumerate() {
            let c = chip(eid(i, k), text, selected, enabled);
            line = line.child(if enabled && !selected {
                c.on_click(cx.listener(move |d, _, _, cx| d.pref(change.clone(), cx)))
            } else {
                c
            });
        }
        line
    }

    /// A switch; `next` is the change a click sends.
    fn toggle(
        &self,
        i: usize,
        on: bool,
        enabled: bool,
        next: Change,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        self.switch_at(i, 0, on, enabled, next, cx)
    }

    fn switch_at(
        &self,
        i: usize,
        k: usize,
        on: bool,
        enabled: bool,
        next: Change,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let s = switch(eid(i, k), on, enabled);
        if enabled {
            s.on_click(cx.listener(move |d, _, _, cx| d.pref(next.clone(), cx)))
        } else {
            s
        }
    }

    fn notify_toggle(
        &self,
        i: usize,
        which: NotifyToggle,
        on: bool,
        enabled: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        self.toggle(i, on, enabled, Change::Notify(which, !on), cx)
            .into_any_element()
    }

    fn glyph_button(
        &self,
        id: (&'static str, usize),
        glyph: &'static str,
        change: Option<Change>,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let b = step(id, glyph, change.is_some());
        match change {
            Some(change) => b.on_click(cx.listener(move |d, _, _, cx| d.pref(change.clone(), cx))),
            None => b,
        }
    }

    /// `[−] value [+]`; row-level resets are handled independently.
    fn stepper(
        &self,
        i: usize,
        text: String,
        dec: Option<Change>,
        inc: Option<Change>,
        cx: &Context<Self>,
    ) -> Div {
        row()
            .gap_1()
            .child(self.glyph_button(eid(i, 1), "\u{e11c}", dec, cx))
            .child(
                div()
                    .min_w(px(64.))
                    .flex()
                    .justify_center()
                    .text_color(rgb(INK))
                    .child(text),
            )
            .child(self.glyph_button(eid(i, 2), "\u{e13d}", inc, cx))
    }

    /// A custom memory limit: a switch (off stores 0) and, while on, a stepper in the range.
    fn limit(
        &self,
        i: usize,
        memory: MemoryConfig,
        limit: Limit,
        cx: &Context<Self>,
    ) -> AnyElement {
        let Limit {
            value,
            range: (lo, hi, by),
            default,
            set,
            text,
        } = limit;
        let at = move |v: u32| {
            let mut custom = memory.custom;
            set(&mut custom, v);
            Change::Memory(MemoryConfig { custom, ..memory }.normalized())
        };
        let on = value != 0;
        row()
            .gap_3()
            .child(self.switch_at(i, 0, on, true, at(if on { 0 } else { default }), cx))
            .when(on, |d| {
                d.child(self.stepper(
                    i,
                    text(value),
                    (value > lo).then(|| at(value.saturating_sub(by).max(lo))),
                    (value < hi).then(|| at((value + by).min(hi))),
                    cx,
                ))
            })
            .into_any_element()
    }

    fn theme_tile(
        &self,
        i: usize,
        k: usize,
        choice: NativeTheme,
        env: &Env<'_>,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let cfg = env.cfg;
        let p = choice.palette();
        let selected = NativeTheme::resolve(cfg.style, cfg.theme) == choice;
        let dot = |color| div().size(px(7.)).rounded_full().bg(tone(color));
        let preview = row()
            .h(rems(4.65))
            .gap_1()
            .p_1()
            .bg(tone(p.bg))
            .child(
                column()
                    .w(px(35.))
                    .h_full()
                    .p_1()
                    .gap_1()
                    .rounded_md()
                    .bg(tone(p.panel))
                    .child(div().h(px(6.)).rounded_sm().bg(tone(p.accent)))
                    .child(div().h(px(4.)).w(px(14.)).rounded_sm().bg(tone(p.weak))),
            )
            .child(
                column()
                    .flex_1()
                    .gap_1()
                    .child(
                        row()
                            .gap_1()
                            .child(dot(p.ok))
                            .child(dot(p.warn))
                            .child(dot(p.danger)),
                    )
                    .child(
                        div()
                            .rounded_md()
                            .p_1()
                            .bg(tone(p.raised))
                            .text_color(tone(p.text))
                            .text_size(rems(11. / 14.))
                            .child("Review"),
                    )
                    .child(
                        div()
                            .h(px(6.))
                            .rounded_sm()
                            .bg(tone(p.surface))
                            .border_1()
                            .border_color(tone(p.stroke)),
                    ),
            );
        column()
            .id(eid(i, k))
            .w(rems(9.3))
            .max_w_full()
            .rounded_md()
            .overflow_hidden()
            .border_1()
            .border_color(rgb(crate::chrome::CONTROL_LINE))
            .bg(rgb(PANEL))
            .when(selected, crate::chrome::chosen)
            .cursor_pointer()
            .hover(|s| s.border_color(rgb(crate::chrome::HOVER_LINE)))
            .child(preview)
            .child(
                column()
                    .px_2()
                    .py_1()
                    .gap_1()
                    .child(
                        row()
                            .justify_between()
                            .text_color(rgb(INK))
                            .text_size(rems(12. / 14.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(choice.label())
                            .when(selected, |r| {
                                r.child(crate::chrome::icon("\u{e06c}").text_color(rgb(BLUE)))
                            }),
                    )
                    .child(label(choice.kind()).text_size(rems(10. / 14.))),
            )
            .on_click(cx.listener(move |d, _, _, cx| d.pref(Change::Theme(choice), cx)))
    }
}
