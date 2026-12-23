//! Finding text in a terminal's screen and scrollback.
//!
//! The current match is the terminal's selection: it is highlighted and copied like one, and it
//! stays on its text while new output moves the lines.

use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Direction, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::Term;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::search::{Match, RegexIter, RegexSearch};

use crate::Terminal;
use crate::core::Listener;

/// A wrapped line is followed at most this far above and below the viewport for its visible
/// matches (a dump without line breaks may be one line of thousands of rows).
const MAX_WRAP: i32 = 100;

/// A literal text to look for, in any letter case.
pub struct Search {
    regex: RegexSearch,
}

/// Where [`Search::go`] moves the current match.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// The match at the selection, else the next one above it; the newest without a selection.
    /// For a text that is still being typed.
    Nearest,
    /// Up, towards older output; from the oldest around to the newest.
    Older,
    /// Down; from the newest around to the oldest.
    Newer,
}

/// The matches in the whole scrollback.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Found {
    /// Which one is selected, 1 = the oldest; `None` when none is.
    pub current: Option<usize>,
    pub total: usize,
}

/// Part of a match on one visible row: columns `from..to`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub row: usize,
    pub from: usize,
    pub to: usize,
}

impl Search {
    /// `None` for a blank text (every line matches it) and one too long to compile.
    pub fn new(text: &str) -> Option<Search> {
        if text.trim().is_empty() {
            return None;
        }
        let mut pattern = String::with_capacity(text.len() + 8);
        // The engine ignores case only while the pattern has no capital letter.
        pattern.push_str("(?i)");
        for c in text.chars() {
            if r"\.+*?()|[]{}^$#&-~".contains(c) {
                pattern.push('\\');
            }
            pattern.push(c);
        }
        RegexSearch::new(&pattern)
            .inspect_err(|e| log::debug!("searching a terminal: {e}"))
            .ok()
            .map(|regex| Search { regex })
    }

    /// Selects another match and scrolls to it when it is out of view. Without a match the
    /// selection stays as it is.
    pub fn go(&mut self, term: &mut Terminal, step: Step) -> Found {
        let handle = term.term.clone();
        let mut t = handle.lock();
        let at = selection_start(&t);
        // One pass finds the target of every step: the last match before the selection, the one
        // on it, the first one behind it, and both ends.
        let (mut total, mut first, mut last) = (0, None, None);
        let (mut before, mut on, mut after) = (None, None, None);
        for m in self.matches(&t) {
            total += 1;
            let hit = Some((total, m));
            if first.is_none() {
                first.clone_from(&hit);
            }
            if let (Some(at), Some((_, m))) = (at, &hit) {
                if *m.start() < at {
                    before.clone_from(&hit);
                } else if *m.start() == at {
                    on.clone_from(&hit);
                } else if after.is_none() {
                    after.clone_from(&hit);
                }
            }
            last = hit;
        }
        let target = match step {
            Step::Nearest => on.or(before).or(last),
            Step::Older => before.or(last),
            Step::Newer => after.or(first),
        };
        let Some((current, found)) = target else {
            return Found::default();
        };
        let mut selection = Selection::new(SelectionType::Simple, *found.start(), Side::Left);
        selection.update(*found.end(), Side::Right);
        t.selection = Some(selection);
        let rows = t.screen_lines() as i32;
        let offset = t.grid().display_offset() as i32;
        let row = |p: &Point| p.line.0 + offset;
        if row(found.start()) < 0 || row(found.end()) >= rows {
            term.scroll_keep.cancel();
            let wanted = (rows / 2 - found.start().line.0).clamp(0, t.history_size() as i32);
            t.scroll_display(Scroll::Delta(wanted - offset));
        }
        Found {
            current: Some(current),
            total,
        }
    }

    /// Counts again after new output, without moving anything.
    pub fn count(&mut self, term: &Terminal) -> Found {
        let t = term.term.lock();
        let at = selection_start(&t);
        let mut found = Found::default();
        for m in self.matches(&t) {
            found.total += 1;
            if Some(*m.start()) == at {
                found.current = Some(found.total);
            }
        }
        found
    }

