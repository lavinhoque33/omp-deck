//! The Settings window: an overlay over the whole app (like the session tree and Usage windows)
//! with a nav rail on the left (OmpDeck's own preferences, then omp's settings tabs) and the
//! selected section on the right, with a search field that filters across every omp tab.

pub(crate) mod health;

use std::path::Path;

use crate::advisor_page::{AdvisorAction, AdvisorState};
use crate::agent_config::{AgentsAction, AgentsState};
use crate::icons::Icon;
use crate::icons::{
    ICON_BELL, ICON_CIRCLE_ALERT, ICON_CIRCLE_ARROW_UP, ICON_CLOUD_UPLOAD, ICON_PALETTE,
    ICON_SLIDERS_HORIZONTAL, ICON_WORKFLOW,
};
use deck_core::config::{AgentTools, Density, GatewayMode, MemoryConfig, UiFont};
use deck_core::mux::BackendChoice;
use deck_core::omp::{Setting, SettingsCatalog};
use deck_service::gateway::protocol::{Effective, Supervision};
use serde_json::Value;

use crate::backup_view::ServerForm;
use crate::notify_view::NotifyAction;
use crate::omp_settings::Model;
use crate::plugins_page::{PluginsAction, PluginsState};

/// One page of the settings area: an OmpDeck subpage, project sync, the custom agents, or omp's
/// catalog tab `i`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Entry {
    OmpDeck(OmpDeckPage),
    Sync,
    Agents,
    Omp(usize),
    /// omp's "Installed" page: the plugins `omp plugin list` reports.
    Plugins,
    /// `/advisor configure`: a `WATCHDOG.yml`.
    Advisor,
}

impl Default for Entry {
    fn default() -> Self {
        Self::OmpDeck(OmpDeckPage::General)
    }
}

/// The subpages of Settings → OmpDeck, in nav order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OmpDeckPage {
    General,
    Appearance,
    Notifications,
    AgentTools,
    Health,
    Updates,
    Backup,
}

impl OmpDeckPage {
    pub const ALL: [Self; 7] = [
        Self::General,
        Self::Appearance,
        Self::Notifications,
        Self::AgentTools,
        Self::Health,
        Self::Updates,
        Self::Backup,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Appearance => "Appearance",
            Self::Notifications => "Notifications",
            Self::AgentTools => "Agent tools",
            Self::Health => "Health",
            Self::Updates => "Updates",
            Self::Backup => "Backup",
        }
    }

    /// Stable id part of the palette command.
    pub fn slug(self) -> &'static str {
        match self {
            Self::General => "general",
            Self::Appearance => "appearance",
            Self::Notifications => "notifications",
            Self::AgentTools => "agent-tools",
            Self::Health => "health",
            Self::Updates => "updates",
            Self::Backup => "backup",
        }
    }

    pub fn icon(self) -> Icon {
        match self {
            Self::General => ICON_SLIDERS_HORIZONTAL,
            Self::Appearance => ICON_PALETTE,
            Self::Notifications => ICON_BELL,
            Self::AgentTools => ICON_WORKFLOW,
            Self::Health => ICON_CIRCLE_ALERT,
            Self::Updates => ICON_CIRCLE_ARROW_UP,
            Self::Backup => ICON_CLOUD_UPLOAD,
        }
    }
}

/// State of the omp half of the page.
#[derive(Default)]
struct OmpPane {
    catalog_revision: u64,
    model: Option<Model>,
    loading: bool,
    load_error: Option<String>,
    /// omp's page that was asked for before the catalog was loaded.
    pending_page: Option<String>,
    query: String,
    /// The project's own settings file (JSON) of the active tab, which supplies some values.
    layer: Option<Value>,
}

#[derive(Default)]
pub struct SettingsState {
    selected: Entry,
    pub(crate) health: health::State,
    omp: OmpPane,
    pub agents: AgentsState,
    pub plugins: PluginsState,
    pub advisor: AdvisorState,
    /// The project whose settings file `omp.layer` holds (`Some(None)`: no project).
    layer_for: Option<Option<std::path::PathBuf>>,
    /// The backup server form (kept while switching pages).
    pub server_form: ServerForm,
}

