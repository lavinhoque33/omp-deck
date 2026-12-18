//! What a native host's Backup and Sync pages and every backup / project-sync dialog read and
//! change. The state is the app's own (`app/backup.rs`, `app/project_sync.rs`, the settings'
//! server form); every control ends in the same `App` handler as its legacy egui twin, so the
//! guards (one backup job at a time, restore safety copies, the overwrite choices of a restore,
//! permanent deletions asking first, the confirmation of the app-level restore) stay one policy.
//!
//! The dialogs can be open without the Settings window (the sidebar's Back up / Restore, the
//! palette's backup entries): [`Desktop::backups_open`] is true for those as well.

use super::Desktop;
use crate::app::App;
use crate::confirm::Confirm;

pub use crate::backup_view::{
    BackupAction, BackupCard, BackupManager, Busy, DriveAccount, FTP_WARNING, HostGroup,
    MANAGE_SUB, ManagedBackup, ManagerAction as BackupManagerAction, ManagerList,
    ManagerStep as BackupManagerStep, RestoreList, RestorePick, RestoreRow, ServerForm,
    destination_label, server_detail, unlinked_reason,
};
pub use crate::sync_view::{
    BackupAnswer, BackupDialog, CONFLICT_CHOICES, Cells, CloudProject, ConflictRow, LastView,
    ListState, ManagerAction as SyncManagerAction, ManagerDialog, ManagerStep as SyncManagerStep,
    MemoryCell, OmpCell, PLAN_LIST_MAX, PathAnswer, PathPrompt, PathPurpose, PlanView, ProgView,
    ReportView, RestoreAction, RestoreDialog, RowView, SessionItem, SessionsAnswer, SessionsCell,
    SessionsDialog, SessionsTarget, Step as RestoreStep, SyncAction, TargetStatus, VersionRow,
    note as destination_note, report_has_problems,
};
pub use deck_core::backup::server::{DEFAULT_FOLDER, Protocol};
pub use deck_core::backup::{ConflictChoice, Destination};
pub use deck_core::config::SyncInterval;
pub use deck_service::gateway::protocol::ServerView;

impl crate::backup_chip::ChipView {
    pub fn elapsed(&self) -> String {
        crate::backup_chip::elapsed_text(self.started_unix_ms, crate::app::mobile::now_ms())
    }
}

/// The Settings page a native host shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackupsPage {
    Backup,
    Sync,
}

/// What the Sync page shows besides the account strip's [`BackupCard`].
pub struct SyncPageState {
    pub account: BackupCard,
    pub rows: Vec<RowView>,
    pub interval: SyncInterval,
    /// A project job (any row, a restore) is running: starting another is disabled.
    pub lane_busy: bool,
    /// The folder dialog is open.
    pub picking: bool,
}

/// The restore picker of the settings backup.
pub struct PickerView<'a> {
    pub list: RestoreList<'a>,
    pub selected: Option<usize>,
    /// The chosen backup is being downloaded.
    pub preparing: bool,
    /// Some backup job runs (no deleting meanwhile).
    pub busy: bool,
    pub place: String,
    /// "Delete this backup permanently?", while asked.
    pub delete: Option<&'a Confirm>,
}

/// "Manage settings backups".
pub struct BackupManagerView<'a> {
    pub dialog: &'a BackupManager,
    /// (deleted so far, total) while deleting.
    pub progress: Option<(usize, usize)>,
    pub busy: bool,
    pub place: String,
}

/// The sidebar's "Back up to …" dialog.
pub struct BackupDialogView<'a> {
    pub dialog: &'a BackupDialog,
    pub cells: Cells,
    /// How many of the folder's sessions the dialog leaves out.
    pub excluded: usize,
    pub busy: bool,
    pub account: BackupCard,
}

/// The project restore dialog.
pub struct RestoreView<'a> {
    pub dialog: &'a RestoreDialog,
    pub progress: Option<ProgView>,
    pub lane_busy: bool,
    pub place: String,
    /// "Delete this backup permanently?", while asked.
    pub delete: Option<&'a Confirm>,
}

/// "Manage cloud backups".
pub struct SyncManagerView<'a> {
    pub dialog: &'a ManagerDialog,
    pub progress: Option<ProgView>,
    pub lane_busy: bool,
    pub place: String,
}

/// A part of a project backup or restore.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncPart {
    Omp,
    Sessions,
    Memory,
}

/// "12.3 MB".
pub fn human_size(bytes: u64) -> String {
    crate::app::human_size(bytes)
}

/// "3h" / "2d" as the session lists spell ages ("now" for the present).
pub fn age_label(unix: i64) -> String {
    let at =
        std::time::UNIX_EPOCH + std::time::Duration::from_secs(u64::try_from(unix).unwrap_or(0));
    crate::sidebar::format_age(std::time::SystemTime::now(), at)
}

