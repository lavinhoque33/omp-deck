//! The agent inspector popup: facts header plus Transcript / Output / Task tabs. The transcript
//! topic is followed exactly as long as the popup lives (the app subscribes and feeds it); the
//! output file is read on a worker thread.

use std::path::PathBuf;
use std::sync::Arc;

use deck_core::agents::{AgentSummary, TranscriptItem};

use crate::agent_output::OutputPane;
use crate::transcript_view::Anchor;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PopupTab {
    Transcript,
    Output,
    Task,
}

pub struct PopupState {
    /// The session file whose subagent this is.
    pub session: PathBuf,
    pub agent_id: String,
    pub tab: PopupTab,
    /// The transcript file followed through the gateway.
    pub transcript_path: PathBuf,
    /// The gateway's transcript, as last fed by the app.
    pub(crate) items: Arc<Vec<TranscriptItem>>,

    pub(crate) native_anchor: Option<Anchor>,
    items_revision: u64,
    /// The cache revision of the topic last taken (0 = nothing yet).
    pub fed: u64,
    pub(crate) output: OutputPane,
    /// The chat composer's text; the app clears it once omp accepted the message.
    pub draft: String,
}

impl PopupState {
    /// Opens the inspector for `agent`; the app follows its transcript topic.
    pub fn new(session: PathBuf, agent: &AgentSummary, tab: PopupTab) -> PopupState {
        PopupState {
            session,
            agent_id: agent.id.clone(),
            tab,
            transcript_path: agent.path.clone(),
            items: Arc::default(),

            native_anchor: None,
            items_revision: 0,
            fed: 0,
            output: OutputPane::new(),
            draft: String::new(),
        }
    }

    /// Opens the transcript at `anchor` (the Activity tab's row) instead of the end.
    pub fn at(mut self, anchor: Anchor) -> PopupState {
        self.native_anchor = Some(anchor);
        self
    }

    /// A newer transcript from the gateway (`fed` = its cache revision).
    pub fn feed(&mut self, fed: u64, revision: u64, items: Vec<TranscriptItem>) {
        self.fed = fed;
        self.items_revision = revision;
        self.items = Arc::new(items);
    }
}
