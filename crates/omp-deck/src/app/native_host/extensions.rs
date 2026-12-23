//! What the native Agents, Plugins and Advisor settings pages need from the hosted desktop. The
//! page models (`agent_config`, `plugins_page`, `advisor_page`) keep their drafts, guards and
//! validation; every change returns the action the app runs by the same handler as the legacy
//! Settings page (`App::settings_action`), over the one gateway. Views borrow the state: pump
//! first (`*_pump`, the reads a page owes), then read the view.

use std::path::{Path, PathBuf};

use deck_core::omp::{AdvisorScope, PluginScope};
use serde_json::Value;

use super::{Desktop, PreferencePage};
use crate::advisor_page::AdvisorAction;
pub use crate::advisor_page::native::{
    AdvisorView, Choice, DeleteView as AdvisorDeleteView, EntryView, Flag, Foreign, Text, ToolView,
};
pub use crate::advisor_page::{ENABLE_KEY, TOOLS};
use crate::agent_config::AgentsAction;
pub use crate::agent_config::Part;
pub use crate::agent_config::native::{
    AgentDetail, AgentGroup, AgentModelEdit, AgentModelTarget, AgentRow, AgentsView, CreateView,
    CustomizeTarget, DeleteView as AgentDeleteView, ModelChip, ModelPick, PromptView, Replaced,
    TargetView, Tone,
};
use crate::model_picker::{LoadState, PickerAction};
use crate::plugins_page::PluginsAction;
pub use crate::plugins_page::native::{
    FeatureView, MarketView, ModalView, NpmView, PluginsView, SettingView, SettingsPane,
};
pub use crate::plugins_page::{Editor, Shown};
use crate::settings_page::SettingsAction;

/// One of the pages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Agents,
    Plugins,
    Advisor,
}

impl Desktop {
    pub fn plugin_setting_index(&self) -> Vec<(&str, &str, Option<&str>)> {
        self.app.settings.plugins.setting_index()
    }

    // ------------------------------------------------------------------ shell

    /// The page the legacy Settings state shows, when it is one of these three.
    pub fn extensions_page(&self) -> Option<Page> {
        if !self.app.settings_open {
            return None;
        }
        match self.app.settings.native_page()? {
            PreferencePage::Agents => Some(Page::Agents),
            PreferencePage::Plugins => Some(Page::Plugins),
            PreferencePage::Advisor => Some(Page::Advisor),
            _ => None,
        }
    }

    pub fn extensions_open(&self) -> bool {
        self.extensions_page().is_some()
    }

    /// Switches pages inside the open Settings (each rereads what it shows).
    pub fn show_extensions(&mut self, page: Page) {
        let settings = &mut self.app.settings;
        match page {
            Page::Agents => settings.show_agents(),
            Page::Plugins => settings.show_plugins(),
            Page::Advisor => settings.show_advisor(),
        }
    }

    pub fn close_extensions(&mut self) {
        self.app.close_settings();
    }

    /// omp is installed: Plugins and Advisor need it.
    pub fn extensions_omp_found(&self) -> bool {
        self.app.omp_found()
    }

    /// The folder name of the active session tab, for the scope hints.
    pub fn extensions_project(&self) -> Option<(String, PathBuf)> {
        let (project, _) = self.app.settings_context();
        project.map(|p| {
            (
                p.file_name().map_or_else(
                    || p.display().to_string(),
                    |n| n.to_string_lossy().into_owned(),
                ),
                p.to_path_buf(),
            )
        })
    }

    /// The model dropdown's own controls (reload, star, provider filter, log in): shared by the
    /// agent and advisor editors. Choosing a model is [`Self::agents_edit_models`] /
    /// [`Self::advisor_pick`].
    pub fn extensions_model_control(&mut self, action: PickerAction) {
        let a = match action {
            PickerAction::Refresh => AgentsAction::ReloadModels,
            PickerAction::ToggleFavorite(s) => AgentsAction::ToggleFavorite(s),
            PickerAction::SetProvider(p) => AgentsAction::ModelProvider(p),
            PickerAction::Login(p) => AgentsAction::Login(p),
            PickerAction::Switch { .. }
            | PickerAction::Effort(_)
            | PickerAction::SetLimit { .. }
            | PickerAction::ConfirmLimit
            | PickerAction::ForgetLimit => return,
        };
        self.app.settings_action(SettingsAction::Agents(a));
    }

