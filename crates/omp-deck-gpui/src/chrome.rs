use self::ink as rgb;
use super::Deck;
use deck_core::{
    config::{Density, UiFont},
    theme,
};
use std::cell::Cell;

thread_local! {
    // GPUI builds and paints all descendants on the app thread.
    static COLORS: Cell<&'static theme::Palette> = Cell::new(theme::NativeTheme::Carbon.palette());
    static FAMILY: Cell<&'static str> = const { Cell::new("Inter") };
}
pub(super) fn family() -> &'static str {
    FAMILY.get()
}

pub(super) fn ink(token: u32) -> gpui::Rgba {
    let p = COLORS.get();
    let color = match token {
        INK => p.text_strong,
        MUTED | 0xb8c9de => p.weak,
        TEAL | 0x7ee0a1 | 0x7ee0a8 => p.ok,
        GOLD => p.warn,
        BLUE | 0xa6cdff | 0xa6d0ff => p.accent,
        LINE => p.stroke,
        CONTROL_LINE => theme::mix(p.stroke, p.accent, 0.36),
        // Card bodies stay achromatic. Structural rails keep the theme's panel tint.
        PANEL if p.bg.r > 128 => return gpui::rgb(0xffffff),
        PANEL => return gpui::rgb(0),
        0x0e1929 | 0x0d1929 | 0x0f1a2a => p.panel,
        SELECT | 0x182f4a | 0x10223a => p.raised,
        CHOSEN_LINE => theme::mix(p.stroke, p.accent, 0.65),
        0x1a304a | 0x1b3049 | 0x0b1523 | 0x192a3f | 0x16263a | 0x091221 | 0x142238 | 0x1a2b42
        | 0x101d30 | 0x18283e => p.surface,
        0x09111d => p.window,
        0x0e1724 => p.bg,
        0x213a55 => p.hover_bg,
        0x40658d | 0x527fab | 0x5282b8 | 0x405f80 => p.hover_line,
        0xff8e9e | 0xff8f8f | 0x6e3a44 | 0xff7b86 => p.danger,
        0x3a2029 | 0x2a1a22 => theme::mix(p.panel, p.danger, 0.12),
        0x2a2414 | 0x211f20 => theme::mix(p.panel, p.warn, 0.12),
        // Keep syntax and lane hues distinguishable on the light canvas.
        0xb79cff | 0xc1a7ff | 0xa98bff | 0xd7a6ff if p.bg.r > 128 => return gpui::rgb(0x6c42ba),
        0x6cc8ff | 0x7fe3ff | 0x8dddeb if p.bg.r > 128 => return gpui::rgb(0x00668e),
        0xff9cc8 | 0xff8eb4 | 0xf8a9d4 if p.bg.r > 128 => return gpui::rgb(0xa32a64),
        0x9bd36c | 0xb6dc86 if p.bg.r > 128 => return gpui::rgb(0x38711d),
        0xffb885 if p.bg.r > 128 => p.warn,
        0xc4a1ff | 0x4a4380 => p.accent,
        0xff9ec4 | 0xffa06a => p.warn,
        _ => return gpui::rgb(token),
    };
    let [r, g, b] = color.to_rgb();
    gpui::rgb(u32::from_be_bytes([0, r, g, b]))
}
use gpui::{prelude::*, *};

// GPUI's Linux renderer requires an 'm' even in a fallback face.
const SYMBOL_FACE: &str = "OmpDeck Symbols";

pub(super) fn symbol_fallbacks() -> FontFallbacks {
    static SYMBOLS: std::sync::LazyLock<FontFallbacks> =
        std::sync::LazyLock::new(|| FontFallbacks::from_fonts(vec![SYMBOL_FACE.into()]));
    SYMBOLS.clone()
}

pub(super) fn is_pua(c: char) -> bool {
    matches!(c, '\u{E000}'..='\u{F8FF}' | '\u{F0000}'..='\u{FFFFD}' | '\u{100000}'..='\u{10FFFD}')
}

/// Some text faces map private codepoints to letter alternates. Give omp's
/// icons their own runs so those mappings cannot preempt the symbol font.
pub(super) fn session_title(title: &str) -> StyledText {
    let text = StyledText::new(title.to_owned());
    let icons = title
        .char_indices()
        .filter(|(_, c)| is_pua(*c))
        .map(|(i, c)| i..i + c.len_utf8());
    if icons.clone().next().is_none() {
        return text;
    }
    // GPUI family overrides apply to whole runs. Split at each icon first.
    text.with_highlights(icons.clone().map(|r| (r, HighlightStyle::default())))
        .with_font_family_overrides(icons.map(|r| (r, SYMBOL_FACE.into())))
}

pub(super) fn session_heading(title: &str) -> Div {
    div()
        .font_weight(FontWeight::SEMIBOLD)
        .truncate()
        .child(session_title(title))
}

