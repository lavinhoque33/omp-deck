//! The numbered options a reply ends with ("Which one? 1. … 2. …"), offered as buttons. Mirrored
//! line by line by the phone's `pwa/src/app/transcript/choices.ts`; both must answer
//! `tests/vectors/choices.json` alike, so patterns stay within what both regex engines read the
//! same way (ASCII classes, no lookaround).

use std::sync::LazyLock;

use regex::Regex;

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Choice {
    pub n: usize,
    pub label: String,
    pub recommended: bool,
}

/// More options than this are a list to read, not buttons.
const MOST: usize = 8;
/// Characters a reply may go on for after its last option.
const TAIL: usize = 500;
const LABEL: usize = 64;

macro_rules! pattern {
    ($name:ident, $text:expr) => {
        static $name: LazyLock<Regex> =
            // The patterns are constants, and every one is compiled by the vector test.
            LazyLock::new(|| Regex::new($text).expect("a valid pattern"));
    };
}

// The lines above the list call it a choice, or the words below it ask for one.
pattern!(
    INTRO,
    r"(?i)(?-u:\b)(?:options?|choices?|choose|pick|next|recommend(?:ed|ation)?|prefer|i could|you could|would you|want me to|do you want|which (?:one|of|would|should|do))(?-u:\b)"
);
pattern!(
    ASK,
    r"(?im)(?-u:\b)(?:which (?:one|of|option|would|should|do|direction|way|first)|pick|choose|prefer|say (?:the )?(?:[0-9]|number|which|do)|reply with|tell me which|just say|1 or 2|one of (?:these|them))(?-u:\b)|^which(?-u:\b)"
);
pattern!(
    MARKER,
    r"(?i)^( {0,3})(?:[-*+] +)?(?:#{1,6} +)?(\*\*|__)?(?:option +)?\(?([0-9]{1,2})(?:[.):](\*\*|__)?|(\*\*|__))(?: +(.*))?$"
);
pattern!(RECOMMEND, "(?i)recommend");
pattern!(FENCE, r"^\s*(```|~~~)");
pattern!(INLINE, r"(?:^|[\s(*])\(?([0-9])\)\**\s+");
pattern!(INLINE_END, r"[\s,;(*]*(?:(?-u:\b)or)?[\s,;(*?]*$");
pattern!(LINK, r"!?\[([^\]]*)\]\([^)]*\)");
pattern!(STRONG, r"\*\*|__|`");
pattern!(EMPHASIS, r"(^|\s)[*_](\S[^*_]*)[*_]([^A-Za-z0-9_]|$)");
pattern!(LEADING, r"(?i)^\s*\(?recommended\)?\s*[:.,–—-]?\s*");
pattern!(
    TRAILING,
    r"(?i)\s*[(,–—-]+\s*(?:my )?recommend(?:ed|ation)\)?"
);
pattern!(STOP, r"[.:;]\s|\s[–—]\s");

struct Item<'a> {
    line: usize,
    /// Bold opened before the number and closes in the text: `**1. Release** now`.
    open: &'a str,
    text: &'a str,
}

/// The options `reply` ends with; empty when it does not end in a choice.
pub fn choices(reply: &str) -> Vec<Choice> {
    let lines: Vec<&str> = reply.split('\n').map(str::trim_end).collect();
    let mut opaque = Vec::with_capacity(lines.len());
    let mut fence = "";
    let mut found: Vec<Item<'_>> = Vec::new();
    let mut depth = 0;
    // A line at the list's own depth came after its last option: a deeper list is a new one.
    let mut left = false;
    for (i, line) in lines.iter().enumerate() {
        let mark = FENCE
            .captures(line)
            .and_then(|c| c.get(1))
            .map_or("", |m| m.as_str());
        let inside = !fence.is_empty();
        if inside && mark == fence {
            fence = "";
        } else if !inside {
            fence = mark;
        }
        opaque.push(inside || !mark.is_empty());
        if inside || !mark.is_empty() {
            continue;
        }
        let Some(m) = MARKER.captures(line) else {
            left |= !line.is_empty() && line.len() - line.trim_start().len() <= depth;
            continue;
        };
        let group = |i| m.get(i).map_or("", |g| g.as_str());
        let indent = group(1).len();
        if !found.is_empty() && !left && indent > depth + 1 {
            continue; // a list inside an option
        }
        left = false;
        let n: usize = group(3).parse().unwrap_or(0);
        let closed = !group(4).is_empty() || !group(5).is_empty();
        let item = Item {
            line: i,
            open: if closed { "" } else { group(2) },
            text: group(6),
        };
        if n == 1 {
            found.clear();
            found.push(item);
            depth = indent;
        } else if !found.is_empty() && n == found.len() + 1 {
            found.push(item);
        } else {
            found.clear();
        }
    }
    let (Some(first), Some(last)) = (found.first(), found.last()) else {
        return inline(&lines, &opaque);
    };
    match found.len() {
        0 | 1 => return inline(&lines, &opaque),
        2..=MOST => {}
        _ => return Vec::new(),
    }
    let mut end = last.line + 1;
    // An option goes on in the lines right below it and in indented ones.
    while end < lines.len()
        && (lines[end].is_empty()
            || opaque[end]
            || lines[end].starts_with("  ")
            || !lines[end - 1].is_empty())
    {
        end += 1;
    }
    let tail = lines[end..].join("\n");
    let tail = tail.trim();
    if tail.chars().count() > TAIL {
        return Vec::new();
    }
    let above = lines[..first.line].iter().rev();
    let introduced = {
        let mut near: Vec<&str> = above.copied().filter(|l| !l.is_empty()).take(2).collect();
        near.reverse();
        INTRO.is_match(&near.join("\n"))
    };
    if !introduced && !ASK.is_match(tail) && !found.iter().any(|o| RECOMMEND.is_match(o.text)) {
        return Vec::new();
    }
    finish(found.iter().map(|o| match o.text {
        "" => (*lines.get(o.line + 1).unwrap_or(&"")).to_owned(),
        text => format!("{}{text}", o.open),
    }))
}

