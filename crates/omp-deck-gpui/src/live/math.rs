//! LaTeX math and color commands in Markdown prose, drawn as Unicode text. Delimiters follow omp's
//! own rules, so a price or a shell variable is never taken for math.
use super::{text::Highlights, *};
use std::{ops::Range, str::FromStr};

mod symbols;
use symbols::{COMMANDS, FRACTIONS, SUBSCRIPTS, SUPERSCRIPTS};

/// The farthest a span may reach past its opener. Longer is a stray delimiter.
const MAX_SPAN: usize = 8 * 1024;
const MAX_DEPTH: usize = 48;

pub(super) struct Span {
    /// Delimiters or command included.
    pub range: Range<usize>,
    body: Range<usize>,
    /// Color commands around ordinary prose, not math.
    prose: bool,
    pub display: bool,
}

/// Whether `source` could hold math at all.
pub(super) fn possible(source: &str) -> bool {
    source.contains('$')
        || ["\\(", "\\[", "\\begin{", "color{", "color[", "box{", "box["]
            .iter()
            .any(|mark| source.contains(mark))
}

/// The first span that opens in `text` and closes by `limit`, the end of its paragraph or cell.
pub(super) fn next(source: &str, text: Range<usize>, limit: usize) -> Option<Span> {
    let bytes = source.as_bytes();
    let mut at = text.start;
    while at < text.end {
        let (open, close, display) = match bytes[at] {
            b'$' if bytes.get(at + 1) == Some(&b'$') => (2, "$$", true),
            b'$' => (1, "$", false),
            b'\\' if bytes.get(at + 1) == Some(&b'(') => (2, "\\)", false),
            b'\\' if bytes.get(at + 1) == Some(&b'[') => (2, "\\]", true),
            b'\\' => (0, "", false),
            _ => {
                at += 1;
                continue;
            }
        };
        let end = source.floor_char_boundary(limit.min(at + MAX_SPAN));
        if escaped(bytes, at) {
            at += 1;
            continue;
        }
        let span = match (open, close) {
            (0, _) => command(source, at, end),
            (1, _) => dollar(bytes, at, end).map(|close| at + 1..close),
            _ => closer(source, close, at + open..end).map(|close| at + open..close),
        }
        .and_then(|body| {
            let math = open != 0;
            let inner = &source[body.clone()];
            if math
                && (inner.contains('`')
                    || close.starts_with('$') && (inner.trim().is_empty() || words(inner)))
                || blank_line(inner)
            {
                return None;
            }
            let prose = !math && !inner.starts_with("\\begin");
            Some(Span {
                range: at..body.end + close.len(),
                body,
                prose,
                display: display || !math && !prose,
            })
        });
        if span.is_some() {
            return span;
        }
        at += open.max(1);
    }
    None
}

/// A display block at `at` whose delimiters stand alone on their lines. Blank lines do not end it.
pub(super) fn block(source: &str, at: usize) -> Option<Span> {
    let rest = &source[at..source.floor_char_boundary((at + MAX_SPAN).min(source.len()))];
    let mut lines = rest.split_inclusive('\n');
    let first = lines.next()?;
    let close = match first.trim() {
        "$$" => "$$",
        "\\[" => "\\]",
        _ => return None,
    };
    let start = at + first.len();
    let mut end = start;
    for line in lines {
        if line.trim() == close {
            return (!source[start..end].trim().is_empty()).then(|| Span {
                range: at..end + line.trim_end().len(),
                body: start..end,
                prose: false,
                display: true,
            });
        }
        end += line.len();
    }
    None
}

fn escaped(bytes: &[u8], at: usize) -> bool {
    bytes[..at]
        .iter()
        .rev()
        .take_while(|b| **b == b'\\')
        .count()
        % 2
        == 1
}

fn closer(source: &str, close: &str, body: Range<usize>) -> Option<usize> {
    source[body.clone()]
        .match_indices(close)
        .map(|(i, _)| body.start + i)
        .find(|at| !escaped(&source.as_bytes()[body.start..], at - body.start))
}

/// Pandoc's guards against prices, plus omp's against `${a}-${b}`.
fn dollar(bytes: &[u8], open: usize, end: usize) -> Option<usize> {
    if matches!(
        bytes.get(open + 1),
        None | Some(b' ' | b'\t' | b'\r' | b'\n' | b'$')
    ) {
        return None;
    }
    let mut at = open + 1;
    while at < end {
        match bytes[at] {
            b'\\' => at += 1,
            b'\n' => return None,
            b'$' if matches!(bytes[at - 1], b' ' | b'\t') => return None,
            b'$' => match bytes.get(at + 1) {
                Some(b'0'..=b'9') => {}
                Some(b'{') => return None,
                _ => return Some(at),
            },
            _ => {}
        }
        at += 1;
    }
    None
}

/// Two words side by side and no command: prose that mentions the delimiter.
fn words(body: &str) -> bool {
    if body.contains('\\') {
        return false;
    }
    let mut before = false;
    for token in body.split_whitespace() {
        let core = token.trim_matches(|c: char| c.is_ascii_punctuation());
        let word = core.chars().count() > 1 && core.chars().all(char::is_alphabetic);
        if before && word {
            return true;
        }
        before = word;
    }
    false
}

fn blank_line(body: &str) -> bool {
    let mut lines = body.split('\n').skip(1).peekable();
    while let Some(line) = lines.next() {
        if line.trim().is_empty() && lines.peek().is_some() {
            return true;
        }
    }
    false
}

