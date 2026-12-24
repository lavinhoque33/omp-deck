//! Component-level update presentation. The desktop still owns all checks, installation and restart.
use crate::{
    Deck,
    chrome::{ink as rgb, *},
    context_menu::Item,
    inventory::{DANGER, pill},
};
use desktop::{
    PreferencePage, UpdateAction as Action, UpdatePhase as Phase,
    updates::{self, CheckState},
};
use gpui::{prelude::*, *};

pub(super) struct Center {
    pub focus: FocusHandle,
    folded: [bool; 3],
}

fn focusable(button: Stateful<Div>) -> Stateful<Div> {
    button
        .role(Role::Button)
        .tab_index(0)
        .focus_visible(|s| s.border_color(rgb(BLUE)))
}

fn key(name: impl Into<SharedString>, primary: bool) -> Stateful<Div> {
    let name = name.into();
    let key = if primary {
        accent_button(name.clone())
            .role(Role::Button)
            .tab_index(0)
            .focus_visible(|s| s.border_color(rgb(INK)))
    } else {
        focusable(raised_button(name.clone()))
    };
    key.child(name).text_size(rems(0.86)).flex_shrink_0()
}

#[derive(Clone)]
pub(super) enum UpdatePick {
    Command(&'static str),
    App(Action),
    Manager,
}

struct OmpChoice {
    title: &'static str,
    glyph: &'static str,
    command: &'static str,
    primary: bool,
}

fn note(text: impl Into<SharedString>, tone: u32) -> Div {
    label(text)
        .text_color(rgb(tone))
        .whitespace_normal()
        .line_height(rems(1.25))
        .flex_shrink_0()
}

struct Component<'a> {
    name: &'static str,
    installed: &'a str,
    available: Option<&'a str>,
    status: &'a str,
    tone: u32,
    busy: bool,
}

impl Center {
    pub fn new(cx: &Context<Deck>) -> Self {
        Self {
            focus: cx.focus_handle(),
            folded: [false; 3],
        }
    }

    fn card(
        &self,
        index: usize,
        data: Component<'_>,
        cx: &Context<Deck>,
        body: impl FnOnce() -> Div,
    ) -> Div {
        let folded = self.folded[index];
        let header = focusable(button(("component", index)))
            .w_full()
            .rounded_none()
            .p_3()
            .gap_2()
            .flex_wrap()
            .child(icon(if folded { "\u{e06f}" } else { "\u{e06d}" }))
            .child(heading(data.name).text_color(rgb(INK)))
            .child(pill(data.installed.to_owned(), MUTED))
            .when_some(data.available, |r, v| {
                r.child(label("→")).child(pill(v.to_owned(), BLUE))
            })
            .child(div().flex_1())
            .when(data.busy, |r| r.child(busy_ring()))
            .child(pill(data.status.to_owned(), data.tone))
            .on_click(cx.listener(move |d, _, _, cx| {
                if let Some(center) = &mut d.updates {
                    center.folded[index] = !folded;
                    cx.notify();
                }
            }));
        panel()
            .flex_shrink_0()
            .overflow_hidden()
            .border_color(if data.busy { rgb(BLUE) } else { rgb(LINE) })
            .child(header)
            .when(!folded, |c| {
                c.child(
                    body()
                        .border_t_1()
                        .border_color(rgb(LINE))
                        .p_3()
                        .gap_2()
                        .flex_shrink_0(),
                )
            })
    }
}

impl Deck {
    pub(super) fn open_updates(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let center = Center::new(cx);
        center.focus.focus(window, cx);
        self.updates = Some(center);
        cx.notify();
    }