    fn run_agents(&mut self, action: Option<AgentsAction>) {
        if let Some(a) = action {
            self.app.settings_action(SettingsAction::Agents(a));
        }
    }

    // ------------------------------------------------------------------ agents

    /// The reads the page owes; call once per frame while it is shown.
    pub fn agents_pump(&mut self) {
        let a = self.app.settings.agents.native_pump();
        self.run_agents(a);
        self.app.settings.agents.native_ensure_draft();
    }

    pub fn agents_view(&self) -> AgentsView<'_> {
        self.app.settings.agents.native_view(&self.app.models)
    }

    pub fn agents_reload(&mut self) {
        self.app.settings.agents.native_reload();
    }

    pub fn agents_select(&mut self, path: &Path) {
        self.app.settings.agents.native_select(path);
    }

    pub fn agents_filter(&mut self, text: &str) {
        self.app.settings.agents.native_filter(text);
    }

    /// The prompt editor's text, mirrored into the selected file's draft.
    pub fn agents_draft(&mut self, text: &str) {
        self.app.settings.agents.native_draft_text(text);
    }

    pub fn agents_save_prompt(&mut self) {
        let a = self.app.settings.agents.native_save_prompt();
        self.run_agents(a);
    }

    pub fn agents_revert_prompt(&mut self) {
        self.app.settings.agents.native_revert_prompt();
    }

    /// "Keep my edits" after the file changed on disk.
    pub fn agents_keep_edits(&mut self) {
        self.app.settings.agents.native_keep_edits();
    }

    pub fn agents_dismiss_failure(&mut self) {
        self.app.settings.agents.native_dismiss_failure();
    }

    pub fn agents_ask_delete(&mut self) {
        self.app.settings.agents.native_ask_delete();
    }

    pub fn agents_cancel_delete(&mut self) {
        self.app.settings.agents.native_cancel_delete();
    }

    pub fn agents_confirm_delete(&mut self) {
        let a = self.app.settings.agents.native_confirm_delete();
        self.run_agents(a);
    }

    pub fn agents_set_enabled(&mut self, on: bool) {
        let a = self.app.settings.agents.native_set_enabled(on);
        self.run_agents(a);
    }

    pub fn agents_remove_override(&mut self) {
        let a = self.app.settings.agents.native_remove_override();
        self.run_agents(a);
    }

    pub fn agents_edit_models(&mut self, target: &AgentModelTarget, edit: AgentModelEdit) {
        let app = &mut self.app;
        let a = app
            .settings
            .agents
            .native_edit_models(target, edit, &app.models);
        self.run_agents(a);
    }

    pub fn agents_customize(&mut self, target: usize) {
        let a = self.app.settings.agents.native_customize(target);
        self.run_agents(a);
    }

    /// Opens the "New agent" form on `target` (an index of the form's locations).
    pub fn agents_new(&mut self, target: usize) {
        self.app.settings.agents.native_new(target);
    }

    pub fn agents_creating(&self) -> bool {
        self.app.settings.agents.native_create_open()
    }

    pub fn agents_create_fields(&mut self, name: &str, description: &str, body: &str) {
        self.app
            .settings
            .agents
            .native_create_fields(name, description, body);
    }

    pub fn agents_create_target(&mut self, index: usize) {
        self.app.settings.agents.native_create_target(index);
    }

    pub fn agents_create_cancel(&mut self) {
        self.app.settings.agents.native_create_cancel();
    }

    pub fn agents_create_submit(&mut self) {
        let a = self.app.settings.agents.native_create_submit();
        self.run_agents(a);
    }

    pub fn agents_open_file(&mut self, path: PathBuf) {
        self.run_agents(Some(AgentsAction::OpenFile(path)));
    }

    pub fn agents_open_folder(&mut self, dir: PathBuf) {
        self.run_agents(Some(AgentsAction::OpenFolder(dir)));
    }

    pub fn agents_copy_path(&mut self, path: &Path) {
        self.run_agents(Some(AgentsAction::CopyPath(path.display().to_string())));
    }

    /// Files with unsaved prompt edits.
    pub fn agents_unsaved(&self) -> usize {
        self.app.settings.agents.unsaved()
    }

    // ------------------------------------------------------------------ plugins

    fn run_plugins(&mut self, action: Option<PluginsAction>) {
        if let Some(a) = action {
            self.app.settings_action(SettingsAction::Plugins(a));
        }
    }

    pub fn plugins_pump(&mut self) {
        for a in self.app.settings.plugins.native_pump() {
            self.app.settings_action(SettingsAction::Plugins(a));
        }
    }

    pub fn plugins_view(&self) -> PluginsView<'_> {
        let (project, _) = self.app.settings_context();
        self.app.settings.plugins.native_view(project.is_some())
    }

    /// An omp session is open to reload its plugins once idle.
    pub fn plugins_live(&self) -> bool {
        self.app.settings_context().1
    }

    pub fn plugins_reload(&mut self) {
        self.app.settings.plugins.native_reload();
    }

    pub fn plugins_toggle_open(&mut self, name: &str) {
        self.app.settings.plugins.native_toggle_open(name);
    }

    pub fn plugins_enable_npm(&mut self, name: &str, on: bool) {
        let a = self.app.settings.plugins.native_enable_npm(name, on);
        self.run_plugins(a);
    }

    pub fn plugins_enable_market(&mut self, index: usize, on: bool) {
        let ok = self.app.settings_context().0.is_some();
        let a = self
            .app
            .settings
            .plugins
            .native_enable_market(index, on, ok);
        self.run_plugins(a);
    }

    pub fn plugins_market_scope(&mut self, index: usize, scope: PluginScope) {
        let ok = self.app.settings_context().0.is_some();
        self.app
            .settings
            .plugins
            .native_market_scope(index, scope, ok);
    }

    pub fn plugins_feature(&mut self, pkg: &str, feature: &str, on: bool) {
        let a = self.app.settings.plugins.native_feature(pkg, feature, on);
        self.run_plugins(a);
    }

    /// A toggle or a choice, written at once; `None` restores the manifest default.
    pub fn plugins_set(&mut self, pkg: &str, key: &str, value: Option<Value>) {
        let a = self.app.settings.plugins.native_set(pkg, key, value);
        self.run_plugins(a);
    }

    pub fn plugins_field_edit(&mut self, pkg: &str, key: &str, text: &str) {
        self.app.settings.plugins.native_field_edit(pkg, key, text);
    }

    pub fn plugins_field_cancel(&mut self, pkg: &str, key: &str) {
        self.app.settings.plugins.native_field_cancel(pkg, key);
    }

    pub fn plugins_field_commit(&mut self, pkg: &str, key: &str) {
        let a = self.app.settings.plugins.native_field_commit(pkg, key);
        self.run_plugins(a);
    }

    pub fn plugins_secret_open(&mut self, pkg: &str, key: &str) {
        self.app.settings.plugins.native_secret_open(pkg, key);
    }

    pub fn plugins_secret_clear_open(&mut self, pkg: &str, key: &str) {
        self.app.settings.plugins.native_secret_clear_open(pkg, key);
    }

    pub fn plugins_modal_cancel(&mut self) {
        self.app.settings.plugins.native_modal_cancel();
    }

    pub fn plugins_modal_open(&self) -> bool {
        self.app.settings.plugins.native_modal_open()
    }

    /// Writes the typed secret; the text is not kept anywhere.
    pub fn plugins_secret_save(&mut self, typed: String) {
        let a = self.app.settings.plugins.native_secret_save(typed);
        self.run_plugins(a);
    }

    pub fn plugins_secret_clear(&mut self) {
        let a = self.app.settings.plugins.native_secret_clear_confirm();
        self.run_plugins(a);
    }

    // ------------------------------------------------------------------ advisor

    fn run_advisor(&mut self, action: Option<AdvisorAction>) {
        if let Some(a) = action {
            self.app.settings_action(SettingsAction::Advisor(a));
        }
    }

    /// The reads the page owes (the document of the active tab's project, omp's settings
    /// catalog for `advisor.enabled`); call once per frame while it is shown.
    pub fn advisor_pump(&mut self) {
        let project = self.app.settings_project();
        let a = self.app.settings.advisor.native_pump(project.as_deref());
        self.run_advisor(a);
        let app = &mut self.app;
        if app.omp_found() && app.settings.request_catalog(false) {
            app.load_catalog();
        }
        if matches!(app.models.state, LoadState::NotLoaded) {
            self.run_agents(Some(AgentsAction::ReloadModels));
        }
    }

    pub fn advisor_view(&self) -> AdvisorView<'_> {
        let app = &self.app;
        let (project, live) = app.settings_context();
        let enabled = app
            .settings
            .omp_effective(ENABLE_KEY)
            .and_then(Value::as_bool);
        app.settings
            .advisor
            .native_view(project, enabled, live, &app.models)
    }

    /// Reread the file (or retry a failed read); refused while there are unsaved changes.
    pub fn advisor_reread(&mut self) {
        self.app.settings.advisor.native_reread();
    }

    /// Switches between the project's and the user's document.
    pub fn advisor_set_scope(&mut self, scope: AdvisorScope) {
        let has_project = self.app.settings_context().0.is_some();
        self.app
            .settings
            .advisor
            .native_set_scope(scope, has_project);
    }

    pub fn advisor_set_shared(&mut self, instructions: Option<&str>, max_notes: Option<&str>) {
        self.app
            .settings
            .advisor
            .native_set_shared(instructions, max_notes);
    }

    pub fn advisor_set_text(&mut self, index: usize, field: Text, text: &str) {
        self.app
            .settings
            .advisor
            .native_set_text(index, field, text);
    }

    pub fn advisor_set_choice(&mut self, index: usize, field: Choice, value: Option<&str>) {
        self.app
            .settings
            .advisor
            .native_set_choice(index, field, value);
    }

    pub fn advisor_set_flag(&mut self, index: usize, field: Flag, value: Option<bool>) {
        self.app
            .settings
            .advisor
            .native_set_flag(index, field, value);
    }

    pub fn advisor_tools_default(&mut self, index: usize, default: bool) {
        self.app
            .settings
            .advisor
            .native_tools_default(index, default);
    }

    pub fn advisor_tool(&mut self, index: usize, tool: &str, on: bool) {
        self.app.settings.advisor.native_tool(index, tool, on);
    }

    /// A model dropdown choice for advisor `index`.
    pub fn advisor_pick(&mut self, index: usize, pick: ModelPick) {
        let app = &mut self.app;
        app.settings
            .advisor
            .native_pick_model(index, pick, &app.models);
    }

    pub fn advisor_toggle(&mut self, index: usize) {
        self.app.settings.advisor.native_toggle_entry(index);
    }

    pub fn advisor_add(&mut self) {
        self.app.settings.advisor.native_add();
    }

    pub fn advisor_remove(&mut self, index: usize) {
        self.app.settings.advisor.native_remove(index);
    }

    pub fn advisor_save(&mut self) {
        let project = self.app.settings_project();
        let a = self.app.settings.advisor.native_save(project.as_deref());
        self.run_advisor(a);
    }

    pub fn advisor_revert(&mut self) {
        self.app.settings.advisor.native_revert();
    }

    /// Drops the unsaved draft of a file the active tab no longer shows.
    pub fn advisor_discard(&mut self) {
        self.app.settings.advisor.native_discard();
    }

    pub fn advisor_confirm_delete(&mut self) {
        let project = self.app.settings_project();
        let a = self
            .app
            .settings
            .advisor
            .native_confirm_delete(project.as_deref());
        self.run_advisor(a);
    }

    pub fn advisor_cancel_delete(&mut self) {
        self.app.settings.advisor.native_cancel_delete();
    }

    pub fn advisor_copy_path(&mut self) {
        let a = self.app.settings.advisor.native_copy_path();
        self.run_advisor(a);
    }

    /// Shows omp's own `advisor.enabled` setting (leaves these pages for the settings catalog).
    pub fn advisor_open_setting(&mut self) {
        self.app.settings.show_omp_setting(ENABLE_KEY);
    }

    /// Unsaved advisor edits.
    pub fn advisor_unsaved(&self) -> bool {
        self.app.settings.advisor.unsaved()
    }
}
