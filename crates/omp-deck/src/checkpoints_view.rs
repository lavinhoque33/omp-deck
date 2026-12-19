//! The **Checkpoints** section of the Changes panel: the repo snapshots OmpDeck's extension took
//! before each agent turn's first edit (newest first), a diff-stat preview of what rolling back
//! would change, and "Roll back to here". The list comes from the gateway's
//! `Topic::Checkpoints(session file)`; the app glue lives in `app/changes.rs`.

use std::path::PathBuf;

use deck_core::checkpoints::{Checkpoint, CheckpointKind, FileDelta};
use deck_service::gateway::protocol::CheckpointsView;

/// What rolling back to a checkpoint would change, as last asked of the gateway.
#[derive(Debug, Default)]
pub enum Preview {
    #[default]
    Idle,
    Loading(u32),
    /// The first rows (the gateway caps them) and the full changed-file count.
    Ready(u32, Vec<FileDelta>, u32),
    Failed(u32, String),
}

impl Preview {
    pub fn seq(&self) -> Option<u32> {
        match self {
            Preview::Idle => None,
            Preview::Loading(s) | Preview::Ready(s, ..) | Preview::Failed(s, _) => Some(*s),
        }
    }
}

/// The section's state, kept in the Changes panel's view state.
#[derive(Default)]
pub struct State {
    /// The session file whose checkpoints are listed (`None`: the active tab has none).
    pub session: Option<PathBuf>,
    /// The gateway's list (`None` until it arrived).
    pub view: Option<CheckpointsView>,
    pub preview: Preview,
    /// Why "Roll back" is unavailable right now (a turn runs, the session is not live …).
    pub blocked: Option<String>,
    /// A restore to this checkpoint is in flight.
    pub restoring: Option<u32>,
    /// Checkpoints are switched off in Settings (new sessions take none).
    pub disabled: bool,
}

impl State {
    /// Points the section at `session`; a different file drops the list and the preview.
    pub fn retarget(&mut self, session: Option<PathBuf>) -> bool {
        if self.session == session {
            return false;
        }
        self.session = session;
        self.view = None;
        self.preview = Preview::Idle;
        self.restoring = None;
        true
    }
}

/// The confirmation text of a rollback that changes `n` files.
pub fn confirm_body(c: &Checkpoint, n: usize) -> String {
    let files = match n {
        0 => "No files differ from this checkpoint".to_owned(),
        1 => "1 file will change".to_owned(),
        n => format!("{n} files will change"),
    };
    format!(
        "{files}: the working tree is reset to how it was {}.\n\nA safety checkpoint of the current state is taken first, so this rollback can be undone from the Checkpoints list. Staged changes in git's index are kept.",
        match c.kind {
            CheckpointKind::Turn => "before that turn",
            CheckpointKind::Rollback => "before that rollback",
        }
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retargeting_to_another_session_drops_list_and_preview() {
        let mut st = State {
            session: Some("/a".into()),
            view: Some(CheckpointsView::default()),
            preview: Preview::Loading(3),
            ..State::default()
        };
        assert!(!st.retarget(Some("/a".into())));
        assert!(st.view.is_some());
        assert!(st.retarget(Some("/b".into())));
        assert!(st.view.is_none());
        assert_eq!(st.preview.seq(), None);
    }
}
