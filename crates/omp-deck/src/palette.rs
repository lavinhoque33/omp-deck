//! The command palette (Ctrl+Shift+K) and the quick switcher (Ctrl+Shift+E): one modal overlay with a
//! search box and ranked rows, plus the in-house fuzzy scorer behind it. The app builds the
//! [`Item`]s (see `app/palette.rs`) and runs the [`Target`] the user picks; nothing here knows
//! what a command does.

use std::path::PathBuf;

use crate::icons::Icon;

// ------------------------------------------------------------------ fuzzy scorer

const GAP_LEADING: i32 = -5;
const GAP_TRAILING: i32 = -5;
const GAP_INNER: i32 = -10;
const CONSECUTIVE: i32 = 1000;
const BONUS_SEGMENT: i32 = 900;
const BONUS_WORD: i32 = 800;
const BONUS_CAMEL: i32 = 700;
const BONUS_DOT: i32 = 600;
/// A matched character typed in the haystack's own case.
const BONUS_CASE: i32 = 10;
/// The whole text equals the query (ignoring case and spaces).
const BONUS_EXACT: i32 = 100_000;
/// Longer queries / texts are cut: the scorer allocates `query × text` cells.
const MAX_QUERY: usize = 48;
const MAX_TEXT: usize = 256;
const NEG: i32 = i32::MIN / 4;

/// A fuzzy hit: higher `score` is better; `hits` are char indices into the haystack (ascending).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Match {
    pub score: i32,
    pub hits: Vec<usize>,
}

/// Simple case folding: the first char of the lowercase mapping (keeps indices 1:1 with the text).
fn fold(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

fn bonus_at(chars: &[char], j: usize) -> i32 {
    let prev = if j == 0 { '/' } else { chars[j - 1] };
    let cur = chars[j];
    match prev {
        '/' | '\\' => BONUS_SEGMENT,
        ' ' | '-' | '_' | ':' | '(' | '…' | '·' => BONUS_WORD,
        '.' => BONUS_DOT,
        p if p.is_lowercase() && cur.is_uppercase() => BONUS_CAMEL,
        _ => 0,
    }
}

/// Case-folded subsequence match of `query` in `text` with the best alignment: consecutive runs,
/// word starts (after space `-` `_` `:`), path-segment starts (after `/` or `\`), camelCase humps
/// and dots score extra; gaps cost a little, long leading gaps cost slightly more than none.
/// Whitespace in `query` is ignored ("new wt" = "newwt"). `None` = not a subsequence.
pub fn fuzzy(query: &str, text: &str) -> Option<Match> {
    let q_orig: Vec<char> = query
        .chars()
        .filter(|c| !c.is_whitespace())
        .take(MAX_QUERY)
        .collect();
    if q_orig.is_empty() {
        return Some(Match {
            score: 0,
            hits: Vec::new(),
        });
    }
    let t_orig: Vec<char> = text.chars().take(MAX_TEXT).collect();
    let (m, n) = (q_orig.len(), t_orig.len());
    if m > n {
        return None;
    }
    let q: Vec<char> = q_orig.iter().copied().map(fold).collect();
    let t: Vec<char> = t_orig.iter().copied().map(fold).collect();
    // Cheap reject before the quadratic fill.
    let mut next = 0;
    for &c in &t {
        if next < m && c == q[next] {
            next += 1;
        }
    }
    if next < m {
        return None;
    }
    let bonus: Vec<i32> = (0..n).map(|j| bonus_at(&t_orig, j)).collect();
    let mut d = vec![NEG; m * n];
    let mut best = vec![NEG; m * n];
    for i in 0..m {
        let gap = if i == m - 1 { GAP_TRAILING } else { GAP_INNER };
        let mut prev = NEG;
        for j in 0..n {
            let idx = i * n + j;
            if q[i] == t[j] {
                let case = if q_orig[i] == t_orig[j] {
                    BONUS_CASE
                } else {
                    0
                };
                let score = if i == 0 {
                    j as i32 * GAP_LEADING + bonus[j] + case
                } else if j > 0 {
                    let up = (i - 1) * n + (j - 1);
                    (best[up] + bonus[j]).max(d[up] + CONSECUTIVE) + case
                } else {
                    NEG
                };
                d[idx] = score;
                prev = score.max(prev + gap);
            } else {
                prev += gap;
            }
            best[idx] = prev;
        }
    }
    let mut score = best[m * n - 1];
    if score <= NEG / 2 {
        return None;
    }
    // Backtrack (fzy): the last row's best alignment, preferring a forced consecutive link.
    let mut hits = vec![0usize; m];
    let mut required = false;
    let mut j = n;
    for i in (0..m).rev() {
        while j > 0 {
            j -= 1;
            let idx = i * n + j;
            if d[idx] > NEG / 2 && (required || d[idx] == best[idx]) {
                required = i > 0
                    && j > 0
                    && d[idx] - case_of(&q_orig, &t_orig, i, j)
                        == d[(i - 1) * n + (j - 1)] + CONSECUTIVE;
                hits[i] = j;
                break;
            }
        }
    }
    if t == q {
        score += BONUS_EXACT;
    }
    Some(Match { score, hits })
}

fn case_of(q: &[char], t: &[char], i: usize, j: usize) -> i32 {
    if q[i] == t[j] { BONUS_CASE } else { 0 }
}

// ------------------------------------------------------------------ items and ranking

/// What a row stands for; the app runs it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// A palette command (stable id, also what `palette_recent` stores).
    Command(String),
    /// An open tab (by uid).
    Tab(u64),
    /// A session file.
    Session(PathBuf),
    /// A project folder.
    Project(PathBuf),
}