/// A color command, or a math environment without delimiters, as one body.
fn command(source: &str, at: usize, end: usize) -> Option<Range<usize>> {
    let rest = &source[at..end];
    if let Some(name) = rest.strip_prefix("\\begin{") {
        let name = &name[..name.find('}')?];
        let base = name.strip_suffix('*').unwrap_or(name);
        if !(grid(base).is_some()
            || matches!(
                base,
                "align" | "aligned" | "alignat" | "equation" | "gather" | "gathered" | "split"
            ))
        {
            return None;
        }
        let close = format!("\\end{{{name}}}");
        return Some(at..at + rest.find(&close)? + close.len());
    }
    let (name, colors) = [
        ("\\textcolor", 1),
        ("\\colorbox", 1),
        ("\\fcolorbox", 2),
        ("\\color", 1),
    ]
    .into_iter()
    .find(|(name, _)| {
        rest.strip_prefix(name)
            .is_some_and(|r| r.starts_with(['{', '[']))
    })?;
    let mut p = Parser::new(rest);
    p.at = name.len();
    for _ in 0..colors {
        p.color()?;
    }
    (p.peek() == Some('{')).then_some(())?;
    p.raw()?;
    Some(at..at + p.at)
}

/// Append `span` as text. `block` puts it on lines of its own; `quoted` and `cell` undo the
/// Markdown markers its source still carries.
pub(super) fn project(
    source: &str,
    span: &Span,
    block: bool,
    quoted: bool,
    cell: bool,
    out: &mut String,
    spans: &mut Highlights,
) {
    let mut body = std::borrow::Cow::Borrowed(&source[span.body.clone()]);
    if quoted && body.contains('\n') {
        body = body
            .split('\n')
            .enumerate()
            .map(|(i, line)| {
                if i == 0 {
                    line
                } else {
                    line.trim_start_matches([' ', '>'])
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
            .into();
    }
    if cell && body.contains("\\|") {
        body = body.replace("\\|", "|").into();
    }
    let mut p = Parser::new(&body);
    p.prose = span.prose;
    p.lines = block;
    let mut run = Run::default();
    loop {
        p.sequence(Stop::End, &mut run);
        // A stray closer stays as text.
        let Some(c) = p.peek() else { break };
        p.at += c.len_utf8();
        run.text.push(c);
    }
    if !span.prose {
        run = run.trimmed();
    }
    if block {
        run = run.indented();
    }
    run.finish(out, spans);
}

#[derive(Clone, Copy, Default, PartialEq)]
struct Paint {
    bold: Option<bool>,
    italic: Option<bool>,
    fg: Option<[u8; 3]>,
    bg: Option<[u8; 3]>,
    /// The frame of an `\fcolorbox`.
    edge: Option<[u8; 3]>,
}

impl Paint {
    /// `self` where `inner` says nothing.
    fn under(self, inner: Self) -> Self {
        Self {
            bold: inner.bold.or(self.bold),
            italic: inner.italic.or(self.italic),
            fg: inner.fg.or(self.fg),
            bg: inner.bg.or(self.bg),
            edge: inner.edge.or(self.edge),
        }
    }

    fn style(self) -> HighlightStyle {
        let color = match (self.fg, self.bg) {
            (Some(fg), None) => Some(legible(fg)),
            (Some(fg), Some(_)) => Some(solid(fg)),
            (None, Some(bg)) => Some(solid(if luminance(bg) > 0.18 {
                [0; 3]
            } else {
                [255; 3]
            })),
            (None, None) => None,
        };
        HighlightStyle {
            color: color.map(Into::into),
            background_color: self.bg.map(|bg| solid(bg).into()),
            font_weight: (self.bold == Some(true)).then_some(FontWeight::BOLD),
            font_style: (self.italic == Some(true)).then_some(FontStyle::Italic),
            underline: self.edge.map(|edge| UnderlineStyle {
                thickness: px(2.),
                color: Some(solid(edge).into()),
                wavy: false,
            }),
            ..Default::default()
        }
    }
}

fn solid([r, g, b]: [u8; 3]) -> Rgba {
    gpui::rgb(u32::from_be_bytes([0, r, g, b]))
}

fn luminance(color: [u8; 3]) -> f32 {
    let [r, g, b] = color.map(|c| {
        let c = f32::from(c) / 255.;
        if c <= 0.03928 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    });
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

/// `color` moved toward the theme's ink until it reads on the theme's surface.
fn legible(color: [u8; 3]) -> Rgba {
    let bytes = |c: Rgba| [c.r, c.g, c.b].map(|v| (v * 255.).round() as u8);
    let (ink, surface) = (bytes(rgb(INK)), luminance(bytes(rgb(PANEL))));
    for step in 0..=8u16 {
        let mixed: [u8; 3] = std::array::from_fn(|i| {
            ((u16::from(color[i]) * (8 - step) + u16::from(ink[i]) * step) / 8) as u8
        });
        let own = luminance(mixed);
        if (own.max(surface) + 0.05) / (own.min(surface) + 0.05) >= 4. {
            return solid(mixed);
        }
    }
    solid(ink)
}

/// Converted text, with the outermost paint of any byte first.
#[derive(Default)]
struct Run {
    text: String,
    paint: Vec<(Range<usize>, Paint)>,
}

impl Run {
    fn push(&mut self, other: Run) {
        let base = self.text.len();
        self.text.push_str(&other.text);
        self.paint.extend(
            other
                .paint
                .into_iter()
                .map(|(r, p)| (base + r.start..base + r.end, p)),
        );
    }

    /// Start a new line of a display block.
    fn line(&mut self) {
        self.text.truncate(self.text.trim_end().len());
        if !self.text.is_empty() {
            self.text.push('\n');
        }
    }

    fn painted(mut self, paint: Paint) -> Self {
        self.paint.insert(0, (0..self.text.len(), paint));
        self
    }

    fn map(mut self, f: impl Fn(char, &mut String)) -> Self {
        let mut text = String::with_capacity(self.text.len());
        let mut moved = Vec::with_capacity(self.text.len() + 1);
        for (i, c) in self.text.char_indices() {
            moved.resize(i + c.len_utf8(), text.len());
            f(c, &mut text);
        }
        moved.push(text.len());
        for (range, _) in &mut self.paint {
            *range = moved[range.start]..moved[range.end];
        }
        self.text = text;
        self
    }

    fn trimmed(mut self) -> Self {
        self.text.truncate(self.text.trim_end().len());
        let cut = self.text.len() - self.text.trim_start().len();
        self.text.drain(..cut);
        for (range, _) in &mut self.paint {
            range.end = range.end.saturating_sub(cut).min(self.text.len());
            range.start = range.start.saturating_sub(cut).min(range.end);
        }
        self
    }

    fn indented(self) -> Self {
        let mut run = Run {
            text: "    ".into(),
            paint: Vec::new(),
        };
        run.push(self.map(|c, out| {
            out.push(c);
            if c == '\n' {
                out.push_str("    ");
            }
        }));
        run
    }

    /// Whether it takes more than one character cell.
    fn wide(&self) -> bool {
        self.text.chars().filter(|c| !combining(*c)).count() > 1
    }

    fn parenthesized(self) -> Self {
        if self.wide() {
            self.wrapped("(", ")")
        } else {
            self
        }
    }

    fn wrapped(self, open: &str, close: &str) -> Self {
        let mut run = Run {
            text: open.into(),
            paint: Vec::new(),
        };
        run.push(self);
        run.text.push_str(close);
        run
    }

    fn finish(self, out: &mut String, spans: &mut Highlights) {
        let base = out.len();
        out.push_str(&self.text);
        let mut cuts: Vec<usize> = self
            .paint
            .iter()
            .flat_map(|(r, _)| [r.start, r.end])
            .collect();
        cuts.sort_unstable();
        cuts.dedup();
        for pair in cuts.windows(2) {
            let paint = self
                .paint
                .iter()
                .filter(|(r, _)| r.start <= pair[0] && pair[1] <= r.end)
                .fold(Paint::default(), |outer, (_, inner)| outer.under(*inner));
            let style = paint.style();
            if style != HighlightStyle::default() {
                spans.push((base + pair[0]..base + pair[1], style));
            }
        }
    }
}

fn combining(c: char) -> bool {
    matches!(c, '\u{0300}'..='\u{036f}' | '\u{20d0}'..='\u{20ff}')
}

fn lookup(table: &[(char, char)], c: char) -> Option<char> {
    table
        .binary_search_by_key(&c, |(from, _)| *from)
        .ok()
        .map(|i| table[i].1)
}

fn symbol(name: &str) -> Option<&'static str> {
    COMMANDS
        .binary_search_by_key(&name, |(from, _)| *from)
        .ok()
        .map(|i| COMMANDS[i].1)
}

/// The delimiters around a grid environment's cells.
fn grid(name: &str) -> Option<(&'static str, &'static str)> {
    Some(match name {
        "pmatrix" => ("(", ")"),
        "bmatrix" => ("[", "]"),
        "Bmatrix" => ("{", "}"),
        "vmatrix" => ("|", "|"),
        "Vmatrix" => ("‖", "‖"),
        "matrix" | "smallmatrix" | "array" | "subarray" => ("", ""),
        "cases" | "dcases" => ("{", ""),
        "rcases" => ("", "}"),
        _ => return None,
    })
}

fn accent(name: &str) -> Option<(char, bool)> {
    Some(match name {
        "hat" | "widehat" => ('\u{0302}', false),
        "check" => ('\u{030c}', false),
        "tilde" | "widetilde" => ('\u{0303}', false),
        "bar" => ('\u{0304}', false),
        "overline" => ('\u{0305}', true),
        "underline" => ('\u{0332}', true),
        "vec" | "overrightarrow" => ('\u{20d7}', false),
        "overleftarrow" => ('\u{20d6}', false),
        "dot" => ('\u{0307}', false),
        "ddot" => ('\u{0308}', false),
        "dddot" => ('\u{20db}', false),
        "acute" => ('\u{0301}', false),
        "grave" => ('\u{0300}', false),
        "breve" => ('\u{0306}', false),
        "mathring" => ('\u{030a}', false),
        _ => return None,
    })
}

fn negated(c: &str) -> Option<&'static str> {
    Some(match c {
        "=" => "≠",
        "<" => "≮",
        ">" => "≯",
        "∈" => "∉",
        "∋" => "∌",
        "⊂" => "⊄",
        "⊃" => "⊅",
        "⊆" => "⊈",
        "⊇" => "⊉",
        "≤" => "≰",
        "≥" => "≱",
        "≡" => "≢",
        "∼" => "≁",
        "≈" => "≉",
        "≃" => "≄",
        "≅" => "≇",
        "∣" => "∤",
        "∥" => "∦",
        "∃" => "∄",
        _ => return None,
    })
}

/// A letter or digit in a mathematical alphabet.
fn letter(font: char, c: char) -> char {
    let special = match (font, c) {
        ('b', 'C') => 'ℂ',
        ('b', 'H') => 'ℍ',
        ('b', 'N') => 'ℕ',
        ('b', 'P') => 'ℙ',
        ('b', 'Q') => 'ℚ',
        ('b', 'R') => 'ℝ',
        ('b', 'Z') => 'ℤ',
        ('c', 'B') => 'ℬ',
        ('c', 'E') => 'ℰ',
        ('c', 'F') => 'ℱ',
        ('c', 'H') => 'ℋ',
        ('c', 'I') => 'ℐ',
        ('c', 'L') => 'ℒ',
        ('c', 'M') => 'ℳ',
        ('c', 'R') => 'ℛ',
        ('c', 'e') => 'ℯ',
        ('c', 'g') => 'ℊ',
        ('c', 'o') => 'ℴ',
        ('f', 'C') => 'ℭ',
        ('f', 'H') => 'ℌ',
        ('f', 'I') => 'ℑ',
        ('f', 'R') => 'ℜ',
        ('f', 'Z') => 'ℨ',
        _ => '\0',
    };
    if special != '\0' {
        return special;
    }
    let (upper, lower, digit) = match font {
        'b' => (0x1d538, 0x1d552, Some(0x1d7d8)),
        'c' => (0x1d49c, 0x1d4b6, None),
        _ => (0x1d504, 0x1d51e, None),
    };
    let code = match c {
        'A'..='Z' => Some(upper + (c as u32 - 'A' as u32)),
        'a'..='z' => Some(lower + (c as u32 - 'a' as u32)),
        '0'..='9' => digit.map(|d| d + (c as u32 - '0' as u32)),
        _ => None,
    };
    code.and_then(char::from_u32).unwrap_or(c)
}

fn named(name: &str) -> Option<[u8; 3]> {
    // xcolor's base colors, where they differ from CSS.
    Some(match name {
        "green" => [0, 255, 0],
        "darkgray" => [64, 64, 64],
        "lightgray" => [191, 191, 191],
        "brown" => [191, 128, 64],
        "lime" => [191, 255, 0],
        "orange" => [255, 128, 0],
        "pink" => [255, 191, 191],
        "purple" => [191, 0, 64],
        _ => {
            let c = svgtypes::Color::from_str(name).ok()?;
            [c.red, c.green, c.blue]
        }
    })
}

/// `name`, `name!30`, `name!30!other`, or a value of a color model.
fn resolve(model: Option<&str>, value: &str) -> Option<[u8; 3]> {
    let value = value.trim();
    let parts = |scale: f32| -> Option<Vec<f32>> {
        value
            .split(',')
            .map(|v| v.trim().parse::<f32>().ok().map(|v| v * scale))
            .collect()
    };
    let bytes = |c: [f32; 3]| c.map(|v| v.round().clamp(0., 255.) as u8);
    match model.map(str::trim) {
        Some("HTML") => return named(&format!("#{value}")),
        Some("RGB") => return <[f32; 3]>::try_from(parts(1.)?).ok().map(bytes),
        Some("rgb") => return <[f32; 3]>::try_from(parts(255.)?).ok().map(bytes),
        Some("gray") => return parts(255.)?.first().map(|v| bytes([*v; 3])),
        Some("cmyk") => {
            let [c, m, y, k] = <[f32; 4]>::try_from(parts(1.)?).ok()?;
            return Some(bytes([c, m, y].map(|v| 255. * (1. - v) * (1. - k))));
        }
        Some("cmy") => {
            let cmy = <[f32; 3]>::try_from(parts(1.)?).ok()?;
            return Some(bytes(cmy.map(|v| 255. * (1. - v))));
        }
        _ => {}
    }
    let mut mix = value.split('!');
    let mut color = named(mix.next()?.trim())?;
    while let Some(percent) = mix.next() {
        let own = percent.trim().parse::<f32>().ok()?.clamp(0., 100.) / 100.;
        let other = mix
            .next()
            .map_or(Some([255; 3]), |name| named(name.trim()))?;
        color = bytes(std::array::from_fn(|i| {
            f32::from(color[i]) * own + f32::from(other[i]) * (1. - own)
        }));
    }
    Some(color)
}

#[derive(Clone, Copy, PartialEq)]
enum Stop {
    End,
    /// `]` of an optional argument.
    Bracket,
    /// `&`, `\\` or `\end` of an environment cell.
    Cell,
    /// `\right`.
    Right,
    /// `$` of math inside a text argument.
    Dollar,
}

struct Parser<'a> {
    src: &'a str,
    at: usize,
    depth: usize,
    /// Text, where `^`, `_` and spaces are literal.
    prose: bool,
    /// Rows of a display block become lines.
    lines: bool,
}

impl<'a> Parser<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            src,
            at: 0,
            depth: 0,
            prose: false,
            lines: false,
        }
    }

    fn rest(&self) -> &'a str {
        &self.src[self.at..]
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn eat(&mut self, c: char) -> bool {
        let found = self.peek() == Some(c);
        if found {
            self.at += c.len_utf8();
        }
        found
    }

    fn spaces(&mut self) {
        self.at = self.src.len() - self.rest().trim_start().len();
    }

    /// The command name after the backslash at the cursor.
    fn name(&self) -> &'a str {
        let rest = &self.rest()[1..];
        let len = rest
            .find(|c: char| !c.is_ascii_alphabetic())
            .unwrap_or(rest.len());
        &rest[..if len == 0 {
            rest.chars().next().map_or(0, char::len_utf8)
        } else {
            len
        }]
    }

    /// Everything up to a stop, an unmatched `}` or the end; the closer is not consumed.
    fn sequence(&mut self, stop: Stop, out: &mut Run) {
        let mut strong = None;
        while let Some(c) = self.peek() {
            match c {
                '}' => break,
                ']' if stop == Stop::Bracket => break,
                '&' if stop == Stop::Cell => break,
                '$' if stop == Stop::Dollar => break,
                '^' | '_' if !self.prose => {
                    self.at += 1;
                    let run = self.argument();
                    script(out, run, c == '^');
                }
                '\'' if !self.prose => {
                    let count = self.rest().bytes().take_while(|b| *b == b'\'').count();
                    self.at += count;
                    match count {
                        2 => out.text.push('″'),
                        3 => out.text.push('‴'),
                        n => out.text.extend(std::iter::repeat_n('′', n)),
                    }
                }
                '*' if self.prose && self.rest().starts_with("**") => {
                    self.at += 2;
                    if let Some(from) = strong.take() {
                        out.paint.push((
                            from..out.text.len(),
                            Paint {
                                bold: Some(true),
                                ..Default::default()
                            },
                        ));
                    } else {
                        strong = Some(out.text.len());
                    }
                }
                '$' if self.prose => {
                    self.at += 1;
                    if self.rest().contains('$') {
                        self.prose = false;
                        self.sequence(Stop::Dollar, out);
                        self.prose = true;
                        self.eat('$');
                    } else {
                        out.text.push('$');
                    }
                }
                '\\' => {
                    let name = self.name();
                    if stop == Stop::Cell && matches!(name, "\\" | "cr" | "end")
                        || stop == Stop::Right && name == "right"
                    {
                        break;
                    }
                    let paint = match name {
                        "bf" => Paint {
                            bold: Some(true),
                            ..Default::default()
                        },
                        "it" => Paint {
                            italic: Some(true),
                            ..Default::default()
                        },
                        "color" => {
                            self.at += 1 + name.len();
                            Paint {
                                fg: self.color().flatten(),
                                ..Default::default()
                            }
                        }
                        _ => {
                            self.atom(out);
                            continue;
                        }
                    };
                    if name != "color" {
                        self.at += 1 + name.len();
                    }
                    let mut rest = Run::default();
                    if self.enter() {
                        self.sequence(stop, &mut rest);
                        self.depth -= 1;
                    } else {
                        rest.text.push_str(self.rest());
                        self.at = self.src.len();
                    }
                    out.push(rest.painted(paint));
                    break;
                }
                _ => self.atom(out),
            }
        }
        if let Some(from) = strong {
            // Unpaired, so it was a literal `**`.
            out.text.insert_str(from, "**");
            for (range, _) in &mut out.paint {
                if range.end > from {
                    range.end += 2;
                    range.start += if range.start >= from { 2 } else { 0 };
                }
            }
        }
    }

    fn enter(&mut self) -> bool {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            self.depth -= 1;
            return false;
        }
        true
    }

    /// The nodes of a braced group at the cursor.
    fn group(&mut self) -> Run {
        let mut run = Run::default();
        self.at += 1;
        if self.enter() {
            self.sequence(Stop::End, &mut run);
            self.depth -= 1;
            self.eat('}');
        } else {
            run.text.push_str(self.rest());
            self.at = self.src.len();
        }
        run
    }

    /// A required argument: a braced group, or one atom.
    fn argument(&mut self) -> Run {
        self.spaces();
        let mut run = Run::default();
        match self.peek() {
            Some('{') => return self.group(),
            Some('}' | '&') | None => {}
            Some('\\') if matches!(self.name(), "right" | "end") => {}
            Some(_) if self.enter() => {
                self.atom(&mut run);
                self.depth -= 1;
            }
            Some(_) => {
                run.text.push_str(self.rest());
                self.at = self.src.len();
            }
        }
        run
    }

    /// An argument in text or math mode, whichever surrounds it.
    fn argument_as(&mut self, prose: bool) -> Run {
        let before = std::mem::replace(&mut self.prose, prose);
        let run = self.argument();
        self.prose = before;
        run
    }

    fn optional(&mut self) -> Option<Run> {
        let before = self.at;
        self.spaces();
        if !self.eat('[') || !self.enter() {
            self.at = before;
            return None;
        }
        let mut run = Run::default();
        self.sequence(Stop::Bracket, &mut run);
        self.depth -= 1;
        self.eat(']');
        Some(run)
    }

    /// The source of a braced argument.
    fn raw(&mut self) -> Option<&'a str> {
        self.spaces();
        if self.peek() != Some('{') {
            return None;
        }
        let rest = self.rest();
        let mut depth = 0;
        let mut skip = false;
        for (i, b) in rest.bytes().enumerate() {
            match b {
                _ if skip => skip = false,
                b'\\' => skip = true,
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        self.at += i + 1;
                        return Some(&rest[1..i]);
                    }
                }
                _ => {}
            }
        }
        None
    }

    /// A color argument: `None` when it is missing, `Some(None)` when it names no color.
    fn color(&mut self) -> Option<Option<[u8; 3]>> {
        self.spaces();
        let model = if self.peek() == Some('[') {
            let end = self.rest().find(']')?;
            let model = &self.rest()[1..end];
            self.at += end + 1;
            Some(model)
        } else {
            None
        };
        Some(resolve(model, self.raw()?))
    }

    /// The delimiter after `\left`, `\right` or `\big`.
    fn delimiter(&mut self) -> &'a str {
        self.spaces();
        match self.peek() {
            None => "",
            Some('\\') => {
                let name = self.name();
                self.at += 1 + name.len();
                match name {
                    "." => "",
                    "vert" | "lvert" | "rvert" => "|",
                    "Vert" | "lVert" | "rVert" => "‖",
                    "backslash" => "\\",
                    _ => symbol(name).unwrap_or_default(),
                }
            }
            Some(c) => {
                let text = &self.rest()[..c.len_utf8()];
                self.at += c.len_utf8();
                if c == '.' { "" } else { text }
            }
        }
    }

    fn atom(&mut self, out: &mut Run) {
        let Some(c) = self.peek() else { return };
        match c {
            '{' => {
                let run = self.group();
                out.push(run);
            }
            '\\' => {
                let name = self.name();
                self.at += 1 + name.len();
                self.command(name, out);
            }
            '%' if !self.prose => {
                self.at += self.rest().find('\n').unwrap_or(self.rest().len());
            }
            '`' if self.prose => self.at += 1,
            '~' => {
                self.at += 1;
                out.text.push('\u{a0}');
            }
            c if c.is_whitespace() => {
                let from = self.at;
                self.spaces();
                if self.lines && self.depth == 0 && self.src[from..self.at].contains('\n') {
                    out.line();
                } else {
                    out.text.push(' ');
                }
            }
            c => {
                self.at += c.len_utf8();
                out.text.push(c);
            }
        }
    }

    fn command(&mut self, name: &'a str, out: &mut Run) {
        if let Some(text) = symbol(name) {
            out.text.push_str(text);
            // `\sin\theta` is two words, not one.
            if text == name && text.len() > 1 && self.rest().starts_with('\\') {
                let next = self.name();
                if symbol(next).is_some_and(|s| s.chars().all(char::is_alphabetic)) {
                    out.text.push(' ');
                }
            }
            return;
        }
        if let Some((mark, each)) = accent(name) {
            let mut run = self.argument();
            if each {
                run = run.map(|c, out| {
                    out.push(c);
                    if !c.is_whitespace() && !combining(c) {
                        out.push(mark);
                    }
                });
            } else {
                let end = run.text.trim_end().len();
                run.text.insert(end, mark);
                for (range, _) in &mut run.paint {
                    if range.end >= end {
                        range.end += mark.len_utf8();
                    }
                }
            }
            out.push(run);
            return;
        }
        let paint = match name {
            "textbf" | "mathbf" | "boldsymbol" | "bm" | "pmb" => Paint {
                bold: Some(true),
                ..Default::default()
            },
            "textit" | "textsl" | "emph" | "mathit" => Paint {
                italic: Some(true),
                ..Default::default()
            },
            "textmd" => Paint {
                bold: Some(false),
                ..Default::default()
            },
            "textup" | "textnormal" => Paint {
                bold: (name == "textnormal").then_some(false),
                italic: Some(false),
                ..Default::default()
            },
            _ => Paint::default(),
        };
        if paint != Paint::default() {
            let run = self.argument_as(self.prose || name.starts_with(['t', 'e']));
            out.push(run.painted(paint));
            return;
        }
        match name {
            "" => out.text.push('\\'),
            "," | ":" | ";" | ">" | " " | "enspace" | "thinspace" | "medspace" | "thickspace" => {
                out.text.push(' ')
            }
            "quad" => out.text.push_str("  "),
            "qquad" => out.text.push_str("    "),
            "!" | "negthinspace" | "displaystyle" | "textstyle" | "scriptstyle"
            | "scriptscriptstyle" | "nonumber" | "notag" | "hline" | "limits" | "nolimits"
            | "allowbreak" | "centering" | "rm" | "cal" | "mathstrut" | "strut" => {}
            "\\" | "cr" | "newline" => {
                if self.lines && self.depth == 0 {
                    self.spaces();
                    out.line();
                } else {
                    out.text.push(' ');
                }
            }
            "text" | "textrm" | "texttt" | "textsf" | "mbox" | "hbox" => {
                let run = self.argument_as(true);
                out.push(run);
            }
            "mathbb" | "Bbb" | "mathcal" | "mathscr" | "mathfrak" => {
                let font = match name {
                    "mathbb" | "Bbb" => 'b',
                    "mathfrak" => 'f',
                    _ => 'c',
                };
                let run = self.argument();
                out.push(run.map(|c, out| out.push(letter(font, c))));
            }
            "mathrm" | "mathsf" | "mathtt" | "operatorname" => {
                self.eat('*');
                let run = self.argument();
                out.push(run);
            }
            "mathop" | "mathrel" | "mathbin" | "mathord" | "mathopen" | "mathclose"
            | "mathpunct" | "displaylimits" | "overbrace" | "underbrace" => {
                let run = self.argument();
                out.push(run);
            }
            "frac" | "dfrac" | "tfrac" | "cfrac" => {
                let (over, under) = (self.argument().trimmed(), self.argument().trimmed());
                let pair = format!("{}/{}", over.text, under.text);
                if over.paint.is_empty()
                    && under.paint.is_empty()
                    && let Some((_, glyph)) = FRACTIONS.iter().find(|(f, _)| *f == pair)
                {
                    out.text.push_str(glyph);
                } else {
                    out.push(over.parenthesized());
                    out.text.push('/');
                    out.push(under.parenthesized());
                }
            }
            "binom" | "dbinom" | "tbinom" => {
                let (n, k) = (self.argument().trimmed(), self.argument().trimmed());
                out.text.push_str("C(");
                out.push(n);
                out.text.push_str(", ");
                out.push(k);
                out.text.push(')');
            }
            "sqrt" => {
                let index = self.optional().map(|i| i.trimmed().text);
                let body = self.argument().trimmed().parenthesized();
                match index.as_deref() {
                    None => out.text.push('√'),
                    Some("3") => out.text.push('∛'),
                    Some("4") => out.text.push('∜'),
                    Some(index) => {
                        out.text
                            .extend(index.chars().map(|c| lookup(SUPERSCRIPTS, c).unwrap_or(c)));
                        out.text.push('√');
                    }
                }
                out.push(body);
            }
            "xrightarrow" | "xleftarrow" | "xRightarrow" | "xLeftarrow" | "xleftrightarrow"
            | "xLeftrightarrow" | "xmapsto" | "xhookrightarrow" | "xhookleftarrow" => {
                let below = self.optional();
                let above = self.argument();
                out.text.push(match name {
                    "xrightarrow" => '→',
                    "xleftarrow" => '←',
                    "xRightarrow" => '⇒',
                    "xLeftarrow" => '⇐',
                    "xleftrightarrow" => '↔',
                    "xLeftrightarrow" => '⇔',
                    "xmapsto" => '↦',
                    "xhookrightarrow" => '↪',
                    _ => '↩',
                });
                script(out, above, true);
                if let Some(below) = below {
                    script(out, below, false);
                }
            }
            "big" | "Big" | "bigg" | "Bigg" | "bigl" | "bigr" | "Bigl" | "Bigr" | "biggl"
            | "biggr" | "Biggl" | "Biggr" | "bigm" | "Bigm" | "middle" | "right" => {
                let delimiter = self.delimiter();
                out.text.push_str(delimiter);
            }
            "left" => {
                let left = self.delimiter();
                out.text.push_str(left);
                let mut body = Run::default();
                if self.enter() {
                    self.sequence(Stop::Right, &mut body);
                    self.depth -= 1;
                }
                out.push(body.trimmed());
                if self.rest().starts_with("\\right") {
                    self.at += "\\right".len();
                    let right = self.delimiter();
                    out.text.push_str(right);
                }
            }
            "textcolor" | "colorbox" | "fcolorbox" => {
                let first = self.color().flatten();
                let paint = match name {
                    "textcolor" => Paint {
                        fg: first,
                        ..Default::default()
                    },
                    "colorbox" => Paint {
                        bg: first,
                        ..Default::default()
                    },
                    _ => Paint {
                        edge: first,
                        bg: self.color().flatten(),
                        ..Default::default()
                    },
                };
                let run = self.argument_as(self.prose || name != "textcolor");
                out.push(run.painted(paint));
            }
            "boxed" | "fbox" => {
                let run = self.argument();
                out.push(run.wrapped("[", "]"));
            }
            "pmod" => {
                let run = self.argument();
                out.push(run.wrapped("(mod ", ")"));
            }
            "bmod" | "mod" => out.text.push_str("mod"),
            "pod" => {
                let run = self.argument();
                out.push(run.wrapped("(", ")"));
            }
            "tag" => {
                let run = self.argument();
                out.push(run.wrapped(" (", ")"));
            }
            "overset" | "stackrel" | "underset" => {
                let (mark, base) = (self.argument(), self.argument());
                out.push(base);
                script(out, mark, name != "underset");
            }
            "phantom" | "hphantom" | "vphantom" | "label" | "ref" | "eqref" => {
                self.argument();
            }
            "not" => {
                let run = self.argument();
                match negated(run.text.trim()) {
                    Some(text) => out.text.push_str(text),
                    None => {
                        out.push(run);
                        out.text.push('\u{0338}');
                    }
                }
            }
            "begin" => {
                let name = self.raw().unwrap_or_default();
                let run = self.environment(name.strip_suffix('*').unwrap_or(name), {
                    let line = out.text.rsplit('\n').next().unwrap_or_default();
                    self.lines && line.trim().is_empty()
                });
                out.push(run);
            }
            "end" => {
                self.raw();
            }
            _ => {
                out.text.push('\\');
                out.text.push_str(name);
            }
        }
    }

    /// `alone`: nothing precedes it on its display line, so its rows may take a line each.
    fn environment(&mut self, name: &str, alone: bool) -> Run {
        if matches!(
            name,
            "array" | "subarray" | "tabular" | "alignat" | "xalignat"
        ) {
            self.raw();
        }
        let delimiters = grid(name);
        let (open, close) = delimiters.unwrap_or_default();
        let gap = if delimiters.is_some() { "  " } else { "" };
        // One brace spans every case, so its rows stay on one line.
        let lines = alone && open.is_empty() == close.is_empty();
        let mut out = Run::default();
        if !self.enter() {
            out.text.push_str(self.rest());
            self.at = self.src.len();
            return out;
        }
        if !lines {
            out.text.push_str(open);
        }
        let mut row = Run::default();
        let mut rows = 0;
        loop {
            let mut cell = Run::default();
            self.sequence(Stop::Cell, &mut cell);
            // An alignment keeps the spaces around `&`, as omp does.
            row.push(if delimiters.is_some() {
                cell.trimmed()
            } else {
                cell
            });
            let next = self.peek();
            match next {
                Some('&') => {
                    self.at += 1;
                    row.text.push_str(gap);
                    continue;
                }
                // An unmatched closer inside the environment.
                Some('}') => {
                    self.at += 1;
                    continue;
                }
                _ => {}
            }
            let row = std::mem::take(&mut row).trimmed();
            let done = next.is_none() || self.name() == "end";
            if !(done && row.text.is_empty() && rows > 0) {
                if rows > 0 {
                    out.text.push_str(if lines { "\n" } else { "; " });
                }
                out.push(if lines { row.wrapped(open, close) } else { row });
                rows += 1;
            }
            if next.is_some() {
                self.at += 1 + self.name().len();
            }
            if done {
                self.raw();
                break;
            }
            // `\\[4pt]` only sets a distance.
            if self.rest().starts_with('[')
                && let Some(end) = self.rest().find(']')
            {
                self.at += end + 1;
            }
        }
        self.depth -= 1;
        if !lines {
            out.text.push_str(close);
        }
        out
    }
}