    fn omp_choices(&self, installed: bool, checking: bool) -> impl Iterator<Item = OmpChoice> {
        let (title, command) = if self.desktop.canary() {
            ("Switch to stable channel…", "omp.stable")
        } else {
            ("Switch to canary channel…", "omp.canary")
        };
        [
            (!installed).then_some(OmpChoice {
                title: "Install omp",
                glyph: "download",
                command: "omp.install",
                primary: true,
            }),
            installed.then_some(OmpChoice {
                title: if checking {
                    "Checking for omp updates…"
                } else {
                    "Check for omp updates"
                },
                glyph: "refresh",
                command: "omp.check",
                primary: false,
            }),
            installed.then_some(OmpChoice {
                title: "Update omp",
                glyph: "download",
                command: "omp.update",
                primary: true,
            }),
            installed.then_some(OmpChoice {
                title: "Update plugins",
                glyph: "package",
                command: "omp.update_plugins",
                primary: false,
            }),
            installed.then_some(OmpChoice {
                title,
                glyph: "rocket",
                command,
                primary: false,
            }),
        ]
        .into_iter()
        .flatten()
    }

    pub(super) fn update_menu_items<A>(&self, pick: impl Fn(UpdatePick) -> A) -> Vec<Item<A>> {
        let st = self.desktop.preference_status();
        let card = self.desktop.update_detail();
        let app = |action, title, glyph| Item::new(pick(UpdatePick::App(action)), title, glyph);
        let mut items = Vec::with_capacity(10);
        let offline = "The gateway is not connected";
        let omp_blocked = if !st.link_up {
            Some(offline)
        } else if st.omp_found && st.omp_checking {
            Some("An omp update check is already running")
        } else {
            None
        };
        for choice in self.omp_choices(st.omp_found, st.omp_checking) {
            let mut item = Item::new(
                pick(UpdatePick::Command(choice.command)),
                choice.title,
                choice.glyph,
            );
            if let Some(why) = omp_blocked {
                item = item.disabled(why);
            }
            if items.is_empty() {
                item = item.section("omp");
            }
            items.push(item);
        }
        let app_blocked: Option<SharedString> = if !st.link_up {
            Some(offline.into())
        } else if st.app_busy {
            Some("An OmpDeck update or check is already running".into())
        } else if matches!(card.phase, Phase::NeedsManual { .. }) {
            Some("Finish installing the downloaded update first".into())
        } else {
            card.kind.and_then(updates::cannot_update).map(Into::into)
        };
        let check = app(Action::Check, "Check for OmpDeck updates", "refresh").section("OmpDeck");
        items.push(
            if st.app_checkable && matches!(card.phase, Phase::Idle | Phase::Failed(_)) {
                check
            } else {
                check.disabled(app_blocked.clone().unwrap_or_else(|| {
                    "Waiting for the gateway to report how OmpDeck was installed".into()
                }))
            },
        );
        match card.phase {
            Phase::Downloading { .. } => {
                items.push(app(Action::Cancel, "Cancel download", "close"))
            }
            Phase::NeedsManual { command } => {
                items.push(app(
                    Action::CopyCommand(command.clone()),
                    "Copy install command",
                    "copy",
                ));
            }
            _ => {
                let install = app(Action::Install, "Update and restart", "download");
                items.push(if st.app_install.is_some() {
                    install
                } else {
                    install.disabled(app_blocked.unwrap_or_else(|| {
                        "No newer OmpDeck version is known; check for updates first".into()
                    }))
                });
            }
        }
        if let Some(release) = card.available {
            items.push(app(
                Action::OpenPage(release.page_url.clone()),
                "Release notes",
                "external-link",
            ));
            if !st.app_busy && matches!(card.phase, Phase::Idle | Phase::Failed(_)) {
                items.push(app(
                    Action::Skip(release.version.clone()),
                    "Skip this version",
                    "close",
                ));
            }
        }
        if let Some(version) = st.app_previous {
            items.push(Item::new(
                pick(UpdatePick::App(Action::GoBack)),
                format!("Go back to {version}…"),
                "history",
            ));
        }
        items.push(
            Item::new(
                pick(UpdatePick::Manager),
                "Open update manager…",
                "settings",
            )
            .separate(),
        );
        items
    }

