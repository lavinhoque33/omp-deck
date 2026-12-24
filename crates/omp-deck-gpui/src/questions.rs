//! Native decisions use the shared desktop answer model. A draft belongs to one gateway
//! session generation and request, not to a queue position or the currently focused tab.
pub(crate) mod rich;
mod view;

use crate::{Composer, Deck};
use deck_core::ctl::{PendingUi, PendingUiKind};
use deck_service::{
    controller::SessionTarget, gateway::protocol::ControllerInfo, ui_answer::UiAnswer,
};
use desktop::needs_you_model::{self as model, Draft, FormDraft};
use gpui::*;
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};

const SENT_HOLD: Duration = Duration::from_secs(6);
type Key = (SessionTarget, u64);

#[derive(Default)]
pub(super) struct Inbox {
    source: Option<Arc<Vec<ControllerInfo>>>,
    active: Option<Key>,
    selected: Option<Key>,
    /// Dialogs listed by any session, and what the queue shows of them and of sessions waiting
    /// in their own tab.
    dialogs: usize,
    count: usize,
    drafts: HashMap<Key, State>,
    focus: Option<FocusHandle>,
    queue_scroll: [ScrollHandle; 2],
    queue_compact: Option<bool>,
    pub open: bool,
}

struct State {
    draft: Draft,
    editors: HashMap<usize, Entity<Composer>>,
    scroll: ScrollHandle,
    sent: Option<Instant>,
    attempted: bool,
    touched: HashSet<usize>,
    reviewed: HashSet<usize>,
    collapsed: HashSet<Group>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Group {
    Choices,
    Answer,
    Approval,
    Ask(usize),
    Section(usize),
    ExtraFields,
    Verdict(usize),
}

fn find_request<'a>(
    source: &'a [ControllerInfo],
    (target, id): &Key,
) -> Option<(&'a ControllerInfo, &'a PendingUi)> {
    let controller = source.iter().find(|c| &c.target == target)?;
    Some((
        controller,
        controller.pending_ui.iter().find(|p| p.id == *id)?,
    ))
}

fn ask_surface(n: &desktop::snap::SNode) -> bool {
    matches!(n.role(), "omp.ask.card" | "omp.editor.ask")
}

fn visit_asks<'a>(
    snap: &'a desktop::snap::Snap,
    root: &'a desktop::snap::SNode,
    visit: &mut impl FnMut(&'a desktop::snap::SNode),
) {
    for node in snap.kids(root).filter(|n| !n.hidden()) {
        if ask_surface(node) {
            visit(node);
        } else {
            visit_asks(snap, node, visit);
        }
    }
}

impl Inbox {
    pub fn count(&self) -> usize {
        self.count
    }

    /// How long the user has been waited for, from the first full minute on.
    pub fn age(&self) -> Option<String> {
        let source = self.source.as_deref()?;
        model::waiting(source).first()?.age(SystemTime::now())
    }

