//! OmpDeck-only resource policy. Keep the user's custom values when switching presets;
//! neither a preset nor transient pressure ever edits omp's own configuration.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MemoryConfig {
    pub profile: MemoryProfile,
    /// The pre-profile detached parking switch, independent of omp's subagent settings.
    pub inherit_parking: bool,
    pub custom: MemoryPolicy,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum MemoryProfile {
    #[default]
    Inherit,
    Performance,
    Balanced,
    Saver,
    Custom,
}

impl MemoryProfile {
    pub const ALL: [Self; 5] = [
        Self::Inherit,
        Self::Performance,
        Self::Balanced,
        Self::Saver,
        Self::Custom,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Inherit => "Use omp settings",
            Self::Performance => "Performance",
            Self::Balanced => "Balanced",
            Self::Saver => "Memory saver",
            Self::Custom => "Custom",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MemoryPolicy {
    /// Zero disables the timer, not the count limit.
    pub agent_idle_secs: u32,
    /// Zero removes the count limit, not the timer.
    pub max_idle_agents: u16,
    /// Zero disables parking whole detached sessions.
    pub detached_secs: u32,
    pub cache_secs: u32,
    /// Quiet time after which an idle session's omp runtime is trimmed; zero never trims.
    pub trim_secs: u32,
    pub pressure: bool,
}

impl Default for MemoryPolicy {
    fn default() -> Self {
        Self::BALANCED
    }
}

impl MemoryPolicy {
    const PERFORMANCE: Self = Self {
        agent_idle_secs: 420,
        max_idle_agents: 16,
        detached_secs: 0,
        cache_secs: 900,
        trim_secs: 0,
        pressure: false,
    };
    // A trim follows the idle subagent timer, so one pass also frees what parking released.
    const BALANCED: Self = Self {
        agent_idle_secs: 60,
        max_idle_agents: 3,
        detached_secs: 300,
        cache_secs: 300,
        trim_secs: 90,
        pressure: true,
    };
    const SAVER: Self = Self {
        agent_idle_secs: 15,
        max_idle_agents: 1,
        detached_secs: 120,
        cache_secs: 60,
        trim_secs: 30,
        pressure: true,
    };
}

impl MemoryConfig {
    pub fn normalized(mut self) -> Self {
        let m = &mut self.custom;
        m.agent_idle_secs = m.agent_idle_secs.min(86400);
        m.max_idle_agents = m.max_idle_agents.min(128);
        if m.detached_secs != 0 {
            m.detached_secs = m.detached_secs.clamp(30, 86400);
        }
        m.cache_secs = m.cache_secs.clamp(15, 3600);
        if m.trim_secs != 0 {
            m.trim_secs = m.trim_secs.clamp(15, 3600);
        }
        self
    }

    /// Inherit does not emit either subagent key and never trims omp's runtime. Pressure may
    /// shorten a positive limit, never enable a disabled limit or lengthen an already shorter time.
    pub fn policy(self, under_pressure: bool) -> MemoryPolicy {
        let mut policy = match self.profile {
            MemoryProfile::Inherit => MemoryPolicy {
                detached_secs: if self.inherit_parking { 300 } else { 0 },
                ..MemoryPolicy::PERFORMANCE
            },
            MemoryProfile::Performance => MemoryPolicy::PERFORMANCE,
            MemoryProfile::Balanced => MemoryPolicy::BALANCED,
            MemoryProfile::Saver => MemoryPolicy::SAVER,
            MemoryProfile::Custom => self.normalized().custom,
        };
        if under_pressure && policy.pressure {
            policy.agent_idle_secs = policy.agent_idle_secs.min(15);
            policy.max_idle_agents = policy.max_idle_agents.min(1);
            policy.detached_secs = policy.detached_secs.min(60);
            policy.cache_secs = 15;
            policy.trim_secs = policy.trim_secs.min(20);
        }
        policy
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::parse_config;

    #[test]
    fn legacy_parking_is_preserved_without_overriding_omp() {
        let cfg = parse_config(br#"{"park_idle_sessions":true}"#).unwrap();
        assert_eq!(cfg.memory.profile, MemoryProfile::Inherit);
        assert_eq!(cfg.memory.policy(true).detached_secs, 300);
        assert_eq!(
            parse_config(b"{}")
                .unwrap()
                .memory
                .policy(true)
                .detached_secs,
            0
        );
        assert!(parse_config(br#"{"park_idle_sessions":"yes"}"#).is_err());
        let saved = serde_json::to_vec(&cfg).unwrap();
        assert_eq!(parse_config(&saved).unwrap().memory, cfg.memory);
    }

    #[test]
    fn pressure_is_temporary_and_never_enables_disabled_limits() {
        let mut memory = MemoryConfig {
            profile: MemoryProfile::Custom,
            ..Default::default()
        };
        let normal = memory.policy(false);
        let low = memory.policy(true);
        assert!(low.detached_secs < normal.detached_secs && low.cache_secs < normal.cache_secs);
        assert!(low.trim_secs > low.agent_idle_secs && low.trim_secs < normal.trim_secs);
        for profile in [MemoryProfile::Inherit, MemoryProfile::Performance] {
            let untouched = MemoryConfig { profile, ..memory };
            assert_eq!(untouched.policy(true).trim_secs, 0, "{profile:?}");
        }
        assert!(
            low.agent_idle_secs < normal.agent_idle_secs
                && low.max_idle_agents < normal.max_idle_agents
        );
        assert_eq!(memory.policy(false), normal);
        memory.custom = MemoryPolicy {
            agent_idle_secs: 0,
            max_idle_agents: 0,
            detached_secs: 0,
            cache_secs: 15,
            trim_secs: 0,
            pressure: true,
        };
        assert_eq!(memory.policy(true), memory.custom);
        memory.custom = MemoryPolicy {
            agent_idle_secs: 5,
            detached_secs: 30,
            pressure: false,
            ..normal
        };
        assert_eq!(memory.policy(true), memory.custom);
        memory.profile = MemoryProfile::Saver;
        let mut loaded =
            parse_config(&serde_json::to_vec(&serde_json::json!({"memory":memory})).unwrap())
                .unwrap()
                .memory;
        loaded.profile = MemoryProfile::Custom;
        assert_eq!(loaded.policy(false), memory.custom);
    }
}
