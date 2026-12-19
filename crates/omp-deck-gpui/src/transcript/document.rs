use super::{
    rgb,
    selection::{CopyText, Mark, Selection},
};
use crate::{
    Deck,
    chrome::*,
    live::{
        explorer::{Finder, Place, Scope, reveal_layout},
        rich_markdown::{Choices, Controls, Markdown as RichMarkdown},
    },
};
use desktop::Tok;
use gpui::{prelude::*, *};
use pulldown_cmark::{Alignment, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use std::{
    cell::RefCell,
    collections::HashMap,
    ops::Range,
    sync::atomic::{AtomicU32, Ordering},
};

type Spans = Vec<(Range<usize>, HighlightStyle)>;

/// UI state outlives the parsed-document cache. Its key is the reader's source item, not the
/// position of a history fragment, which can move when earlier items expand.
#[derive(Default)]
pub(super) struct RichRows(RefCell<HashMap<u64, RichRow>>);

#[derive(Clone)]
pub(super) struct RichRow {
    node: u32,
    choices: Choices,
}

impl RichRows {
    pub fn row(&self, key: u64) -> RichRow {
        // Live Markdown uses the TSP node ordinal; reader IDs occupy their own range.
        static NEXT_NODE: AtomicU32 = AtomicU32::new(1 << 31);
        self.0
            .borrow_mut()
            .entry(key)
            .or_insert_with(|| RichRow {
                node: NEXT_NODE.fetch_add(1, Ordering::Relaxed),
                choices: Choices::default(),
            })
            .clone()
    }

    pub fn choices(&self, key: u64) -> Option<Choices> {
        self.0.borrow().get(&key).map(|row| row.choices.clone())
    }

    pub fn is_raw(&self, key: u64) -> bool {
        self.choices(key)
            .and_then(|choices| choices.get(crate::live::prose::RAW_VIEW))
            == Some(1)
    }

    pub fn set_raw(&self, key: u64, raw: bool) {
        self.row(key)
            .choices
            .set(crate::live::prose::RAW_VIEW, usize::from(raw));
    }

    pub fn retain(&mut self, mut keep: impl FnMut(u64) -> bool) {
        self.0.get_mut().retain(|&key, _| keep(key));
    }
}

impl RichRow {
    pub fn controls(
        &self,
        reveal: Option<usize>,
        remeasure: impl Fn(&mut App) + 'static,
    ) -> Controls<'_> {
        let choices = self.choices.clone();
        Controls::new(self.node, &self.choices, reveal, move |id, value, cx| {
            choices.set(id, value);
            remeasure(cx);
        })
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Format(u8);
impl Format {
    const BOLD: u8 = 1;
    const EMPHASIS: u8 = 2;
    const STRIKE: u8 = 4;
    const CODE: u8 = 8;
    const LINK: u8 = 16;

    fn has(self, flag: u8) -> bool {
        self.0 & flag != 0
    }

    fn highlight(self) -> HighlightStyle {
        let mut style = HighlightStyle::default();
        if self.has(Self::BOLD) {
            style.font_weight = Some(FontWeight::BOLD);
        }
        if self.has(Self::EMPHASIS) {
            style.font_style = Some(FontStyle::Italic);
        }
        if self.has(Self::STRIKE) {
            style.strikethrough = Some(StrikethroughStyle {
                thickness: px(1.),
                color: None,
            });
        }
        if self.has(Self::CODE) {
            style.background_color = Some(code_wash().into());
            style.color = Some(rgb(TEAL).into());
        }
        if self.has(Self::LINK) {
            style.color = Some(rgb(BLUE).into());
            style.underline = Some(UnderlineStyle {
                thickness: px(1.),
                color: None,
                wavy: false,
            });
        }
        style
    }
}

#[derive(Default)]
struct Inline {
    text: SharedString,
    formats: Vec<(Range<usize>, Format)>,
    links: Vec<(Range<usize>, SharedString)>,
}

#[derive(Default)]
struct InlineBuilder {
    text: String,
    formats: Vec<(Range<usize>, Format)>,
    links: Vec<(Range<usize>, SharedString)>,
}

impl InlineBuilder {
    fn push(&mut self, text: &str, style: Format) {
        if text.is_empty() {
            return;
        }
        let start = self.text.len();
        self.text.push_str(text);
        if style == Format::default() {
            return;
        }
        let end = self.text.len();
        if let Some((range, prior)) = self.formats.last_mut()
            && *prior == style
            && range.end == start
        {
            range.end = end;
        } else {
            self.formats.push((start..end, style));
        }
    }

    fn finish(self) -> Inline {
        Inline {
            text: self.text.into(),
            formats: self.formats,
            links: self.links,
        }
    }
}

pub(super) struct Block(Kind);

/// A window into one block. Long blocks occupy several list rows without retaining another
/// copy of their source; copy and hit-testing use the same ranges as the mounted fragments.
pub(super) enum Fragment {
    Whole,
    Prose(Range<usize>),
    Code { bytes: Range<usize>, line: usize },
    Table(Range<usize>),
}

const TEXT_SLICE: usize = 3_072;
const CODE_LINES: usize = 40;
const TABLE_ROWS: usize = 12;

fn text_cut(text: &str, start: usize) -> usize {
    let limit = text.floor_char_boundary((start + TEXT_SLICE).min(text.len()));
    if limit == text.len() {
        return limit;
    }
    text[start..limit]
        .char_indices()
        .rev()
        .take_while(|(i, _)| *i > TEXT_SLICE / 2)
        .find(|(_, ch)| ch.is_whitespace())
        .map_or(limit, |(i, ch)| start + i + ch.len_utf8())
}

fn relative_range(span: &Range<usize>, part: &Range<usize>) -> Option<Range<usize>> {
    let start = span.start.max(part.start);
    let end = span.end.min(part.end);
    (start < end).then(|| start - part.start..end - part.start)
}

enum Kind {
    Prose {
        body: Inline,
        heading: Option<HeadingLevel>,
        quote: bool,
        indent: usize,
    },
    Code {
        text: SharedString,
        language: SharedString,
    },
    Table {
        alignment: Vec<Alignment>,
        rows: Vec<Vec<Inline>>,
    },
    Rich(Box<RichMarkdown>),
    Rule,
}

#[derive(Default)]
pub(super) struct Document(pub Vec<Block>);

#[derive(Default)]
struct Markdown {
    document: Document,
    inline: InlineBuilder,
    heading: Option<HeadingLevel>,
    quotes: usize,
    lists: Vec<Option<u64>>,
    prefix: bool,
    emphasis: [usize; 3],
    anchor: Option<(usize, SharedString)>,
    code: Option<(String, SharedString)>,
    table: Option<(Vec<Alignment>, Vec<Vec<Inline>>)>,
    cells: Vec<Inline>,
}

impl Document {
    pub fn markdown(source: &str) -> Self {
        if let Some(markdown) = RichMarkdown::parse_rich(source) {
            return Self(vec![Block(Kind::Rich(Box::new(markdown)))]);
        }
        let mut md = Markdown::default();
        for event in Parser::new_ext(
            source,
            Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS | Options::ENABLE_STRIKETHROUGH,
        ) {
            md.event(event);
        }
        md.flush();
        md.document
    }

    pub fn literal(text: &str, language: &'static str) -> Self {
        if text.is_empty() {
            return Self::default();
        }
        Self(vec![Block(Kind::Code {
            text: text.to_owned().into(),
            language: language.into(),
        })])
    }

    pub fn copy(
        &self,
        out: &mut CopyText,
        row: usize,
        start: usize,
        end: usize,
        choices: Option<&Choices>,
    ) {
        for block in start..=end.min(self.0.len().saturating_sub(1)) {
            if let Some(content) = self.0.get(block) {
                content.copy(out, row, block, choices);
            }
        }
    }
}

impl Markdown {
    fn flush(&mut self) {
        self.prefix = false;
        if self.inline.text.is_empty() {
            return;
        }
        self.document.0.push(Block(Kind::Prose {
            body: std::mem::take(&mut self.inline).finish(),
            heading: self.heading.take(),
            quote: self.quotes > 0,
            indent: self.lists.len().saturating_sub(1),
        }));
    }

    fn push(&mut self, text: &str, code: bool) {
        let [bold, emphasis, strike] = self.emphasis;
        let mut style = u8::from(code) * Format::CODE;
        style |= if bold > 0 { Format::BOLD } else { 0 };
        style |= if emphasis > 0 { Format::EMPHASIS } else { 0 };
        style |= if strike > 0 { Format::STRIKE } else { 0 };
        style |= if self.anchor.is_some() {
            Format::LINK
        } else {
            0
        };
        self.inline.push(text, Format(style));
    }

    fn event(&mut self, event: Event<'_>) {
        match event {
            Event::Start(Tag::Paragraph) => {
                if !self.prefix {
                    self.flush();
                }
                self.prefix = false;
            }
            Event::Start(Tag::Heading { level, .. }) => {
                self.flush();
                self.heading = Some(level);
            }
            Event::End(TagEnd::Paragraph | TagEnd::Item) => self.flush(),
            Event::End(TagEnd::Heading(_)) => {
                self.flush();
                self.heading = None;
            }
            Event::Start(Tag::BlockQuote(_)) => {
                self.flush();
                self.quotes += 1;
            }
            Event::End(TagEnd::BlockQuote(_)) => {
                self.flush();
                self.quotes -= 1;
            }
            Event::Start(Tag::List(number)) => {
                self.flush();
                self.lists.push(number);
            }
            Event::End(TagEnd::List(_)) => {
                self.flush();
                self.lists.pop();
            }
            Event::Start(Tag::Item) => {
                self.flush();
                if let Some(Some(index)) = self.lists.last_mut() {
                    self.inline.push(&format!("{index}. "), Format::default());
                    *index = index.saturating_add(1);
                } else {
                    self.inline.push("•  ", Format::default());
                }
                self.prefix = true;
            }
            Event::TaskListMarker(done) => self.push(if done { "☑  " } else { "☐  " }, false),
            Event::Start(Tag::Strong) => self.emphasis[0] += 1,
            Event::End(TagEnd::Strong) => self.emphasis[0] -= 1,
            Event::Start(Tag::Emphasis) => self.emphasis[1] += 1,
            Event::End(TagEnd::Emphasis) => self.emphasis[1] -= 1,
            Event::Start(Tag::Strikethrough) => self.emphasis[2] += 1,
            Event::End(TagEnd::Strikethrough) => self.emphasis[2] -= 1,
            Event::Start(Tag::CodeBlock(kind)) => {
                self.flush();
                let language = match kind {
                    CodeBlockKind::Indented => "".into(),
                    CodeBlockKind::Fenced(info) => info
                        .split_whitespace()
                        .next()
                        .unwrap_or_default()
                        .to_owned()
                        .into(),
                };
                self.code = Some((String::new(), language));
            }
            Event::End(TagEnd::CodeBlock) => {
                if let Some((mut text, language)) = self.code.take() {
                    if text.ends_with('\n') {
                        text.pop();
                    }
                    self.document.0.push(Block(Kind::Code {
                        text: text.into(),
                        language,
                    }));
                }
            }
            Event::Start(Tag::Table(alignment)) => {
                self.flush();
                self.table = Some((alignment, Vec::new()));
            }
            Event::End(TagEnd::TableCell) => {
                self.cells.push(std::mem::take(&mut self.inline).finish())
            }
            Event::End(TagEnd::TableHead | TagEnd::TableRow) => {
                if let Some((_, rows)) = &mut self.table {
                    rows.push(std::mem::take(&mut self.cells));
                }
            }
            Event::End(TagEnd::Table) => {
                if let Some((alignment, rows)) = self.table.take() {
                    self.document.0.push(Block(Kind::Table { alignment, rows }));
                }
            }
            Event::Rule => {
                self.flush();
                self.document.0.push(Block(Kind::Rule));
            }
            Event::Start(Tag::Link { dest_url, .. }) => {
                if dest_url.starts_with("https://")
                    || dest_url.starts_with("http://")
                    || dest_url.starts_with("mailto:")
                {
                    self.anchor = Some((self.inline.text.len(), dest_url.to_string().into()));
                }
            }
            Event::End(TagEnd::Link) => {
                if let Some((start, url)) = self.anchor.take()
                    && start < self.inline.text.len()
                {
                    self.inline.links.push((start..self.inline.text.len(), url));
                }
            }
            Event::SoftBreak => self.push(" ", false),
            Event::HardBreak => self.push("\n", false),
            Event::Code(text) => self.push(&text, true),
            Event::Text(text) | Event::Html(text) | Event::InlineHtml(text) => {
                if let Some((code, _)) = &mut self.code {
                    code.push_str(&text);
                } else {
                    self.push(&text, false);
                }
            }
            _ => {}
        }
    }
}

impl Block {
    pub fn fragments(&self, mut add: impl FnMut(Fragment)) {
        match &self.0 {
            Kind::Prose { body, .. } if body.text.len() > TEXT_SLICE => {
                let mut start = 0;
                while start < body.text.len() {
                    let end = text_cut(&body.text, start);
                    add(Fragment::Prose(start..end));
                    start = end;
                }
            }
            Kind::Code { text, .. } => {
                let mut start = 0;
                let mut line = 0;
                while start < text.len() {
                    let mut end = text_cut(text, start);
                    if let Some((i, _)) = text[start..end].match_indices('\n').nth(CODE_LINES - 1) {
                        end = start + i + 1;
                    } else if end < text.len()
                        && let Some(i) = text[start..end].rfind('\n')
                        && i >= (end - start) / 2
                    {
                        end = start + i + 1;
                    }
                    if start == 0 && end == text.len() {
                        add(Fragment::Whole);
                        return;
                    }
                    add(Fragment::Code {
                        bytes: start..end,
                        line,
                    });
                    line += text.as_bytes()[start..end]
                        .iter()
                        .filter(|&&b| b == b'\n')
                        .count();
                    start = end;
                }
            }
            Kind::Table { rows, .. } if rows.len() > TABLE_ROWS => {
                for start in (0..rows.len()).step_by(TABLE_ROWS) {
                    add(Fragment::Table(start..(start + TABLE_ROWS).min(rows.len())));
                }
            }
            _ => add(Fragment::Whole),
        }
    }

    pub fn is_heading(&self) -> bool {
        matches!(
            self.0,
            Kind::Prose {
                heading: Some(_),
                ..
            }
        )
    }

    pub fn visit_text(&self, mut visit: impl FnMut(usize, &str)) {
        match &self.0 {
            Kind::Table { rows, .. } => {
                for (piece, cell) in rows.iter().flatten().enumerate() {
                    visit(piece, &cell.text);
                }
            }
            _ => {
                if let Some(text) = self.text_at(0) {
                    visit(0, text);
                }
            }
        }
    }

    pub fn text_at(&self, piece: usize) -> Option<&str> {
        match &self.0 {
            Kind::Prose { body, .. } if piece == 0 => Some(&body.text),
            Kind::Code { text, .. } if piece == 0 => Some(text),
            Kind::Rich(markdown) if piece == 0 => Some(&markdown.text),
            Kind::Table { rows, .. } => rows
                .iter()
                .flatten()
                .nth(piece)
                .map(|cell| cell.text.as_ref()),
            _ => None,
        }
    }

    pub fn reveal(&self, rows: &RichRows, row: usize, offset: usize) -> bool {
        if let Kind::Rich(markdown) = &self.0 {
            markdown.reveal(&rows.row(row as u64).choices, offset)
        } else {
            false
        }
    }

    pub fn copy(&self, out: &mut CopyText, row: usize, block: usize, choices: Option<&Choices>) {
        self.copy_fragment(&Fragment::Whole, out, row, block, choices);
    }

    pub fn copy_fragment(
        &self,
        part: &Fragment,
        out: &mut CopyText,
        row: usize,
        block: usize,
        choices: Option<&Choices>,
    ) {
        let mut at = Mark {
            row,
            block,
            piece: 0,
            byte: 0,
        };
        match &self.0 {
            Kind::Prose { body, .. } => match part {
                Fragment::Prose(bytes) => out.push_separated(
                    at,
                    &body.text[bytes.clone()],
                    "\n\n",
                    if bytes.start == 0 { "\n\n" } else { "" },
                ),
                _ => out.push(at, &body.text, "\n\n"),
            },
            Kind::Code { text, .. } => {
                let bytes = match part {
                    Fragment::Code { bytes, .. } => bytes.clone(),
                    _ => 0..text.len(),
                };
                let shown = code_display(text, &bytes);
                out.push_separated(
                    at,
                    &text[shown],
                    "\n\n",
                    if bytes.start == 0 {
                        "\n\n"
                    } else if text.as_bytes()[bytes.start - 1] == b'\n' {
                        "\n"
                    } else {
                        ""
                    },
                );
            }
            Kind::Table { rows, .. } => {
                let span = match part {
                    Fragment::Table(rows) => rows.clone(),
                    _ => 0..rows.len(),
                };
                let row_separator = if span.start == 0 { "\n\n" } else { "\n" };
                for (r, cells) in rows[span].iter().enumerate() {
                    for (c, cell) in cells.iter().enumerate() {
                        let separator = match (r, c) {
                            (0, 0) => "\n\n",
                            (_, 0) => "\n",
                            _ => "\t",
                        };
                        out.push_separated(at, &cell.text, separator, row_separator);
                        at.piece += 1;
                    }
                }
            }
            Kind::Rich(markdown) => {
                let hidden = if let Some(choices) = choices {
                    markdown.hidden_ranges(choices)
                } else {
                    markdown.hidden_ranges(&Choices::default())
                };
                out.push_visible(at, &markdown.text, &hidden);
            }
            Kind::Rule => {}
        }
    }

    pub fn render(&self, at: Mark, draw: &Draw<'_>) -> Div {
        self.render_fragment(&Fragment::Whole, at, draw)
    }

    pub fn render_fragment(&self, part: &Fragment, at: Mark, draw: &Draw<'_>) -> Div {
        match &self.0 {
            Kind::Prose {
                body,
                heading,
                quote,
                indent,
            } => {
                let text = div()
                    .ml(rems(*indent as f32 * 0.8))
                    .line_height(relative(1.55))
                    .when(*quote, |el| {
                        el.border_l_2()
                            .border_color(rgb(BLUE))
                            .pl_3()
                            .text_color(rgb(MUTED))
                    })
                    .when_some(*heading, |el, level| {
                        el.font_weight(FontWeight::SEMIBOLD)
                            .text_size(rems(match level {
                                HeadingLevel::H1 => 1.52,
                                HeadingLevel::H2 => 1.26,
                                _ => 1.09,
                            }))
                    });
                match part {
                    Fragment::Prose(bytes) => draw.inline_range(text, body, at, bytes.clone()),
                    _ => draw.inline(text, body, at),
                }
            }
            Kind::Code { text, language } => {
                let (bytes, line) = match part {
                    Fragment::Code { bytes, line } => (bytes.clone(), *line),
                    _ => (0..text.len(), 0),
                };
                let first = bytes.start == 0;
                let last = bytes.end == text.len();
                let shown = code_display(text, &bytes);
                let body = div()
                    .px_3()
                    .when(first, |b| b.pt_2())
                    .when(last, |b| b.pb_2())
                    .font_family(output_family())
                    .text_size(rems(0.88))
                    .line_height(relative(1.55));
                let spans = draw.syntax(at, text, language, &shown, line);
                let visible = if shown == (0..text.len()) {
                    text.clone()
                } else if shown.is_empty() {
                    // A fragment containing only a line break still occupies one line.
                    "\u{200b}".into()
                } else {
                    text[shown].to_owned().into()
                };
                column()
                    .when(first, |c| c.rounded_t_lg().border_t_1())
                    .when(last, |c| c.rounded_b_lg().border_b_1())
                    .border_l_1()
                    .border_r_1()
                    .border_color(rgb(LINE))
                    .bg(rgb(0x0b1523))
                    .overflow_hidden()
                    .when(first, |d| {
                        let source = text.clone();
                        let title = if language.is_empty() {
                            "Code".into()
                        } else {
                            language.clone()
                        };
                        d.child(
                            row()
                                .bg(code_wash())
                                .px_3()
                                .py_1()
                                .border_b_1()
                                .border_color(rgb(LINE))
                                .child(
                                    label(title)
                                        .font_family(output_family())
                                        .truncate()
                                        .flex_1(),
                                )
                                .child(copy_block(
                                    format!("copy-code-{}-{}", at.row, at.block),
                                    "Copy code",
                                    move |_| Some(source.to_string()),
                                )),
                        )
                    })
                    .child(draw.text(body, visible, at, spans, &[], std::iter::empty()))
            }
            Kind::Table { rows, alignment } => {
                let span = match part {
                    Fragment::Table(rows) => rows.clone(),
                    _ => 0..rows.len(),
                };
                let mut table = column()
                    .when(span.start == 0, |c| c.rounded_t_lg().border_t_1())
                    .when(span.end == rows.len(), |c| c.rounded_b_lg().border_b_1())
                    .border_l_1()
                    .border_r_1()
                    .border_color(rgb(LINE))
                    .overflow_hidden();
                let mut piece = 0;
                for r in span {
                    let cells = &rows[r];
                    let mut line = div()
                        .flex()
                        .items_stretch()
                        .min_w_0()
                        .when(r != 0, |el| el.border_t_1().border_color(rgb(LINE)))
                        .when(r == 0, |el| {
                            el.bg(rgb(SELECT)).font_weight(FontWeight::SEMIBOLD)
                        })
                        .when(r > 0 && r % 2 == 0, |el| el.bg(rgb(0x0b1523)));
                    for (c, cell) in cells.iter().enumerate() {
                        let body = div()
                            .flex_1()
                            .min_w_0()
                            .px_2()
                            .py_1()
                            .when(c != 0, |el| el.border_l_1().border_color(rgb(LINE)))
                            .text_align(match alignment.get(c) {
                                Some(Alignment::Center) => TextAlign::Center,
                                Some(Alignment::Right) => TextAlign::Right,
                                _ => TextAlign::Left,
                            });
                        line = line.child(draw.inline(body, cell, Mark { piece, ..at }));
                        piece += 1;
                    }
                    table = table.child(line);
                }
                table
            }
            Kind::Rich(markdown) => draw.rich(markdown, at),
            Kind::Rule => div().h(px(1.)).bg(rgb(LINE)),
        }
    }
}

fn code_display(text: &str, bytes: &Range<usize>) -> Range<usize> {
    // The next list row supplies the visual line break; copy joins the fragments with it.
    let ends_line = bytes.end < text.len() && text.as_bytes()[bytes.end - 1] == b'\n';
    bytes.start..bytes.end - usize::from(ends_line)
}

#[derive(Clone, Copy)]
pub(super) enum Target {
    Agent(desktop::fleet::PopupTab),
    History { epoch: u64, revision: u64 },
}

pub(super) struct Draw<'a> {
    pub view: WeakEntity<Deck>,
    pub target: Target,
    pub list: &'a ListState,
    pub rich_rows: &'a RichRows,
    pub rich_key: u64,
    /// The item and block holding this text, independent of the row of a mounted fragment.
    pub syntax_origin: Option<(usize, usize)>,
    pub selection: Option<Selection>,
    pub finder: Option<&'a Finder>,
    pub syntax: &'a desktop::SyntaxCache,
    pub generation: u64,
    pub desktop: &'a desktop::Desktop,
    pub project_root: Option<&'a std::path::Path>,
}

struct TextFragment {
    control_title: bool,
    at: Mark,
    offset: usize,
    len: usize,
    pending: Option<(Scope, (u64, Place))>,
}

impl Draw<'_> {
    fn rich(&self, markdown: &RichMarkdown, at: Mark) -> Div {
        let row = self.rich_rows.row(self.rich_key);
        let view = self.view.clone();
        let list = self.list.clone();
        let target = self.target;
        let text_len = markdown.text.len();
        let search = self.search(at);
        let pending = search.and_then(|(finder, scope, part)| Some((scope, finder.pending(part)?)));
        let matches = search.map_or_else(Vec::new, |(finder, _, part)| {
            finder.highlights(part, text_len, None)
        });
        let selection = self.selection.and_then(|s| s.range(at, &markdown.text));
        let controls = row.controls(pending.map(|(_, (_, at))| at.start), move |cx| {
            let _ = view.update(cx, |deck, cx| {
                if let Target::History { epoch, revision } = target
                    && deck.trails_reader((epoch, revision)).is_none()
                {
                    return;
                }
                if at.row < list.item_count() {
                    list.remeasure_items(at.row..at.row + 1);
                    cx.notify();
                }
            });
        });
        markdown.render(
            controls.project_root(self.project_root),
            |el, text, mut spans, links, range| {
                if !matches.is_empty() {
                    let first = matches.partition_point(|(hit, _)| hit.end <= range.start);
                    let hits = matches[first..]
                        .iter()
                        .take_while(|(hit, _)| hit.start < range.end)
                        .filter_map(|(hit, style)| Some((relative_range(hit, &range)?, *style)));
                    spans = combine_highlights(spans, hits).collect();
                }
                if let Some(selection) = selection.as_ref().and_then(|s| relative_range(s, &range))
                {
                    spans = selected_spans(spans, selection);
                }
                let pending = pending
                    .filter(|(_, (_, at))| range.contains(&at.start))
                    .map(|(scope, (stamp, mut at))| {
                        at.start -= range.start;
                        (scope, (stamp, at))
                    });
                let fragment = TextFragment {
                    control_title: markdown.control_title(&range),
                    at,
                    offset: range.start,
                    len: text_len,
                    pending,
                };
                let empty = text.is_empty();
                let styled = StyledText::new(text).with_highlights(spans);
                if empty {
                    let layout = styled.layout().clone();
                    (el.child(styled), layout)
                } else {
                    self.interactive(el, styled, links, fragment)
                }
            },
        )
    }

    fn search(&self, at: Mark) -> Option<(&Finder, Scope, Place)> {
        match (self.finder, self.target) {
            (Some(finder), Target::Agent(tab)) if finder.painting() => {
                let block = at.block + usize::from(tab == desktop::fleet::PopupTab::Transcript);
                Some((
                    finder,
                    Scope::Agent(tab),
                    Place::at(at.row, block, at.piece),
                ))
            }
            _ => None,
        }
    }

    fn inline(&self, el: Div, inline: &Inline, at: Mark) -> Div {
        let spans = inline
            .formats
            .iter()
            .map(|(r, f)| (r.clone(), f.highlight()))
            .collect();
        let mono = inline
            .formats
            .iter()
            .filter(|(_, f)| f.has(Format::CODE))
            .map(|(r, _)| (r.clone(), output_family().into()));
        self.text(el, inline.text.clone(), at, spans, &inline.links, mono)
    }

    fn inline_range(&self, el: Div, inline: &Inline, at: Mark, part: Range<usize>) -> Div {
        let spans = inline
            .formats
            .iter()
            .filter_map(|(r, f)| Some((relative_range(r, &part)?, f.highlight())))
            .collect();
        let mono = inline
            .formats
            .iter()
            .filter(|(_, f)| f.has(Format::CODE))
            .filter_map(|(r, _)| Some((relative_range(r, &part)?, output_family().into())));
        let links: Vec<_> = inline
            .links
            .iter()
            .filter_map(|(r, url)| Some((relative_range(r, &part)?, url.clone())))
            .collect();
        self.text(
            el,
            inline.text[part.clone()].to_owned().into(),
            at,
            spans,
            &links,
            mono,
        )
    }

    fn text(
        &self,
        el: Div,
        text: SharedString,
        at: Mark,
        spans: Spans,
        links: &[(Range<usize>, SharedString)],
        mono: impl IntoIterator<Item = (Range<usize>, SharedString)>,
    ) -> Div {
        if text.is_empty() {
            return el;
        }
        let search = self.search(at);
        let spans = if let Some((finder, _, part)) = search {
            combine_highlights(spans, finder.highlights(part, text.len(), None)).collect()
        } else {
            spans
        };
        let spans = if let Some(r) = self
            .selection
            .and_then(|s| s.range(at, &text))
            .filter(|r| !r.is_empty())
        {
            selected_spans(spans, r)
        } else {
            spans
        };
        let len = text.len();
        let styled = StyledText::new(text)
            .with_highlights(spans)
            .with_font_family_overrides(mono);
        let fragment = TextFragment {
            control_title: false,
            at,
            offset: 0,
            len,
            pending: search.and_then(|(finder, scope, part)| Some((scope, finder.pending(part)?))),
        };
        self.interactive(el.whitespace_normal(), styled, links.to_vec(), fragment)
            .0
    }

    fn interactive(
        &self,
        el: Div,
        styled: StyledText,
        links: Vec<(Range<usize>, impl AsRef<str> + 'static)>,
        fragment: TextFragment,
    ) -> (Div, TextLayout) {
        let TextFragment {
            control_title,
            at,
            offset,
            len,
            pending,
        } = fragment;
        let layout = styled.layout().clone();
        let hit = layout.clone();
        let motion = layout.clone();
        let start = self.view.clone();
        let drag = self.view.clone();
        let target = self.target;
        let el = el
            .cursor(CursorStyle::IBeam)
            .child(styled)
            .on_mouse_down(MouseButton::Left, move |e, w, cx| {
                let byte =
                    (offset + hit.index_for_position(e.position).unwrap_or_else(|i| i)).min(len);
                w.prevent_default();
                let _ = start.update(cx, |d, cx| match target {
                    Target::Agent(tab) => d.detail_select(tab, Mark { byte, ..at }, len, e, w, cx),
                    Target::History { epoch, revision } => d.trails_reader_select(
                        (epoch, revision),
                        Mark { byte, ..at },
                        len,
                        e,
                        w,
                        cx,
                    ),
                });
                // The reader owns text drags, but a short click must also reach
                // the enclosing tab or disclosure, not just its icon.
                if control_title {
                    cx.propagate();
                }
            })
            .on_mouse_move(move |e, _, cx| {
                if e.pressed_button == Some(MouseButton::Left) {
                    let byte = (offset
                        + motion.index_for_position(e.position).unwrap_or_else(|i| i))
                    .min(len);
                    let _ = drag.update(cx, |d, cx| match target {
                        Target::Agent(tab) => d.detail_extend(tab, Mark { byte, ..at }, cx),
                        Target::History { epoch, revision } => {
                            d.trails_reader_extend((epoch, revision), Mark { byte, ..at }, cx)
                        }
                    });
                }
            });
        let el = if let Some((scope, pending)) = pending {
            reveal_layout(
                el,
                Some(scope),
                Some(pending),
                layout.clone(),
                self.view.clone(),
            )
        } else {
            el
        };
        if links.is_empty() {
            return (el, layout);
        }
        let links = std::rc::Rc::new(links);
        let click = layout.clone();
        let el = crate::live::rich_markdown::link_cursor(el, click.clone(), links.clone());
        let open = self.view.clone();
        let el = el.on_mouse_up(MouseButton::Left, move |e, _, cx| {
            let Ok(byte) = click.index_for_position(e.position) else {
                return;
            };
            let mark = Mark {
                byte: offset + byte,
                ..at
            };
            if let Some(deck) = open.upgrade()
                && match target {
                    Target::Agent(tab) => deck.read(cx).detail_plain_click(tab, mark),
                    Target::History { epoch, revision } => deck
                        .read(cx)
                        .trails_reader_plain_click((epoch, revision), mark),
                }
                && let Some((_, url)) = links.iter().find(|(r, _)| r.contains(&byte))
            {
                cx.open_url(url.as_ref());
            }
        });
        (el, layout)
    }

    fn syntax(
        &self,
        at: Mark,
        text: &str,
        language: &str,
        part: &Range<usize>,
        line: usize,
    ) -> Spans {
        if crate::live::diff_language(language) {
            let mut spans = Vec::new();
            crate::live::highlight_diff(text, part.clone(), 0, &mut spans);
            return spans;
        }
        if language.is_empty() || part.is_empty() || line >= 3000 {
            return Vec::new();
        }
        let key = match self.target {
            Target::Agent(desktop::fleet::PopupTab::Transcript) => "transcript",
            Target::Agent(desktop::fleet::PopupTab::Output) => "output",
            Target::Agent(desktop::fleet::PopupTab::Task) => "task",
            Target::History { .. } => "history",
        };
        let (item, block) = self.syntax_origin.unwrap_or((at.row, at.block));
        let key = format!("{key}:{item}:{block}");
        let Some(highlights) =
            self.desktop
                .syntax(self.syntax, &key, self.generation, || desktop::Source {
                    lang: language.to_owned(),
                    path: String::new(),
                    lines: text.lines().take(3000).map(str::to_owned).collect(),
                    resets: vec![],
                })
        else {
            return Vec::new();
        };
        let start = text[..part.start].rfind('\n').map_or(0, |at| at + 1);
        let mut offset = start;
        let mut spans = Vec::new();
        for (i, source_line) in (line..3000).zip(text[start..].split_inclusive('\n')) {
            if offset >= part.end {
                break;
            }
            let source = source_line.trim_end_matches(['\n', '\r']);
            if let Some(tokens) = highlights.line(i, source) {
                let mut from = 0;
                for token in tokens {
                    let to = token.end as usize;
                    if to > from && to <= source.len() && source.is_char_boundary(to) {
                        let color = match token.tok {
                            Tok::Comment | Tok::Punct => Some(MUTED),
                            Tok::Keyword | Tok::Macro | Tok::Tag => Some(BLUE),
                            Tok::Str | Tok::Escape | Tok::Func => Some(TEAL),
                            Tok::Number | Tok::Const | Tok::Key | Tok::Type | Tok::Attr => {
                                Some(GOLD)
                            }
                            Tok::Err => Some(0xff8f8f),
                            Tok::Plain | Tok::Operator => None,
                        };
                        if let Some(color) = color
                            && let Some(range) = relative_range(&(offset + from..offset + to), part)
                        {
                            spans.push((
                                range,
                                HighlightStyle {
                                    color: Some(rgb(color).into()),
                                    ..Default::default()
                                },
                            ));
                        }
                        if offset + to >= part.end {
                            break;
                        }
                        from = to;
                    }
                }
            }
            offset += source_line.len();
        }
        spans
    }
}

#[cfg(test)]
mod tests {
    use super::{CopyText, Document, Mark, RichRows, Selection};

    #[test]
    fn copy_uses_the_revealed_tab_without_moving_selection_offsets() {
        let doc = Document::markdown(
            "🧪before\n\n:::tabs\n:::tab First\nvisible initially\n:::\n:::tab Second\nsearch target\n:::\n:::\n\nAfter! remainder",
        );
        let block = &doc.0[0];
        let text = block.text_at(0).unwrap();
        let start = Mark {
            byte: "🧪".len(),
            ..Mark::edge(0, false)
        };
        let end = Mark {
            byte: text.find("After!").unwrap() + "After!".len(),
            ..start
        };
        let rows = RichRows::default();
        let copy = || {
            let mut out = CopyText::new(Selection(end, start));
            block.copy(&mut out, 0, 0, rows.choices(0).as_ref());
            out.finish().unwrap()
        };

        let first = copy();
        assert!(first.contains("visible initially"));
        assert!(!first.contains("search target"));
        assert!(block.reveal(&rows, 0, text.find("search target").unwrap()));
        let second = copy();
        assert!(second.starts_with("before"));
        assert!(second.contains("search target"));
        assert!(second.ends_with("After!"));
        assert!(!second.contains("visible initially"));
    }

    #[test]
    fn copies_a_backward_selection_across_table_cells_and_unmounted_rows() {
        let table = Document::markdown(
            "## Summary\n\n| First | Second |\n| --- | --- |\n| 🧪one | `two` |",
        );
        let prose = Document::markdown("**last** entry");
        let start = Mark {
            row: 45,
            block: 1,
            piece: 2,
            byte: "🧪".len(),
        };
        let end = Mark {
            row: 90,
            block: 0,
            piece: 0,
            byte: 4,
        };
        let mut copy = CopyText::new(Selection(end, start));
        table.copy(&mut copy, 45, 1, usize::MAX, None);
        prose.copy(&mut copy, 90, 0, 0, None);
        assert_eq!(copy.finish().as_deref(), Some("one\ttwo\n\nlast"));
    }

    #[test]
    fn copy_does_not_insert_a_separator_for_an_empty_boundary_fragment() {
        let doc = Document::markdown("| Left | Right |\n| ---- | ----- |\n| 🧪 | keep |");
        let mut copy = CopyText::new(Selection(
            Mark {
                row: 0,
                block: 0,
                piece: 2,
                byte: "🧪".len(),
            },
            Mark::edge(0, true),
        ));
        doc.copy(&mut copy, 0, 0, usize::MAX, None);
        assert_eq!(copy.finish().as_deref(), Some("keep"));
    }

    #[test]
    fn copies_long_code_without_losing_bytes_at_virtual_row_boundaries() {
        let long_line = "🧪".repeat(2_000);
        let source = format!(
            "{}\n{long_line}\n{}",
            "let x = 1;\n".repeat(125),
            "end\n".repeat(90),
        );
        let doc = Document::literal(&source, "rust");
        let block = &doc.0[0];
        let mut rows = Vec::new();
        block.fragments(|fragment| rows.push(fragment));
        let mut copy = CopyText::new(Selection(
            Mark::edge(rows.len() - 1, true),
            Mark::edge(0, false),
        ));
        for (index, fragment) in rows.iter().enumerate() {
            block.copy_fragment(fragment, &mut copy, index, 0, None);
        }
        assert_eq!(copy.finish().as_deref(), Some(source.as_str()));
    }
}
