//! The Resume view of the hub: omp's `/resume` picker over omp, Claude Code and Codex sessions.

use super::sessions::row_base;
use super::*;
use desktop::inventory::{
    ForeignLoad, ForeignSession, Row, Then, bookmark_tip, flow_text, foreign_lines, omp_lines,
};
use std::{ops::Range, rc::Rc};

const OMP_ROW_H: f32 = 52.;
const FOREIGN_ROW_H: f32 = 66.;
const GUTTER: f32 = 30.;
const ACTIONS_W: f32 = 170.;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tone {
    Plain,
    /// A toggled-on state (a bookmarked session).
    Lit,
    Primary,
    Danger,
}

/// One hover button of a row.
struct Slot {
    glyph: &'static str,
    tip: String,
    enabled: bool,
    tone: Tone,
    action: Rc<dyn Fn() -> SessionsAction>,
}

impl Deck {
    pub(super) fn resume_mode(&self, view: &HubView<'_>, cx: &Context<Self>) -> Div {
        column()
            .flex_1()
            .gap(px(8.))
            .child(self.resume_toolbar(view, cx))
            .child(origin_line(view))
            .child(
                pane()
                    .flex_1()
                    .gap_1()
                    .children(
                        view.resume
                            .error
                            .as_ref()
                            .map(|e| div().text_color(rgb(DANGER)).pb_1().child(e.clone())),
                    )
                    .child(self.resume_list(view, cx)),
            )
            .child(self.resume_footer(view, cx))
    }

    fn resume_toolbar(&self, view: &HubView<'_>, cx: &Context<Self>) -> Div {
        let r = view.resume;
        let mut bar = row().gap_1p5().flex_shrink_0().flex_wrap();
        for (i, src) in Source::ALL.into_iter().enumerate() {
            bar = bar.child(
                chip(("inv-source", i), src.label(), r.source == src)
                    .tooltip(tip(source_tip(src)))
                    .on_click(cx.listener(move |d, _, _, cx| {
                        let same = d
                            .desktop
                            .inventory()
                            .is_some_and(|v| v.resume.source == src);
                        if !same {
                            d.inventory_do(SessionsAction::SetSource(src), cx);
                        }
                    })),
            );
        }
        if let Some(search) = &self.inventory.resume_filter {
            bar = bar
                .child(div().w(px(8.)))
                .child(self.input_slot(search, Some(300.), cx));
        }
        if let Some(project) = r.project.as_deref() {
            let all = r.all_projects;
            bar = bar.child(
                chip("inv-all-projects", "All projects", all)
                    .tooltip(tip(
                        "List the sessions of every project, not only the current one",
                    ))
                    .on_click(cx.listener(|d, _, _, cx| {
                        d.inventory_edit(cx, |e| e.resume.all_projects = !e.resume.all_projects)
                    })),
            );
            if !all {
                bar = bar
                    .child(label(format!("in {}", view.model.project_label(project))).truncate());
            }
        }
        bar
    }

