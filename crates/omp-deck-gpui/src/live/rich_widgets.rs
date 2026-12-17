//! Native layout for directives. All selectable text is drawn by byte range from the
//! Markdown document, including titles, step markers and the pieces of stat tiles.
use super::{
    directives::Kind,
    rich_markdown::{Block, Choices, Controls},
    *,
};
use crate::inventory::ic;
use std::ops::Range;

type Render<'a> = dyn FnMut(Div, Range<usize>, &[Block]) -> Div + 'a;

#[derive(Clone, Copy)]
struct Directive<'a> {
    kind: Kind,
    id: usize,
    range: &'a Range<usize>,
    title: &'a Range<usize>,
    children: &'a [Block],
}

impl<'a> Directive<'a> {
    fn of(block: &'a Block) -> Option<Self> {
        let Block::Directive {
            id,
            range,
            kind,
            title,
            children,
        } = block
        else {
            return None;
        };
        Some(Self {
            kind: *kind,
            id: *id,
            range,
            title,
            children,
        })
    }

    fn body(self) -> Range<usize> {
        self.title.end..self.range.end
    }

    fn open(self, choices: &Choices) -> bool {
        choices
            .get(self.id)
            .map_or(self.kind == Kind::Card, |v| v == 1)
    }

    fn tab(self, choices: &Choices) -> usize {
        choices
            .get(self.id)
            .filter(|&index| members(self.children, Kind::Tab).nth(index).is_some())
            .unwrap_or(0)
    }

    fn reveal(self, choices: &Choices, offset: usize) -> bool {
        if !self.body().contains(&offset) {
            return false;
        }
        let value = match self.kind {
            Kind::Details | Kind::Card if !self.open(choices) => 1,
            Kind::Tabs => {
                let Some(index) =
                    members(self.children, Kind::Tab).position(|tab| tab.body().contains(&offset))
                else {
                    return false;
                };
                if index == self.tab(choices) {
                    return false;
                }
                index
            }
            _ => return false,
        };
        choices.set(self.id, value);
        true
    }
}

fn is_kind(block: &Block, member: Kind) -> bool {
    matches!(block, Block::Directive { kind, .. } if *kind == member)
}

fn members(blocks: &[Block], kind: Kind) -> impl Iterator<Item = Directive<'_>> {
    blocks
        .iter()
        .filter_map(move |block| Directive::of(block).filter(|d| d.kind == kind))
}

/// Open every ancestor of a match, returning whether its layout needs remeasurement.
pub(crate) fn reveal(block: &Block, choices: &Choices, offset: usize) -> bool {
    if let Some(id) = block.source_key()
        && block.range().contains(&offset)
        && choices.get(id) != Some(1)
    {
        choices.set(id, 1);
        return true;
    }
    if let Block::Table { previews, .. } = block {
        return previews
            .iter()
            .any(|preview| reveal(preview, choices, offset));
    }
    let Some(d) = Directive::of(block) else {
        return false;
    };
    let changed = d.reveal(choices, offset);
    let child = d
        .children
        .partition_point(|child| child.range().end <= offset);
    d.children
        .get(child)
        .filter(|child| child.range().contains(&offset))
        .is_some_and(|child| reveal(child, choices, offset))
        || changed
}

fn hide(d: Directive<'_>, out: &mut Vec<Range<usize>>) {
    let body = d.body();
    if !body.is_empty() {
        out.push(body);
    }
}

/// Copy omits exactly the same bodies the widgets omit. Titles remain visible,
/// including those of inactive tabs, and unrelated siblings never get folded into one.
pub(crate) fn hidden_ranges(block: &Block, choices: &Choices, out: &mut Vec<Range<usize>>) {
    if let Some(id) = block.source_key()
        && choices.get(id) != Some(1)
    {
        out.push(block.range().clone());
        return;
    }
    if let Block::Table { previews, .. } = block {
        for preview in previews {
            hidden_ranges(preview, choices, out);
        }
        return;
    }
    let Some(d) = Directive::of(block) else {
        return;
    };
    if matches!(d.kind, Kind::Card | Kind::Details) && !d.open(choices) {
        hide(d, out);
        return;
    }
    if d.kind == Kind::Tabs {
        let active = d.tab(choices);
        let mut index = 0;
        for child in d.children {
            if let Some(tab) = Directive::of(child).filter(|tab| tab.kind == Kind::Tab) {
                if index == active {
                    for child in tab.children {
                        hidden_ranges(child, choices, out);
                    }
                } else {
                    hide(tab, out);
                }
                index += 1;
            } else {
                hidden_ranges(child, choices, out);
            }
        }
    } else {
        for child in d.children {
            hidden_ranges(child, choices, out);
        }
    }
}

