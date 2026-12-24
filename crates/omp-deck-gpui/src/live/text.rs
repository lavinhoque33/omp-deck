//! Text of one TSP node as the chat shows it: markdown, styled spans, ANSI output and the line
//! window a folded tool's preview keeps. Selection, copy and painting all derive from `shown`,
//! so the text, its highlights and the offsets a drag records always agree.
use super::*;
pub(super) use desktop::clean;
use desktop::{DiffKind, Tok, classify_diff, parse_diff_hunk};
use serde_json::Value;
use std::{borrow::Cow, ops::Range};

pub(crate) type Highlights = Vec<(Range<usize>, HighlightStyle)>;
pub(crate) type Links = Vec<(Range<usize>, String)>;
/// Where shown text comes from: bytes of the projection, then bytes of the Markdown source.
/// Equal lengths are the same text; otherwise the whole shown part stands for the whole source.
pub(crate) type Origins = Vec<(Range<usize>, Range<usize>)>;

pub(super) struct Shown {
    pub text: String,
    pub spans: Highlights,
    pub links: Links,
    /// Lines a folded preview left out.
    pub hidden: usize,
}

/// Which lines of a line-based body (code, diff, output) a folded tool keeps.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Clamp {
    Head(usize),
    Tail(usize),
}

/// What a collapsed tool still shows of its body (`preview` prop).
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Preview {
    None,
    Lines(usize),
    Tail(usize),
    Children,
}

pub(super) fn preview_of(v: Option<&Value>) -> Preview {
    let rows = |v: &Value| v.as_f64().map(|n| n.max(0.0) as usize);
    match v {
        Some(Value::String(s)) if s == "children" => Preview::Children,
        Some(Value::Object(o)) => {
            if let Some(n) = o.get("lines").and_then(rows) {
                Preview::Lines(n)
            } else if let Some(n) = o.get("tail").and_then(rows) {
                Preview::Tail(n)
            } else {
                Preview::None
            }
        }
        _ => Preview::None,
    }
}

pub(super) fn line_kind(kind: &str) -> bool {
    matches!(kind, "code" | "diff" | "pre" | "ansi" | "rows" | "json")
}

/// The line limit of a tool preview, with a child limit only in `children` mode.
pub(super) fn preview_clamp(preview: Preview, n: &SNode) -> Option<Clamp> {
    match preview {
        Preview::Lines(k) => Some(Clamp::Head(k)),
        Preview::Tail(k) => Some(Clamp::Tail(k)),
        Preview::Children => desktop::fold_preview(n).map(|limit| {
            if limit.tail && n.kind != "code" {
                Clamp::Tail(limit.lines)
            } else {
                Clamp::Head(limit.lines)
            }
        }),
        Preview::None => None,
    }
}

pub(super) fn alpha(token: u32, a: f32) -> Hsla {
    let mut c = rgb(token);
    c.a = a;
    c.into()
}

// ---- spans ----------------------------------------------------------------------------------

fn hex(s: &str) -> Option<u32> {
    let h = s.strip_prefix('#')?;
    (h.len() == 6 && h.is_ascii())
        .then(|| u32::from_str_radix(h, 16).ok())
        .flatten()
}

/// Style a span's space separated tokens ask for.
fn span_style(tokens: &str) -> HighlightStyle {
    let mut st = HighlightStyle::default();
    for t in tokens.split_whitespace() {
        let color = match t {
            "muted" | "dim" | "typo" | "thinkingText" => Some(MUTED),
            "strong" | "toolTitle" => {
                st.font_weight = Some(FontWeight::SEMIBOLD);
                Some(INK)
            }
            "accent" | "info" | "key" | "statusLineModel" | "mdHeading" | "link" => Some(BLUE),
            "success" | "ins" | "toolDiffAdded" | "statusLineGitClean" => Some(TEAL),
            "warning" | "statusLineCost" | "statusLineSpend" => Some(GOLD),
            "error" | "del" | "toolDiffRemoved" | "statusLineGitDirty" => Some(0xff8f8f),
            "code" | "mdCode" => {
                st.background_color = Some(code_wash().into());
                Some(TEAL)
            }
            "mark" => {
                st.background_color = Some(alpha(GOLD, 0.25));
                None
            }
            _ => None,
        };
        match t {
            "em" | "thinkingText" => st.font_style = Some(FontStyle::Italic),
            "del" => {
                st.strikethrough = Some(StrikethroughStyle {
                    thickness: px(1.),
                    color: None,
                })
            }
            "link" => {
                st.underline = Some(UnderlineStyle {
                    thickness: px(1.),
                    color: None,
                    wavy: false,
                })
            }
            _ => {}
        }
        if let Some(c) = color {
            st.color = Some(rgb(c).into());
        }
    }
    st
}

/// A node's `spans` as plain text plus the styling their tokens ask for.
pub(super) fn spans_text(n: &SNode) -> (String, Highlights) {
    let mut values = n.arr("spans");
    // omp leads a side line with a `btw` or `tan` tag; the card's header already names it.
    if matches!(
        n.role(),
        "omp.btw.note.topic" | "omp.tan.note.name" | "omp.tan.note.line"
    ) && let [tag, rest @ ..] = values
        && matches!(tag.get("t").and_then(Value::as_str), Some("btw" | "tan"))
    {
        values = match rest {
            [gap, rest @ ..]
                if gap
                    .get("t")
                    .and_then(Value::as_str)
                    .is_some_and(|t| t.trim().is_empty()) =>
            {
                rest
            }
            rest => rest,
        };
    }
    spans(values)
}

pub(crate) fn spans(values: &[Value]) -> (String, Highlights) {
    let mut out = String::new();
    let mut hl = Vec::new();
    for (text, style) in values.iter().filter_map(span) {
        let start = out.len();
        out.push_str(&text);
        if out.len() > start && style != HighlightStyle::default() {
            hl.push((start..out.len(), style));
        }
    }
    (out, hl)
}

/// One span's text and style; `None` for one that is hidden.
pub(crate) fn span(span: &Value) -> Option<(Cow<'_, str>, HighlightStyle)> {
    let (text, tokens, fg) = match span {
        Value::String(s) => (s.as_str(), "", None),
        Value::Object(o) => (
            o.get("t")?.as_str()?,
            o.get("s").and_then(Value::as_str).unwrap_or_default(),
            o.get("fg").and_then(Value::as_str).and_then(hex),
        ),
        _ => return None,
    };
    let text = desktop::span_text(text, tokens)?;
    let mut style = span_style(tokens);
    if let Some(color) = fg {
        style.color = Some(rgb(color).into());
    }
    Some((text, style))
}

