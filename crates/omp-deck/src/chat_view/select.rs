//! Composer selection in character indices and editing events in UTF-16 offsets.

use deck_tsp::wire::Event;

use super::events;

/// Number of UTF-16 code units of `s`.
pub fn utf16_len(s: &str) -> usize {
    s.chars().map(char::len_utf16).sum()
}

/// Char index of UTF-16 offset `u` in `s`. An offset inside a surrogate pair belongs to the char
/// that owns the pair; past the end clamps to the end.
pub fn utf16_to_char(s: &str, u: usize) -> usize {
    let mut units = 0;
    for (i, c) in s.chars().enumerate() {
        let next = units + c.len_utf16();
        if u < next {
            return i;
        }
        units = next;
    }
    s.chars().count()
}

/// UTF-16 offset of char index `c` in `s` (past the end clamps to the length).
pub fn char_to_utf16(s: &str, c: usize) -> usize {
    s.chars().take(c).map(char::len_utf16).sum()
}

/// A selection in the composer's text, in char indices of the text it was made on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComposerSel {
    /// The `editor` node.
    pub node: String,
    /// The text the indices refer to; the selection ends when omp's text is another.
    pub text: String,
    pub anchor: usize,
    /// The moving end (where omp's caret goes).
    pub head: usize,
}

impl ComposerSel {
    pub fn new(node: &str, text: &str, anchor: usize, head: usize) -> ComposerSel {
        let n = text.chars().count();
        ComposerSel {
            node: node.to_owned(),
            text: text.to_owned(),
            anchor: anchor.min(n),
            head: head.min(n),
        }
    }

    /// Ordered `(from, to)` char range.
    pub fn range(&self) -> (usize, usize) {
        (self.anchor.min(self.head), self.anchor.max(self.head))
    }

    pub fn is_empty(&self) -> bool {
        self.anchor == self.head
    }

    /// Whether the selection still stands on `node`'s `text`.
    pub fn is_for(&self, node: &str, text: &str) -> bool {
        self.node == node && self.text == text
    }

    /// The selected text.
    pub fn selected(&self) -> String {
        let (a, b) = self.range();
        self.text.chars().skip(a).take(b - a).collect()
    }

    /// The selection as UTF-16 offsets `(from, to)` (what omp's events carry).
    pub fn utf16(&self) -> (u32, u32) {
        let (a, b) = self.range();
        (
            char_to_utf16(&self.text, a) as u32,
            char_to_utf16(&self.text, b) as u32,
        )
    }

    /// The `edit` that replaces the selection with `with`, the caret after it.
    pub fn replace(&self, sf: &str, with: &str) -> Event {
        let (from, to) = self.utf16();
        events::edit(
            sf,
            &self.node,
            from,
            to,
            with,
            from + utf16_len(with) as u32,
            utf16_len(&self.text) as u32,
        )
    }
}

/// A pure caret move to char index `at` of `text` (selection collapsed).
pub fn caret_edit(sf: &str, node: &str, text: &str, at: usize) -> Event {
    let u = char_to_utf16(text, at) as u32;
    events::edit(sf, node, u, u, "", u, utf16_len(text) as u32)
}

/// `(from, to)` of the word at char index `at` (a run of letters/digits/`_`, or of other
/// non-space characters, or of spaces); the whole text when empty is impossible, `(0, 0)`.
pub fn word_at(text: &str, at: usize) -> (usize, usize) {
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        return (0, 0);
    }
    let i = at.min(chars.len() - 1);
    // A click after the last character selects the last word.
    let class = |c: char| {
        if c.is_alphanumeric() || c == '_' {
            0
        } else if c.is_whitespace() {
            1
        } else {
            2
        }
    };
    let k = class(chars[i]);
    let mut a = i;
    while a > 0 && class(chars[a - 1]) == k {
        a -= 1;
    }
    let mut b = i + 1;
    while b < chars.len() && class(chars[b]) == k {
        b += 1;
    }
    (a, b)
}