const INSPECTOR_WIDTH: Pixels = px(258.);
pub const INK: u32 = 0xe1ebfa;
pub const MUTED: u32 = 0x9bacbf;
pub const BLUE: u32 = 0x82baff;
pub const TEAL: u32 = 0x65deca;
pub const PANEL: u32 = 0x131e2d;
pub const LINE: u32 = 0x30445e;
pub(super) const CONTROL_LINE: u32 = 0x46759a;
pub const SELECT: u32 = 0x203b5b;
// Persistent selections stay quieter than the full hover fill and outline.
pub(super) const CHOSEN_LINE: u32 = 0x53718c;
pub const GOLD: u32 = 0xffcb78;
pub fn row() -> Div {
    div().flex().items_center().gap_2()
}
pub fn column() -> Div {
    div().flex().flex_col().min_h_0().min_w_0()
}
pub fn icon(glyph: &'static str) -> Div {
    div().font_family("lucide").text_size(rems(1.)).child(glyph)
}
pub fn label(text: impl Into<SharedString>) -> Div {
    div()
        .text_color(rgb(MUTED))
        .text_size(rems(0.8))
        .child(text.into())
}
pub fn heading(text: impl Into<SharedString>) -> Div {
    div()
        .font_weight(FontWeight::SEMIBOLD)
        .truncate()
        .child(text.into())
}
/// A phase-locked arc across tabs and virtualized rows. Only working sessions
/// schedule frames; the steady track remains visible with reduced motion.
pub(super) fn busy_ring() -> Div {
    div().flex_none().size(px(14.)).child(
        div().size_full().with_animation(
            "working",
            Animation::new(std::time::Duration::from_millis(960))
                .repeat_synced()
                .with_steps(16),
            |el, phase| {
                el.child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, (), window, _| {
                            let color = rgb(BLUE);
                            let center = bounds.center();
                            let radius = px(6.);
                            let at = |turn: f32| {
                                let (sin, cos) = (turn * std::f32::consts::TAU).sin_cos();
                                point(center.x + radius * sin, center.y - radius * cos)
                            };
                            window.paint_quad(quad(
                                bounds,
                                px(7.),
                                transparent_black(),
                                px(2.),
                                color.alpha(0.19),
                                BorderStyle::default(),
                            ));
                            let mut arc = PathBuilder::stroke(px(2.));
                            arc.move_to(at(phase));
                            arc.arc_to(point(radius, radius), px(0.), true, true, at(phase + 0.72));
                            if let Ok(path) = arc.build() {
                                window.paint_path(path, color);
                            }
                        },
                    )
                    .size_full(),
                )
            },
        ),
    )
}

pub(super) fn running_pulse() -> Animation {
    Animation::new(std::time::Duration::from_millis(1300))
        .repeat()
        .with_easing(pulsating_between(0.3, 1.0))
}

pub fn panel() -> Div {
    column()
        .bg(rgb(PANEL))
        .border_1()
        .border_color(rgb(LINE))
        .rounded_xl()
        .overflow_hidden()
}
/// Apply the bevel in the same paint as the outline. No extra layout child,
/// hitbox or animation frames for each control.
pub(super) fn lift(style: StyleRefinement) -> StyleRefinement {
    bevel(style, rgb(BLUE))
}

fn bevel(style: StyleRefinement, accent: Rgba) -> StyleRefinement {
    style.border_color(accent).shadow(vec![
        BoxShadow::new(px(0.), px(2.), accent.alpha(0.34).into())
            .blur_radius(px(5.))
            .inset(),
        BoxShadow::new(px(0.), px(-2.), gpui::black().alpha(0.25))
            .blur_radius(px(3.))
            .inset(),
        BoxShadow::new(px(0.), px(2.), gpui::black().alpha(0.24)).blur_radius(px(4.)),
    ])
}

