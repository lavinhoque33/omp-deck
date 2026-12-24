//! Whether a quota lasts until its window resets, if the average use so far continues.
//!
//! omp reports how much of a window is spent and when it was read, never how fast. The only rate
//! that can be told from one reading is the average since the window began, so a forecast exists
//! only where that beginning is known: a window of a fixed length with a real reset. Rolling
//! limits (`tick`, `regen`) refill in steps and calendar months have only a nominal length, so
//! they get none.

use super::{LimitStatus, UsageLimit, effective_status, limit_fraction, window_length_ms};

/// Windows this long follow the calendar; omp gives them a nominal length.
const MONTH_MS: i64 = 28 * 24 * 3_600_000;
/// The share of a window that must have passed first: the first requests project wildly.
const SETTLED: f64 = 0.05;
/// How far from an even spread still counts as on pace.
const TOLERANCE: f64 = 0.05;
/// A reading older than this is no basis for "at the current pace" …
const FRESH_MS: i64 = 3_600_000;
/// … nor is one older than this part of its own window.
const FRESH_PART: i64 = 5;

/// How spending compares with an even spread over the window, when it was read.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Pace {
    /// Too little of the window had passed to tell.
    Early,
    Under,
    On,
    Ahead,
}

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Forecast {
    pub pace: Pace,
    /// When the limit runs out at this pace. Only [`Pace::Ahead`] has one, always before the reset.
    pub runs_out_at_ms: Option<i64>,
    /// The share this pace leaves at the reset; `None` for [`Pace::Early`].
    pub left_at_reset: Option<f64>,
    pub resets_at_ms: i64,
    pub measured_at_ms: i64,
    /// From here on the reading is too old to project from.
    pub current_until_ms: i64,
}

/// A [`Forecast`] as it reads at one moment.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Outlook {
    /// How long ago the quota was read.
    pub read_ago_ms: i64,
    pub tells: Tells,
}

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Tells {
    /// The reading is too old to project from.
    TooOld,
    /// Too little of the window had passed.
    TooEarly,
    /// The share this pace leaves at the reset.
    Under {
        left: f64,
    },
    On,
    /// `runs_out_in_ms` is zero or less once the projected moment has passed.
    Ahead {
        runs_out_in_ms: i64,
        before_reset_ms: i64,
    },
}

impl Forecast {
    /// The forecast of `limit` as read at `measured_at_ms`; `None` when nothing can be told.
    pub fn of(limit: &UsageLimit, measured_at_ms: i64) -> Option<Forecast> {
        let window = limit.window.as_ref()?;
        let resets_at_ms = window.resets_at_ms?;
        let refills = window
            .reset_label
            .as_deref()
            .is_some_and(|l| !l.is_empty() && l != "resets");
        let length = window_length_ms(window).filter(|ms| *ms < MONTH_MS)?;
        let used = limit_fraction(limit).filter(|f| *f > 0.0 && *f < 1.0)?;
        if refills || measured_at_ms <= 0 || effective_status(limit) == LimitStatus::Exhausted {
            return None;
        }
        let elapsed = length - (resets_at_ms - measured_at_ms);
        // A reset already behind the reading, or a window that had not begun, is no fixed window.
        if elapsed < 0 || elapsed >= length {
            return None;
        }
        let spread = elapsed as f64 / length as f64;
        let (pace, runs_out_at_ms, left_at_reset) = if spread < SETTLED {
            (Pace::Early, None, None)
        } else {
            let lead = used - spread;
            let pace = if lead.abs() <= TOLERANCE + 1e-9 {
                Pace::On
            } else if lead > 0.0 {
                Pace::Ahead
            } else {
                Pace::Under
            };
            let runs_out = (pace == Pace::Ahead)
                .then(|| measured_at_ms + (elapsed as f64 * (1.0 - used) / used).round() as i64);
            (pace, runs_out, Some((1.0 - used / spread).max(0.0)))
        };
        Some(Forecast {
            pace,
            runs_out_at_ms,
            left_at_reset,
            resets_at_ms,
            measured_at_ms,
            current_until_ms: (measured_at_ms + FRESH_MS.min(length / FRESH_PART))
                .min(resets_at_ms),
        })
    }