/// `(from, to)` of the logical line (between newlines) holding char index `at`.
pub fn line_at(text: &str, at: usize) -> (usize, usize) {
    let chars: Vec<char> = text.chars().collect();
    let at = at.min(chars.len());
    let from = chars[..at]
        .iter()
        .rposition(|c| *c == '\n')
        .map_or(0, |i| i + 1);
    let to = chars[at..]
        .iter()
        .position(|c| *c == '\n')
        .map_or(chars.len(), |i| at + i);
    (from, to)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn json(e: &Event) -> serde_json::Value {
        serde_json::to_value(e).expect("event JSON")
    }

    #[test]
    fn drag_ranges_map_to_utf16_offsets_across_astral_characters() {
        // "a😀bc": the emoji is two UTF-16 units; chars 1..3 are "😀b".
        let s = ComposerSel::new("ed", "a😀bc", 3, 1);
        assert_eq!(s.range(), (1, 3), "a backwards drag is ordered");
        assert_eq!(s.selected(), "😀b");
        assert_eq!(s.utf16(), (1, 4));
        assert_eq!(
            json(&s.replace("s:1", "XY")),
            serde_json::json!({"ev":"edit","sf":"s:1","id":"ed","from":1,"to":4,"text":"XY","cursor":3,"len":5})
        );
        // Indices past the end clamp to the text.
        let s = ComposerSel::new("ed", "ab", 9, 0);
        assert_eq!(s.range(), (0, 2));
    }

    #[test]
    fn a_collapsed_caret_move_is_an_edit_with_no_text() {
        assert_eq!(
            json(&caret_edit("s:1", "ed", "a😀bc", 2)),
            serde_json::json!({"ev":"edit","sf":"s:1","id":"ed","from":3,"to":3,"text":"","cursor":3,"len":5})
        );
    }

    #[test]
    fn double_click_picks_the_word_the_punctuation_run_or_the_space() {
        let t = "foo_bar  (baz)";
        assert_eq!(word_at(t, 1), (0, 7));
        assert_eq!(word_at(t, 7), (7, 9));
        assert_eq!(word_at(t, 9), (9, 10));
        assert_eq!(word_at(t, 11), (10, 13));
        // At or after the end: the last unit.
        assert_eq!(word_at(t, 99), (13, 14));
        assert_eq!(word_at("", 0), (0, 0));
    }

    #[test]
    fn triple_click_takes_the_logical_line() {
        let t = "one\ntwo words\n\nlast";
        assert_eq!(line_at(t, 5), (4, 13));
        assert_eq!(line_at(t, 3), (0, 3), "at the newline: the line before it");
        assert_eq!(line_at(t, 14), (14, 14), "an empty line");
        assert_eq!(line_at(t, 99), (15, 19));
    }

    #[test]
    fn utf16_offsets_survive_astral_characters() {
        let s = "a😀b";
        assert_eq!(utf16_len(s), 4);
        assert_eq!(utf16_to_char(s, 0), 0);
        assert_eq!(utf16_to_char(s, 1), 1);
        // Inside the surrogate pair: the emoji's own index, never between its halves.
        assert_eq!(utf16_to_char(s, 2), 1);
        assert_eq!(utf16_to_char(s, 3), 2);
        assert_eq!(utf16_to_char(s, 4), 3);
        assert_eq!(utf16_to_char(s, 99), 3);
        assert_eq!(char_to_utf16(s, 2), 3);
        assert_eq!(char_to_utf16(s, 3), 4);
        assert_eq!(char_to_utf16(s, 99), 4);
    }

    #[test]
    fn utf16_round_trips_at_every_char_boundary() {
        let s = "héllo 😀 wörld 🎉!";
        for c in 0..=s.chars().count() {
            assert_eq!(utf16_to_char(s, char_to_utf16(s, c)), c, "char {c}");
        }
    }

    #[test]
    fn a_selection_is_only_valid_on_the_text_it_was_made_on() {
        let s = ComposerSel::new("ed", "abc", 0, 1);
        assert!(s.is_for("ed", "abc"));
        assert!(!s.is_for("ed", "abcd"), "omp changed the text");
        assert!(!s.is_for("other", "abc"));
    }
}
