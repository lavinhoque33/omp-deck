//! The title bar's backup activity chip: whatever job holds the gateway's backup lane (this
//! window's, another window's, the phone's or an automatic pass) as a pill with a slim progress
//! bar and a percentage, plus a hover card with the details and a Cancel button.
//!
//! [`ChipView`] is built once per gateway backup snapshot.

use std::path::Path;

use deck_service::gateway::protocol::{LaneJob, LaneKind, LaneOrigin, Progress};

use crate::app::human_size;

/// The pill's label is cut to this many characters (plus the ellipsis).
pub const LABEL_MAX_CHARS: usize = 22;

/// Where a click on the pill goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    /// Settings → Project sync.
    ProjectSync,
    /// Settings → OmpDeck → Backup.
    ConfigBackup,
}

/// What the job does, for the icon and the card's title.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verb {
    Backup,
    Restore,
    Delete,
    Account,
}

/// Everything the chip shows about the lane job, formatted once per gateway snapshot.
#[derive(Clone, Debug, PartialEq)]
pub struct ChipView {
    pub verb: Verb,
    pub page: Page,
    /// Short pill label (folder name / "Settings"), already elided; "Cancelling…" while stopping.
    pub label: String,
    /// The gateway's description of the job ("Backing up ~/proj").
    pub what: String,
    /// The folder's full `~` path; `None` when not a project job or `what` already names it.
    pub folder: Option<String>,
    pub destination: String,
    pub on_server: bool,
    /// Human stage name; `None` before the first report.
    pub stage: Option<String>,
    /// 0..=1 when the total is known.
    pub fraction: Option<f32>,
    pub percent: Option<u32>,
    pub amount: Option<String>,
    /// Automatic pass: (1-based folder index, folders in the pass).
    pub pass: Option<(u32, u32)>,
    pub started_by: String,
    pub started_unix_ms: u64,
    pub cancellable: bool,
    pub cancelling: bool,
}

impl ChipView {
    /// `destination` is the name of where backups go ("Google Drive", `sftp://host`).
    pub fn new(job: &LaneJob, destination: &str, on_server: bool) -> ChipView {
        let (verb, page) = classify(&job.kind);
        let fraction = job.progress.as_ref().and_then(fraction);
        let label = if job.cancelling {
            "Cancelling…".to_owned()
        } else {
            elide(&short_label(&job.kind), LABEL_MAX_CHARS)
        };
        let folder = project_path(&job.kind)
            .map(deck_core::sessions::abbreviate_home)
            .filter(|p| !job.label.contains(p.as_str()));
        ChipView {
            verb,
            page,
            label,
            what: job.label.clone(),
            folder,
            destination: destination.to_owned(),
            on_server,
            stage: job
                .progress
                .as_ref()
                .map(|p| stage_label(&p.stage).to_owned()),
            fraction,
            percent: fraction.map(percent),
            amount: job.progress.as_ref().map(amount),
            pass: job.pass,
            started_by: match &job.origin {
                LaneOrigin::Automatic => "Automatic".to_owned(),
                LaneOrigin::Desktop => "This desktop".to_owned(),
                LaneOrigin::Device(name) => name.clone(),
            },
            started_unix_ms: job.started_unix_ms,
            cancellable: job.cancellable,
            cancelling: job.cancelling,
        }
    }

    /// Cancel is offered: the job can be stopped and a cancel was not asked yet.
    pub fn can_cancel(&self) -> bool {
        self.cancellable && !self.cancelling
    }
}

fn classify(kind: &LaneKind) -> (Verb, Page) {
    match kind {
        LaneKind::ConfigBackup => (Verb::Backup, Page::ConfigBackup),
        LaneKind::ConfigRestore => (Verb::Restore, Page::ConfigBackup),
        LaneKind::ConfigDelete { .. } => (Verb::Delete, Page::ConfigBackup),
        LaneKind::ProjectBackup { .. } => (Verb::Backup, Page::ProjectSync),
        LaneKind::ProjectRestore { .. } => (Verb::Restore, Page::ProjectSync),
        LaneKind::ProjectDelete { .. } => (Verb::Delete, Page::ProjectSync),
        LaneKind::Account => (Verb::Account, Page::ConfigBackup),
    }
}

fn project_path(kind: &LaneKind) -> Option<&Path> {
    match kind {
        LaneKind::ProjectBackup { project } => Some(project),
        LaneKind::ProjectRestore { target } => Some(target),
        _ => None,
    }
}

/// "Settings" for the config jobs, the folder's name for project jobs.
fn short_label(kind: &LaneKind) -> String {
    match kind {
        LaneKind::ConfigBackup | LaneKind::ConfigRestore | LaneKind::ConfigDelete { .. } => {
            "Settings".to_owned()
        }
        LaneKind::ProjectBackup { project: p } | LaneKind::ProjectRestore { target: p } => {
            p.file_name().map_or_else(
                || deck_core::sessions::abbreviate_home(p),
                |n| n.to_string_lossy().into_owned(),
            )
        }
        LaneKind::ProjectDelete { .. } => "Project backups".to_owned(),
        LaneKind::Account => "Account".to_owned(),
    }
}