/// Bare URLs as links, drawn over whatever style their text has.
fn url_links(text: &str, spans: &mut Highlights) -> Links {
    let urls = desktop::url_ranges(text);
    if urls.is_empty() {
        return Vec::new();
    }
    let style = HighlightStyle {
        color: Some(rgb(BLUE).into()),
        underline: Some(UnderlineStyle {
            thickness: px(1.),
            ..Default::default()
        }),
        ..Default::default()
    };
    let ranges = urls.iter().map(|&(start, end)| (start..end, style));
    *spans = combine_highlights(std::mem::take(spans), ranges).collect();
    urls.into_iter()
        .map(|(start, end)| (start..end, text[start..end].to_owned()))
        .collect()
}

// ---- ANSI ------------------------------------------------------------------------------------

pub(crate) fn ansi_source(n: &SNode) -> Cow<'_, str> {
    let lines = n.arr("lines");
    if lines.is_empty() {
        return Cow::Borrowed(n.text());
    }
    let mut source = String::new();
    for (i, line) in lines.iter().filter_map(Value::as_str).enumerate() {
        if i != 0 {
            source.push('\n');
        }
        source.push_str(line);
    }
    Cow::Owned(source)
}

pub(crate) fn ansi(src: &str) -> (String, Highlights) {
    let shown = terminal_output(src, true);
    (shown.text, shown.spans)
}

fn terminal_output(src: &str, paint: bool) -> Shown {
    terminal_window("", src, paint)
}

fn terminal_window(prefix: &str, src: &str, paint: bool) -> Shown {
    let mut shown = Shown {
        text: String::with_capacity(src.len()),
        spans: Vec::new(),
        links: Vec::new(),
        hidden: 0,
    };
    if !prefix.contains('\x1b')
        && !src
            .chars()
            .any(|c| (c.is_control() && c != '\n') || is_pua(c))
    {
        shown.text.push_str(src.strip_suffix('\n').unwrap_or(src));
        return shown;
    }
    let palette = [
        PANEL, DANGER, TEAL, GOLD, BLUE, VIOLET, SKY, INK, MUTED, 0xff9cc8, 0x9bd36c, 0xffb885,
        0xa6cdff, 0xd7a6ff, 0x7fe3ff, INK,
    ]
    .map(|token| {
        let c = rgb(token);
        [c.r, c.g, c.b].map(|v| (v * 255.).round() as u8)
    });
    let color = |[r, g, b]: [u8; 3]| Hsla::from(gpui::rgb(u32::from_be_bytes([0, r, g, b])));
    desktop::ansi_runs(prefix, src, palette, |run| {
        let Some(run) = run else {
            shown.text.push('\n');
            return;
        };
        let start = shown.text.len();
        shown.text.push_str(run.text);
        if !paint {
            return;
        }
        let range = start..shown.text.len();
        let href = run.href.filter(|u| rich_markdown::own_link(u));
        if let Some(url) = href {
            shown.links.push((range.clone(), url.to_owned()));
        }
        let style = HighlightStyle {
            color: run.fg.map(color),
            background_color: run.bg.map(color),
            font_weight: run.bold.then_some(FontWeight::BOLD),
            font_style: run.italic.then_some(FontStyle::Italic),
            underline: (run.underline || href.is_some()).then_some(UnderlineStyle {
                thickness: px(1.),
                color: None,
                wavy: false,
            }),
            strikethrough: run.strike.then_some(StrikethroughStyle {
                thickness: px(1.),
                color: None,
            }),
            ..Default::default()
        };
        if style != HighlightStyle::default() {
            shown.spans.push((range, style));
        }
    });
    shown
}

// ---- line windows ------------------------------------------------------------------------------

/// Byte range of the lines `clamp` keeps, the index of its first line and how many lines are
/// left out. A trailing newline never makes an empty last line.
pub(super) fn window(text: &str, clamp: Option<Clamp>) -> (Range<usize>, usize, usize) {
    let text_end = text.trim_end_matches(['\n', '\r']).len();
    let body = &text[..text_end];
    let Some(clamp) = clamp else {
        return (0..text_end, 0, 0);
    };
    let total = if body.is_empty() {
        0
    } else {
        body.bytes().filter(|b| *b == b'\n').count() + 1
    };
    match clamp {
        Clamp::Head(0) if total > 0 => (0..0, 0, total),
        Clamp::Head(k) if total > k => {
            let end = body
                .match_indices('\n')
                .nth(k.saturating_sub(1))
                .map_or(text_end, |(i, _)| i);
            (0..end, 0, total - k)
        }
        Clamp::Tail(k) if total > k => {
            let skip = total - k;
            let start = body
                .match_indices('\n')
                .nth(skip - 1)
                .map_or(0, |(i, _)| i + 1);
            (start..text_end, skip, skip)
        }
        _ => (0..text_end, 0, 0),
    }
}

pub(super) fn line_count(text: &str) -> usize {
    let body = text.trim_end_matches(['\n', '\r']);
    if body.is_empty() {
        0
    } else {
        body.bytes().filter(|b| *b == b'\n').count() + 1
    }
}

pub(super) fn color(tok: Tok) -> u32 {
    match tok {
        Tok::Comment | Tok::Punct => MUTED,
        Tok::Keyword | Tok::Macro | Tok::Tag => BLUE,
        Tok::Str | Tok::Escape | Tok::Func => TEAL,
        Tok::Number | Tok::Const | Tok::Key | Tok::Type | Tok::Attr => GOLD,
        Tok::Err => 0xff8f8f,
        Tok::Plain | Tok::Operator => INK,
    }
}

// ---- diffs ----------------------------------------------------------------------------------

#[derive(Clone, Copy)]
pub(crate) struct DiffRow {
    pub kind: DiffKind,
    pub number: Option<u32>,
    pub(super) old_number: Option<u32>,
}

impl DiffRow {
    fn unnumbered(kind: DiffKind) -> Self {
        Self {
            kind,
            number: None,
            old_number: None,
        }
    }
}

