//! Since when a session has been waiting for the user: one entry per dialog omp lists, or one
//! for the session when omp only says so in its status.

use std::time::Duration;

use deck_core::ctl::{PendingUi, UiExtension};

use crate::gateway::protocol::Wait;

/// How long after joining a session that already ran its first waits may have begun earlier: the
/// status and the dialogs arrive a moment after the terminal does.
pub(super) const JOINING: Duration = Duration::from_secs(15);

#[derive(Default)]
pub(super) struct Waits {
    /// Since when omp's status has asked for the user, unless a dialog answered since then was
    /// the reason.
    status: Option<u64>,
    asked: bool,
    list: Vec<Wait>,
}

impl Waits {
    pub(super) fn list(&self) -> &[Wait] {
        &self.list
    }

    /// `asks`: omp's status says the user is needed. `listed`: live control reports the dialogs
    /// (`pending`, oldest first). `start`: when a wait seen for the first time began. True when
    /// [`Self::list`] changed.
    pub(super) fn observe(
        &mut self,
        asks: bool,
        listed: bool,
        pending: &[PendingUi],
        start: impl Fn() -> u64,
    ) -> bool {
        if !asks {
            self.status = None;
        } else if !self.asked {
            self.status = Some(start());
        }
        self.asked = asks;
        // A search the user opened waits for nobody.
        let dialogs = pending
            .iter()
            .filter(|p| !matches!(p.extension, Some(UiExtension::Search { .. })))
            .map(|p| p.id);
        let known = |w: &Wait| w.ui.is_some();
        if dialogs.clone().next().is_some() {
            if dialogs.clone().map(Some).eq(self.list.iter().map(|w| w.ui)) {
                return false;
            }
            // The status may have asked before the first dialog was listed.
            let carried = self.status.filter(|_| !self.list.iter().any(known));
            self.list = dialogs
                .map(|id| Wait {
                    ui: Some(id),
                    since_unix_ms: self
                        .list
                        .iter()
                        .find(|w| w.ui == Some(id))
                        .map(|w| w.since_unix_ms)
                        .or(carried)
                        .unwrap_or_else(&start),
                })
                .collect();
            return true;
        }
        if !pending.is_empty() {
            self.status = None;
        } else if let Some(first) = self
            .list
            .iter()
            .filter(|w| known(w))
            .map(|w| w.since_unix_ms)
            .min()
        {
            // Answered: the status follows in a moment. Without live control the wait goes on.
            self.status = (asks && !listed).then(|| self.status.unwrap_or(first));
        }
        let now = self.status.map(|since_unix_ms| Wait {
            ui: None,
            since_unix_ms,
        });
        if self.list.iter().eq(now.iter()) {
            return false;
        }
        self.list = now.into_iter().collect();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dialogs(ids: &[u64]) -> Vec<PendingUi> {
        ids.iter()
            .map(|id| {
                serde_json::from_value(serde_json::json!({"id": id, "kind": "confirm"})).unwrap()
            })
            .collect()
    }

    fn list(w: &Waits) -> Vec<(Option<u64>, u64)> {
        w.list().iter().map(|w| (w.ui, w.since_unix_ms)).collect()
    }

    #[test]
    fn answering_one_dialog_keeps_the_age_of_the_next() {
        let mut w = Waits::default();
        assert!(w.observe(true, true, &dialogs(&[4]), || 100));
        assert!(w.observe(true, true, &dialogs(&[4, 5]), || 200));
        assert!(!w.observe(true, true, &dialogs(&[4, 5]), || 300));
        assert!(w.observe(true, true, &dialogs(&[5]), || 400));
        assert_eq!(list(&w), [(Some(5), 200)]);
        // Answered; the status still says so for a moment, and that is no new wait.
        assert!(w.observe(true, true, &[], || 500));
        assert_eq!(list(&w), []);
        assert!(!w.observe(true, true, &[], || 510));
        assert!(!w.observe(false, true, &[], || 520));
        // The next question is one.
        assert!(w.observe(true, true, &[], || 600));
        assert_eq!(list(&w), [(None, 600)]);
    }

    #[test]
    fn the_status_and_the_dialog_it_announces_are_one_wait() {
        let mut w = Waits::default();
        assert!(w.observe(true, false, &[], || 100));
        assert_eq!(list(&w), [(None, 100)]);
        assert!(w.observe(true, true, &dialogs(&[1]), || 200));
        assert_eq!(list(&w), [(Some(1), 100)]);
        // Live control went away: still the same wait, now without its dialog.
        assert!(w.observe(true, false, &[], || 300));
        assert_eq!(list(&w), [(None, 100)]);
        assert!(w.observe(false, false, &[], || 400));
        assert_eq!(list(&w), []);
    }

    #[test]
    fn a_search_the_user_opened_is_not_a_wait() {
        let search: Vec<PendingUi> = vec![
            serde_json::from_value(serde_json::json!({
                "id": 1, "kind": "select",
                "extension": {"kind": "search", "query": "", "revision": 1, "more": false,
                    "error": null, "placeholder": "", "loading": false},
            }))
            .unwrap(),
        ];
        let mut w = Waits::default();
        w.observe(true, true, &search, || 100);
        assert_eq!(list(&w), []);
        assert!(!w.observe(true, true, &[], || 200));
    }
}