impl SettingsState {
    pub(crate) fn native_page(&self) -> Option<crate::PreferencePage> {
        use crate::PreferencePage as P;
        Some(match self.selected {
            Entry::Agents => P::Agents,
            Entry::Plugins => P::Plugins,
            Entry::Advisor => P::Advisor,
            Entry::Sync => P::Sync,
            Entry::OmpDeck(OmpDeckPage::Backup) => P::Backup,
            Entry::OmpDeck(OmpDeckPage::General) => P::General,
            Entry::OmpDeck(OmpDeckPage::Appearance) => P::Appearance,
            Entry::OmpDeck(OmpDeckPage::Notifications) => P::Notifications,
            Entry::OmpDeck(OmpDeckPage::Updates) => P::Updates,
            Entry::OmpDeck(OmpDeckPage::AgentTools) => P::AgentTools,
            _ => return None,
        })
    }

    pub(crate) fn advanced_page(&self) -> Option<usize> {
        match self.selected {
            Entry::Omp(i) => Some(i),
            Entry::OmpDeck(OmpDeckPage::Health) => Some(usize::MAX),
            _ => None,
        }
    }

    pub(crate) fn catalog_state(&self) -> (u64, bool) {
        (self.omp.catalog_revision, self.omp.loading)
    }

    pub(crate) fn native_catalog(&self) -> (Option<&Model>, &str, Option<&str>) {
        (
            self.omp.model.as_ref(),
            &self.omp.query,
            self.omp.load_error.as_deref(),
        )
    }

    pub(crate) fn request_catalog(&mut self, reload: bool) -> bool {
        if self.omp.loading
            || (!reload && (self.omp.model.is_some() || self.omp.load_error.is_some()))
        {
            return false;
        }
        self.omp.loading = true;
        true
    }

    pub(crate) fn change(&mut self, key: &str, value: Option<Value>) -> Option<SettingsAction> {
        let row = self.omp.model.as_mut()?.find_mut(key)?;
        if row.pending || row.hidden() {
            return None;
        }
        row.begin(value.clone());
        Some(match value {
            Some(value) => SettingsAction::WriteSetting {
                setting: Box::new(row.setting.clone()),
                value,
            },
            None => SettingsAction::ResetSetting {
                key: key.to_owned(),
            },
        })
    }
    /// The window opens: it takes the keyboard, and the agents page rereads the files.
    pub fn opened(&mut self) {
        // The project's file may have changed since: read it again.
        self.layer_for = None;
        self.health.invalidate();

        match self.selected {
            Entry::Agents => self.agents.opened(),
            Entry::Plugins => self.plugins.opened(),
            Entry::Advisor => self.advisor.opened(),
            _ => {}
        }
    }

    /// A catalog load finished (success or failure).
    pub fn catalog_loaded(&mut self, result: Result<SettingsCatalog, String>, config_dir: String) {
        let pane = &mut self.omp;
        pane.loading = false;

        match result {
            Ok(catalog) => {
                let mut model = Model::from_catalog(catalog, config_dir);
                model.set_project_layer(pane.layer.as_ref());
                pane.model = Some(model);

                {
                    pane.catalog_revision += 1;
                }
                pane.load_error = None;
                // A page omp has but OmpDeck's catalog lacks leaves the first one shown.
                if let Some(id) = pane.pending_page.take() {
                    self.show_omp_page(&id);
                }
            }
            Err(e) => {
                pane.pending_page = None;
                pane.load_error = Some(e);
            }
        }
    }

    /// Show omp's settings (what omp's own `/settings` screen is): its category `page` (omp's
    /// page ids are the catalog's tab ids), or the first. Applied when the catalog arrives if it
    /// has not yet.
    pub fn open_omp_page(&mut self, page: Option<&str>) {
        self.selected = Entry::Omp(0);
        self.omp.query.clear();
        self.omp.pending_page = None;
        let Some(id) = page else { return };
        // OmpDeck's own pages (omp's "Installed" page is `plugins`) need no catalog.
        if self.show_own_page(id) {
            return;
        }
        if self.omp.model.is_none() {
            self.omp.pending_page = Some(id.to_owned());
        } else {
            self.show_omp_page(id);
        }
    }