    /// The matches on the rows in view, top to bottom, into `out`; not the current one, which
    /// is drawn as the selection.
    pub fn visible(&mut self, term: &Terminal, out: &mut Vec<Span>) {
        out.clear();
        let t = term.term.lock();
        let current = selection_start(&t);
        let offset = t.grid().display_offset() as i32;
        let (rows, last) = (t.screen_lines(), t.last_column());
        let (top, bottom) = (Line(-offset), Line(rows as i32 - 1 - offset));
        let mut start = t.line_search_left(Point::new(top, Column(0)));
        start.line = start.line.max(top - MAX_WRAP);
        let mut end = t.line_search_right(Point::new(bottom, last));
        end.line = end.line.min(bottom + MAX_WRAP);
        for m in RegexIter::new(start, end, Direction::Right, &t, &mut self.regex) {
            let (from, to) = trimmed(&t, m).into_inner();
            if from.line > bottom {
                break;
            }
            if Some(from) == current {
                continue;
            }
            for line in from.line.max(top).0..=to.line.min(bottom).0 {
                out.push(Span {
                    row: (line + offset) as usize,
                    from: if line == from.line.0 {
                        from.column.0
                    } else {
                        0
                    },
                    to: if line == to.line.0 {
                        to.column.0
                    } else {
                        last.0
                    } + 1,
                });
            }
        }
    }

    /// Every match, oldest first.
    fn matches<'a>(&'a mut self, t: &'a Term<Listener>) -> impl Iterator<Item = Match> + use<'a> {
        let start = Point::new(t.topmost_line(), Column(0));
        let end = Point::new(t.bottommost_line(), t.last_column());
        RegexIter::new(start, end, Direction::Right, t, &mut self.regex).map(|m| trimmed(t, m))
    }
}

/// `m` without the blank cell in front of it that a wide character leaves at the end of a row
/// when it only fits the next one.
fn trimmed(t: &Term<Listener>, m: Match) -> Match {
    let start = *m.start();
    if t.grid()[start]
        .flags
        .contains(Flags::LEADING_WIDE_CHAR_SPACER)
    {
        Point::new(start.line + 1, Column(0))..=*m.end()
    } else {
        m
    }
}

