//! The top bars. With client-side decorations: a title row (icon + name, active title, window
//! buttons) above the tab row; with native frames only the tab row (logo, tabs, settings, menu).
//! Also the edge/corner resize zones and outline for the undecorated window.

/// omp's terminal title is `π <glyph> <label>` (glyph = state marker or spinner frame); returns
/// the label, or the input unchanged when it does not carry that prefix.
pub fn strip_omp_prefix(title: &str) -> &str {
    let t = title.trim();
    let Some(rest) = t.strip_prefix('π') else {
        return t;
    };
    // `π` must be followed by whitespace, else it is part of the label.
    if !rest.starts_with(char::is_whitespace) {
        return t;
    }
    match rest.trim_start().split_once(char::is_whitespace) {
        Some((_glyph, label)) => label.trim(),
        None => "",
    }
}

/// Native window title: `<tab> — OmpDeck`, plus ` — <folder>` in folder mode.
pub fn window_title(tab: Option<&str>, folder: Option<&str>) -> String {
    let mut s = match tab.filter(|t| !t.is_empty()) {
        Some(t) => format!("{t} — OmpDeck"),
        None => "OmpDeck".to_owned(),
    };
    if let Some(f) = folder {
        s.push_str(" — ");
        s.push_str(f);
    }
    s
}

/// A pairing the user put away (Esc / click outside the dialog) while it stays open in the
/// gateway: the dialog comes back when the pill is clicked.
pub struct PairingPill {
    /// `Pairing · 1:42`, or `Approve device` once the phone asked to pair.
    pub label: String,
    /// `(name, platform)` of the device asking to pair.
    pub device: Option<(String, String)>,
    /// Time left, `m:ss`.
    pub expires: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn omp_prefix_is_stripped_from_titles() {
        assert_eq!(strip_omp_prefix("π > my project"), "my project");
        assert_eq!(strip_omp_prefix("π ⠦ fix the bug"), "fix the bug");
        assert_eq!(strip_omp_prefix("π ! "), "");
        assert_eq!(strip_omp_prefix("π"), "π");
        assert_eq!(strip_omp_prefix("Settings"), "Settings");
        assert_eq!(strip_omp_prefix("πrate ship"), "πrate ship");
    }

    #[test]
    fn window_title_names_tab_app_and_folder() {
        assert_eq!(window_title(Some("proj"), None), "proj — OmpDeck");
        assert_eq!(
            window_title(Some("proj"), Some("work")),
            "proj — OmpDeck — work"
        );
        assert_eq!(window_title(None, None), "OmpDeck");
        assert_eq!(window_title(Some(""), Some("work")), "OmpDeck — work");
    }
}