pub(crate) fn directive(
    block: &Block,
    text: &str,
    controls: &Controls<'_>,
    render: &mut Render<'_>,
) -> Div {
    Widgets { text, controls }.draw(Directive::of(block).expect("directive block"), render)
}

struct Widgets<'a, 'controls> {
    text: &'a str,
    controls: &'a Controls<'controls>,
}

fn content() -> Div {
    column().gap_2()
}

fn title(base: Div) -> Div {
    base.min_w_0()
        .whitespace_normal()
        .font_weight(FontWeight::SEMIBOLD)
}

fn wrap() -> Div {
    div()
        .flex()
        .flex_wrap()
        .w_full()
        .min_w_0()
        .items_start()
        .gap_2()
}

fn compact_icon(glyph: &'static str) -> Div {
    icon(glyph)
        .flex_none()
        .text_size(rems(0.88))
        .line_height(rems(1.2))
}

fn tab_body() -> Div {
    content()
        .pl_2()
        .border_l_2()
        .border_color(rgb(CONTROL_LINE))
}

fn responsive(base: Div) -> Div {
    base.w(rems(15.)).max_w_full().flex_shrink_0().flex_grow(1.)
}

impl Widgets<'_, '_> {
    fn draw(&self, d: Directive<'_>, render: &mut Render<'_>) -> Div {
        if let Some(offset) = self.controls.reveal {
            d.reveal(self.controls.choices, offset);
        }
        match d.kind {
            Kind::Note => self.callout(d, "Note", ic::INFO, BLUE, render),
            Kind::Tip => self.callout(d, "Tip", ic::CHECK, TEAL, render),
            Kind::Important => self.callout(d, "Important", "\u{e568}", VIOLET, render),
            Kind::Warning => self.callout(d, "Warning", "\u{e193}", GOLD, render),
            Kind::Caution => self.callout(d, "Caution", "\u{e084}", DANGER, render),
            Kind::Insight => self.callout(d, "Insight", "\u{e3c6}", SKY, render),
            Kind::Details | Kind::Card => self.fold(d, render),
            Kind::Tabs => self.tabs(d, render),
            Kind::Tab => content()
                .child(self.title(d, title(div()).text_color(rgb(BLUE)), "Tab".into(), render))
                .child(render(tab_body(), d.body(), d.children)),
            Kind::Columns => self.group(d, Kind::Column, render, |run, render| {
                wrap().children(
                    members(run, Kind::Column).map(|d| responsive(self.column(d, render))),
                )
            }),
            Kind::Cards => self.group(d, Kind::Card, render, |run, render| {
                content().children(run.chunks(2).map(|pair| {
                    wrap().children(
                        members(pair, Kind::Card).map(|d| responsive(self.fold(d, render))),
                    )
                }))
            }),
            Kind::Steps => {
                let mut number = 0;
                self.group(d, Kind::Step, render, |run, render| {
                    column().children(members(run, Kind::Step).enumerate().map(|(i, d)| {
                        number += 1;
                        self.step(d, number, i + 1 < run.len(), render)
                    }))
                })
            }
            Kind::Stats => self.group(d, Kind::Stat, render, |run, render| {
                wrap().children(members(run, Kind::Stat).map(|d| self.stat(d, render)))
            }),
            Kind::Tree => self.tree(d, self.group_title(d, render), render),
            Kind::Column => self.column(d, render),
            Kind::Step => self.step(d, 1, false, render),
            Kind::Stat => self.stat(d, render),
            Kind::Branch => self.branch(d, true, render),
        }
    }

    fn title(
        &self,
        d: Directive<'_>,
        base: Div,
        fallback: SharedString,
        render: &mut Render<'_>,
    ) -> Div {
        if d.title.is_empty() {
            base.child(fallback)
        } else {
            render(base, d.title.clone(), &[])
        }
    }

