//! One Markdown projection for painting, copy and search. Code and table slices use
//! byte ranges in the same text as the virtualized transcript, not separate documents.
use super::directives::{Kind, Part};
use super::{
    math,
    text::{Highlights, Links, parse_markdown},
    *,
};
use crate::preview::{Drawing, Format, Input, MAX_SOURCE};
use pulldown_cmark::Alignment;
use serde_json::Value;
use std::{cell::Cell, ops::Range, path::Path, sync::Mutex};

#[derive(Default)]
struct ChoiceState {
    views: HashMap<usize, usize>,
    // Scoped to this message, then to a preview block and image within that block.
    outside_images: HashMap<(usize, usize), Arc<Path>>,
}

#[derive(Default, Clone)]
pub(crate) struct Choices(Arc<Mutex<ChoiceState>>);

impl Choices {
    pub(crate) fn get(&self, id: usize) -> Option<usize> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .views
            .get(&id)
            .copied()
    }

    pub(crate) fn set(&self, id: usize, value: usize) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .views
            .insert(id, value);
    }

    pub(crate) fn allows_image(&self, slot: (usize, usize), path: &Path) -> bool {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .outside_images
            .get(&slot)
            .is_some_and(|allowed| allowed.as_ref() == path)
    }

    pub(crate) fn allow_image(&self, slot: (usize, usize), path: Arc<Path>) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .outside_images
            .insert(slot, path);
    }
}

type Change = Rc<dyn Fn(usize, usize, &mut App)>;

pub(crate) struct Controls<'a> {
    pub node: u32,
    pub choices: &'a Choices,
    pub reveal: Option<usize>,
    project_root: Option<&'a Path>,
    change: Option<Change>,
}

impl<'a> Controls<'a> {
    pub(crate) fn new(
        node: u32,
        choices: &'a Choices,
        reveal: Option<usize>,
        change: impl Fn(usize, usize, &mut App) + 'static,
    ) -> Self {
        Self {
            node,
            choices,
            reveal,
            project_root: None,
            change: Some(Rc::new(change)),
        }
    }

    pub(super) fn plain(node: u32) -> Self {
        static EMPTY: std::sync::LazyLock<Choices> = std::sync::LazyLock::new(Choices::default);
        Self {
            node,
            choices: &EMPTY,
            reveal: None,
            project_root: None,
            change: None,
        }
    }

    pub(crate) fn project_root(mut self, root: Option<&'a Path>) -> Self {
        self.project_root = root;
        self
    }

    pub(crate) fn action(
        &self,
        id: usize,
        value: usize,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + use<> {
        let change = self.change.clone().expect("interactive Markdown controls");
        move |_, _, cx| {
            cx.stop_propagation();
            change(id, value, cx);
        }
    }
}

#[derive(Clone)]
pub(crate) enum Block {
    Directive {
        id: usize,
        range: Range<usize>,
        kind: Kind,
        title: Range<usize>,
        children: Vec<Block>,
    },
    Code {
        range: Range<usize>,
        language: String,
    },
    Preview {
        range: Range<usize>,
        media: Media,
    },
    Table {
        range: Range<usize>,
        alignment: Vec<Alignment>,
        rows: Vec<Vec<Range<usize>>>,
        previews: Vec<Block>,
    },
}

#[derive(Clone)]
pub(crate) enum Media {
    Markup(Format),
    ImageTag,
    ImageLink {
        src: SharedString,
        alt: SharedString,
    },
}

impl Media {
    fn title(&self) -> &'static str {
        match self {
            Self::Markup(format) => format.title(),
            Self::ImageTag | Self::ImageLink { .. } => "Image",
        }
    }

    fn input(&self, source: &SharedString) -> Input {
        match self {
            Self::Markup(format) => Input::Markup(*format, source.clone()),
            Self::ImageTag => Input::ImageTag(source.clone()),
            Self::ImageLink { src, alt } => Input::ImageLink {
                src: src.clone(),
                alt: alt.clone(),
            },
        }
    }
}