    fn resume_list(&self, view: &HubView<'_>, cx: &Context<Self>) -> Div {
        let r = view.resume;
        let n = r.order().len();
        let no_match = |all: bool, hint: &'static str| {
            empty(
                ic::HISTORY,
                "No sessions match",
                if all {
                    "Nothing matches the filter."
                } else {
                    hint
                },
            )
        };
        match r.source {
            Source::Omp => {
                if !view.input.loaded {
                    empty(ic::HISTORY, "Scanning sessions…", "")
                } else if view.model.rows().is_empty() {
                    empty(
                        ic::HISTORY,
                        "No sessions found",
                        "omp has not saved any session in this sessions folder yet.",
                    )
                } else if n == 0 {
                    no_match(
                        r.all_projects,
                        "This project has no matching session — try “All projects”.",
                    )
                } else {
                    self.list_of(n, OMP_ROW_H, cx)
                }
            }
            Source::Foreign(src) => {
                let name = Source::Foreign(src).label();
                match r.foreign(src) {
                    ForeignLoad::Idle | ForeignLoad::Loading => {
                        empty(ic::HISTORY, &format!("Reading the {name} sessions…"), "")
                    }
                    ForeignLoad::Failed(e) => {
                        empty(ic::INFO, &format!("Could not read the {name} sessions"), e).child(
                            action_button("inv-retry", ic::REFRESH, "Try again", true, false)
                                .on_click(cx.listener(move |d, _, _, cx| {
                                    d.inventory_do(SessionsAction::ReloadForeign(src), cx)
                                })),
                        )
                    }
                    ForeignLoad::Ready(list) if list.is_empty() => empty(
                        ic::HISTORY,
                        &format!("No {name} sessions found"),
                        &format!("omp found no {name} session on this machine to import."),
                    ),
                    ForeignLoad::Ready(_) if n == 0 => no_match(
                        r.all_projects,
                        "No session of this project — try “All projects”.",
                    ),
                    ForeignLoad::Ready(_) => self.list_of(n, FOREIGN_ROW_H, cx),
                }
            }
        }
    }

    fn list_of(&self, n: usize, row_h: f32, cx: &Context<Self>) -> Div {
        column().flex_1().child(crate::scrollbar::uniform(
            "inv-resume-scroll",
            &self.inventory.list,
            uniform_list(
                "inv-resume",
                n,
                cx.processor(move |d, range: Range<usize>, _, cx| d.resume_rows(range, row_h, cx)),
            )
            .track_scroll(&self.inventory.list)
            .w_full()
            .flex_1()
            .min_h_0(),
        ))
    }

    fn resume_rows(
        &self,
        range: Range<usize>,
        row_h: f32,
        cx: &Context<Self>,
    ) -> Vec<Stateful<Div>> {
        let Some(view) = self.desktop.inventory() else {
            return Vec::new();
        };
        let r = view.resume;
        range
            .filter_map(|pos| {
                let &i = r.order().get(pos)?;
                match r.source {
                    Source::Omp => {
                        let row = view.model.rows().get(i)?;
                        let selected = r.pick
                            == Some(desktop::inventory::Pick::Session(row.path().to_path_buf()));
                        Some(self.omp_resume_row(pos, row, selected, row_h, &view, cx))
                    }
                    Source::Foreign(src) => {
                        let ForeignLoad::Ready(list) = r.foreign(src) else {
                            return None;
                        };
                        let s = list.get(i)?;
                        let selected =
                            r.pick == Some(desktop::inventory::Pick::Foreign(s.id.clone()));
                        Some(self.foreign_resume_row(pos, s, selected, row_h, &view, cx))
                    }
                }
            })
            .collect()
    }

    fn omp_resume_row(
        &self,
        pos: usize,
        row: &Row,
        selected: bool,
        row_h: f32,
        view: &HubView<'_>,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let input = &view.input;
        let idle_flow = view.resume.flow.is_idle();
        let can = input.omp && idle_flow;
        let idle_op = input.op.is_none();
        let here_ok = input.here.is_ok();
        let path = row.path().to_path_buf();
        let lines = omp_lines(row, view.resume.all_projects);
        let resume_tip = match input.here {
            Ok(title) => {
                format!("Resume here — switch the tab “{title}” to this session (Enter)")
            }
            Err(why) => format!("Resume here is unavailable: {why}"),
        };
        let slots = vec![
            Slot {
                glyph: ic::TRASH,
                tip: "Delete this session… (Ctrl+D)".to_owned(),
                enabled: can && idle_op,
                tone: Tone::Danger,
                action: {
                    let p = path.clone();
                    Rc::new(move || SessionsAction::Delete(vec![p.clone()]))
                },
            },
            Slot {
                glyph: ic::BOOKMARK,
                tip: bookmark_tip(row).to_owned(),
                enabled: can,
                tone: if row.bookmarked {
                    Tone::Lit
                } else {
                    Tone::Plain
                },
                action: {
                    let (id, pinned) = (row.entry.id.clone(), !row.bookmarked);
                    Rc::new(move || SessionsAction::Pin {
                        id: id.clone(),
                        pinned,
                    })
                },
            },
            Slot {
                glyph: ic::PENCIL,
                tip: "Rename… (Ctrl+R)".to_owned(),
                enabled: can && idle_op,
                tone: Tone::Plain,
                action: {
                    let p = path.clone();
                    Rc::new(move || SessionsAction::Rename(p.clone()))
                },
            },
            Slot {
                glyph: ic::EXTERNAL_LINK,
                tip: "Open in a new tab".to_owned(),
                enabled: can,
                tone: Tone::Plain,
                action: {
                    let p = path.clone();
                    Rc::new(move || SessionsAction::Open(p.clone()))
                },
            },
            Slot {
                glyph: ic::PLAY,
                tip: resume_tip,
                enabled: can && here_ok,
                tone: Tone::Primary,
                action: {
                    let p = path.clone();
                    Rc::new(move || SessionsAction::ResumeHere(p.clone()))
                },
            },
        ];
        let lead = if row.bookmarked {
            Some(icon(ic::BOOKMARK).text_size(px(15.)).text_color(rgb(BLUE)))
        } else if row.live.running {
            Some(div().size(px(7.)).rounded_full().bg(rgb(OK)))
        } else {
            None
        };
        let text = column()
            .flex_1()
            .min_w_0()
            .gap(px(3.))
            .child(
                div()
                    .truncate()
                    .text_size(px(13.5))
                    .text_color(rgb(if lines.stub { MUTED } else { INK }))
                    .child(lines.title),
            )
            .child(
                div()
                    .truncate()
                    .text_size(px(12.))
                    .text_color(rgb(MUTED))
                    .child(lines.sub),
            );
        resume_row_frame(
            ("inv-resume-row", pos),
            selected,
            row_h,
            lead,
            text,
            lines.activity,
            slots,
            pos,
            can,
            cx,
        )
    }

    fn foreign_resume_row(
        &self,
        pos: usize,
        s: &ForeignSession,
        selected: bool,
        row_h: f32,
        view: &HubView<'_>,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let input = &view.input;
        let can = input.omp && view.resume.flow.is_idle();
        let here_ok = input.here.is_ok();
        let lines = foreign_lines(s);
        let import = |then: Then| -> Rc<dyn Fn() -> SessionsAction> {
            let (source, id, cwd) = (s.source, s.id.clone(), s.cwd.clone());
            Rc::new(move || SessionsAction::ImportForeign {
                source,
                id: id.clone(),
                cwd: cwd.clone(),
                then,
            })
        };
        let resume_tip = match input.here {
            Ok(title) => {
                format!("Resume here — switch the tab “{title}” to this session (Enter)")
            }
            Err(why) => format!("Resume here is unavailable: {why}"),
        };
        let slots = vec![
            Slot {
                glyph: ic::EXTERNAL_LINK,
                tip: "Import and open in a new tab".to_owned(),
                enabled: can,
                tone: Tone::Plain,
                action: import(Then::NewTab),
            },
            Slot {
                glyph: ic::PLAY,
                tip: resume_tip,
                enabled: can && here_ok,
                tone: Tone::Primary,
                action: import(Then::ResumeHere),
            },
        ];
        let text = column()
            .flex_1()
            .min_w_0()
            .child(
                div()
                    .truncate()
                    .text_size(px(13.5))
                    .text_color(rgb(INK))
                    .child(lines.title),
            )
            .child(
                div()
                    .truncate()
                    .text_size(px(12.))
                    .text_color(rgb(INK))
                    .child(lines.folder),
            )
            .child(
                div()
                    .truncate()
                    .text_size(px(12.))
                    .text_color(rgb(MUTED))
                    .child(lines.first),
            );
        resume_row_frame(
            ("inv-resume-foreign", pos),
            selected,
            row_h,
            None,
            text,
            lines.age,
            slots,
            pos,
            can,
            cx,
        )
    }

    // ---------------------------------------------------------------- footer

    fn resume_footer(&self, view: &HubView<'_>, cx: &Context<Self>) -> Div {
        let r = view.resume;
        let busy = !r.flow.is_idle();
        let left = if busy {
            row()
                .gap_2()
                .child(icon(ic::REFRESH).text_color(rgb(BLUE)))
                .child(heading(flow_text(r)))
        } else if r.source == Source::Omp {
            hints(&[
                ("Enter", "resume"),
                ("Ctrl+R", "rename"),
                ("Alt+K", "bookmark"),
                ("Alt+Shift+K", "remove bookmark"),
                ("Ctrl+D", "delete"),
            ])
        } else {
            hints(&[("Enter", "import and resume")])
        };
        let (resume, open) = if busy {
            (None, None)
        } else {
            self.desktop
                .inventory_resume_actions()
                .unwrap_or((None, None))
        };
        let tip_text = self.desktop.inventory_resume_tip().unwrap_or_default();
        let (can_resume, can_open) = (resume.is_some(), open.is_some());
        row()
            .h(px(FOOT_H))
            .flex_shrink_0()
            .gap_2()
            .child(div().flex_1().min_w_0().child(left))
            .child(
                action_button(
                    "inv-resume-open",
                    ic::EXTERNAL_LINK,
                    "Open in new tab",
                    can_open,
                    false,
                )
                .tooltip(tip("Pick a session first"))
                .when(can_open, |b| {
                    b.on_click(cx.listener(|d, _, _, cx| {
                        if let Some((_, Some(a))) = d.desktop.inventory_resume_actions() {
                            d.inventory_do(a, cx);
                        }
                    }))
                }),
            )
            .child(
                primary_button("inv-resume-here", ic::PLAY, "Resume here", can_resume)
                    .tooltip(tip(&tip_text))
                    .when(can_resume, |b| {
                        b.on_click(cx.listener(|d, _, _, cx| {
                            if let Some((Some(a), _)) = d.desktop.inventory_resume_actions() {
                                d.inventory_do(a, cx);
                            }
                        }))
                    }),
            )
    }
}

