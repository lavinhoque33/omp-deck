//! Settings → OmpDeck → Notifications: the toggles and the test button.

#[derive(Debug, PartialEq, Eq)]
pub enum NotifyAction {
    Desktop(bool),
    TurnFinished(bool),
    Attention(bool),
    Exited(bool),
    AgentMessages(bool),
    GithubRuns(bool),
    OnlyWhenUnfocused(bool),
    WhileViewing(bool),
    Sound(bool),
    /// Show a notification now.
    Test,
}