fn script(out: &mut Run, run: Run, above: bool) {
    let run = run.trimmed();
    if run.text.is_empty() {
        return;
    }
    let table = if above { SUPERSCRIPTS } else { SUBSCRIPTS };
    if run.paint.is_empty()
        && let Some(glyphs) = run
            .text
            .chars()
            .map(|c| lookup(table, c))
            .collect::<Option<String>>()
    {
        out.text.push_str(&glyphs);
        return;
    }
    out.text.push(if above { '^' } else { '_' });
    out.push(run.parenthesized());
}

#[cfg(test)]
mod tests {
    use super::{COMMANDS, SUBSCRIPTS, SUPERSCRIPTS, resolve, text};
    use gpui::FontWeight;

    fn shown(source: &str) -> String {
        text::markdown(source).0
    }

    #[test]
    fn tables_are_sorted_for_lookup() {
        assert!(COMMANDS.is_sorted_by_key(|(name, _)| *name));
        assert!(SUPERSCRIPTS.is_sorted_by_key(|(c, _)| *c));
        assert!(SUBSCRIPTS.is_sorted_by_key(|(c, _)| *c));
    }

    #[test]
    fn inline_math_becomes_unicode() {
        for (source, expected) in [
            ("Area $\\pi r^2$ holds.", "Area π r² holds."),
            ("\\(x_i^{n+1}\\)", "xᵢⁿ⁺¹"),
            ("$\\frac{1}{2}$ and $\\frac{a+b}{c}$", "½ and (a+b)/c"),
            ("$\\sqrt{x+1}$ $\\sqrt[3]{x}$", "√(x+1) ∛x"),
            ("$\\sum_{i=1}^{n} i$", "∑ᵢ₌₁ⁿ i"),
            ("$x \\in \\mathbb{R}$", "x ∈ ℝ"),
            ("$\\sin\\theta$ $\\not= y$", "sin θ ≠ y"),
            ("$\\left( a \\right)$", "(a)"),
            ("$e^{\\alpha q}$ $x^{QQ}$", "e^(α q) x^(QQ)"),
            ("**bold $a*b*c$ end**", "bold a*b*c end"),
            ("$a_1 * b_2$ and _it_", "a₁ * b₂ and it"),
            ("| a |\n|---|\n| $P(A\\|B)$ |", "a\nP(A|B)"),
            ("- one $x^2$\n- two", "• one x²\n• two"),
            (
                "$f = \\begin{cases} 1 & x > 0 \\\\ 0 & \\text{otherwise} \\end{cases}$",
                "f = {1  x > 0; 0  otherwise",
            ),
        ] {
            assert_eq!(shown(source), expected, "{source}");
        }
    }

