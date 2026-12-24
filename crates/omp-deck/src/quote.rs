//! Selected text as part of the next message: code under its file and line numbers, changed lines
//! as a patch, everything else as a Markdown quote.
//!
//! Every piece is whole lines, so what is written before and after it stays apart from it.
use crate::chat_view::{DiffKind, parse_diff_hunk};
use deck_service::review::{About, Place, Side, note};
use std::{borrow::Cow, ops::RangeInclusive, path::Path};

/// A finished quote.
#[derive(Debug, PartialEq, Eq)]
pub struct Quoted {
    /// Ends in a line break.
    pub text: String,
    /// `src/main.rs:12-14` when all of it is from one place in one file.
    pub place: Option<String>,
}

/// One line of a diff, without its marker.
pub struct DiffLine<'a> {
    pub kind: DiffKind,
    pub old: Option<u32>,
    pub new: Option<u32>,
    pub text: &'a str,
    pub selected: bool,
}

/// Collects the pieces of a selection in reading order.
pub struct Quote<'a> {
    /// Files below it are named relative to it.
    cwd: &'a Path,
    text: String,
    /// The file named by each piece.
    places: Vec<String>,
    /// The document the prose being quoted is from; `None` while no prose is open.
    prose: Option<Option<String>>,
}

impl<'a> Quote<'a> {
    pub fn new(cwd: &'a Path) -> Self {
        Self {
            cwd,
            text: String::new(),
            places: Vec::new(),
            prose: None,
        }
    }

    /// Text to read: a message, or part of the Markdown document at `path`.
    pub fn prose(&mut self, path: Option<&str>, text: &str) {
        let text = text.trim_matches('\n');
        if text.trim().is_empty() {
            return;
        }
        let path = path.map(|path| self.name(path).into_owned());
        if self.prose.as_ref() == Some(&path) {
            self.text.push_str(">\n");
        } else {
            self.part();
            if let Some(path) = &path {
                self.heading(path.clone(), "");
            }
        }
        for line in text.split('\n') {
            self.text
                .push_str(if line.trim().is_empty() { ">" } else { "> " });
            self.text.push_str(line.trim_end());
            self.text.push('\n');
        }
        self.prose = Some(path);
    }

    /// Lines of code or output, exactly as selected. `number` gives the line of the file the
    /// n-th of them is.
    pub fn code(
        &mut self,
        path: Option<&str>,
        lang: Option<&str>,
        text: &str,
        number: impl Fn(usize) -> Option<u32>,
    ) {
        // Starting at the end of a line or ending at the start of one selects nothing of it.
        let skipped = usize::from(text.starts_with('\n'));
        let text = &text[skipped..];
        let text = text.strip_suffix('\n').unwrap_or(text);
        if text.trim().is_empty() {
            return;
        }
        let mut lines = Lines::default();
        let mut body = String::with_capacity(text.len());
        for (i, line) in text.split('\n').enumerate() {
            if i > 0 {
                body.push('\n');
            }
            if number(i + skipped).is_some_and(|n| lines.push(n)) {
                body.push_str("…\n");
            }
            body.push_str(line);
        }
        self.part();
        let extension = path.and_then(language);
        if let Some(path) = path {
            let place = lines.after(self.name(path));
            self.heading(place, "");
        }
        self.fence(
            &extension.or(lang.map(Cow::Borrowed)).unwrap_or_default(),
            &body,
        );
    }