    pub fn outlook(&self, now_ms: i64) -> Outlook {
        let tells = if now_ms >= self.current_until_ms {
            Tells::TooOld
        } else {
            match (self.pace, self.runs_out_at_ms) {
                (Pace::Early, _) => Tells::TooEarly,
                (Pace::Under, _) => Tells::Under {
                    left: self.left_at_reset.unwrap_or_default(),
                },
                (Pace::Ahead, Some(at)) => Tells::Ahead {
                    runs_out_in_ms: at - now_ms,
                    before_reset_ms: self.resets_at_ms - at,
                },
                (Pace::On | Pace::Ahead, _) => Tells::On,
            }
        };
        Outlook {
            read_ago_ms: (now_ms - self.measured_at_ms).max(0),
            tells,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{UsageAmount, UsageWindow};
    use super::*;

    const HOUR: i64 = 3_600_000;
    const NOW: i64 = 1_792_647_505_316;

    /// A 10-hour limit, `used` spent, read four hours in.
    fn limit(used: f64) -> UsageLimit {
        UsageLimit {
            window: Some(UsageWindow {
                id: "10h".into(),
                duration_ms: Some(10 * HOUR),
                resets_at_ms: Some(NOW + 6 * HOUR),
                ..UsageWindow::default()
            }),
            amount: UsageAmount {
                used_fraction: Some(used),
                ..UsageAmount::default()
            },
            status: LimitStatus::Ok,
            ..UsageLimit::default()
        }
    }

    fn with(used: f64, change: impl FnOnce(&mut UsageWindow)) -> Option<Forecast> {
        let mut l = limit(used);
        change(l.window.as_mut().expect("a window"));
        Forecast::of(&l, NOW)
    }

    #[test]
    fn spending_is_compared_with_an_even_spread_when_it_was_read() {
        let pace = |used| Forecast::of(&limit(used), NOW).expect("a forecast").pace;
        assert_eq!(pace(0.34), Pace::Under);
        assert_eq!(pace(0.35), Pace::On);
        assert_eq!(pace(0.45), Pace::On);
        assert_eq!(pace(0.46), Pace::Ahead);
        // 80 % in four hours: the last fifth lasts one more, five hours before the reset.
        let f = Forecast::of(&limit(0.8), NOW).expect("a forecast");
        assert_eq!(f.runs_out_at_ms, Some(NOW + HOUR));
        assert_eq!(f.left_at_reset, Some(0.0));
        // 20 % in four hours leaves half at the reset, and tells no time it runs out.
        let f = Forecast::of(&limit(0.2), NOW).expect("a forecast");
        assert_eq!(f.runs_out_at_ms, None);
        assert!((f.left_at_reset.expect("a share") - 0.5).abs() < 1e-9);
    }

    #[test]
    fn a_window_that_just_began_is_too_early() {
        let after = |minutes: i64| {
            with(0.2, |w| {
                w.resets_at_ms = Some(NOW + 10 * HOUR - minutes * 60_000)
            })
            .expect("a forecast")
            .pace
        };
        assert_eq!(after(0), Pace::Early);
        assert_eq!(after(29), Pace::Early);
        assert_eq!(after(30), Pace::Ahead);
    }

    #[test]
    fn limits_without_a_known_beginning_or_anything_left_to_tell_have_none() {
        assert!(Forecast::of(&limit(0.0), NOW).is_none(), "untouched");
        assert!(Forecast::of(&limit(1.0), NOW).is_none(), "spent");
        let mut spent = limit(0.8);
        spent.status = LimitStatus::Exhausted;
        assert!(Forecast::of(&spent, NOW).is_none(), "spent, says omp");
        assert!(with(0.8, |w| w.resets_at_ms = None).is_none(), "no reset");
        assert!(
            with(0.8, |w| w.resets_at_ms = Some(NOW - HOUR)).is_none(),
            "already reset"
        );
        assert!(
            with(0.8, |w| w.resets_at_ms = Some(NOW + 11 * HOUR)).is_none(),
            "not begun"
        );
        assert!(
            with(0.8, |w| w.reset_label = Some("tick".into())).is_none(),
            "refills in steps"
        );
        let month = with(0.8, |w| {
            w.duration_ms = Some(30 * 24 * HOUR);
            w.resets_at_ms = Some(NOW + 10 * 24 * HOUR);
        });
        assert!(month.is_none(), "a nominal month");
        assert!(
            Forecast::of(&limit(0.8), 0).is_none(),
            "read at an unknown time"
        );
        // Without a length, an id that names one is enough; any other window tells nothing.
        assert!(with(0.8, |w| w.duration_ms = None).is_some());
        assert!(
            with(0.8, |w| {
                w.duration_ms = None;
                w.id = "default".into();
            })
            .is_none()
        );
    }

    #[test]
    fn an_old_reading_is_no_basis_for_an_estimate() {
        let old = |f: Forecast, now| f.outlook(now).tells == Tells::TooOld;
        let f = Forecast::of(&limit(0.8), NOW).expect("a forecast");
        // The projected moment comes closer as the reading ages.
        assert_eq!(
            f.outlook(NOW + HOUR / 2),
            Outlook {
                read_ago_ms: HOUR / 2,
                tells: Tells::Ahead {
                    runs_out_in_ms: HOUR / 2,
                    before_reset_ms: 5 * HOUR,
                },
            }
        );
        assert!(!old(f, NOW + HOUR - 1));
        assert!(old(f, NOW + HOUR));
        // Short windows move faster than an hour …
        let short = with(0.8, |w| {
            w.duration_ms = Some(HOUR);
            w.resets_at_ms = Some(NOW + HOUR / 2);
        })
        .expect("a forecast");
        assert!(old(short, NOW + HOUR / 5));
        // … and no reading outlives its window.
        let ending = with(0.8, |w| w.resets_at_ms = Some(NOW + HOUR / 4)).expect("a forecast");
        assert!(old(ending, NOW + HOUR / 4));
    }
}