    #[test]
    fn prices_variables_code_and_escapes_stay_text() {
        for (source, expected) in [
            ("It costs $5 and then $10 more.", None),
            ("Use ${HOME}-${USER} here", None),
            ("Set $HOME or $PATH now", None),
            ("only with $$ ig, and on $$ close", None),
            ("`$x^2$` and `\\(y\\)`", Some("$x^2$ and \\(y\\)")),
            ("```\n$x^2$\n```", Some("$x^2$")),
            ("\\$x^2\\$", Some("$x^2$")),
            ("\\\\(x\\\\)", Some("\\(x\\)")),
            ("An open $x^2 goes on", None),
            ("A path \\text{x} alone", None),
        ] {
            assert_eq!(shown(source), expected.unwrap_or(source), "{source}");
        }
    }

    #[test]
    fn display_blocks_keep_their_rows_and_swallow_markdown_inside() {
        assert_eq!(
            shown("Before\n\n$$\na\n- b\n\n= c \\\\\nd\n$$\n\nAfter"),
            "Before\n\n    a\n    - b\n    = c\n    d\n\nAfter"
        );
        assert_eq!(shown("\\[ E = mc^2 \\]"), "    E = mc²");
        assert_eq!(
            shown("$$\n\\begin{aligned} a &= b \\\\ c &= d \\end{aligned}\n$$"),
            "    a = b\n    c = d"
        );
        assert_eq!(shown("> $$\n> x^2\n> $$"), "▎ x²");
    }