/// Where Resume here goes (or why it cannot).
fn origin_line(view: &HubView<'_>) -> Div {
    match view.input.here {
        Ok(title) => row()
            .flex_shrink_0()
            .child(
                icon(ic::CORNER_DOWN_RIGHT)
                    .text_size(px(14.))
                    .text_color(rgb(BLUE)),
            )
            .child(label("Resume here switches the tab"))
            .child(heading(title.to_owned()).min_w_0().truncate()),
        Err(why) => row()
            .flex_shrink_0()
            .child(icon(ic::INFO).text_size(px(14.)).text_color(rgb(GOLD)))
            .child(label(why).text_color(rgb(GOLD)))
            .child(label("Enter opens the session in a new tab instead.")),
    }
}

/// Footer key hints: `(key, what)`.
fn hints(items: &[(&str, &str)]) -> Div {
    let mut r = row().gap_2().flex_wrap();
    for (key, what) in items {
        r = r.child(
            row()
                .gap_1p5()
                .child(
                    div()
                        .px(px(6.))
                        .h(px(20.))
                        .flex()
                        .items_center()
                        .rounded_sm()
                        .border_1()
                        .border_color(rgb(LINE))
                        .bg(rgb(RAISED))
                        .text_size(px(11.))
                        .font_family("JetBrains Mono")
                        .text_color(rgb(INK))
                        .child((*key).to_owned()),
                )
                .child(label((*what).to_owned())),
        );
    }
    r
}