    pub(super) fn replacement<'a>(&self, snap: &'a desktop::snap::Snap) -> Option<&'a str> {
        if !self.open {
            return None;
        }
        let key @ (target, id) = self.selected.as_ref()?;
        let (controller, request) = find_request(self.source.as_deref()?, key)?;
        if self
            .active
            .as_ref()
            .is_none_or(|(active, _)| active != target)
            || !matches!(request.kind, PendingUiKind::Ask | PendingUiKind::Form)
        {
            return None;
        }
        let mut exact = None;
        let mut candidate = None;
        let mut count = 0;
        let mut see = |ask: &'a desktop::snap::SNode| {
            count += 1;
            if let Some(value) = ask.get("requestId") {
                if value.as_u64().or_else(|| value.as_str()?.parse().ok()) == Some(*id) {
                    exact = Some(ask.id.as_str());
                }
            } else if count == 1 {
                candidate = Some(ask.id.as_str());
            }
        };
        for region in ["main", "dock", "layer"] {
            if let Some(root) = snap.region(region) {
                if region == "main" {
                    snap.kids(root)
                        .filter(|n| !n.hidden() && ask_surface(n))
                        .for_each(&mut see);
                } else {
                    visit_asks(snap, root, &mut see);
                }
            }
        }
        // Older omp versions don't publish a controller request ID on the TSP node.
        // Only infer correspondence when one request and one ask are visible.
        exact.or(if count == 1 && controller.pending_ui.len() == 1 {
            candidate
        } else {
            None
        })
    }

    /// The shell command `target`'s waiting approval was asked for, whole and as called; `None`
    /// when that is not certain (several approvals wait, or no live control reports them).
    pub(super) fn approval_command(&self, target: &SessionTarget) -> Option<&str> {
        let controller = self
            .source
            .as_deref()?
            .iter()
            .find(|c| &c.target == target)?;
        let mut waiting = controller
            .pending_ui
            .iter()
            .filter_map(|p| p.approve.as_ref());
        let approval = waiting.next()?;
        if waiting.next().is_some() {
            return None;
        }
        approval.command.as_deref()
    }

    fn select(&mut self, key: Option<Key>) {
        if self.selected != key {
            self.selected = key;
            self.focus = None;
        }
    }

    pub fn sync(
        &mut self,
        source: Option<Arc<Vec<ControllerInfo>>>,
        active: Option<&SessionTarget>,
    ) {
        let entries = source.as_deref().map(Vec::as_slice).unwrap_or_default();
        let waiting = model::waiting(entries);
        // What is answered in the tab (a plan review) is not covered by a note saying so.
        let current = waiting
            .iter()
            .filter(|w| Some(&w.controller.target) == active)
            .find_map(|w| Some((w.controller.target.clone(), w.ui?.id)));
        if current != self.active && current.is_some() {
            if !self.open {
                self.focus = None;
            }
            self.open = true;
            self.select(current.clone());
        }
        self.active = current;
        let dialogs = entries.iter().map(|c| c.pending_ui.len()).sum();
        if dialogs == 0 && self.dialogs != 0 {
            self.open = false;
        }
        self.dialogs = dialogs;
        self.count = waiting.len();
        self.drafts
            .retain(|k, _| find_request(entries, k).is_some());
        if self
            .selected
            .as_ref()
            .is_none_or(|k| find_request(entries, k).is_none())
        {
            self.select(
                waiting
                    .iter()
                    .find_map(|w| Some((w.controller.target.clone(), w.ui?.id))),
            );
        }
        if !self.open {
            self.focus = None;
        }
        self.source = source;
    }
}

impl State {
    fn new(p: &PendingUi) -> Self {
        Self {
            draft: model::initial(p),
            editors: HashMap::new(),
            scroll: ScrollHandle::new(),
            sent: None,
            attempted: false,
            touched: HashSet::new(),
            reviewed: HashSet::new(),
            collapsed: HashSet::new(),
        }
    }

    fn sending(&self) -> bool {
        self.sent.is_some_and(|at| at.elapsed() < SENT_HOLD)
    }

    fn editor_value(&self, i: usize) -> &str {
        match &self.draft {
            Draft::Text(value) => value,
            Draft::Ask(questions) => &questions[i].custom,
            Draft::Form { fields, .. } => match &fields[i] {
                FormDraft::Text(value) | FormDraft::Choice { other: value, .. } => value,
            },
            Draft::None => "",
        }
    }

    fn editor(&mut self, key: &Key, i: usize, cx: &mut Context<Deck>) -> Entity<Composer> {
        self.editor_with_mode(key, i, false, cx)
    }