impl Block {
    pub(super) fn interactive(&self) -> bool {
        match self {
            Self::Directive { .. } => true,
            Self::Code { language, range } => {
                range.len() <= MAX_SOURCE && Format::parse(language).is_some()
            }
            Self::Preview { .. } => true,
            Self::Table { previews, .. } => !previews.is_empty(),
        }
    }

    // Directives count from zero. Fence choices use the other end of the
    // key space so nested tabs and drawings never share a disclosure state.
    pub(super) fn source_key(&self) -> Option<usize> {
        match self {
            Self::Code { range, .. } | Self::Preview { range, .. } if self.interactive() => {
                Some(usize::MAX - range.start)
            }
            _ => None,
        }
    }

    pub(crate) fn range(&self) -> &Range<usize> {
        match self {
            Self::Code { range, .. }
            | Self::Preview { range, .. }
            | Self::Table { range, .. }
            | Self::Directive { range, .. } => range,
        }
    }
}

#[derive(Clone, Default)]
pub(crate) struct Markdown {
    // History can be parsed on a worker and remain mounted across theme changes.
    palette: Option<Palette>,
    /// Math or color commands were drawn.
    math: bool,
    pub text: String,
    pub spans: Highlights,
    pub links: Links,
    pub blocks: Vec<Block>,
}

const TONES: [u32; 6] = [MUTED, BLUE, TEAL, DANGER, GOLD, SELECT];
type Palette = [Hsla; TONES.len()];

fn palette() -> Palette {
    TONES.map(|token| rgb(token).into())
}

fn recolor(mut style: HighlightStyle, from: &Palette, to: &Palette) -> HighlightStyle {
    for color in [&mut style.color, &mut style.background_color]
        .into_iter()
        .flatten()
    {
        let opaque = Hsla { a: 1., ..*color };
        if let Some(i) = from.iter().position(|c| *c == opaque) {
            *color = Hsla {
                a: color.a,
                ..to[i]
            };
        }
    }
    style
}

impl Markdown {
    /// Syntax jobs use the same per-conversation worker cache as tool source.
    /// Offsets stay in the projected Markdown text, including nested cards.
    pub(super) fn highlight_fences(
        &mut self,
        cache: &desktop::SyntaxCache,
        n: &SNode,
        p: &cards::Pass,
    ) {
        fn visit(blocks: &[Block], emit: &mut impl FnMut(&Range<usize>, &str)) {
            for block in blocks {
                match block {
                    Block::Directive { children, .. } => visit(children, emit),
                    Block::Code { range, language }
                        if !range.is_empty()
                            && !language.is_empty()
                            && !diff_language(language) =>
                    {
                        emit(range, language)
                    }
                    _ => {}
                }
            }
        }
        let mut tokens = Vec::new();
        visit(&self.blocks, &mut |range, lang| {
            let code = &self.text[range.clone()];
            let key = format!("{}:fence:{}", n.id, range.start);
            if let Some(hl) =
                p.deck
                    .read(p.cx)
                    .desktop
                    .syntax(cache, &key, n.gen_, || desktop::Source {
                        lang: lang.into(),
                        path: String::new(),
                        lines: code.lines().map(str::to_owned).collect(),
                        resets: Vec::new(),
                    })
            {
                text::syntax_spans(&hl, code, 0, range.start, &mut tokens);
            }
        });
        if !tokens.is_empty() {
            // Remove only the fallback code ink beneath syntax spans. Retain
            // any other formatting, and leave inline code and diffs untouched.
            let mut i = 0;
            for (range, style) in &mut self.spans {
                while i < tokens.len() && tokens[i].0.end <= range.start {
                    i += 1;
                }
                if tokens.get(i).is_some_and(|(r, _)| r.start < range.end) {
                    style.color = None;
                }
            }
            self.spans = combine_highlights(std::mem::take(&mut self.spans), tokens).collect();
        }
    }