impl DiffRow {
    /// Whether its text starts with a marker: ` `, `+` or `-`.
    pub(super) fn marked(self) -> bool {
        matches!(self.kind, DiffKind::Add | DiffKind::Del | DiffKind::Ctx)
    }
    pub(crate) fn accent(self) -> Option<u32> {
        match self.kind {
            DiffKind::Add => Some(TEAL),
            DiffKind::Del => Some(DANGER),
            DiffKind::Hunk => Some(BLUE),
            _ => None,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum DiffInput<'a> {
    Unified(&'a str),
    Hunks(&'a [Value]),
}

pub(crate) fn diff_rows(n: &SNode, emit: impl FnMut(DiffRow, &str)) {
    DiffInput::of(n).visit(0..usize::MAX, emit);
}

pub(crate) fn diff_language(language: &str) -> bool {
    language.eq_ignore_ascii_case("diff") || language.eq_ignore_ascii_case("patch")
}

/// Keep the Markdown bytes intact. Classify from the start of the fence so a
/// transcript fragment starting inside a hunk still handles `---` and `+++`.
pub(crate) fn highlight_diff(
    text: &str,
    part: Range<usize>,
    offset: usize,
    spans: &mut Highlights,
) {
    let mut start = 0;
    DiffInput::Unified(&text[..part.end]).visit(0..usize::MAX, |row, line| {
        let end = start + line.len();
        let from = start.max(part.start);
        start = end + 1 + usize::from(text.as_bytes().get(end) == Some(&b'\r'));
        if from >= end {
            return;
        }
        let Some(token) = row.accent().or(match row.kind {
            DiffKind::Meta | DiffKind::NoEol => Some(MUTED),
            _ => None,
        }) else {
            return;
        };
        let color = rgb(token);
        spans.push((
            offset + (from - part.start)..offset + (end - part.start),
            HighlightStyle {
                color: Some(color.into()),
                background_color: matches!(row.kind, DiffKind::Add | DiffKind::Del)
                    .then(|| color.alpha(0.10).into()),
                ..Default::default()
            },
        ));
    });
}

impl<'a> DiffInput<'a> {
    pub(super) fn of(n: &'a SNode) -> Self {
        let hunks = n.arr("hunks");
        if hunks.is_empty() {
            Self::Unified(n.text())
        } else {
            Self::Hunks(hunks)
        }
    }

    fn hunk_lines(hunk: &'a Value) -> impl Iterator<Item = &'a str> {
        hunk.get("lines")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
    }

    fn len(self) -> usize {
        self.count_up_to(usize::MAX)
    }

    fn count_up_to(self, limit: usize) -> usize {
        match self {
            Self::Unified(text) => text.lines().take(limit).count(),
            Self::Hunks(hunks) => {
                let mut count = 0;
                for (i, hunk) in hunks.iter().enumerate() {
                    count += usize::from(i != 0).min(limit - count);
                    count += Self::hunk_lines(hunk).take(limit - count).count();
                    if count == limit {
                        break;
                    }
                }
                count
            }
        }
    }

    /// Visit only the chosen rows. Copy and the renderer use the same prefixes and byte offsets;
    /// line numbers and backgrounds are separate, non-selectable decoration.
    pub(super) fn visit(self, rows: Range<usize>, mut emit: impl FnMut(DiffRow, &str)) {
        if rows.is_empty() {
            return;
        }
        match self {
            Self::Unified(text) => {
                let (mut old, mut new) = (0, 0);
                let (mut old_left, mut new_left) = (0, 0);
                let mut numbered = false;
                for (idx, line) in text.lines().take(rows.end).enumerate() {
                    let kind = classify_diff(line, old_left != 0 || new_left != 0);
                    let row = match kind {
                        DiffKind::Hunk => {
                            if let Some(h) = parse_diff_hunk(line) {
                                (old, old_left, new, new_left) = h;
                                numbered = true;
                            } else {
                                (old_left, new_left) = (u32::MAX, u32::MAX);
                            }
                            DiffRow::unnumbered(kind)
                        }
                        _ => {
                            if matches!(kind, DiffKind::Del | DiffKind::Ctx) {
                                old_left = old_left.saturating_sub(1);
                            }
                            if matches!(kind, DiffKind::Add | DiffKind::Ctx) {
                                new_left = new_left.saturating_sub(1);
                            }
                            if numbered {
                                diff_number(kind, &mut old, &mut new)
                            } else {
                                DiffRow::unnumbered(kind)
                            }
                        }
                    };
                    if idx >= rows.start {
                        emit(row, line);
                    }
                }
            }
            Self::Hunks(hunks) => {
                let mut idx = 0;
                for (hi, hunk) in hunks.iter().enumerate() {
                    let start = |key| hunk.get(key).and_then(Value::as_u64).unwrap_or(1) as u32;
                    let (mut old, mut new) = (start("oldStart"), start("newStart"));
                    if hi > 0 {
                        if idx >= rows.start {
                            let header = format!("@@ -{old} +{new} @@");
                            emit(DiffRow::unnumbered(DiffKind::Hunk), &header);
                        }
                        idx += 1;
                    }
                    for line in Self::hunk_lines(hunk) {
                        if idx == rows.end {
                            return;
                        }
                        let kind = match line.as_bytes().first() {
                            Some(b'+') => DiffKind::Add,
                            Some(b'-') => DiffKind::Del,
                            Some(b'\\') => DiffKind::NoEol,
                            _ => DiffKind::Ctx,
                        };
                        let row = diff_number(kind, &mut old, &mut new);
                        if idx >= rows.start {
                            emit(row, line);
                        }
                        idx += 1;
                    }
                    if idx == rows.end {
                        break;
                    }
                }
            }
        }
    }

    fn shown(self, clamp: Option<Clamp>, paint: bool) -> (Shown, Vec<DiffRow>) {
        let (window, hidden) = match clamp {
            Some(clamp) => {
                let total = self.len();
                let keep = match clamp {
                    Clamp::Head(k) | Clamp::Tail(k) => k.min(total),
                };
                let hidden = total - keep;
                let window = match clamp {
                    Clamp::Head(_) => 0..keep,
                    Clamp::Tail(_) => hidden..total,
                };
                (window, hidden)
            }
            None => (0..usize::MAX, 0),
        };
        let mut shown = Shown {
            text: String::new(),
            spans: Vec::new(),
            links: Vec::new(),
            hidden,
        };
        let mut decoration = Vec::new();
        let mut first = true;
        self.visit(window, |row, raw| {
            if !std::mem::take(&mut first) {
                shown.text.push('\n');
            }
            let from = shown.text.len();
            if row.kind == DiffKind::Ctx && !raw.starts_with(' ') {
                shown.text.push(' ');
            }
            shown.text.push_str(raw);
            if paint {
                let token = row.accent().or(match row.kind {
                    DiffKind::Meta | DiffKind::NoEol => Some(MUTED),
                    _ => None,
                });
                if let Some(token) = token.filter(|_| from != shown.text.len()) {
                    shown.spans.push((
                        from..shown.text.len(),
                        HighlightStyle {
                            color: Some(rgb(token).into()),
                            ..Default::default()
                        },
                    ));
                }
                decoration.push(row);
            }
        });
        (shown, decoration)
    }
}

fn diff_number(kind: DiffKind, old: &mut u32, new: &mut u32) -> DiffRow {
    let (before, after) = (*old, *new);
    match kind {
        DiffKind::Add => *new = new.saturating_add(1),
        DiffKind::Del => *old = old.saturating_add(1),
        DiffKind::Ctx => {
            *old = old.saturating_add(1);
            *new = new.saturating_add(1);
        }
        _ => return DiffRow::unnumbered(kind),
    }
    DiffRow {
        kind,
        number: Some(if kind == DiffKind::Del { before } else { after }),
        old_number: (kind != DiffKind::Add).then_some(before),
    }
}

pub(super) fn diff_line_count(n: &SNode) -> usize {
    DiffInput::of(n).len()
}

pub(super) fn eval_tool(n: &SNode) -> bool {
    n.str("name") == Some("eval") || matches!(n.role(), "omp.eval" | "omp.tool.eval")
}

/// The direct output children of an Eval cell, in print order. Status events,
/// agent rows and the source are separate from the result.
pub(super) fn eval_result(n: &SNode) -> bool {
    matches!(
        n.kind.as_str(),
        "ansi" | "rows" | "pre" | "json" | "table" | "md"
    )
}

/// Bound the preview without pretty-printing a potentially huge folded value.
pub(super) const INLINE_JSON_BYTES: usize = 96;

pub(super) fn inline_json<'a>(
    value: &Value,
    buf: &'a mut [u8; INLINE_JSON_BYTES],
) -> Option<&'a str> {
    let mut rest = &mut buf[..];
    serde_json::to_writer(&mut rest, value).ok()?;
    let remaining = rest.len();
    std::str::from_utf8(&buf[..buf.len() - remaining]).ok()
}

pub(super) fn large_json(n: &SNode) -> bool {
    n.kind == "json"
        && n.get("preview").is_none()
        && n.get("value")
            .is_some_and(|value| inline_json(value, &mut [0; INLINE_JSON_BYTES]).is_none())
}

pub(super) fn edit_tool(n: &SNode) -> bool {
    matches!(n.str("name"), Some("edit" | "ast_edit" | "apply_patch"))
}

/// `lines` is one preview budget for an edit card, not ten lines for every file in it.
pub(super) fn edit_diff_limit(n: &SNode) -> Option<usize> {
    if edit_tool(n)
        && let Preview::Lines(limit) = preview_of(n.get("preview"))
    {
        Some(limit)
    } else {
        None
    }
}

/// The same text as an expanded node, without retaining syntax or link styling.
pub(super) fn full_text(n: &SNode) -> Cow<'_, str> {
    if let Some(text) = structured_text(n) {
        return Cow::Owned(text);
    }
    match n.kind.as_str() {
        "md" => Cow::Owned(markdown_links(n.text()).0),
        "diff" => Cow::Owned(DiffInput::of(n).shown(None, false).0.text),
        "ansi" | "rows" => Cow::Owned(terminal_output(&ansi_source(n), false).text),
        kind if line_kind(kind) => Cow::Borrowed(n.text()),
        _ if n.arr("spans").is_empty() => clean(n.text()),
        _ => Cow::Owned(spans_text(n).0),
    }
}

impl Conversation {
    /// Count diff rows before `before`, stopping once a caller's budget is exhausted.
    pub(super) fn edit_diff_rows(&self, n: &SNode, before: u32, max: usize) -> usize {
        let mut rows = 0;
        for c in self.snap.kids(n).take_while(|c| c.ord < before) {
            if rows >= max {
                break;
            }
            if c.hidden() || matches!(c.kind.as_str(), "tool" | "agent") {
                continue;
            }
            rows += if c.kind == "diff" {
                DiffInput::of(c).count_up_to(max - rows)
            } else {
                self.edit_diff_rows(c, before, max - rows)
            };
        }
        rows
    }

    /// Large JSON views fold independently of neighboring terminal previews.
    pub(super) fn compact_json(&self, n: &SNode) -> bool {
        large_json(n)
            && self.tool_of(n).is_some_and(|tool| {
                eval_tool(tool)
                    && tool.flag("collapsible")
                    && self.collapsed(tool)
                    && preview_of(tool.get("preview")) == Preview::Children
            })
    }

    /// The folded tool body's line window for `n`, `None` when `n` shows whole.
    pub(super) fn clamp_of(&self, n: &SNode) -> Option<Clamp> {
        if self.expanded_blocks.contains(&n.id) {
            return None;
        }
        self.folded_clamp(n)
    }

    pub(super) fn folded_clamp(&self, n: &SNode) -> Option<Clamp> {
        let mut cur = self.snap.parent_of(&n.id);
        while let Some(p) = cur {
            if p.kind == "tool" {
                if !(p.flag("collapsible") && self.collapsed(p)) {
                    return None;
                }
                if n.kind == "diff"
                    && let Some(limit) = edit_diff_limit(p)
                {
                    let prior = self.edit_diff_rows(p, n.ord, limit);
                    return Some(Clamp::Head(limit.saturating_sub(prior)));
                }
                return preview_clamp(preview_of(p.get("preview")), n);
            }
            cur = self.snap.parent_of(&p.id);
        }
        None
    }

    /// What `n` shows. Syntax colours need the deck's cache: `syn` is `None` for copy and
    /// selection bookkeeping, which only need the text.
    pub(super) fn shown(&self, n: &SNode, syn: Option<(&Entity<Deck>, &App)>) -> Shown {
        self.shown_with_clamp(n, syn, self.clamp_of(n))
    }

    pub(super) fn shown_with_clamp(
        &self,
        n: &SNode,
        syn: Option<(&Entity<Deck>, &App)>,
        clamp: Option<Clamp>,
    ) -> Shown {
        if let Some(mut text) = structured_text(n) {
            let (range, _, hidden) = window(&text, clamp);
            text.truncate(range.end);
            if range.start != 0 {
                text.drain(..range.start);
            }
            return Shown {
                text,
                spans: Vec::new(),
                links: Vec::new(),
                hidden,
            };
        }
        if let Some(prose) = self.prose(n) {
            if self.prose_uses_raw(n, &prose) {
                let (range, _, hidden) = window(&prose.source, clamp);
                return Shown {
                    text: prose.source[range].to_owned(),
                    spans: Vec::new(),
                    links: Vec::new(),
                    hidden,
                };
            }
            let doc = prose.project(n.arr("links"));
            return Shown {
                text: doc.text,
                spans: doc.spans,
                links: doc.links,
                hidden: 0,
            };
        }
        match n.kind.as_str() {
            "diff" => DiffInput::of(n).shown(clamp, false).0,
            kind if line_kind(kind) => self.shown_lines(n, syn, clamp),
            _ => {
                let (text, mut spans) = if n.arr("spans").is_empty() {
                    (clean(n.text()).into_owned(), Vec::new())
                } else {
                    spans_text(n)
                };
                // omp leaves a question's links to whoever draws it.
                let links = if n.role_under("omp.ask") || n.role_under("omp.swipe") {
                    url_links(&text, &mut spans)
                } else {
                    Vec::new()
                };
                Shown {
                    text,
                    spans,
                    links,
                    hidden: 0,
                }
            }
        }
    }

    pub(super) fn shown_diff(&self, n: &SNode, paint: bool) -> (Shown, Vec<DiffRow>) {
        DiffInput::of(n).shown(self.clamp_of(n), paint)
    }

    fn shown_lines(
        &self,
        n: &SNode,
        syn: Option<(&Entity<Deck>, &App)>,
        clamp: Option<Clamp>,
    ) -> Shown {
        let terminal = matches!(n.kind.as_str(), "ansi" | "rows");
        let raw = if terminal {
            ansi_source(n)
        } else {
            Cow::Borrowed(n.text())
        };
        let (range, first, hidden) = window(&raw, clamp);
        let prefix = &raw[..range.start];
        let slice = &raw[range];
        if terminal {
            let mut result = terminal_window(prefix, slice, syn.is_some());
            result.hidden = hidden;
            return result;
        }
        let mut spans: Highlights = Vec::new();
        let hl = syn.and_then(|(deck, cx)| {
            deck.read(cx)
                .desktop
                .syntax(&self.syntax, &n.id, n.gen_, || desktop::Source {
                    lang: n.str("lang").unwrap_or_default().into(),
                    path: n.str("path").unwrap_or_default().into(),
                    lines: raw.lines().map(str::to_owned).collect(),
                    resets: vec![],
                })
        });
        if let Some(hl) = hl {
            syntax_spans(&hl, slice, first, 0, &mut spans);
        }
        Shown {
            text: slice.to_owned(),
            spans,
            links: Vec::new(),
            hidden,
        }
    }
}

// ---- markdown ----------------------------------------------------------------------------------

pub(super) fn syntax_spans(
    hl: &desktop::Hl,
    slice: &str,
    first: usize,
    offset: usize,
    spans: &mut Highlights,
) {
    let mut pos = offset;
    for (k, s) in slice.split_inclusive('\n').enumerate() {
        let raw = s.trim_end_matches(['\r', '\n']);
        if let Some(tokens) = hl.line(first + k, raw) {
            let mut start = pos;
            for token in tokens {
                let len = token.end as usize;
                let end = pos + len;
                if end > start && raw.is_char_boundary(len) {
                    spans.push((
                        start..end,
                        HighlightStyle {
                            color: Some(rgb(color(token.tok)).into()),
                            ..Default::default()
                        },
                    ));
                    start = end;
                }
            }
        }
        pos += s.len();
    }
}

pub(crate) fn markdown(source: &str) -> (String, Highlights) {
    let (text, spans, _) = markdown_links(source);
    (text, spans)
}

/// Starts a block: a blank line after whatever came before.
fn block(out: &mut String) {
    if out.is_empty() {
        return;
    }
    while !out.ends_with("\n\n") {
        out.push('\n');
    }
}

fn line_end(out: &mut String) {
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
}

pub(super) fn markdown_links(source: &str) -> (String, Highlights, Links) {
    if let Some(doc) = rich_markdown::Markdown::parse_rich(source) {
        (doc.text, doc.spans, doc.links)
    } else {
        parse_markdown(source, None)
    }
}

pub(super) fn parse_markdown(
    source: &str,
    blocks: Option<&mut Vec<rich_markdown::Block>>,
) -> (String, Highlights, Links) {
    let mut out = String::with_capacity(source.len());
    let mut spans = Vec::new();
    let mut links = Vec::new();
    append_markdown(source, &[], blocks, &mut out, &mut spans, &mut links, None);
    (out, spans, links)
}

/// The source of `shown`, which the parser read from `source[at]`: the same characters where it
/// kept them (inside a code span's backticks, after skipped markup), else all of `at`.
fn origin(source: &str, at: Range<usize>, shown: &str, code: bool) -> Range<usize> {
    let raw = &source[at.clone()];
    if raw.ends_with(shown) {
        at.end - shown.len()..at.end
    } else if let Some(i) = raw.find(shown).filter(|_| code) {
        at.start + i..at.start + i + shown.len()
    } else {
        at
    }
}

/// Returns whether math or a color command was drawn, which only this projection understands.
pub(super) fn append_markdown(
    source: &str,
    schemes: &[Value],
    mut blocks: Option<&mut Vec<rich_markdown::Block>>,
    out: &mut String,
    spans: &mut Highlights,
    links: &mut Links,
    mut origins: Option<&mut Origins>,
) -> bool {
    use crate::preview::markup::{self, MAX_IMAGE_TAG, Raw};
    use pulldown_cmark::{CodeBlockKind, Event, Parser, Tag, TagEnd};
    use rich_markdown::{Block, Media};
    let base = out.len();
    let mut raw_until = 0;
    let mut raw_ends = Vec::new();
    let mut media_budget = 32;
    let mut markup_misses = 32;
    let mut bold = 0usize;
    let mut italic = false;
    let mut strike = false;
    let mut code_block = false;
    let mut diff_start = None;
    let mut code = None;
    let mut table = None;
    let mut cell = 0;
    let mut cells = 0;
    let mut quote = 0usize;
    let mut lists: Vec<Option<u64>> = Vec::new();
    let mut link: Option<(usize, String)> = None;
    let mut bare = Vec::new();
    let math = math::possible(source);
    let mut converted = false;
    // Where the paragraph, cell or item holding the current text begins and ends.
    let mut inline = 0..0;
    let mut in_cell = false;
    // Only unresolved shortcut references qualify. Real links and literal
    // examples inside code never reach this callback.
    let mut inference = None;
    let mut events = Parser::new_with_broken_link_callback(
        source,
        pulldown_cmark::Options::ENABLE_TABLES
            | pulldown_cmark::Options::ENABLE_TASKLISTS
            | pulldown_cmark::Options::ENABLE_STRIKETHROUGH,
        Some(|broken: pulldown_cmark::BrokenLink<'_>| {
            (broken.link_type == pulldown_cmark::LinkType::Shortcut
                && broken.reference.eq_ignore_ascii_case("inference"))
            .then(|| ("".into(), "".into()))
        }),
    )
    .into_offset_iter();
    while let Some((e, offset)) = events.next() {
        let consumed = offset.start < raw_until && offset.end <= raw_until;
        match &e {
            Event::Start(tag) if consumed => {
                raw_ends.push(tag.to_end());
                continue;
            }
            Event::End(tag) if raw_ends.last() == Some(tag) => {
                raw_ends.pop();
                continue;
            }
            // A structural close (such as a table cell ending immediately
            // after an image) still has to finish its enclosing projection.
            Event::End(_) => {}
            _ if consumed => continue,
            _ => {}
        }
        let start = out.len();
        let mut inline_code = false;
        let mut opened = false;
        // Bullets, rules and separators are drawn, not written.
        let read = matches!(
            &e,
            Event::Text(_)
                | Event::Code(_)
                | Event::Html(_)
                | Event::InlineHtml(_)
                | Event::Start(Tag::Image { .. })
        )
        .then(|| offset.clone());
        if let Event::Start(
            tag @ (Tag::Paragraph | Tag::Heading { .. } | Tag::Item | Tag::TableCell),
        ) = &e
        {
            inline = offset.clone();
            in_cell = matches!(tag, Tag::TableCell);
            opened = matches!(tag, Tag::Paragraph | Tag::Heading { .. });
        }
        match e {
            Event::Start(Tag::Paragraph) => {
                if lists.is_empty() {
                    block(out);
                } else {
                    line_end(out);
                }
                if quote > 0 {
                    out.push_str("▎ ");
                }
            }
            Event::Start(Tag::Heading { .. }) => {
                block(out);
                bold += 1;
            }
            Event::End(TagEnd::Heading(_)) => {
                bold = bold.saturating_sub(1);
                out.push('\n');
            }
            Event::Start(Tag::BlockQuote(_)) => {
                block(out);
                quote += 1;
            }
            Event::End(TagEnd::BlockQuote(_)) => quote = quote.saturating_sub(1),
            Event::Start(Tag::List(first)) => {
                if lists.is_empty() {
                    block(out);
                } else {
                    line_end(out);
                }
                lists.push(first);
            }
            Event::End(TagEnd::List(_)) => {
                lists.pop();
            }
            Event::Start(Tag::Item) => {
                line_end(out);
                for _ in 1..lists.len() {
                    out.push_str("  ");
                }
                match lists.last_mut() {
                    Some(Some(n)) => {
                        out.push_str(&format!("{n}. "));
                        *n += 1;
                    }
                    _ => out.push_str("• "),
                }
            }
            Event::End(TagEnd::Item) => line_end(out),
            Event::Start(Tag::Strong) => bold += 1,
            Event::End(TagEnd::Strong) => bold = bold.saturating_sub(1),
            Event::Start(Tag::Emphasis) => italic = true,
            Event::End(TagEnd::Emphasis) => italic = false,
            Event::Start(Tag::Strikethrough) => strike = true,
            Event::End(TagEnd::Strikethrough) => strike = false,
            Event::Start(Tag::CodeBlock(kind)) => {
                block(out);
                code_block = true;
                let language = match &kind {
                    CodeBlockKind::Indented => "",
                    CodeBlockKind::Fenced(spec) => {
                        spec.split_whitespace().next().unwrap_or_default()
                    }
                };
                diff_start = diff_language(language).then_some(out.len());
                if blocks.is_some() {
                    code = Some((out.len(), language.to_owned()));
                }
            }
            Event::End(TagEnd::CodeBlock) => {
                code_block = false;
                if let Some(from) = diff_start.take() {
                    highlight_diff(&out[from..], 0..out.len() - from, from, spans);
                }
                if let Some(blocks) = &mut blocks
                    && let Some((start, language)) = code.take()
                {
                    let end = out.len().saturating_sub(usize::from(out.ends_with('\n')));
                    blocks.push(rich_markdown::Block::Code {
                        range: start..end.max(start),
                        language,
                    });
                }
                line_end(out);
            }
            Event::Start(Tag::Table(alignment)) => {
                block(out);
                if blocks.is_some() {
                    table = Some((out.len(), alignment, Vec::new(), Vec::new(), Vec::new()));
                }
            }
            Event::Start(Tag::TableHead) => bold += 1,
            Event::Start(Tag::TableCell) => {
                if cells != 0 {
                    // Text copied across table cells keeps its columns.
                    out.push('\t');
                }
                cells += 1;
                cell = out.len();
            }
            Event::End(TagEnd::TableCell) => {
                if let Some((_, _, _, row, _)) = &mut table {
                    row.push(cell..out.len());
                }
            }
            Event::End(end @ (TagEnd::TableHead | TagEnd::TableRow)) => {
                if end == TagEnd::TableHead {
                    bold = bold.saturating_sub(1);
                }
                if let Some((_, _, rows, row, _)) = &mut table {
                    rows.push(std::mem::take(row));
                }
                cells = 0;
                out.push('\n');
            }
            Event::End(TagEnd::Table) => {
                if let Some(blocks) = &mut blocks
                    && let Some((start, alignment, rows, _, previews)) = table.take()
                {
                    blocks.push(rich_markdown::Block::Table {
                        range: start..out.len() - 1,
                        alignment,
                        rows,
                        previews,
                    });
                }
            }
            Event::TaskListMarker(done) => out.push_str(if done { "☑ " } else { "☐ " }),
            Event::Rule => {
                block(out);
                out.push_str("────────────────");
                out.push('\n');
            }
            Event::Start(Tag::Link {
                link_type: pulldown_cmark::LinkType::ShortcutUnknown,
                ..
            }) => {
                inference = Some(out.len());
                out.push('[');
                continue;
            }
            Event::Start(Tag::Link { dest_url, .. }) => link = Some((out.len(), dest_url.into())),
            Event::End(TagEnd::Link) if inference.is_some() => {
                out.push(']');
                if let Some(from) = inference.take() {
                    spans.push((
                        from..out.len(),
                        HighlightStyle {
                            color: Some(rgb(GOLD).into()),
                            background_color: Some(rgb(GOLD).alpha(0.10).into()),
                            ..Default::default()
                        },
                    ));
                }
                continue;
            }
            Event::End(TagEnd::Link) => {
                if let Some((from, url)) = link.take()
                    && out.len() > from
                    && rich_markdown::link_target(&url, schemes)
                {
                    links.push((from..out.len(), url));
                }
            }
            Event::Start(Tag::Image { dest_url, .. })
                if blocks.is_some() && media_budget > 0 && offset.len() <= MAX_IMAGE_TAG =>
            {
                let mut depth = 1;
                let mut alt = String::new();
                for (event, _) in events.by_ref() {
                    match event {
                        Event::End(TagEnd::Image) => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        Event::Start(Tag::Image { .. }) => depth += 1,
                        Event::Text(s) | Event::Code(s) if alt.len() < 256 => {
                            alt.push_str(&s[..s.floor_char_boundary(s.len().min(256 - alt.len()))]);
                        }
                        Event::SoftBreak | Event::HardBreak if alt.len() < 256 => alt.push(' '),
                        _ => {}
                    }
                }
                out.push_str(&source[offset.clone()]);
                let media = Media::ImageLink {
                    src: dest_url.into_string().into(),
                    alt: alt.into(),
                };
                let list = if let Some((_, _, _, _, previews)) = &mut table {
                    previews
                } else {
                    blocks.as_deref_mut().expect("preview projection")
                };
                list.push(Block::Preview {
                    range: start..out.len(),
                    media,
                });
                media_budget -= 1;
            }
            Event::Html(s) | Event::InlineHtml(s)
                if blocks.is_some() && media_budget > 0 && markup_misses > 0 =>
            {
                let mut at = offset.start.max(raw_until);
                // HTML events are raw bytes. The parser may emit one event per line of a
                // block or one per inline tag; the same source range works for both.
                if offset.len() != s.len() && at == offset.start {
                    out.push_str(&s);
                } else {
                    while at < offset.end && media_budget > 0 {
                        let leading = &source[at..offset.end];
                        let trim = leading.trim_start();
                        out.push_str(&leading[..leading.len() - trim.len()]);
                        at += leading.len() - trim.len();
                        if at == offset.end {
                            break;
                        }
                        let Some((len, raw)) = markup::at(&source[at..]) else {
                            markup_misses -= 1;
                            break;
                        };
                        let from = out.len();
                        out.push_str(&source[at..at + len]);
                        let media = match raw {
                            Raw::Drawing(format) => Media::Markup(format),
                            Raw::Image => Media::ImageTag,
                        };
                        let list = if let Some((_, _, _, _, previews)) = &mut table {
                            previews
                        } else {
                            blocks.as_deref_mut().expect("preview projection")
                        };
                        list.push(Block::Preview {
                            range: from..out.len(),
                            media,
                        });
                        at += len;
                        raw_until = at;
                        media_budget -= 1;
                    }
                    if at < offset.end {
                        out.push_str(&source[at..offset.end]);
                    }
                }
            }
            Event::HardBreak | Event::SoftBreak => out.push('\n'),
            Event::Code(s) => {
                out.push_str(&s);
                inline_code = true;
            }
            Event::Text(s) if !code_block && link.is_none() && inference.is_none() => {
                let mut plain = |s: &str, out: &mut String, bare: &mut Highlights| {
                    let start = out.len();
                    for (a, b) in desktop::url_ranges(s) {
                        let range = start + a..start + b;
                        links.push((range.clone(), s[a..b].to_owned()));
                        bare.push((
                            range,
                            HighlightStyle {
                                color: Some(rgb(BLUE).into()),
                                underline: Some(UnderlineStyle {
                                    thickness: px(1.),
                                    color: None,
                                    wavy: false,
                                }),
                                ..Default::default()
                            },
                        ));
                    }
                    out.push_str(s);
                };
                // An entity or a wrapped line's text is not its source, so nothing opens in it.
                if !math || s.len() != offset.len() {
                    plain(&s, out, &mut bare);
                } else {
                    let mut at = offset.start.max(raw_until);
                    // Markdown reads `\(` as an escape and keeps only the bracket.
                    let escape = usize::from(
                        at == offset.start
                            && s.starts_with(['(', '['])
                            && source[..at].ends_with('\\'),
                    );
                    let mut from = at - escape;
                    while let Some(span) = math::next(source, from..offset.end, inline.end) {
                        plain(&source[at..span.range.start.max(at)], out, &mut bare);
                        let alone = span.display
                            && lists.is_empty()
                            && quote == 0
                            && !in_cell
                            && source[inline.start..span.range.start].trim().is_empty()
                            && source[span.range.end..inline.end].trim().is_empty();
                        math::project(source, &span, alone, quote > 0, in_cell, out, &mut bare);
                        converted = true;
                        at = span.range.end;
                        from = at;
                        raw_until = at;
                        if at >= offset.end {
                            break;
                        }
                    }
                    if at < offset.end {
                        plain(&source[at..offset.end], out, &mut bare);
                    }
                }
            }
            Event::Html(s) | Event::InlineHtml(s) if raw_until > offset.start => {
                if offset.len() == s.len() {
                    out.push_str(&source[raw_until..offset.end]);
                }
            }
            Event::Text(s) | Event::Html(s) | Event::InlineHtml(s) => out.push_str(&s),
            _ => {}
        }
        if let Some(origins) = &mut origins
            && let Some(at) = read
            && out.len() > start
        {
            let from = origin(source, at, &out[start..], inline_code);
            origins.push((start..out.len(), from));
        }
        if out.len() > start && diff_start.is_none() && inference.is_none() {
            let mut st = HighlightStyle::default();
            if bold > 0 {
                st.font_weight = Some(FontWeight::BOLD);
            }
            if italic {
                st.font_style = Some(FontStyle::Italic);
            }
            if strike {
                st.strikethrough = Some(StrikethroughStyle {
                    thickness: px(1.),
                    color: None,
                });
            }
            if quote > 0 {
                st.color = Some(rgb(MUTED).into());
            }
            if code_block || inline_code {
                st.color = Some(rgb(TEAL).into());
                st.background_color = Some(code_wash().into());
            }
            if link.is_some() {
                st.color = Some(rgb(BLUE).into());
                st.underline = Some(UnderlineStyle {
                    thickness: px(1.),
                    color: None,
                    wavy: false,
                });
            }
            if st != HighlightStyle::default() {
                spans.push((start..out.len(), st));
            }
        }
        if math
            && opened
            && lists.is_empty()
            && quote == 0
            && let Some(span) = math::block(source, offset.start)
        {
            // Its lines may look like lists, headings or code; none of that is Markdown.
            let from = out.len();
            math::project(source, &span, true, false, false, out, &mut bare);
            if let Some(origins) = &mut origins
                && out.len() > from
            {
                origins.push((from..out.len(), span.range.clone()));
            }
            converted = true;
            let rest = &source[span.range.end..];
            raw_until = source.len() - rest.trim_start().len();
        }
    }
    // Preserve blank lines inside a final fence: its source range, Find and Copy
    // all address the same projected bytes, including in a nested card.
    let end = base + out[base..].trim_end_matches('\n').len();
    let end = match blocks.as_deref().and_then(|b| b.last()) {
        Some(rich_markdown::Block::Code { range, .. }) => end.max(range.end),
        _ => end,
    };
    out.truncate(end);
    fn trim<T>(items: &mut Vec<(Range<usize>, T)>, end: usize) {
        while items.last().is_some_and(|(range, _)| range.start >= end) {
            items.pop();
        }
        if let Some((range, _)) = items.last_mut() {
            range.end = range.end.min(end);
        }
    }
    if !bare.is_empty() {
        let at = spans.partition_point(|(r, _)| r.end <= base);
        let merged: Highlights = combine_highlights(spans.drain(at..), bare).collect();
        spans.extend(merged);
    }
    trim(spans, end);
    trim(links, end);
    if let Some(origins) = origins {
        while origins.last().is_some_and(|(shown, _)| shown.start >= end) {
            origins.pop();
        }
        if let Some((shown, from)) = origins.last_mut()
            && shown.end > end
        {
            if shown.len() == from.len() {
                from.end -= shown.end - end;
            }
            shown.end = end;
        }
    }
    converted
}

#[cfg(test)]
mod tests {
    use super::{Clamp, DiffInput, DiffKind, terminal_window};
    use gpui::FontWeight;
    use serde_json::json;

