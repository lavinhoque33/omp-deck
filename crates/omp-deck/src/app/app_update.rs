//! App-side glue for OmpDeck self-update. The gateway detects the install kind, checks for
//! releases on its schedule, downloads and installs; this window asks for checks and installs,
//! shows the state the gateway publishes and restarts into the new version once it is in place.
//! It also shows the configured relay's version and asks the gateway to have it updated.

use deck_core::selfupdate::{Applied, InstallKind};
use deck_service::controller::RequestKey;
use deck_service::gateway::protocol::{Mutation, Topic};

use super::{App, PendingConfirm};
use crate::app_update::{
    self as au, Adopted, AppUpdateTracker, Checked, Phase, PillView, SettingsAction, SettingsCard,
    UpdateAction,
};
use crate::confirm::Confirm;

pub(super) struct AppUpdateUi {
    pub(super) tracker: AppUpdateTracker,
    /// The gateway revision of the update topic last adopted.
    revision: u64,
    /// The install job this window started (cancelled with it while it downloads).
    install: Option<RequestKey>,
    /// This window's relay update request is on its way to the gateway.
    relay_request: bool,
    /// The window was asked to close while the install ran; close once it reports.
    close_after: bool,
}

impl AppUpdateUi {
    pub(super) fn new() -> AppUpdateUi {
        let mut tracker = AppUpdateTracker::default();
        tracker.own_exe = au::own_executable();
        AppUpdateUi {
            tracker,
            revision: 0,
            install: None,
            relay_request: false,
            close_after: false,
        }
    }
}

impl App {
    /// Per frame: adopt the gateway's update state and guard a close during an install.
    pub(super) fn tick_app_update(&mut self, ctx: &crate::runtime::Runtime, closing: bool) {
        let revision = self.gw.revision(&Topic::AppUpdate);
        if revision != self.app_update.revision {
            self.app_update.revision = revision;
            if let Some(view) = self.gw.app_update() {
                let adopted = self.app_update.tracker.adopt(&view);
                self.on_app_adopted(adopted);
            }
        }
        if closing {
            self.guard_close_during_update(ctx);
        }
    }

    fn on_app_adopted(&mut self, adopted: Adopted) {
        match adopted {
            Adopted::Nothing => {}
            Adopted::Checked(checked) => self.on_app_checked(checked),
            Adopted::Applied(applied) => self.restart_into(&applied),
        }
    }

    /// The new version is in place: close through the normal path (`on_exit` flushes the state
    /// and `main` starts the successor once the terminals are detached). A close the user
    /// requested while the install ran just closes: the new version starts next time.
    fn restart_into(&mut self, applied: &Applied) {
        if !std::mem::take(&mut self.app_update.close_after) {
            au::set_restart((
                applied.executable.clone(),
                std::env::args_os().skip(1).collect(),
            ));
        }
        self.ctx.emit(crate::WindowEffect::Close(true));
    }

    /// "Check for OmpDeck updates" (menu, Settings, palette). A development build never checks.
    pub(super) fn check_app_update_manually(&mut self) {
        match &self.app_update.tracker.kind {
            None => self.toasts.info(
                &self.ctx,
                "Waiting for the gateway to report how OmpDeck was installed; try again in a moment",
            ),
            Some(InstallKind::Dev) => {
                let why = au::cannot_update(&InstallKind::Dev).unwrap_or_default();
                self.toasts.info(&self.ctx, why);
            }
            Some(_) => {
                if self.app_update.tracker.is_checking() {
                    return;
                }
                self.app_update.tracker.ask();
                self.gw.mutate(Mutation::AppUpdateCheck, |app, result| {
                    if let Err(e) = result {
                        app.app_update.tracker.abandon_ask();
                        app.toasts
                            .error(&app.ctx, format!("OmpDeck update check failed: {e}"));
                    }
                });
            }
        }
    }

