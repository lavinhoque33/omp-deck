//! On-demand output from the selected agent's output file.
//!
//! The output file is read on worker threads only: a bounded preview (cap + 1 bytes, so
//! truncation is detectable), a cheap re-check that stats the file and re-reads only when its
//! `(mtime, len)` changed, and an unbounded read for Copy when the preview was cut.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant, SystemTime};

use deck_core::agents::{AgentStatus, AgentSummary};

/// Output files larger than this are previewed, not rendered whole.
pub const PREVIEW_CAP: u64 = 4 * 1024 * 1024;
/// While the Output tab is open the file is re-checked this often (off the UI thread).
const RECHECK: Duration = Duration::from_secs(3);

/// `(mtime, len)` of the file a text was read from.
type Version = (Option<SystemTime>, u64);

struct Loaded {
    text: String,

    truncated: bool,
    version: Version,
}

type LoadResult = Result<Option<Loaded>, String>;

/// Reads `path`. `known`: the version already shown; an unchanged file answers `Ok(None)`
/// after a stat, without reading.
fn load(path: &Path, cap: Option<u64>, known: Option<Version>) -> LoadResult {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let meta = file.metadata().map_err(|e| e.to_string())?;
    let version = (meta.modified().ok(), meta.len());
    if known == Some(version) {
        return Ok(None);
    }
    let mut buf = Vec::new();
    match cap {
        Some(c) => file.take(c + 1).read_to_end(&mut buf),
        None => (&file).read_to_end(&mut buf),
    }
    .map_err(|e| e.to_string())?;
    let truncated = cap.is_some_and(|c| buf.len() as u64 > c);
    if let (true, Some(c)) = (truncated, cap) {
        buf.truncate(c as usize);
    }
    let text = String::from_utf8_lossy(&buf).into_owned();
    Ok(Some(Loaded {
        text: if truncated {
            text
        } else {
            unwrap_json_string(text)
        },
        truncated,
        version,
    }))
}

/// Some agents write their yield payload as one JSON string literal (`"line\n\nline"`); show it
/// as the text it encodes. Anything else (plain markdown, a truncated read) is shown verbatim.
pub fn unwrap_json_string(text: String) -> String {
    let t = text.trim();
    if t.len() >= 2
        && t.starts_with('"')
        && t.ends_with('"')
        && let Ok(s) = serde_json::from_str::<String>(t)
    {
        return s;
    }
    text
}

pub struct OutputPane {
    loaded: Option<Loaded>,
    error: Option<String>,
    loading: Option<Receiver<LoadResult>>,
    /// `(last_activity, status)` the current text was requested for.
    trigger: Option<(Option<SystemTime>, AgentStatus)>,
    path: Option<PathBuf>,
    checked: Instant,
    generation: usize,
    copying: Option<Receiver<Result<String, String>>>,
}

impl OutputPane {
    pub fn new() -> OutputPane {
        OutputPane {
            loaded: None,
            error: None,
            loading: None,
            trigger: None,
            path: None,
            checked: Instant::now(),
            generation: 0,
            copying: None,
        }
    }

    /// Copy was clicked: the loaded text when it is the whole file, otherwise the full file is
    /// read on a worker and delivered through [`OutputPane::poll`].
    pub fn copy_clicked(
        &mut self,
        ctx: &crate::runtime::Runtime,
    ) -> Result<Option<String>, String> {
        let Some(loaded) = self.loaded.as_ref() else {
            return Ok(None);
        };
        if !loaded.truncated {
            return Ok(Some(loaded.text.clone()));
        }
        let (Some(path), None) = (self.path.clone(), &self.copying) else {
            return Ok(None);
        };
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::Builder::new()
            .name("deck-output-copy".into())
            .spawn(move || {
                let r = load(&path, None, None).map(|l| l.map(|l| l.text).unwrap_or_default());
                let _ = tx.send(r);
                ctx.request_repaint();
            })
            .map_err(|e| e.to_string())?;
        self.copying = Some(rx);
        Ok(None)
    }