    fn group_title(&self, d: Directive<'_>, render: &mut Render<'_>) -> Div {
        content().when(!d.title.is_empty(), |base| {
            base.child(render(
                title(div()).text_color(rgb(INK)),
                d.title.clone(),
                &[],
            ))
        })
    }

    fn callout(
        &self,
        d: Directive<'_>,
        name: &'static str,
        glyph: &'static str,
        tone: u32,
        render: &mut Render<'_>,
    ) -> Div {
        let tone = rgb(tone);
        content()
            .gap_1()
            .px_2()
            .py_1()
            .rounded_md()
            .border_l_2()
            .border_color(tone)
            .bg(tone.alpha(0.085))
            .child(
                row()
                    .items_start()
                    .gap_1()
                    .text_color(tone)
                    .child(compact_icon(glyph))
                    .child(self.title(d, title(div()).flex_1(), name.into(), render)),
            )
            .when(!d.body().is_empty(), |base| {
                base.child(render(content(), d.body(), d.children))
            })
    }

    fn button(&self, id: usize, name: &'static str, index: usize) -> Stateful<Div> {
        button(format!(
            "markdown-{name}-{}-{id}-{index}",
            self.controls.node
        ))
        .role(Role::Button)
        .tab_index(0)
        .focus_visible(|s| lift(s).text_color(rgb(INK)))
        .py(px(2.))
        .gap_1()
    }

    fn action(
        &self,
        id: usize,
        value: usize,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + use<> + 'static {
        let action = self.controls.action(id, value);
        move |event, window, cx| {
            // The title is also selectable. Finishing a selection within the
            // same button should not switch tabs or fold away the body.
            if let ClickEvent::Mouse(mouse) = event
                && ((mouse.down.position - mouse.up.position).magnitude() > 4.
                    || mouse.down.modifiers.shift)
            {
                return;
            }
            action(event, window, cx);
        }
    }

    fn fold(&self, d: Directive<'_>, render: &mut Render<'_>) -> Div {
        let card = d.kind == Kind::Card;
        let tone = rgb(if card { BLUE } else { INK });
        let body = d.body();
        let foldable = !body.is_empty();
        let open = d.open(self.controls.choices);
        let caption = self.title(
            d,
            title(div()).flex_1(),
            if card { "Card" } else { "Details" }.into(),
            render,
        );
        panel()
            .rounded_lg()
            .when(card, |base| base.shadow_sm())
            .child(if foldable {
                div().bg(code_wash()).child(
                    self.button(d.id, "fold", 0)
                        .w_full()
                        .items_start()
                        .rounded_md()
                        .text_color(tone)
                        .aria_expanded(open)
                        .child(compact_icon(if open {
                            ic::CHEVRON_DOWN
                        } else {
                            ic::CHEVRON_RIGHT
                        }))
                        .child(caption)
                        .on_click(self.action(d.id, usize::from(!open))),
                )
            } else {
                div()
                    .px_2()
                    .py_1()
                    .text_color(tone)
                    .bg(code_wash())
                    .child(caption)
            })
            .when(open && foldable, |base| {
                base.child(render(
                    content().px_2().py_1().border_t_1().border_color(rgb(LINE)),
                    body,
                    d.children,
                ))
            })
    }

    fn tabs(&self, d: Directive<'_>, render: &mut Render<'_>) -> Div {
        let active = d.tab(self.controls.choices);
        let mut base = self.group_title(d, render);
        let mut tabs = wrap()
            .id(format!("markdown-tabs-{}-{}", self.controls.node, d.id))
            .role(Role::TabList)
            .gap_1()
            .pb_1()
            .border_b_1()
            .border_color(rgb(LINE));
        let mut has_tabs = false;
        for (index, tab) in members(d.children, Kind::Tab).enumerate() {
            has_tabs = true;
            let caption = self.title(
                tab,
                title(div()),
                format!("Tab {}", index + 1).into(),
                render,
            );
            tabs = tabs.child(
                self.button(d.id, "tab", index)
                    .role(Role::Tab)
                    .aria_selected(index == active)
                    .max_w_full()
                    .border_color(rgb(LINE))
                    .when(index == active, |tab| {
                        tab.bg(rgb(SELECT))
                            .border_color(rgb(BLUE))
                            .text_color(rgb(INK))
                    })
                    // The caption owns presses for selection/links in transcripts.
                    // Keep an activation target alongside it, as for fold chevrons.
                    .child(
                        compact_icon(if index == active {
                            ic::CHECK
                        } else {
                            ic::CHEVRON_RIGHT
                        })
                        .px_1(),
                    )
                    .child(caption)
                    .on_click(self.action(d.id, index)),
            );
        }
        if has_tabs {
            base = base.child(tabs);
        }
        let mut index = 0;
        self.runs(d, Kind::Tab, base, render, |run, render| {
            let first = index;
            index += run.len();
            active
                .checked_sub(first)
                .and_then(|offset| run.get(offset))
                .and_then(Directive::of)
                .filter(|tab| !tab.body().is_empty())
                .map(|tab| render(tab_body(), tab.body(), tab.children))
        })
    }