/// A primary action with the full accent reserved for hover.
pub(super) fn primary_button(
    id: impl Into<ElementId>,
    glyph: &'static str,
    text: &str,
    enabled: bool,
) -> Stateful<Div> {
    row()
        .id(id)
        .h(px(32.))
        .px_3()
        .flex_shrink_0()
        .rounded_lg()
        .border_1()
        .map(crate::chrome::raised)
        .text_size(px(13.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(INK))
        .child(icon(glyph).text_size(px(15.)))
        .child(text.to_owned())
        .when(enabled, |b| {
            b.cursor_pointer().hover(|s| {
                crate::chrome::lift(s)
                    .bg(rgb(0xa6d0ff))
                    .text_color(rgb(FIELD_INK))
                    .border_color(rgb(0xa6d0ff))
            })
        })
        .when(!enabled, |b| b.opacity(0.4))
}

const FIELD_INK: u32 = 0x0b1523;

/// A resume list row: lead mark, text, and either the age or (on hover) the action buttons.
#[allow(clippy::too_many_arguments)]
fn resume_row_frame(
    id: (&'static str, usize),
    selected: bool,
    row_h: f32,
    lead: Option<Div>,
    text: Div,
    age: String,
    slots: Vec<Slot>,
    pos: usize,
    can: bool,
    cx: &Context<Deck>,
) -> Stateful<Div> {
    let mut buttons = row()
        .id(("inv-resume-actions", pos))
        .gap_1()
        .absolute()
        .right(px(10.))
        .top_0()
        .bottom_0()
        .invisible()
        .group_hover("inv-row", |s| s.visible());
    for (k, slot) in slots.into_iter().enumerate() {
        let (fill, ink) = match slot.tone {
            Tone::Primary => (BLUE, FIELD_INK),
            Tone::Danger => (0x2a1a22, DANGER),
            Tone::Lit => (SELECT, BLUE),
            Tone::Plain => (RAISED, MUTED),
        };
        let enabled = slot.enabled;
        let make = slot.action;
        buttons = buttons.child(
            div()
                .id(("inv-resume-action", pos * 8 + k))
                .size(px(26.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_md()
                .border_1()
                .border_color(rgb(LINE))
                .bg(rgb(fill))
                .text_color(rgb(ink))
                .tooltip(tip(&slot.tip))
                .child(icon(slot.glyph).text_size(px(15.)))
                .when(enabled, |b| {
                    b.cursor_pointer()
                        .hover(|s| s.border_color(rgb(HOT)))
                        .on_click(cx.listener(move |d, _, _, cx| {
                            cx.stop_propagation();
                            d.desktop.inventory_pick(pos);
                            d.inventory_do(make(), cx);
                        }))
                })
                .when(!enabled, |b| b.opacity(0.35)),
        );
    }
    row_base(id, selected, selected)
        .h(px(row_h))
        .px_2()
        .child(
            div()
                .w(px(GUTTER))
                .flex_shrink_0()
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                .children(lead),
        )
        .child(text)
        .child(
            div()
                .relative()
                .w(px(ACTIONS_W))
                .h_full()
                .flex_shrink_0()
                .child(
                    div()
                        .id(("inv-resume-age", pos))
                        .absolute()
                        .right(px(4.))
                        .top_0()
                        .bottom_0()
                        .flex()
                        .items_center()
                        .text_size(px(12.5))
                        .text_color(rgb(MUTED))
                        .group_hover("inv-row", |s| s.invisible())
                        .child(age),
                )
                .child(buttons),
        )
        .on_click(cx.listener(move |d, e: &ClickEvent, _, cx| {
            d.desktop.inventory_pick(pos);
            if e.click_count() >= 2 && can {
                let acts = d.desktop.inventory_resume_actions();
                if let Some(a) = acts.and_then(|(resume, open)| resume.or(open)) {
                    d.inventory_do(a, cx);
                    return;
                }
            }
            cx.notify();
        }))
}
