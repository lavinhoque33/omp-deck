use super::{
    Env,
    catalog::{Id, TOOLS},
};
use deck_core::{config::AppConfig, theme::NativeTheme};
use desktop::{NotifyToggle, PreferenceChange as Change};
use std::sync::LazyLock;

static DEFAULTS: LazyLock<AppConfig> = LazyLock::new(AppConfig::default);

/// Each reset uses the same guarded action as editing the row, and changes only that row.
pub(super) fn change(id: Id, env: &Env<'_>) -> Option<Change> {
    let c = env.cfg;
    let d = &*DEFAULTS;
    let memory = c.memory;
    let mut custom = memory.custom;
    let dm = d.memory.custom;
    let terminal = env.status.terminal_font.2;
    macro_rules! changed {
        ($current:expr, $default:expr, $make:expr) => {
            ($current != $default).then(|| ($make)($default))
        };
    }
    macro_rules! notify {
        ($variant:ident, $field:ident) => {
            changed!(c.notify.$field, d.notify.$field, |v| Change::Notify(
                NotifyToggle::$variant,
                v
            ))
        };
    }
    macro_rules! memory {
        ($field:ident) => {
            (custom.$field != dm.$field).then(|| {
                custom.$field = dm.$field;
                Change::Memory(deck_core::config::MemoryConfig { custom, ..memory })
            })
        };
    }
    match id {
        Id::SessionView => changed!(c.session_view, d.session_view, Change::SessionView),
        Id::SessionBackend if !cfg!(windows) => {
            changed!(c.session_backend, d.session_backend, Change::SessionBackend)
        }
        Id::NativeDecorations => changed!(
            c.native_decorations,
            d.native_decorations,
            Change::NativeDecorations
        ),
        Id::Theme => changed!(
            NativeTheme::resolve(c.style, c.theme),
            NativeTheme::resolve(d.style, d.theme),
            Change::Theme
        ),
        Id::AppScale => {
            ((env.scale - d.ui_scale).abs() > 0.001).then_some(Change::AppScale(d.ui_scale))
        }
        Id::TerminalFont => {
            ((c.font_size - terminal).abs() > 0.001).then_some(Change::TerminalFont(terminal))
        }
        Id::UiFont => changed!(c.ui_font, d.ui_font, Change::UiFont),
        Id::ChatOutputFont => changed!(
            c.chat_output_font,
            d.chat_output_font,
            Change::ChatOutputFont
        ),
        Id::FoldWork => changed!(c.fold_work, d.fold_work, Change::FoldWork),
        Id::Density => changed!(c.density, d.density, Change::Density),
        Id::SeparatedPanels => changed!(
            c.separated_panels,
            d.separated_panels,
            Change::SeparatedPanels
        ),
        Id::NotifyTurnFinished => notify!(TurnFinished, turn_finished),
        Id::NotifyAttention => notify!(Attention, attention),
        Id::NotifyExited => notify!(Exited, exited),
        Id::NotifyAgentMessages => notify!(AgentMessages, agent_messages),
        Id::NotifyGithubRuns => notify!(GithubRuns, github_runs),
        Id::NotifyWhileViewing => notify!(WhileViewing, while_viewing),
        Id::NotifyDesktop => notify!(Desktop, desktop),
        Id::NotifyOnlyUnfocused => notify!(OnlyWhenUnfocused, only_when_unfocused),
        Id::NotifySound => notify!(Sound, sound),
        Id::Tool(i) => {
            let tool = &TOOLS[i];
            let default = (tool.get)(&d.agent_tools);
            ((tool.get)(&c.agent_tools) != default).then(|| {
                let mut tools = c.agent_tools.clone();
                (tool.set)(&mut tools, default);
                Change::AgentTools(tools)
            })
        }
        Id::GuessWorktree => changed!(
            c.follow_agent_worktree,
            d.follow_agent_worktree,
            Change::FollowAgentWorktree
        ),
        Id::AnthropicRenewal => {
            matches!(env.renewal, Some(Ok(true))).then_some(Change::AnthropicRenewal(false))
        }
        Id::HandoffEnabled => c.handoff.enabled.then_some(Change::HandoffEnabled(false)),
        Id::HandoffFullContext => changed!(
            c.handoff.full_context,
            d.handoff.full_context,
            Change::HandoffFullContext
        ),
        Id::HandoffRules => (!c.handoff.rules.is_empty()).then(|| {
            Change::Handoff(deck_core::config::HandoffConfig {
                enabled: c.handoff.enabled,
                ..Default::default()
            })
        }),
        Id::HonorSubagentEffort => changed!(
            c.honor_subagent_effort,
            d.honor_subagent_effort,
            Change::HonorSubagentEffort
        ),
        Id::Checkpoints => changed!(c.checkpoints, d.checkpoints, Change::Checkpoints),
        Id::BrowserView => changed!(c.browser_view, d.browser_view, Change::BrowserView),
        Id::MemoryProfile => changed!(memory.profile, d.memory.profile, |profile| {
            Change::Memory(deck_core::config::MemoryConfig { profile, ..memory })
        }),
        Id::MemoryInheritParking => changed!(
            memory.inherit_parking,
            d.memory.inherit_parking,
            |inherit_parking| {
                Change::Memory(deck_core::config::MemoryConfig {
                    inherit_parking,
                    ..memory
                })
            }
        ),
        Id::MemoryAgentIdle => memory!(agent_idle_secs),
        Id::MemoryAgentCap => memory!(max_idle_agents),
        Id::MemoryDetached => memory!(detached_secs),
        Id::MemoryCache => memory!(cache_secs),
        Id::MemoryTrim => memory!(trim_secs),
        Id::MemoryPressure => memory!(pressure),
        Id::GatewayAllow if env.status.link_up => changed!(
            env.status.gateway_mode.enabled(),
            d.gateway_mode.enabled(),
            |_| Change::GatewayMode(d.gateway_mode)
        ),
        Id::GatewayLifetime if env.status.gateway_mode.enabled() => changed!(
            env.status.gateway_mode,
            deck_core::config::GatewayMode::ENABLED_DEFAULT,
            Change::GatewayMode
        ),
        Id::AttachmentQuota => changed!(
            c.attachment_quota_gib,
            d.attachment_quota_gib,
            Change::AttachmentQuota
        ),
        Id::CheckApp => changed!(
            c.check_app_updates,
            d.check_app_updates,
            Change::CheckAppUpdates
        ),
        Id::CheckOmp => changed!(c.check_updates, d.check_updates, Change::CheckOmpUpdates),
        _ => None,
    }
}

pub(super) fn enabled(id: Id, env: &Env<'_>) -> bool {
    match id {
        Id::NotifyOnlyUnfocused | Id::NotifySound => env.cfg.notify.desktop,
        Id::GatewayAllow | Id::GatewayLifetime => env.status.gateway_editable,
        _ => true,
    }
}