    pub fn new(source: &str) -> Self {
        Self::with_literal_prefix(source, 0, &[])
    }

    /// `schemes`: the link schemes omp handles itself (see [`link_target`]).
    pub(crate) fn with_literal_prefix(source: &str, prefix: usize, schemes: &[Value]) -> Self {
        let mut doc = Self {
            text: String::with_capacity(source.len()),
            ..Default::default()
        };
        doc.text.push_str(&source[..prefix]);
        let prose = &source[prefix..];
        if let Some(parts) = directives::parse(prose) {
            doc.palette = Some(palette());
            doc.blocks = doc.project(parts, schemes, &mut 0);
        } else {
            doc.math = text::append_markdown(
                prose,
                schemes,
                Some(&mut doc.blocks),
                &mut doc.text,
                &mut doc.spans,
                &mut doc.links,
            );
        }
        doc
    }

    pub(crate) fn parse_rich(source: &str) -> Option<Self> {
        if let Some(parts) = directives::parse(source) {
            return Some(Self::structured(source, parts));
        }
        // Transcript readers only switch to this projection when it has controls or math.
        if !(source.contains('<')
            || source.contains("![")
            || source.contains("```")
            || source.contains("~~~")
            || math::possible(source))
        {
            return None;
        }
        let mut doc = Self::new(source);
        doc.palette = Some(palette());
        (doc.math || doc.blocks.iter().any(Block::interactive)).then_some(doc)
    }

    fn structured(source: &str, parts: Vec<Part<'_>>) -> Self {
        let mut doc = Self {
            text: String::with_capacity(source.len()),
            palette: Some(palette()),
            ..Default::default()
        };
        doc.blocks = doc.project(parts, &[], &mut 0);
        doc
    }

    /// One byte space for every nested fragment, including titles. Project to
    /// the same text regardless of which tab the reader happens to be viewing.
    fn project(
        &mut self,
        parts: Vec<Part<'_>>,
        schemes: &[Value],
        serial: &mut usize,
    ) -> Vec<Block> {
        let mut blocks = Vec::new();
        for part in parts {
            if let Part::Markdown(s) = &part
                && s.trim().is_empty()
            {
                continue;
            }
            if !self.text.is_empty() && !self.text.ends_with('\n') {
                self.text.push_str("\n\n");
            }
            let start = self.text.len();
            match part {
                Part::Markdown(s) => {
                    text::append_markdown(
                        &s,
                        schemes,
                        Some(&mut blocks),
                        &mut self.text,
                        &mut self.spans,
                        &mut self.links,
                    );
                }
                Part::Block {
                    kind,
                    title,
                    children,
                } => {
                    let id = *serial;
                    *serial += 1;
                    if !title.is_empty() {
                        text::append_markdown(
                            &title,
                            schemes,
                            None,
                            &mut self.text,
                            &mut self.spans,
                            &mut self.links,
                        );
                    }
                    let title = start..self.text.len();
                    let children = self.project(children, schemes, serial);
                    blocks.push(Block::Directive {
                        id,
                        range: start..self.text.len(),
                        kind,
                        title,
                        children,
                    });
                }
            }
        }
        blocks
    }

    /// Only these text fragments live inside a clickable disclosure or tab.
    pub(crate) fn control_title(&self, range: &Range<usize>) -> bool {
        let mut blocks = self.blocks.as_slice();
        loop {
            let i = blocks.partition_point(|b| b.range().end <= range.start);
            let Some(Block::Directive {
                kind,
                title,
                children,
                ..
            }) = blocks.get(i)
            else {
                return false;
            };
            if title == range {
                return matches!(kind, Kind::Tab | Kind::Card | Kind::Details);
            }
            blocks = children;
        }
    }

    pub(crate) fn reveal(&self, choices: &Choices, offset: usize) -> bool {
        self.blocks
            .iter()
            .any(|b| rich_widgets::reveal(b, choices, offset))
    }

