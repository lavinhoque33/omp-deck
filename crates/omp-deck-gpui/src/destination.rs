use crate::{
    Deck,
    chrome::{ink as rgb, *},
    search::{Changed, Search},
};
use desktop::DestinationField as Field;
use gpui::{prelude::*, *};

#[derive(Default)]
pub(super) struct Inputs {
    branch: Option<Entity<Search>>,
    location: Option<Entity<Search>>,
    bases: Option<Bases>,
}

struct Bases {
    query: Entity<Search>,
    matches: Vec<usize>,
    cursor: usize,
    scroll: UniformListScrollHandle,
}

fn verdict(check: Option<Result<(), &str>>, ok: &'static str) -> Div {
    let (text, color) = match check {
        Some(Ok(())) => (ok, TEAL),
        Some(Err(e)) => (e, GOLD),
        None => ("Checking…", MUTED),
    };
    row().when(check.is_none(), |r| r.child(busy_ring())).child(
        label(text.to_owned())
            .text_color(rgb(color))
            .flex_1()
            .min_w_0(),
    )
}
fn field(
    slot: &mut Option<Entity<Search>>,
    kind: Field,
    text: &str,
    w: &mut Window,
    cx: &mut Context<Deck>,
    focus: bool,
) -> Entity<Search> {
    let e = slot.get_or_insert_with(|| {
        let field = cx.new(|cx| {
            Search::new(
                if kind == Field::Branch {
                    "Branch"
                } else {
                    "Destination folder"
                },
                cx,
            )
        });
        cx.subscribe(&field, move |d, e, _: &Changed, cx| {
            d.desktop
                .destination_edit(kind, e.read(cx).value().to_owned());
            cx.notify();
        })
        .detach();
        if focus {
            field.update(cx, |f, cx| f.focus(w, cx));
        }
        field
    });
    if e.read(cx).value() != text {
        e.update(cx, |f, cx| f.populate(text, cx));
    }
    e.clone()
}
impl Deck {
    pub(super) fn finish_destination(&mut self, yes: bool, cx: &mut Context<Self>) {
        self.desktop.destination_finish(yes);
        if !self.desktop.destination_open() {
            self.destination = Default::default();
            self.request_focus = true;
        }
        cx.notify();
    }
    fn show_bases(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let query = cx.new(|cx| Search::new("Filter branches", cx));
        let mut matches = Vec::new();
        let selected = self
            .desktop
            .destination()
            .map(|v| v.base.to_owned())
            .unwrap_or_default();
        let mut cursor = 0;
        for (i, name) in self.desktop.destination_bases().enumerate() {
            if name == selected {
                cursor = i;
            }
            matches.push(i);
        }
        cx.subscribe(&query, |d, e, _: &Changed, cx| {
            let Some(p) = &mut d.destination.bases else {
                return;
            };
            let term = e.read(cx).value().trim().to_lowercase();
            p.matches.clear();
            p.matches.extend(
                d.desktop
                    .destination_bases()
                    .enumerate()
                    .filter(|(_, name)| term.is_empty() || name.to_lowercase().contains(&term))
                    .map(|(i, _)| i),
            );
            p.cursor = 0;
            p.scroll.scroll_to_item(0, ScrollStrategy::Top);
            cx.notify();
        })
        .detach();
        let scroll = UniformListScrollHandle::default();
        scroll.scroll_to_item(cursor, ScrollStrategy::Center);
        query.update(cx, |f, cx| f.focus(window, cx));
        self.destination.bases = Some(Bases {
            query,
            matches,
            cursor,
            scroll,
        });
        cx.notify();
    }

    fn close_bases(&mut self, index: Option<usize>, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = index {
            self.desktop.destination_base(index);
        }
        self.destination.bases = None;
        if let Some(e) = &self.destination.branch {
            e.update(cx, |f, cx| f.focus(w, cx));
        }
        cx.notify();
    }