/// Reversible navigation responds to the press, not the end of a click.
/// Keep keyboard and touch activation, and leave commands on normal clicks.
pub(super) trait NavigationPress: StatefulInteractiveElement {
    fn on_navigate(self, navigate: impl Fn(&Point<Pixels>, &mut Window, &mut App) + 'static) -> Self
    where
        Self: Sized,
    {
        let navigate = std::rc::Rc::new(navigate);
        let press = navigate.clone();
        self.on_mouse_down(MouseButton::Left, move |e, w, cx| {
            press(&e.position, w, cx);
        })
        .on_click(move |e, w, cx| {
            if !matches!(e, ClickEvent::Mouse(_)) {
                navigate(&e.position(), w, cx);
            }
        })
    }
}
impl NavigationPress for Stateful<Div> {}

pub(super) fn section_header(id: impl Into<ElementId>) -> Stateful<Div> {
    let light = COLORS.get().bg.r > 128;
    let accent = rgb(BLUE);
    let surface = rgb(PANEL);
    let face = |top, bottom| {
        linear_gradient(
            180.,
            linear_color_stop(surface.blend(accent.alpha(top)), 0.),
            linear_color_stop(surface.blend(accent.alpha(bottom)), 1.),
        )
    };
    let (rest, hovered) = if light {
        (face(0.06, 0.20), face(0.10, 0.26))
    } else {
        (face(0.26, 0.11), face(0.34, 0.17))
    };
    button_base(id)
        .flex_shrink_0()
        .rounded_md()
        .bg(rest)
        .border_color(rgb(CHOSEN_LINE).blend(accent.alpha(0.32)))
        .text_color(rgb(INK))
        .shadow(vec![
            BoxShadow::new(
                px(0.),
                px(1.),
                gpui::white().alpha(if light { 0.9 } else { 0.22 }),
            )
            .inset(),
            BoxShadow::new(
                px(0.),
                px(-2.),
                gpui::black().alpha(if light { 0.10 } else { 0.30 }),
            )
            .inset(),
            BoxShadow::new(
                px(0.),
                px(2.),
                gpui::black().alpha(if light { 0.18 } else { 0.40 }),
            )
            .blur_radius(px(3.)),
        ])
        .hover(move |s| lift(s).bg(hovered))
}

/// A flat selection reads as persistent state, not another raised action.
pub(super) fn chosen<T: Styled>(style: T) -> T {
    let light = COLORS.get().bg.r > 128;
    style
        .bg(if light {
            gpui::black().alpha(0.04)
        } else {
            gpui::white().alpha(0.04)
        })
        .border_color(rgb(CHOSEN_LINE))
        .text_color(rgb(INK))
        .shadow(Vec::new())
}

/// Keep the lower edge close to the surface and let the accent catch the top edge.
pub(super) fn button_face(surface: u32) -> Background {
    gradient(rgb(surface), rgb(BLUE))
}

fn gradient(base: Rgba, accent: Rgba) -> Background {
    let (top, bottom) = if COLORS.get().bg.r > 128 {
        (0.01, 0.065)
    } else {
        (0.095, 0.01)
    };
    linear_gradient(
        180.,
        linear_color_stop(base.blend(accent.alpha(top)), 0.),
        linear_color_stop(base.blend(accent.alpha(bottom)), 1.),
    )
}

pub(super) fn raised_button(id: impl Into<ElementId>) -> Stateful<Div> {
    raised(button(id).flex_shrink_0())
}

pub(super) fn raised<T: Styled>(style: T) -> T {
    style
        .bg(button_face(0x0b1523))
        .border_color(rgb(CONTROL_LINE))
        .text_color(rgb(INK))
        .shadow(vec![
            BoxShadow::new(px(0.), px(1.), gpui::white().alpha(0.09)).inset(),
            BoxShadow::new(px(0.), px(2.), gpui::black().alpha(0.16)).blur_radius(px(4.)),
        ])
}

pub(crate) fn code_wash() -> Rgba {
    rgb(SELECT).alpha(0.32)
}

/// Text selection is distinct from the theme's raised surfaces and syntax washes.
/// Keep the normal text foreground legible in custom-painted editors too.
pub(crate) fn selection_fill() -> Rgba {
    if COLORS.get().bg.r > 128 {
        gpui::rgb(0x97caff)
    } else {
        gpui::rgb(0x285fa4)
    }
}

pub(crate) fn selection_style() -> HighlightStyle {
    HighlightStyle {
        background_color: Some(selection_fill().into()),
        color: Some(rgb(INK).into()),
        ..Default::default()
    }
}

/// GPUI combines overlapping styles in hash-set order. Split at the selection
/// boundaries first, then give selection the final say over syntax and search.
pub(crate) fn selected_spans(
    spans: Vec<(std::ops::Range<usize>, HighlightStyle)>,
    range: std::ops::Range<usize>,
) -> Vec<(std::ops::Range<usize>, HighlightStyle)> {
    let selection = selection_style();
    combine_highlights(spans, [(range.clone(), HighlightStyle::default())])
        .map(|(part, mut style)| {
            if range.contains(&part.start) {
                style.background_color = selection.background_color;
                style.color = selection.color;
                style.fade_out = None;
            }
            (part, style)
        })
        .collect()
}

type CopyContents = dyn Fn(&App) -> Option<String>;
#[derive(IntoElement)]
struct CopyBlock {
    id: ElementId,
    title: &'static str,
    contents: Box<CopyContents>,
}

pub(crate) fn copy_block(
    id: impl Into<ElementId>,
    title: &'static str,
    contents: impl Fn(&App) -> Option<String> + 'static,
) -> impl IntoElement {
    CopyBlock {
        id: id.into(),
        title,
        contents: Box::new(contents),
    }
}

impl RenderOnce for CopyBlock {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            id,
            title,
            contents,
        } = self;
        let timer = window.use_keyed_state(id.clone(), cx, |_, _| None::<Task<()>>);
        let copied = timer.read(cx).is_some();
        button(id)
            .flex_none()
            .px_2()
            .py(px(2.))
            .gap_1()
            .border_color(rgb(CONTROL_LINE))
            .bg(button_face(PANEL))
            .child(
                icon(if copied {
                    "\u{e06c}"
                } else {
                    desktop::chat_glyph("copy")
                })
                .text_size(rems(0.86))
                .when(copied, |d| d.text_color(rgb(TEAL))),
            )
            .child(label("Copy"))
            .tooltip(crate::inventory::tip(title))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                if let Some(text) = contents(cx).filter(|text| !text.is_empty()) {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                    timer.update(cx, |slot, cx| {
                        *slot = Some(cx.spawn(async move |state, cx| {
                            cx.background_executor()
                                .timer(std::time::Duration::from_millis(1200))
                                .await;
                            let _ = state.update(cx, |slot, cx| {
                                *slot = None;
                                cx.notify();
                            });
                        }));
                        cx.notify();
                    });
                }
            })
    }
}

