//! Parses TSP terminal output: SGR styles, OSC 8 links and overwritten text.

use std::str::Chars;

use serde_json::Value;

use super::snap::SNode;
use super::text;

const AUTO_LINES: usize = 12;

/// A colour as the program asked for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Col {
    /// 0–7 base, 8–15 bright, 16–231 cube, 232–255 greys.
    Idx(u8),
    Rgb(u8, u8, u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Style {
    fg: Option<Col>,
    bg: Option<Col>,
    bold: bool,
    dim: bool,
    italic: bool,
    underline: bool,
    reverse: bool,
    strike: bool,
}

#[derive(Debug, Clone, Copy)]
struct Cell {
    ch: char,
    style: Style,
    /// 0 = none, else index into `Doc::urls` plus one.
    link: u32,
}

/// A stretch of text in one style.
#[derive(Debug, Clone)]
struct Run {
    text: String,
    style: Style,
    link: u32,
}

/// Parsed output: lines of runs and the hyperlink targets they refer to.
#[derive(Debug, Clone, Default)]
struct Doc {
    lines: Vec<Vec<Run>>,
    urls: Vec<String>,
}

#[derive(Default)]
struct Parser {
    cells: Vec<Cell>,
    col: usize,
    style: Style,
    link: u32,
    doc: Doc,
}

impl Parser {
    fn put(&mut self, ch: char) {
        while self.cells.len() < self.col {
            self.cells.push(Cell {
                ch: ' ',
                style: Style::default(),
                link: 0,
            });
        }
        let cell = Cell {
            ch,
            style: self.style,
            link: self.link,
        };
        if self.col < self.cells.len() {
            self.cells[self.col] = cell;
        } else {
            self.cells.push(cell);
        }
        self.col += 1;
    }

    /// Ends the current line: its cells become runs.
    fn flush(&mut self) {
        let mut runs: Vec<Run> = Vec::new();
        for c in self.cells.drain(..) {
            match runs.last_mut() {
                Some(r) if r.style == c.style && r.link == c.link => r.text.push(c.ch),
                _ => runs.push(Run {
                    text: c.ch.to_string(),
                    style: c.style,
                    link: c.link,
                }),
            }
        }
        self.doc.lines.push(runs);
        self.col = 0;
    }

    fn escape(&mut self, it: &mut Chars) {
        match it.clone().next() {
            Some('[') => {
                it.next();
                self.csi(it);
            }
            Some(']') => {
                it.next();
                self.osc(it);
            }
            // DCS, SOS, PM, APC: a string up to its terminator.
            Some('P' | 'X' | '^' | '_') => {
                it.next();
                skip_string(it);
            }
            // nF: intermediates, then one final byte (`ESC ( B`).
            Some(c) if ('\u{20}'..='\u{2f}').contains(&c) => {
                while matches!(it.clone().next(), Some(c) if ('\u{20}'..='\u{2f}').contains(&c)) {
                    it.next();
                }
                if matches!(it.clone().next(), Some(c) if ('\u{30}'..='\u{7e}').contains(&c)) {
                    it.next();
                }
            }
            Some(c) if ('\u{30}'..='\u{7e}').contains(&c) => {
                it.next();
            }
            _ => {}
        }
    }

    fn csi(&mut self, it: &mut Chars) {
        let mut params = String::new();
        let fin = loop {
            match it.clone().next() {
                Some(c) if ('\u{20}'..='\u{3f}').contains(&c) => {
                    params.push(c);
                    it.next();
                }
                Some(c) if ('\u{40}'..='\u{7e}').contains(&c) => {
                    it.next();
                    break Some(c);
                }
                _ => break None,
            }
        };
        match fin {
            Some('m')
                if params
                    .chars()
                    .all(|c| c.is_ascii_digit() || c == ';' || c == ':') =>
            {
                self.sgr(&params);
            }
            // Erase in line: what `\r` progress bars use to clear their tail.
            Some('K') if params.chars().all(|c| c.is_ascii_digit()) => match num(&params) {
                0 => self.cells.truncate(self.col),
                1 => {
                    for c in self.cells.iter_mut().take(self.col) {
                        *c = Cell {
                            ch: ' ',
                            style: Style::default(),
                            link: 0,
                        };
                    }
                }
                2 => self.cells.clear(),
                _ => {}
            },
            _ => {}
        }
    }

    fn osc(&mut self, it: &mut Chars) {
        let mut payload = String::new();
        loop {
            let mut look = it.clone();
            match look.next() {
                None => return,
                Some('\u{7}' | '\u{9c}') => {
                    *it = look;
                    break;
                }
                Some('\u{1b}') => {
                    if look.clone().next() == Some('\\') {
                        look.next();
                        *it = look;
                        break;
                    }
                    // A new sequence starts: this one was cut off.
                    return;
                }
                Some(c) => {
                    *it = look;
                    payload.push(c);
                    if payload.len() > 4096 {
                        return;
                    }
                }
            }
        }
        if let Some(rest) = payload.strip_prefix("8;")
            && let Some((_, url)) = rest.split_once(';')
        {
            self.link = if url.is_empty() {
                0
            } else {
                match self.doc.urls.iter().position(|u| u == url) {
                    Some(i) => i as u32 + 1,
                    None => {
                        self.doc.urls.push(url.to_owned());
                        self.doc.urls.len() as u32
                    }
                }
            };
        }
    }

    fn sgr(&mut self, params: &str) {
        if params.is_empty() {
            self.style = Style::default();
            return;
        }
        let groups: Vec<&str> = params.split(';').collect();
        let mut i = 0;
        while i < groups.len() {
            let g = groups[i];
            i += 1;
            let mut sub = g.split(':');
            let head = num(sub.next().unwrap_or_default());
            let s = &mut self.style;
            match head {
                0 => *s = Style::default(),
                1 => s.bold = true,
                2 => s.dim = true,
                3 => s.italic = true,
                4 => s.underline = sub.next().map(num) != Some(0),
                7 => s.reverse = true,
                9 => s.strike = true,
                21 => s.underline = true,
                22 => {
                    s.bold = false;
                    s.dim = false;
                }
                23 => s.italic = false,
                24 => s.underline = false,
                27 => s.reverse = false,
                29 => s.strike = false,
                30..=37 => s.fg = Some(Col::Idx((head - 30) as u8)),
                39 => s.fg = None,
                40..=47 => s.bg = Some(Col::Idx((head - 40) as u8)),
                49 => s.bg = None,
                90..=97 => s.fg = Some(Col::Idx((head - 90) as u8 + 8)),
                100..=107 => s.bg = Some(Col::Idx((head - 100) as u8 + 8)),
                38 | 48 => {
                    let (col, used) = if g.contains(':') {
                        let parts: Vec<u32> = g.split(':').map(num).collect();
                        (colon_colour(&parts), 0)
                    } else {
                        semicolon_colour(&groups[i..])
                    };
                    i += used;
                    if let Some(c) = col {
                        if head == 38 {
                            s.fg = Some(c);
                        } else {
                            s.bg = Some(c);
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

fn num(s: &str) -> u32 {
    s.parse().unwrap_or(0)
}

/// `38;5;n` / `38;2;r;g;b` after the 38/48: the colour and how many groups it used.
fn semicolon_colour(rest: &[&str]) -> (Option<Col>, usize) {
    match rest.first().map(|s| num(s)) {
        Some(5) => (rest.get(1).map(|s| Col::Idx(num(s).min(255) as u8)), 2),
        Some(2) if rest.len() >= 4 => (
            Some(Col::Rgb(
                num(rest[1]).min(255) as u8,
                num(rest[2]).min(255) as u8,
                num(rest[3]).min(255) as u8,
            )),
            4,
        ),
        Some(2) => (None, rest.len()),
        _ => (None, 0),
    }
}

/// `38:5:n` / `38:2:r:g:b` / `38:2::r:g:b` (colour space slot) in one group.
fn colon_colour(parts: &[u32]) -> Option<Col> {
    match parts.get(1) {
        Some(5) => parts.get(2).map(|n| Col::Idx((*n).min(255) as u8)),
        Some(2) if parts.len() >= 5 => {
            let t = &parts[parts.len() - 3..];
            Some(Col::Rgb(
                t[0].min(255) as u8,
                t[1].min(255) as u8,
                t[2].min(255) as u8,
            ))
        }
        _ => None,
    }
}

fn skip_string(it: &mut Chars) {
    loop {
        let mut look = it.clone();
        match look.next() {
            None => return,
            Some('\u{7}' | '\u{9c}') => {
                *it = look;
                return;
            }
            Some('\u{1b}') => {
                if look.clone().next() == Some('\\') {
                    look.next();
                    *it = look;
                }
                return;
            }
            Some(_) => *it = look,
        }
    }
}

fn parse_lines(mut prefix: &str, text: &str, mut line: impl FnMut(&mut Doc)) -> Doc {
    let mut p = Parser::default();
    // A folded tail inherits styles and open links, but never needs cells for
    // earlier lines. Skip printable text without decoding or allocating it.
    while let Some((_, rest)) = prefix.split_once('\x1b') {
        let mut chars = rest.chars();
        p.escape(&mut chars);
        prefix = chars.as_str();
    }
    let mut it = text.chars();
    while let Some(c) = it.next() {
        match c {
            '\u{1b}' => p.escape(&mut it),
            '\n' => {
                p.flush();
                line(&mut p.doc);
            }
            '\r' => p.col = 0,
            '\u{8}' => p.col = p.col.saturating_sub(1),
            '\t' => {
                for _ in 0..4 {
                    p.put(' ');
                }
            }
            c if c.is_control() => {}
            c => p.put(c),
        }
    }
    if !p.cells.is_empty() {
        p.flush();
        line(&mut p.doc);
    }
    p.doc
}

/// A resolved span in the native reader, with resolved colours and a hyperlink target.
pub struct AnsiRun<'a> {
    pub text: &'a str,
    pub fg: Option<[u8; 3]>,
    pub bg: Option<[u8; 3]>,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub href: Option<&'a str>,
}

/// Stream completed lines, preserving SGR and OSC state across line boundaries.
/// The caller picks the visible window; whole-output copy must not truncate.
pub fn ansi_runs(
    prefix: &str,
    text: &str,
    colors: [[u8; 3]; 16],
    mut emit: impl FnMut(Option<AnsiRun<'_>>),
) {
    let pal = Pal {
        c: colors,
        default: colors[7],
        strong: colors[15],
        card: colors[0],
        link: colors[4],
    };
    let mut first = true;
    parse_lines(prefix, &text::clean(text), |doc| {
        if !first {
            emit(None);
        }
        first = false;
        for run in doc.lines.pop().into_iter().flatten() {
            let st = run.style;
            let href = run
                .link
                .checked_sub(1)
                .and_then(|i| doc.urls.get(i as usize))
                .map(String::as_str);
            let (fg, bg) = pal.resolve(&st, href.is_some());
            emit(Some(AnsiRun {
                text: &run.text,
                fg: (st.fg.is_some() || st.bold || st.dim || st.reverse || href.is_some())
                    .then_some(fg),
                bg,
                bold: st.bold,
                italic: st.italic,
                underline: st.underline,
                strike: st.strike,
                href,
            }));
        }
    });
}

// ---- colours --------------------------------------------------------------------------------

struct Pal {
    c: [[u8; 3]; 16],
    strong: [u8; 3],
    default: [u8; 3],
    card: [u8; 3],
    link: [u8; 3],
}

impl Pal {
    fn xterm(&self, i: u8) -> [u8; 3] {
        match i {
            0..=15 => self.c[usize::from(i)],
            16..=231 => {
                let n = i - 16;
                let level = |v: u8| if v == 0 { 0 } else { 55 + 40 * v };
                [level(n / 36), level((n / 6) % 6), level(n % 6)]
            }
            _ => {
                let g = 8 + 10 * (i - 232);
                [g; 3]
            }
        }
    }

    fn colour(&self, c: Col, bold: bool) -> [u8; 3] {
        match c {
            Col::Idx(i) if bold && i < 8 => self.xterm(i + 8),
            Col::Idx(i) => self.xterm(i),
            Col::Rgb(r, g, b) => [r, g, b],
        }
    }

    /// Foreground and (optional) background of a style.
    fn resolve(&self, st: &Style, linked: bool) -> ([u8; 3], Option<[u8; 3]>) {
        let mut fg = match st.fg {
            Some(c) => self.colour(c, st.bold),
            None if linked => self.link,
            None if st.bold => self.strong,
            None => self.default,
        };
        let mut bg = st.bg.map(|c| self.colour(c, false));
        if st.reverse {
            let f = fg;
            fg = bg.unwrap_or(self.card);
            bg = Some(f);
        }
        if st.dim {
            let bg = bg.unwrap_or(self.card);
            fg = std::array::from_fn(|i| (u16::from(fg[i]) + u16::from(bg[i])).div_ceil(2) as u8);
        }
        (fg, bg)
    }
}

/// A node's preview clamp.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Preview {
    pub lines: usize,
    /// Keep the end (output that follows), not the start.
    pub tail: bool,
}

fn pos_usize(v: &Value) -> Option<usize> {
    v.as_f64().filter(|x| *x >= 1.0).map(|x| x as usize)
}

/// The plain `lines` / `tail` count props: a clamp that holds whatever the enclosing fold does.
fn fixed_preview(n: &SNode) -> Option<Preview> {
    if let Some(l) = n.get("tail").and_then(pos_usize) {
        return Some(Preview {
            lines: l,
            tail: true,
        });
    }
    n.get("lines").and_then(pos_usize).map(|l| Preview {
        lines: l,
        tail: false,
    })
}

/// The clamp `n` has only while its disclosure is folded: its `preview` prop (`{lines}`,
/// `{tail}` or `"auto"`), unless a plain count prop clamps it anyway.
pub fn fold_preview(n: &SNode) -> Option<Preview> {
    if fixed_preview(n).is_some() {
        return None;
    }
    let follow = n.flag("follow");
    match n.get("preview")? {
        Value::String(s) if s == "auto" => Some(Preview {
            lines: AUTO_LINES,
            tail: follow,
        }),
        Value::Object(o) => Some(if let Some(l) = o.get("tail").and_then(pos_usize) {
            Preview {
                lines: l,
                tail: true,
            }
        } else {
            Preview {
                lines: o.get("lines").and_then(pos_usize).unwrap_or(AUTO_LINES),
                tail: follow,
            }
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PALETTE: [[u8; 3]; 16] = [
        [10; 3],
        [180, 10, 10],
        [10, 120, 10],
        [120, 120, 10],
        [10, 10, 180],
        [180, 10, 180],
        [10, 120, 120],
        [200; 3],
        [100; 3],
        [255, 60, 60],
        [60, 255, 60],
        [255, 255, 60],
        [60, 60, 255],
        [255, 60, 255],
        [60, 255, 255],
        [250; 3],
    ];

    fn plain(text: &str) -> String {
        let mut out = String::new();
        ansi_runs("", text, PALETTE, |run| match run {
            Some(run) => out.push_str(run.text),
            None => out.push('\n'),
        });
        out
    }

    #[test]
    fn overwrites_and_erase_update_copied_text() {
        assert_eq!(plain("abcdef\rXY"), "XYcdef");
        assert_eq!(plain("downloading\r\x1b[Kdone"), "done");
        assert_eq!(plain("a\r\n\nb\tx\u{f121}\n"), "a\n\nb    x");
        assert_eq!(plain("a\x1bPignored\x1b\\b"), "ab");
    }

    #[test]
    fn a_folded_tail_inherits_style_and_links_without_the_prefix_text() {
        let mut runs = Vec::new();
        ansi_runs(
            "\x1b[1;32mhidden\x1b]8;;https://example.invalid\x07\n",
            "tail\x1b]8;;\x07\x1b[0m!",
            PALETTE,
            |run| {
                let run = run.expect("one line");
                runs.push((
                    run.text.to_owned(),
                    run.fg,
                    run.bold,
                    run.href.map(str::to_owned),
                ));
            },
        );
        assert_eq!(
            runs,
            [
                (
                    "tail".into(),
                    Some(PALETTE[10]),
                    true,
                    Some("https://example.invalid".into())
                ),
                ("!".into(), None, false, None),
            ]
        );
    }

    #[test]
    fn colors_and_attributes_survive_reverse_dim_and_reset() {
        let mut runs = Vec::new();
        ansi_runs(
            "",
            "\x1b[38;5;59;48;2;20;40;60;7;2;3;4;9mX\x1b[0mY",
            PALETTE,
            |run| {
                let run = run.expect("one line");
                runs.push((run.fg, run.bg, run.italic, run.underline, run.strike));
            },
        );
        assert_eq!(
            runs,
            [
                (Some([58, 68, 78]), Some([95; 3]), true, true, true),
                (None, None, false, false, false),
            ]
        );
    }
}
