//! A finish can include a prompt, a merge, session moves and removal. Nothing here is a
//! command: the old journal entry is still uncertain, and only a new Finish authorizes work.
use super::*;
use crate::gateway::protocol::{OrchInterrupted, Outcome};
use serde::{Deserialize, Serialize};
use std::sync::Mutex;

pub(in crate::gateway::engine) const FILE: &str = "finish-state.json";
const RETAIN_MS: u64 = 14 * 24 * 60 * 60 * 1000;
const HISTORY: usize = 128;

#[derive(Clone, Serialize, Deserialize)]
struct Record {
    key: RequestKey,
    worktree: Worktree,
    handles: Vec<String>,
    phase: OrchFinish,
    at: u64,
}

/// Whether this version understands a [`FILE`].
pub(in crate::gateway::engine) fn readable(bytes: &[u8]) -> Result<(), String> {
    serde_json::from_slice::<Vec<Record>>(bytes)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

impl Record {
    fn interruption(&self) -> Option<OrchInterrupted> {
        let phase = match &self.phase {
            OrchFinish::Queued { ahead } => format!("queued with {ahead} ahead"),
            OrchFinish::Merging => "merging or removing the worktree".into(),
            OrchFinish::Blocked { reason } => format!("blocked: {reason}"),
            OrchFinish::Done { .. } => return None,
        };
        Some(OrchInterrupted {
            worktree: self.worktree.clone(),
            reason: format!(
                "Gateway restarted while {phase}. Check the branch and session before requesting Finish again. Nothing was replayed."
            ),
        })
    }
}

/// Serializes snapshot replacement on workers. An older writer that starts late cannot
/// overwrite a later state, including the final flush at shutdown.
#[derive(Default)]
pub(super) struct Ledger {
    records: Vec<Record>,
    revision: u64,
    submitted: u64,
    saving: bool,
    failure: Option<String>,
    written: Arc<Mutex<u64>>,
    previous: Vec<OrchInterrupted>,
}

impl Ledger {
    fn restore(
        &mut self,
        file: &Path,
        journal: &crate::gateway::journal::Journal,
        now: u64,
    ) -> std::io::Result<HashMap<String, OrchFinish>> {
        let bytes = match std::fs::read(file) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(HashMap::new()),
            Err(e) => return Err(e),
        };
        self.records = serde_json::from_slice(&bytes).map_err(std::io::Error::other)?;
        self.records
            .retain(|r| now.saturating_sub(r.at) < RETAIN_MS);
        let mut outcomes = HashMap::new();
        for record in &mut self.records {
            // The journal can be newer than the last completed background snapshot.
            if !matches!(record.phase, OrchFinish::Done { .. }) {
                let outcome = match journal.lookup(&record.key) {
                    Ok(Some(Outcome::Recorded { succeeded: true })) => Some("completed"),
                    Ok(Some(Outcome::Recorded { succeeded: false })) => Some("failed"),
                    Ok(Some(Outcome::Cancelled)) => Some("cancelled"),
                    _ => None,
                };
                if let Some(outcome) = outcome {
                    record.phase = OrchFinish::Done {
                        outcome: outcome.into(),
                    };
                }
            }
            let state = if let Some(item) = record.interruption() {
                let reason = item.reason.clone();
                self.previous.push(item);
                OrchFinish::Blocked { reason }
            } else {
                record.phase.clone()
            };
            for handle in &record.handles {
                outcomes.insert(handle.clone(), state.clone());
            }
        }
        Ok(outcomes)
    }

    pub(super) fn dismiss(&mut self, path: &Path) {
        self.previous.retain(|i| i.worktree.path != path);
        let before = self.records.len();
        self.records.retain(|r| r.worktree.path != path);
        if self.records.len() != before {
            self.revision += 1;
        }
    }

    fn update(&mut self, record: Record) {
        if self
            .records
            .iter()
            .any(|r| r.key == record.key && r.phase == record.phase)
        {
            return;
        }
        self.dismiss(&record.worktree.path);
        self.records.push(record);
        // Never evict an in-flight job to make space for completed history.
        if self.records.len() > HISTORY
            && let Some(i) = self
                .records
                .iter()
                .position(|r| matches!(r.phase, OrchFinish::Done { .. }))
        {
            self.records.remove(i);
        }
        self.revision += 1;
    }

    pub(super) fn saved(&mut self, result: std::io::Result<()>) {
        self.saving = false;
        self.failure = result
            .err()
            .map(|err| format!("Cannot persist finish state: {err}"));
        if let Some(message) = &self.failure {
            log::warn!("{message}");
        }
    }

    pub(super) fn ready(&self) -> Result<bool, String> {
        if self.saving || self.revision != self.submitted {
            return Ok(false);
        }
        match &self.failure {
            Some(message) => Err(message.clone()),
            None => Ok(true),
        }
    }

    fn save(&self, file: PathBuf) -> impl FnOnce() -> std::io::Result<()> + Send + 'static {
        let written = Arc::clone(&self.written);
        let revision = self.revision;
        let records = self.records.clone();
        move || {
            let mut last = written.lock().unwrap_or_else(|e| e.into_inner());
            if *last >= revision {
                return Ok(());
            }
            let bytes = serde_json::to_vec(&records).map_err(std::io::Error::other)?;
            crate::gateway::write_private(&file, &bytes)?;
            *last = revision;
            Ok(())
        }
    }
}

