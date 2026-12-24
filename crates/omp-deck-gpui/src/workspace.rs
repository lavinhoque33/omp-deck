use super::{
    Composer, Deck, NativeAction,
    chrome::*,
    composer::{DraftKey, Handoff, Intent, PasteHandoff},
};
use crate::chrome::ink as rgb;
use desktop::{
    chat_events,
    snap::{CANCEL_COMPACTION, SNode, Snap},
};
use gpui::{prelude::*, *};

pub(super) fn pending_compaction(snap: &Snap) -> Option<&SNode> {
    snap.find(snap.region("dock")?, &SNode::queues_compaction)
}

fn compaction_label(snap: &Snap, node: &SNode) -> String {
    if let Some(what) = node.compaction_mark() {
        return what.to_owned();
    }
    let mut text = String::new();
    for part in snap
        .kids(node)
        .filter(|part| !part.hidden() && part.kind == "text")
    {
        if !part.text().is_empty() {
            if !text.is_empty() {
                text.push(' ');
            }
            text.push_str(part.text());
        } else {
            for span in part.arr("spans") {
                if let Some(value) = span.get("t").and_then(|value| value.as_str()) {
                    text.push_str(value);
                }
            }
        }
    }
    if text.is_empty() {
        text.push_str(node.str("title").unwrap_or_default());
    }
    text
}

fn completion_layer(n: &SNode) -> bool {
    matches!(n.role(), "omp.autocomplete" | "omp.mention-picker")
}

fn text_draft(snap: &Snap, autocomplete: bool) -> Option<&SNode> {
    let editor = snap.composer()?;
    (editor.flag("sendable")
        && !editor.hidden()
        && !editor.flag("disabled")
        && !editor.flag("readonly")
        && !crate::omp_screen::secret(editor)
        && snap.holds_keys(&editor.id)
        && !snap.ask_pending()
        && chat_events::viewing(snap).is_none()
        && snap.region("layer").is_none_or(|layer| {
            snap.kids(layer).all(|n| {
                n.hidden()
                    || matches!(n.kind.as_str(), "toast" | "spacer")
                    || (autocomplete && completion_layer(n))
            })
        }))
    .then_some(editor)
}

fn same_draft(old: &crate::NativeTab, new: &crate::NativeTab) -> bool {
    match (&old.path, &new.path) {
        (Some(a), Some(b)) => a == b,
        (None, Some(_)) | (None, None) => {
            old.target.key == new.target.key
                && old.target.epoch == new.target.epoch
                && (old.target.generation == new.target.generation
                    || (new.path.is_some()
                        && old.target.generation.checked_add(1) == Some(new.target.generation)))
        }
        _ => false,
    }
}

/// Text put into a session's message by something other than typing.
pub(crate) enum Insert {
    /// Escaped paths.
    Paths(String),
    /// Whole lines, the last one ended. Omp reads them as a paste, by its rules for secrets and
    /// long text.
    Lines(String),
}

impl Insert {
    /// The text that takes the place of `selection` in `draft`.
    pub(crate) fn fit(&self, draft: &str, selection: std::ops::Range<usize>) -> String {
        let (before, after) = (&draft[..selection.start], &draft[selection.end..]);
        let (start, text, end) = match self {
            // A drop inserts a path token, not a keystroke. Don't join adjacent words
            // or two consecutive drops into a single path.
            Self::Paths(paths) => {
                let adjacent = |c: char| {
                    c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '/' | '\\' | '\'' | '"')
                };
                let space = |apart| if apart { " " } else { "" };
                (
                    space(before.ends_with(adjacent)),
                    paths,
                    space(after.starts_with(adjacent)),
                )
            }
            Self::Lines(lines) => {
                let joined = !before.is_empty() && !before.ends_with('\n');
                (if joined { "\n" } else { "" }, lines, "")
            }
        };
        [start, text, end].concat()
    }
}

fn replace_editor(snap: &Snap, node: &SNode, text: &str, cursor: usize) -> deck_tsp::wire::Event {
    let length = node.text().encode_utf16().count() as u32;
    chat_events::edit(&snap.sf, &node.id, 0, length, text, cursor as u32, length)
}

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

