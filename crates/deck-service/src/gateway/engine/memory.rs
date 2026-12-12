//! Low-memory sampling for the memory profiles: when the profile enables pressure handling the
//! gateway thread asks the OS now and then (never per frame, never per step); the effective
//! policy (and omp's overlay) tightens while the machine is low and relaxes again on recovery.
//! The saved settings never change.

use std::time::{Duration, Instant};

use deck_core::config::MemoryConfig;

/// The soonest the OS is asked again.
pub(super) const SAMPLE_EVERY: Duration = Duration::from_secs(5);

/// How long a detached session may idle before it is parked under `memory` (`None`: never).
pub(super) fn detached_after(memory: MemoryConfig, low: bool) -> Option<Duration> {
    match memory.policy(low).detached_secs {
        0 => None,
        secs => Some(Duration::from_secs(secs.into())),
    }
}

#[derive(Default)]
pub(super) struct Pressure {
    low: bool,
    sampled: Option<Instant>,
}

impl Pressure {
    /// Available memory is low (always `false` while pressure handling is off).
    pub(super) fn low(&self) -> bool {
        self.low
    }

    /// Forgets the state (pressure handling turned off); `true` when it was low.
    pub(super) fn clear(&mut self) -> bool {
        self.sampled = None;
        std::mem::take(&mut self.low)
    }

    /// Samples through `sample` (given the previous verdict, for its hysteresis) when `enabled`
    /// and the last sample is [`SAMPLE_EVERY`] old; returns whether the verdict changed.
    pub(super) fn poll(
        &mut self,
        now: Instant,
        enabled: bool,
        sample: impl FnOnce(bool) -> bool,
    ) -> bool {
        if !enabled {
            return self.clear();
        }
        if self.next_due(now, true).is_some_and(|d| !d.is_zero()) {
            return false;
        }
        self.sampled = Some(now);
        let low = sample(self.low);
        std::mem::replace(&mut self.low, low) != low
    }

    /// How long until the next sample is due (`None`: nothing to sample).
    pub(super) fn next_due(&self, now: Instant, enabled: bool) -> Option<Duration> {
        enabled.then(|| {
            self.sampled.map_or(Duration::ZERO, |at| {
                (at + SAMPLE_EVERY).saturating_duration_since(now)
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_core::config::{MemoryPolicy, MemoryProfile};

    fn config(profile: MemoryProfile, detached_secs: u32, pressure: bool) -> MemoryConfig {
        MemoryConfig {
            profile,
            custom: MemoryPolicy {
                agent_idle_secs: 60,
                max_idle_agents: 3,
                detached_secs,
                cache_secs: 300,
                trim_secs: 90,
                pressure,
            },
            ..MemoryConfig::default()
        }
    }

    fn secs(n: u64) -> Option<Duration> {
        Some(Duration::from_secs(n))
    }

    #[test]
    fn the_effective_detached_limit_follows_the_profile_and_pressure() {
        let inherit = |parking| MemoryConfig {
            profile: MemoryProfile::Inherit,
            inherit_parking: parking,
            ..MemoryConfig::default()
        };
        assert_eq!(detached_after(inherit(false), false), None);
        assert_eq!(detached_after(inherit(true), false), secs(300));
        assert_eq!(
            detached_after(inherit(true), true),
            secs(300),
            "no pressure handling"
        );
        let performance = config(MemoryProfile::Performance, 0, false);
        assert_eq!(detached_after(performance, false), None);
        assert_eq!(detached_after(performance, true), None);
        let balanced = config(MemoryProfile::Balanced, 0, false);
        assert_eq!(detached_after(balanced, false), secs(300));
        assert_eq!(
            detached_after(balanced, true),
            secs(60),
            "tightened while low"
        );
        let saver = config(MemoryProfile::Saver, 0, false);
        assert_eq!(detached_after(saver, false), secs(120));
        assert_eq!(detached_after(saver, true), secs(60));
    }

    #[test]
    fn custom_limits_are_used_off_stays_off_and_pressure_is_opt_in() {
        let on = config(MemoryProfile::Custom, 600, true);
        assert_eq!(detached_after(on, false), secs(600));
        assert_eq!(detached_after(on, true), secs(60));
        let short = config(MemoryProfile::Custom, 30, true);
        assert_eq!(detached_after(short, true), secs(30), "never loosened");
        let off = config(MemoryProfile::Custom, 0, true);
        assert_eq!(detached_after(off, false), None);
        assert_eq!(
            detached_after(off, true),
            None,
            "pressure never enables a disabled limit"
        );
        let no_pressure = config(MemoryProfile::Custom, 600, false);
        assert_eq!(detached_after(no_pressure, true), secs(600));
    }

    #[test]
    fn samples_at_most_every_interval_and_only_when_enabled() {
        let t0 = Instant::now();
        let mut p = Pressure::default();
        let mut calls = 0;
        assert!(!p.poll(t0, false, |_| panic!("disabled never samples")));
        assert_eq!(p.next_due(t0, false), None);
        assert!(p.poll(t0, true, |was_low| {
            calls += 1;
            assert!(!was_low);
            true
        }));
        assert!(p.low());
        // Not due yet: no second sample, no change.
        assert!(!p.poll(t0 + Duration::from_secs(4), true, |_| panic!("too soon")));
        assert_eq!(
            p.next_due(t0 + Duration::from_secs(4), true),
            Some(Duration::from_secs(1))
        );
        // Due: the previous verdict is handed over, and recovery is a change.
        assert!(p.poll(t0 + SAMPLE_EVERY, true, |was_low| {
            calls += 1;
            assert!(was_low);
            false
        }));
        assert!(!p.low());
        // Same verdict again is not a change.
        assert!(!p.poll(t0 + SAMPLE_EVERY * 2, true, |_| false));
        assert_eq!(calls, 2);
    }

    #[test]
    fn turning_pressure_handling_off_ends_the_pressure_and_resamples_when_on_again() {
        let t0 = Instant::now();
        let mut p = Pressure::default();
        assert!(p.poll(t0, true, |_| true));
        assert!(
            p.poll(t0 + Duration::from_secs(1), false, |_| true),
            "recovery"
        );
        assert!(!p.low());
        // Re-enabled: sampled at once, not after the old interval.
        assert!(p.poll(t0 + Duration::from_secs(2), true, |_| true));
    }
}