/// `**1)** wait, or **2)** go on?` in the last paragraph.
fn inline(lines: &[&str], opaque: &[bool]) -> Vec<Choice> {
    let end = lines
        .iter()
        .rposition(|l| !l.is_empty())
        .map_or(0, |i| i + 1);
    let start = (0..end)
        .rev()
        .find(|&i| lines[i].is_empty() || opaque[i])
        .map_or(0, |i| i + 1);
    let text = lines[start..end].join(" ");
    if !text.contains('?') && !ASK.is_match(&text) {
        return Vec::new();
    }
    let marks: Vec<(usize, usize, usize)> = INLINE
        .captures_iter(&text)
        .filter_map(|c| {
            let whole = c.get(0)?;
            Some((c[1].parse().ok()?, whole.start(), whole.end()))
        })
        .collect();
    let in_order = |marks: &[(usize, usize, usize)]| {
        let mut numbers = marks.iter().enumerate();
        numbers.all(|(i, (n, ..))| *n == i + 1)
    };
    let Some(first) = (0..marks.len()).find(|&i| in_order(&marks[i..])) else {
        return Vec::new();
    };
    let marks = &marks[first..];
    if marks.len() < 2 {
        return Vec::new();
    }
    finish(marks.iter().enumerate().map(|(i, &(_, _, from))| {
        let to = marks.get(i + 1).map_or(text.len(), |&(_, at, _)| at);
        INLINE_END.replace(&text[from..to], "").into_owned()
    }))
}

fn finish(options: impl Iterator<Item = String>) -> Vec<Choice> {
    let mut out = Vec::new();
    for (i, text) in options.enumerate() {
        let plain = LINK.replace_all(&text, "$1");
        let plain = STRONG.replace_all(&plain, "");
        let plain = EMPHASIS.replace_all(&plain, "$1$2$3");
        let label = LEADING.replace(&plain, "");
        let label = shorten(TRAILING.replace(&label, "").trim());
        if label.is_empty() {
            return Vec::new();
        }
        out.push(Choice {
            n: i + 1,
            label,
            recommended: RECOMMEND.is_match(&plain),
        });
    }
    out
}

/// The first sentence, cut at a word when it is long.
fn shorten(text: &str) -> String {
    let stop = STOP
        .find_iter(text)
        .map(|m| m.start())
        .find(|&at| text[..at].chars().count() >= 4);
    let s = trim(&text[..stop.unwrap_or(text.len())]);
    let letters: Vec<char> = s.chars().take(LABEL + 1).collect();
    if letters.len() <= LABEL {
        return s.to_owned();
    }
    let space = letters[..LABEL].iter().rposition(|c| *c == ' ');
    let cut: String = letters[..space.unwrap_or(0).max(LABEL / 2)]
        .iter()
        .collect();
    format!("{}…", trim(&cut))
}

fn trim(text: &str) -> &str {
    text.trim_end_matches(|c: char| c.is_whitespace() || matches!(c, '.' | ':' | ';' | ','))
}

/// The message that picks `picked` (in the order they were picked) of `options`.
pub fn answer(options: &[Choice], picked: &[usize]) -> String {
    let joined = |numbers: &[usize], with: &str| {
        let numbers: Vec<String> = numbers.iter().map(usize::to_string).collect();
        numbers.join(with)
    };
    match picked {
        [] => String::new(),
        [n] => match options.iter().find(|o| o.n == *n) {
            // A cut label says less than the option the reply already holds.
            Some(o) if !o.label.ends_with('…') => format!("Do {n}: {}", o.label),
            _ => format!("Do {n}"),
        },
        [rest @ .., last] if picked.is_sorted_by(|a, b| a < b) => {
            format!("Do {} and {last}", joined(rest, ", "))
        }
        _ => format!("Do {}", joined(picked, ", then ")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(serde::Deserialize)]
    struct Vectors {
        replies: Vec<Case>,
        answers: Vec<Answer>,
    }
    #[derive(serde::Deserialize)]
    struct Case {
        name: String,
        reply: String,
        choices: Vec<Choice>,
    }
    #[derive(serde::Deserialize)]
    struct Answer {
        labels: Vec<String>,
        picked: Vec<usize>,
        text: String,
    }

    #[test]
    fn shared_vectors_hold() {
        let vectors: Vectors =
            serde_json::from_str(include_str!("../tests/vectors/choices.json")).unwrap();
        for case in vectors.replies {
            assert_eq!(choices(&case.reply), case.choices, "{}", case.name);
        }
        for a in vectors.answers {
            let options: Vec<Choice> = (1..)
                .zip(a.labels)
                .map(|(n, label)| Choice {
                    n,
                    label,
                    recommended: false,
                })
                .collect();
            assert_eq!(answer(&options, &a.picked), a.text);
        }
    }
}