    fn editor_with_mode(
        &mut self,
        key: &Key,
        i: usize,
        single_line: bool,
        cx: &mut Context<Deck>,
    ) -> Entity<Composer> {
        if let Some(editor) = self.editors.get(&i) {
            return editor.clone();
        }
        let initial = self.editor_value(i);
        let editor = if single_line {
            let deck = cx.weak_entity();
            let request = key.clone();
            cx.new(|cx| {
                Composer::single_line(
                    initial,
                    move |window, cx| {
                        let (deck, request) = (deck.clone(), request.clone());
                        window.defer(cx, move |window, cx| {
                            let _ = deck.update(cx, |deck, cx| {
                                deck.respond(&request, &Change::Submit, window, cx);
                            });
                        });
                    },
                    cx,
                )
            })
        } else {
            cx.new(|cx| Composer::field(initial, cx))
        };
        let key = key.clone();
        cx.observe(&editor, move |deck, editor, cx| {
            let inbox = &mut deck.questions;
            let Some((_, p)) = inbox.source.as_deref().and_then(|s| find_request(s, &key)) else {
                return;
            };
            if let Some(state) = inbox.drafts.get_mut(&key)
                && state.update_editor(p, i, editor.read(cx).value())
            {
                cx.notify();
            }
        })
        .detach();
        self.editors.insert(i, editor.clone());
        editor
    }

    fn update_editor(&mut self, p: &PendingUi, i: usize, value: &str) -> bool {
        let slot = match &mut self.draft {
            Draft::Text(value) => value,
            Draft::Ask(questions) => &mut questions[i].custom,
            Draft::Form { fields, .. } => match &mut fields[i] {
                FormDraft::Text(text) => text,
                FormDraft::Choice { other, .. } => other,
            },
            Draft::None => return false,
        };
        if slot.as_str() == value {
            return false;
        }
        *slot = value.to_owned();
        if let Draft::Form { fields, .. } = &mut self.draft
            && let Some(field) = p.form.as_ref().and_then(|form| form.fields.get(i))
        {
            self.touched.insert(i);
            model::pick_form_other(field, &mut fields[i]);
        }
        true
    }

    fn reveal_errors(&mut self, p: &PendingUi) {
        match &self.draft {
            Draft::Ask(questions) => self.collapsed.retain(|group| match *group {
                Group::Ask(i) => model::ask_answered(&questions[i]),
                _ => true,
            }),
            Draft::Form { fields, .. } => {
                if let Some(form) = &p.form {
                    self.collapsed.retain(|group| match *group {
                        Group::Section(i) => !form.sections[i].blocks.iter().any(|block| {
                            let deck_core::ctl::UiFormBlock::Field { field } = block else {
                                return false;
                            };
                            let i = *field as usize;
                            form.fields.get(i).is_some_and(|f| {
                                model::form_field_error(f, fields.get(i)).is_some()
                            })
                        }),
                        Group::ExtraFields => false,
                        _ => true,
                    });
                }
            }
            _ => {}
        }
    }

    fn answer(&self, p: &PendingUi) -> Option<UiAnswer> {
        match &self.draft {
            Draft::None => None,
            Draft::Text(value) => Some(model::text_answer(p.kind, value)),
            Draft::Ask(questions) => model::ask_answer(&p.questions, questions),
            Draft::Form { fields, cards } => model::form_answer(p.form.as_ref()?, fields, cards),
        }
    }
}

enum Change {
    Choice(usize, usize),
    ClearSelection(usize),
    Other(usize),
    Card(usize, Option<bool>),
    Send(UiAnswer),
    Submit,
}