/// One selectable row.
#[derive(Clone, Debug)]
pub struct Item {
    pub target: Target,
    pub label: String,
    /// Secondary text (project, branch, path): searched with a small penalty, shown dim.
    pub detail: String,
    /// Keyboard shortcut shown at the right edge.
    pub hint: Option<&'static str>,
    pub icon: Icon,
    /// `Some(reason)` = greyed out; the reason is the tooltip.
    pub disabled: Option<&'static str>,
    /// A live omp process (green icon).
    pub running: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Commands,
    Switcher,
}

/// A row that survived the query.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ranked {
    pub index: usize,
    pub score: i32,
    pub label_hits: Vec<usize>,
    pub detail_hits: Vec<usize>,
}

/// A detail-only match ranks below the same quality label match.
const DETAIL_PENALTY: i32 = 400;
/// Boost of the most recent command; each older one gets 25 less.
const RECENT_BOOST: i32 = 600;
const RECENT_STEP: i32 = 25;

fn recent_pos(item: &Item, recent: &[String]) -> Option<usize> {
    match &item.target {
        Target::Command(id) => recent.iter().position(|r| r == id),
        _ => None,
    }
}

/// Rows matching `query`, best first (disabled rows after enabled ones). An empty query keeps the
/// items' own order except that recent commands (newest first) come first.
pub fn rank(items: &[Item], query: &str, recent: &[String]) -> Vec<Ranked> {
    let mut out = Vec::new();
    if query.chars().all(char::is_whitespace) {
        for (index, item) in items.iter().enumerate() {
            out.push((
                item.disabled.is_some(),
                recent_pos(item, recent).unwrap_or(usize::MAX),
                index,
            ));
        }
        out.sort();
        return out
            .into_iter()
            .map(|(_, _, index)| Ranked {
                index,
                score: 0,
                label_hits: Vec::new(),
                detail_hits: Vec::new(),
            })
            .collect();
    }
    let mut ranked = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let (mut score, label_hits, detail_hits) = match fuzzy(query, &item.label) {
            Some(m) => (m.score, m.hits, Vec::new()),
            None => match fuzzy(query, &item.detail) {
                Some(m) if !item.detail.is_empty() => {
                    (m.score - DETAIL_PENALTY, Vec::new(), m.hits)
                }
                _ => continue,
            },
        };
        if let Some(pos) = recent_pos(item, recent) {
            score += (RECENT_BOOST - RECENT_STEP * pos as i32).max(0);
        }
        ranked.push(Ranked {
            index,
            score,
            label_hits,
            detail_hits,
        });
    }
    ranked.sort_by_key(|r| (items[r.index].disabled.is_some(), -r.score, r.index));
    ranked
}