    /// The selected lines of a diff, whole, as a patch. `lines` is all of the diff, so that every
    /// part of the patch says where it belongs on both sides.
    pub fn diff<'l>(
        &mut self,
        path: Option<&str>,
        about: &About,
        lines: impl IntoIterator<Item = DiffLine<'l>>,
    ) {
        self.noted_diff(path, |side| note(about, side, Place::Exact), lines);
    }

    /// Like [`Quote::diff`] for changes git does not know. `note` follows the line numbers of
    /// lines on a side.
    pub fn noted_diff<'l>(
        &mut self,
        path: Option<&str>,
        note: impl FnOnce(Side) -> String,
        lines: impl IntoIterator<Item = DiffLine<'l>>,
    ) {
        let mut body = String::new();
        let mut part: Option<Part> = None;
        // The numbers the next line has on either side.
        let (mut old, mut new) = (1, 1);
        let (mut before, mut after) = (Lines::default(), Lines::default());
        for line in lines {
            let (on_old, on_new, marker) = match line.kind {
                DiffKind::Add => (false, true, '+'),
                DiffKind::Del => (true, false, '-'),
                DiffKind::Ctx => (true, true, ' '),
                DiffKind::NoEol => {
                    if line.selected && part.is_some() {
                        body.push_str(line.text);
                        body.push('\n');
                    }
                    continue;
                }
                DiffKind::Hunk | DiffKind::Meta => {
                    Part::end(&mut part, &mut body);
                    if let Some((from, olds, to, news)) = parse_diff_hunk(line.text) {
                        // A side without lines is named by the line before it.
                        old = from + u32::from(olds == 0);
                        new = to + u32::from(news == 0);
                    }
                    continue;
                }
            };
            old = line.old.unwrap_or(old);
            new = line.new.unwrap_or(new);
            if line.selected {
                let part = part.get_or_insert(Part {
                    at: body.len(),
                    old: (old, 0),
                    new: (new, 0),
                    numbered: line.old.or(line.new).is_some(),
                });
                part.old.1 += u32::from(on_old);
                part.new.1 += u32::from(on_new);
                if let Some(n) = line.old.filter(|_| on_old) {
                    before.push(n);
                }
                if let Some(n) = line.new.filter(|_| on_new) {
                    after.push(n);
                }
                body.push(marker);
                body.push_str(line.text);
                body.push('\n');
            } else {
                Part::end(&mut part, &mut body);
            }
            old += u32::from(on_old);
            new += u32::from(on_new);
        }
        Part::end(&mut part, &mut body);
        if body.is_empty() {
            return;
        }
        self.part();
        if let Some(path) = path {
            let removed = after.0.is_empty() && !before.0.is_empty();
            let (lines, side) = if removed {
                (before, Side::Old)
            } else {
                (after, Side::New)
            };
            let place = lines.after(self.name(path));
            self.heading(place, &note(side));
        }
        body.pop();
        self.fence("diff", &body);
    }

    /// `None` when nothing was selected.
    pub fn finish(mut self) -> Option<Quoted> {
        let place = (self.places.len() == 1).then(|| self.places.remove(0));
        (!self.text.is_empty()).then_some(Quoted {
            text: self.text,
            place,
        })
    }

    /// Starts a piece of its own.
    fn part(&mut self) {
        self.prose = None;
        if !self.text.is_empty() {
            self.text.push('\n');
        }
    }

    /// The path as an agent working in `cwd` finds it.
    fn name<'p>(&self, path: &'p str) -> Cow<'p, str> {
        Path::new(path)
            .strip_prefix(self.cwd)
            .ok()
            .filter(|rest| !rest.as_os_str().is_empty())
            .map_or(Cow::Borrowed(path), Path::to_string_lossy)
    }

    /// Code quotes keep a message that starts with an absolute path from reading as a command.
    fn heading(&mut self, place: String, note: &str) {
        let ticks = "`".repeat(longest_run(&place) + 1);
        self.text.push_str(&ticks);
        self.text.push_str(&place);
        self.text.push_str(&ticks);
        self.text.push_str(note);
        self.text.push('\n');
        self.places.push(place);
    }

    fn fence(&mut self, lang: &str, body: &str) {
        fence(&mut self.text, lang, body);
    }
}

/// Adds `body` in a fence it cannot close.
pub(crate) fn fence(text: &mut String, lang: &str, body: &str) {
    let ticks = "`".repeat((longest_run(body) + 1).max(3));
    for part in [&*ticks, lang, "\n", body, "\n", &ticks, "\n"] {
        text.push_str(part);
    }
}

/// One contiguous stretch of a patch: where its header goes, and (first line, count) per side.
struct Part {
    at: usize,
    old: (u32, u32),
    new: (u32, u32),
    numbered: bool,
}

impl Part {
    /// Closes the open stretch of `body`, if any, with the header git would give it.
    fn end(open: &mut Option<Self>, body: &mut String) {
        let Some(part) = open.take() else { return };
        // A side without lines is named by the line before it.
        let side = |(first, count): (u32, u32)| {
            let first = if count == 0 {
                first.saturating_sub(1)
            } else {
                first
            };
            format!("{first},{count}")
        };
        if part.numbered {
            let header = format!("@@ -{} +{} @@\n", side(part.old), side(part.new));
            body.insert_str(part.at, &header);
        } else if part.at > 0 {
            body.insert_str(part.at, "@@ … @@\n");
        }
    }
}