// Keep chat prose at a readable measure. Only conversation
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
                            .map(crate::scrollbar::vertical)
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
                                crate::chrome::neutral_button("cancel-action")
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
            if self.inserting.remove(&uid) && result.is_ok() && self.desktop.active() == Some(uid) {
                self.request_focus = true;
                cx.notify();
            }
            if let Some(field) = self
                .drafts
                .values()
                .chain(self.detached_drafts.values())
                .find(|field| field.read(cx).delivery_uid == Some(uid))
            {
                field.update(cx, |c, cx| c.finish(result, cx));
            }
        }
        if changed
            && let Some(tab) = was
            && let Some(field) = self.drafts.get(&tab.uid)
        {
            field.update(cx, |composer, _| composer.suspend_handoff());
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
            self.drafts.retain(|uid, field| {
                let old = self.tabs.iter().find(|t| t.uid == *uid);
                let new = next.iter().find(|t| t.uid == *uid);
                if let Some((old, new)) = old.zip(new).filter(|(old, new)| same_draft(old, new)) {
                    if old.path.is_none()
                        && new.path.is_some()
                        && let Some(key) = DraftKey::for_tab(new)
                    {
                        field.update(cx, |composer, cx| composer.promote_draft(key, cx));
                    }
                    return true;
                }
                if let Some(key) = field.read(cx).draft_key().cloned()
                    && field.read(cx).retain_draft()
                {
                    field.update(cx, |composer, cx| composer.prepare_detach(cx));
                    self.detached_drafts.insert(key, field.clone());
                }
                false
            });
            self.detached_drafts
                .retain(|_, field| field.read(cx).retain_draft());
            self.tabs = next;
        }
        if self.detached_drafts.len() > 16 {
            let mut discard = self.detached_drafts.len() - 16;
            self.detached_drafts.retain(|_, field| {
                if discard > 0 && field.read(cx).can_evict_detached() {
                    discard -= 1;
                    return false;
                }
                true
            });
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
            self.agent_list.reset(cx);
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
            self.live.sync(
                &handle,
                self.desktop.preferences().fold_work,
                &self.tabs[i].cwd,
            );
            self.sync_handoff(self.tabs[i].uid, cx);
            self.desktop.focus_agent(&self.live.snap);
            let caught = match &self.live.page {
                Some(page) => desktop::catch_page(page),
                None => desktop::catch_layer(&self.live.snap),
            };
            let verdict = self.live.redirects.judge(caught, std::time::Instant::now());
            self.omp_redirect(verdict.hide, verdict.esc);
            self.flush_omp_dismissal();
            if let Some(screen) = verdict.redirect
                && self.desktop.redirect_screen(screen)
            {
                self.open_models(cx);
            }
        }
        self.reach_step();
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
        let behind = match action {
            NativeAction::Changes => self.desktop.changes().is_some(),
            NativeAction::Browser => self.desktop.browser().is_some(),
            NativeAction::Files => self.desktop.files().is_some(),
            _ => false,
        };
        // Already open behind the recorded review: closing that one shows it.
        if behind && self.recorded_on_screen() {
            self.close_recorded(cx);
            return;
        }
        let id = match action {
            NativeAction::NeedsYou => {
                self.questions.open = true;
                cx.notify();
                return;
            }
            NativeAction::NextWaiting => {
                // The question of a session that comes on screen opens with it.
                if let Some(open) = self.desktop.next_waiting() {
                    self.questions.open = open;
                    self.request_focus = true;
                }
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
            NativeAction::Shell => return self.toggle_shell(cx),
            NativeAction::Changes => "view.changes",
            NativeAction::Browser => "view.browser",
            NativeAction::Files => "files.search",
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
        use crate::{
            context_menu::{Item, Row},
            updates::UpdatePick,
        };
        use NativeAction::*;
        #[derive(Clone)]
        enum Tool {
            Open(NativeAction),
            Command(&'static str),
            Reopen,
            Backups,
            Update(UpdatePick),
            ResizeFont(i8),
            Fullscreen,
            Quit,
        }
        let rows = [
            Item::new(Tool::Open(Palette), "Command palette", "search")
                .keys("Ctrl+Shift+K")
                .into(),
            Item::new(Tool::Open(Switcher), "Switch session", "search")
                .keys("Ctrl+Shift+E")
                .into(),
            Item::new(Tool::Open(Sessions), "Session library", "folder")
                .keys("Ctrl+Shift+S")
                .into(),
            Item::new(Tool::Reopen, "Reopen closed tab", "undo")
                .keys("Ctrl+Shift+T")
                .enabled(self.desktop.can_reopen())
                .into(),
            Item::new(Tool::Command("app.refresh"), "Refresh sessions", "refresh").into(),
            Item::new(Tool::Command("accounts.login"), "Log in to provider", "key")
                .separate()
                .into(),
            Item::new(Tool::Open(NeedsYou), "Needs you", "message")
                .keys("Ctrl+Shift+I")
                .into(),
            Item::new(Tool::Open(MobileAccess), "Mobile access", "phone").into(),
            Item::new(Tool::Backups, "Backup & sync", "upload").into(),
            Row::Submenu {
                title: "Software updates",
                glyph: "download",
                items: if menu.submenu_open() {
                    self.update_menu_items(Tool::Update)
                } else {
                    Vec::new()
                },
            },
            Item::new(Tool::Open(Settings), "Configuration studio", "settings")
                .keys("Ctrl+,")
                .separate()
                .into(),
            Row::Inline {
                label: format!("Text size · {:.0}", self.desktop.terminal_size()).into(),
                glyph: "type",
                controls: vec![
                    Item::new(Tool::ResizeFont(-1), "Smaller terminal text", "minus")
                        .keys("Ctrl+Shift+-"),
                    Item::new(Tool::ResizeFont(1), "Larger terminal text", "plus")
                        .keys("Ctrl+Shift+="),
                    Item::new(Tool::ResizeFont(0), "Reset terminal text", "undo")
                        .keys("Ctrl+Shift+0"),
                ],
            },
            Item::new(
                Tool::Fullscreen,
                if window.is_fullscreen() {
                    "Leave fullscreen"
                } else {
                    "Fullscreen"
                },
                "maximize",
            )
            .separate()
            .into(),
            Item::new(Tool::Quit, "Quit OmpDeck", "close").into(),
        ];
        menu.render_rows("Tools", rows, window, cx, |d, tool, w, cx| {
            if let Some(Tool::ResizeFont(step)) = tool {
                d.desktop.resize_font(step);
                cx.notify();
                return;
            }
            if let Some(menu) = d.tools.take() {
                menu.restore_focus(w, cx);
            }
            match tool {
                Some(Tool::Open(a)) => d.command(a, cx),
                Some(Tool::Command(id)) => d.desktop.run_command_id(id),
                Some(Tool::Reopen) => d.desktop.reopen(),
                Some(Tool::Backups) => d.preferences_page(desktop::PreferencePage::Backup, cx),
                Some(Tool::Update(pick)) => d.apply_update_pick(pick, w, cx),
                Some(Tool::Fullscreen) => w.toggle_fullscreen(),
                Some(Tool::Quit) => d.request_close(cx),
                Some(Tool::ResizeFont(_)) | None => {}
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
        if !tab.exited && self.live.hosted_page().is_some() {
            return body.child(self.omp_screen(width, window, cx));
        }
        let mut body = column().flex_1().w_full();
        if self.live.ready() {
            body = body.child(self.live.view_active(
                tab.uid,
                self.questions.replacement(&self.live.snap),
                self.conversation_bar(tab.uid, cx),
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
        if self.needs_omp_controls()
            && self
                .drafts
                .get(&uid)
                .is_none_or(|editor| editor.read(cx).handoff.is_none())
        {
            return chat_frame().child(Self::drop_surface(
                uid,
                body.child(
                    self.omp_screen(width, window, cx)
                        .w_full()
                        .max_w(CHAT_WIDTH)
                        .self_center(),
                ),
                cx,
            ));
        }
        if self.live.remote_focus.take().is_some() {
            self.request_focus = true;
        }
        let idle = !tab.busy && !self.was_modal && !self.questions.open;
        body = body.child(self.omp_dock(cx).w_full().max_w(CHAT_WIDTH).self_center());
        if let Some(replies) = self.quick_replies(uid, idle, cx) {
            body = body.child(replies.w_full().max_w(CHAT_WIDTH).self_center());
        }
        let tab = &self.tabs[i];
        let actions = self.session_actions(false, self.was_modal, cx);
        let editor = self.drafts.entry(uid).or_insert_with(|| {
            let key = DraftKey::for_tab(tab);
            key.as_ref()
                .and_then(|key| self.detached_drafts.remove(key))
                .unwrap_or_else(|| {
                    Self::new_editor(key, self.desktop.prompt_history_path(), window, cx)
                })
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
            c.set_compaction(
                pending_compaction(&self.live.snap)
                    .map(|node| compaction_label(&self.live.snap, node)),
                cx,
            );
            c.bind_actions(actions)
        });
        if std::mem::take(&mut self.request_focus) {
            editor.update(cx, |e, cx| e.focus(window, cx));
        }
        self.chat_input(uid, width, actions, body, cx)
    }

    /// The picture being edited for the message of the tab in front, and the composer it is for.
    pub(super) fn markup(
        &self,
        cx: &App,
    ) -> Option<(Entity<Composer>, Entity<crate::composer::Annotation>)> {
        let tab = self.tabs.get(self.active?).filter(|tab| !tab.terminal)?;
        let field = self.drafts.get(&tab.uid)?;
        let editor = field.read(cx).annotation()?.clone();
        Some((field.clone(), editor))
    }

    fn new_editor(
        key: Option<DraftKey>,
        history: std::path::PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<Composer> {
        let field = cx.new(|cx| Composer::session(history, key, window, cx));
        cx.subscribe_in(&field, window, |d, field, intent: &Intent, window, cx| {
            let Some(tab) = d.active.map(|i| &d.tabs[i]).filter(|tab| {
                d.desktop.active() == Some(tab.uid)
                    && !tab.terminal
                    && !tab.exited
                    && d.drafts.get(&tab.uid).is_some_and(|active| active == field)
            }) else {
                if matches!(intent, Intent::Submit(_)) {
                    field.update(cx, |c, cx| {
                        c.finish(Err("Session changed. Your draft was kept.".into()), cx)
                    });
                }
                return;
            };
            let uid = tab.uid;
            match intent {
                Intent::Models => d.command(NativeAction::Models, cx),
                Intent::NativeKey { key, mods } => d.local_composer_key(uid, key, *mods, cx),
                Intent::CopyOrInterrupt
                    if !d.was_modal && !d.questions.open && !d.needs_omp_controls() =>
                {
                    if d.live.copy(cx) {
                        d.live.clear_selection();
                        cx.notify();
                    } else if field.update(cx, |c, cx| c.clear_or_interrupt(window, cx)) {
                        d.local_composer_key(
                            uid,
                            "c",
                            deck_term::input::Mods {
                                ctrl: true,
                                ..Default::default()
                            },
                            cx,
                        );
                    }
                }
                Intent::Paste => {
                    if field.read(cx).paste_handoff() {
                        d.sync_clipboard_handoff(uid, field, cx);
                    } else {
                        d.begin_clipboard_handoff(uid, field, cx);
                    }
                }
                Intent::Complete { explicit } if field.read(cx).focused(window) => {
                    d.begin_handoff(uid, field, *explicit, cx);
                }
                Intent::Complete { .. } | Intent::CopyOrInterrupt => {}
                Intent::CancelCompaction => {
                    let snap = &d.live.snap;
                    if !d.was_modal
                        && d.live.page.is_none()
                        && d.menu.is_none()
                        && !d.questions.open
                        && d.desktop.drop_target(uid, &tab.target)
                        && let Some(node) = pending_compaction(snap)
                    {
                        let event = chat_events::action(&snap.sf, &node.id, CANCEL_COMPACTION);
                        d.desktop.chat_event(uid, event);
                    }
                }
                Intent::Zoom(image) if !d.was_modal => {
                    d.live.zoom = Some(image.clone().into());
                    cx.notify();
                }
                Intent::Zoom(_) => {}
                Intent::Submit(cmd) => {
                    let compose = matches!(
                        cmd,
                        deck_service::controller::Command::Compose { .. }
                            | deck_service::controller::Command::Steer { .. }
                    );
                    // A newly opened omp field/recipient must win the race with submissions from
                    // a still-painted local composer. The local draft remains available below it.
                    if compose && (d.needs_omp_controls() || d.was_modal || d.questions.open) {
                        field.update(cx, |c, cx| {
                            c.finish(
                                Err("omp owns the current input. Your draft was kept.".into()),
                                cx,
                            )
                        });
                        return;
                    }
                    if let Some(models) = d.desktop.local_screen(uid, cmd) {
                        field.update(cx, |c, cx| c.finish(Ok(()), cx));
                        if models {
                            d.open_models(cx);
                        }
                        cx.notify();
                        return;
                    }
                    match d.desktop.submit(uid, &tab.target, cmd.clone()) {
                        Err(error) => field.update(cx, |c, cx| c.finish(Err(error), cx)),
                        Ok(()) => {
                            field.update(cx, |c, _| c.delivery_uid = Some(uid));
                            if matches!(
                                cmd,
                                deck_service::controller::Command::Compose {
                                    mode: deck_service::inject::ComposeMode::Insert,
                                    ..
                                }
                            ) {
                                d.inserting.insert(uid);
                            }
                        }
                    }
                    cx.notify();
                }
            }
        })
        .detach();
        field
    }

    fn begin_handoff(
        &mut self,
        uid: u64,
        field: &Entity<Composer>,
        explicit: bool,
        cx: &mut Context<Self>,
    ) {
        if self.was_modal || self.questions.open || self.menu.is_some() || self.needs_omp_controls()
        {
            return;
        }
        let Some((text, cursor)) = field.read(cx).handoff_candidate(explicit) else {
            return;
        };
        let snap = &self.live.snap;
        let Some(node) = text_draft(snap, false).filter(|n| snap.can_edit && n.text().is_empty())
        else {
            return;
        };
        let Some(stamp @ (_, epoch)) = snap.stamp else {
            return;
        };
        let Some(target) = self.active.map(|i| &self.tabs[i].target).cloned() else {
            return;
        };
        if !self.desktop.drop_target(uid, &target) {
            return;
        }
        let event = replace_editor(snap, node, &text, cursor);
        let (surface, editor) = (snap.sf.clone(), node.id.clone());
        if self.send_editor_edit(uid, Some(stamp), &event) {
            field.update(cx, |composer, cx| {
                composer.handoff = Some(Handoff {
                    target,
                    epoch,
                    surface,
                    editor,
                    text,
                    cursor,
                    explicit,
                    dictation: false,
                    paste: None,
                    since: std::time::Instant::now(),
                    pending_key: None,
                });
                cx.notify();
            });
        }
    }

    /// Voice input belongs to omp. Seed its empty editor without submitting the draft.
    pub(super) fn prepare_dictation(&mut self, uid: u64, cx: &mut Context<Self>) -> bool {
        let Some(tab) = self
            .active
            .map(|i| &self.tabs[i])
            .filter(|tab| tab.uid == uid)
        else {
            return false;
        };
        if self.was_modal
            || self.questions.open
            || self.menu.is_some()
            || self.needs_omp_controls()
            || !self.desktop.drop_target(uid, &tab.target)
        {
            return false;
        }
        let Some(field) = self.drafts.get(&uid).cloned() else {
            return false;
        };
        let Some((text, cursor)) = field.read(cx).dictation_candidate() else {
            return false;
        };
        let snap = &self.live.snap;
        let Some(node) = text_draft(snap, false).filter(|n| n.text().is_empty()) else {
            return false;
        };
        if text.is_empty() {
            return true;
        }
        let Some(stamp @ (_, epoch)) = snap.stamp.filter(|_| snap.can_edit) else {
            return false;
        };
        let (surface, editor, target) = (snap.sf.clone(), node.id.clone(), tab.target.clone());
        let event = replace_editor(snap, node, &text, cursor);
        if !self.send_editor_edit(uid, Some(stamp), &event) {
            return false;
        }
        field.update(cx, |c, cx| {
            c.handoff = Some(Handoff {
                target,
                epoch,
                surface,
                editor,
                text,
                cursor,
                explicit: false,
                dictation: true,
                paste: None,
                since: std::time::Instant::now(),
                pending_key: None,
            });
            cx.notify();
        });
        true
    }

    fn begin_clipboard_handoff(
        &mut self,
        uid: u64,
        field: &Entity<Composer>,
        cx: &mut Context<Self>,
    ) {
        if !field.read(cx).clipboard_ready() {
            return;
        }
        let Some(tab) = self
            .active
            .map(|i| &self.tabs[i])
            .filter(|tab| tab.uid == uid)
        else {
            return;
        };
        let snap = &self.live.snap;
        let available = !self.was_modal
            && !self.questions.open
            && self.menu.is_none()
            && !self.needs_omp_controls()
            && self.desktop.drop_target(uid, &tab.target);
        let Some(node) = available
            .then(|| text_draft(snap, false))
            .flatten()
            .filter(|node| node.text().is_empty())
        else {
            field.update(cx, |c, cx| {
                c.clipboard_failed("omp input is unavailable. The paste is held in memory.", cx)
            });
            return;
        };
        let Some(stamp @ (_, epoch)) = snap.stamp else {
            return;
        };
        let target = tab.target.clone();
        let (text, cursor) = field.read(cx).clipboard_seed();
        let (surface, editor) = (snap.sf.clone(), node.id.clone());
        if !text.is_empty()
            && (!snap.can_edit
                || !self.send_editor_edit(
                    uid,
                    Some(stamp),
                    &replace_editor(snap, node, &text, cursor),
                ))
        {
            field.update(cx, |c, cx| {
                c.clipboard_failed(
                    "Could not move the local draft to omp. The paste was kept.",
                    cx,
                )
            });
            return;
        }
        let immediate = text.is_empty();
        field.update(cx, |c, cx| {
            c.handoff = Some(Handoff {
                target,
                epoch,
                surface,
                editor,
                text,
                cursor,
                explicit: false,
                dictation: false,
                paste: Some(PasteHandoff::Seed),
                since: std::time::Instant::now(),
                pending_key: None,
            });
            cx.notify();
        });
        if immediate {
            self.sync_clipboard_handoff(uid, field, cx);
        }
        if field
            .read(cx)
            .handoff
            .as_ref()
            .is_some_and(|handoff| matches!(handoff.paste, Some(PasteHandoff::Seed)))
        {
            Self::schedule_clipboard_deadline(field, cx);
        }
    }

    fn schedule_clipboard_deadline(field: &Entity<Composer>, cx: &mut Context<Self>) {
        let Some(since) = field.read(cx).handoff.as_ref().map(|handoff| handoff.since) else {
            return;
        };
        let field = field.downgrade();
        let deadline = cx
            .background_executor()
            .timer(std::time::Duration::from_secs(2));
        cx.spawn(async move |deck, cx| {
            deadline.await;
            let _ =
                deck.update(cx, |_, cx| {
                    if field.upgrade().is_some_and(|field| {
                        field.read(cx).handoff.as_ref().is_some_and(|handoff| {
                            handoff.paste.is_some() && handoff.since == since
                        })
                    }) {
                        cx.notify();
                    }
                });
        })
        .detach();
    }

    fn sync_clipboard_handoff(
        &mut self,
        uid: u64,
        field: &Entity<Composer>,
        cx: &mut Context<Self>,
    ) {
        let composer = field.read(cx);
        let Some(handoff) = composer.handoff.as_ref() else {
            return;
        };
        let snap = &self.live.snap;
        let same_session = self
            .active
            .is_some_and(|i| self.tabs[i].target == handoff.target)
            && self.desktop.active() == Some(uid)
            && self.desktop.drop_target(uid, &handoff.target)
            && snap.sf == handoff.surface;
        let expired = handoff.since.elapsed() >= std::time::Duration::from_secs(2);
        let Some(stamp @ (rev, _)) = snap
            .stamp
            .filter(|(_, epoch)| *epoch == handoff.epoch && same_session)
        else {
            field.update(cx, |c, cx| {
                c.clipboard_failed("omp input changed. Your local draft was kept.", cx)
            });
            return;
        };
        match handoff.paste.as_ref() {
            Some(PasteHandoff::Sent { revision }) => {
                let landed = rev != *revision
                    && (text_draft(snap, true).is_none_or(|editor| {
                        editor.id != handoff.editor || editor.text() != handoff.text.as_ref()
                    }) || self.needs_omp_controls()
                        && self.live.snap.region("dock").is_some_and(|dock| {
                            self.live
                                .snap
                                .find(dock, &|n| !n.hidden() && n.role() == "omp.composer.chip")
                                .is_some()
                        }));
                if landed {
                    field.update(cx, |c, cx| c.clipboard_finished(cx));
                    self.request_focus = true;
                    cx.notify();
                } else if expired {
                    field.update(cx, |c, cx| {
                        c.clipboard_failed(
                            "omp did not show the paste. The paste and draft were kept.",
                            cx,
                        )
                    });
                }
            }
            Some(PasteHandoff::Seed) => {
                if self.was_modal
                    || self.questions.open
                    || self.menu.is_some()
                    || self.live.page.is_some()
                {
                    field.update(cx, |c, cx| {
                        c.clipboard_failed("omp input changed. The paste was kept.", cx)
                    });
                    return;
                }
                let seeded = text_draft(snap, true)
                    .filter(|node| {
                        node.id == handoff.editor && node.text() == handoff.text.as_ref()
                    })
                    .is_some_and(|node| {
                        node.num("cursor").unwrap_or_default() == handoff.cursor as f64
                    });
                if !seeded {
                    if expired {
                        field.update(cx, |c, cx| {
                            c.clipboard_failed(
                                "omp did not accept the local draft. The paste was kept.",
                                cx,
                            )
                        });
                    }
                    return;
                }
                let sent = self.desktop.terminal_mut(uid).is_some_and(|term| {
                    let live = term.tsp();
                    if !live.live()
                        || term.input_held()
                        || !live.with_stamp(|_, rev, epoch| stamp == (rev, epoch))
                    {
                        return false;
                    }
                    if let Some(bytes) = composer
                        .clipboard_bytes(|text| term.paste_bytes(text))
                        .filter(|bytes| !bytes.is_empty())
                    {
                        term.write(&bytes);
                        return true;
                    }
                    false
                });
                if sent {
                    field.update(cx, |c, cx| c.clipboard_sent(rev, cx));
                    Self::schedule_clipboard_deadline(field, cx);
                } else if expired {
                    field.update(cx, |c, cx| {
                        c.clipboard_failed(
                            "omp is not accepting bracketed paste. The paste was kept.",
                            cx,
                        )
                    });
                }
            }
            None => {}
        }
    }

    pub(super) fn send_editor_edit(
        &mut self,
        uid: u64,
        stamp: Option<(u64, u64)>,
        event: &deck_tsp::wire::Event,
    ) -> bool {
        self.desktop.terminal_mut(uid).is_some_and(|term| {
            let live = term.tsp();
            live.live()
                && !term.input_held()
                && live.with_stamp(|_, rev, epoch| stamp == Some((rev, epoch)))
                && term.send_tsp(event).is_ok()
        })
    }

    fn sync_handoff(&mut self, uid: u64, cx: &mut Context<Self>) {
        let Some(field) = self.drafts.get(&uid).cloned() else {
            return;
        };
        let composer = field.read(cx);
        let Some(pending) = composer.handoff.as_ref() else {
            return;
        };
        if pending.paste.is_some() {
            self.sync_clipboard_handoff(uid, &field, cx);
            return;
        }
        let snap = &self.live.snap;
        let editor = (!self.was_modal
            && !self.questions.open
            && self.live.page.is_none()
            && self
                .active
                .is_some_and(|i| self.tabs[i].target == pending.target)
            && snap.stamp.is_some_and(|(_, epoch)| epoch == pending.epoch)
            && snap.sf == pending.surface)
            .then(|| {
                if pending.dictation {
                    snap.composer()
                        .filter(|node| !node.hidden() && !crate::omp_screen::secret(node))
                } else {
                    text_draft(snap, true)
                }
            })
            .flatten()
            .filter(|editor| editor.id == pending.editor);
        let Some(editor) = editor.filter(|editor| editor.text() == pending.text.as_ref()) else {
            if (!pending.dictation && editor.is_none())
                || pending.since.elapsed() > std::time::Duration::from_secs(2)
            {
                field.update(cx, |composer, cx| composer.detach_handoff(cx));
            }
            return;
        };
        if pending.dictation {
            field.update(cx, |composer, cx| composer.finish_handoff(cx));
            self.request_focus = true;
            cx.notify();
            return;
        }
        let (text, cursor) = composer.handoff_current();
        if text != pending.text || cursor != pending.cursor {
            let event = replace_editor(snap, editor, &text, cursor);
            if self.send_editor_edit(uid, snap.stamp, &event) {
                field.update(cx, |composer, _| {
                    if let Some(pending) = &mut composer.handoff {
                        pending.text = text;
                        pending.cursor = cursor;
                        pending.since = std::time::Instant::now();
                    }
                });
            }
            return;
        }
        if self
            .desktop
            .terminal_mut(uid)
            .is_none_or(|term| term.input_held())
        {
            return;
        }
        let key = pending
            .pending_key
            .filter(|(key, _)| *key != "enter" || composer.can_forward_handoff_enter())
            .or_else(|| {
                // An explicit Tab can request a popup; never automatically accept an item.
                (pending.explicit
                    && snap.region("layer").is_none_or(|layer| {
                        !snap
                            .kids(layer)
                            .any(|child| !child.hidden() && completion_layer(child))
                    }))
                .then_some(("tab", Default::default()))
            });
        field.update(cx, |composer, cx| composer.finish_handoff(cx));
        if let Some((key, mods)) = key {
            if key == "enter"
                && !mods.ctrl
                && !mods.alt
                && !mods.shift
                && let Some(models) = self.desktop.completion_screen(uid, &self.live.snap)
            {
                if models {
                    self.open_models(cx);
                }
            } else {
                self.omp_key(uid, key, None, mods, false);
            }
        }
        self.request_focus = true;
        cx.notify();
    }

    pub(super) fn drop_paths(
        &mut self,
        uid: u64,
        paths: &ExternalPaths,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !paths.paths().is_empty() {
            let paths =
                deck_term::input::encode_dropped_paths(paths.paths().iter().map(|p| p.as_path()));
            if let Some(term) = self.desktop.shell_terminal(uid) {
                term.paste_dropped(&paths);
                cx.notify();
            } else {
                self.insert(uid, Insert::Paths(paths), window, cx);
            }
        }
    }

    /// Puts `what` where the user is writing to tab `uid` and focuses it there; nothing is sent.
    /// False when the session takes no text now.
    pub(super) fn insert(
        &mut self,
        uid: u64,
        what: Insert,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.was_modal || self.questions.open || self.menu.is_some() {
            return false;
        }
        let Some(tab) = self.tabs.iter().find(|tab| tab.uid == uid) else {
            return false;
        };
        if !self.desktop.drop_target(uid, &tab.target) {
            return false;
        }
        let raw = tab.terminal || (!tab.exited && self.desktop.tsp(uid).is_some_and(|t| !t.live()));
        // Omp's own editor: an edit of what is selected there, and what is pasted at its caret.
        let mut remote = None;
        if !raw {
            let reader = if self.active.is_some_and(|i| self.tabs[i].uid == uid) {
                Some(&self.live)
            } else {
                self.panes.others.get(&uid)
            };
            let Some(reader) = reader.filter(|reader| reader.page.is_none() && reader.ready())
            else {
                return false;
            };
            let snap = &reader.snap;
            let Some(editor) = text_draft(snap, true) else {
                return false;
            };
            if self
                .drafts
                .get(&uid)
                .is_some_and(|field| field.read(cx).handoff.is_some())
            {
                return false;
            }
            if reader.interactive_with(self.questions.replacement(snap)) {
                let local = reader.field_selection.as_ref();
                let selection = crate::omp_screen::editor_range(editor, local);
                let selected = !selection.is_empty();
                let paste = matches!(what, Insert::Lines(_)) || !snap.can_edit;
                let text = what.fit(editor.text(), selection);
                let edit = |with: &str| {
                    let event = crate::omp_screen::replace_selection(snap, editor, local, with);
                    (snap.stamp, event)
                };
                remote = Some(if paste {
                    ((snap.can_edit && selected).then(|| edit("")), Some(text))
                } else {
                    (Some(edit(&text)), None)
                });
            }
        }
        let paste = |deck: &mut Self, text: &str| {
            deck.desktop.terminal_mut(uid).is_some_and(|term| {
                // Without bracketed paste the line breaks would be typed, and send the message.
                let bytes = (!term.input_held())
                    .then(|| term.paste_bytes(text))
                    .flatten();
                bytes.is_some_and(|bytes| {
                    term.write(&bytes);
                    term.return_to_live();
                    true
                })
            })
        };
        self.desktop.activate(uid);
        let inserted = if let Some((edit, text)) = remote {
            let edited = edit.is_none_or(|(stamp, edit)| self.send_editor_edit(uid, stamp, &edit));
            if edited && self.active.is_some_and(|i| self.tabs[i].uid == uid) {
                self.live.field_selection = None;
            }
            edited && text.is_none_or(|text| paste(self, &text))
        } else if raw {
            match what {
                Insert::Paths(paths) => self
                    .desktop
                    .terminal_mut(uid)
                    .is_some_and(|term| term.paste_dropped(&paths)),
                Insert::Lines(lines) => paste(self, &lines),
            }
        } else {
            let editor = self.drafts.entry(uid).or_insert_with(|| {
                let key = DraftKey::for_tab(tab);
                key.as_ref()
                    .and_then(|key| self.detached_drafts.remove(key))
                    .unwrap_or_else(|| {
                        Self::new_editor(key, self.desktop.prompt_history_path(), window, cx)
                    })
            });
            editor.update(cx, |e, cx| e.insert_fitted(&what, window, cx));
            true
        };
        self.request_focus = true;
        cx.notify();
        inserted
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
                    .map(crate::scrollbar::vertical)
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
        chat_frame()
            .child(Self::drop_surface(uid, body, cx))
            .child(footer)
    }

    fn drop_surface(uid: u64, body: Div, cx: &Context<Self>) -> Stateful<Div> {
        body.id(("drop-paths", uid))
            .drag_over::<ExternalPaths>(|style, _, _, _| style.bg(rgb(BLUE).alpha(0.10)))
            .on_drop(cx.listener(move |deck, paths: &ExternalPaths, w, cx| {
                deck.drop_paths(uid, paths, w, cx);
            }))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use deck_tsp::{
        mirror::Mirror,
        stream::{Verb, encode_message},
        wire::Event,
    };
    use serde_json::{Value, json};
    use std::prelude::v1::test;
    use std::time::Instant;

    pub(crate) fn editor_fixture(props: Value, extra: Value) -> Snap {
        let now = Instant::now();
        let mut mirror = Mirror::new();
        mirror.feed(
            &encode_message(
                Verb::Open,
                &[],
                br#"{"id":"s","mode":"inline","role":"omp.session"}"#,
            ),
            now,
        );
        let mut frame = json!({"sf":"s","s":1,"ops":[
            ["add","main","s",null,{"id":"main","k":"col"}],
            ["add","dock","s",null,{"id":"dock","k":"col","c":[
                {"id":"editor","k":"editor","p":props}
            ]}],
            ["add","layer","s",null,{"id":"layer","k":"col"}]
        ]});
        frame["ops"]
            .as_array_mut()
            .unwrap()
            .extend(extra.as_array().unwrap().iter().cloned());
        mirror.feed(
            &encode_message(Verb::Frame, &[], &serde_json::to_vec(&frame).unwrap()),
            now,
        );
        let doc = mirror.document();
        let mut snap = Snap::default();
        snap.sync(doc, doc.revision(), 0);
        snap
    }

    #[test]
    fn inserted_lines_start_on_a_line_of_their_own() {
        let lines = Insert::Lines("> a\n".into());
        for (draft, selection, want) in [
            ("", 0..0, "> a\n"),
            ("look at", 7..7, "\n> a\n"),
            ("look at\n", 8..8, "> a\n"),
            ("look at that", 8..12, "\n> a\n"),
            ("all of it", 0..9, "> a\n"),
        ] {
            assert_eq!(
                lines.fit(draft, selection.clone()),
                want,
                "{draft} {selection:?}"
            );
        }
    }

    #[test]
    fn mention_picker_keeps_the_editor_for_keys_typed_before_the_first_echo() {
        let snap = editor_fixture(
            json!({"sendable":true,"text":"@","cursor":1}),
            json!([["add","popup","layer",null,{"id":"popup","k":"picker","p":{"role":"omp.mention-picker","modal":false}}]]),
        );
        assert!(text_draft(&snap, false).is_none());
        let editor = text_draft(&snap, true).unwrap();
        assert!(matches!(
            replace_editor(&snap, editor, "@samp", 5),
            Event::Edit {
                from: 0,
                to: 1,
                len: 1,
                cursor: 5,
                ..
            }
        ));
    }

    #[test]
    fn an_owned_draft_can_accept_drops_but_secrets_asks_and_other_recipients_cannot() {
        let props = json!({"sendable":true,"text":"remote 🍿","cursor":9});
        let snap = editor_fixture(
            props.clone(),
            json!([
                ["add","popup","layer",null,{"id":"popup","k":"list","p":{"role":"omp.autocomplete"}}]
            ]),
        );
        assert!(
            text_draft(&snap, false).is_none(),
            "initial handoff cannot take over an existing popup"
        );
        let editor =
            text_draft(&snap, true).expect("an owned autocomplete editor still accepts paths");
        let edit = replace_editor(&snap, editor, "remote 🍿 longer", 16);
        assert!(matches!(
            edit,
            Event::Edit {
                from: 0,
                to: 9,
                len: 9,
                cursor: 16,
                ..
            }
        ));
        let secret = editor_fixture(
            json!({"sendable":true,"text":"private","secret":true}),
            json!([]),
        );
        assert!(text_draft(&secret, true).is_none());
        let ask = editor_fixture(
            props.clone(),
            json!([
                ["add","ask","main",null,{"id":"ask","k":"card","p":{"role":"omp.ask.card"}}]
            ]),
        );
        assert!(text_draft(&ask, true).is_none());
        let other = editor_fixture(
            props,
            json!([
                ["add","focus","dock",null,{"id":"focus","k":"row","p":{"role":"omp.composer.focus"},"c":[
                    {"id":"agent","k":"text","p":{"role":"omp.composer.agent","text":"Worker"}}
                ]}]
            ]),
        );
        assert!(text_draft(&other, true).is_none());
    }

    #[test]
    fn compaction_chip_keeps_omp_method_and_budget_without_taking_editor_keys() {
        let snap = editor_fixture(
            json!({"sendable":true,"text":""}),
            json!([
                ["add","mode","dock","editor",{
                    "id":"mode","k":"row","p":{"role":"omp.composer.mode","actions":{"click":"compaction.cancel"}},
                    "c":[{"id":"method","k":"text","p":{"spans":[{"t":"Handoff "},{"t":"<64k"}]}}]
                }]
            ]),
        );
        let node = pending_compaction(&snap).unwrap();
        assert_eq!(compaction_label(&snap, node), "Handoff <64k");
        assert!(text_draft(&snap, false).is_some());
        assert!(
            matches!(chat_events::action(&snap.sf, &node.id, node.click().unwrap()),
            Event::Action { id, act, .. } if id == "mode" && act == "compaction.cancel")
        );

        // Since omp 19.7 it is a mark on the context meter, whose own click opens the breakdown.
        let meter = |marks: serde_json::Value| {
            editor_fixture(
                json!({"sendable":true,"text":""}),
                json!([["add","context","dock","editor",{"id":"context","k":"meter","p":{
                    "role":"omp.composer.context","actions":{"click":"status.context"},"marks":marks
                }}]]),
            )
        };
        let auto = json!({"at":0.8,"title":"Auto-compact at 80%"});
        assert!(pending_compaction(&meter(json!([auto]))).is_none());
        let snap = meter(json!([auto, {
            "at":0.2,"act":"compaction.cancel",
            "title":"Shake to <64k tokens on send (model switch) · ⌫ at start or click to cancel"
        }]));
        let node = pending_compaction(&snap).unwrap();
        assert_eq!(node.id, "context");
        assert_eq!(compaction_label(&snap, node), "Shake to <64k tokens");
        assert!(text_draft(&snap, false).is_some());
    }

    #[test]
    fn a_dialog_over_the_composer_takes_the_keys_until_the_composer_is_focused() {
        let dialog = |body: serde_json::Value| {
            editor_fixture(
                json!({"sendable":true,"text":"draft"}),
                json!([["add","dialog","dock","editor",{
                    "id":"dialog","k":"col","p":{"role":"omp.dock.dialog"},"c":body
                }]]),
            )
        };
        let snap = dialog(json!([{"id":"approval","k":"col","p":{"role":"omp.approval"}}]));
        assert!(snap.ask_pending());
        assert!(text_draft(&snap, false).is_none());
        assert!(
            !dialog(json!([])).ask_pending(),
            "an empty slot is no dialog"
        );
    }
}