    pub(crate) fn hidden_ranges(&self, choices: &Choices) -> Vec<Range<usize>> {
        let mut hidden = Vec::new();
        for block in &self.blocks {
            rich_widgets::hidden_ranges(block, choices, &mut hidden);
        }
        hidden
    }

    pub fn render(
        &self,
        controls: Controls<'_>,
        text_view: impl FnMut(Div, String, Highlights, Links, Range<usize>) -> (Div, TextLayout),
    ) -> Div {
        self.render_inset(controls, px(0.), text_view)
    }

    pub(super) fn render_inset(
        &self,
        controls: Controls<'_>,
        inset: Pixels,
        mut text_view: impl FnMut(Div, String, Highlights, Links, Range<usize>) -> (Div, TextLayout),
    ) -> Div {
        let Self {
            text,
            spans,
            links,
            blocks,
            ..
        } = self;
        let change = self.palette.as_ref().and_then(|old| {
            let current = palette();
            (*old != current).then_some((old, current))
        });
        let mut fragment = |view: Div, range: Range<usize>| {
            let clip = |span: &Range<usize>| {
                let start = span.start.max(range.start);
                let end = span.end.min(range.end);
                (end > start).then(|| start - range.start..end - range.start)
            };
            let spans = spans[spans.partition_point(|(span, _)| span.end <= range.start)..]
                .iter()
                .take_while(|(span, _)| span.start < range.end)
                .filter_map(|(span, style)| {
                    clip(span).map(|span| {
                        (
                            span,
                            change
                                .as_ref()
                                .map_or(*style, |(old, new)| recolor(*style, old, new)),
                        )
                    })
                })
                .collect();
            let links = links[links.partition_point(|(span, _)| span.end <= range.start)..]
                .iter()
                .take_while(|(span, _)| span.start < range.end)
                .filter_map(|(span, url)| clip(span).map(|span| (span, url.clone())))
                .collect();
            text_view(view, text[range.clone()].to_owned(), spans, links, range)
        };
        section(
            column().w_full().gap_2(),
            text,
            0..text.len(),
            blocks,
            &controls,
            inset,
            &mut fragment,
        )
    }
}