/// `text` cut to at most `max` characters, the last one an ellipsis when something was dropped.
pub fn elide(text: &str, max: usize) -> String {
    if max == 0 {
        return String::new();
    }
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max - 1).collect();
    out.push('…');
    out
}

/// The stage's name for people; unknown stages pass through.
pub fn stage_label(stage: &str) -> &str {
    match stage {
        "RestoringOmp" => "Restoring .omp",
        "RestoringSessions" => "Restoring sessions",
        "RestoringMemory" => "Restoring memory",
        other => other,
    }
}

/// Done share of the stage, 0..=1; `None` while the total is unknown (or zero).
pub fn fraction(p: &Progress) -> Option<f32> {
    p.total
        .filter(|t| *t > 0)
        .map(|t| (p.done as f64 / t as f64).clamp(0.0, 1.0) as f32)
}

/// Whole percent (rounded down) of a 0..=1 fraction.
pub fn percent(fraction: f32) -> u32 {
    (fraction.clamp(0.0, 1.0) * 100.0) as u32
}

/// What has been done so far: items for the scanning/restoring stages, human sizes for the
/// byte stages (`1.5 MB of 3.0 GB`).
pub fn amount(p: &Progress) -> String {
    let items = |one: &str, many: &str| match p.total {
        Some(t) => format!("{} of {t} {}", p.done, if t == 1 { one } else { many }),
        None => format!("{} {}", p.done, if p.done == 1 { one } else { many }),
    };
    match p.stage.as_str() {
        "Scanning" | "RestoringSessions" => items("session", "sessions"),
        "RestoringOmp" | "RestoringMemory" => items("file", "files"),
        "Packing" | "Uploading" | "Downloading" | "Verifying" => match p.total {
            Some(t) => format!("{} of {}", human_size(p.done), human_size(t)),
            None => human_size(p.done),
        },
        _ => match p.total {
            Some(t) => format!("{} of {t}", p.done),
            None => p.done.to_string(),
        },
    }
}

