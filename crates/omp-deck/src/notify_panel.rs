//! The title bar's notification bell (count badge) and its inbox popover.

use deck_service::controller::SessionTarget;
use deck_service::gateway::protocol::InboxEntry;

/// What the popover asks the app to do.
#[derive(Debug, PartialEq, Eq)]
pub enum PanelAction {
    /// Activate the tab, raise the window, drop the entry.
    Open(SessionTarget),
    Dismiss(SessionTarget),
    /// Show the pending agent review request `request` (its tab and the Changes panel).
    OpenReview(u64),
    /// Close the popover and open Settings → OmpDeck → Notifications.
    Settings,
    ClearAll,
}

/// A pending agent review request, kept by this window (the gateway's inbox has no entry for
/// it): shown above the inbox entries until it is answered or cancelled.
pub struct ReviewNote {
    pub request: u64,
    /// Kind `AgentMessage` with the title "Review requested" and the agent's summary as body.
    pub entry: InboxEntry,
}
