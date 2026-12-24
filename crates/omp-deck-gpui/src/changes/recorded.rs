//! The changes of one stretch of finished work, as its tools recorded them ([`Recorded`]): one
//! read-only document, beside the conversation it is from or in front of an agent's transcript.
//! Never git's changes of the checkout, which has moved on since.
use super::*;
pub(super) use desktop::recorded::Head;
use desktop::{
    NativeAction,
    recorded::{Op, Recorded},
};
use std::{ops::Range, rc::Rc};

const ROW_H: f32 = 28.;
/// Height of the row that names a file.
pub(super) const FILE_ROW: Pixels = px(32.);

/// What the work belongs to.
#[derive(Clone, PartialEq)]
pub(crate) enum Origin {
    /// The conversation of tab `uid`, until it starts over (`resets`).
    Chat { uid: u64, resets: u64 },
    /// An agent's transcript.
    Agent { session: PathBuf, agent: String },
}

pub(crate) struct Open {
    data: Recorded,
    /// The folder the paths are relative to.
    dir: PathBuf,
    origin: Origin,
    on_screen: bool,
    /// The state of the diff this one takes the place of while it is on screen.
    behind: diff::Diff,
    /// Whether Changes, the browser and Files were open: opening one takes the place back.
    beside: [bool; 3],
    files: UniformListScrollHandle,
}

/// The diff on screen, and the recorded work it is of when it is not git's.
pub(super) fn shown<'a>(
    recorded: &'a Option<Open>,
    desktop: &'a desktop::Desktop,
) -> Option<(&'a desktop::ShownDiff, Option<&'a Recorded>)> {
    if let Some(open) = recorded.as_ref().filter(|open| open.on_screen) {
        return Some((&open.data.shown, Some(&open.data)));
    }
    match &desktop.changes()?.diff {
        DiffPane::Ready(shown) => Some((shown, None)),
        _ => None,
    }
}

fn op_color(op: Op) -> u32 {
    match op {
        Op::Added | Op::Written => TEAL,
        Op::Modified => GOLD,
        Op::Deleted => RED,
    }
}

fn counts(added: u32, removed: u32) -> impl Iterator<Item = Div> {
    [
        (added, format!("+{added}"), TEAL),
        (removed, format!("−{removed}"), RED),
    ]
    .into_iter()
    .filter(|(n, ..)| *n > 0)
    .map(|(_, text, color)| {
        label(text)
            .flex_none()
            .text_size(rems(0.8))
            .text_color(rgb(color))
    })
}

impl Open {
    pub(super) fn on_screen(&self) -> bool {
        self.on_screen
    }

    fn is_agents(&self) -> bool {
        matches!(self.origin, Origin::Agent { .. })
    }

    /// Every patch: its file, the tool that recorded it and its rows.
    pub(super) fn patches(&self) -> impl Iterator<Item = (PathBuf, &str, Range<usize>)> {
        self.data.files.iter().flat_map(|file| {
            file.patches
                .iter()
                .map(|p| (self.dir.join(&file.path), p.by.as_str(), p.rows.clone()))
        })
    }
}

impl Deck {
    /// Shows `data` in place of what was reviewed before.
    pub(crate) fn open_recorded(
        &mut self,
        data: Recorded,
        dir: PathBuf,
        origin: Origin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_recorded(cx);
        self.review.end_drag();
        self.review.menu = None;
        self.review.compare_menu = None;
        self.review.recorded = Some(Open {
            data,
            dir,
            origin,
            on_screen: false,
            behind: diff::Diff::default(),
            beside: self.side_beside(),
            files: UniformListScrollHandle::new(),
        });
        self.review
            .focus
            .get_or_insert_with(|| cx.focus_handle())
            .focus(window, cx);
        cx.notify();
    }

    /// True when there was a recorded review on screen.
    pub(crate) fn close_recorded(&mut self, cx: &mut Context<Self>) -> bool {
        let was = self.recorded_on_screen();
        self.put_recorded(false);
        if self.review.recorded.take().is_some() {
            self.side.close();
            self.request_focus = true;
            cx.notify();
        }
        was
    }

    pub(crate) fn recorded_on_screen(&self) -> bool {
        self.review.recorded.as_ref().is_some_and(|r| r.on_screen)
    }

    /// Whether the review on screen is in front of an agent's transcript.
    pub(crate) fn recorded_agent(&self) -> bool {
        self.review
            .recorded
            .as_ref()
            .is_some_and(|open| open.on_screen && open.is_agents())
    }

    /// The tab a selection of the review is asked in: the one its work belongs to, when open.
    pub(crate) fn recorded_tab(&self) -> Option<u64> {
        let open = self
            .review
            .recorded
            .as_ref()
            .filter(|open| open.on_screen)?;
        match &open.origin {
            Origin::Chat { uid, .. } => Some(*uid),
            Origin::Agent { session, .. } => self
                .tabs
                .iter()
                .find(|tab| tab.path.as_deref() == Some(session))
                .map(|tab| tab.uid),
        }
    }

