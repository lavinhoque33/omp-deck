//! Wording of the device-memory section: durations, what a profile does, and what applies now.

use deck_core::config::{MemoryConfig, MemoryPolicy, MemoryProfile};

/// A duration in seconds as people read it: `45 s`, `5 min`, `2 min 30 s`, `1 h`.
pub(super) fn secs(secs: u32) -> String {
    match secs {
        s if s >= 3600 && s % 3600 == 0 => format!("{} h", s / 3600),
        s if s >= 60 && s % 60 == 0 => format!("{} min", s / 60),
        s if s >= 60 => format!("{} min {} s", s / 60, s % 60),
        s => format!("{s} s"),
    }
}

/// One line on what a profile does, from its own limits.
pub(super) fn blurb(profile: MemoryProfile, memory: MemoryConfig) -> String {
    if profile == MemoryProfile::Inherit {
        return "Use omp's own idle timer and agent target.".to_owned();
    }
    let p = MemoryConfig { profile, ..memory }.policy(false);
    let parking = if p.detached_secs == 0 {
        "never parks detached sessions".to_owned()
    } else {
        format!(
            "parks idle detached sessions after {}",
            secs(p.detached_secs)
        )
    };
    if profile == MemoryProfile::Custom {
        return format!("Your own limits; {parking}.");
    }
    format!(
        "Park after {} idle, target {} idle agents; {parking}.",
        secs(p.agent_idle_secs),
        p.max_idle_agents
    )
}

/// The key/value lines of what applies now. Values tightened by low memory show both
/// (`5 min → 15 s`).
pub(super) fn facts(
    memory: MemoryConfig,
    configured: MemoryPolicy,
    effective: MemoryPolicy,
) -> Vec<(&'static str, String)> {
    let both = |f: fn(MemoryPolicy) -> String| {
        let (a, b) = (f(configured), f(effective));
        if a == b { a } else { format!("{a} → {b}") }
    };
    let mut facts = Vec::with_capacity(6);
    if memory.profile == MemoryProfile::Inherit {
        facts.push(("Idle subagents", "omp's own settings".to_owned()));
    } else {
        facts.push((
            "Idle subagent timer",
            both(|p| match p.agent_idle_secs {
                0 => "Off".to_owned(),
                s => secs(s),
            }),
        ));
        facts.push((
            "Idle agent target",
            both(|p| match p.max_idle_agents {
                0 => "Unlimited".to_owned(),
                n => format!("{n} idle"),
            }),
        ));
    }
    facts.push((
        "Detached sessions",
        both(|p| match p.detached_secs {
            0 => "Never parked".to_owned(),
            s => format!("Parked after {} idle", secs(s)),
        }),
    ));
    facts.push((
        "Hidden chat caches",
        both(|p| format!("Released after {}", secs(p.cache_secs))),
    ));
    facts.push((
        "Idle omp runtime",
        both(|p| match p.trim_secs {
            0 => "Not trimmed".to_owned(),
            s => format!("Trimmed after {} quiet", secs(s)),
        }),
    ));
    facts.push((
        "Low memory",
        if configured.pressure {
            "Tighten at 10% available RAM; restore at 15%".to_owned()
        } else {
            "No change".to_owned()
        },
    ));
    facts
}