/// Line numbers as ranges.
#[derive(Default)]
struct Lines(Vec<RangeInclusive<u32>>);

impl Lines {
    /// Whether lines are missing between `n` and the one before it.
    fn push(&mut self, n: u32) -> bool {
        match self.0.last_mut() {
            Some(last) if last.end().checked_add(1) == Some(n) => {
                *last = *last.start()..=n;
                false
            }
            last => {
                let gap = last.is_some();
                self.0.push(n..=n);
                gap
            }
        }
    }

    /// `path:12-14, 20`, or the path alone without numbers.
    fn after(&self, path: Cow<'_, str>) -> String {
        let mut out = path.into_owned();
        for (i, lines) in self.0.iter().enumerate() {
            out.push_str(if i == 0 { ":" } else { ", " });
            out.push_str(&lines.start().to_string());
            if lines.start() != lines.end() {
                out.push('-');
                out.push_str(&lines.end().to_string());
            }
        }
        out
    }
}

/// The language of a fence from the file's extension.
fn language(path: &str) -> Option<Cow<'static, str>> {
    let extension = Path::new(path).extension()?.to_str()?;
    extension
        .bytes()
        .all(|b| b.is_ascii_alphanumeric())
        .then(|| Cow::Owned(extension.to_ascii_lowercase()))
}