    fn side_beside(&self) -> [bool; 3] {
        [
            self.desktop.changes().is_some(),
            self.desktop.browser().is_some(),
            self.desktop.files().is_some(),
        ]
    }

    fn put_recorded(&mut self, on_screen: bool) {
        let review = &mut self.review;
        if let Some(open) = &mut review.recorded
            && open.on_screen != on_screen
        {
            open.on_screen = on_screen;
            std::mem::swap(&mut review.diff, &mut open.behind);
            // What it was made for may be gone, and something else in its place in memory.
            review.diff.forget();
        }
    }

    /// Follows the tab, the transcript and the side place the review belongs to.
    pub(crate) fn follow_recorded(&mut self, cx: &mut Context<Self>) {
        let beside = self.side_beside();
        let Some(open) = &mut self.review.recorded else {
            return;
        };
        let (gone, on_screen) = match &open.origin {
            Origin::Chat { uid, resets } => {
                let active = self.desktop.active() == Some(*uid);
                let taken = beside
                    .iter()
                    .zip(open.beside)
                    .any(|(now, was)| *now && !was);
                let closed = !self.tabs.iter().any(|tab| tab.uid == *uid);
                (
                    closed || active && (taken || self.live.snap.resets != *resets),
                    active && !self.desktop.detail_open() && self.desktop.dashboard().is_none(),
                )
            }
            Origin::Agent { session, agent } => {
                let same = self
                    .desktop
                    .detail_of()
                    .is_some_and(|(s, a)| s == session && a == agent);
                (!same, same)
            }
        };
        open.beside = beside;
        if gone {
            self.close_recorded(cx);
        } else {
            self.put_recorded(on_screen);
        }
    }

    /// Whether keys without an app command belong to the review.
    pub(crate) fn recorded_has_keys(&self, w: &Window, cx: &App) -> bool {
        self.recorded_on_screen()
            && (self.side.expanded
                || self.recorded_agent()
                || self
                    .review
                    .focus
                    .as_ref()
                    .is_some_and(|f| f.contains_focused(w, cx)))
    }

    /// Whether `k` was one of the review's own keys.
    pub(crate) fn recorded_key(&mut self, k: &Keystroke, cx: &mut Context<Self>) -> bool {
        let primary = k.modifiers.control || k.modifiers.platform;
        let plain = !k.modifiers.alt && !k.modifiers.shift;
        match k.key.as_str() {
            "escape" => {
                self.close_recorded(cx);
            }
            "c" if primary && plain => self.copy_diff_selection(cx),
            "a" if primary && plain => self.select_diff_all(cx),
            _ => return false,
        }
        true
    }

    /// Shows the step a patch is from where it was made.
    fn show_step(&mut self, tool: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &self.review.recorded else {
            return;
        };
        let found = match &open.origin {
            Origin::Chat { uid, .. } if self.desktop.active() == Some(*uid) => {
                let found = self.live.show_tool(tool);
                // The conversation is behind a review that fills the window.
                if found && window.viewport_size().width < crate::side_pane::DRAWER {
                    self.close_recorded(cx);
                } else if found {
                    self.side.expanded = false;
                }
                found
            }
            Origin::Chat { .. } => return,
            Origin::Agent { .. } => {
                let found = self
                    .fleet
                    .detail
                    .as_mut()
                    .is_some_and(|d| d.show_call(tool));
                if found {
                    self.close_recorded(cx);
                }
                found
            }
        };
        if !found {
            self.desktop
                .note("That step is no longer in the conversation.");
        }
        cx.notify();
    }

    fn step_button(
        id: impl Into<ElementId>,
        text: String,
        tool: &str,
        deck: &WeakEntity<Deck>,
    ) -> Stateful<Div> {
        let tool: Rc<str> = tool.into();
        crate::chrome::raised_button(id)
            .flex_none()
            .py(px(1.))
            .px(px(6.))
            .gap_1()
            .text_size(rems(0.78))
            .font_family(crate::chrome::family())
            .child(text)
            .child(icon(desktop::chat_glyph("open")).text_size(rems(0.78)))
            .tooltip(crate::inventory::tip("Show this step where it was made"))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(listen(deck, move |d, _: &ClickEvent, w, cx| {
                cx.stop_propagation();
                d.show_step(&tool, w, cx);
            }))
    }