fn section(
    mut body: Div,
    text: &str,
    range: Range<usize>,
    blocks: &[Block],
    controls: &Controls<'_>,
    inset: Pixels,
    fragment: &mut dyn FnMut(Div, Range<usize>) -> (Div, TextLayout),
) -> Div {
    let node = controls.node;
    let prose = |range: Range<usize>| {
        let section = &text[range.clone()];
        let trimmed = section.trim_matches('\n');
        let start = range.start + section.len() - section.trim_start_matches('\n').len();
        start..start + trimmed.len()
    };
    let mut next = range.start;
    for block in blocks {
        let i = block.range().start;
        let before = prose(next..i.min(range.end));
        if !before.is_empty() {
            body = body.child(fragment(div().min_w_0().whitespace_normal().px(inset), before).0);
        }
        next = block.range().end.min(range.end);
        match block {
            Block::Directive { .. } => {
                body = body.child(rich_widgets::directive(
                    block,
                    text,
                    controls,
                    &mut |base, r, children| {
                        section(base, text, r, children, controls, px(0.), fragment)
                    },
                ));
            }
            Block::Code { range, .. } | Block::Preview { range, .. } => {
                let key = block.source_key();
                let preview = key.is_some_and(|key| controls.choices.get(key) != Some(1))
                    && !controls.reveal.is_some_and(|at| range.contains(&at));
                let title = match block {
                    Block::Code { language, .. } if language.is_empty() => "Code",
                    Block::Code { language, .. } => language,
                    Block::Preview { media, .. } => media.title(),
                    _ => unreachable!(),
                };
                let header = row()
                    .bg(code_wash())
                    .px_2()
                    .py_1()
                    .border_b_1()
                    .border_color(rgb(LINE))
                    .child(icon("\u{e181}").text_color(rgb(BLUE)))
                    .child(label(title.to_owned()).truncate().flex_1())
                    .when_some(key, |h, key| {
                        h.child(
                            button(format!("source-{node}-{i}"))
                                .map(compact)
                                .child(
                                    label(if preview { "Source" } else { "Preview" })
                                        .text_color(rgb(BLUE)),
                                )
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(controls.action(key, usize::from(preview))),
                        )
                    });
                let copy_id = format!("copy-code-{node}-{i}");
                let frame = panel().min_w_0();
                if preview {
                    let source: SharedString = text[range.clone()].to_owned().into();
                    let input = match block {
                        Block::Code { language, .. } => Input::Markup(
                            Format::parse(language).expect("visual fence"),
                            source.clone(),
                        ),
                        Block::Preview { media, .. } => media.input(&source),
                        _ => unreachable!(),
                    };
                    body = body.child(
                        frame
                            .child(header.child(copy_block(copy_id, "Copy source", move |_| {
                                Some(source.to_string())
                            })))
                            .child(Drawing {
                                id: format!("drawing-{node}-{i}"),
                                input,
                                root: controls.project_root.map(Path::to_path_buf),
                                choices: controls.choices.clone(),
                                block: i,
                            }),
                    );
                } else {
                    let (line, layout) = fragment(
                        div()
                            .font_family(output_family())
                            .whitespace_nowrap()
                            .text_size(rems(0.82))
                            .line_height(rems(1.25))
                            .p_2(),
                        range.start.min(text.len())..range.end.min(text.len()),
                    );
                    body = body.child(
                        frame
                            .child(header.child(copy_block(
                                copy_id,
                                if key.is_some() {
                                    "Copy source"
                                } else {
                                    "Copy code"
                                },
                                move |_| Some(layout.text()),
                            )))
                            .child(
                                div()
                                    .id(format!("markdown-code-{node}-{i}"))
                                    .map(crate::scrollbar::horizontal)
                                    .child(line),
                            ),
                    );
                }
            }
            Block::Table {
                alignment,
                rows,
                previews,
                ..
            } => {
                let columns = alignment.len();
                let grid = column().min_w(rems(5.25 * columns as f32)).children(
                    rows.iter().enumerate().map(|(r, cells)| {
                        div()
                            .flex()
                            .w_full()
                            .items_stretch()
                            .when(r == 0, |d| {
                                d.bg(rgb(SELECT)).font_weight(FontWeight::SEMIBOLD)
                            })
                            .when(r != 0, |d| d.border_t_1().border_color(rgb(LINE)))
                            .when(r % 2 == 1, |d| d.bg(rgb(SELECT).alpha(0.28)))
                            .children(cells.iter().enumerate().map(|(c, range)| {
                                let cell = div()
                                    .w_full()
                                    .min_w_0()
                                    .whitespace_normal()
                                    .text_size(rems(0.83))
                                    .line_height(rems(1.2))
                                    .when(alignment.get(c) == Some(&Alignment::Right), |d| {
                                        d.text_right()
                                    })
                                    .when(alignment.get(c) == Some(&Alignment::Center), |d| {
                                        d.text_center()
                                    });
                                let start =
                                    previews.partition_point(|b| b.range().end <= range.start);
                                let end = start
                                    + previews[start..]
                                        .partition_point(|b| b.range().start < range.end);
                                let cell = if start == end {
                                    fragment(cell, range.clone()).0
                                } else {
                                    section(
                                        cell.flex().flex_col().gap_2(),
                                        text,
                                        range.clone(),
                                        &previews[start..end],
                                        controls,
                                        px(0.),
                                        fragment,
                                    )
                                };
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .p_2()
                                    .when(c != 0, |d| d.border_l_1().border_color(rgb(LINE)))
                                    .child(cell)
                            }))
                    }),
                );
                body = body.child(
                    panel().mx(inset).min_w_0().overflow_hidden().child(
                        div()
                            .id(format!("markdown-table-{node}-{i}"))
                            .map(crate::scrollbar::horizontal)
                            .child(grid),
                    ),
                );
            }
        }
    }
    let after = prose(next..range.end);
    if after.is_empty() {
        body
    } else {
        body.child(fragment(div().min_w_0().whitespace_normal().px(inset), after).0)
    }
}