    fn column(&self, d: Directive<'_>, render: &mut Render<'_>) -> Div {
        let base = content()
            .gap_1()
            .pl_2()
            .border_l_1()
            .border_color(rgb(LINE));
        let base = base.when(!d.title.is_empty(), |base| {
            base.child(render(
                title(div()).text_color(rgb(BLUE)),
                d.title.clone(),
                &[],
            ))
        });
        base.child(render(content(), d.body(), d.children))
    }

    fn group(
        &self,
        d: Directive<'_>,
        kind: Kind,
        render: &mut Render<'_>,
        mut show: impl FnMut(&[Block], &mut Render<'_>) -> Div,
    ) -> Div {
        self.runs(
            d,
            kind,
            self.group_title(d, render),
            render,
            |run, render| Some(show(run, render)),
        )
    }

    /// Only a run of direct members gets the group's custom layout. The ranges
    /// between runs (including non-member blocks) keep normal Markdown layout.
    fn runs(
        &self,
        d: Directive<'_>,
        kind: Kind,
        mut base: Div,
        render: &mut Render<'_>,
        mut show: impl FnMut(&[Block], &mut Render<'_>) -> Option<Div>,
    ) -> Div {
        let mut rest = d.children;
        let mut pos = d.title.end;
        while let Some(start) = rest.iter().position(|block| is_kind(block, kind)) {
            let before = pos..rest[start].range().start;
            base = self.prose(base, before, &rest[..start], render);
            let run = &rest[start..];
            let len = 1 + run
                .windows(2)
                .take_while(|pair| {
                    is_kind(&pair[1], kind)
                        && self.text[pair[0].range().end..pair[1].range().start]
                            .trim()
                            .is_empty()
                })
                .count();
            if let Some(group) = show(&run[..len], render) {
                base = base.child(group);
            }
            pos = run[len - 1].range().end;
            rest = &run[len..];
        }
        self.prose(base, pos..d.range.end, rest, render)
    }

    fn prose(
        &self,
        base: Div,
        range: Range<usize>,
        blocks: &[Block],
        render: &mut Render<'_>,
    ) -> Div {
        if blocks.is_empty() && self.text[range.clone()].trim().is_empty() {
            base
        } else {
            base.child(render(content(), range, blocks))
        }
    }

    fn step(
        &self,
        d: Directive<'_>,
        number: usize,
        continued: bool,
        render: &mut Render<'_>,
    ) -> Div {
        let tone = rgb(match &self.text[d.title.clone()] {
            "✓" => TEAL,
            "✗" => DANGER,
            _ => MUTED,
        });
        let marker = self.title(
            d,
            title(div()).w(rems(1.2)).text_center(),
            "○".into(),
            render,
        );
        row()
            .relative()
            .items_start()
            .gap_2()
            .when(continued, |base| {
                base.pb_1().child(
                    div()
                        .absolute()
                        .left(rems(0.6))
                        .top(rems(1.15))
                        .bottom_0()
                        .w(px(1.))
                        .bg(rgb(LINE)),
                )
            })
            .child(
                row()
                    .items_start()
                    .flex_none()
                    .gap_1()
                    .text_color(tone)
                    .child(marker)
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("{number}.")),
                    ),
            )
            .child(render(content().flex_1(), d.body(), d.children))
    }

