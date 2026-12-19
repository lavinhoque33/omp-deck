//! Resume mode of the session manager (omp's `/resume` picker, natively): the sessions of the
//! current project — bookmarked first, then newest — or every project, or a Claude Code / Codex
//! source to import from. The primary action resumes the pick into the tab the manager was
//! opened from; the secondary one opens it in a tab of its own. Every row carries its actions as
//! hover buttons and in a context menu.
//!
//! State and rules are in [`crate::resume_model`]; this module lays out and paints and returns
//! [`SessionsAction`]s.

use deck_core::omp::ForeignSession;

use super::{SessionsAction, ViewInput, ViewState, row_key_action};
use crate::resume_model::{Flow, ForeignLoad, Pick, ResumeState, Source, Then};
use crate::sessions_model::{Model, Row};

/// The picked list entry, resolved.
#[derive(Clone, Copy)]
pub(crate) enum Cur<'a> {
    Omp(&'a Row),
    Foreign(&'a ForeignSession),
}

// ------------------------------------------------------------------ picking

/// The entry the pick names, if the list still holds it.
pub(crate) fn current<'a>(model: &'a Model, r: &'a ResumeState) -> Option<Cur<'a>> {
    match (&r.pick, r.source) {
        (Some(Pick::Session(p)), Source::Omp) => model.row_by_path(p).map(Cur::Omp),
        (Some(Pick::Foreign(id)), Source::Foreign(f)) => match r.foreign(f) {
            ForeignLoad::Ready(l) => l.iter().find(|s| s.id == *id).map(Cur::Foreign),
            _ => None,
        },
        _ => None,
    }
}

/// Position of the pick in the list.
pub(crate) fn pick_pos(model: &Model, r: &ResumeState) -> Option<usize> {
    let order = r.order();
    match (&r.pick, r.source) {
        (Some(Pick::Session(p)), Source::Omp) => order
            .iter()
            .position(|&i| model.rows().get(i).is_some_and(|row| row.path() == p)),
        (Some(Pick::Foreign(id)), Source::Foreign(f)) => match r.foreign(f) {
            ForeignLoad::Ready(l) => order
                .iter()
                .position(|&i| l.get(i).is_some_and(|s| s.id == *id)),
            _ => None,
        },
        _ => None,
    }
}

/// The entry at list position `pos`, as a pick.
pub(crate) fn pick_at(model: &Model, r: &ResumeState, pos: usize) -> Option<Pick> {
    let i = *r.order().get(pos)?;
    match r.source {
        Source::Omp => model
            .rows()
            .get(i)
            .map(|row| Pick::Session(row.path().to_path_buf())),
        Source::Foreign(f) => match r.foreign(f) {
            ForeignLoad::Ready(l) => l.get(i).map(|s| Pick::Foreign(s.id.clone())),
            _ => None,
        },
    }
}

/// Brings the list up to date and keeps a valid selection, defaulting to its first entry.
pub(crate) fn sync(model: &Model, st: &mut ViewState) {
    let r = &mut st.resume;
    match r.source {
        Source::Omp => r.ensure_order(model.cells_rev(), |scope, text| {
            model.resume_order(scope, text)
        }),
        Source::Foreign(f) => r.ensure_foreign_order(f),
    }
    if pick_pos(model, r).is_none() {
        r.pick = pick_at(model, r, 0);
    }
}

/// Moves the pick by `step` entries, clamped to the list.
pub(crate) fn move_pick(model: &Model, r: &mut ResumeState, step: isize) {
    let n = r.order().len();
    if n == 0 {
        return;
    }
    let cur = pick_pos(model, r).unwrap_or(0);
    let pos = cur.saturating_add_signed(step).min(n - 1);
    if let Some(p) = pick_at(model, r, pos) {
        r.pick = Some(p);
    }
}

// ------------------------------------------------------------------ actions

/// Resume `cur` into the origin tab (an imported session first).
pub(crate) fn resume_action(cur: Cur<'_>, input: &ViewInput<'_>) -> Option<SessionsAction> {
    if !input.omp || input.here.is_err() {
        return None;
    }
    Some(match cur {
        Cur::Omp(row) => SessionsAction::ResumeHere(row.path().to_path_buf()),
        Cur::Foreign(s) => SessionsAction::ImportForeign {
            source: s.source,
            id: s.id.clone(),
            cwd: s.cwd.clone(),
            then: Then::ResumeHere,
        },
    })
}

/// Open `cur` in a tab of its own (an imported session first).
pub(crate) fn open_action(cur: Cur<'_>, input: &ViewInput<'_>) -> Option<SessionsAction> {
    if !input.omp {
        return None;
    }
    Some(match cur {
        Cur::Omp(row) => SessionsAction::Open(row.path().to_path_buf()),
        Cur::Foreign(s) => SessionsAction::ImportForeign {
            source: s.source,
            id: s.id.clone(),
            cwd: s.cwd.clone(),
            then: Then::NewTab,
        },
    })
}

/// Enter / double-click: resume here; with nowhere to resume into, open in a new tab.
pub(crate) fn primary_action(cur: Cur<'_>, input: &ViewInput<'_>) -> Option<SessionsAction> {
    resume_action(cur, input).or_else(|| open_action(cur, input))
}

/// The tooltip of the Resume here button: what it does, or why it cannot.
pub(crate) fn resume_tip(input: &ViewInput<'_>) -> String {
    match input.here {
        Ok(title) => format!("Resume here — switch the tab “{title}” to this session (Enter)"),
        Err(why) => why.to_owned(),
    }
}

/// The keys resume mode reacts to, as one frame's worth (the toolkit reads them, the rules are
/// [`apply_keys`]).
#[derive(Clone, Copy, Debug, Default)]
pub struct ResumeKeys {
    /// Esc: clears the filter, then closes the manager.
    pub escape: bool,
    /// Arrows and Page keys: how far the pick moves.
    pub step: isize,
    /// Enter: the primary action.
    pub enter: bool,
    /// Ctrl+R, Alt+K, Alt+Shift+K, Ctrl+D on the pick.
    pub row: Option<super::RowKey>,
}

/// Applies Resume mode keyboard actions without changing the active session until requested.
pub(crate) fn apply_keys(
    model: &Model,
    st: &mut ViewState,
    input: &ViewInput<'_>,
    keys: ResumeKeys,
    out: &mut Vec<SessionsAction>,
) {
    let r = &mut st.resume;
    if keys.escape {
        if r.filter.is_empty() {
            out.push(SessionsAction::Close);
            return;
        }
        r.filter.clear();
    }
    if keys.step != 0 {
        move_pick(model, r, keys.step);
    }
    if !r.flow.is_idle() {
        return;
    }
    let Some(cur) = current(model, r) else {
        return;
    };
    if keys.enter
        && let Some(a) = primary_action(cur, input)
    {
        out.push(a);
    }
    if let (Some(key), Cur::Omp(row)) = (keys.row, cur)
        && let Some(a) = row_key_action(key, row, input)
    {
        out.push(a);
    }
}

/// What the primary action is doing, for the footer.
pub fn flow_text(r: &ResumeState) -> String {
    match &r.flow {
        Flow::Idle => String::new(),
        Flow::Resuming { force: false, .. } => "Resuming the session in the tab…".to_owned(),
        Flow::Resuming { force: true, .. } => "Stopping the turn, then resuming…".to_owned(),
        Flow::AskingForce { .. } => "Waiting for your answer…".to_owned(),
        Flow::Importing { .. } => format!("Importing from {}…", r.source.label()),
        Flow::Listing { .. } => "Opening the imported session…".to_owned(),
    }
}