    /// Show one OmpDeck subpage.
    pub fn show_ompdeck_page(&mut self, page: OmpDeckPage) {
        self.selected = Entry::OmpDeck(page);
        self.omp.query.clear();
    }

    /// Show the project sync page.
    pub fn show_sync(&mut self) {
        self.selected = Entry::Sync;
        self.omp.query.clear();
    }

    /// Show the custom agents page (rereading the agent files).
    pub fn show_agents(&mut self) {
        self.selected = Entry::Agents;
        self.omp.query.clear();
        self.agents.opened();
    }

    /// Show the Plugins page (rereading the plugin list).
    pub fn show_plugins(&mut self) {
        self.selected = Entry::Plugins;
        self.omp.query.clear();
        self.plugins.opened();
    }

    /// Show the Advisor page (rereading the file).
    pub fn show_advisor(&mut self) {
        self.selected = Entry::Advisor;
        self.omp.query.clear();
        self.advisor.opened();
    }

    /// The pages OmpDeck draws itself for what omp's `/settings` shows as its own pages: omp's
    /// "Installed" page (`plugins`; `installed` and `plugin` are tolerated) and the advisor.
    fn show_own_page(&mut self, id: &str) -> bool {
        match id {
            "plugins" | "plugin" | "installed" => self.show_plugins(),
            "advisor" => self.show_advisor(),
            _ => return false,
        }
        true
    }

    /// Show the search results for one omp setting key (a link to that setting).
    pub fn show_omp_setting(&mut self, key: &str) {
        self.selected = Entry::Omp(0);
        self.omp.query = key.to_owned();
    }
    /// The effective value (saved, else default) of omp setting `key` as the loaded catalog has it.
    pub fn omp_effective(&self, key: &str) -> Option<&Value> {
        self.omp.model.as_ref()?.find(key)?.effective()
    }

    /// The project whose settings file the badges and hidden editors follow is `project`: the
    /// file to read, when it is not the one already read (or being read). With no project there
    /// is no file, and the marks are cleared at once.
    pub fn layer_request(&mut self, project: Option<&Path>) -> Option<std::path::PathBuf> {
        if self.layer_for.as_ref().map(|p| p.as_deref()) == Some(project) {
            return None;
        }
        self.layer_for = Some(project.map(Path::to_path_buf));
        match project {
            Some(p) => Some(p.to_path_buf()),
            None => {
                self.apply_layer(None);
                None
            }
        }
    }

    /// The settings file of `project` was read (`None`: it has none, or not a JSON object): the
    /// rows it supplies get an "overridden by" badge, and omp's three editors that it hides go.
    /// A reply for a project no longer followed is dropped.
    pub fn project_layer(&mut self, project: &Path, layer: Option<Value>) {
        if self.layer_for.as_ref().and_then(Option::as_deref) == Some(project) {
            self.apply_layer(layer);
        }
    }

    fn apply_layer(&mut self, layer: Option<Value>) {
        let pane = &mut self.omp;
        pane.layer = layer;

        if let Some(model) = &mut pane.model {
            model.set_project_layer(pane.layer.as_ref());

            {
                pane.catalog_revision += 1;
            }
        }
    }

    /// `(id, label)` of omp's settings categories once the catalog is loaded, then the pages
    /// OmpDeck draws itself.
    pub fn omp_pages(&self) -> Vec<(String, String)> {
        let mut pages: Vec<(String, String)> = self.omp.model.as_ref().map_or_else(Vec::new, |m| {
            m.tabs
                .iter()
                .map(|t| (t.id.clone(), t.label.clone()))
                .collect()
        });
        pages.push(("plugins".to_owned(), "Plugins".to_owned()));
        pages.push(("advisor".to_owned(), "Advisor".to_owned()));
        pages
    }