    pub(super) fn destination_key(
        &mut self,
        k: &Keystroke,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(p) = &mut self.destination.bases {
            match k.key.as_str() {
                "escape" => self.close_bases(None, w, cx),
                "enter" => {
                    if let Some(&index) = p.matches.get(p.cursor) {
                        self.close_bases(Some(index), w, cx);
                    }
                }
                "up" | "down" => {
                    p.cursor = if k.key == "up" {
                        p.cursor.saturating_sub(1)
                    } else {
                        (p.cursor + 1).min(p.matches.len().saturating_sub(1))
                    };
                    p.scroll.scroll_to_item(p.cursor, ScrollStrategy::Center);
                    cx.notify();
                }
                _ => return,
            }
        } else {
            match k.key.as_str() {
                "escape" => self.finish_destination(false, cx),
                "enter" => self.finish_destination(true, cx),
                "tab" => {
                    if let (Some(branch), Some(location)) =
                        (&self.destination.branch, &self.destination.location)
                    {
                        let target = if branch.read(cx).focused(w) {
                            location
                        } else {
                            branch
                        };
                        target.update(cx, |f, cx| f.focus(w, cx));
                    }
                }
                _ => return,
            }
        }
        cx.stop_propagation();
    }

    fn base_picker(&self, p: &Bases, cx: &Context<Self>) -> Div {
        let list = uniform_list(
            "worktree-refs",
            p.matches.len(),
            cx.processor(|d, range: std::ops::Range<usize>, _, cx| {
                let Some(p) = &d.destination.bases else {
                    return Vec::new();
                };
                range
                    .filter_map(|row| {
                        let &index = p.matches.get(row)?;
                        let name = d.desktop.destination_bases().nth(index)?;
                        Some(
                            button(("base", index))
                                .h(px(32.))
                                .w_full()
                                .when(row == p.cursor, |b| {
                                    b.bg(rgb(SELECT)).border_color(rgb(BLUE))
                                })
                                .child(icon("\u{e0e2}"))
                                .child(div().truncate().flex_1().child(name.to_owned()))
                                .tooltip(crate::inventory::tip(name))
                                .on_click(cx.listener(move |d, _, w, cx| {
                                    d.close_bases(Some(index), w, cx)
                                })),
                        )
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&p.scroll)
        .flex_1();
        column()
            .gap_2()
            .h(px(318.))
            .min_h_0()
            .child(
                row()
                    .child(heading("Start from"))
                    .child(div().flex_1())
                    .child(label("↑ ↓  Navigate · Enter  Select · Esc  Back")),
            )
            .child(p.query.clone())
            .when(p.matches.is_empty(), |b| {
                b.child(label("No matching branches"))
            })
            .child(list)
            .child(
                row().justify_end().child(
                    button("back")
                        .border_color(rgb(LINE))
                        .child("Back")
                        .on_click(cx.listener(|d, _, w, cx| d.close_bases(None, w, cx))),
                ),
            )
    }

    pub(super) fn destination_panel(&mut self, w: &mut Window, cx: &mut Context<Self>) -> Div {
        let picker = self.desktop.picker_available();
        let mut card = panel()
            .w(px(610.))
            .max_w(relative(0.94))
            .max_h(relative(0.9))
            .gap_3()
            .p_4()
            .shadow_lg();
        if let Some(p) = &self.destination.bases {
            card = card.child(self.base_picker(p, cx));
        } else {
            let Some(v) = self.desktop.destination() else {
                return div();
            };
            let tree = v.branch.is_some();
            let moving = v.location.is_none();
            let (title, confirm) = if moving {
                ("Move to a new worktree", "Move session")
            } else if tree {
                ("New session in worktree", "Create worktree")
            } else {
                ("Project destination", "Continue")
            };
            let ready = v.ready && !v.browsing;
            let mut body = column()
                .id("destination-body")
                .gap_2()
                .min_h_0()
                .overflow_y_scroll()
                .child(label(v.title).text_color(rgb(INK)));
            if tree {
                body = body.child(label(if moving {
                    "omp carries your uncommitted changes into the new worktree. This session continues there."
                } else {
                    "Start a session in a clean checkout. Uncommitted changes stay here."
                }));
            }
            if let Some(branch) = v.branch.filter(|_| v.message.is_empty()) {
                body = body
                    .child(heading("New branch").mt_1())
                    .child(field(
                        &mut self.destination.branch,
                        Field::Branch,
                        branch,
                        w,
                        cx,
                        true,
                    ))
                    .child(verdict(v.branch_check, "Branch available"));
                if moving {
                    body = body
                        .child(
                            row()
                                .rounded_md()
                                .border_1()
                                .border_color(rgb(LINE))
                                .p_2()
                                .child(label("Merges into"))
                                .child(icon("\u{e0e2}"))
                                .child(
                                    label(v.current.unwrap_or("Detached HEAD").to_owned())
                                        .text_color(rgb(if v.current.is_some() {
                                            TEAL
                                        } else {
                                            GOLD
                                        })),
                                ),
                        )
                        .when(v.current.is_none(), |b| {
                            b.child(label(
                                "The merge target will be resolved when you finish the worktree.",
                            ))
                        });
                } else {
                    body = body.child(heading("Start from").mt_1()).child(
                        button("pick-base")
                            .border_color(rgb(LINE))
                            .shadow_sm()
                            .py_2()
                            .child(icon("\u{e0e2}").text_color(rgb(BLUE)))
                            .child(div().flex_1().truncate().child(v.base.to_owned()))
                            .when(v.current == Some(v.base), |b| {
                                b.child(label("Current branch").text_color(rgb(TEAL)))
                            })
                            .child(icon("\u{e06d}"))
                            .on_click(cx.listener(|d, _, w, cx| d.show_bases(w, cx))),
                    );
                }
            }
            if let Some(location) = v.location.filter(|_| !tree || v.message.is_empty()) {
                body = body
                    .child(
                        row()
                            .mt_1()
                            .child(heading("Destination folder"))
                            .child(div().flex_1())
                            .when(tree && v.automatic, |r| {
                                r.child(label("Follows branch").text_color(rgb(BLUE)))
                            })
                            .when(tree && !v.automatic && !v.browsing, |r| {
                                r.child(
                                    button("auto-folder")
                                        .border_color(rgb(LINE))
                                        .child("Use automatic folder")
                                        .on_click(cx.listener(|d, _, _, cx| {
                                            d.desktop
                                                .destination_edit(Field::Automatic, String::new());
                                            cx.notify();
                                        })),
                                )
                            }),
                    )
                    .child(
                        row()
                            .child(div().min_w_0().flex_1().child(field(
                                &mut self.destination.location,
                                Field::Location,
                                location,
                                w,
                                cx,
                                !tree,
                            )))
                            .when(picker, |r| {
                                r.child(
                                    button("browse-destination")
                                        .border_color(rgb(LINE))
                                        .child(if v.browsing {
                                            "Waiting…"
                                        } else if tree {
                                            "Choose parent…"
                                        } else {
                                            "Browse…"
                                        })
                                        .when(!v.browsing, |b| {
                                            b.on_click(cx.listener(|d, _, _, cx| {
                                                d.desktop.destination_browse();
                                                cx.notify();
                                            }))
                                        })
                                        .when(v.browsing, |b| b.opacity(0.5).cursor_default()),
                                )
                            }),
                    )
                    .when(tree, |b| {
                        b.child(verdict(v.folder_check, "Folder available"))
                    });
            }
            if !v.message.is_empty() {
                body = body.child(
                    row()
                        .p_2()
                        .border_1()
                        .border_color(rgb(LINE))
                        .rounded_md()
                        .when(v.loading, |r| r.child(busy_ring()))
                        .child(
                            label(v.message.to_owned())
                                .flex_1()
                                .text_color(rgb(if v.loading { MUTED } else { GOLD })),
                        ),
                );
            }
            card = card
                .child(
                    row()
                        .flex_none()
                        .pb_3()
                        .border_b_1()
                        .border_color(rgb(LINE))
                        .child(row().rounded_md().p_2().bg(rgb(SELECT)).child(
                            icon(if tree { "\u{e0e2}" } else { "\u{e0d7}" }).text_color(rgb(BLUE)),
                        ))
                        .child(heading(title).text_size(rems(1.1))),
                )
                .child(body)
                .child(
                    row()
                        .flex_none()
                        .pt_3()
                        .border_t_1()
                        .border_color(rgb(LINE))
                        .justify_end()
                        .child(
                            button("cancel-destination")
                                .border_color(rgb(LINE))
                                .child("Cancel")
                                .on_click(
                                    cx.listener(|d, _, _, cx| d.finish_destination(false, cx)),
                                ),
                        )
                        .child(
                            button("apply-destination")
                                .child(confirm)
                                .shadow_sm()
                                .when(ready, |b| {
                                    b.bg(rgb(SELECT))
                                        .border_color(rgb(BLUE))
                                        .text_color(rgb(INK))
                                        .on_click(
                                            cx.listener(|d, _, _, cx| {
                                                d.finish_destination(true, cx)
                                            }),
                                        )
                                })
                                .when(!ready, |b| b.opacity(0.5).cursor_default()),
                        ),
                );
        }
        div()
            .absolute()
            .inset_0()
            .occlude()
            .bg(rgba(0x04071cb0))
            .flex()
            .items_center()
            .justify_center()
            .child(card)
    }
}
