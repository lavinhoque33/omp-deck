//! The session manager hub for a host that draws it itself ([`super::super::native_host`]): what
//! the host reads each frame, what it edits, and the dialogs it asks for natively (rename and the
//! destination of a bulk copy / move). All rules and every request stay the hub's own
//! ([`crate::sessions_model`], [`crate::running_model`], [`crate::resume_model`] and the actions
//! of [`super`]): the host only draws and forwards, exactly as the legacy window does.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use deck_core::sessions::{SessionEntry, abbreviate_home};

use super::{resume, session_entry};
use crate::app::App;
use crate::resume_model::ResumeState;
use crate::running_model::{HubMode, RunModel};
use crate::sessions_model::Model;
use crate::sessions_view::{self, SessionsAction, ViewInput};
use crate::transfer::{self, DestCheck, TransferKind};

/// What the typed destination of a bulk copy / move amounts to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DestState {
    Invalid(String),
    /// Lexically fine; the filesystem check has not answered yet.
    Pending,
    Valid(PathBuf),
}

/// The destination dialog of a bulk copy / move (the hub's "Choose folder…").
pub(in crate::app) struct DestDialog {
    kind: TransferKind,
    paths: Vec<PathBuf>,
    /// The project every session shares (`None` for a mix).
    cwd: Option<PathBuf>,
    text: String,
    state: DestState,
    /// Bumped with every text change; stale filesystem answers are dropped.
    generation: u64,
    request: Option<DestCheck>,
    browsing: bool,
    /// A folder the picker chose and the host's text box has not shown yet.
    picked: Option<String>,
}

impl DestDialog {
    pub(in crate::app) fn new(
        kind: TransferKind,
        paths: Vec<PathBuf>,
        cwd: Option<PathBuf>,
    ) -> Self {
        DestDialog {
            kind,
            paths,
            cwd,
            text: String::new(),
            state: DestState::Invalid("Enter the destination folder".to_owned()),
            generation: 0,
            request: None,
            browsing: false,
            picked: None,
        }
    }

    /// New text: the lexical check runs now, the filesystem check is queued for a worker.
    fn set_text(&mut self, text: String, home: Option<&Path>) {
        self.generation += 1;
        self.request = None;
        self.state = match transfer::lexical_dest(&text, home) {
            Ok(path) => {
                self.request = Some(DestCheck {
                    generation: self.generation,
                    path,
                    src_cwd: self.cwd.clone(),
                });
                DestState::Pending
            }
            Err(msg) => DestState::Invalid(msg),
        };
        self.text = text;
    }

    /// A worker's verdict; ignored unless it answers the latest text.
    fn apply_check(&mut self, generation: u64, result: Result<PathBuf, String>) {
        if generation == self.generation {
            self.state = match result {
                Ok(p) => DestState::Valid(p),
                Err(msg) => DestState::Invalid(msg),
            };
        }
    }

    /// Where the native picker opens: the typed folder when valid, else the home folder.
    fn start_dir(&self, home: Option<&Path>) -> PathBuf {
        match &self.state {
            DestState::Valid(p) => Some(p.clone()),
            _ => None,
        }
        .or_else(|| home.map(Path::to_path_buf))
        .unwrap_or_else(deck_core::platform::home_or_root)
    }
}

/// The rename dialog as the host shows it.
pub struct RenameView<'a> {
    /// The title as it is now (empty for a session without one).
    pub was: &'a str,
    /// The text the editor starts from (the current title).
    pub text: &'a str,
    pub busy: bool,
    pub error: Option<&'a str>,
}

/// The destination dialog as the host shows it.
pub struct DestView<'a> {
    pub kind: TransferKind,
    pub count: usize,
    /// The project the sessions come from, when they share one.
    pub from: Option<String>,
    pub state: &'a DestState,
    pub browsing: bool,
    /// A native folder picker exists on this machine.
    pub can_browse: bool,
}

/// What the host reads of the open hub each frame.
pub struct HubView<'a> {
    pub mode: HubMode,
    pub model: &'a Model,
    pub run: &'a RunModel,
    pub resume: &'a ResumeState,
    /// What the legacy view is told each frame: scan state, the operation in flight, what omp and
    /// the backends allow, where "Resume here" goes. Its `blocked` is never set.
    pub input: ViewInput<'a>,
    pub rename: Option<RenameView<'a>>,
    pub dest: Option<DestView<'a>>,
    /// Moves with every opening of the manager: a host starts its view state afresh then.
    pub opened: u64,
}

/// What the host edits: the view-local state of the three modes.
pub struct HubEdit<'a> {
    pub model: &'a mut Model,
    pub run: &'a mut RunModel,
    pub resume: &'a mut ResumeState,
}

impl App {
    /// Per frame while the hub is open: the model's order and cells. (The inventory, the live
    /// sessions and their polling are kept current by every frame of the app itself, see
    /// `show_sessions`.)
    pub(in crate::app) fn hub_frame(&mut self) {
        if !self.sessions.open {
            return;
        }
        let now = SystemTime::now();
        let hub = &mut self.sessions;
        hub.model.prepare(now);
        hub.run.prepare(now);
        if hub.mode == HubMode::Resume {
            sessions_view::resume::sync(&hub.model, &mut hub.view);
        }
    }