pub(super) fn web_link(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://") || url.starts_with("mailto:")
}

/// Whether a Markdown link to `url` opens: a web address, or one of the schemes extensions
/// registered with omp, whose links omp follows.
pub(super) fn link_target(url: &str, schemes: &[Value]) -> bool {
    web_link(url)
        || !schemes.is_empty()
            && url.split_once(':').is_some_and(|(scheme, _)| {
                schemes
                    .iter()
                    .any(|s| s.as_str().is_some_and(|s| s.eq_ignore_ascii_case(scheme)))
            })
}

/// Match the click handler's byte ranges even when a link wraps. The text
/// still owns presses and drags; only a cursor change needs a repaint.
pub(crate) fn link_cursor<T: 'static>(
    line: Div,
    layout: TextLayout,
    links: Rc<Vec<(Range<usize>, T)>>,
) -> Div {
    line.relative().child(
        canvas(
            |bounds, w, _| w.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |_, hit, w, _| {
                let on_link = move |pos| {
                    layout
                        .index_for_position(pos)
                        .is_ok_and(|byte| links.iter().any(|(range, _)| range.contains(&byte)))
                };
                let pointed = on_link(w.mouse_position());
                if pointed {
                    w.set_cursor_style(CursorStyle::PointingHand, &hit);
                }
                let view = w.current_view();
                w.on_mouse_event(move |e: &MouseMoveEvent, phase, w, cx| {
                    if phase == DispatchPhase::Bubble
                        && hit.is_hovered(w)
                        && pointed != on_link(e.position)
                    {
                        cx.notify(view);
                    }
                });
            },
        )
        .absolute()
        .inset_0(),
    )
}

pub(crate) fn hosted(source: &str, controls: Controls<'_>) -> Div {
    Markdown::new(source).render_hosted(controls)
}

/// Open the link under a click that starts and ends on it. The press stays with the link, so a
/// button around the text does not also act.
fn link_clicks(line: Div, layout: TextLayout, links: text::Links) -> Div {
    let links = Rc::new(links);
    let line = link_cursor(line, layout.clone(), links.clone());
    let down = Rc::new(Cell::new(None));
    let up = down.clone();
    let (down_layout, down_links) = (layout.clone(), links.clone());
    line.on_mouse_down(MouseButton::Left, move |event, _, cx| {
        let at = down_layout.index_for_position(event.position).ok();
        down.set(at);
        if at.is_some_and(|at| down_links.iter().any(|(range, _)| range.contains(&at))) {
            cx.stop_propagation();
        }
    })
    .on_mouse_up(MouseButton::Left, move |event, _, cx| {
        if let Some(start) = up.take()
            && let Ok(end) = layout.index_for_position(event.position)
            && let Some((_, url)) = links
                .iter()
                .find(|(range, _)| range.contains(&start) && range.contains(&end))
        {
            cx.open_url(url);
        }
    })
}

/// Text whose links open on click, also inside a button.
pub(crate) fn linked(
    text: String,
    spans: text::Highlights,
    links: text::Links,
    style: impl FnOnce(StyledText) -> StyledText,
) -> Div {
    let styled = style(StyledText::new(text).with_highlights(spans));
    let layout = styled.layout().clone();
    let line = div().min_w_0().child(styled);
    if links.is_empty() {
        line
    } else {
        link_clicks(line, layout, links)
    }
}

/// [`inline`] with links that open.
pub(crate) fn inline_links(source: &str) -> Div {
    let (text, spans, links) = parse_markdown(source, None);
    linked(text, spans, links, |text| text)
}

