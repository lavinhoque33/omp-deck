//! What a native host's preferences panel reads and changes. Every change goes through the same
//! `App` handler as its legacy Settings control (`SettingsAction` in `app.rs`), so the guards,
//! the restyle, the dirty flag and the settings flush stay one policy. The native host also
//! uses the shared settings state to route workflow pages such as Health and the omp catalog.

use deck_core::config::{
    AgentTools, AppConfig, Density, GatewayMode, MemoryConfig, SessionView, UiFont,
};
use deck_core::mux::{BackendChoice, MuxKind};
use deck_core::selfupdate::InstallKind;

use super::Desktop;
use crate::app::{DEFAULT_FONT, MAX_FONT, MIN_FONT};
use crate::app_update::{self, CURRENT, Phase};
use crate::notify_view::NotifyAction;
use crate::settings_page::{
    OmpDeckPage, SettingsAction as A, effective_text, requested_text, supervision_text,
};
use crate::update::{UpdateState, status_line};

/// One notification toggle of Settings → Notifications.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotifyToggle {
    Desktop,
    TurnFinished,
    Attention,
    Exited,
    AgentMessages,
    GithubRuns,
    OnlyWhenUnfocused,
    WhileViewing,
    Sound,
}

/// A change of one preference. Whole-group values (`Memory`, `AgentTools`) carry the complete
/// group, as the legacy controls send them.
#[derive(Clone, Debug)]
pub enum PreferenceChange {
    /// App-wide scale, 1.0 = 100 %.
    AppScale(f32),
    /// Terminal font size in points.
    TerminalFont(f32),
    Theme(deck_core::theme::NativeTheme),
    Density(Density),
    SeparatedPanels(bool),
    UiFont(UiFont),
    ChatOutputFont(UiFont),
    FoldWork(bool),
    /// Takes effect after restarting OmpDeck (the app says so).
    NativeDecorations(bool),
    SessionView(SessionView),
    SessionBackend(BackendChoice),
    Memory(MemoryConfig),
    AttachmentQuota(u32),
    AgentTools(AgentTools),
    HonorSubagentEffort(bool),
    AnthropicRenewal(bool),
    Handoff(deck_core::config::HandoffConfig),
    HandoffEnabled(bool),
    HandoffFullContext(bool),
    Checkpoints(bool),
    BrowserView(bool),
    FollowAgentWorktree(bool),
    Notify(NotifyToggle, bool),
    /// Ask the gateway for a sample notification.
    TestNotification,
    CheckOmpUpdates(bool),
    CheckOmpUpdatesNow,
    CheckAppUpdates(bool),
    CheckAppUpdatesNow,
    /// Download and install the known newer OmpDeck release, then restart.
    InstallAppUpdate,
    GatewayMode(GatewayMode),
}

/// A page of the legacy Settings window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PreferencePage {
    General,
    Appearance,
    Notifications,
    AgentTools,
    Health,
    Updates,
    Backup,
    /// Project sync.
    Sync,
    /// OmpDeck's custom agents.
    Agents,
    Plugins,
    Advisor,
    /// omp's own settings catalog (its first tab).
    OmpSettings,
    /// omp's settings catalog, searched for the text.
    OmpSearch(String),
}

/// Everything besides [`AppConfig`] the preferences show: gateway state, what this machine
/// has, and the update checks.
pub struct PreferenceStatus<'a> {
    pub link_up: bool,
    /// The gateway reports low memory (the memory profile's tightened limits apply).
    pub memory_pressure: bool,
    pub tmux: bool,
    pub host: bool,
    pub omp_found: bool,
    pub omp_version: Option<&'a str>,
    pub omp_update: String,
    pub omp_checking: bool,
    pub app_version: &'static str,
    pub app_update: String,
    /// A check, download or install of OmpDeck is running.
    pub app_busy: bool,
    /// The gateway supports checking releases for this build, and no check or install is in flight.
    pub app_checkable: bool,
    /// Version of a known newer release that this install can apply by itself.
    pub app_install: Option<&'a str>,
    /// Version of the release from before the last update, when going back to it can start now.
    pub app_previous: Option<&'a str>,
    /// The gateway's lifetime mode (what mobile access is, `Off` while unknown).
    pub gateway_mode: GatewayMode,
    /// The gateway can take a mode change now.
    pub gateway_editable: bool,
    pub gateway_note: &'static str,
    pub gateway_error: Option<&'a str>,
    /// Smallest, largest and default terminal font size.
    pub terminal_font: (f32, f32, f32),
}