    pub(in crate::app) fn hub_view(&self) -> Option<HubView<'_>> {
        let hub = &self.sessions;
        if !hub.open {
            return None;
        }
        let input = ViewInput {
            scanning: !hub.loaded,
            loaded: hub.loaded,
            mode: hub.mode,
            op: hub.op.as_ref().map(|o| &o.progress),
            blocked: false,
            now: SystemTime::now(),
            omp: self.omp_found(),
            can_stop: self.backends_available(),
            here: resume::resume_here(hub.resume_origin.as_ref(), &self.tabs, &self.labels),
        };
        Some(HubView {
            mode: hub.mode,
            model: &hub.model,
            run: &hub.run,
            resume: &hub.view.resume,
            input,
            rename: hub.rename.as_ref().map(|d| RenameView {
                was: &d.was,
                text: &d.text,
                busy: d.busy,
                error: d.error.as_deref(),
            }),
            dest: hub.dest.as_ref().map(|d| DestView {
                kind: d.kind,
                count: d.paths.len(),
                from: d.cwd.as_deref().map(abbreviate_home),
                state: &d.state,
                browsing: d.browsing,
                can_browse: self.picker_available,
            }),
            opened: hub.opened,
        })
    }

    pub(in crate::app) fn hub_edit(&mut self) -> Option<HubEdit<'_>> {
        let hub = &mut self.sessions;
        hub.open.then_some(HubEdit {
            model: &mut hub.model,
            run: &mut hub.run,
            resume: &mut hub.view.resume,
        })
    }

    /// Resume mode's keys: the legacy rules over the hub's own state, then the actions they ask
    /// for.
    pub(in crate::app) fn hub_resume_keys(&mut self, keys: sessions_view::resume::ResumeKeys) {
        if !self.sessions.open {
            return;
        }
        let (omp, can_stop) = (self.omp_found(), self.backends_available());
        let mut out = Vec::new();
        {
            let hub = &mut self.sessions;
            let input = ViewInput {
                scanning: !hub.loaded,
                loaded: hub.loaded,
                mode: hub.mode,
                op: hub.op.as_ref().map(|o| &o.progress),
                blocked: false,
                now: SystemTime::now(),
                omp,
                can_stop,
                here: resume::resume_here(hub.resume_origin.as_ref(), &self.tabs, &self.labels),
            };
            sessions_view::resume::apply_keys(&hub.model, &mut hub.view, &input, keys, &mut out);
        }
        for a in out {
            self.apply_sessions_action(a);
        }
    }

    pub(in crate::app) fn hub_apply(&mut self, action: SessionsAction) {
        if self.sessions.open {
            self.apply_sessions_action(action);
        }
    }

    pub(in crate::app) fn hub_close(&mut self) {
        if self.sessions.open {
            self.close_sessions();
        }
    }

    /// The listed session in `path` as the sidebar's own entry, for opening it in a tab.
    pub(in crate::app) fn hub_entry(&self, path: &Path) -> Option<SessionEntry> {
        self.sessions
            .model
            .row_by_path(path)
            .map(|r| session_entry(&r.entry))
    }

    // ------------------------------------------------------------ rename

    /// The new title was typed and confirmed.
    pub(in crate::app) fn hub_rename_confirm(&mut self, title: String) {
        if let Some(d) = self.sessions.rename.as_mut() {
            d.text = title;
        }
        self.send_rename();
    }

    pub(in crate::app) fn hub_rename_cancel(&mut self) {
        self.sessions.rename = None;
        self.focus_pending = true;
    }

    // -------------------------------------------------------------- dest

    pub(in crate::app) fn hub_dest_text(&mut self, text: String) {
        let home = self.home.clone();
        let Some(d) = self.sessions.dest.as_mut() else {
            return;
        };
        if d.text != text {
            d.set_text(text, home.as_deref());
        }
        self.dispatch_dest_check();
    }

    /// Runs the dialog's pending filesystem check (is it a directory? is it the source project?)
    /// on a native worker.
    fn dispatch_dest_check(&mut self) {
        let Some(request) = self.sessions.dest.as_mut().and_then(|d| d.request.take()) else {
            return;
        };
        self.gw.native(
            move || request.run(),
            |app, (generation, result)| {
                if let Some(d) = &mut app.sessions.dest {
                    d.apply_check(generation, result);
                }
            },
        );
    }

    pub(in crate::app) fn hub_dest_browse(&mut self) {
        let home = self.home.clone();
        let Some(d) = self.sessions.dest.as_mut().filter(|d| !d.browsing) else {
            return;
        };
        d.browsing = true;
        let start = d.start_dir(home.as_deref());
        self.gw.native(
            move || transfer::pick_folder(&start),
            |app, path| {
                let home = app.home.clone();
                if let Some(d) = &mut app.sessions.dest {
                    d.browsing = false;
                    if let Some(p) = path {
                        let text = p.to_string_lossy().into_owned();
                        d.set_text(text.clone(), home.as_deref());
                        d.picked = Some(text);
                    }
                }
                app.dispatch_dest_check();
            },
        );
    }

    /// A folder the picker chose, once: the host shows it in its text box.
    pub(in crate::app) fn hub_dest_picked(&mut self) -> Option<String> {
        self.sessions.dest.as_mut().and_then(|d| d.picked.take())
    }

    /// Confirms a valid destination and starts the copy / move.
    pub(in crate::app) fn hub_dest_confirm(&mut self) {
        let Some(DestState::Valid(dest)) = self.sessions.dest.as_ref().map(|d| d.state.clone())
        else {
            return;
        };
        if let Some(d) = self.sessions.dest.take() {
            self.begin_hub_transfer(d.kind, d.paths, dest);
        }
    }

    pub(in crate::app) fn hub_dest_cancel(&mut self) {
        self.sessions.dest = None;
    }
}