impl Desktop {
    // ------------------------------------------------------------------ what is open

    pub fn project_backup_blocked(&self) -> Option<&'static str> {
        self.app.backup_menu_off()
    }

    pub fn backup_badge(&self) -> Option<&crate::backup_chip::ChipView> {
        self.app.backup_chip()
    }

    pub fn open_backup_activity(&mut self) {
        if let Some(chip) = self.app.backup_chip() {
            self.app.open_backup_activity(chip.page);
        }
    }

    /// The Settings page of the backup or the sync, while the Settings window shows it.
    pub fn backups_page(&self) -> Option<BackupsPage> {
        use crate::PreferencePage as P;
        let a = &self.app;
        if !a.settings_open {
            return None;
        }
        match a.settings.native_page()? {
            P::Backup => Some(BackupsPage::Backup),
            P::Sync => Some(BackupsPage::Sync),
            _ => None,
        }
    }

    /// A backup or sync page or dialog is up. The dialogs are independent of the Settings window.
    pub fn backups_open(&self) -> bool {
        self.backups_page().is_some() || self.app.backup.modal_open() || self.app.sync.modal_open()
    }

    /// Escape: closes the topmost dialog the way its own Cancel does, else the page. False when
    /// nothing of this feature was open.
    pub fn backups_escape(&mut self) -> bool {
        enum Top {
            Path,
            Sessions,
            SyncManager(SyncManagerAction),
            SyncRestore(Option<RestoreAction>),
            SyncBackup,
            Picker { asking: bool },
            BackupManager(BackupManagerAction),
            Trust,
            Page,
        }
        let app = &self.app;
        let top = if app.sync_path_view().is_some() {
            Top::Path
        } else if app.sync_sessions_view().is_some() {
            Top::Sessions
        } else if let Some(m) = app.sync_manager_view() {
            Top::SyncManager(match m.dialog.step {
                SyncManagerStep::Confirm => SyncManagerAction::Back,
                _ => SyncManagerAction::Cancel,
            })
        } else if let Some(r) = app.sync_restore_view() {
            Top::SyncRestore(match (&r.dialog.step, r.delete.is_some()) {
                (_, true) => None,
                (RestoreStep::Report(_), false) => Some(RestoreAction::Close),
                _ => Some(RestoreAction::Cancel),
            })
        } else if app.sync_backup_view().is_some() {
            Top::SyncBackup
        } else if let Some(p) = app.backup_picker_view() {
            Top::Picker {
                asking: p.delete.is_some(),
            }
        } else if let Some(m) = app.backup_manager_view() {
            Top::BackupManager(match m.dialog.step {
                BackupManagerStep::Confirm => BackupManagerAction::Back,
                _ => BackupManagerAction::Cancel,
            })
        } else if self.backups_page().is_some() {
            if app.settings.server_form.trust.is_some() {
                Top::Trust
            } else {
                Top::Page
            }
        } else {
            return false;
        };
        match top {
            Top::Path => self.sync_path_answer(PathAnswer::Cancel),
            Top::Sessions => self.sync_sessions_answer(SessionsAnswer::Cancel),
            Top::SyncManager(a) => self.sync_manager_action(a),
            Top::SyncRestore(Some(a)) => self.sync_restore_action(a),
            Top::SyncRestore(None) => self.sync_restore_delete(false),
            Top::SyncBackup => self.sync_backup_answer(BackupAnswer::Cancel),
            Top::Picker { asking: true } => self.backup_pick_delete(false),
            Top::Picker { asking: false } => self.backup_pick(RestorePick::Cancel),
            Top::BackupManager(a) => self.backup_manager_action(a),
            Top::Trust => self.backup_trust(false),
            Top::Page => self.close_backups_page(),
        }
        true
    }

    /// Closes the Settings window the page is shown in.
    pub fn close_backups_page(&mut self) {
        self.app.close_settings();
    }

    // ------------------------------------------------------------------ Backup page

    pub fn backup_card(&self) -> BackupCard {
        self.app.backup_card()
    }

    pub fn backup_form(&self) -> &ServerForm {
        &self.app.settings.server_form
    }

    /// The form's fields, edited in place; a host mirrors its inputs into it as they change.
    pub fn backup_form_mut(&mut self) -> &mut ServerForm {
        &mut self.app.settings.server_form
    }

    /// A control of the Backup page (or the Sync page's account strip).
    pub fn backup_action(&mut self, action: BackupAction) {
        let card = self.app.backup_card();
        // The legacy controls are disabled in these cases.
        let allowed = match &action {
            BackupAction::SetDestination(d) => {
                card.busy.is_none()
                    && (*d != Destination::Drive || card.drive != DriveAccount::Unavailable)
            }
            BackupAction::OpenRestore => card.busy.is_none() && card.linked(),
            BackupAction::SignOut | BackupAction::RemoveServer | BackupAction::BrowseKey => {
                card.busy.is_none()
            }
            _ => true,
        };
        if allowed {
            self.app.apply_backup_action(action);
        }
    }

    /// "Connect" (or, after the trust prompt, connect again): checks the form, then asks.
    pub fn backup_connect(&mut self) {
        let card = self.app.backup_card();
        let form = &mut self.app.settings.server_form;
        if card.busy.is_some() || form.host.trim().is_empty() {
            return;
        }
        if let Some(action) = form.connect(None) {
            self.app.apply_backup_action(action);
        }
    }

    /// The answer of "Trust this server?".
    pub fn backup_trust(&mut self, trust: bool) {
        if trust && self.app.backup_card().busy.is_some() {
            return;
        }
        if let Some(action) = self.app.settings.server_form.answer_trust(trust) {
            self.app.apply_backup_action(action);
        }
    }

    /// "Edit" on the saved server.
    pub fn backup_edit_server(&mut self) {
        self.app.edit_server_form();
    }

    /// "Cancel" while editing the saved server.
    pub fn backup_cancel_edit(&mut self) {
        self.app.reset_server_form();
    }

    pub fn backup_picker(&self) -> Option<PickerView<'_>> {
        self.app.backup_picker_view()
    }

    pub fn backup_pick(&mut self, pick: RestorePick) {
        // The legacy trash buttons are disabled while a backup job runs.
        if matches!(pick, RestorePick::Delete(_))
            && self.app.backup_picker_view().is_none_or(|p| p.busy)
        {
            return;
        }
        self.app.apply_restore_pick(pick);
    }

    pub fn backup_pick_select(&mut self, index: usize) {
        self.app.select_backup(index);
    }

    /// The answer of the picker's "Delete this backup permanently?".
    pub fn backup_pick_delete(&mut self, yes: bool) {
        self.app.answer_backup_delete(yes);
    }

    pub fn backup_manager(&self) -> Option<BackupManagerView<'_>> {
        self.app.backup_manager_view()
    }

    pub fn backup_manager_action(&mut self, action: BackupManagerAction) {
        let Some(m) = self.app.backup_manager_view() else {
            return;
        };
        // The legacy buttons are disabled in these cases.
        let allowed = match (&action, m.dialog.step) {
            (BackupManagerAction::Delete, step) => step == BackupManagerStep::Confirm,
            (BackupManagerAction::AskDelete, step) => {
                step == BackupManagerStep::Browse && !m.busy && m.dialog.totals().0 > 0
            }
            (BackupManagerAction::Refresh, _) => !m.busy,
            (BackupManagerAction::Toggle(..) | BackupManagerAction::ToggleGroup(..), step) => {
                step == BackupManagerStep::Browse
            }
            _ => true,
        };
        if allowed {
            self.app.apply_backup_manager_action(action);
        }
    }

    // ------------------------------------------------------------------ Sync page

    pub fn sync_page(&self) -> SyncPageState {
        self.app.sync_page_state()
    }

    /// The Sync page is drawn: measures the folders and reads the sync record (per frame is fine).
    pub fn sync_shown(&mut self) {
        self.app.sync_page_shown();
    }

    pub fn sync_action(&mut self, action: SyncAction) {
        let row_idle =
            |app: &App, i: usize| app.sync_rows().get(i).is_some_and(|r| r.busy.is_none());
        let allowed = match &action {
            SyncAction::Remove(i) | SyncAction::Change(i) | SyncAction::ChooseSessions(i) => {
                row_idle(&self.app, *i)
            }
            SyncAction::Backup(a) => matches!(
                a,
                BackupAction::SignIn
                    | BackupAction::CancelSignIn
                    | BackupAction::OpenBackupSettings
            ),
            _ => true,
        };
        if allowed {
            self.app.apply_sync_action(action);
        }
    }

    // ------------------------------------------------------------------ project sync dialogs

    pub fn sync_backup(&self) -> Option<BackupDialogView<'_>> {
        self.app.sync_backup_view()
    }

    /// Switches one part of the sidebar's backup on or off (parts with nothing to back up stay).
    pub fn sync_backup_part(&mut self, part: SyncPart, on: bool) {
        let Some(view) = self.app.sync_backup_view() else {
            return;
        };
        let usable = match part {
            SyncPart::Omp => view.cells.omp_usable(),
            SyncPart::Sessions => view.cells.sessions_usable(),
            SyncPart::Memory => view.cells.memory_usable(),
        };
        if !usable {
            return;
        }
        if let Some(d) = self.app.sync_backup_mut() {
            match part {
                SyncPart::Omp => d.omp = on,
                SyncPart::Sessions => d.sessions = on,
                SyncPart::Memory => d.memory = on,
            }
        }
    }

    /// "Keep this folder in Sync".
    pub fn sync_backup_keep(&mut self, keep: bool) {
        if let Some(d) = self.app.sync_backup_mut() {
            d.keep = keep;
        }
    }

    pub fn sync_backup_answer(&mut self, answer: BackupAnswer) {
        self.app.apply_backup_answer(answer);
    }

    pub fn sync_restore(&self) -> Option<RestoreView<'_>> {
        self.app.sync_restore_view()
    }

    pub fn sync_restore_action(&mut self, action: RestoreAction) {
        self.app.apply_restore_action(action);
    }

    /// Switches one part of the restore on or off (parts the backup lacks stay off; sessions
    /// need omp).
    pub fn sync_restore_part(&mut self, part: SyncPart, on: bool) {
        let Some(d) = self.app.sync_restore_mut() else {
            return;
        };
        if !matches!(d.step, RestoreStep::Pick) {
            return;
        }
        let (has_omp, has_sessions, has_memory) = d.version().map_or((false, false, false), |v| {
            (v.has_omp, v.has_sessions, v.has_memory)
        });
        match part {
            SyncPart::Omp if has_omp => d.omp = on,
            SyncPart::Sessions if has_sessions && d.omp_available => d.sessions = on,
            SyncPart::Memory if has_memory => d.memory = on,
            _ => {}
        }
    }

    /// The restore target was typed.
    pub fn sync_restore_target(&mut self, text: &str) {
        self.app.sync_restore_target(text);
    }

    /// The conflict choice of session `id` of the confirmation (`None` = every restored one).
    pub fn sync_restore_choice(&mut self, id: Option<&str>, choice: ConflictChoice) {
        if let Some(d) = self.app.sync_restore_mut()
            && let RestoreStep::Confirm(plan) = &mut d.step
        {
            plan.set_choice(id, choice);
        }
    }

    /// The answer of the restore dialog's "Delete this backup permanently?".
    pub fn sync_restore_delete(&mut self, yes: bool) {
        self.app.answer_sync_delete(yes);
    }

    pub fn sync_manager(&self) -> Option<SyncManagerView<'_>> {
        self.app.sync_manager_view()
    }

    pub fn sync_manager_action(&mut self, action: SyncManagerAction) {
        let Some(m) = self.app.sync_manager_view() else {
            return;
        };
        // The legacy buttons are disabled in these cases.
        let allowed = match (&action, m.dialog.step) {
            (SyncManagerAction::Delete, step) => step == SyncManagerStep::Confirm,
            (SyncManagerAction::AskDelete, step) => {
                step == SyncManagerStep::Browse && !m.lane_busy && m.dialog.totals().0 > 0
            }
            (SyncManagerAction::Refresh, _) => !m.lane_busy,
            (SyncManagerAction::Toggle(..) | SyncManagerAction::ToggleGroup(..), step) => {
                step == SyncManagerStep::Browse
            }
            _ => true,
        };
        if allowed {
            self.app.apply_manager_action(action);
        }
    }

    pub fn sync_sessions(&self) -> Option<&SessionsDialog> {
        self.app.sync_sessions_view()
    }

    pub fn sync_sessions_toggle(&mut self, index: usize, on: bool) {
        if let Some(item) = self
            .app
            .sync_sessions_mut()
            .and_then(|d| d.items.get_mut(index))
        {
            item.on = on;
        }
    }

    /// The filter text of the session chooser.
    pub fn sync_sessions_filter(&mut self, text: &str) {
        if let Some(d) = self.app.sync_sessions_mut() {
            d.set_filter(text);
        }
    }

    /// "All" / "None" on the sessions the filter shows.
    pub fn sync_sessions_all(&mut self, on: bool) {
        if let Some(d) = self.app.sync_sessions_mut() {
            d.set_visible(on);
        }
    }

    pub fn sync_sessions_answer(&mut self, answer: SessionsAnswer) {
        self.app.apply_sessions_answer(answer);
    }

    pub fn sync_path(&self) -> Option<&PathPrompt> {
        self.app.sync_path_view()
    }

    pub fn sync_path_text(&mut self, text: &str) {
        self.app.sync_path_text(text);
    }

    pub fn sync_path_answer(&mut self, answer: PathAnswer) {
        self.app.apply_path_answer(answer);
    }
}