impl Deck {
    fn respond(&mut self, key: &Key, change: &Change, window: &mut Window, cx: &mut Context<Self>) {
        if !self.questions.open || self.questions.selected.as_ref() != Some(key) {
            return;
        }
        let Some(source) = self.desktop.controllers() else {
            return;
        };
        let Some((_, p)) = find_request(&source, key) else {
            return;
        };
        let Some(state) = self.questions.drafts.get_mut(key) else {
            return;
        };
        if state.sending() {
            return;
        }
        let answer = match change {
            Change::Choice(i, j) => {
                match &mut state.draft {
                    Draft::Ask(drafts) => {
                        model::toggle_ask(&p.questions[*i], &mut drafts[*i], *j as u32)
                    }
                    Draft::Form { fields, .. } => {
                        if let Some(form) = &p.form {
                            model::toggle_form_option(&form.fields[*i], &mut fields[*i], *j as u32);
                            state.touched.insert(*i);
                        }
                    }
                    _ => {}
                }
                None
            }
            Change::ClearSelection(i) => {
                if let Draft::Form { fields, .. } = &mut state.draft
                    && let FormDraft::Choice { checked, .. } = &mut fields[*i]
                {
                    checked.clear();
                    state.touched.insert(*i);
                }
                None
            }
            Change::Other(i) => {
                if let Draft::Form { fields, .. } = &mut state.draft
                    && let Some(form) = &p.form
                {
                    model::pick_form_other(&form.fields[*i], &mut fields[*i]);
                    state
                        .editor(key, *i, cx)
                        .update(cx, |e, cx| e.focus(window, cx));
                }
                None
            }
            Change::Card(i, verdict) => {
                if let Draft::Form { cards, .. } = &mut state.draft {
                    cards[*i] = *verdict;
                    state.reviewed.insert(*i);
                }
                None
            }
            Change::Send(answer) => Some(answer.clone()),
            Change::Submit => {
                // Capture the current editor value even if its observation has not run yet.
                let count = match &state.draft {
                    Draft::Form { fields, .. } => fields.len(),
                    Draft::Ask(questions) => questions.len(),
                    _ => 1,
                };
                for i in 0..count {
                    if let Some(editor) = state.editors.get(&i).cloned() {
                        state.update_editor(p, i, editor.read(cx).value());
                    }
                }
                state.attempted = true;
                let answer = state.answer(p);
                if answer.is_none() {
                    state.reveal_errors(p);
                }
                answer
            }
        };
        if let Some(answer) = answer {
            let now = Instant::now();
            state.sent = Some(now);
            if let Some(focus) = &self.questions.focus {
                focus.focus(window, cx);
            }
            self.desktop.answer(key.0.clone(), key.1, answer);
            let key = key.clone();
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(SENT_HOLD).await;
                let _ = this.update(cx, |deck, cx| {
                    if let Some(state) = deck.questions.drafts.get_mut(&key)
                        && state.sent == Some(now)
                    {
                        state.sent = None;
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::{ControllerInfo, Inbox};
    use std::sync::Arc;

    fn session(dialog: serde_json::Value) -> ControllerInfo {
        serde_json::from_value(serde_json::json!({
            "target": super::SessionTarget {
                epoch: deck_service::controller::ServiceEpoch([1; 16]),
                key: deck_service::controller::SessionKey::tmux("omp-deck-test-1", "s"),
                generation: 1,
            },
            "role": "Session", "label": "s", "cwd": "/p", "session_path": null,
            "backend": "Direct", "title": null, "activity": "Idle", "exit_code": null,
            "status": "Idle", "busy": false, "current_model": null, "pending_switch": null,
            "assumed_switch": null, "ctl_expect": true, "live_control": true,
            "spawned_unix_ms": 1, "ctl_key": null, "live_cwd": null, "requests": [],
            "views": 0, "controlled": false, "pending_ui": [dialog],
        }))
        .expect("session")
    }

    #[test]
    fn a_plan_review_is_not_covered_by_the_decision_center() {
        let shown = |dialog| {
            let session = session(dialog);
            let target = session.target.clone();
            let mut inbox = Inbox::default();
            inbox.sync(Some(Arc::new(vec![session])), Some(&target));
            (inbox.open, inbox.count())
        };
        let plan = serde_json::json!({
            "id": 1, "kind": "select", "title": "Plan",
            "extension": { "kind": "plan", "revision": 1, "refine": null },
        });
        // Counted, and answered where it is shown.
        assert_eq!(shown(plan), (false, 1));
        let question = serde_json::json!({ "id": 1, "kind": "confirm", "title": "Go on?" });
        assert_eq!(shown(question), (true, 1));
    }
}
