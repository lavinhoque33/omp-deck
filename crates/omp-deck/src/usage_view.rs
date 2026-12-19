//! The Usage view (omp's `/usage`, natively): a modal with an Overview (stats strip, quota cards,
//! activity heatmap), a Details tab (per-account limit tables, top models) and an Accounts tab
//! (the order omp uses a provider's accounts in, and the focused tab's pin), plus the compact
//! quota cards the status-bar chip shows on hover.
//!
//! Everything painted here is pre-formatted by [`crate::usage_state`]; this module only lays out.

pub(crate) mod stored;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use deck_core::usage::{AccountPolicy, OAuthIdentity};

use crate::usage_state::{DraftRow, Summary};

/// Which page of the view is showing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Page {
    #[default]
    Overview,
    Details,
    Accounts,
    /// omp's `/usage reset`: the banked rate-limit resets.
    Resets,
}

#[derive(Default)]
pub struct ViewState {
    pub page: Page,
    /// Unsaved Accounts-page edits per provider, top first.
    pub drafts: HashMap<String, Vec<DraftRow>>,
    /// The provider whose rules are being written.
    pub saving: Option<String>,
    /// A saved provider's draft stays up until a summary other than this one (by address) arrives,
    /// so the old order does not flash back while omp's usage is re-read.
    pub saved: Option<(String, usize)>,
    /// A pin/unpin is waiting for the omp session.
    pub pinning: bool,
    /// The Saved resets page: what omp lists, and a spend in flight.
    pub resets: crate::usage_resets::ResetsState,
}

impl ViewState {
    /// `provider`'s rules were written while `summary` was showing.
    pub fn saved(&mut self, provider: String, summary: Option<&Arc<Summary>>) {
        match summary {
            Some(s) => self.saved = Some((provider, Arc::as_ptr(s) as usize)),
            None => {
                self.drafts.remove(&provider);
            }
        }
    }
}

#[derive(Clone)]
pub enum UsageAction {
    Close,
    Refresh,
    /// Run omp's official installer (omp was not found).
    InstallOmp,
    /// Replace `provider`'s `auth.accountPolicies` entries (empty: omp's automatic order).
    SaveAccounts {
        provider: String,
        name: String,
        policies: Vec<AccountPolicy>,
    },
    /// Pin the focused tab's session to a stored account of `provider` (`None`: unpin).
    Pin {
        provider: String,
        credential: Option<String>,
        label: Option<String>,
    },
    /// Read the saved resets of every stored account.
    LoadResets,
    /// Spend one saved reset of the stored account `credential` of `provider` (the app asks
    /// `question` first).
    SpendReset {
        provider: String,
        credential: String,
        question: String,
    },
    /// Open the login wizard, preselecting a login or store id.
    Login(Option<String>),
    /// Put `account` (named `label`) first among `provider`'s accounts (`name`) in omp's account
    /// order: globally, or for `project` only.
    Prefer {
        provider: String,
        name: String,
        account: OAuthIdentity,
        label: String,
        project: Option<PathBuf>,
    },
    /// Log out the stored credential `credential_id` (omp's login id `provider`; the app asks
    /// first, naming `label` of `name`).
    Logout {
        provider: String,
        credential_id: i64,
        label: String,
        name: String,
    },
}