// ------------------------------------------------------------------ overlay

/// Rows drawn at most (a query narrows long session lists long before this matters).
pub(crate) const MAX_ROWS: usize = 200;

pub struct PaletteState {
    pub mode: Mode,
    pub(crate) query: String,
    pub(crate) selected: usize,
    pub(crate) items: Vec<Item>,
    pub(crate) ranked: Vec<Ranked>,
    ranked_for: Option<String>,
    recent: Vec<String>,
}

impl PaletteState {
    pub fn new(mode: Mode, items: Vec<Item>, recent: Vec<String>) -> Self {
        Self {
            mode,
            query: String::new(),
            selected: 0,
            items,
            ranked: Vec::new(),
            ranked_for: None,
            recent,
        }
    }

    pub(crate) fn recent_item(&self, item: &Item) -> bool {
        item.disabled.is_none()
            && self.query.trim().is_empty()
            && recent_pos(item, &self.recent).is_some()
    }

    pub(crate) fn refresh(&mut self) {
        if self.ranked_for.as_deref() != Some(self.query.as_str()) {
            self.ranked = rank(&self.items, &self.query, &self.recent);
            self.ranked_for = Some(self.query.clone());
            self.selected = self.first_enabled();
        }
    }

    fn first_enabled(&self) -> usize {
        self.ranked
            .iter()
            .position(|r| self.items[r.index].disabled.is_none())
            .unwrap_or(0)
    }

    pub(crate) fn shown(&self) -> usize {
        self.ranked.len().min(MAX_ROWS)
    }