    #[test]
    fn progress_overwrites_and_osc_links_do_not_swallow_the_next_line() {
        let tail = terminal_window(
            "\x1b[1m\x1b]8;;https://example.org\x07earlier\n",
            "visible",
            true,
        );
        assert_eq!(tail.text, "visible");
        assert_eq!(tail.links[0].0, 0..7);
        assert_eq!(tail.spans[0].1.font_weight, Some(FontWeight::BOLD));
        let s = super::terminal_output(
            "Downloading 10%\rDone\x1b[K\nα \x1b]8;;https://example.org\x1b\\docs\x1b]8;;\x07 \x1b[38;5;196;3;9mred\x1b[0m!",
            true,
        );
        assert_eq!(s.text, "Done\nα docs red!");
        assert_eq!(&s.text[s.links[0].0.clone()], "docs");
        assert_eq!(s.links[0].1, "https://example.org");
        let (_, style) = s
            .spans
            .iter()
            .find(|(r, _)| &s.text[r.clone()] == "red")
            .unwrap();
        assert_eq!(style.color, Some(gpui::rgb(0xff0000).into()));
        assert!(style.font_style.is_some() && style.strikethrough.is_some());
        assert!(
            super::terminal_output("\x1b]8;;javascript:bad\x07no", true)
                .links
                .is_empty()
        );
    }

