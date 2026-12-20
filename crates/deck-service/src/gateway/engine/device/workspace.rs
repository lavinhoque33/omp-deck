//! The phone sees only the fields below, never the desktop config or its filesystem paths.
use deck_core::config::{AppConfig, MemoryPolicy, MemoryProfile, SyncInterval};
use deck_remote::api::{self, ApiError, FeedValue, MemoryLimit, WorkspaceChange, WorkspaceSwitch};

use super::bad;

// Reads and writes must agree even for similarly named options (e.g. follow vs guess).
macro_rules! switches {
    ($($key:ident => $($field:ident).+),+ $(,)?) => {
        fn enabled(config: &AppConfig) -> Vec<WorkspaceSwitch> {
            let mut keys = Vec::new();
            $(if config.$($field).+ { keys.push(WorkspaceSwitch::$key); })+
            keys
        }
        fn set(config: &mut AppConfig, key: WorkspaceSwitch, on: bool) {
            match key {
                $(WorkspaceSwitch::$key => config.$($field).+ = on,)+
            }
        }
    };
}

switches! {
    OpenSession => agent_tools.open_session,
    Notify => agent_tools.notify,
    ShowChanges => agent_tools.show_changes,
    RequestReview => agent_tools.request_review,
    Sessions => agent_tools.sessions,
    SendPrompt => agent_tools.send_prompt,
    WaitSession => agent_tools.wait_session,
    AnswerQuestion => agent_tools.answer_question,
    FinishWorktree => agent_tools.finish_worktree,
    Report => agent_tools.report,
    FanOut => agent_tools.fan_out,
    WatchSession => agent_tools.watch_session,
    MessageSession => agent_tools.message_session,
    FollowWorktree => agent_tools.follow_worktree,
    ChildChanges => agent_tools.child_changes,
    GuessWorktree => follow_agent_worktree,
    Checkpoints => checkpoints,
    CheckApp => check_app_updates,
    CheckOmp => check_updates,
    InheritParking => memory.inherit_parking,
    Pressure => memory.custom.pressure,
}

fn limits(policy: MemoryPolicy) -> api::MemoryLimits {
    api::MemoryLimits {
        agent_idle_secs: policy.agent_idle_secs,
        max_idle_agents: policy.max_idle_agents,
        detached_secs: policy.detached_secs,
        cache_secs: policy.cache_secs,
        trim_secs: policy.trim_secs,
    }
}

pub(super) fn view(config: &AppConfig, low: bool) -> FeedValue {
    let effective = config.memory.policy(low);
    FeedValue::Workspace {
        enabled: enabled(config),
        profile: match config.memory.profile {
            MemoryProfile::Inherit => api::MemoryProfile::Inherit,
            MemoryProfile::Balanced => api::MemoryProfile::Balanced,
            MemoryProfile::Performance => api::MemoryProfile::Performance,
            MemoryProfile::Saver => api::MemoryProfile::Saver,
            MemoryProfile::Custom => api::MemoryProfile::Custom,
        },
        custom: limits(config.memory.custom),
        effective: limits(effective),
        under_pressure: low && effective.pressure,
    }
}

fn interval(value: api::SyncInterval) -> SyncInterval {
    match value {
        api::SyncInterval::Off => SyncInterval::Off,
        api::SyncInterval::TenMinutes => SyncInterval::Every10Minutes,
        api::SyncInterval::ThirtyMinutes => SyncInterval::Every30Minutes,
        api::SyncInterval::Hourly => SyncInterval::Hourly,
        api::SyncInterval::SixHours => SyncInterval::Every6Hours,
        api::SyncInterval::Daily => SyncInterval::Daily,
    }
}

pub(super) fn apply(config: &mut AppConfig, change: WorkspaceChange) -> Result<(), ApiError> {
    match change {
        WorkspaceChange::Switch { key, on } => set(config, key, on),
        WorkspaceChange::Backup { interval: v } => config.drive_backup_interval = interval(v),
        WorkspaceChange::Sync { interval: v } => config.project_sync_interval = interval(v),
        WorkspaceChange::Profile { profile } => {
            config.memory.profile = match profile {
                api::MemoryProfile::Inherit => MemoryProfile::Inherit,
                api::MemoryProfile::Balanced => MemoryProfile::Balanced,
                api::MemoryProfile::Performance => MemoryProfile::Performance,
                api::MemoryProfile::Saver => MemoryProfile::Saver,
                api::MemoryProfile::Custom => MemoryProfile::Custom,
            };
        }
        WorkspaceChange::Limit { key, value } => {
            let mut memory = config.memory;
            match key {
                MemoryLimit::AgentIdleSecs => memory.custom.agent_idle_secs = value,
                MemoryLimit::MaxIdleAgents => {
                    memory.custom.max_idle_agents =
                        u16::try_from(value).map_err(|_| bad("Idle agent target exceeds 128"))?;
                }
                MemoryLimit::DetachedSecs => memory.custom.detached_secs = value,
                MemoryLimit::CacheSecs => memory.custom.cache_secs = value,
                MemoryLimit::TrimSecs => memory.custom.trim_secs = value,
            }
            if memory != memory.normalized() {
                return Err(bad("Memory limit outside the desktop's allowed range"));
            }
            config.memory = memory;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_limits_reject_bad_values_and_keep_pressure_temporary() {
        let mut config = AppConfig::default();
        config.memory.profile = MemoryProfile::Custom;
        config.memory.custom.pressure = true;
        for (key, value) in [
            (MemoryLimit::MaxIdleAgents, 129),
            (MemoryLimit::MaxIdleAgents, 65536),
            (MemoryLimit::AgentIdleSecs, 86401),
            (MemoryLimit::DetachedSecs, 29),
            (MemoryLimit::CacheSecs, 0),
            (MemoryLimit::TrimSecs, 14),
        ] {
            let before = config.memory;
            assert!(apply(&mut config, WorkspaceChange::Limit { key, value }).is_err());
            assert_eq!(config.memory, before);
        }
        apply(
            &mut config,
            WorkspaceChange::Limit {
                key: MemoryLimit::DetachedSecs,
                value: 720,
            },
        )
        .unwrap();
        let FeedValue::Workspace {
            effective,
            custom,
            under_pressure,
            ..
        } = view(&config, true)
        else {
            unreachable!()
        };
        assert!(under_pressure);
        assert_eq!(effective.detached_secs, 60);
        assert_eq!(custom.detached_secs, 720);
        assert_eq!(config.memory.policy(false).detached_secs, 720);
    }
}