/// Inline prose in labels. Links here are descriptive, not separate click targets.
pub(crate) fn inline(source: &str) -> StyledText {
    let (text, spans, _) = parse_markdown(source, None);
    StyledText::new(text).with_highlights(spans)
}

/// A standalone reading surface, with independently scoped disclosure and media consent.
pub(crate) fn document(
    id: impl Into<ElementId>,
    source: impl Into<SharedString>,
) -> impl IntoElement {
    DocumentPreview {
        id: id.into(),
        source: source.into(),
    }
}

#[derive(IntoElement)]
struct DocumentPreview {
    id: ElementId,
    source: SharedString,
}

struct PreviewState {
    source: SharedString,
    markdown: Markdown,
    choices: Choices,
}

impl RenderOnce for DocumentPreview {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self { id, source } = self;
        let build = |source: SharedString| PreviewState {
            markdown: Markdown::new(&source),
            choices: Choices::default(),
            source,
        };
        let state = window.use_keyed_state(id.clone(), cx, |_, _| build(source.clone()));
        if state.read(cx).source != source {
            state.update(cx, |slot, _| *slot = build(source));
        }
        let change = state.clone();
        let slot = state.read(cx);
        let controls = Controls::new(0, &slot.choices, None, move |key, value, cx| {
            change.update(cx, |slot, cx| {
                slot.choices.set(key, value);
                cx.notify();
            });
        });
        div()
            .id(id)
            .min_w_0()
            .child(slot.markdown.render_hosted(controls))
    }
}

