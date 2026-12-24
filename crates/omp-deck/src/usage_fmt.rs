//! Pure text formatting for the usage chip, cards and tables.

use deck_core::usage::forecast::{Outlook, Tells};
use deck_core::usage::format_remaining;

/// What a quota row says about lasting until the reset.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForecastLine {
    pub text: String,
    /// What the estimate rests on, for the hover text.
    pub basis: String,
    pub tone: ForecastTone,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ForecastTone {
    /// No estimate.
    Quiet,
    /// It lasts.
    Fine,
    /// It runs out before the reset.
    Short,
}

pub fn forecast_line(o: &Outlook) -> ForecastLine {
    let read = format!("Read {} ago.", format_remaining(o.read_ago_ms));
    let (text, tone) = match o.tells {
        Tells::TooOld => (
            format!(
                "No estimate · last read {} ago",
                format_remaining(o.read_ago_ms)
            ),
            ForecastTone::Quiet,
        ),
        Tells::TooEarly => ("Too early to estimate".to_owned(), ForecastTone::Quiet),
        Tells::Under { left } => (
            format!(
                "Under pace · about {:.0}% left at the reset",
                left.clamp(0.0, 1.0) * 100.0
            ),
            ForecastTone::Fine,
        ),
        Tells::On => (
            "On pace · about enough until the reset".to_owned(),
            ForecastTone::Fine,
        ),
        Tells::Ahead {
            runs_out_in_ms,
            before_reset_ms,
        } => (
            if runs_out_in_ms > 0 {
                format!(
                    "Ahead of pace · runs out in about {}, {} before the reset",
                    format_remaining(runs_out_in_ms),
                    format_remaining(before_reset_ms)
                )
            } else {
                "Ahead of pace · may have run out by now".to_owned()
            },
            ForecastTone::Short,
        ),
    };
    let basis = match o.tells {
        Tells::TooOld => "Refresh to read the quota again.".to_owned(),
        Tells::TooEarly => {
            format!("Too little of this window had passed to tell a pace. {read}")
        }
        _ => format!(
            "Assumes the average use since this window began continues. An estimate, not omp's own figure. {read}"
        ),
    };
    ForecastLine { text, basis, tone }
}

/// Whole percent left of a window that is `used_fraction` used (omp: `max(0, round((1-f)·100))`).
pub fn left_pct(used_fraction: f64) -> u32 {
    let left = ((1.0 - used_fraction) * 100.0).round();
    if left.is_finite() && left > 0.0 {
        left.min(100.0) as u32
    } else {
        0
    }
}

/// `63% left`.
pub fn left_text(used_fraction: f64) -> String {
    format!("{}% left", left_pct(used_fraction))
}

/// `resets in 2h11m` (omp's own duration style).
pub fn resets_in_text(ms: i64) -> String {
    format!("resets in {}", deck_core::usage::format_remaining(ms))
}

/// `$1,234.50`, `$12.34`, `$0.12`, `$0`.
pub fn money(v: f64) -> String {
    if !v.is_finite() || v <= 0.0 {
        return "$0".to_owned();
    }
    if v >= 1000.0 {
        let whole = crate::statusbar::group_digits(v.trunc() as u64);
        let cents = ((v.fract() * 100.0).round() as u64).min(99);
        format!("${whole}.{cents:02}")
    } else {
        format!("${v:.2}")
    }
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// `1,234 requests`, `1 request`.
pub fn requests(n: u64) -> String {
    format!(
        "{} {}",
        crate::statusbar::group_digits(n),
        if n == 1 { "request" } else { "requests" }
    )
}

/// `1,234 req` — the compact form for tight spots (stat tiles).
pub fn requests_short(n: u64) -> String {
    format!("{} req", crate::statusbar::group_digits(n))
}

/// `Mar 14, 2026`.
pub fn short_date(d: deck_core::usage::Date) -> String {
    let month = MONTHS
        .get(d.month.saturating_sub(1) as usize)
        .copied()
        .unwrap_or("?");
    format!("{month} {}, {}", d.day, d.year)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn left_percent_rounds_and_clamps() {
        assert_eq!(left_pct(0.37), 63);
        assert_eq!(left_pct(0.815), 19);
        assert_eq!(left_pct(1.0), 0);
        assert_eq!(left_pct(1.4), 0);
        assert_eq!(left_pct(-0.2), 100);
        assert_eq!(left_pct(f64::NAN), 0);
        assert_eq!(left_text(0.9), "10% left");
    }

    #[test]
    fn reset_text_uses_omp_style() {
        assert_eq!(resets_in_text(8_039_515), "resets in 2h13m");
        assert_eq!(resets_in_text(30_000), "resets in <1m");
    }

    #[test]
    fn money_and_requests() {
        assert_eq!(money(0.0), "$0");
        assert_eq!(money(0.123), "$0.12");
        assert_eq!(money(12.346), "$12.35");
        assert_eq!(money(1234.5), "$1,234.50");
        assert_eq!(requests(1), "1 request");

        assert_eq!(requests(1200), "1,200 requests");
    }
}