    /// A row of the document that is not a line of a patch.
    pub(super) fn recorded_head(
        &self,
        data: &Recorded,
        row_ix: usize,
        head: Head,
        deck: &WeakEntity<Deck>,
    ) -> Div {
        let line = row().w_full().h_full().min_w_0().gap_2().px_2();
        let step = |file: usize, patch: usize| {
            let patch = &data.files[file].patches[patch];
            Self::step_button(("step", row_ix), patch.by.clone(), &patch.tool, deck)
        };
        match head {
            Head::File(i) => {
                let file = &data.files[i];
                line.bg(rgb(SURFACE))
                    .border_t_1()
                    .border_b_1()
                    .border_color(rgb(CONTROL_LINE))
                    .text_size(px(12.5))
                    .child(
                        div()
                            .flex_none()
                            .text_color(rgb(op_color(file.op)))
                            .child(file.op.word()),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(INK))
                            .child(match &file.renamed_from {
                                Some(from) => format!("{from} → {}", file.path),
                                None => file.path.clone(),
                            }),
                    )
                    .child(div().flex_1())
                    .children(counts(file.added, file.removed))
                    .when(file.patches.len() == 1, |r| r.child(step(i, 0)))
            }
            Head::Patch(i, j) => line
                .bg(rgb(BLUE).alpha(0.06))
                .child(
                    label(format!(
                        "Change {} of {}",
                        j + 1,
                        data.files[i].patches.len()
                    ))
                    .flex_none(),
                )
                .child(div().flex_1())
                .child(step(i, j)),
            Head::Gap(gap) => {
                let color = if gap.incomplete() { GOLD } else { MUTED };
                line.bg(rgb(color).alpha(0.08))
                    .text_color(rgb(color))
                    .when(gap.incomplete(), |r| r.child(icon("\u{e193}").flex_none()))
                    .child(div().min_w_0().truncate().child(gap.text()))
            }
        }
    }

    fn recorded_file(&self, i: usize, current: usize, cx: &Context<Self>) -> AnyElement {
        let Some(file) = self
            .review
            .recorded
            .as_ref()
            .and_then(|open| open.data.files.get(i))
        else {
            return div().into_any_element();
        };
        let (dir, name) = file
            .path
            .rfind(['/', '\\'])
            .map_or(("", file.path.as_str()), |at| {
                (&file.path[..at], &file.path[at + 1..])
            });
        let start = file.rows.start;
        let mut hint = file.path.clone();
        if file.incomplete() {
            hint.push_str(" · part of its changes was not recorded");
        }
        button(("recorded-file", i))
            .w_full()
            .h(px(ROW_H))
            .min_w_0()
            .gap_1()
            .px_2()
            .py_0()
            .tooltip(crate::inventory::tip(&hint))
            .when(i == current, crate::chrome::chosen_row)
            .child(
                div()
                    .flex_none()
                    .w(px(12.))
                    .font_family("JetBrains Mono")
                    .text_size(rems(0.8))
                    .text_color(rgb(op_color(file.op)))
                    .child(&file.op.word()[..1]),
            )
            .child(
                div()
                    .flex_none()
                    .max_w(relative(0.7))
                    .truncate()
                    .child(name.to_owned()),
            )
            .child(
                label(dir.to_owned())
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(rems(0.8)),
            )
            .when(file.incomplete(), |r| {
                r.child(
                    icon("\u{e193}")
                        .flex_none()
                        .text_size(rems(0.8))
                        .text_color(rgb(GOLD)),
                )
            })
            .children(counts(file.added, file.removed))
            .on_click(cx.listener(move |d, _, w, cx| {
                d.review.diff.show_row(start);
                if let Some(focus) = &d.review.focus {
                    focus.focus(w, cx);
                }
                cx.notify();
            }))
            .into_any_element()
    }

    pub(crate) fn recorded_panel(&mut self, width: Pixels, cx: &mut Context<Self>) -> Div {
        self.sync_diff();
        let compact = width < px(970.);
        let current = self.review.diff.top_row();
        let Some(open) = &self.review.recorded else {
            return div();
        };
        let data = &open.data;
        let from_agent = open.is_agents();
        let expanded = self.side.expanded;
        let focus = self
            .review
            .focus
            .get_or_insert_with(|| cx.focus_handle())
            .clone();
        let files = data.files.len();
        let current = data.file_at(current);
        let (added, removed) = data.files.iter().fold((0u32, 0u32), |(a, r), f| {
            (a.saturating_add(f.added), r.saturating_add(f.removed))
        });
        let header = column()
            .gap_1()
            .child(
                row()
                    .gap_1()
                    .flex_wrap()
                    .child(icon("\u{e1f5}").text_color(rgb(BLUE)))
                    .child(heading("Recorded changes"))
                    .child(pill("Read only", GOLD))
                    .child(
                        label(data.title.clone())
                            .min_w_0()
                            .truncate()
                            .max_w(px(if compact { 200. } else { 420. })),
                    )
                    .child(div().flex_1())
                    .when(!from_agent, |r| {
                        r.child(
                            control("recorded-current")
                                .child(if compact {
                                    "Git changes"
                                } else {
                                    "Current git changes"
                                })
                                .tooltip(crate::inventory::tip(
                                    "What differs in the project folder now",
                                ))
                                .on_click(cx.listener(|d, _, _, cx| {
                                    d.command(NativeAction::Changes, cx);
                                })),
                        )
                        .child(
                            control("recorded-expand")
                                .child(if expanded { "Dock" } else { "Expand" })
                                .on_click(cx.listener(move |d, _, w, cx| {
                                    d.side.expanded = !expanded;
                                    if let Some(f) = &d.review.focus {
                                        f.focus(w, cx);
                                    }
                                    cx.notify();
                                })),
                        )
                    })
                    .child(
                        crate::chrome::danger_button("recorded-close")
                            .px(px(6.))
                            .py(px(3.))
                            .when(compact, |b| {
                                b.child(icon("\u{e1b2}"))
                                    .tooltip(crate::inventory::tip("Close · Esc"))
                            })
                            .when(!compact, |b| b.child("Close"))
                            .on_click(cx.listener(|d, _, _, cx| {
                                d.close_recorded(cx);
                            })),
                    ),
            )
            .child(
                row()
                    .gap_2()
                    .min_w_0()
                    .child(
                        label(match files {
                            1 => "1 file".to_owned(),
                            n => format!("{n} files"),
                        })
                        .flex_none()
                        .text_color(rgb(INK)),
                    )
                    .children(counts(added, removed))
                    .child(
                        label("As the tools recorded it then. The files may have changed since.")
                            .min_w_0()
                            .truncate(),
                    ),
            );
        let wide = width >= px(760.);
        let scroll = &open.files;
        let list = crate::scrollbar::uniform(
            "recorded-files-scroll",
            scroll,
            uniform_list(
                "recorded-files",
                files,
                cx.processor(move |d, range: Range<usize>, _, cx| {
                    range
                        .map(|i| d.recorded_file(i, current, cx))
                        .collect::<Vec<_>>()
                }),
            )
            .track_scroll(scroll)
            .w_full()
            .flex_1()
            .min_h_0()
            .p_1(),
        );
        let list_width = px(if wide { 260. } else { 0. });
        let deck = cx.entity().downgrade();
        let elsewhere = (!data.elsewhere.is_empty()).then(|| {
            column()
                .id("recorded-elsewhere")
                .map(crate::scrollbar::vertical)
                .flex_none()
                .max_h(px(112.))
                .gap_1()
                .p_2()
                .border_t_1()
                .border_color(rgb(LINE))
                .child(label("In the agents' own transcripts"))
                .children(data.elsewhere.iter().enumerate().map(|(i, agent)| {
                    row()
                        .min_w_0()
                        .gap_1()
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .truncate()
                                .child(agent.name.clone()),
                        )
                        .children(counts(agent.added, agent.removed))
                        .child(Self::step_button(
                            ("elsewhere", i),
                            "Show agent".into(),
                            &agent.tool,
                            &deck,
                        ))
                }))
        });
        let tree = card_surface()
            .map(|c| {
                if wide {
                    c.w(list_width).h_full().flex_none()
                } else {
                    // Its rows, up to about six of them.
                    let rows = files.clamp(1, 6) as f32 * ROW_H + 10.;
                    let more = if elsewhere.is_some() { 112. } else { 0. };
                    c.w_full().h(px(rows + more)).flex_none()
                }
            })
            .overflow_hidden()
            .child(list)
            .children(elsewhere);
        let available = width - px(if expanded || from_agent { 60. } else { 24. });
        let diff_width = if wide {
            available - list_width - px(8.)
        } else {
            available
        };
        let separated = self.desktop.preferences().separated_panels;
        let body = self.file_diff(compact, diff_width, cx);
        let shell = panel()
            .when(!separated, |p| p.rounded_none())
            .track_focus(&focus)
            .size_full()
            .gap_2()
            .p_2()
            .shadow_lg()
            .child(
                card_surface()
                    .px(px(5.))
                    .py(px(4.))
                    .flex_shrink_0()
                    .child(header),
            )
            .child(
                div()
                    .flex()
                    .when(!wide, |b| b.flex_col())
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .gap_2()
                    .child(tree)
                    .child(column().h_full().min_w_0().min_h_0().flex_1().child(body)),
            );
        let frame = if from_agent {
            div().relative().flex_1().min_h_0().min_w_0().occlude()
        } else {
            self.side.frame(width, cx)
        };
        self.diff_drag_area(frame, cx)
            .child(shell)
            .when(!from_agent, |f| f.children(self.side.grip(width, cx)))
    }
}