/// How many backticks in a row `text` has at most.
fn longest_run(text: &str) -> usize {
    text.split(|c| c != '`').map(str::len).max().unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quote(fill: impl FnOnce(&mut Quote)) -> Option<Quoted> {
        let mut quote = Quote::new(Path::new("/work/app"));
        fill(&mut quote);
        quote.finish()
    }

    fn text(fill: impl FnOnce(&mut Quote)) -> String {
        quote(fill).unwrap().text
    }

    /// The hunk of a file whose line 11 became two lines and whose line 14 went away.
    fn patch(selected: &[usize]) -> Vec<DiffLine<'static>> {
        use DiffKind::*;
        [
            (Hunk, None, None, "@@ -10,5 +20,5 @@"),
            (Ctx, Some(10), Some(20), "ten"),
            (Del, Some(11), None, "eleven"),
            (Add, None, Some(21), "one"),
            (Add, None, Some(22), "two"),
            (Ctx, Some(12), Some(23), "twelve"),
            (Ctx, Some(13), Some(24), "thirteen"),
            (Del, Some(14), None, "fourteen"),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, (kind, old, new, text))| DiffLine {
            kind,
            old,
            new,
            text,
            selected: selected.contains(&i),
        })
        .collect()
    }

    #[test]
    fn code_names_the_file_and_lines_it_is_from() {
        for (path, picked, first, want) in [
            // A selection may start and end inside a line.
            (
                "src/main.rs",
                "et a;\nlet b",
                12,
                "`src/main.rs:12-13`\n```rs\net a;\nlet b\n```\n",
            ),
            // Ending at the start of a line does not select it, nor does starting at the end of one.
            (
                "src/main.rs",
                "let a;\n",
                12,
                "`src/main.rs:12`\n```rs\nlet a;\n```\n",
            ),
            (
                "src/main.rs",
                "\nlet b;",
                12,
                "`src/main.rs:13`\n```rs\nlet b;\n```\n",
            ),
            // Below the session's folder a file is named from there, elsewhere in full, and never
            // as the first characters of a message: that would be a command.
            ("/work/app/a b.TS", "x", 1, "`a b.TS:1`\n```ts\nx\n```\n"),
            ("/etc/hosts", "x", 7, "`/etc/hosts:7`\n```\nx\n```\n"),
            (
                "/work/application/x.c++",
                "x",
                7,
                "`/work/application/x.c++:7`\n```\nx\n```\n",
            ),
        ] {
            let quoted =
                quote(|q| q.code(Some(path), None, picked, |i| Some(first + i as u32))).unwrap();
            assert_eq!(quoted.text, want);
            assert_eq!(quoted.place.as_deref(), want.split('`').nth(1));
        }
    }

    #[test]
    fn a_fence_holds_whatever_was_selected() {
        assert_eq!(
            text(|q| q.code(None, Some("sh"), "a\n````\nb", |_| None)),
            "`````sh\na\n````\nb\n`````\n"
        );
        assert_eq!(
            quote(|q| q.code(Some("a.rs"), None, "\n  \n", |_| None)),
            None
        );
    }

    #[test]
    fn lines_that_do_not_follow_each_other_show_the_gap() {
        let numbers = [3, 4, 9, 11, 12];
        assert_eq!(
            text(|q| q.code(Some("a.py"), None, "a\nb\nc\nd\ne", |i| Some(numbers[i]))),
            "`a.py:3-4, 9, 11-12`\n```py\na\nb\n…\nc\n…\nd\ne\n```\n"
        );
    }

    #[test]
    fn a_patch_states_its_place_on_both_sides() {
        for (selected, want) in [
            (
                &[1, 2, 3, 4][..],
                "`a.rs:20-22`\n```diff\n@@ -10,2 +20,3 @@\n ten\n-eleven\n+one\n+two\n```\n",
            ),
            // Added lines alone: the old side is named by the line before them.
            (&[4], "`a.rs:22`\n```diff\n@@ -11,0 +22,1 @@\n+two\n```\n"),
            (
                &[7],
                "`a.rs:14` (removed)\n```diff\n@@ -14,1 +24,0 @@\n-fourteen\n```\n",
            ),
            (
                &[1, 5, 6],
                "`a.rs:20, 23-24`\n```diff\n@@ -10,1 +20,1 @@\n ten\n@@ -12,2 +23,2 @@\n twelve\n thirteen\n```\n",
            ),
        ] {
            assert_eq!(
                text(|q| q.diff(Some("/work/app/a.rs"), &About::Uncommitted, patch(selected))),
                want
            );
        }
        // The same without context to count from: the hunk's header says where it starts.
        let bare = [
            (DiffKind::Hunk, None, "@@ -40,0 +51,1 @@"),
            (DiffKind::Add, Some(51), "new"),
        ]
        .map(|(kind, new, text)| DiffLine {
            kind,
            old: None,
            new,
            text,
            selected: true,
        });
        assert_eq!(
            text(|q| q.diff(Some("a.rs"), &About::Uncommitted, bare)),
            "`a.rs:51`\n```diff\n@@ -40,0 +51,1 @@\n+new\n```\n"
        );
        // The header of a hunk alone is nothing to quote.
        assert_eq!(
            quote(|q| q.diff(Some("a.rs"), &About::Uncommitted, patch(&[0]))),
            None
        );
    }

    #[test]
    fn a_patch_of_a_commit_names_it() {
        let about = About::Commit {
            id: "abc".into(),
            short: "abc1234".into(),
            subject: "Fix it".into(),
        };
        let quoted = text(|q| q.diff(Some("a.rs"), &about, patch(&[7])));
        assert!(
            quoted.starts_with("`a.rs:14` (removed in commit abc1234 “Fix it”)\n```diff\n"),
            "{quoted}"
        );
    }

    #[test]
    fn a_diff_without_numbers_still_shows_what_is_left_out() {
        let lines = patch(&[1, 4]).into_iter().map(|line| DiffLine {
            old: None,
            new: None,
            ..line
        });
        assert_eq!(
            text(|q| q.diff(Some("a.rs"), &About::Uncommitted, lines)),
            "`a.rs`\n```diff\n ten\n@@ … @@\n+two\n```\n"
        );
    }

    #[test]
    fn pieces_stay_apart_and_prose_reads_on() {
        let quoted = quote(|q| {
            q.prose(None, "First.\n\n  Second.\n");
            q.prose(None, "Third.");
            q.code(None, None, "out", |_| None);
            q.prose(Some("/work/app/README.md"), "Title");
            q.prose(Some("/work/app/README.md"), "Body");
        })
        .unwrap();
        assert_eq!(
            quoted.text,
            "> First.\n>\n>   Second.\n>\n> Third.\n\n```\nout\n```\n\n`README.md`\n> Title\n>\n> Body\n"
        );
        assert_eq!(quoted.place.as_deref(), Some("README.md"));
    }
}