    #[test]
    fn color_commands_paint_their_text() {
        let (text, spans) = text::markdown(
            "All \\textcolor{red}{red words} and \\colorbox{yellow}{**loud** box}, \
             \\fcolorbox{#ff0000}{black}{framed}.",
        );
        assert_eq!(text, "All red words and loud box, framed.");
        let style = |word: &str| {
            let at = text.find(word).unwrap();
            spans
                .iter()
                .find(|(r, _)| r.contains(&at))
                .map(|(_, s)| *s)
                .unwrap()
        };
        assert!(style("red").color.is_some());
        assert!(style("red").background_color.is_none());
        let loud = style("loud");
        assert_eq!(loud.background_color, Some(gpui::rgb(0xffff00).into()));
        assert_eq!(loud.color, Some(gpui::rgb(0).into()));
        assert_eq!(loud.font_weight, Some(FontWeight::BOLD));
        assert_eq!(style("box").font_weight, None);
        assert_eq!(
            style("framed").underline.unwrap().color,
            Some(gpui::rgb(0xff0000).into())
        );
        // An unknown color still shows the words, never the command.
        assert_eq!(shown("\\textcolor{nope}{words}"), "words");
        assert_eq!(resolve(None, "red!50"), Some([255, 128, 128]));
        assert_eq!(resolve(Some("HTML"), "1a2B3c"), Some([0x1a, 0x2b, 0x3c]));
        assert_eq!(resolve(Some("rgb"), "0, 0.5, 1"), Some([0, 128, 255]));
    }

    #[test]
    fn hostile_nesting_and_broken_commands_finish() {
        for body in [
            "{".repeat(4000),
            "\\frac".repeat(800),
            "\\left(".repeat(800),
            "\\begin{aligned}".repeat(400),
            "x^".repeat(3000),
            "\\sqrt[".repeat(800),
            "\\textcolor".to_owned(),
            "\\begin{cases} a & b \\\\".to_owned(),
            "}}}\\right\\end\\\\".to_owned(),
        ] {
            shown(&format!("$${body}$$"));
            shown(&format!("\\textcolor{{red}}{{{body}}}"));
        }
        shown(&"$x ".repeat(4000));
    }
}
