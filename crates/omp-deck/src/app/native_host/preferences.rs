//! What a native host's preferences panel reads and changes. Every change goes through the same
//! `App` handler as its legacy Settings control (`SettingsAction` in `app.rs`), so the guards,
//! the restyle, the dirty flag and the settings flush stay one policy. Pages that are whole
//! workflows (health, backup, project sync, agents, plugins, advisor, omp's own catalog) stay
//! in the legacy Settings window; [`Desktop::open_full_settings`] opens it on the named page.

use deck_core::config::{
    AgentTools, AppConfig, Density, GatewayMode, MemoryConfig, SessionView, UiFont,
};
use deck_core::mux::{BackendChoice, MuxKind};

use super::Desktop;
use crate::app::{DEFAULT_FONT, MAX_FONT, MIN_FONT};
use crate::app_update::{self, CURRENT, Phase};
use crate::notify_view::NotifyAction;
use crate::settings_page::OmpDeckPage;
use crate::update::{UpdateState, status_line};

/// One notification toggle of Settings → Notifications.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotifyToggle {
    Desktop,
    TurnFinished,
    Attention,
    Exited,
    AgentMessages,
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
    /// Takes effect after restarting OmpDeck (the app says so).
    NativeDecorations(bool),
    SessionView(SessionView),
    SessionBackend(BackendChoice),
    Memory(MemoryConfig),
    AgentTools(AgentTools),
    Checkpoints(bool),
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
    /// Version of a known newer release that this install can apply by itself.
    pub app_install: Option<&'a str>,
    /// The gateway's lifetime mode (what mobile access is, `Off` while unknown).
    pub gateway_mode: GatewayMode,
    /// The gateway can take a mode change now.
    pub gateway_editable: bool,
    pub gateway_note: &'static str,
    pub gateway_error: Option<&'a str>,
    /// Smallest, largest and default terminal font size.
    pub terminal_font: (f32, f32, f32),
}

impl Desktop {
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
    pub fn update_badge(&self) -> Option<String> {
        self.app.app_update_bar().map(|v| v.label()).or_else(|| {
            self.app
                .update
                .available()
                .map(|(_, latest)| format!("omp {latest}"))
        })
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

    pub fn preference_status(&self) -> PreferenceStatus<'_> {
        let app = &self.app;
        let gateway = app.gw.gateway();
        let backends = gateway
            .as_deref()
            .map_or(&[][..], |g| g.backends.as_slice());
        let card = app.app_update.card(app.cfg.check_app_updates, 0);
        let app_update = match card.phase {
            Phase::Downloading { .. } => "Downloading…".to_owned(),
            Phase::Applying => "Installing…".to_owned(),
            Phase::Restarting => "Restarting…".to_owned(),
            Phase::Failed(e) => format!("The update failed: {e}"),
            Phase::NeedsManual { .. } => {
                "Downloaded; finishing it needs a command. Open the full Updates page.".to_owned()
            }
            _ => match card.kind.and_then(app_update::cannot_update) {
                Some(why) if matches!(card.state, app_update::CheckState::Unknown) => why,
                _ => app_update::status_line(card.state),
            },
        };
        let link_up = app.gw.is_up();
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
            app_busy: card.phase.is_busy()
                || matches!(card.state, app_update::CheckState::Checking),
            app_install: card
                .available
                .filter(|_| {
                    !card.phase.is_busy()
                        && card
                            .kind
                            .is_some_and(|k| app_update::cannot_update(k).is_none())
                })
                .map(|r| r.version.as_str()),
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
        let app = &mut self.app;
        match change {
            PreferenceChange::AppScale(v) => app.set_ui_scale(v),
            PreferenceChange::TerminalFont(v) => app.set_font_size(v),
            PreferenceChange::Theme(v) => app.set_native_theme(v),
            PreferenceChange::Density(v) => app.set_density(v),
            PreferenceChange::SeparatedPanels(v) => app.set_separated_panels(v),
            PreferenceChange::UiFont(v) => app.set_ui_font(v),
            PreferenceChange::NativeDecorations(v) => app.set_native_decorations(v),
            PreferenceChange::SessionView(v) => {
                app.cfg.session_view = v;
                app.dirty = true;
            }
            PreferenceChange::SessionBackend(v) => app.set_session_backend(v),
            PreferenceChange::Memory(v) => {
                app.cfg.memory = v.normalized();
                app.dirty = true;
            }
            PreferenceChange::AgentTools(v) => {
                app.cfg.agent_tools = v;
                app.dirty = true;
            }
            PreferenceChange::Checkpoints(v) => {
                app.cfg.checkpoints = v;
                app.dirty = true;
            }
            PreferenceChange::FollowAgentWorktree(v) => {
                app.cfg.follow_agent_worktree = v;
                app.dirty = true;
            }
            PreferenceChange::Notify(toggle, v) => app.apply_notify_action(match toggle {
                NotifyToggle::Desktop => NotifyAction::Desktop(v),
                NotifyToggle::TurnFinished => NotifyAction::TurnFinished(v),
                NotifyToggle::Attention => NotifyAction::Attention(v),
                NotifyToggle::Exited => NotifyAction::Exited(v),
                NotifyToggle::AgentMessages => NotifyAction::AgentMessages(v),
                NotifyToggle::OnlyWhenUnfocused => NotifyAction::OnlyWhenUnfocused(v),
                NotifyToggle::WhileViewing => NotifyAction::WhileViewing(v),
                NotifyToggle::Sound => NotifyAction::Sound(v),
            }),
            PreferenceChange::TestNotification => app.apply_notify_action(NotifyAction::Test),
            PreferenceChange::CheckOmpUpdates(v) => {
                app.cfg.check_updates = v;
                app.dirty = true;
            }
            PreferenceChange::CheckOmpUpdatesNow => app.check_updates_manually(),
            PreferenceChange::CheckAppUpdates(v) => {
                app.apply_app_update_setting(app_update::SettingsAction::SetCheck(v));
            }
            PreferenceChange::CheckAppUpdatesNow => {
                app.apply_app_update_setting(app_update::SettingsAction::CheckNow);
            }
            PreferenceChange::InstallAppUpdate => {
                app.apply_app_update_setting(app_update::SettingsAction::Install);
            }
            PreferenceChange::GatewayMode(v) => app.set_gateway_mode(v),
        }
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