pub struct GatewayFact {
    pub name: &'static str,
    pub value: String,
    pub detail: Option<String>,
}

const RENEWAL: &[u8] = include_bytes!("anthropic-renewal.ts");

fn renewal_enabled(path: &std::path::Path) -> std::io::Result<bool> {
    use std::{fs, io};
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
        Ok(meta)
            if meta.is_file()
                && meta.len() == RENEWAL.len() as u64
                && fs::read(path)? == RENEWAL =>
        {
            Ok(true)
        }
        Ok(_) => Err(io::Error::other(format!(
            "Custom extension at {}. Manage it manually.",
            path.display()
        ))),
    }
}

fn set_renewal(path: &std::path::Path, enabled: bool) -> std::io::Result<()> {
    use std::{fs, io::Write};
    if renewal_enabled(path)? == enabled {
        return Ok(());
    }
    if !enabled {
        return fs::remove_file(path);
    }
    fs::create_dir_all(path.parent().unwrap())?;
    let mut file = fs::File::create_new(path)?;
    if let Err(error) = file.write_all(RENEWAL) {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(error);
    }
    Ok(())
}

impl Desktop {
    fn renewal_path(&self) -> std::path::PathBuf {
        self.app
            .root
            .agent_dir()
            .join("extensions/anthropic-renewal.ts")
    }

    pub fn anthropic_renewal(&self) -> Result<bool, String> {
        renewal_enabled(&self.renewal_path()).map_err(|e| e.to_string())
    }