/// `42s`, `3m 05s`, `1h 02m`; a start in the future (clock skew) reads `0s`.
pub fn elapsed_text(started_unix_ms: u64, now_unix_ms: u64) -> String {
    let secs = now_unix_ms.saturating_sub(started_unix_ms) / 1000;
    match secs {
        0..60 => format!("{secs}s"),
        60..3600 => format!("{}m {:02}s", secs / 60, secs % 60),
        _ => format!("{}h {:02}m", secs / 3600, secs % 3600 / 60),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn job(kind: LaneKind) -> LaneJob {
        LaneJob {
            label: "Backing up /srv/work/proj".to_owned(),
            kind,
            origin: LaneOrigin::Desktop,
            started_unix_ms: 1_000,
            progress: None,
            pass: None,
            cancellable: true,
            cancelling: false,
        }
    }

    fn progress(stage: &str, done: u64, total: Option<u64>) -> Progress {
        Progress {
            stage: stage.to_owned(),
            done,
            total,
        }
    }

    fn project_job() -> LaneJob {
        job(LaneKind::ProjectBackup {
            project: PathBuf::from("/srv/work/proj"),
        })
    }

    #[test]
    fn percent_rounds_down_and_stays_in_range() {
        assert_eq!(fraction(&progress("Packing", 0, Some(200))), Some(0.0));
        assert_eq!(
            fraction(&progress("Packing", 1, Some(3))).map(percent),
            Some(33)
        );
        assert_eq!(
            fraction(&progress("Packing", 200, Some(200))).map(percent),
            Some(100)
        );
        // A report that overshoots its total never shows more than 100 %.
        assert_eq!(
            fraction(&progress("Packing", 9, Some(3))).map(percent),
            Some(100)
        );
        // Unknown or zero totals are indeterminate, not 0 % / NaN.
        assert_eq!(fraction(&progress("Packing", 5, None)), None);
        assert_eq!(fraction(&progress("Packing", 0, Some(0))), None);
    }

    #[test]
    fn amount_reads_per_stage() {
        assert_eq!(
            amount(&progress("Scanning", 3, Some(11))),
            "3 of 11 sessions"
        );
        assert_eq!(amount(&progress("Scanning", 0, Some(1))), "0 of 1 session");
        assert_eq!(amount(&progress("RestoringSessions", 1, None)), "1 session");
        assert_eq!(
            amount(&progress("RestoringOmp", 4, Some(9))),
            "4 of 9 files"
        );
        assert_eq!(
            amount(&progress("RestoringMemory", 2, Some(2))),
            "2 of 2 files"
        );
        assert_eq!(
            amount(&progress("Uploading", 1536, Some(3 * 1024 * 1024))),
            "1.5 KB of 3.0 MB"
        );
        assert_eq!(amount(&progress("Packing", 10, None)), "10 B");
        assert_eq!(amount(&progress("Mystery", 2, Some(5))), "2 of 5");
    }

    #[test]
    fn stage_names_are_for_people() {
        assert_eq!(stage_label("Uploading"), "Uploading");
        assert_eq!(stage_label("RestoringOmp"), "Restoring .omp");
        assert_eq!(stage_label("RestoringSessions"), "Restoring sessions");
        assert_eq!(stage_label("Whatever"), "Whatever");
    }

    #[test]
    fn elapsed_steps_through_units() {
        assert_eq!(elapsed_text(1_000, 1_000), "0s");
        assert_eq!(elapsed_text(1_000, 60_999), "59s");
        assert_eq!(elapsed_text(1_000, 61_000), "1m 00s");
        assert_eq!(elapsed_text(0, 3_599_000), "59m 59s");
        assert_eq!(elapsed_text(0, 3_600_000), "1h 00m");
        assert_eq!(elapsed_text(0, 7_385_000), "2h 03m");
        // A start after "now" (clock skew between gateway and window) does not underflow.
        assert_eq!(elapsed_text(9_000, 1_000), "0s");
    }

    #[test]
    fn labels_elide_at_the_boundary() {
        assert_eq!(elide("abcdef", 6), "abcdef");
        assert_eq!(elide("abcdefg", 6), "abcde…");
        assert_eq!(elide("abc", 0), "");
        assert_eq!(elide("x", 1), "x");
        assert_eq!(elide("xy", 1), "…");
        // Multi-byte characters are counted, never split.
        assert_eq!(elide("ééééé", 4), "ééé…");
    }

    #[test]
    fn project_job_is_labelled_by_its_folder() {
        let mut j = project_job();
        j.progress = Some(progress("Uploading", 50, Some(200)));
        let v = ChipView::new(&j, "Google Drive", false);
        assert_eq!((v.verb, v.page), (Verb::Backup, Page::ProjectSync));
        assert_eq!(v.label, "proj");
        assert_eq!(v.stage.as_deref(), Some("Uploading"));
        assert_eq!((v.fraction, v.percent), (Some(0.25), Some(25)));
        assert_eq!(v.started_by, "This desktop");
        // The job's own label already names the folder: no duplicate row.
        assert_eq!(v.folder, None);
        let mut j = project_job();
        j.label = "Restoring a backup".to_owned();
        assert_eq!(
            ChipView::new(&j, "x", false).folder.as_deref(),
            Some("/srv/work/proj")
        );
    }

    #[test]
    fn long_folder_names_are_elided() {
        let j = job(LaneKind::ProjectRestore {
            target: PathBuf::from("/srv/a-really-long-project-folder-name"),
        });
        let v = ChipView::new(&j, "x", false);
        assert_eq!(v.label.chars().count(), LABEL_MAX_CHARS);
        assert!(v.label.ends_with('…'));
        assert_eq!((v.verb, v.page), (Verb::Restore, Page::ProjectSync));
    }

    #[test]
    fn config_and_account_jobs_open_the_backup_page() {
        for (kind, verb) in [
            (LaneKind::ConfigBackup, Verb::Backup),
            (LaneKind::ConfigRestore, Verb::Restore),
            (LaneKind::ConfigDelete { count: 2 }, Verb::Delete),
            (LaneKind::Account, Verb::Account),
        ] {
            let v = ChipView::new(&job(kind), "x", false);
            assert_eq!((v.verb, v.page), (verb, Page::ConfigBackup));
        }
        let v = ChipView::new(&job(LaneKind::ConfigBackup), "x", false);
        assert_eq!(v.label, "Settings");
        let v = ChipView::new(&job(LaneKind::ProjectDelete { count: 3 }), "x", false);
        assert_eq!((v.verb, v.page), (Verb::Delete, Page::ProjectSync));
    }

    #[test]
    fn job_without_a_report_is_indeterminate_and_starting() {
        let v = ChipView::new(&project_job(), "x", false);
        assert_eq!(
            (v.stage, v.fraction, v.percent, v.amount),
            (None, None, None, None)
        );
    }

    #[test]
    fn origin_and_pass_come_through() {
        let mut j = project_job();
        j.origin = LaneOrigin::Device("Pixel 8".to_owned());
        j.pass = Some((2, 5));
        let v = ChipView::new(&j, "x", true);
        assert_eq!(v.started_by, "Pixel 8");
        assert_eq!(v.pass, Some((2, 5)));
        assert!(v.on_server);
        j.origin = LaneOrigin::Automatic;
        assert_eq!(ChipView::new(&j, "x", false).started_by, "Automatic");
    }

    #[test]
    fn cancel_is_offered_only_for_a_cancellable_job_not_already_stopping() {
        let mut j = project_job();
        assert!(ChipView::new(&j, "x", false).can_cancel());
        j.cancellable = false;
        assert!(!ChipView::new(&j, "x", false).can_cancel());
        j.cancellable = true;
        j.cancelling = true;
        j.progress = Some(progress("Packing", 1, Some(2)));
        let v = ChipView::new(&j, "x", false);
        assert!(!v.can_cancel());
        assert_eq!(v.label, "Cancelling…");
    }
}
