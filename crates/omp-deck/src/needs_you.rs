//! The title bar's **Needs you** inbox: every dialog an omp session waits on
//! (`ControllerInfo.pending_ui` over all controllers), answered in place with native controls.
//! The button shows only while something is pending (or the popover is open); answering never
//! focuses or switches tabs.

use deck_service::controller::SessionTarget;
use deck_service::ui_answer::UiAnswer;

/// What the popover asks the app to do.
#[derive(Debug)]
pub enum Action {
    Answer {
        target: SessionTarget,
        request: u64,
        answer: UiAnswer,
    },
    /// Show the session (the only action that switches tabs).
    Open(SessionTarget),
}
