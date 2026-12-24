use super::Desktop;
pub use crate::login_view::LoginUi;
pub use crate::{
    login_view::{LoginAction, Step, browser_url, device_code, origin_badge, step},
    usage_fmt::{ForecastLine, ForecastTone},
    usage_resets::{empty_message, rows},
    usage_state::{
        AccountGroup, AccountRow, CredentialIssue, DraftRow, KeyGroup, Load, QuotaPill, Summary,
        Usage, account_policies, merged_draft,
    },
    usage_view::stored::{StoreGroup, store_groups},
    usage_view::{Page, UsageAction, ViewState},
};
use deck_service::gateway::protocol::OmpAccountsView;
use std::{sync::Arc, time::Instant};

impl Desktop {
    pub fn usage_open(&self) -> bool {
        self.app.usage_open
    }
    pub fn login_open(&self) -> bool {
        self.app.accounts.wizard.is_some()
    }
    pub fn login_provider(&self) -> Option<&str> {
        self.app.accounts.wizard.as_ref()?.last_provider()
    }
    pub fn login_back(&mut self) {
        if let Some(w) = &mut self.app.accounts.wizard {
            w.back();
        }
    }
    pub fn usage_project(&self) -> Option<&std::path::Path> {
        self.app
            .tabs
            .get(self.app.active)
            .filter(|t| t.role == super::TabRole::Session)
            .map(|t| t.cwd.as_path())
    }
    pub fn usage_discard(&mut self, provider: &str) {
        self.app.usage_ui.drafts.remove(provider);
    }
    pub fn usage(&self) -> &Usage {
        &self.app.usage
    }
    pub fn usage_ui(&self) -> &ViewState {
        &self.app.usage_ui
    }
    pub fn account(&self) -> Option<deck_core::ctl::LiveAccount> {
        self.app.live_snapshot()?.account.clone()
    }
    pub fn account_view(&self) -> Option<Arc<OmpAccountsView>> {
        self.app.gw.accounts()
    }
    pub fn usage_action(&mut self, action: UsageAction) {
        self.app.apply_usage_action(action);
    }
    pub fn usage_page(&mut self, page: Page) {
        self.app.usage_ui.page = page;
        if page == Page::Resets && !self.app.usage_ui.resets.requested {
            self.usage_action(UsageAction::LoadResets);
        }
        self.app.drive_login();
    }
    pub fn usage_draft(&mut self, provider: String, rows: Vec<DraftRow>) {
        self.app.usage_ui.drafts.insert(provider, rows);
    }
    pub fn usage_reserve(&self) -> u32 {
        self.app.omp_usage_reserve.unwrap_or(10)
    }
    pub fn update_usage(&mut self) {
        let app = &mut self.app;
        if let Some((provider, stamp)) = &app.usage_ui.saved
            && app
                .usage
                .summary()
                .is_some_and(|s| Arc::as_ptr(s) as usize != *stamp)
        {
            app.usage_ui.drafts.remove(provider);
            app.usage_ui.saved = None;
        }
        if app.usage_ui.page == Page::Resets && !app.usage_ui.resets.requested {
            app.apply_usage_action(UsageAction::LoadResets);
        }
        if let Some(w) = &mut app.accounts.wizard {
            w.observe(app.gw.accounts().as_deref());
        }
    }
    pub fn login_step<'a>(&'a self, view: Option<&'a OmpAccountsView>) -> Option<Step<'a>> {
        Some(step(
            self.app.accounts.wizard.as_ref()?,
            view,
            Instant::now(),
        ))
    }
    pub fn login_error(&self) -> Option<&str> {
        self.app
            .accounts
            .wizard
            .as_ref()?
            .refused
            .as_ref()
            .map(|(_, why)| why.as_str())
    }
    pub fn login_action(&mut self, action: LoginAction) {
        self.app.apply_login_action(action);
    }
    pub fn close_usage(&mut self) {
        if self.app.accounts.wizard.is_some() {
            self.login_action(LoginAction::Close);
        } else {
            self.app.close_usage();
        }
    }
}
