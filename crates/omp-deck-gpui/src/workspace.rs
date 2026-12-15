use super::{Composer, Deck, NativeAction, chrome::*, composer::Intent};
use crate::chrome::ink as rgb;
use gpui::{prelude::*, *};

fn reader_key(
    tab: &crate::NativeTab,
) -> (
    u64,
    &deck_service::controller::SessionTarget,
    Option<&std::path::Path>,
    bool,
) {
    (tab.uid, &tab.target, tab.path.as_deref(), tab.terminal)
}

// Match the native chat measure in chat_view/style.rs. Only conversation
// content is constrained; terminal grids and fullscreen apps need every cell.
pub(super) const CHAT_WIDTH: Pixels = px(880.);

/// Constrain the reading measure, not the list's wheel/trackpad hitbox.
pub(super) fn chat_row(content: impl IntoElement) -> Div {
    column()
        .w_full()
        .items_center()
        .px_3()
        .child(column().w_full().max_w(CHAT_WIDTH).child(content))
}

pub(super) fn chat_frame() -> Div {
    panel().flex_1().py_2().bg(rgb(0x0e1724))
}

impl Deck {
    pub(super) fn finish_action(&mut self, ok: bool, cx: &mut Context<Self>) {
        let value = self
            .action_field
            .as_ref()
            .filter(|_| ok)
            .map(|f| f.read(cx).value());
        self.desktop.action_answer(value);
        if self.desktop.action_prompt().is_none() {
            self.action_field = None;
            self.request_focus = true;
        }
        cx.notify();
    }
    pub(super) fn action_panel(&mut self, w: &mut Window, cx: &mut Context<Self>) -> Div {
        let Some((title, initial, optional)) = self.desktop.action_prompt() else {
            return div();
        };
        let field = self.action_field.get_or_insert_with(|| {
            let f = cx.new(|cx| Composer::field(initial, cx));
            cx.observe(&f, |_, _, cx| cx.notify()).detach();
            f.update(cx, |e, cx| e.focus(w, cx));
            f
        });
        let valid = optional || !field.read(cx).value().trim().is_empty();
        let rename = self.desktop.renaming();
        let (glyph, action, description) = if rename {
            (
                "\u{e1f9}",
                "Rename",
                "The new title appears in tabs and session lists.",
            )
        } else if optional {
            (
                "\u{e5c0}",
                "Hand off",
                "Continue in a fresh context from a summary. Add focus instructions if needed.",
            )
        } else {
            (
                "\u{e43c}",
                "Compact",
                "What should omp keep when summarizing older turns?",
            )
        };
        div()
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgba(0x030714bb))
            .child(
                panel()
                    .w(px(570.))
                    .max_w(relative(0.9))
                    .max_h(relative(0.92))
                    .shadow_lg()
                    .p_4()
                    .gap_3()
                    .capture_action(cx.listener(move |d, edit: &crate::composer::Edit, _, cx| {
                        use crate::composer::Edit;
                        if matches!(edit, Edit::FollowUp) || rename && matches!(edit, Edit::Submit)
                        {
                            cx.stop_propagation();
                            if valid {
                                d.finish_action(true, cx);
                            }
                        }
                    }))
                    .child(
                        row()
                            .flex_shrink_0()
                            .border_b_1()
                            .border_color(rgb(LINE))
                            .pb_3()
                            .child(
                                row()
                                    .p_2()
                                    .bg(rgb(SELECT))
                                    .rounded_lg()
                                    .child(icon(glyph).text_color(rgb(BLUE)).text_size(px(18.))),
                            )
                            .child(heading(title).text_size(rems(1.12))),
                    )
                    .child(
                        column()
                            .id("action-body")
                            .overflow_y_scroll()
                            .gap_3()
                            .when_some(self.active, |p, i| {
                                let t = &self.tabs[i];
                                p.child(
                                    column()
                                        .gap_1()
                                        .p_3()
                                        .border_1()
                                        .border_color(rgb(LINE))
                                        .bg(rgb(PANEL))
                                        .rounded_lg()
                                        .child(
                                            row()
                                                .child(label("Session").w(px(66.)))
                                                .child(session_heading(&t.label).flex_1()),
                                        )
                                        .child(
                                            row().child(label("Project").w(px(66.))).child(
                                                label(t.cwd.display().to_string())
                                                    .truncate()
                                                    .flex_1()
                                                    .text_color(rgb(BLUE)),
                                            ),
                                        ),
                                )
                            })
                            .child(div().whitespace_normal().child(description))
                            .child(field.clone()),
                    )
                    .child(
                        row()
                            .flex_shrink_0()
                            .child(label(if rename {
                                "Enter to rename"
                            } else {
                                "Ctrl + Enter to continue"
                            }))
                            .child(div().flex_1())
                            .child(
                                crate::chrome::raised_button("cancel-action")
                                    .child("Cancel")
                                    .on_click(
                                        cx.listener(|d, _, _, cx| d.finish_action(false, cx)),
                                    ),
                            )
                            .child(
                                button("submit-action")
                                    .map(raised)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(action)
                                    .when(valid, |b| {
                                        b.on_click(
                                            cx.listener(|d, _, _, cx| d.finish_action(true, cx)),
                                        )
                                    })
                                    .when(!valid, |b| b.opacity(0.5)),
                            ),
                    ),
            )
    }
    // The desktop owns tab identity, restore, reattach and all gateway requests. Indices
    // here are only a projection for the current frame. Never send by index.
    pub(super) fn sync_workspace(&mut self, cx: &mut Context<Self>) {
        let next = self.desktop.changed_tabs(&self.tabs);
        let tabs = next.as_deref().unwrap_or(&self.tabs);
        if let (Some(groups), Some(running)) = (self.desktop.sessions(), self.desktop.running()) {
            self.desktop.sync_dock();
            self.sessions.publish(
                groups,
                running,
                self.desktop.pins_revision(),
                tabs,
                next.is_some(),
                &self.desktop,
            );
        }
        let active = self
            .desktop
            .active()
            .and_then(|id| tabs.iter().position(|t| t.uid == id));
        let was = self.active.map(|i| &self.tabs[i]);
        let now = active.map(|i| &tabs[i]);
        let changed = was.map(reader_key) != now.map(reader_key);
        for (uid, result) in self.desktop.take_delivery() {
            if result.is_err() && self.desktop.active() == Some(uid) {
                self.live.completion = None;
            }
            if self.inserting.remove(&uid) && result.is_ok() && self.desktop.active() == Some(uid) {
                self.request_focus = true;
                cx.notify();
            }
            if let Some(field) = self.drafts.get(&uid) {
                field.update(cx, |c, cx| c.finish(result, cx));
            }
        }
        if changed
            && let Some(tab) = was
            && !tab.terminal
        {
            self.live.deactivate();
            self.panes
                .others
                .insert(tab.uid, std::mem::take(&mut self.live));
        }
        if let Some(next) = next {
            // A restarted session or a followed file can keep the tab uid.
            // Revision numbers alone cannot identify the replacement document.
            self.panes.others.retain(|uid, _| {
                let old = self.tabs.iter().find(|t| t.uid == *uid);
                let new = next.iter().find(|t| t.uid == *uid);
                old.zip(new)
                    .is_some_and(|(a, b)| reader_key(a) == reader_key(b))
            });
            self.drafts
                .retain(|uid, _| next.iter().any(|t| t.uid == *uid));
            self.tabs = next;
        }
        self.active = active;
        if changed {
            self.picker = None;
            // A fresh session can take focus before it has an indexed path to follow.
            self.nav.dismiss();
            self.request_focus = true;
            self.live = active
                .and_then(|i| self.panes.others.remove(&self.tabs[i].uid))
                .unwrap_or_default();
            self.awaiting_open = None;
            if let Some(tab) = active.map(|i| &self.tabs[i]) {
                if let Some((path, owner)) = tab
                    .path
                    .as_deref()
                    .and_then(|path| self.nav.lookup(path).map(|(owner, _)| (path, owner)))
                {
                    if self.desktop.in_scope(&self.nav.groups[owner].path) {
                        self.nav.follow(path, cx);
                    }
                } else {
                    // Fresh sessions are absent from the index until their first prompt.
                    self.nav.follow_folder(&tab.cwd, cx);
                    self.awaiting_open.clone_from(&tab.path);
                }
            }
            self.agent_folds.clear();
        }
        self.sweep_readers(false);
        let raw = active.is_some_and(|i| {
            let tab = &self.tabs[i];
            !tab.terminal
                && !tab.exited
                && self
                    .desktop
                    .tsp(tab.uid)
                    .is_some_and(|handle| !handle.live())
        });
        let transitioned = self.raw_fallback != raw;
        if changed || transitioned {
            self.raw_fallback = raw;
            self.history_visible = false;
            self.request_focus = true;
        }
        if let Some(i) = active
            && let Some(handle) = self.desktop.tsp(self.tabs[i].uid)
        {
            self.live.sync(&handle);
            if let Some((text, at)) = &self.live.completion {
                if changed
                    || at.elapsed() > std::time::Duration::from_secs(3)
                    || self.was_modal
                    || self.live.page.is_some()
                {
                    self.live.completion = None;
                } else if !self.inserting.contains(&self.tabs[i].uid)
                    && let Some(editor) = self.live.snap.composer()
                    && editor.text() == text.trim_end()
                    && self.live.snap.holds_keys(&editor.id)
                    // Insert can be delivered before the gateway releases the input hold.
                    && self.desktop.terminal_mut(self.tabs[i].uid).is_some_and(|t| !t.input_held())
                {
                    self.live.completion = None;
                    if self
                        .live
                        .snap
                        .region("layer")
                        .is_none_or(|l| !self.live.snap.kids(l).any(|c| !c.hidden()))
                    {
                        self.omp_key(self.tabs[i].uid, "tab", None, Default::default(), false);
                    }
                }
            }
            self.desktop.focus_agent(&self.live.snap);
            let caught = match &self.live.page {
                Some(page) => desktop::catch_page(page),
                None => desktop::catch_layer(&self.live.snap),
            };
            let verdict = self.live.redirects.judge(caught, std::time::Instant::now());
            if verdict.esc {
                self.omp_escape();
            }
            if let Some(screen) = verdict.redirect
                && self.desktop.redirect_screen(screen)
            {
                self.open_models(cx);
            }
        }
        // A restored host usually has its live document already. Only start a
        // disk indexer if the pane will actually need the fallback transcript.
        if changed || transitioned || (self.reader.is_some() && self.live.ready() && !raw) {
            let fallback = self
                .active
                .map(|i| &self.tabs[i])
                .filter(|tab| !tab.terminal && !raw && !self.live.ready())
                .and_then(|tab| tab.path.clone());
            self.read_path(fallback, cx);
        }
    }

    pub(super) fn command(&mut self, action: NativeAction, cx: &mut Context<Self>) {
        self.tools = None;
        let id = match action {
            NativeAction::NeedsYou => {
                self.questions.open = true;
                cx.notify();
                return;
            }
            NativeAction::Settings => return self.open_preferences(cx),
            NativeAction::MobileAccess => {
                self.phone.open = true;
                cx.notify();
                return;
            }
            NativeAction::Palette | NativeAction::Switcher | NativeAction::Notifications => {
                return self.open_commands(action, cx);
            }
            NativeAction::Models => {
                if self.active.is_some() {
                    self.open_models(cx);
                }
                return;
            }
            NativeAction::Usage => "view.usage",
            NativeAction::Agents => "view.dashboard",
            NativeAction::Changes => "view.changes",
            NativeAction::Sessions => "view.sessions",
            NativeAction::Tree => "session.tree",
        };
        self.desktop.run_command_id(id);
        self.request_focus = true;
        cx.notify();
    }

    pub(super) fn tools_menu(
        &self,
        menu: &crate::context_menu::Popup,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        use crate::context_menu::Item;
        use NativeAction::*;
        use deck_core::theme::NativeTheme;
        #[derive(Clone, Copy)]
        enum Tool {
            Open(NativeAction),
            Command(&'static str),
            Reopen,
            Backups,
            Updates,
            Theme(NativeTheme),
            Fullscreen,
            Quit,
        }
        let mut items = vec![
            Item::new(Tool::Open(Palette), "Command palette", "search").keys("Ctrl+Shift+K"),
            Item::new(Tool::Open(Switcher), "Switch session", "search").keys("Ctrl+Shift+E"),
            Item::new(Tool::Open(Sessions), "Session library", "folder").keys("Ctrl+Shift+S"),
            Item::new(Tool::Reopen, "Reopen closed tab", "undo")
                .keys("Ctrl+Shift+T")
                .enabled(self.desktop.can_reopen()),
            Item::new(Tool::Command("app.refresh"), "Refresh sessions", "refresh"),
            Item::new(Tool::Open(Agents), "Agents", "bot")
                .keys("Ctrl+Shift+A")
                .separate(),
            Item::new(Tool::Open(Changes), "Changes", "git").keys("Ctrl+Shift+G"),
            Item::new(Tool::Open(Tree), "Session tree", "git")
                .keys("Ctrl+Shift+B")
                .enabled(self.active.is_some()),
            Item::new(Tool::Open(Models), "Model explorer", "cpu").enabled(self.active.is_some()),
            Item::new(Tool::Open(Usage), "Usage and accounts", "chart")
                .keys("Ctrl+Shift+U")
                .separate(),
            Item::new(Tool::Command("accounts.login"), "Log in to provider", "key"),
            Item::new(Tool::Open(Notifications), "Activity", "bell"),
            Item::new(Tool::Open(NeedsYou), "Needs you", "message").keys("Ctrl+Shift+I"),
            Item::new(Tool::Open(MobileAccess), "Mobile access", "phone"),
            Item::new(Tool::Backups, "Backup & sync", "upload"),
            Item::new(Tool::Updates, "Software updates", "download"),
            Item::new(Tool::Open(Settings), "Configuration studio", "settings")
                .keys("Ctrl+,")
                .separate(),
            Item::new(Tool::Command("font.larger"), "Larger terminal text", "plus")
                .keys("Ctrl+Shift++"),
            Item::new(
                Tool::Command("font.smaller"),
                "Smaller terminal text",
                "minus",
            )
            .keys("Ctrl+Shift+−"),
            Item::new(Tool::Command("font.reset"), "Reset terminal text", "undo"),
        ];
        let cfg = self.desktop.preferences();
        for theme in NativeTheme::ALL {
            let mut item = Item::new(Tool::Theme(theme), theme.label(), "palette");
            item.separator = theme == NativeTheme::ALL[0];
            if theme == NativeTheme::resolve(cfg.style, cfg.theme) {
                item = item.keys("Current");
            }
            items.push(item);
        }
        items.push(
            Item::new(
                Tool::Fullscreen,
                if window.is_fullscreen() {
                    "Leave fullscreen"
                } else {
                    "Fullscreen"
                },
                "maximize",
            )
            .separate(),
        );
        items.push(Item::new(Tool::Quit, "Quit OmpDeck", "close"));
        menu.render("Tools", items, window, cx, |d, tool, w, cx| {
            if let Some(menu) = d.tools.take() {
                menu.restore_focus(w, cx);
            }
            match tool {
                Some(Tool::Open(a)) => d.command(a, cx),
                Some(Tool::Command(id)) => d.desktop.run_command_id(id),
                Some(Tool::Reopen) => d.desktop.reopen(),
                Some(Tool::Backups) => d.preferences_page(desktop::PreferencePage::Backup, cx),
                Some(Tool::Updates) => d.open_updates(w, cx),
                Some(Tool::Theme(theme)) => d
                    .desktop
                    .change_preference(desktop::PreferenceChange::Theme(theme)),
                Some(Tool::Fullscreen) => w.toggle_fullscreen(),
                Some(Tool::Quit) => d.request_close(cx),
                None => {}
            }
            cx.notify();
        })
    }

    pub(super) fn conversation(
        &mut self,
        window: &mut Window,
        width: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut body = panel()
            .flex_1()
            .bg(rgb(0x0e1724))
            .when(!self.desktop.preferences().separated_panels, |p| {
                p.rounded_none()
            });
        let Some(i) = self.active else {
            return self.welcome(cx);
        };
        let tab = &self.tabs[i];
        if self.raw_fallback && tab.path.is_some() {
            body = body.child(
                row()
                    .px_2()
                    .flex_none()
                    .child(
                        label(if self.history_visible {
                            "Saved conversation"
                        } else {
                            "Chat unavailable · terminal active"
                        })
                        .flex_1()
                        .truncate(),
                    )
                    .child(
                        crate::chrome::raised_button("compatibility-view")
                            .child(if self.history_visible {
                                "Terminal"
                            } else {
                                "History"
                            })
                            .on_click(cx.listener(|d, _, w, cx| {
                                d.history_visible = !d.history_visible;
                                let path = d
                                    .active
                                    .filter(|_| d.history_visible)
                                    .and_then(|i| d.tabs[i].path.clone());
                                d.read_path(path, cx);
                                if d.history_visible {
                                    d.workspace_focus.focus(w, cx);
                                    if let Some(uid) = d.desktop.active() {
                                        d.terminal.blur(uid, &mut d.desktop, w);
                                    }
                                }
                                d.request_focus = !d.history_visible;
                                cx.notify();
                            })),
                    ),
            );
            if self.history_visible {
                if let Some(term) = self.desktop.terminal_mut(tab.uid) {
                    term.set_focused(false);
                }
                return body.child(self.transcript(cx));
            }
        }
        if tab.terminal || self.raw_fallback {
            let font_size = self.desktop.terminal_size();
            if let Some(term) = self.desktop.terminal_mut(tab.uid) {
                body = body.child(self.terminal.view(
                    term,
                    tab.uid,
                    font_size,
                    std::mem::take(&mut self.request_focus),
                    window,
                    cx,
                ));
            }
            return body;
        }
        if !tab.exited && self.live.page.is_some() {
            return body.child(self.omp_screen(width, window, cx));
        }
        let mut body = column().flex_1().w_full();
        if self.live.ready() {
            body = body.child(self.live.view_active(
                tab.uid,
                self.questions.replacement(&self.live.snap),
                cx,
            ));
        } else if self.reader.is_some() {
            body = body.child(self.transcript(cx));
        } else {
            body = body.child(
                column()
                    .flex_1()
                    .justify_center()
                    .items_center()
                    .child(label(if tab.exited {
                        "Process exited"
                    } else {
                        "Connecting to session…"
                    })),
            );
        }
        if tab.exited {
            return chat_frame().child(
                body.child(
                    row()
                        .border_t_1()
                        .border_color(rgb(LINE))
                        .py_3()
                        .child(icon("\u{e083}").text_color(rgb(MUTED)))
                        .child(label("Process exited · close the tab to detach")),
                ),
            );
        }
        let uid = tab.uid;
        if self.needs_omp_controls() {
            return chat_frame().child(
                body.child(
                    self.omp_screen(width, window, cx)
                        .w_full()
                        .max_w(CHAT_WIDTH)
                        .self_center(),
                ),
            );
        }
        if self.live.remote_focus.take().is_some() {
            self.request_focus = true;
        }
        body = body.child(self.omp_dock(cx).w_full().max_w(CHAT_WIDTH).self_center());
        let actions = self.session_actions(false, self.was_modal, cx);
        let editor = self.drafts.entry(uid).or_insert_with(|| {
            Self::new_editor(uid, self.desktop.prompt_history_path(), window, cx)
        });
        let connected = self.desktop.connected();
        let bar = self.desktop.bar();
        let actions = editor.update(cx, |c, cx| {
            c.configure(
                tab.busy,
                connected,
                tab.model.as_deref().or(bar.model_selector.as_deref()),
                tab.thinking.as_deref().or(bar.level.as_deref()),
                cx,
            );
            c.bind_actions(actions)
        });
        if std::mem::take(&mut self.request_focus) {
            editor.update(cx, |e, cx| e.focus(window, cx));
        }
        self.chat_input(uid, width, actions, body, cx)
    }

    fn new_editor(
        uid: u64,
        history: std::path::PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<Composer> {
        let field = cx.new(|cx| Composer::session(history, window, cx));
        cx.subscribe(&field, move |d, field, intent: &Intent, cx| match intent {
            Intent::Models => d.command(NativeAction::Models, cx),
            Intent::NativeKey { key, mods } => d.local_composer_key(uid, key, *mods, cx),
            Intent::Complete(text) => {
                d.live.completion = Some((text.clone(), std::time::Instant::now()))
            }
            Intent::Submit(cmd) => {
                if let Some(models) = d.desktop.local_screen(uid, cmd) {
                    field.update(cx, |c, cx| c.finish(Ok(()), cx));
                    if models {
                        d.open_models(cx);
                    }
                    cx.notify();
                    return;
                }
                let result = d
                    .active
                    .map(|i| &d.tabs[i])
                    .filter(|t| t.uid == uid)
                    .ok_or_else(|| "Session changed. Your draft was kept.".to_owned())
                    .and_then(|tab| d.desktop.submit(uid, &tab.target, cmd.clone()));
                if let Err(error) = result {
                    d.live.completion = None;
                    field.update(cx, |c, cx| c.finish(Err(error), cx));
                } else if matches!(
                    cmd,
                    deck_service::controller::Command::Compose {
                        mode: deck_service::inject::ComposeMode::Insert,
                        ..
                    }
                ) {
                    d.inserting.insert(uid);
                }
                cx.notify();
            }
        })
        .detach();
        field
    }

    pub(super) fn drop_paths(
        &mut self,
        uid: u64,
        paths: &ExternalPaths,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.was_modal || self.menu.is_some() || paths.paths().is_empty() {
            return;
        }
        let Some(tab) = self.tabs.iter().find(|tab| tab.uid == uid) else {
            return;
        };
        if !self.desktop.drop_target(uid, &tab.target) {
            return;
        }
        let raw = tab.terminal || (!tab.exited && self.desktop.tsp(uid).is_some_and(|t| !t.live()));
        if !raw {
            let reader = if self.desktop.active() == Some(uid) {
                Some(&self.live)
            } else {
                self.panes.others.get(&uid)
            };
            if reader.is_none_or(|r| r.interactive()) {
                return;
            }
        }
        self.desktop.activate(uid);
        if raw {
            if let Some(term) = self.desktop.terminal_mut(uid) {
                term.paste_dropped(paths.paths().iter().map(|p| p.as_path()));
            }
        } else {
            let text =
                deck_term::input::encode_dropped_paths(paths.paths().iter().map(|p| p.as_path()));
            let editor = self.drafts.entry(uid).or_insert_with(|| {
                Self::new_editor(uid, self.desktop.prompt_history_path(), window, cx)
            });
            editor.update(cx, |e, cx| e.insert_paths(&text, window, cx));
        }
        self.request_focus = true;
        cx.notify();
    }

    fn chat_input(
        &self,
        uid: u64,
        width: Pixels,
        actions: Option<crate::controls::DockActions>,
        body: Div,
        cx: &Context<Self>,
    ) -> Div {
        let editor = &self.drafts[&uid];
        // Keep the input centered under the transcript. The button belongs to
        // the pane, outside the editor's scroll clip and its keyboard context.
        let footer = column()
            .relative()
            .flex_shrink_0()
            .max_h(relative(0.78))
            .pt_2()
            .pb(px(2.))
            .when(actions.is_some(), |footer| {
                let gutter = px(50.);
                footer
                    .pr(gutter)
                    .pl(gutter.min(((width - CHAT_WIDTH) * 0.5).max(px(0.))))
            })
            .child(
                column()
                    .id(("chat-input", uid))
                    .w_full()
                    .max_w(CHAT_WIDTH)
                    .self_center()
                    .overflow_y_scroll()
                    .child(editor.clone()),
            )
            .when_some(actions, |footer, actions| {
                footer.child(
                    div()
                        .absolute()
                        .right(px(7.))
                        .bottom(px(10.))
                        .child(actions),
                )
            });
        let transcript = body
            .id(("drop-paths", uid))
            .drag_over::<ExternalPaths>(|style, _, _, _| style.bg(rgb(BLUE).alpha(0.10)))
            .on_drop(cx.listener(move |deck, paths: &ExternalPaths, w, cx| {
                deck.drop_paths(uid, paths, w, cx);
            }));
        chat_frame().child(transcript).child(footer)
    }
}
