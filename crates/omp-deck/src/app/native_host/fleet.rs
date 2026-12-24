use super::Desktop;
pub use crate::{
    agent_ctl::{Link, Restart, chat_disabled_reason},
    agent_manage::{Gate, Scope, selected},
    agent_model::{
        CardView as AgentCard, Doing, Show, fmt_duration, status_label, visible as roster,
    },
    dashboard::{
        DashAction, DashState, DashTab,
        activity::{Kind, Scope as Range, anchor_of},
        orchestration::{
            Bucket, Edge, Node, NodeRef, OrchAction, PlanView, RootCard, Row, TaskRow, WatchEnd,
            WatchRow, task_finished,
        },
        timeline::{
            Block, Call, Lane, MAIN, Pick, Place, Step, TimelineState, View, blocks, span_at,
        },
    },
    dashboard_model::{CardKey, FILTERS, Query, visible},
};
pub use crate::{
    agent_popup::PopupTab,
    sidebar::{format_age, format_ago},
    transcript_view::Anchor,
};
use crate::{
    app::chat_focus,
    chat_view::{FocusOutcome, events},
    dashboard::activity,
};
use deck_core::agents::{AgentSummary, TranscriptItem};
use std::sync::Arc;
use std::{collections::HashMap, path::PathBuf};
pub enum DetailAction {
    OpenChat,
    OpenSession,
    Tab(PopupTab),
    Open(String),
    CopyPath,
    OpenOutput,
    Kill,
    Revive,
    Message(String),
}

#[derive(Default, Clone, Copy)]
pub struct DetailGates {
    pub kill: bool,
    pub revive: bool,
    pub message: bool,
}

pub struct AgentDetail<'a> {
    pub agent: &'a AgentSummary,
    pub session: &'a std::path::Path,
    pub card: Option<&'a CardKey>,
    pub roster: &'a crate::agent_model::AgentsView,
    pub gates: DetailGates,
    pub message_pending: bool,
    pub message_error: Option<&'a str>,
    pub chat_blocked: Option<&'static str>,
    pub active: bool,
    pub items: &'a Arc<Vec<TranscriptItem>>,
    pub anchor: Option<Anchor>,
    pub tab: PopupTab,
    pub output: Option<(&'a str, bool, Option<usize>)>,
}

impl Desktop {
    pub fn detail_open(&self) -> bool {
        self.app.popup.is_some()
    }
    /// Which agent's transcript is open: its session file and its id.
    pub fn detail_of(&self) -> Option<(&std::path::Path, &str)> {
        let popup = self.app.popup.as_ref()?;
        Some((&popup.session, &popup.agent_id))
    }
    pub fn close_detail(&mut self) {
        self.app.close_agent_popup();
    }
    pub fn detail_tab(&mut self, tab: PopupTab) {
        if let Some(s) = &mut self.app.popup {
            s.tab = tab;
        }
    }
    pub fn copy_agent_output(&mut self) {
        let a = &mut self.app;
        if let Some(st) = &mut a.popup
            && st.tab == PopupTab::Output
        {
            match st.output.copy_clicked(&a.ctx) {
                Ok(Some(text)) => a.ctx.copy_text(text),
                Ok(None) => {}
                Err(e) => a.toasts.error(&a.ctx, e),
            }
        }
    }
    pub fn detail_chat(&mut self) {
        if let Some(s) = &self.app.popup {
            let (session, id) = (s.session.clone(), s.agent_id.clone());
            self.app.open_in_chat_view(&session, &id);
        }
    }
    pub fn detail_session(&mut self) {
        self.app.open_popup_session();
    }
    /// Re-resolve the displayed transcript and control link before acting. A
    /// same-named subagent in a newly focused session must never be targeted.
    pub fn detail_action(&mut self, expected: &std::path::Path, action: DetailAction) -> bool {
        let Some(st) = self
            .app
            .popup
            .as_ref()
            .filter(|p| p.transcript_path == expected)
        else {
            return false;
        };
        let (session, id, tab) = (st.session.clone(), st.agent_id.clone(), st.tab);
        let Some((view, _)) = super::super::agents::popup_source(
            self.app.agents_target.as_ref(),
            &self.app.agents_view,
            &self.app.dash,
            &session,
            &id,
        ) else {
            return false;
        };
        let Some(agent) = view
            .agents()
            .iter()
            .find(|a| a.id == id && a.path == expected)
        else {
            return false;
        };
        let gates = self.detail_gates();
        match action {
            DetailAction::OpenChat
                if crate::agent_ctl::chat_blocked(
                    agent.advisor,
                    self.app.session_view_of(&session),
                )
                .is_none() =>
            {
                self.detail_chat()
            }
            DetailAction::OpenSession => self.detail_session(),
            DetailAction::Tab(which) => self.detail_tab(which),
            DetailAction::Open(other) if view.agents().iter().any(|a| a.id == other) => {
                self.app.open_agent(&session, &other, tab)
            }
            DetailAction::CopyPath => self
                .app
                .copy_text(&expected.to_string_lossy(), "transcript path"),
            DetailAction::OpenOutput => {
                let Some(path) = agent.output_path.clone() else {
                    return false;
                };
                self.app.open_path(path);
            }
            DetailAction::Kill if gates.kill => self.app.request_kill_agent(id),
            DetailAction::Revive if gates.revive => self.app.send_ctl_revive(id),
            DetailAction::Message(text) if gates.message && !text.trim().is_empty() => {
                let before = self.app.ctl_seq;
                self.app.send_ctl_chat(id, text);
                return before != self.app.ctl_seq
                    && self.app.ctl_reqs.contains_key(&self.app.ctl_seq);
            }
            _ => return false,
        }
        true
    }