    #[test]
    fn prose_urls_exclude_punctuation_code_and_existing_links() {
        let (text, _, links) = super::markdown_links(
            "See https://a.test/a(b), `https://ignored.test` [https://label.test](https://b.test)",
        );
        assert_eq!(links.len(), 2);
        assert_eq!(&text[links[0].0.clone()], "https://a.test/a(b)");
        assert_eq!(links[1].1, "https://b.test");
    }

    #[test]
    fn inference_badges_leave_links_and_code_alone() {
        let (text, spans, links) =
            super::markdown_links("[INFERENCE] `[INFERENCE]` [INFERENCE](https://example.org)");
        assert_eq!(text, "[INFERENCE] [INFERENCE] INFERENCE");
        assert_eq!(&text[links[0].0.clone()], "INFERENCE");
        assert_eq!(
            spans
                .iter()
                .filter(|(_, style)| style.color == Some(super::rgb(super::GOLD).into()))
                .map(|(r, _)| &text[r.clone()])
                .collect::<Vec<_>>(),
            ["[INFERENCE]"]
        );
    }

    #[test]
    fn markdown_diff_preserves_copy_and_colors_only_changed_lines() {
        let raw = "-old α\n+new β\n keep\n--- a/x\n+++ b/x\n@@ -1 +1 @@\n--- old\n+++ new";
        let source = format!("Intro\n\n```diff x\n{raw}\n```\n\n```js\n-x\n```");
        let (text, spans) = super::markdown(&source);
        assert_eq!(text, format!("Intro\n\n{raw}\n\n-x"));
        let color = |needle: &str| {
            let at = text.find(needle).unwrap();
            spans
                .iter()
                .find(|(r, _)| r.contains(&at))
                .and_then(|(_, s)| s.color)
        };
        let red = Some(super::rgb(super::DANGER).into());
        let green = Some(super::rgb(super::TEAL).into());
        assert_eq!(color("-old"), red);
        assert_eq!(color("+new"), green);
        assert_eq!(color(" keep"), None);
        assert_eq!(color("--- a/x"), color("+++ b/x"));
        assert_eq!(color("--- old"), red);
        assert_eq!(color("+++ new"), green);
        assert_eq!(color("-x"), green);
    }