    /// Show omp's settings category `id`; false when the catalog has none by that id.
    pub fn show_omp_page(&mut self, id: &str) -> bool {
        if self.show_own_page(id) {
            return true;
        }
        let Some(i) = self
            .omp
            .model
            .as_ref()
            .and_then(|m| m.tabs.iter().position(|t| t.id == id))
        else {
            return false;
        };
        self.selected = Entry::Omp(i);
        self.omp.query.clear();
        true
    }

    /// A write finished; returns the row's label for the toast (the key if the row is gone).
    pub fn write_done(&mut self, key: &str, outcome: Result<Option<Value>, String>) -> String {
        match self.omp.model.as_mut().and_then(|m| m.find_mut(key)) {
            Some(row) => {
                row.finish(outcome);
                row.label.clone()
            }
            None => key.to_owned(),
        }
    }
}

#[derive(Debug, PartialEq)]
pub enum SettingsAction {
    RefreshHealth,
    ReviewSession(usize),

    FontSize(f32),
    /// App-wide zoom factor (1.0 = 100 %).
    UiScale(f32),

    Density(Density),
    SeparatedPanels(bool),
    UiFont(UiFont),
    NativeDecorations(bool),
    /// The whole "Agent tools" group after one toggle changed.
    AgentTools(AgentTools),
    HonorSubagentEffort(bool),
    Handoff(deck_core::config::HandoffConfig),
    /// "Checkpoint the repo before agent edits" (`AppConfig.checkpoints`).
    Checkpoints(bool),
    /// "Show the agent's browser" (`AppConfig.browser_view`).
    BrowserView(bool),
    /// "Guess it from the agent's commands" (`AppConfig.follow_agent_worktree`).
    FollowAgentWorktree(bool),
    SetCheckUpdates(bool),
    CheckUpdates,

    WriteSetting {
        setting: Box<Setting>,
        value: Value,
    },
    ResetSetting {
        key: String,
    },

    /// Run omp's official installer in a tab (omp was not found).
    InstallOmp,

    /// Where new sessions run (Unix: tmux or the OmpDeck host).
    SessionBackend(BackendChoice),
    SessionView(deck_core::config::SessionView),
    /// The whole memory profile after one control changed (`AppConfig.memory`).
    Memory(MemoryConfig),

    Notify(NotifyAction),
    /// The gateway lifetime mode (Settings → Mobile access).
    GatewayMode(GatewayMode),

    AppUpdate(crate::app_update::SettingsAction),
    /// Settings → Agents.
    Agents(AgentsAction),
    /// Settings → Plugins.
    Plugins(PluginsAction),
    /// Settings → Advisor.
    Advisor(AdvisorAction),
}

pub(crate) fn requested_text(mode: GatewayMode) -> &'static str {
    match mode {
        GatewayMode::Off => "Off",
        GatewayMode::WhileOpen => "While open",
        GatewayMode::Background => "Always on",
    }
}

/// `(headline, detail)`: the headline fits a row, the detail wraps under it.
type StatusText = (String, Option<String>);

pub(crate) fn effective_text(e: &Effective) -> StatusText {
    match e {
        Effective::OnDemand => ("Runs while needed".to_owned(), None),
        Effective::Background => ("Running in the background".to_owned(), None),
        Effective::Maintenance(p) => (
            "Maintenance".to_owned(),
            Some(format!("{p:?}: draining, refusing new work")),
        ),
        Effective::Stopping => (
            "Stopping".to_owned(),
            Some("No window and no work left.".to_owned()),
        ),
    }
}

/// Strips a `Failed("…")` Debug wrapper a message may have been given on the way.
fn plain_message(e: &str) -> &str {
    e.strip_prefix("Failed(\"")
        .and_then(|r| r.strip_suffix("\")"))
        .unwrap_or(e)
}

pub(crate) fn supervision_text(s: &Supervision) -> StatusText {
    match s {
        Supervision::None => ("Not requested".to_owned(), None),
        Supervision::Active { registration } => ("Active".to_owned(), Some(registration.clone())),
        Supervision::Registered { registration } => (
            "Registered, waiting for the supervisor".to_owned(),
            Some(registration.clone()),
        ),
        Supervision::Failed(e) => (
            "Registration failed".to_owned(),
            Some(plain_message(e).to_owned()),
        ),
    }
}