fn selection_start(t: &Term<Listener>) -> Option<Point> {
    Some(t.selection.as_ref()?.to_range(t)?.start)
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::Sender;
    use std::time::{Duration, Instant};

    use super::*;
    use crate::RemoteEvent;
    use crate::remote::tests::connect;

    const COLS: usize = 20;
    const ROWS: usize = 5;

    /// A 20 x 5 terminal after `text` was printed.
    fn terminal(text: &str) -> (Terminal, Sender<RemoteEvent>) {
        let (mut term, host, _log) = connect();
        term.native_resize(COLS, ROWS, 8, 16);
        print(&mut term, &host, text);
        (term, host)
    }

    /// Prints `text` and waits until the terminal has it.
    fn print(term: &mut Terminal, host: &Sender<RemoteEvent>, text: &str) {
        let title = format!("done-{}", text.len());
        let bytes = format!("{text}\x1b]0;{title}\x07").into_bytes();
        host.send(RemoteEvent::Output(bytes)).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while term.title() != Some(&title) {
            assert!(Instant::now() < deadline, "the output never arrived");
            std::thread::sleep(Duration::from_millis(2));
            term.poll();
        }
    }

    fn selected(term: &Terminal) -> Option<String> {
        term.term.lock().selection_to_string()
    }

    fn at(current: usize, total: usize) -> Found {
        Found {
            current: Some(current),
            total,
        }
    }

    /// The rows in view that hold the selection.
    fn in_view(term: &Terminal) -> bool {
        let t = term.term.lock();
        let range = t.selection.as_ref().unwrap().to_range(&t).unwrap();
        let row = range.start.line.0 + t.grid().display_offset() as i32;
        (0..ROWS as i32).contains(&row)
    }

    #[test]
    fn steps_through_the_scrollback_in_both_directions_and_around() {
        let lines: String = (1..=40)
            .map(|i| match i {
                3 => "first Error\r\n".to_owned(),
                20 => "an error, an ERROR\r\n".to_owned(),
                _ => format!("line {i}\r\n"),
            })
            .collect();
        let (mut term, _host) = terminal(&lines);
        let mut search = Search::new("error").unwrap();
        assert_eq!(search.go(&mut term, Step::Nearest), at(3, 3));
        assert_eq!(selected(&term).as_deref(), Some("ERROR"));
        assert!(in_view(&term));
        assert_eq!(search.go(&mut term, Step::Older), at(2, 3));
        assert_eq!(selected(&term).as_deref(), Some("error"));
        assert_eq!(search.go(&mut term, Step::Older), at(1, 3));
        assert_eq!(selected(&term).as_deref(), Some("Error"));
        assert!(in_view(&term));
        assert_eq!(search.go(&mut term, Step::Older), at(3, 3));
        assert!(in_view(&term));
        assert_eq!(search.go(&mut term, Step::Newer), at(1, 3));
        assert_eq!(search.go(&mut term, Step::Newer), at(2, 3));
        // A longer text keeps its place.
        let mut longer = Search::new("error,").unwrap();
        assert_eq!(longer.go(&mut term, Step::Nearest), at(1, 1));
        assert_eq!(selected(&term).as_deref(), Some("error,"));
    }

    #[test]
    fn a_text_that_is_nowhere_moves_nothing() {
        let (mut term, _host) = terminal("one\r\ntwo\r\n");
        term.select_all();
        let before = selected(&term);
        let mut search = Search::new("three").unwrap();
        assert_eq!(search.go(&mut term, Step::Older), Found::default());
        assert_eq!(selected(&term), before);
        let mut spans = vec![Span {
            row: 0,
            from: 0,
            to: 1,
        }];
        search.visible(&term, &mut spans);
        assert!(spans.is_empty());
        assert!(Search::new("").is_none());
        assert!(Search::new("  ").is_none());
    }

    #[test]
    fn characters_with_a_meaning_in_patterns_are_plain_text() {
        let (mut term, _host) = terminal("a.b (c) [d] x*\\d\r\naxb\r\n");
        for (text, total) in [("a.b", 1), ("(c) [", 1), ("*\\d", 1), (".*", 0), ("#", 0)] {
            let mut search = Search::new(text).unwrap();
            assert_eq!(search.go(&mut term, Step::Older).total, total, "{text}");
        }
    }

    #[test]
    fn wrapped_lines_and_wide_characters_match_as_one_text() {
        // 18 columns, then a word across the edge; a wide character that does not fit the last
        // column moves to the next row.
        let text = format!("{}needle\r\n{}漢字 end\r\n", ".".repeat(17), "-".repeat(19));
        let (mut term, _host) = terminal(&text);
        let mut spans = Vec::new();
        let span = |row, from, to| Span { row, from, to };
        let mut search = Search::new("NEEDLE").unwrap();
        search.visible(&term, &mut spans);
        assert_eq!(spans, [span(0, 17, 20), span(1, 0, 3)]);
        assert_eq!(search.go(&mut term, Step::Nearest), at(1, 1));
        assert_eq!(selected(&term).as_deref(), Some("needle"));
        search.visible(&term, &mut spans);
        assert!(spans.is_empty(), "the current one is the selection");

        let mut search = Search::new("漢字").unwrap();
        search.visible(&term, &mut spans);
        assert_eq!(spans, [span(3, 0, 4)]);
        assert_eq!(search.go(&mut term, Step::Older), at(1, 1));
        assert_eq!(selected(&term).as_deref(), Some("漢字"));
        assert_eq!(search.count(&term), at(1, 1));
    }

    #[test]
    fn the_match_stays_on_its_text_while_output_arrives() {
        let (mut term, host) = terminal("find me\r\n1\r\n2\r\n3\r\n4\r\n5\r\n6\r\n");
        let mut search = Search::new("find").unwrap();
        assert_eq!(search.go(&mut term, Step::Nearest), at(1, 1));
        print(&mut term, &host, "7\r\n8\r\nfind another\r\n9\r\n");
        assert_eq!(selected(&term).as_deref(), Some("find"));
        assert!(in_view(&term), "the view must not follow the output");
        assert_eq!(search.count(&term), at(1, 2));
        assert_eq!(search.go(&mut term, Step::Newer), at(2, 2));
        assert!(in_view(&term));
    }

    /// Not a benchmark: a search must stay unnoticeable on the full scrollback of an attached
    /// shell, also in a build without optimizations.
    #[test]
    fn a_full_scrollback_is_searched_in_one_go() {
        let (mut term, host, _log) = connect();
        term.native_resize(120, 40, 8, 16);
        let line = "the quick brown fox jumps over the lazy dog, again and again until it stops ";
        let text: String = (0..11_000).map(|i| format!("{line}{i}\r\n")).collect();
        print(&mut term, &host, &text);
        let mut search = Search::new("lazy dog").unwrap();
        let start = Instant::now();
        let found = search.go(&mut term, Step::Older);
        let took = start.elapsed();
        println!("{} matches in {took:?}", found.total);
        assert!(found.total >= 10_000, "{found:?}");
        assert!(took < Duration::from_secs(3), "{took:?}");
    }
}
