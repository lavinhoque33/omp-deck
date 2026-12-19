//! Subagent identity and toast state displayed in chat.

use std::sync::Arc;
use std::time::{Duration, Instant};

/// The identity of one subagent, as the agents dashboard resolved it (transcript plus the
/// live overlay when the control link is up), reduced to what a chat row shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgentMeta {
    /// The registry id (the transcript file stem): what TSP tiles and agent rows name.
    pub id: String,
    /// `session_init.agent` ("task", "scout", …).
    pub agent: Option<String>,
    /// `provider/id` (latest model_change, else resolvedModel).
    pub model: Option<String>,
    /// Explicit thinking level, when the agent resolved one.
    pub thinking: Option<String>,
}

impl AgentMeta {
    pub fn of(a: &deck_core::agents::AgentSummary) -> AgentMeta {
        AgentMeta {
            id: a.id.clone(),
            agent: a.agent.clone(),
            model: a.model.clone(),
            thinking: crate::agent_model::agent_thinking(a).map(str::to_owned),
        }
    }
}

/// A toast from the document's ring, kept by `seq` so it shows for its whole `ttl` although omp
/// already deleted its node (and is not shown twice when the ring is read again).
#[derive(Debug, Clone, PartialEq)]
pub struct Toast {
    pub seq: u64,
    /// Cleaned for display once, when the toast is taken from the ring.
    pub text: Arc<str>,
    pub sub: Option<Arc<str>>,
    pub at: Instant,
    pub ttl: Duration,
}