    /// The settings the app runs with.
    pub fn take_preferences(&mut self) -> Option<PreferencePage> {
        if !self.app.settings_open {
            return None;
        }
        let page = self.app.settings.native_page()?;
        if matches!(
            page,
            PreferencePage::General
                | PreferencePage::Appearance
                | PreferencePage::Notifications
                | PreferencePage::Updates
                | PreferencePage::AgentTools
        ) {
            self.app.close_settings();
            Some(page)
        } else {
            None
        }
    }
    /// Only a fresh, installable offer starts an update. Progress and recovery
    /// badges lead to the manager instead of retrying or restarting a download.
    pub fn app_update_badge(&self) -> Option<(String, Option<crate::UpdateAction>)> {
        let pill = self.app.app_update_bar()?;
        let install = matches!(pill.phase, Phase::Idle)
            && !self.app.app_update.tracker.is_checking()
            && self.app.app_update_blocked().is_none();
        Some((
            pill.label(),
            install.then_some(crate::UpdateAction::Install),
        ))
    }
    pub fn update_detail(&self) -> crate::UpdateCard<'_> {
        self.app.app_update.card(self.app.cfg.check_app_updates, 0)
    }
    pub fn relay_checked(&self) -> Option<String> {
        let relay = self.update_detail().relay?;
        Some(app_update::checked_text(
            relay.checked_unix_ms,
            crate::app::mobile::now_ms(),
        ))
    }
    pub fn available_omp(&self) -> Option<&str> {
        self.app.update.available().map(|(_, latest)| latest)
    }
    pub fn relay_update_blocked(&self) -> Option<&'static str> {
        self.app.relay_update_blocked()
    }
    pub fn refresh_relay(&mut self) {
        self.app
            .apply_app_update_setting(crate::app_update::SettingsAction::CheckRelay);
    }
    pub fn update_action(&mut self, action: crate::UpdateAction) {
        self.app.apply_app_update_action(action);
    }
    pub fn canary(&self) -> bool {
        matches!(self.app.update.channel(), crate::update::Channel::Canary)
    }
    pub fn preferences(&self) -> &AppConfig {
        &self.app.cfg
    }

    pub fn resize_font(&mut self, step: i8) {
        let size = if step == 0 {
            DEFAULT_FONT
        } else {
            self.app.cfg.font_size + f32::from(step)
        };
        self.app.set_font_size(size);
    }

    /// The gateway's live record, not the configured preference or a disconnected snapshot.
    pub fn gateway_lifetime(&self) -> Option<[GatewayFact; 4]> {
        let gw = self.app.gw.gateway().filter(|_| self.app.gw.is_up())?;
        let jobs = match gw.jobs.len() {
            0 => "No running jobs".to_owned(),
            1 => "1 running job".to_owned(),
            n => format!("{n} running jobs"),
        };
        Some(
            [
                ("Requested", (requested_text(gw.mode).to_owned(), None)),
                ("Effective", effective_text(&gw.effective)),
                ("Supervision", supervision_text(&gw.supervision)),
                ("Jobs", (jobs, None)),
            ]
            .map(|(name, (value, detail))| GatewayFact {
                name,
                value,
                detail,
            }),
        )
    }

    pub fn preference_status(&self) -> PreferenceStatus<'_> {
        let app = &self.app;
        let gateway = app.gw.gateway();
        let backends = gateway
            .as_deref()
            .map_or(&[][..], |g| g.backends.as_slice());
        let card = app.app_update.card(app.cfg.check_app_updates, 0);
        let app_update = match card.phase {
            Phase::Downloading { done, total } => app_update::percent(*done, *total).map_or_else(
                || "Downloading…".to_owned(),
                |p| format!("Downloading… {p}%"),
            ),
            Phase::Applying => "Installing…".to_owned(),
            Phase::Restarting => "Restarting…".to_owned(),
            Phase::Failed(e) if card.going_back => format!("Going back failed: {e}"),
            Phase::Failed(e) => format!("The update failed: {e}"),
            Phase::NeedsManual { .. } => {
                "Downloaded. A command is needed to finish the installation.".to_owned()
            }
            _ => match card.kind.and_then(app_update::cannot_update) {
                Some(why) if matches!(card.state, app_update::CheckState::Unknown) => why,
                _ => app_update::status_line(card.state),
            },
        };
        let link_up = app.gw.is_up();
        let app_busy =
            card.phase.is_busy() || matches!(card.state, app_update::CheckState::Checking);
        let mode = gateway.as_deref().map_or(GatewayMode::Off, |g| g.mode);
        let pending = app.mode_change.is_some();
        PreferenceStatus {
            link_up,
            memory_pressure: gateway.as_deref().is_some_and(|g| g.memory_pressure),
            tmux: backends.contains(&MuxKind::Tmux),
            host: backends.contains(&MuxKind::Host),
            omp_found: gateway.as_deref().is_some_and(|g| g.omp_found),
            omp_version: app.update.version.as_deref(),
            omp_update: status_line(&app.update.state),
            omp_checking: app.update.state == UpdateState::Checking,
            app_version: CURRENT,
            app_busy,
            app_checkable: link_up
                && !app_busy
                && card.kind.is_some_and(|k| !matches!(k, InstallKind::Dev)),
            app_install: card
                .available
                .filter(|_| {
                    link_up
                        && !app_busy
                        && matches!(card.phase, Phase::Idle | Phase::Failed(_))
                        && card
                            .kind
                            .is_some_and(|k| app_update::cannot_update(k).is_none())
                })
                .map(|r| r.version.as_str()),
            app_previous: app
                .app_update
                .tracker
                .previous
                .as_deref()
                .filter(|_| !app_busy && app.go_back_blocked().is_none()),
            app_update,
            gateway_mode: mode,
            gateway_editable: link_up && gateway.is_some() && !pending,
            gateway_note: if pending {
                "Applying the change…"
            } else if !link_up {
                "The gateway is not reachable right now."
            } else {
                "Keep the OmpDeck gateway running so sessions stay reachable without this window."
            },
            gateway_error: app.mode_error.as_deref(),
            terminal_font: (MIN_FONT, MAX_FONT, DEFAULT_FONT),
        }
    }

    /// Applies `change` by the same handler the legacy Settings window uses; the app persists
    /// it with its next settings flush.
    pub fn change_preference(&mut self, change: PreferenceChange) {
        use app_update::SettingsAction as Update;

        let action = match change {
            PreferenceChange::Theme(v) => return self.app.set_native_theme(v),
            PreferenceChange::AppScale(v) => A::UiScale(v),
            PreferenceChange::TerminalFont(v) => A::FontSize(v),
            PreferenceChange::Density(v) => A::Density(v),
            PreferenceChange::SeparatedPanels(v) => A::SeparatedPanels(v),
            PreferenceChange::UiFont(v) => A::UiFont(v),
            PreferenceChange::ChatOutputFont(v) => {
                self.app.cfg.chat_output_font = v;
                self.app.dirty = true;
                return;
            }
            PreferenceChange::FoldWork(v) => {
                self.app.cfg.fold_work = v;
                self.app.dirty = true;
                return;
            }
            PreferenceChange::NativeDecorations(v) => A::NativeDecorations(v),
            PreferenceChange::SessionView(v) => A::SessionView(v),
            PreferenceChange::SessionBackend(v) => A::SessionBackend(v),
            PreferenceChange::Memory(v) => A::Memory(v),
            PreferenceChange::AttachmentQuota(v) => {
                self.app.cfg.attachment_quota_gib = v.clamp(1, 100);
                self.app.dirty = true;
                return;
            }
            PreferenceChange::AgentTools(v) => A::AgentTools(v),
            PreferenceChange::Checkpoints(v) => A::Checkpoints(v),
            PreferenceChange::BrowserView(v) => A::BrowserView(v),
            PreferenceChange::HonorSubagentEffort(v) => A::HonorSubagentEffort(v),
            PreferenceChange::AnthropicRenewal(enabled) => {
                if let Err(e) = set_renewal(&self.renewal_path(), enabled) {
                    self.app.toasts.error(
                        &self.app.ctx,
                        format!("Could not change Claude recovery: {e}"),
                    );
                }
                return;
            }
            PreferenceChange::Handoff(v) => A::Handoff(v),
            PreferenceChange::HandoffEnabled(enabled) => {
                let mut next = self.app.cfg.handoff.clone();
                next.enabled = enabled;
                A::Handoff(next)
            }
            PreferenceChange::HandoffFullContext(full_context) => {
                let mut next = self.app.cfg.handoff.clone();
                next.full_context = full_context;
                A::Handoff(next)
            }
            PreferenceChange::FollowAgentWorktree(v) => A::FollowAgentWorktree(v),
            PreferenceChange::Notify(toggle, v) => A::Notify(match toggle {
                NotifyToggle::Desktop => NotifyAction::Desktop(v),
                NotifyToggle::TurnFinished => NotifyAction::TurnFinished(v),
                NotifyToggle::Attention => NotifyAction::Attention(v),
                NotifyToggle::Exited => NotifyAction::Exited(v),
                NotifyToggle::AgentMessages => NotifyAction::AgentMessages(v),
                NotifyToggle::GithubRuns => NotifyAction::GithubRuns(v),
                NotifyToggle::OnlyWhenUnfocused => NotifyAction::OnlyWhenUnfocused(v),
                NotifyToggle::WhileViewing => NotifyAction::WhileViewing(v),
                NotifyToggle::Sound => NotifyAction::Sound(v),
            }),
            PreferenceChange::TestNotification => A::Notify(NotifyAction::Test),
            PreferenceChange::CheckOmpUpdates(v) => A::SetCheckUpdates(v),
            PreferenceChange::CheckOmpUpdatesNow => A::CheckUpdates,
            PreferenceChange::CheckAppUpdates(v) => A::AppUpdate(Update::SetCheck(v)),
            PreferenceChange::CheckAppUpdatesNow => A::AppUpdate(Update::CheckNow),
            PreferenceChange::InstallAppUpdate => A::AppUpdate(Update::Install),
            PreferenceChange::GatewayMode(v) => A::GatewayMode(v),
        };
        self.app.settings_action(action);
    }

    /// Opens the legacy Settings window on `page`. The host must show the legacy surface
    /// (`needs_surface` is true while the window is open).
    pub fn open_full_settings(&mut self, page: PreferencePage) {
        let app = &mut self.app;
        app.open_settings();
        let settings = &mut app.settings;
        match page {
            PreferencePage::General => settings.show_ompdeck_page(OmpDeckPage::General),
            PreferencePage::Appearance => settings.show_ompdeck_page(OmpDeckPage::Appearance),
            PreferencePage::Notifications => {
                settings.show_ompdeck_page(OmpDeckPage::Notifications);
            }
            PreferencePage::AgentTools => settings.show_ompdeck_page(OmpDeckPage::AgentTools),
            PreferencePage::Health => settings.show_ompdeck_page(OmpDeckPage::Health),
            PreferencePage::Updates => settings.show_ompdeck_page(OmpDeckPage::Updates),
            PreferencePage::Backup => settings.show_ompdeck_page(OmpDeckPage::Backup),
            PreferencePage::Sync => settings.show_sync(),
            PreferencePage::Agents => settings.show_agents(),
            PreferencePage::Plugins => settings.show_plugins(),
            PreferencePage::Advisor => settings.show_advisor(),
            PreferencePage::OmpSettings => settings.open_omp_page(None),
            PreferencePage::OmpSearch(text) => settings.show_omp_setting(&text),
        }
    }
}