    pub(crate) fn step(&mut self, delta: isize) {
        let n = self.shown();
        if n == 0 {
            return;
        }
        self.selected = self.selected.saturating_add_signed(delta).min(n - 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::icons::ICON_TERMINAL;

    fn hits(q: &str, t: &str) -> Vec<usize> {
        fuzzy(q, t).expect("match").hits
    }

    #[test]
    fn non_subsequence_does_not_match() {
        assert_eq!(fuzzy("xyz", "settings"), None);
        assert_eq!(fuzzy("tt", "t"), None);
        assert_eq!(fuzzy("ba", "ab"), None);
    }

    #[test]
    fn long_labels_with_a_late_second_word_still_match() {
        assert!(fuzzy("model", "Model: anthropic / Opus 5").is_some());
        assert!(fuzzy("model", "Models: Reload model list").is_some());
    }

    #[test]
    fn empty_query_matches_everything_with_no_hits() {
        let m = fuzzy("  ", "anything").expect("empty query matches");
        assert!(m.hits.is_empty());
    }

    #[test]
    fn indices_follow_the_best_alignment() {
        // word starts win over the earlier scattered letters
        assert_eq!(hits("fb", "foo-bar"), vec![0, 4]);
        assert_eq!(hits("ns", "New session"), vec![0, 4]);
        // a consecutive run beats scattering
        assert_eq!(hits("term", "a terminal"), vec![2, 3, 4, 5]);
    }

    #[test]
    fn word_start_outranks_mid_word() {
        let a = fuzzy("fb", "foo-bar").expect("a").score;
        let b = fuzzy("fb", "fabric").expect("b").score;
        assert!(a > b, "{a} <= {b}");
    }

    #[test]
    fn consecutive_outranks_scattered() {
        let a = fuzzy("comp", "Compact session").expect("a").score;
        let b = fuzzy("comp", "Copy to my project").expect("b").score;
        assert!(a > b, "{a} <= {b}");
    }

    #[test]
    fn path_segment_starts_are_preferred() {
        assert_eq!(hits("sa", "src/app/sidebar"), vec![0, 4]);
        assert_eq!(hits("as", "src/app/sidebar"), vec![4, 8]);
    }

    #[test]
    fn matching_ignores_case_and_prefers_exact_case() {
        assert_eq!(hits("SET", "settings"), vec![0, 1, 2]);
        let exact = fuzzy("Set", "Settings").expect("a").score;
        let folded = fuzzy("Set", "settings").expect("b").score;
        assert!(exact > folded);
    }

    #[test]
    fn camel_case_humps_are_word_starts() {
        assert_eq!(hits("gb", "getBranch"), vec![0, 3]);
    }

    #[test]
    fn unicode_letters_fold_and_index_by_char() {
        // `Ü` is char 0 and `ü` char 5: the word start wins.
        assert_eq!(hits("ünï", "Über ünïcode"), vec![5, 6, 7]);
        assert_eq!(hits("é", "Café"), vec![3]);
    }

    #[test]
    fn whitespace_in_the_query_is_ignored() {
        assert_eq!(
            hits("new wt", "New session in worktree…"),
            hits("newwt", "New session in worktree…")
        );
    }

    #[test]
    fn exact_text_beats_longer_text() {
        let a = fuzzy("usage", "Usage").expect("a").score;
        let b = fuzzy("usage", "Usage statistics").expect("b").score;
        assert!(a > b);
    }

    fn item(id: &str, label: &str) -> Item {
        Item {
            target: Target::Command(id.to_owned()),
            label: label.to_owned(),
            detail: String::new(),
            hint: None,
            icon: ICON_TERMINAL,
            disabled: None,
            running: false,
        }
    }

    #[test]
    fn rank_orders_by_score_and_demotes_disabled() {
        let mut off = item("b", "Compact session");
        off.disabled = Some("busy");
        let items = vec![off, item("c", "Copy to my project"), item("a", "Compact")];
        let r = rank(&items, "comp", &[]);
        let order: Vec<usize> = r.iter().map(|r| r.index).collect();
        assert_eq!(order, vec![2, 1, 0]);
        assert_eq!(r[0].label_hits, vec![0, 1, 2, 3]);
    }

    #[test]
    fn rank_searches_the_detail_with_a_penalty() {
        let mut a = item("a", "Alpha");
        a.detail = "~/work/omp-deck".to_owned();
        let items = vec![a, item("b", "omp deck settings")];
        let r = rank(&items, "ompdeck", &[]);
        assert_eq!(r.iter().map(|r| r.index).collect::<Vec<_>>(), vec![1, 0]);
        assert!(r[0].label_hits.len() == 7 && r[0].detail_hits.is_empty());
        assert!(r[1].label_hits.is_empty() && !r[1].detail_hits.is_empty());
    }

    #[test]
    fn recent_commands_come_first_on_an_empty_query_newest_first() {
        let items = vec![item("a", "A"), item("b", "B"), item("c", "C")];
        let recent = vec!["c".to_owned(), "b".to_owned()];
        let order: Vec<usize> = rank(&items, "", &recent).iter().map(|r| r.index).collect();
        assert_eq!(order, vec![2, 1, 0]);
    }

    #[test]
    fn unavailable_commands_sink_below_available_ones_on_an_empty_query() {
        let mut off = item("a", "A");
        off.disabled = Some("nope");
        let items = vec![off, item("b", "B"), item("c", "C")];
        let order: Vec<usize> = rank(&items, "", &[]).iter().map(|r| r.index).collect();
        assert_eq!(order, vec![1, 2, 0]);
    }

    #[test]
    fn recent_boost_breaks_ties_but_not_better_matches() {
        let items = vec![item("a", "Reload"), item("b", "Reload")];
        let r = rank(&items, "rel", &["b".to_owned()]);
        assert_eq!(r[0].index, 1);
        let items = vec![item("a", "Settings"), item("b", "Xset tings reset")];
        let r = rank(&items, "settings", &["b".to_owned()]);
        assert_eq!(r.first().map(|r| r.index), Some(0));
    }
}
