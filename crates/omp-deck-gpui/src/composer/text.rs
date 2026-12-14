//! Pure text helpers of the composer: input normalisation, cluster and word boundaries, and
//! UTF-16 conversions for the platform's IME protocol. Offsets are UTF-8 byte offsets.

use std::{borrow::Cow, ops::Range};

/// Newlines are `\n` only: CRLF, CR and the Unicode line separators become `\n`, tabs stay,
/// other control characters are dropped.
pub(super) fn normalize(text: &str) -> Cow<'_, str> {
    fn rewritten(ch: char) -> bool {
        ch == '\r'
            || (ch.is_control() && ch != '\n' && ch != '\t')
            || matches!(ch, '\u{2028}' | '\u{2029}')
    }
    if !text.chars().any(rewritten) {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\r' => {
                chars.next_if_eq(&'\n');
                out.push('\n');
            }
            '\u{b}' | '\u{c}' | '\u{85}' | '\u{2028}' | '\u{2029}' => out.push('\n'),
            '\n' | '\t' => out.push(ch),
            ch if ch.is_control() => {}
            ch => out.push(ch),
        }
    }
    Cow::Owned(out)
}

/// Combining marks, joiners, variation selectors, emoji modifiers and tags: they attach to the
/// character before them.
fn extends(ch: char) -> bool {
    matches!(
        ch as u32,
        0x0300..=0x036F
            | 0x0483..=0x0489
            | 0x0591..=0x05BD
            | 0x05BF
            | 0x05C1..=0x05C2
            | 0x05C4..=0x05C5
            | 0x05C7
            | 0x0610..=0x061A
            | 0x064B..=0x065F
            | 0x0670
            | 0x06D6..=0x06DC
            | 0x06DF..=0x06E4
            | 0x06E7..=0x06E8
            | 0x06EA..=0x06ED
            | 0x0900..=0x0903
            | 0x093A..=0x094F
            | 0x0951..=0x0957
            | 0x0962..=0x0963
            | 0x0E31
            | 0x0E34..=0x0E3A
            | 0x0E47..=0x0E4E
            | 0x1AB0..=0x1AFF
            | 0x1DC0..=0x1DFF
            | 0x200C..=0x200D
            | 0x20D0..=0x20FF
            | 0x3099..=0x309A
            | 0xFE00..=0xFE0F
            | 0xFE20..=0xFE2F
            | 0x1F3FB..=0x1F3FF
            | 0xE0020..=0xE007F
            | 0xE0100..=0xE01EF
    )
}

fn pictographic(ch: char) -> bool {
    matches!(
        ch as u32,
        0x2190..=0x21FF
            | 0x2300..=0x23FF
            | 0x2600..=0x27BF
            | 0x2900..=0x297F
            | 0x2B00..=0x2BFF
            | 0x1F000..=0x1FAFF
    )
}

fn regional(ch: char) -> bool {
    matches!(ch as u32, 0x1F1E6..=0x1F1FF)
}

/// The end of the user-perceived character that starts at `index`.
pub(super) fn next_boundary(text: &str, index: usize) -> usize {
    let mut chars = text[index..].char_indices();
    let Some((_, first)) = chars.next() else {
        return index;
    };
    let mut end = first.len_utf8();
    if first == '\n' {
        return index + end;
    }
    let mut previous = first;
    let mut regionals = usize::from(regional(first));
    for (offset, ch) in chars {
        let joins = extends(ch)
            || (previous == '\u{200d}' && pictographic(ch))
            || (regional(ch) && regional(previous) && regionals % 2 == 1);
        if !joins {
            break;
        }
        regionals += usize::from(regional(ch));
        previous = ch;
        end = offset + ch.len_utf8();
    }
    index + end
}

/// The start of the user-perceived character that ends at `index`.
pub(super) fn prev_boundary(text: &str, index: usize) -> usize {
    let start = line_start(text, index);
    if start == index {
        // At a line start the previous character is the `\n` before it.
        return index.saturating_sub(1);
    }
    let mut at = start;
    loop {
        let next = next_boundary(text, at);
        if next >= index {
            return at;
        }
        at = next;
    }
}

pub(super) fn line_start(text: &str, index: usize) -> usize {
    text[..index].rfind('\n').map_or(0, |at| at + 1)
}

pub(super) fn line_end(text: &str, index: usize) -> usize {
    text[index..].find('\n').map_or(text.len(), |at| index + at)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Space,
    Word,
    Other,
}

fn class(ch: char) -> Class {
    if ch.is_whitespace() {
        Class::Space
    } else if ch.is_alphanumeric() || ch == '_' {
        Class::Word
    } else {
        Class::Other
    }
}