impl Markdown {
    pub(crate) fn render_hosted(&self, controls: Controls<'_>) -> Div {
        self.render(controls, |line, text, spans, links, _| {
            let styled = StyledText::new(text).with_highlights(spans);
            let layout = styled.layout().clone();
            let line = line.child(styled);
            if links.is_empty() {
                (line, layout)
            } else {
                (link_clicks(line, layout.clone(), links), layout)
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{Block, Choices, Markdown};
    use std::{path::Path, sync::Arc};

    #[test]
    fn outside_image_approval_is_scoped_to_message_block_slot_and_path() {
        let choices = Choices::default();
        let path = Path::new("outside.png");
        let slot = (20, 1);
        assert!(!choices.allows_image(slot, path));
        choices.allow_image(slot, Arc::from(path));

        // A new render of the same message retains consent, but not another image.
        assert!(choices.clone().allows_image(slot, path));
        assert!(!Choices::default().allows_image(slot, path));
        assert!(!choices.allows_image((21, 1), path));
        assert!(!choices.allows_image((20, 2), path));
        assert!(!choices.allows_image(slot, Path::new("changed.png")));
    }

    #[test]
    fn find_reveals_only_the_matching_drawing_and_preserves_its_source() {
        let source = "~~~SVG\n<svg><text>α</text></svg>\n~~~\n\n```html\n<p>β</p>\n\n```";
        let doc = Markdown::parse_rich(source).unwrap();
        let choices = super::Choices::default();
        let hidden = doc.hidden_ranges(&choices);
        assert_eq!(&doc.text[hidden[0].clone()], "<svg><text>α</text></svg>");
        assert_eq!(&doc.text[hidden[1].clone()], "<p>β</p>\n");
        assert!(doc.reveal(&choices, doc.text.find('β').unwrap()));
        assert_eq!(doc.hidden_ranges(&choices), &hidden[..1]);
        assert!(Markdown::parse_rich("```rust\nlet s = \"<svg/>\";\n```").is_none());
    }

    #[test]
    fn raw_media_keeps_unicode_prose_and_the_exact_searchable_source() {
        let svg = "<svg xmlns='http://www.w3.org/2000/svg' width='720' height='172'><defs><mask id='ink'><rect fill='var(--fg)' width='720' height='172'/></mask></defs><g mask='url(#ink)'><text y='20'>Heatmap β</text></g></svg>";
        let html = "<div class='demo'>\n\n<p>Result</p>\n</div>";
        let img = "<img\n src='./art/heat.png' alt='Graph > axes'>";
        let markdown = "![猫](./art/board.png)";
        let source = format!(
            "α before {img} between {markdown} after\n\n{svg}\n\n{html}\n\n[tail](https://example.test)"
        );
        let doc = Markdown::parse_rich(&source).unwrap();
        let choices = super::Choices::default();
        let hidden = doc.hidden_ranges(&choices);
        assert_eq!(
            hidden
                .iter()
                .map(|r| &doc.text[r.clone()])
                .collect::<Vec<_>>(),
            [img, markdown, svg, html]
        );
        assert!(doc.reveal(&choices, doc.text.find("Heatmap β").unwrap()));
        let visible = doc.hidden_ranges(&choices);
        assert_eq!(
            visible,
            [hidden[0].clone(), hidden[1].clone(), hidden[3].clone()]
        );
        assert!(doc.text.starts_with("α before "));
        assert!(doc.text.contains(" between "));
        assert!(doc.text.contains(" after"));
        assert_eq!(&doc.text[doc.links[0].0.clone()], "tail");
        assert_eq!(doc.text, super::super::markdown(&source).0);
    }

    #[test]
    fn raw_media_preserves_code_literals_and_renders_images_inside_table_cells() {
        let literal = "`<svg/>` and `<img src='x.png'>`\n\n    <div>indented</div>\n\n```text\n![no](no.png)\n<div>fenced</div>\n```";
        assert!(Markdown::parse_rich(literal).is_none());
        let doc = Markdown::parse_rich("| Image | Description |\n|---|---|\n| <img src='x.png'> | [link](https://example.test) |").unwrap();
        let choices = super::Choices::default();
        let [Block::Table { rows, .. }] = &doc.blocks[..] else {
            panic!("expected a table containing an image");
        };
        assert_eq!(rows[1].len(), 2);
        assert_eq!(&doc.text[rows[1][1].clone()], "link");
        assert_eq!(doc.hidden_ranges(&choices), [rows[1][0].clone()]);
        assert!(doc.reveal(&choices, rows[1][0].start));
        assert!(doc.hidden_ranges(&choices).is_empty());
    }

    #[test]
    fn cards_keep_unicode_links_diff_and_tables_in_one_searchable_document() {
        let source = ":::cards\n::: card A: compute the auto IP directly\n[α](https://example.org)\n\n```diff\n-old\n+β\n```\n:::\n::: card B: keep auto through validation\n|x|y|\n|-|-|\n|猫|dog|\n:::\n:::";
        let doc = Markdown::new(source);
        assert_eq!(doc.text, super::super::markdown(source).0);
        assert!(!doc.text.contains(":::"));
        assert_eq!(&doc.text[doc.links[0].0.clone()], "α");
        assert!(doc.text.contains("猫\tdog"));
        let at = doc.text.find("+β").unwrap();
        assert!(
            doc.spans
                .iter()
                .any(|(r, s)| r.contains(&at) && s.color == Some(super::rgb(super::TEAL).into()))
        );
    }

    #[test]
    fn table_cells_and_code_use_the_offsets_of_copied_markdown() {
        let source = "Intro\n\n| Name | Link |\n| --- | ---: |\n| 🦉 | [site](https://example.com) |\n\n```rust\nx += 1;  \n```";
        let document = Markdown::new(source);
        let [Block::Table { rows, .. }, Block::Code { range, .. }] = &document.blocks[..] else {
            panic!("expected a table followed by code");
        };
        assert_eq!(&document.text[rows[1][0].clone()], "🦉");
        assert_eq!(&document.text[rows[1][1].clone()], "site");
        assert_eq!(document.links[0].0, rows[1][1]);
        assert_eq!(&document.text[range.clone()], "x += 1;  ");
        assert_eq!(document.text, super::super::markdown(source).0);
    }
}