    #[test]
    fn structured_edit_preview_and_copy_use_the_same_rows_and_gutter_numbers() {
        let hunks = [
            json!({"oldStart": 98, "newStart": 101, "lines": [" keep", "--- old", "+++ new", "+🧪", " "]}),
            json!({"oldStart": 513, "newStart": 517, "lines": ["-gone", "\\ No newline at end of file"]}),
        ];
        let diff = DiffInput::Hunks(&hunks);
        let (preview, rows) = diff.shown(Some(Clamp::Head(3)), true);
        assert_eq!(preview.hidden, 5);
        assert_eq!(preview.text, " keep\n--- old\n+++ new");
        assert_eq!(
            rows.iter().map(|r| (r.kind, r.number)).collect::<Vec<_>>(),
            [
                (DiffKind::Ctx, Some(101)),
                (DiffKind::Del, Some(99)),
                (DiffKind::Add, Some(102))
            ],
        );
        let (full, _) = diff.shown(None, false);
        assert_eq!(
            full.text,
            " keep\n--- old\n+++ new\n+🧪\n \n@@ -513 +517 @@\n-gone\n\\ No newline at end of file",
        );
        let (tail, rows) = diff.shown(Some(Clamp::Tail(2)), true);
        assert_eq!(tail.hidden, 6);
        assert_eq!(tail.text, "-gone\n\\ No newline at end of file");
        assert_eq!(rows[0].number, Some(513));
        let (empty, _) = diff.shown(Some(Clamp::Head(0)), false);
        assert_eq!((empty.text.as_str(), empty.hidden), ("", 8));
    }

    #[test]
    fn unified_fallback_recognizes_file_headers_and_numbers_tail_rows() {
        let diff = DiffInput::Unified(
            "--- a/file\r\n+++ b/file\r\n@@ -9,2 +14,2 @@\r\n--- old\r\n+++ new\r\n keep\r\n",
        );
        let (_, rows) = diff.shown(None, true);
        assert_eq!(rows[0].kind, DiffKind::Meta);
        assert_eq!(rows[1].kind, DiffKind::Meta);
        let (tail, rows) = diff.shown(Some(Clamp::Tail(3)), true);
        assert_eq!(tail.text, "--- old\n+++ new\n keep");
        assert_eq!(
            rows.iter().map(|r| (r.kind, r.number)).collect::<Vec<_>>(),
            [
                (DiffKind::Del, Some(9)),
                (DiffKind::Add, Some(14)),
                (DiffKind::Ctx, Some(15))
            ],
        );
    }
}