    fn detail_gates(&self) -> DetailGates {
        let app = &self.app;
        let Some(st) = &app.popup else {
            return DetailGates::default();
        };
        let Some((view, true)) = super::super::agents::popup_source(
            app.agents_target.as_ref(),
            &app.agents_view,
            &app.dash,
            &st.session,
            &st.agent_id,
        ) else {
            return DetailGates::default();
        };
        let ctl = self.agent_controls();
        if ctl.pending(&st.agent_id).is_some()
            || app.tabs.get(app.active).and_then(|t| t.session_path()) != Some(st.session.as_path())
        {
            return DetailGates::default();
        }
        let Some(index) = view
            .agents()
            .iter()
            .position(|a| a.id == st.agent_id && !a.advisor)
        else {
            return DetailGates::default();
        };
        let live = view.cards.get(index).and_then(|c| c.live);
        DetailGates {
            kill: crate::agent_ctl::can_kill(ctl.link, live),
            revive: crate::agent_ctl::can_revive(ctl.link, live),
            message: crate::agent_ctl::can_chat(ctl.link, live),
        }
    }

    pub fn detail(&mut self) -> Option<AgentDetail<'_>> {
        let gates = self.detail_gates();
        let a = &mut self.app;
        let mode = a.session_view_of(&a.popup.as_ref()?.session);
        a.feed_popup();
        let st = a.popup.as_mut()?;
        let (view, active) = super::super::agents::popup_source(
            a.agents_target.as_ref(),
            &a.agents_view,
            &a.dash,
            &st.session,
            &st.agent_id,
        )?;
        let agent = view.agents().iter().find(|x| x.id == st.agent_id)?;
        if let Some(result) = st.output.poll() {
            match result {
                Ok(text) => a.ctx.copy_text(text),
                Err(e) => a.toasts.error(&a.ctx, e),
            }
            // The host already drained this frame's clipboard events before drawing the reader.
            a.ctx.request_repaint();
        }
        let output = (st.tab == PopupTab::Output).then(|| st.output.native(&a.ctx, agent));
        let controls_here = active
            && a.tabs.get(a.active).and_then(|t| t.session_path()) == Some(st.session.as_path());
        Some(AgentDetail {
            agent,
            message_pending: controls_here
                && a.ctl_reqs
                    .values()
                    .any(|r| r.agent == agent.id && r.kind == crate::agent_ctl::ReqKind::Chat),
            message_error: if controls_here {
                a.ctl_errors.get(&agent.id).map(String::as_str)
            } else {
                None
            },
            session: &st.session,
            card: if a.dash.open {
                a.dash
                    .cards
                    .iter()
                    .find(|c| c.session.as_ref() == Some(&st.session))
                    .map(|c| &c.key)
            } else {
                None
            },
            roster: view,
            gates,
            chat_blocked: crate::agent_ctl::chat_blocked(agent.advisor, mode),
            active,
            items: &st.items,
            anchor: if st.fed != 0 {
                st.native_anchor.take()
            } else {
                None
            },
            tab: st.tab,
            output,
        })
    }
    pub fn dashboard(&self) -> Option<&DashState> {
        self.app.dash.open.then_some(&self.app.dash)
    }
    pub fn dashboard_mut(&mut self) -> &mut DashState {
        &mut self.app.dash
    }
    pub fn dashboard_action(&mut self, action: DashAction) {
        if self.app.dash.open {
            self.app.dashboard_action(action);
        }
    }
    /// Inspector actions are also available without an open dashboard. Never
    /// redirect a stale card to a different session with the same agent name.
    pub fn inspect_agent(
        &mut self,
        uid: u64,
        expected: &std::path::Path,
        id: &str,
        tab: Option<PopupTab>,
    ) {
        let Some(session) = self
            .app
            .tabs
            .get(self.app.active)
            .filter(|t| t.uid == uid && t.session_path() == Some(expected))
            .and_then(|t| t.session_path_owned())
        else {
            return;
        };
        let Some(agent) = self
            .inspector_agents(&session)
            .and_then(|view| view.agents().iter().find(|a| a.id == id))
        else {
            return;
        };
        let action = if tab.is_some() {
            DashAction::Agent {
                session,
                id: id.to_owned(),
            }
        } else {
            if self
                .agent_chat_blocked(&CardKey::Tab(uid), agent.advisor)
                .is_some()
            {
                return;
            }
            DashAction::OpenInChat {
                session,
                id: id.to_owned(),
            }
        };
        self.app.dashboard_action(action);
        if let Some(tab) = tab {
            self.detail_tab(tab);
        }
    }
    pub fn agent_controls(&self) -> crate::agent_ctl::CtlView<'_> {
        crate::agent_ctl::CtlView {
            link: self.app.ctl_link(),
            restart: self.app.restart_offer(),
            reqs: &self.app.ctl_reqs,
            errors: &self.app.ctl_errors,
        }
    }
    pub fn dashboard_gates(&self) -> HashMap<CardKey, Gate> {
        self.app.delete_gates()
    }
    pub fn expanded(&self, key: &CardKey) -> bool {
        self.app.dash.expanded.contains(key)
    }
    pub fn expand(&mut self, key: CardKey) {
        let d = &mut self.app.dash;
        if !d.expanded.remove(&key) {
            d.expanded.insert(key);
        }
        d.expanded_ver += 1;
    }
    pub fn activity_sessions(&mut self) -> Vec<(PathBuf, String)> {
        let d = &mut self.app.dash;
        let sessions = activity::sessions_with_agents(d);
        activity::prepare(&self.app.ctx, d, &sessions);
        sessions
    }
    /// Brings the Timeline tab up to date; the sessions it can show.
    pub fn timeline_sessions(&mut self) -> Vec<(PathBuf, String)> {
        crate::dashboard::timeline::prepare(&self.app.ctx, &mut self.app.dash)
    }
    pub fn activity_offset(&mut self, current: f32, stride: f32) -> f32 {
        self.app.dash.activity.reader_offset(current, stride)
    }
    pub fn activity_listing(&self) -> (&[deck_core::agents::ActivityRow], &activity::Listing) {
        let a = &self.app.dash.activity;
        (&a.rows, &a.listing)
    }

    pub fn agent_chat_blocked(&self, key: &CardKey, advisor: bool) -> Option<&'static str> {
        let view = match key {
            CardKey::Tab(uid) => self
                .app
                .tabs
                .iter()
                .find(|t| t.uid == *uid)
                .map(|t| t.view()),
            CardKey::Backend(_) => None,
        };
        crate::agent_ctl::chat_blocked(advisor, view.unwrap_or(self.app.cfg.session_view))
    }
    pub fn can_message_agent(&self, key: &CardKey, agent: &str) -> bool {
        let Some(dash) = self.dashboard() else {
            return false;
        };
        let Some(s) = dash
            .cards
            .iter()
            .find(|c| c.active && &c.key == key)
            .and_then(|c| c.session.as_ref())
            .and_then(|p| dash.sessions.get(p))
        else {
            return false;
        };
        let ctl = self.agent_controls();
        ctl.pending(agent).is_none()
            && s.view.agents().iter().enumerate().any(|(i, a)| {
                a.id == agent
                    && !a.advisor
                    && crate::agent_ctl::can_chat(ctl.link, s.view.cards[i].live)
            })
    }

    pub fn agent_chat(&mut self, key: &CardKey, agent: &str, text: String) {
        if self.app.dash.open
            && self
                .app
                .dash
                .cards
                .iter()
                .any(|c| c.active && c.key == *key)
            && !text.trim().is_empty()
        {
            self.app.send_ctl_chat(agent.to_owned(), text);
        }
    }
    pub fn focus_agent(&mut self, snap: &crate::snap::Snap) {
        let app = &mut self.app;
        if app.pending_focus.is_none() {
            return;
        }
        let Some(tab) = app.tabs.get(app.active) else {
            return;
        };
        let Some(id) =
            chat_focus::request(app.pending_focus.as_ref(), tab, true, app.focus_ready())
        else {
            return;
        };
        let outcome = match events::focus(snap, id) {
            None => return,
            Some(events::FocusStep::Viewing) => FocusOutcome::Done,
            Some(events::FocusStep::Send(ev)) => {
                match app.tabs[app.active].terminal_mut().send_tsp(&ev) {
                    Ok(_) => FocusOutcome::Done,
                    Err(deck_term::TspRefused::Held | deck_term::TspRefused::NotLive) => {
                        app.ctx
                            .request_repaint_after(std::time::Duration::from_millis(50));
                        return;
                    }
                    Err(err) => FocusOutcome::Refused(err),
                }
            }
        };
        app.finish_focus(outcome);
    }
}