    fn run_update_command(&mut self, id: &'static str) {
        self.desktop.run_command_id(id);
        // Show the session running the update, or the channel-switch confirmation.
        if id.starts_with("omp.") && id != "omp.check" {
            self.updates = None;
            self.request_focus = true;
        }
    }

    fn update_action(&mut self, action: Action) {
        if action == Action::GoBack {
            // Its confirmation takes the place of this window.
            self.updates = None;
            self.request_focus = true;
        }
        self.desktop.update_action(action);
    }

    pub(super) fn apply_update_pick(
        &mut self,
        pick: UpdatePick,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match pick {
            UpdatePick::Command(id) => self.run_update_command(id),
            UpdatePick::App(action) => self.update_action(action),
            UpdatePick::Manager => self.open_updates(window, cx),
        }
    }

    pub(super) fn updates_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = &event.keystroke;
        match key.key.as_str() {
            "escape" => {
                self.updates = None;
                self.request_focus = true;
                cx.notify();
            }
            "tab" if !key.modifiers.control && !key.modifiers.alt && !key.modifiers.platform => {
                if key.modifiers.shift {
                    window.focus_prev(cx);
                } else {
                    window.focus_next(cx);
                }
            }
            "enter" | "space" => return,
            _ => {}
        }
        cx.stop_propagation();
    }

    pub(super) fn update_panel(&self, cx: &Context<Self>) -> Div {
        let Some(center) = &self.updates else {
            return div();
        };
        let st = self.desktop.preference_status();
        let card = self.desktop.update_detail();
        let has_omp = st.omp_found;
        let has_relay = card.relay.is_some();
        let app_checkable = st.app_checkable;
        let action = |name: &str, a: Action, primary| {
            key(name.to_owned(), primary).on_click(cx.listener(move |d, _, _, cx| {
                d.update_action(a.clone());
                cx.notify();
            }))
        };
        let run = |name, id: &'static str, primary| {
            key(name, primary).on_click(cx.listener(move |d, _, _, cx| {
                d.run_update_command(id);
                cx.notify();
            }))
        };
        let checking = matches!(card.state, CheckState::Checking);
        let reason = card.kind.and_then(updates::cannot_update);
        let (state, tone) = match card.phase {
            Phase::Downloading { .. } => ("Downloading", BLUE),
            Phase::Applying => ("Installing", BLUE),
            Phase::Restarting => ("Restarting", TEAL),
            Phase::Failed(_) if card.going_back => ("Going back failed", DANGER),
            Phase::Failed(_) => ("Install failed", DANGER),
            Phase::NeedsManual { .. } => ("Action needed", GOLD),
            Phase::Idle => match card.state {
                CheckState::Checking => ("Checking", BLUE),
                CheckState::Error(_) => ("Check failed", DANGER),
                CheckState::Unknown if reason.is_some() => ("Manual update", GOLD),
                CheckState::Unknown => ("Not checked", MUTED),
                CheckState::Available(_) => ("Update available", BLUE),
                CheckState::UpToDate => ("Up to date", TEAL),
            },
        };
        let app = center.card(0, Component {name:"OmpDeck", installed:st.app_version, available:card.available.map(|r| r.version.as_str()), status:state,tone,busy:st.app_busy},cx, || {
            let mut content = column();
            let mut actions = row().flex_wrap();
            match card.phase {
                Phase::Downloading {done,total} => {
                    let percent = updates::percent(*done,*total);
                    let size = updates::mib(*done);
                    content = content.child(row().child(note(total.filter(|&n| n>0).map_or_else(||format!("{size} downloaded"), |n|format!("{size} / {}",updates::mib(n))), INK))
                        .child(div().flex_1()).when_some(percent, |r,p| r.child(heading(format!("{p}%")))))
                        .when_some(percent, |c,p| c.child(div().w_full().h(px(6.)).rounded_full().bg(rgb(LINE))
                            .child(div().h_full().rounded_full().w(relative(p as f32/100.)).bg(rgb(BLUE)))));
                    actions = actions.child(action("Cancel download", Action::Cancel,false));
                }
                Phase::Applying => content = content.child(note(if card.kind.is_some_and(updates::is_package) { "Waiting for the system installer. Approve its password prompt to continue." } else { "Installing verified files. OmpDeck will restart automatically." },BLUE)),
                Phase::Restarting => content = content.child(note("Restarting OmpDeck and reconnecting to your sessions…",TEAL)),
                Phase::NeedsManual {command} => {
                    content = content.child(note(if card.going_back { "Run this command to finish going back to the previous version:" } else { "Run this command to finish installing the downloaded update:" },GOLD))
                        .child(div().rounded_md().bg(rgb(SELECT)).p_2().font_family("JetBrains Mono").text_size(px(12.)).child(command.clone()));
                    actions = actions.child(action("Copy command", Action::CopyCommand(command.clone()),true));
                }
                Phase::Idle | Phase::Failed(_) => {
                    if let Phase::Failed(error) = card.phase { content = content.child(note(error.clone(),DANGER)); }
                    if let CheckState::Error(error) = card.state
                        && !matches!(card.phase, Phase::Failed(message) if message == error)
                    {
                        content = content.child(note(error.clone(), DANGER));
                    }
                    if let Some(why) = reason { content = content.child(note(why,MUTED)); }
                    else if st.app_install.is_some() {
                        content = content.child(note("Updates the desktop, gateway and session host. OmpDeck restarts and restores your open tabs.",INK));
                        if st.link_up && !st.app_busy { actions = actions.child(action("Update and restart",Action::Install,true)); }
                    } else { content = content.child(note("Desktop, gateway and session host · See Health for running component versions.",MUTED)); }
                    if app_checkable { actions = actions.child(action("Check now",Action::Check,false)); }
                    if let Some(version) = st.app_previous {
                        content = content.child(note(format!("OmpDeck {version}, the version from before the last update, is kept on this computer."), MUTED));
                        actions = actions.child(action(&format!("Go back to {version}…"), Action::GoBack, false));
                    }
                }
            }
            if let Some(release) = card.available {
                actions = actions.child(action("Release notes ↗", Action::OpenPage(release.page_url.clone()),false));
                if !st.app_busy && matches!(card.phase,Phase::Idle|Phase::Failed(_)) {
                    actions = actions.child(action("Skip this version",Action::Skip(release.version.clone()),false));
                }
            }
            content.child(actions)
        });
        let latest = self.desktop.available_omp();
        let (omp_state, color) = if !st.link_up {
            ("Offline", MUTED)
        } else if !st.omp_found {
            ("Not installed", GOLD)
        } else if st.omp_checking {
            ("Checking", BLUE)
        } else if latest.is_some() {
            ("Update available", BLUE)
        } else if self.desktop.canary() {
            ("Canary", GOLD)
        } else {
            ("Stable", TEAL)
        };
        let omp = center.card(1, Component {name:"omp",installed:st.omp_version.unwrap_or("Unknown version"),available:latest,status:omp_state,tone:color,busy:st.omp_checking},cx, || {
            let content = if st.omp_found {
                column().child(note(st.omp_update, INK))
                    .child(note("Running sessions keep their current version until you restart them. Plugins update separately.", MUTED))
            } else {
                column().child(note("Install omp to start local sessions.", MUTED))
            };
            content.when(st.link_up && (!st.omp_found || !st.omp_checking), |c| {
                c.child(row().flex_wrap().children(self.omp_choices(st.omp_found, st.omp_checking)
                    .map(|choice| run(choice.title, choice.command, choice.primary))))
            })
        });
        let mut body = column()
            .id("update-body")
            .gap_3()
            .map(crate::scrollbar::vertical)
            .p_4()
            .when(!st.link_up, |c| {
                c.child(note(
                    "Gateway disconnected. Reconnect before checking or installing updates.",
                    GOLD,
                ))
            })
            .child(app)
            .child(omp);
        if let Some(relay) = card.relay {
            let busy = card.relay_request || updates::relay_busy(relay);
            let progress = relay.update.as_ref().and_then(updates::relay_state_text);
            let (state, tone) = if busy {
                ("Updating", BLUE)
            } else if relay.error.is_some()
                || relay.update.as_ref().is_some_and(|u| {
                    matches!(
                        u.state,
                        deck_service::gateway::protocol::RelayUpdateState::Failed
                    )
                })
            {
                ("Check relay", DANGER)
            } else if relay.latest.is_some() {
                ("Update available", BLUE)
            } else if relay.version.is_none() {
                ("Not checked", MUTED)
            } else {
                ("Up to date", TEAL)
            };
            body = body.child(center.card(2, Component {name:"Mobile relay",installed:relay.version.as_deref().unwrap_or("Unknown version"),available:relay.latest.as_deref(),status:state,tone,busy},cx, || {
                let mut block = column().child(note(format!("{} · Checked {}",relay.url,self.desktop.relay_checked().unwrap_or_default()), MUTED));
                if let Some((text, error)) = progress {
                    block = block.child(note(text,tone)).when_some(error, |c,e| c.child(note(e.to_owned(),DANGER)));
                }
                if let Some(error) = &relay.error { block = block.child(note(error.clone(),DANGER)); }
                let can_install = self.desktop.relay_update_blocked().is_none();
                if can_install { block = block.child(note("Restarting the relay briefly disconnects devices. They reconnect automatically.",GOLD)); }
                else if !relay.remote_update && relay.version.is_some() { block = block.child(note("Remote updates are disabled. Update the relay on its host or configure the relay updater there.",GOLD)); }
                block.when(!busy && !checking && st.link_up, |c| c.child(row().flex_wrap()
                    .when(can_install, |r| r.child(run("Update relay and restart","relay.update",true)))
                    .child(key("Refresh relay",false).on_click(cx.listener(|d,_,_,cx| {d.desktop.refresh_relay(); cx.notify();})))))
            }));
        }
        let header = row()
            .flex_wrap()
            .p_4()
            .flex_shrink_0()
            .border_b_1()
            .border_color(rgb(LINE))
            .child(icon("\u{e1f5}").text_color(rgb(BLUE)))
            .child(heading("Software updates").flex_1())
            .child(key("Health", false).on_click(cx.listener(|d, _, _, cx| {
                d.updates = None;
                d.preferences_page(PreferencePage::Health, cx);
            })))
            .when(
                st.link_up
                    && !st.app_busy
                    && !st.omp_checking
                    && !card.relay_request
                    && !card.relay.is_some_and(updates::relay_busy)
                    && (has_omp || has_relay || app_checkable),
                |h| {
                    h.child(
                        key("Check all", false).on_click(cx.listener(move |d, _, _, cx| {
                            if has_omp {
                                d.desktop.run_command_id("omp.check");
                            }
                            if has_relay {
                                // The gateway's relay probe checks both releases, including on dev builds.
                                d.desktop.refresh_relay();
                            } else if app_checkable {
                                d.desktop.update_action(Action::Check);
                            }
                            cx.notify();
                        })),
                    )
                },
            )
            .child(
                focusable(danger_button("Close"))
                    .text_size(rems(0.86))
                    .child("Close")
                    .on_click(cx.listener(|d, _, _, cx| {
                        d.updates = None;
                        d.request_focus = true;
                        cx.notify();
                    })),
            );
        div()
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .bg(black().alpha(0.68))
            .child(
                panel()
                    .id("software-updates")
                    .w(rems(55.7))
                    .max_w(relative(0.94))
                    .max_h(relative(0.92))
                    .track_focus(&center.focus)
                    .tab_group()
                    .tab_stop(false)
                    .shadow_lg()
                    .child(header)
                    .child(body),
            )
    }
}