#[cfg(test)]
mod tests {
    use deck_core::omp::SettingsTab;

    use super::*;

    fn catalog() -> SettingsCatalog {
        let tab = |id: &str| SettingsTab {
            id: id.into(),
            label: id.into(),
            settings: Vec::new(),
        };
        SettingsCatalog {
            tabs: vec![tab("appearance"), tab("model"), tab("shell")],
        }
    }

    fn selected(state: &SettingsState) -> Entry {
        state.selected
    }

    #[test]
    fn an_omp_page_asked_for_before_the_catalog_loads_shows_when_it_arrives() {
        let mut state = SettingsState::default();
        state.open_omp_page(Some("shell"));
        assert_eq!(selected(&state), Entry::Omp(0));
        state.catalog_loaded(Ok(catalog()), "~/.omp/agent".into());
        assert_eq!(selected(&state), Entry::Omp(2));
        // Consumed: a reload does not move the page again.
        state.show_omp_page("model");
        state.catalog_loaded(Ok(catalog()), "~/.omp/agent".into());
        assert_eq!(selected(&state), Entry::Omp(1));
    }

    #[test]
    fn an_omp_page_the_catalog_lacks_or_a_failed_load_leaves_the_first_page() {
        let mut state = SettingsState::default();
        state.open_omp_page(Some("bogus"));
        state.catalog_loaded(Ok(catalog()), String::new());
        assert_eq!(selected(&state), Entry::Omp(0));

        let mut state = SettingsState::default();
        state.open_omp_page(Some("shell"));
        state.catalog_loaded(Err("no omp".into()), String::new());
        state.catalog_loaded(Ok(catalog()), String::new());
        assert_eq!(selected(&state), Entry::Omp(0));
    }

    #[test]
    fn a_loaded_catalog_shows_the_page_at_once_and_none_means_the_first() {
        let mut state = SettingsState::default();
        state.catalog_loaded(Ok(catalog()), String::new());
        state.open_omp_page(Some("model"));
        assert_eq!(selected(&state), Entry::Omp(1));
        state.open_omp_page(None);
        assert_eq!(selected(&state), Entry::Omp(0));
    }
    #[test]
    fn omps_installed_page_lands_on_plugins_even_before_the_catalog_loads() {
        let mut state = SettingsState::default();
        state.open_omp_page(Some("plugins"));
        assert_eq!(selected(&state), Entry::Plugins);
        // Nothing waits for the catalog: a later load leaves the page where it is.
        state.catalog_loaded(Ok(catalog()), String::new());
        assert_eq!(selected(&state), Entry::Plugins);
        state.open_omp_page(Some("advisor"));
        assert_eq!(selected(&state), Entry::Advisor);
        assert!(state.show_omp_page("installed"));
        assert_eq!(selected(&state), Entry::Plugins);
        let pages = state.omp_pages();
        assert!(pages.iter().any(|(id, _)| id == "plugins"));
        assert!(pages.iter().any(|(id, _)| id == "advisor"));
    }

    #[test]
    fn the_project_file_is_followed_per_project_and_a_stale_reply_is_dropped() {
        let mut state = SettingsState::default();
        let a = Path::new("/proj/a");
        let b = Path::new("/proj/b");
        assert_eq!(state.layer_request(Some(a)), Some(a.to_path_buf()));
        // Asked once; the same project does not read the file again.
        assert_eq!(state.layer_request(Some(a)), None);
        assert_eq!(state.layer_request(Some(b)), Some(b.to_path_buf()));
        state.project_layer(a, Some(serde_json::json!({"x": 1})));
        assert!(state.omp.layer.is_none(), "the reply for a was dropped");
        state.project_layer(b, Some(serde_json::json!({"x": 1})));
        assert!(state.omp.layer.is_some());
        // No project: nothing to read, and the marks go.
        assert_eq!(state.layer_request(None), None);
        assert!(state.omp.layer.is_none());
        // Reopening the window reads it again.
        state.opened();
        assert_eq!(state.layer_request(Some(b)), Some(b.to_path_buf()));
    }
}