/// Where Ctrl+Right lands: past the whitespace, then past the next run of one class.
pub(super) fn word_end(text: &str, index: usize) -> usize {
    let rest = &text[index..];
    let mut offset = 0;
    for ch in rest.chars() {
        if class(ch) != Class::Space {
            break;
        }
        offset += ch.len_utf8();
    }
    if let Some(first) = rest[offset..].chars().next() {
        let kind = class(first);
        for ch in rest[offset..].chars() {
            if class(ch) != kind {
                break;
            }
            offset += ch.len_utf8();
        }
    }
    index + offset
}

/// Where Ctrl+Left lands.
pub(super) fn word_start(text: &str, index: usize) -> usize {
    let head = &text[..index];
    let mut offset = head.len();
    for ch in head.chars().rev() {
        if class(ch) != Class::Space {
            break;
        }
        offset -= ch.len_utf8();
    }
    if let Some(last) = head[..offset].chars().next_back() {
        let kind = class(last);
        for ch in head[..offset].chars().rev() {
            if class(ch) != kind {
                break;
            }
            offset -= ch.len_utf8();
        }
    }
    offset
}

/// The word (or whitespace/punctuation run) around `index`, never crossing a newline.
pub(super) fn word_at(text: &str, index: usize) -> Range<usize> {
    let pivot = if index < text.len() {
        index
    } else {
        prev_boundary(text, index)
    };
    let Some(first) = text[pivot..].chars().next() else {
        return index..index;
    };
    if first == '\n' {
        return pivot..pivot + 1;
    }
    let kind = class(first);
    let same = |ch: char| ch != '\n' && class(ch) == kind;
    let mut start = pivot;
    for ch in text[..pivot].chars().rev() {
        if !same(ch) {
            break;
        }
        start -= ch.len_utf8();
    }
    let mut end = pivot;
    for ch in text[pivot..].chars() {
        if !same(ch) {
            break;
        }
        end += ch.len_utf8();
    }
    start..end
}

pub(super) fn byte_offset(text: &str, mut utf16: usize) -> usize {
    for (offset, ch) in text.char_indices() {
        if utf16 == 0 {
            return offset;
        }
        utf16 = utf16.saturating_sub(ch.len_utf16());
    }
    text.len()
}

pub(super) fn byte_range(text: &str, range: Range<usize>) -> Range<usize> {
    byte_offset(text, range.start)..byte_offset(text, range.end)
}

pub(super) fn utf16_offset(text: &str, offset: usize) -> usize {
    text[..offset].encode_utf16().count()
}

pub(super) fn utf16_range(text: &str, range: Range<usize>) -> Range<usize> {
    let start = utf16_offset(text, range.start);
    start..start + text[range].encode_utf16().count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_every_line_break_and_drops_controls() {
        assert_eq!(normalize("a\r\nb\rc\u{2028}d\u{7}\te\n"), "a\nb\nc\nd\te\n");
        assert!(matches!(normalize("plain\ttext\n"), Cow::Borrowed(_)));
    }

    #[test]
    fn boundaries_follow_user_perceived_characters() {
        let text = "e\u{301}x👨\u{200d}👩\u{200d}👧🇩🇪🇫🇷\nz";
        let mut at = 0;
        let mut clusters = vec![];
        while at < text.len() {
            let next = next_boundary(text, at);
            clusters.push(&text[at..next]);
            at = next;
        }
        assert_eq!(
            clusters,
            [
                "e\u{301}",
                "x",
                "👨\u{200d}👩\u{200d}👧",
                "🇩🇪",
                "🇫🇷",
                "\n",
                "z"
            ]
        );
        for cluster in clusters {
            let end = cluster.as_ptr() as usize - text.as_ptr() as usize + cluster.len();
            assert_eq!(next_boundary(text, prev_boundary(text, end)), end);
        }
    }

    #[test]
    fn words_stop_at_class_changes_and_newlines() {
        let text = "foo  bar_1, baz\nqux";
        assert_eq!(word_end(text, 0), 3);
        assert_eq!(word_end(text, 3), 10);
        assert_eq!(word_start(text, 10), 5);
        assert_eq!(word_start(text, 5), 0);
        assert_eq!(&text[word_at(text, 6)], "bar_1");
        assert_eq!(&text[word_at(text, 15)], "\n");
        assert_eq!(&text[word_at(text, text.len())], "qux");
    }

    #[test]
    fn utf16_offsets_count_surrogate_pairs() {
        let text = "a😀b";
        assert_eq!(utf16_offset(text, 5), 3);
        assert_eq!(byte_offset(text, 3), 5);
        assert_eq!(utf16_range(text, 1..5), 1..3);
        assert_eq!(byte_offset(text, 2), 5);
    }
}