/// Semantic actions keep their own hue in both the face and the hover bevel.
pub(super) fn toned(style: Stateful<Div>, tone: u32) -> Stateful<Div> {
    let accent = rgb(tone);
    let surface = rgb(0x0b1523);
    style
        .bg(gradient(surface, accent))
        .text_color(accent)
        .border_color(rgb(LINE).blend(accent.alpha(0.46)))
        .shadow_sm()
        .hover(move |s| bevel(s, accent).bg(surface.blend(accent.alpha(0.22))))
}

pub(super) fn toned_button(id: impl Into<ElementId>, tone: u32) -> Stateful<Div> {
    toned(button_base(id), tone)
}

/// Page switches sit on the navigation baseline, distinct from raised actions.
pub(crate) fn page_tab(
    id: impl Into<ElementId>,
    selected: bool,
    content: impl IntoElement,
) -> Stateful<Div> {
    column()
        .id(id)
        .role(Role::Tab)
        .aria_selected(selected)
        .tab_index(0)
        .flex_shrink_0()
        .cursor_pointer()
        .text_size(rems(0.9))
        .text_color(rgb(MUTED))
        .when(selected, |s| {
            s.bg(rgb(BLUE).alpha(0.12))
                .text_color(rgb(BLUE))
                .font_weight(FontWeight::SEMIBOLD)
        })
        .when(!selected, |s| {
            s.hover(|s| s.bg(rgb(SELECT)).text_color(rgb(INK)))
        })
        .focus_visible(|s| s.bg(rgb(SELECT)).text_color(rgb(INK)))
        .child(div().px(px(10.)).py(px(6.)).child(content))
        .child(div().h(px(3.)).w_full().when(selected, |s| s.bg(rgb(BLUE))))
}

pub fn button(id: impl Into<ElementId>) -> Stateful<Div> {
    button_base(id).hover(|s| lift(s).bg(rgb(SELECT)).text_color(rgb(INK)))
}

fn button_base(id: impl Into<ElementId>) -> Stateful<Div> {
    row()
        .id(id)
        .px_2()
        .py_1()
        .rounded_lg()
        .cursor_pointer()
        .text_color(rgb(MUTED))
        .border_1()
        .border_color(transparent_black())
}
fn bar() -> Div {
    row()
        .h(rems(2.86))
        .flex_shrink_0()
        .px_3()
        .border_b_1()
        .border_color(rgb(LINE))
}

fn detail_value(id: &'static str, glyph: &'static str, key: &'static str, value: String) -> Div {
    let value = SharedString::from(value);
    column()
        .gap_1()
        .flex_shrink_0()
        .child(
            row()
                .gap_1()
                .child(icon(glyph).text_size(px(14.)).text_color(rgb(BLUE)))
                .child(label(key).flex_1())
                .child(
                    button(id)
                        .px_1()
                        .py_1()
                        .child(icon("\u{e09e}").text_size(px(13.)))
                        .tooltip(crate::inventory::tip(if key == "Project" {
                            "Copy project path"
                        } else {
                            "Copy session ID"
                        }))
                        .on_click({
                            let value = value.clone();
                            move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(value.to_string()))
                            }
                        }),
                ),
        )
        .child(
            div()
                .whitespace_normal()
                .text_size(px(12.))
                .line_height(px(18.))
                .font_family("JetBrains Mono")
                .child(value),
        )
}