    fn stat(&self, d: Directive<'_>, render: &mut Render<'_>) -> Div {
        let base = column()
            .max_w_full()
            .border_1()
            .border_color(rgb(LINE))
            .rounded_md()
            .bg(rgb(SELECT).alpha(0.36))
            .px_2()
            .py_1();
        let body = d.body();
        if !d.children.is_empty() {
            return render(base.gap_2(), body, d.children);
        }
        let source = &self.text[body.clone()];
        let value = source.trim_start();
        let start = body.start + source.len() - value.len();
        let value = value.trim_end();
        let label_offset = value.rfind(" · ");
        let values = &value[..label_offset.unwrap_or(value.len())];
        let mut line = div()
            .flex()
            .flex_wrap()
            .min_w_0()
            .items_center()
            .gap_x(px(4.));
        if let Some((before, arrow, after)) = shift(values) {
            let mid = start + before.len();
            let end = mid + arrow.len();
            line = line
                .child(render(
                    div().min_w_0().max_w_full().text_color(rgb(MUTED)),
                    start..mid,
                    &[],
                ))
                .child(render(div().text_color(rgb(MUTED)), mid..end, &[]))
                .child(render(
                    title(div()).max_w_full().text_color(rgb(INK)),
                    end..end + after.len(),
                    &[],
                ))
                .when_some(delta(before, after), |line, percent| {
                    line.child(label(format!("({percent:+.0}%)")))
                });
        } else {
            line = line.child(render(
                title(div()).max_w_full().text_color(rgb(INK)),
                start..start + values.len(),
                &[],
            ));
        }
        if let Some(offset) = label_offset {
            line = line.child(render(
                div()
                    .min_w_0()
                    .max_w_full()
                    .text_color(rgb(MUTED))
                    .text_size(rems(0.84)),
                start + offset..start + value.len(),
                &[],
            ));
        }
        base.child(line)
    }

    fn tree(&self, d: Directive<'_>, base: Div, render: &mut Render<'_>) -> Div {
        self.runs(d, Kind::Branch, base, render, |run, render| {
            Some(
                column().children(
                    members(run, Kind::Branch)
                        .enumerate()
                        .map(|(i, child)| self.branch(child, i + 1 == run.len(), render)),
                ),
            )
        })
    }

    fn branch(&self, d: Directive<'_>, last: bool, render: &mut Render<'_>) -> Div {
        let directory = self.text[d.title.clone()].trim_end().ends_with('/')
            || d.children.iter().any(|block| is_kind(block, Kind::Branch));
        let tone = rgb(LINE);
        let elbow = rems(0.62);
        let name = div().min_w_0().whitespace_normal().when(directory, |name| {
            name.text_color(rgb(BLUE)).font_weight(FontWeight::SEMIBOLD)
        });
        let base = column()
            .relative()
            .pl(rems(1.1))
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .w(px(1.))
                    .bg(tone)
                    .when(last, |line| line.h(elbow))
                    .when(!last, |line| line.bottom_0()),
            )
            .child(
                div()
                    .absolute()
                    .top(elbow)
                    .left_0()
                    .w(rems(0.78))
                    .h(px(1.))
                    .bg(tone),
            )
            .child(render(name, d.title.clone(), &[]));
        self.tree(d, base, render)
    }
}

fn shift(value: &str) -> Option<(&str, &str, &str)> {
    let (at, arrow) = [" → ", " -> "]
        .into_iter()
        .filter_map(|arrow| value.find(arrow).map(|at| (at, arrow)))
        .min_by_key(|(at, _)| *at)?;
    Some((
        &value[..at],
        &value[at..at + arrow.len()],
        &value[at + arrow.len()..],
    ))
}

fn number(value: &str) -> Option<(f64, &str)> {
    let value = value.trim();
    let digits = |s: &str| s.bytes().take_while(u8::is_ascii_digit).count();
    let sign = usize::from(value.starts_with(['-', '+']));
    let whole = digits(&value[sign..]);
    if whole == 0 {
        return None;
    }
    let mut end = sign + whole;
    if let Some(decimal) = value[end..].strip_prefix('.') {
        let fraction = digits(decimal);
        if fraction != 0 {
            end += 1 + fraction;
        }
    }
    Some((value[..end].parse().ok()?, value[end..].trim()))
}

fn delta(before: &str, after: &str) -> Option<f64> {
    let (from, unit) = number(before)?;
    let (to, next_unit) = number(after)?;
    if from == 0. || unit != next_unit {
        return None;
    }
    let percent = ((to - from) / from * 100. + 0.5).floor();
    (percent != 0. && percent.is_finite()).then_some(percent)
}