    /// Collects finished worker results. `Some(result)` = the full-file Copy finished.
    pub fn poll(&mut self) -> Option<Result<String, String>> {
        if let Some(rx) = &self.loading {
            let done = match rx.try_recv() {
                Ok(r) => Some(r),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(Err("the reader stopped".to_owned())),
            };
            if let Some(r) = done {
                self.loading = None;
                match r {
                    Ok(Some(l)) => {
                        self.loaded = Some(l);
                        self.error = None;
                        self.generation += 1;
                    }
                    Ok(None) => self.error = None,
                    Err(e) => self.error = Some(e),
                }
            }
        }
        if let Some(rx) = &self.copying {
            let done = match rx.try_recv() {
                Ok(r) => Some(r),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(Err("the reader stopped".to_owned())),
            };
            if done.is_some() {
                self.copying = None;
            }
            return done;
        }
        None
    }

    /// Starts a (re)load when the agent's file or activity changed, or the periodic re-check is
    /// due. Only called while the Output tab is on screen.
    pub(crate) fn native(
        &mut self,
        ctx: &crate::runtime::Runtime,
        a: &AgentSummary,
    ) -> (&str, bool, Option<usize>) {
        self.sync(ctx, a);
        if let Some(data) = &self.loaded {
            return (&data.text, data.truncated, Some(self.generation));
        }
        (
            self.error.as_deref().unwrap_or(if self.loading.is_some() {
                "Loading output…"
            } else {
                "No output file"
            }),
            false,
            None,
        )
    }

    fn sync(&mut self, ctx: &crate::runtime::Runtime, a: &AgentSummary) {
        if a.output_path != self.path {
            self.path = a.output_path.clone();
            self.loaded = None;
            self.error = None;
            self.loading = None;
            self.trigger = None;
        }
        let Some(path) = self.path.clone() else {
            return;
        };
        ctx.request_repaint_after(RECHECK);
        let trigger = (a.last_activity, a.status);
        let due = self.trigger != Some(trigger) || self.checked.elapsed() >= RECHECK;
        if !due || self.loading.is_some() {
            return;
        }
        self.trigger = Some(trigger);
        self.checked = Instant::now();
        let known = self.loaded.as_ref().map(|l| l.version);
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        let spawned = std::thread::Builder::new()
            .name("deck-output".into())
            .spawn(move || {
                let _ = tx.send(load(&path, Some(PREVIEW_CAP), known));
                ctx.request_repaint();
            });
        match spawned {
            Ok(_) => self.loading = Some(rx),
            Err(e) => self.error = Some(e.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str, bytes: &[u8]) -> PathBuf {
        let p = std::env::temp_dir().join(format!("omp-deck-out-{}-{name}", std::process::id()));
        std::fs::write(&p, bytes).unwrap_or_else(|e| panic!("write {}: {e}", p.display()));
        p
    }

    #[test]
    fn json_string_payloads_are_decoded() {
        assert_eq!(
            unwrap_json_string("\"line one\\n\\n## Head\"\n".to_owned()),
            "line one\n\n## Head"
        );
    }

    #[test]
    fn other_text_is_left_alone() {
        for t in [
            "plain **markdown**",
            "\"unterminated",
            "\"a\" and \"b\"",
            "\"",
        ] {
            assert_eq!(unwrap_json_string(t.to_owned()), t);
        }
    }

    #[test]
    fn oversized_files_report_truncation_and_full_reads_do_not() {
        let p = temp("big", &[b'x'; 100]);
        let cut = load(&p, Some(40), None).unwrap().unwrap();
        assert!(cut.truncated);
        assert_eq!(cut.text.len(), 40);
        let exact = load(&p, Some(100), None).unwrap().unwrap();
        assert!(!exact.truncated);
        let full = load(&p, None, None).unwrap().unwrap();
        assert_eq!(full.text.len(), 100);
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn an_unchanged_file_is_not_read_again_but_a_rewrite_is() {
        let p = temp("ver", b"one");
        let first = load(&p, Some(10), None).unwrap().unwrap();
        assert!(load(&p, Some(10), Some(first.version)).unwrap().is_none());
        std::fs::write(&p, b"three").unwrap();
        let again = load(&p, Some(10), Some(first.version)).unwrap().unwrap();
        assert_eq!(again.text, "three");
        let _ = std::fs::remove_file(p);
    }
}