impl Deck {
    fn inspector(&mut self, blocked: bool, cx: &Context<Self>) -> Div {
        let mut body = column().id("agents").overflow_y_scroll().gap_3().p_3();
        if let Some(active) = self.active {
            let tab = &self.tabs[active];
            let (status, tone) = if tab.exited {
                ("Exited", MUTED)
            } else if tab.attention {
                ("Needs you", GOLD)
            } else if tab.busy {
                ("Working", BLUE)
            } else {
                ("Idle", TEAL)
            };
            let mut identity = column()
                .flex_shrink_0()
                .gap_2()
                .child(
                    row()
                        .child(session_heading(&tab.label).min_w_0().flex_1())
                        .child(
                            label(status)
                                .flex_shrink_0()
                                .text_color(rgb(tone))
                                .rounded_md()
                                .px_2()
                                .py_1()
                                .bg(rgb(SELECT)),
                        ),
                )
                .child(detail_value(
                    "copy-project",
                    "\u{e0d7}",
                    "Project",
                    tab.cwd.display().to_string(),
                ));
            if let Some((_, entry)) = tab.path.as_deref().and_then(|p| self.nav.lookup(p)) {
                identity = identity.child(detail_value(
                    "copy-session",
                    "\u{e40d}",
                    "Session ID",
                    entry.session.id.clone(),
                ));
            }
            body = body
                .child(self.session_actions(true, blocked, cx))
                .child(identity);
            if let Some(session) = tab.path.as_deref()
                && let Some(snapshot) = self.desktop.inspector_agents(session)
            {
                let agents = snapshot.agents();
                let folded = self.inspector_agents_folded;
                body = body.child(
                    section_header("details-agents")
                        .py_2()
                        .child(icon("\u{e1bb}").text_color(rgb(BLUE)))
                        .child(heading("Agents").flex_1())
                        .child(
                            label(agents.len().to_string())
                                .px_2()
                                .rounded_full()
                                .bg(rgb(PANEL)),
                        )
                        .child(icon(if folded { "\u{e06f}" } else { "\u{e06d}" }))
                        .on_navigate(cx.listener(|d, _, _, cx| {
                            d.inspector_agents_folded = !d.inspector_agents_folded;
                            cx.notify();
                        })),
                );
                if agents.is_empty() && !folded {
                    body = body.child(label("No subagents in this session."));
                }
                use deck_core::agents::AgentStatus;
                // Keep snapshot indices and order within each group, including nested agents.
                let rows = agents.iter().zip(&snapshot.cards).enumerate();
                let running_first = rows
                    .clone()
                    .filter(|(_, (a, _))| a.status == AgentStatus::Running)
                    .chain(rows.filter(|(_, (a, _))| a.status != AgentStatus::Running));
                for (i, (a, info)) in running_first.take(if folded { 0 } else { agents.len() }) {
                    let running = a.status == AgentStatus::Running;
                    if self
                        .agent_folds
                        .get(&a.id)
                        .is_some_and(|&previous| previous != running)
                    {
                        self.agent_folds.remove(&a.id);
                    }
                    let folded = self.agent_folds.get(&a.id).copied().unwrap_or(!running);
                    let parked = info.live == Some(deck_core::ctl::LiveStatus::Parked);
                    let status = if parked {
                        "parked"
                    } else {
                        desktop::fleet::status_label(a.status)
                    };
                    let tone = match a.status {
                        AgentStatus::Running => TEAL,
                        AgentStatus::Failed => 0xff8e9e,
                        AgentStatus::Aborted | AgentStatus::Interrupted => GOLD,
                        AgentStatus::Done => MUTED,
                    };
                    let id = a.id.clone();
                    let card = panel()
                        .id(("inspector-agent", i))
                        .flex_shrink_0()
                        .bg(rgb(if running { 0x192a3f } else { 0x0b1523 }))
                        .p_1()
                        .gap_1()
                        .child(
                            button(("agent", i))
                                .text_color(rgb(INK))
                                .child(icon("\u{e1bb}").text_color(rgb(tone)))
                                .child(heading(a.id.clone()).min_w_0().flex_1())
                                .child(label(status).text_color(rgb(tone)).flex_shrink_0())
                                .child(icon(if folded { "\u{e06f}" } else { "\u{e06d}" }))
                                .on_navigate(cx.listener(move |d, _, _, cx| {
                                    if d.agent_folds.remove(&id).is_none() {
                                        d.agent_folds.insert(id.clone(), running);
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(
                            row()
                                .flex_wrap()
                                .min_w_0()
                                .px_2()
                                .pb_1()
                                .gap_1()
                                .when_some(
                                    a.agent.as_deref().filter(|kind| !kind.is_empty()),
                                    |r, kind| {
                                        r.child(
                                            crate::inventory::pill(
                                                kind.to_owned(),
                                                crate::live::TASK_ROSE,
                                            )
                                            .max_w_full()
                                            .truncate(),
                                        )
                                    },
                                )
                                .child(
                                    label(format!(
                                        "{} · {}",
                                        if info.short_model.is_empty() {
                                            "Unknown model"
                                        } else {
                                            &info.short_model
                                        },
                                        a.thinking.as_deref().unwrap_or_else(|| {
                                            if info.thinking.is_empty() {
                                                "Default effort"
                                            } else {
                                                &info.thinking
                                            }
                                        })
                                    ))
                                    .min_w_0()
                                    .max_w_full()
                                    .truncate(),
                                ),
                        )
                        .when(!folded, |card| {
                            card.child(
                                div()
                                    .px_2()
                                    .py_1()
                                    .border_t_1()
                                    .border_color(rgb(LINE))
                                    .child(a.task_gist.clone()),
                            )
                            .child(label(format!(
                                "{} tools   ·   {} tokens   ·   ${:.2}",
                                a.tool_calls, a.tokens, a.cost
                            )))
                            .when(!blocked, |card| {
                                card.child(self.reader_actions(
                                    &desktop::fleet::CardKey::Tab(tab.uid),
                                    session,
                                    a,
                                    true,
                                    cx,
                                ))
                            })
                        });
                    body = if running && !parked {
                        let edge = rgb(tone);
                        body.child(card.with_animation(
                            ("inspector-pulse", i),
                            running_pulse(),
                            move |card, phase| card.border_color(edge.alpha(phase)),
                        ))
                    } else {
                        body.child(card)
                    };
                }
            }
        } else {
            body = body.child(label("Select a session to inspect it."));
        }
        panel()
            .when(!self.desktop.preferences().separated_panels, |p| {
                p.rounded_none()
            })
            .w(INSPECTOR_WIDTH)
            .flex_shrink_0()
            .child(
                bar()
                    .bg(rgb(0x1b3049))
                    .child(icon("\u{e40d}").text_color(rgb(BLUE)))
                    .child(heading("Session details").flex_1())
                    .child(
                        button("hide-inspector")
                            .child(icon("\u{e1b2}").text_size(px(14.)))
                            .on_click(cx.listener(|d, _, _, cx| {
                                d.inspector = Some(false);
                                cx.notify();
                            })),
                    ),
            )
            .child(body)
    }
}
impl Render for Deck {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let cfg = self.desktop.preferences();
        COLORS.set(theme::NativeTheme::resolve(cfg.style, cfg.theme).palette());
        FAMILY.set(match cfg.ui_font {
            UiFont::Auto => "Inter",
            UiFont::System => ".SystemUIFont",
            f => f.label(),
        });
        let rem = px(if cfg.density == Density::Compact {
            14.
        } else {
            16.
        }) * cfg.ui_scale;
        window.set_rem_size(rem);
        self.tick(window, cx);
        if !window.visibility().is_visible() {
            return div();
        }
        self.sync_workspace(cx);
        self.questions.sync(
            self.desktop.controllers(),
            self.active.map(|i| &self.tabs[i].target),
        );
        if self.desktop.dashboard().is_none() {
            self.fleet.dashboard_closed();
        }
        if let Some(page) = self.desktop.take_preferences() {
            self.preferences_page(page, cx);
        }
        let review_open = self.desktop.changes().is_some();
        if self
            .review
            .menu
            .as_ref()
            .is_some_and(|(_, uid, rev, _, _)| {
                self.desktop.active() != *uid
                    || self
                        .desktop
                        .changes()
                        .is_none_or(|v| v.listing_revision != *rev)
            })
            && let Some((popup, ..)) = self.review.menu.take()
            && popup.is_focused(window)
        {
            popup.restore_focus(window, cx);
        }
        if !review_open {
            self.review.expanded = false;
            self.review.resize = None;
        }
        let expanded = review_open && self.review.expanded;
        let docked = review_open
            && !expanded
            && self.desktop.dashboard().is_none()
            && !self.desktop.detail_open();
        let drawer = docked && window.viewport_size().width < px(950.);
        let review_width = self.review.extent(window.viewport_size().width);
        let overlay = self.desktop.inventory_open()
            || self.desktop.trails_open()
            || self.desktop.usage_open()
            || self.desktop.login_open()
            || expanded
            || self.desktop.detail_open()
            || self.desktop.advanced_page().is_some()
            || self.desktop.confirmation().is_some()
            || self.desktop.action_prompt().is_some()
            || self.questions.open
            || self.desktop.extensions_open()
            || self.desktop.backups_open()
            || self.updates.is_some()
            || self.desktop.destination_open()
            || self.phone.open
            || self.desktop.mobile_form().is_some()
            || self.preferences.is_some()
            || self.commands.is_some()
            || self.picker.is_some();
        let modal = overlay || self.desktop.dashboard().is_some() || self.live.zoom.is_some();
        if modal && !self.was_modal {
            self.live.end_drag();
            if self.active.is_some_and(|i| {
                self.terminal.focused(window)
                    || self
                        .drafts
                        .get(&self.tabs[i].uid)
                        .is_some_and(|e| e.read(cx).focused(window))
            }) || self
                .live
                .remote_focus
                .as_ref()
                .is_some_and(|f| f.is_focused(window))
            {
                self.workspace_focus.focus(window, cx);
            }
            self.request_focus = false;
        }
        if let Some(center) = &self.updates
            && self.desktop.confirmation().is_none()
            && !self.desktop.login_open()
            && !center.focus.contains_focused(window, cx)
        {
            center.focus.focus(window, cx);
        }
        if std::mem::replace(&mut self.was_modal, modal) && !modal {
            self.request_focus = true;
        }
        // The host retains the previous tab while an empty slot has focus. Never
        // leave its (now invisible) editor listening for keyboard input.
        if modal {
            self.request_focus = false;
        } else if self
            .desktop
            .split()
            .is_some_and(|s| s.focused_uid().is_none())
        {
            if self.request_focus
                || self.terminal.focused(window)
                || self.active.is_some_and(|i| {
                    self.drafts
                        .get(&self.tabs[i].uid)
                        .is_some_and(|field| field.read(cx).focused(window))
                })
            {
                self.workspace_focus.focus(window, cx);
            }
            self.request_focus = false;
        }
        self.desktop.mobile_track();
        let wide = window.viewport_size().width >= px(1080.);
        // Don't let the optional inspector squeeze the editor on laptop displays.
        // An explicit Details toggle always takes precedence over automatic layout.
        let insights = self.insights.open.is_some()
            && self.active.is_some()
            && self.desktop.dashboard().is_none()
            && self
                .desktop
                .split()
                .is_none_or(|s| s.focused_uid().is_some());
        let inspector_width = if insights {
            px(if wide { 348. } else { 294. })
        } else {
            INSPECTOR_WIDTH
        };
        let inspect = insights
            || self.inspector.unwrap_or_else(|| {
                self.active.is_some()
                    && self.desktop.split().is_none()
                    && window.viewport_size().width >= px(1440.)
            });
        let sidebar_width = self.sidebar_extent(window.viewport_size().width);
        let left = self.sidebar
            && (wide || !inspect || self.active.is_none())
            && (!docked || window.viewport_size().width - review_width - sidebar_width >= px(435.));
        let right =
            !docked && !self.desktop.detail_open() && inspect && (wide || self.active.is_some());
        self.live.drag_selection(window);
        let header = self.title_strip(window, left, right, wide, cx);
        if let Some(i) = self.active
            && self.nav.reveal
        {
            self.nav.tabs.scroll_to_item(i);
            // When visible the sidebar also consumes the reveal to center its row.
            if !left {
                self.nav.reveal = false;
            }
        }
        let gutter = if self.desktop.preferences().separated_panels {
            rem * 0.5
        } else {
            px(0.)
        };
        let mut tab_width = window.viewport_size().width - rem;
        if docked && !drawer {
            tab_width -= review_width + gutter;
        }
        if left {
            tab_width -= sidebar_width + gutter;
        }
        if right {
            tab_width -= inspector_width + gutter;
        }
        let center = column()
            .flex_1()
            .gap(gutter)
            .child(self.tab_strip(cx))
            .child(if self.desktop.detail_open() {
                self.agent_detail(window, cx)
            } else if self.desktop.dashboard().is_some() {
                self.fleet_panel(window, cx).into_any_element()
            } else {
                self.pane_area(window, tab_width, cx).into_any_element()
            });
        if let Some(p) = &self.picker
            && self.commands.is_none()
            && self.desktop.confirmation().is_none()
            && !self.questions.open
            && self.desktop.action_prompt().is_none()
            && !self.desktop.login_open()
            && !p.provider_filter.read(cx).focused(window)
        {
            p.search.update(cx, |s, cx| s.focus(window, cx));
        }
        let surface = column()
            .size_full()
            .track_focus(&self.workspace_focus)
            .capture_any_mouse_down(cx.listener(|d, e: &MouseDownEvent, _, cx| {
                if e.button == MouseButton::Left
                    && !e.modifiers.shift
                    && d.menu.is_none()
                    && d.live.clear_selection()
                {
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|d, _, _, cx| {
                    d.live.end_drag();
                    d.nav.end_dock_drag();
                    d.review.resize = None;
                    if d.end_sidebar_drag() {
                        cx.notify();
                    }
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|d, _, _, cx| {
                    d.live.end_drag();
                    d.nav.end_dock_drag();
                    d.review.resize = None;
                    if d.end_sidebar_drag() {
                        cx.notify();
                    }
                }),
            )
            .on_mouse_move(cx.listener(|d, e: &MouseMoveEvent, w, cx| {
                if e.pressed_button != Some(MouseButton::Left) {
                    d.nav.end_dock_drag();
                    d.review.resize = None;
                    d.live.end_drag();
                    if d.end_sidebar_drag() {
                        cx.notify();
                    }
                } else if d.drag_dock(e.position.y, w.viewport_size().height, cx)
                    | d.drag_sidebar(e.position.x, w.viewport_size().width)
                    | d.review.drag(e.position.x, w.viewport_size().width)
                    | d.live.dragging
                {
                    cx.notify();
                }
            }))
            .when(self.sidebar_dragging(), |s| {
                s.cursor(CursorStyle::ResizeLeftRight)
            })
            .bg(rgb(0x09111d))
            .font(Font {
                fallbacks: Some(symbol_fallbacks()),
                ..font(family())
            })
            .text_size(rems(13. / 14.))
            .text_color(rgb(INK))
            .p_2()
            .gap_2()
            // GPUI 0.3 translates FileDrop into mouse events *after* it chooses
            // input modality. An external drag starting just after typing would
            // otherwise suppress every hovered hitbox, including on_drop.
            .on_drag_move::<ExternalPaths>(|drag, window, cx| {
                if window.last_input_was_keyboard() {
                    let motion = drag.event.clone();
                    window.defer(cx, move |window, cx| {
                        if cx.has_active_drag() && window.last_input_was_keyboard() {
                            window.dispatch_event(PlatformInput::MouseMove(motion), cx);
                        }
                    });
                }
            })
            .capture_key_down(cx.listener(Self::shortcut))
            .child(header)
            .children(self.connection_banners())
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .gap(gutter)
                    .when(left, |r| {
                        r.child(self.project_sidebar(
                            sidebar_width,
                            window.viewport_size().height,
                            gutter,
                            cx,
                        ))
                    })
                    .child(center)
                    .relative()
                    .when(docked, |r| {
                        let panel = self.changes_panel(review_width, window, cx);
                        if drawer {
                            r.child(
                                div()
                                    .absolute()
                                    .top_0()
                                    .bottom_0()
                                    .right_0()
                                    .w(review_width)
                                    .child(panel),
                            )
                        } else {
                            r.child(panel)
                        }
                    })
                    .when(right, |r| {
                        r.child(if insights {
                            self.insights_panel(cx).w(inspector_width)
                        } else {
                            self.inspector(overlay, cx)
                        })
                    }),
            )
            .when(expanded, |d| {
                d.child(self.changes_panel(window.viewport_size().width, window, cx))
            })
            .when(review_open, |d| d.children(self.file_menu(window, cx)))
            .when_some(self.tools.as_ref(), |d, menu| {
                d.child(self.tools_menu(menu, window, cx))
            })
            .when_some(self.picker.as_ref(), |d, p| {
                d.child(self.model_picker(p, window.viewport_size(), cx))
            })
            .when_some(self.live.zoom.clone(), |d, image| {
                d.child(
                    div()
                        .absolute()
                        .inset_0()
                        .occlude()
                        .bg(rgba(0x030712e8))
                        .p_6()
                        .child(img(image).size_full().object_fit(ObjectFit::Contain))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|d, _, _, cx| {
                                d.live.zoom = None;
                                cx.notify();
                            }),
                        ),
                )
            })
            .when(self.desktop.inventory_open(), |d| {
                d.child(self.inventory_panel(window, cx))
            })
            .when(self.desktop.usage_open(), |d| {
                d.child(self.usage_panel(window, cx))
            })
            .when(self.desktop.trails_open(), |d| {
                d.child(self.trails_panel(window, cx))
            })
            .when(self.commands.is_some(), |d| {
                d.child(self.commands_panel(window.viewport_size(), cx))
            })
            .when(self.configuration_open(), |d| {
                d.child(self.configuration_panel(window, cx))
            })
            .when_some(self.menu.as_ref(), |d, m| {
                // A zero-height in-flow wrapper still adds the column gap.
                d.child(self.context_menu(m, window, cx).absolute())
            })
            .when(self.desktop.action_prompt().is_some(), |d| {
                d.child(self.action_panel(window, cx))
            })
            .when(self.desktop.backups_open(), |d| {
                d.child(self.backups_panel(window, cx))
            })
            .when(self.updates.is_some(), |d| d.child(self.update_panel(cx)))
            .when(self.desktop.destination_open(), |d| {
                d.child(self.destination_panel(window, cx))
            })
            .when(
                self.phone.open || self.desktop.mobile_form().is_some(),
                |d| d.child(self.phone_panel(window, cx)),
            )
            .when(self.questions.open, |d| {
                d.child(self.question_panel(window, cx))
            })
            .when(self.desktop.login_open(), |d| {
                d.child(self.provider_login_panel(window, cx))
            })
            .when_some(self.desktop.confirmation(), |d, (q, draft)| {
                if let Some(review) = self.backup_restore_confirmation(cx) {
                    return d.child(review);
                }
                let tone = if q.danger { rgb(0xff8f8f) } else { rgb(BLUE) };
                d.child(
                    div()
                        .absolute()
                        .inset_0()
                        .occlude()
                        .bg(rgba(0x02060abe))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            panel()
                                .w(px(550.))
                                .max_w(relative(0.9))
                                .max_h(relative(0.85))
                                .shadow_lg()
                                .border_color(tone.alpha(0.55))
                                .child(
                                    row()
                                        .flex_shrink_0()
                                        .bg(tone.alpha(0.07))
                                        .p_4()
                                        .gap_3()
                                        .border_b_1()
                                        .border_color(rgb(LINE))
                                        .child(
                                            row().p_2().rounded_lg().bg(tone.alpha(0.13)).child(
                                                icon(if q.danger {
                                                    "\u{e193}"
                                                } else {
                                                    "\u{e0f9}"
                                                })
                                                .text_size(px(18.))
                                                .text_color(tone),
                                            ),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .whitespace_normal()
                                                .text_size(rems(1.1))
                                                .child(q.title.clone()),
                                        ),
                                )
                                .child(
                                    column()
                                        .id("confirm-body")
                                        .overflow_y_scroll()
                                        .p_4()
                                        .gap_3()
                                        .child(div().whitespace_normal().child(q.body.clone()))
                                        .when_some(draft, |c, text| {
                                            c.child(
                                                column()
                                                    .flex_shrink_0()
                                                    .gap_2()
                                                    .child(
                                                        label("Unsent draft").text_color(rgb(GOLD)),
                                                    )
                                                    .child(
                                                        div()
                                                            .id("draft-preview")
                                                            .max_h(px(140.))
                                                            .overflow_y_scroll()
                                                            .bg(rgb(PANEL))
                                                            .border_1()
                                                            .border_color(rgb(LINE))
                                                            .p_3()
                                                            .rounded_lg()
                                                            .whitespace_normal()
                                                            .child(text.to_owned()),
                                                    ),
                                            )
                                        }),
                                )
                                .child(
                                    row()
                                        .p_3()
                                        .flex_shrink_0()
                                        .flex_wrap()
                                        .border_t_1()
                                        .border_color(rgb(LINE))
                                        .justify_end()
                                        .child(
                                            raised_button("reject")
                                                .child(if draft.is_some() {
                                                    "Keep draft"
                                                } else {
                                                    "Cancel"
                                                })
                                                .on_click(cx.listener(|d, _, _, cx| {
                                                    d.desktop.confirm(false);
                                                    d.request_focus = true;
                                                    cx.notify();
                                                })),
                                        )
                                        .child(
                                            (if q.danger {
                                                toned_button("approve", 0xff8f8f)
                                            } else {
                                                raised_button("approve")
                                            })
                                            .child(q.confirm_label.clone())
                                            .px_3()
                                            .py_2()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .on_click(cx.listener(|d, _, _, cx| {
                                                d.desktop.confirm(true);
                                                d.request_focus = true;
                                                cx.notify();
                                            })),
                                        ),
                                ),
                        ),
                )
            });
        surface
            .children(self.feedback(window, cx))
            .when(self.client_frame(window), |s| {
                crate::frame::resizable(s, window)
            })
    }
}