    /// Why "Update and restart" cannot start right now (`None` = [`App::start_app_update`] works).
    pub(super) fn app_update_blocked(&self) -> Option<&'static str> {
        let t = &self.app_update.tracker;
        if t.phase.is_busy() {
            return Some("An OmpDeck update is already running");
        }
        if !self.gw.is_up() {
            return Some("The gateway is not connected");
        }
        if t.available().is_none() {
            return Some("No newer OmpDeck version is known; check for updates first");
        }
        match &t.kind {
            None => Some("Waiting for the gateway to report how OmpDeck was installed"),
            Some(k) if au::cannot_update(k).is_some() => {
                Some("This copy of OmpDeck cannot update itself")
            }
            Some(_) => None,
        }
    }

    /// "Update and restart": the gateway downloads, verifies and installs as one job; this window
    /// restarts into the new version once it is in place.
    pub(super) fn start_app_update(&mut self) {
        if self.app_update_blocked().is_some() {
            return;
        }
        let t = &mut self.app_update.tracker;
        t.installing = true;
        t.going_back = false;
        t.phase = Phase::Downloading {
            done: 0,
            total: None,
        };
        let key = self
            .gw
            .mutate(Mutation::AppUpdateInstall, |app, result| match result {
                Ok(_) => app.app_update.install = None,
                Err(e) => app_install_failed(app, e),
            });
        self.app_update.install = Some(key);
    }

    /// Why "Go back to the previous version" cannot start right now (`None` =
    /// [`App::ask_go_back`] works).
    pub(super) fn go_back_blocked(&self) -> Option<&'static str> {
        let t = &self.app_update.tracker;
        if t.phase.is_busy() {
            return Some("An OmpDeck update is already running");
        }
        if !self.gw.is_up() {
            return Some("The gateway is not connected");
        }
        if t.previous.is_none() {
            return Some("No earlier OmpDeck version is kept on this computer");
        }
        t.kind
            .as_ref()
            .is_none_or(|k| au::cannot_update(k).is_some())
            .then_some("This copy of OmpDeck cannot replace itself")
    }

    /// "Go back to X…": the release from before the last update, after a confirmation.
    pub(super) fn ask_go_back(&mut self) {
        let previous = &self.app_update.tracker.previous;
        let Some(version) = previous
            .clone()
            .filter(|_| self.go_back_blocked().is_none())
        else {
            return;
        };
        let current = au::CURRENT;
        self.confirm = Some((
            Confirm {
                title: format!("Go back to OmpDeck {version}?"),
                body: format!(
                    "OmpDeck {version} is installed over {current} and OmpDeck restarts. Sessions \
                     keep running; your tabs, drafts and settings stay, except settings that \
                     only {current} knows.\n\n\
                     OmpDeck {current} is not offered again until you check for updates."
                ),
                confirm_label: format!("Go back to {version}"),
                danger: false,
            },
            PendingConfirm::GoBack(version),
        ));
    }

    /// The confirmed way back to `version`: the gateway checks the kept release, puts its files
    /// back, and this window restarts into it.
    pub(super) fn go_back(&mut self, version: &str) {
        if let Some(why) = self.go_back_blocked() {
            self.toasts.error(&self.ctx, why);
            return;
        }
        let t = &mut self.app_update.tracker;
        if t.previous.as_deref() != Some(version) {
            let text = format!("OmpDeck {version} is no longer kept on this computer");
            self.toasts.error(&self.ctx, text);
            return;
        }
        t.installing = true;
        t.going_back = true;
        t.phase = Phase::Applying;
        self.gw.mutate(Mutation::AppRollback, |app, result| {
            if let Err(e) = result {
                app_install_failed(app, e);
            }
        });
    }

    /// "Check now" on the relay card: the app check refreshes the relay too. Unlike the OmpDeck
    /// check it also runs for builds that cannot update themselves.
    fn check_relay_manually(&mut self) {
        if self.app_update.tracker.is_checking() {
            return;
        }
        self.gw.mutate(Mutation::AppUpdateCheck, |app, result| {
            if let Err(e) = result {
                app.toasts
                    .error(&app.ctx, format!("Relay update check failed: {e}"));
            }
        });
    }

    /// Why "Update relay & restart" cannot start right now (`None` = [`App::start_relay_update`]
    /// works).
    pub(super) fn relay_update_blocked(&self) -> Option<&'static str> {
        let Some(r) = &self.app_update.tracker.relay else {
            return Some("No relay is configured");
        };
        if !self.gw.is_up() {
            return Some("The gateway is not connected");
        }
        if !r.remote_update {
            return Some("Remote update is off on this relay");
        }
        if self.app_update.relay_request || au::relay_busy(r) {
            return Some("A relay update is already running");
        }
        if r.latest.is_none() {
            return Some("No newer relay version is known; check for updates first");
        }
        None
    }

    /// "Update relay & restart": the gateway asks the relay host to install the latest release.
    pub(super) fn start_relay_update(&mut self) {
        if self.relay_update_blocked().is_some() {
            return;
        }
        self.app_update.relay_request = true;
        self.gw.mutate(Mutation::RelayUpdate, |app, result| {
            app.app_update.relay_request = false;
            match result {
                Ok(_) => app.toasts.info(
                    &app.ctx,
                    "Relay update requested: the relay restarts and phones reconnect by themselves",
                ),
                Err(e) => {
                    log::warn!("relay update failed: {e}");
                    app.toasts
                        .error(&app.ctx, format!("Relay update failed: {e}"));
                }
            }
        });
    }

    fn on_app_update_failed(&mut self, text: String) {
        let t = &mut self.app_update.tracker;
        let what = if t.going_back {
            "Going back to the previous OmpDeck failed"
        } else {
            "OmpDeck update failed"
        };
        log::warn!("{what}: {text}");
        self.toasts.error(&self.ctx, format!("{what}: {text}"));
        t.installing = false;
        t.phase = Phase::Failed(text);
        self.finish_deferred_close();
    }

    /// Per frame: a window close while the install runs is held back until it reports, so the
    /// installer is never killed halfway through replacing the installed files. A download is
    /// cancelled; an install is awaited.
    fn guard_close_during_update(&mut self, ctx: &crate::runtime::Runtime) {
        match self.app_update.tracker.phase {
            Phase::Downloading { .. } => {
                self.cancel_app_download();
            }
            Phase::Applying => {
                if !self.app_update.close_after {
                    self.toasts.info(ctx, "Finishing the OmpDeck installation…");
                }
            }
            _ => return,
        }
        self.app_update.close_after = true;
        ctx.emit(crate::WindowEffect::Close(false));
    }

    /// The install reported without restarting: close now when the user asked to while it ran.
    fn finish_deferred_close(&mut self) {
        if std::mem::take(&mut self.app_update.close_after) {
            self.ctx.emit(crate::WindowEffect::Close(true));
        }
    }

    fn on_app_checked(&mut self, checked: Checked) {
        match checked {
            Checked::Available(r) => {
                if self.cfg.skipped_app_version.as_deref() == Some(r.version.as_str()) {
                    // Asking explicitly brings a skipped version back.
                    self.cfg.skipped_app_version = None;
                    self.dirty = true;
                }
                self.toasts
                    .info(&self.ctx, format!("OmpDeck {} is available", r.version));
            }
            Checked::UpToDate => {
                self.toasts
                    .success(&self.ctx, format!("OmpDeck {} is up to date", au::CURRENT));
            }
            Checked::Error(e) => {
                log::warn!("OmpDeck update check failed: {e}");
                self.toasts
                    .error(&self.ctx, format!("OmpDeck update check failed: {e}"));
            }
        }
    }

    fn cancel_app_download(&mut self) {
        if let Some(key) = self.app_update.install.clone() {
            self.gw.cancel(key, |_, r| {
                if let Err(e) = r {
                    log::debug!("the update download was not cancelled: {e}");
                }
            });
        }
    }

    pub(super) fn apply_app_update_action(&mut self, action: UpdateAction) {
        match action {
            UpdateAction::Install => self.start_app_update(),
            UpdateAction::GoBack => self.ask_go_back(),
            UpdateAction::Cancel => self.cancel_app_download(),
            UpdateAction::OpenPage(url) => self.open_external(url),
            UpdateAction::Skip(version) => {
                self.cfg.skipped_app_version = Some(version);
                self.dirty = true;
            }
            UpdateAction::Check => self.check_app_update_manually(),
            UpdateAction::CopyCommand(text) => self.copy_text(&text, "update command"),
        }
    }

    pub(super) fn apply_app_update_setting(&mut self, action: SettingsAction) {
        match action {
            SettingsAction::SetCheck(on) => {
                self.cfg.check_app_updates = on;
                self.dirty = true;
            }
            SettingsAction::CheckNow => self.check_app_update_manually(),
            SettingsAction::Install => self.start_app_update(),

            SettingsAction::CheckRelay => self.check_relay_manually(),
        }
    }

    /// What the title-bar pill shows: a known, not skipped, newer release.
    pub(super) fn app_update_bar(&self) -> Option<PillView<'_>> {
        let t = &self.app_update.tracker;
        let release = t.offered(self.cfg.skipped_app_version.as_deref())?;
        Some(PillView {
            release,
            phase: &t.phase,
            going_back: t.going_back,
        })
    }
}
/// The install job did not finish: cancelled by the user while it downloaded, or failed.
fn app_install_failed(app: &mut App, e: String) {
    app.app_update.install = None;
    if e == "cancelled" {
        let t = &mut app.app_update.tracker;
        t.installing = false;
        t.phase = Phase::Idle;
        app.finish_deferred_close();
    } else {
        app.on_app_update_failed(e);
    }
}

impl AppUpdateUi {
    /// The Settings card input, borrowing only this state (the page also borrows other `App` fields).
    pub(super) fn card(&self, check: bool, now_ms: u64) -> SettingsCard<'_> {
        let t = &self.tracker;
        SettingsCard {
            check,
            state: &t.check,
            available: t.available(),
            phase: &t.phase,
            going_back: t.going_back,
            kind: t.kind.as_ref(),
            relay: t.relay.as_ref(),
            relay_request: self.relay_request,
            now_ms,
        }
    }
}