impl Engine {
    pub(in crate::gateway::engine) fn restore_finish_state(&mut self) {
        match self.worktree.ledger.restore(
            &self.profile.state_dir().join(FILE),
            &self.journal,
            unix_ms(),
        ) {
            Ok(outcomes) => self.worktree.child_outcomes = outcomes,
            Err(e) => log::warn!("Cannot recover finish state: {e}"),
        }
    }

    pub(in crate::gateway::engine) fn flush_finish_state(&self) {
        if self.worktree.ledger.revision > 0
            && let Err(e) = self
                .worktree
                .ledger
                .save(self.profile.state_dir().join(FILE))()
        {
            log::warn!("Saving finish state on shutdown failed: {e}");
        }
    }

    pub(in crate::gateway::engine) fn interrupted_finishes(&self) -> Vec<OrchInterrupted> {
        self.worktree.ledger.previous.clone()
    }

    pub(super) fn remember_finish(
        &mut self,
        key: &RequestKey,
        worktree: Worktree,
        phase: OrchFinish,
    ) {
        let Some(handles) = self.worktree.finish_children.get(key) else {
            return;
        };
        self.worktree.ledger.update(Record {
            key: key.clone(),
            worktree,
            handles: handles.clone(),
            phase,
            at: unix_ms(),
        });
    }

    pub(super) fn save_finish_updates(&mut self) {
        let ledger = &mut self.worktree.ledger;
        if ledger.saving || ledger.submitted == ledger.revision {
            return;
        }
        ledger.saving = true;
        ledger.submitted = ledger.revision;
        let save = ledger.save(self.profile.state_dir().join(FILE));
        self.wt_worker("finish-state", move || WtFin::FinishSaved(save()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::controller::ServiceEpoch;
    use crate::gateway::journal::Journal;

    #[test]
    fn restart_reports_inflight_and_queued_without_replaying_or_resurrecting_completed_work() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE);
        let journal_path = dir.path().join("journal");
        let mut journal = Journal::open(&journal_path).unwrap();
        let mut ledger = Ledger::default();
        let mut delayed = None;
        for seq in 1..=3 {
            let key = RequestKey {
                client: "desktop".into(),
                seq,
            };
            let worktree = Worktree {
                path: dir.path().join(seq.to_string()),
                primary: dir.path().into(),
                branch: Some(format!("feature-{seq}")),
            };
            journal
                .admit(
                    &key,
                    &Mutation::WorktreeFinish {
                        worktree: worktree.clone(),
                    },
                    None,
                    ServiceEpoch([1; 16]),
                )
                .unwrap();
            ledger.update(Record {
                key: key.clone(),
                worktree,
                handles: vec![seq.to_string()],
                phase: if seq == 2 {
                    OrchFinish::Queued { ahead: 1 }
                } else {
                    OrchFinish::Merging
                },
                at: 200,
            });
            if seq == 1 {
                delayed = Some(ledger.save(file.clone()));
            }
            if seq == 3 {
                journal.finish(&key, Outcome::Done(Box::new(Done::Unit)));
            }
        }
        assert!(!ledger.ready().unwrap());
        ledger.submitted = ledger.revision;
        ledger.saved(Err(std::io::Error::other("disk full")));
        assert!(ledger.ready().is_err());
        ledger.saved(ledger.save(file.clone())());
        assert!(ledger.ready().unwrap());
        delayed.unwrap()().unwrap();
        drop(journal);
        let journal = Journal::open(&journal_path).unwrap();
        let mut restored = Ledger::default();
        let states = restored.restore(&file, &journal, 201).unwrap();
        assert!(
            matches!(&states["1"], OrchFinish::Blocked { reason } if reason.contains("merging"))
        );
        assert!(
            matches!(&states["2"], OrchFinish::Blocked { reason } if reason.contains("1 ahead"))
        );
        assert!(matches!(&states["3"], OrchFinish::Done { outcome } if outcome == "completed"));
        assert_eq!(restored.previous.len(), 2);
        assert_eq!(journal.running(), 0);
        assert!(
            Ledger::default()
                .restore(&file, &journal, RETAIN_MS + 201)
                .unwrap()
                .is_empty()
        );
    }
}
