//! The Sessions view of the hub: projects, filters, the sortable table, the details pane and the
//! bulk-action footer.

use super::*;
use desktop::inventory::{
    Check, Column, ColumnSpec, Fact, Row, Totals, bookmark_tip, column_specs, detail_facts,
    split_project_label,
};
use std::ops::Range;

const CHECK_W: f32 = 30.;
const MARK_W: f32 = 26.;
const LEAD_W: f32 = CHECK_W + MARK_W;
const TITLE_MIN: f32 = 170.;

/// Width of a fixed column (`Title` takes what is left).
fn width(c: Column) -> f32 {
    match c {
        Column::Title => 0.,
        Column::Project => 130.,
        Column::Size => 78.,
        Column::Ram => 78.,
        Column::Messages => 70.,
        Column::Tokens => 110.,
        Column::Cost => 70.,
        Column::Model => 120.,
        Column::Created => 70.,
        Column::Activity => 70.,
        Column::Status => 170.,
    }
}

/// The columns that fit `avail` points: the least important are dropped first, in the order the
/// legacy table drops them.
fn fit(all_projects: bool, avail: f32) -> Vec<ColumnSpec> {
    let mut cols = column_specs(all_projects);
    let need =
        |cols: &[ColumnSpec]| LEAD_W + TITLE_MIN + cols.iter().map(|c| width(c.col)).sum::<f32>();
    while need(&cols) > avail {
        let Some(at) = cols
            .iter()
            .enumerate()
            .filter(|(_, c)| c.drop > 0)
            .min_by_key(|(_, c)| c.drop)
            .map(|(i, _)| i)
        else {
            break;
        };
        cols.remove(at);
    }
    cols
}

/// Right-aligned numeric columns.
fn cell(col: &ColumnSpec) -> Div {
    let d = div()
        .h_full()
        .flex()
        .items_center()
        .px(px(8.))
        .overflow_hidden();
    let d = if col.col == Column::Title {
        d.flex_1().min_w(px(TITLE_MIN))
    } else {
        d.w(px(width(col.col))).flex_shrink_0()
    };
    if col.right { d.justify_end() } else { d }
}

impl Deck {
    pub(super) fn sessions_mode(
        &self,
        view: &HubView<'_>,
        content_w: f32,
        cx: &Context<Self>,
    ) -> Div {
        let detail_open = view.model.detail.is_some();
        let table_w =
            content_w - PROJECTS_W - GAP - if detail_open { DETAIL_W + GAP } else { 0. } - 18.;
        column()
            .flex_1()
            .gap(px(8.))
            .child(self.filter_row(view, cx))
            .child(
                row()
                    .flex_1()
                    .min_h_0()
                    .gap(px(GAP))
                    .items_stretch()
                    .child(self.projects_pane(view, cx))
                    .child(self.table_pane(view, table_w, cx))
                    .when(detail_open, |d| d.child(self.detail_pane(view, cx))),
            )
            .child(self.sessions_footer(view, cx))
    }

    // ---------------------------------------------------------------- filters

    fn filter_row(&self, view: &HubView<'_>, cx: &Context<Self>) -> Div {
        let f = &view.model.filter;
        let older = f.older_days.map_or_else(
            || "Older than…".to_owned(),
            |d| format!("Older than {d} days"),
        );
        let larger = f.larger_mb.map_or_else(
            || "Larger than…".to_owned(),
            |m| format!("Larger than {m} MB"),
        );
        let mut r = row().gap_1p5().flex_shrink_0();
        if let Some(search) = &self.inventory.filter {
            r = r.child(self.input_slot(search, Some(300.), cx));
        }
        r.child(
            chip("inv-f-older", older, f.older_days.is_some())
                .tooltip(tip(
                    "By last activity. Click to cycle 7 / 30 / 90 days / off",
                ))
                .on_click(cx.listener(|d, _, _, cx| {
                    d.inventory_edit(cx, |e| {
                        e.model.filter.cycle_older();
                        e.model.mark_view_dirty();
                    })
                })),
        )
        .child(
            chip("inv-f-larger", larger, f.larger_mb.is_some())
                .tooltip(tip("Total size on disk. Click to cycle 10 / 100 MB / off"))
                .on_click(cx.listener(|d, _, _, cx| {
                    d.inventory_edit(cx, |e| {
                        e.model.filter.cycle_larger();
                        e.model.mark_view_dirty();
                    })
                })),
        )
        .child(
            chip("inv-f-stubs", "Empty stubs", f.stubs)
                .tooltip(tip("Sessions without a title or a prompt"))
                .on_click(cx.listener(|d, _, _, cx| {
                    d.inventory_edit(cx, |e| {
                        e.model.filter.stubs = !e.model.filter.stubs;
                        e.model.mark_view_dirty();
                    })
                })),
        )
        .child(
            chip("inv-f-missing", "Folder missing", f.missing)
                .tooltip(tip("The project folder no longer exists"))
                .on_click(cx.listener(|d, _, _, cx| {
                    d.inventory_edit(cx, |e| {
                        e.model.filter.missing = !e.model.filter.missing;
                        e.model.mark_view_dirty();
                    })
                })),
        )
        .child(
            chip("inv-f-running", "Running", f.running)
                .tooltip(tip("Only sessions whose omp process is running"))
                .on_click(cx.listener(|d, _, _, cx| {
                    d.inventory_edit(cx, |e| {
                        let f = &mut e.model.filter;
                        f.running = !f.running;
                        // Opposites: the chip just clicked wins.
                        if f.running {
                            f.not_running = false;
                        }
                        e.model.mark_view_dirty();
                    })
                })),
        )
        .child(
            chip("inv-f-idle", "Not running", f.not_running)
                .tooltip(tip("Hide sessions whose omp process is running"))
                .on_click(cx.listener(|d, _, _, cx| {
                    d.inventory_edit(cx, |e| {
                        let f = &mut e.model.filter;
                        f.not_running = !f.not_running;
                        if f.not_running {
                            f.running = false;
                        }
                        e.model.mark_view_dirty();
                    })
                })),
        )
        .when(f.is_active(), |r| {
            r.child(
                link("inv-f-clear", "Clear").on_click(cx.listener(|d, _, _, cx| {
                    d.clear_session_filters(cx);
                })),
            )
        })
    }

    /// Clears every filter, the text box included.
    fn clear_session_filters(&mut self, cx: &mut Context<Self>) {
        if let Some(s) = self.inventory.filter.clone() {
            s.update(cx, |s, cx| s.clear(cx));
        }
        self.inventory_edit(cx, |e| {
            e.model.filter.clear();
            e.model.mark_view_dirty();
        });
    }

    // ---------------------------------------------------------------- projects

    fn projects_pane(&self, view: &HubView<'_>, cx: &Context<Self>) -> Div {
        let model = view.model;
        let all_bytes: u64 = model.projects().iter().map(|p| p.bytes).sum();
        let marks = model.bookmark_totals();
        let bookmarks_on = model.filter.bookmarked;
        let mut list = column()
            .id("inv-projects")
            .flex_1()
            .gap_1()
            .overflow_y_scroll();
        for (i, p) in model.projects().iter().enumerate() {
            let on = model.scope.as_ref() == Some(&p.cwd);
            let cwd = p.cwd.clone();
            list = list.child(
                project_row(
                    ("inv-project", i),
                    if p.missing { ic::FOLDER_X } else { ic::FOLDER },
                    &p.label,
                    p.count,
                    p.bytes,
                    on,
                    p.missing,
                )
                .tooltip(tip(&p.cwd.display().to_string()))
                .on_click(cx.listener(move |d, _, _, cx| {
                    let cwd = cwd.clone();
                    d.inventory_edit(cx, move |e| {
                        e.model.scope = Some(cwd);
                        e.model.set_bookmark_filter(false);
                        e.model.mark_view_dirty();
                    })
                })),
            );
        }
        pane()
            .w(px(PROJECTS_W))
            .flex_shrink_0()
            .gap_1p5()
            .child(caption("Projects"))
            .child(
                column()
                    .gap_1()
                    .child(
                        project_row(
                            "inv-project-all",
                            ic::HARD_DRIVE,
                            "All projects",
                            model.rows().len(),
                            all_bytes,
                            model.scope.is_none() && !bookmarks_on,
                            false,
                        )
                        .on_click(cx.listener(|d, _, _, cx| {
                            d.inventory_edit(cx, |e| {
                                e.model.scope = None;
                                e.model.set_bookmark_filter(false);
                                e.model.mark_view_dirty();
                            })
                        })),
                    )
                    .child(
                        project_row(
                            "inv-project-marks",
                            ic::BOOKMARK,
                            "Bookmarks",
                            marks.count,
                            marks.bytes,
                            bookmarks_on,
                            false,
                        )
                        .tooltip(tip("Every bookmarked session, across projects"))
                        .on_click(cx.listener(|d, _, _, cx| {
                            d.inventory_edit(cx, |e| {
                                e.model.scope = None;
                                e.model.set_bookmark_filter(true);
                                e.model.mark_view_dirty();
                            })
                        })),
                    ),
            )
            .child(div().h(px(1.)).flex_shrink_0().bg(rgb(LINE)))
            .child(list)
    }

    // ---------------------------------------------------------------- table

    fn table_pane(&self, view: &HubView<'_>, avail_w: f32, cx: &Context<Self>) -> Div {
        let model = view.model;
        let body = if !view.input.loaded {
            empty(ic::HARD_DRIVE, "Scanning sessions…", "")
        } else if model.rows().is_empty() {
            empty(
                ic::HARD_DRIVE,
                "No sessions found",
                "omp has not saved any session in this sessions folder yet.",
            )
        } else if model.visible().is_empty() {
            if model.filter.bookmarked && model.bookmark_totals().count == 0 {
                empty(
                    ic::BOOKMARK,
                    "No bookmarks yet",
                    "Bookmark a session with the bookmark beside its checkbox, the Bookmark \
                     button of its details or Alt+K: it is listed here and first everywhere.",
                )
                .child(link("inv-show-all", "Show every session").on_click(
                    cx.listener(|d, _, _, cx| {
                        d.inventory_edit(cx, |e| {
                            e.model.set_bookmark_filter(false);
                            e.model.mark_view_dirty();
                        })
                    }),
                ))
            } else {
                let what = if model.filter.bookmarked {
                    "No bookmarked sessions match"
                } else {
                    "No sessions match"
                };
                empty(ic::HARD_DRIVE, what, "").when(model.filter.is_active(), |d| {
                    d.child(
                        link("inv-clear-filters", "Clear the filters")
                            .on_click(cx.listener(|d, _, _, cx| d.clear_session_filters(cx))),
                    )
                })
            }
        } else {
            let cols = fit(model.scope.is_none(), avail_w - 16.);
            let n = model.visible().len();
            let cols_for_rows = cols.clone();
            column()
                .flex_1()
                .gap_1()
                .child(self.table_header(view, &cols, cx))
                .child(
                    uniform_list(
                        "inv-table",
                        n,
                        cx.processor(move |d, range: Range<usize>, _, cx| {
                            d.table_rows(range, &cols_for_rows, cx)
                        }),
                    )
                    .track_scroll(&self.inventory.table)
                    .flex_1(),
                )
        };
        pane().flex_1().min_w_0().child(body)
    }

    fn table_header(&self, view: &HubView<'_>, cols: &[ColumnSpec], cx: &Context<Self>) -> Div {
        let model = view.model;
        let state = match model.header_check() {
            Check::None => 0,
            Check::Some => 1,
            Check::All => 2,
        };
        let mut head = row()
            .gap_0()
            .h(px(HEAD_H))
            .flex_shrink_0()
            .rounded_md()
            .border_1()
            .border_color(rgb(LINE))
            .bg(rgb(RAISED))
            .child(
                div()
                    .id("inv-check-all")
                    .w(px(CHECK_W))
                    .h_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .tooltip(tip("Select / clear every visible session"))
                    .child(checkbox(state))
                    .on_click(cx.listener(|d, _, _, cx| {
                        d.inventory_edit(cx, |e| e.model.toggle_all_visible())
                    })),
            )
            .child(
                div()
                    .id("inv-head-mark")
                    .w(px(MARK_W))
                    .h_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(rgb(MUTED))
                    .tooltip(tip(
                        "Bookmarked — click a row's bookmark to add or remove it",
                    ))
                    .child(icon(ic::BOOKMARK).text_size(px(14.))),
            );
        for (i, c) in cols.iter().enumerate() {
            let active = model.sort.col == c.col;
            let col = c.col;
            let arrow = active.then(|| {
                icon(if model.sort.desc {
                    ic::ARROW_DOWN
                } else {
                    ic::ARROW_UP
                })
                .text_size(px(13.))
                .text_color(rgb(BLUE))
            });
            head = head.child(
                cell(c)
                    .id(("inv-head", i))
                    .gap_1()
                    .cursor_pointer()
                    .text_size(px(12.5))
                    .text_color(rgb(if active { INK } else { MUTED }))
                    .border_1()
                    .border_color(transparent_black())
                    .rounded_md()
                    .hover(|s| s.border_color(rgb(HOT)).text_color(rgb(INK)))
                    .tooltip(tip(&format!("{} — click to sort", c.tip)))
                    .child(c.label)
                    .children(arrow)
                    .on_click(cx.listener(move |d, _, _, cx| {
                        d.inventory_edit(cx, |e| {
                            e.model.sort.click(col);
                            e.model.mark_view_dirty();
                        })
                    })),
            );
        }
        head
    }

    fn table_rows(
        &self,
        range: Range<usize>,
        cols: &[ColumnSpec],
        cx: &Context<Self>,
    ) -> Vec<Stateful<Div>> {
        let Some(view) = self.desktop.inventory() else {
            return Vec::new();
        };
        let model = view.model;
        range
            .filter_map(|pos| {
                let row = model
                    .visible()
                    .get(pos)
                    .and_then(|&i| model.rows().get(i))?;
                Some(self.table_row(pos, row, cols, &view, cx))
            })
            .collect()
    }

    fn table_row(
        &self,
        pos: usize,
        row: &Row,
        cols: &[ColumnSpec],
        view: &HubView<'_>,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let model = view.model;
        let omp = view.input.omp;
        let selected = model.sel.contains(row.path());
        let detail_on = model.detail.as_deref() == Some(row.path());
        let failed = model.error(row.path()).map(str::to_owned);
        let path = row.path().to_path_buf();
        let click_path = path.clone();
        let (mark_id, mark_on) = (row.entry.id.clone(), !row.bookmarked);
        let mark = div()
            .id(("inv-mark", pos))
            .w(px(MARK_W))
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .text_color(rgb(if row.bookmarked { BLUE } else { MUTED }))
            .when(!row.bookmarked, |d| {
                d.invisible().group_hover("inv-row", |s| s.visible())
            })
            .tooltip(tip(bookmark_tip(row)))
            .child(icon(ic::BOOKMARK).text_size(px(14.)))
            .when(omp, |d| {
                d.cursor_pointer().on_click(cx.listener(move |d, _, _, cx| {
                    cx.stop_propagation();
                    d.inventory_do(
                        SessionsAction::Pin {
                            id: mark_id.clone(),
                            pinned: mark_on,
                        },
                        cx,
                    );
                }))
            });
        let mut line = row_base(("inv-row", pos), selected, detail_on)
            .tooltip(tip(&format!(
                "{}\n{}",
                row.label(),
                row.entry.cwd.display()
            )))
            .child(
                div()
                    .id(("inv-check", pos))
                    .w(px(CHECK_W))
                    .h_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .child(checkbox(if selected { 2 } else { 0 }))
                    .on_click(cx.listener(move |d, e: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        let shift = e.modifiers().shift;
                        d.inventory_edit(cx, |ed| ed.model.click_row(pos, shift));
                    })),
            )
            .child(mark);
        for c in cols {
            line = line.child(self.session_cell(c, row, failed.as_deref()));
        }
        line.on_click(cx.listener(move |d, e: &ClickEvent, _, cx| {
            if e.click_count() >= 2 && omp {
                d.inventory_do(SessionsAction::Open(click_path.clone()), cx);
            } else {
                let p = click_path.clone();
                d.inventory_edit(cx, move |ed| {
                    ed.model.detail = if ed.model.detail.as_deref() == Some(p.as_path()) {
                        None
                    } else {
                        Some(p)
                    };
                });
            }
        }))
    }

    fn session_cell(&self, c: &ColumnSpec, row: &Row, failed: Option<&str>) -> Div {
        let cells = &row.cells;
        let text = |t: &str, size: f32, color: u32| {
            div()
                .truncate()
                .text_size(px(size))
                .text_color(rgb(color))
                .child(t.to_owned())
        };
        let base = cell(c);
        match c.col {
            Column::Title => base.child(
                div()
                    .truncate()
                    .text_size(px(13.5))
                    .text_color(rgb(if row.entry.is_stub() { MUTED } else { INK }))
                    .child(session_title(&cells.title)),
            ),
            Column::Project => base.child(text(split_project_label(&cells.project).0, 12.5, INK)),
            Column::Size => base.child(text(&cells.size, 13., INK)),
            Column::Ram => base.child(text(&cells.ram, 12.5, INK)),
            Column::Messages => base.child(text(&cells.messages, 12.5, INK)),
            Column::Tokens => base.child(text(&cells.tokens, 12.5, INK)),
            Column::Cost => base.child(text(&cells.cost, 12.5, INK)),
            Column::Model => base.child(text(&cells.model, 12., MUTED)),
            Column::Created => base.child(text(&cells.created, 12.5, MUTED)),
            Column::Activity => base.child(text(&cells.activity, 12.5, INK)),
            Column::Status => {
                let mut pills = row_cell_pills();
                if failed.is_some() {
                    pills = pills.child(pill("Failed", DANGER));
                }
                for b in &row.badges {
                    pills = pills.child(pill(b.short(), badge_color(b)));
                }
                base.child(pills)
            }
        }
    }

    // ---------------------------------------------------------------- details

    fn detail_pane(&self, view: &HubView<'_>, cx: &Context<Self>) -> Div {
        let model = view.model;
        let Some(sess) = model.detail.as_deref().and_then(|p| model.row_by_path(p)) else {
            return pane().w(px(DETAIL_W));
        };
        let e = &sess.entry;
        let parent = model.parent_of(sess);
        let forks = model.forks_of(sess.path());
        let error = model.error(sess.path());
        let mut body = column()
            .id("inv-detail")
            .flex_1()
            .gap(px(5.))
            .overflow_y_scroll()
            .child(
                div()
                    .text_size(px(15.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(INK))
                    .child(session_title(sess.label())),
            )
            .children(error.map(|err| div().text_color(rgb(DANGER)).child(err.to_owned())));
        if !sess.badges.is_empty() {
            let mut r = row().flex_wrap().gap_1();
            for b in &sess.badges {
                r = r.child(
                    div()
                        .text_size(px(11.5))
                        .text_color(rgb(badge_color(b)))
                        .child(b.text().into_owned()),
                );
            }
            body = body.child(r);
        }
        let id = e.id.clone();
        let file = e.path.clone();
        let file_text = file.display().to_string();
        let reveal = file.clone();
        let cwd = e.cwd.clone();
        body = body
            .child(section("Identity"))
            .child(
                row()
                    .gap_1()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family("JetBrains Mono")
                            .text_size(px(11.5))
                            .text_color(rgb(INK))
                            .child(e.id.clone()),
                    )
                    .child(
                        small_button("inv-copy-id", ic::COPY, "Copy the session id").on_click(
                            cx.listener(move |d, _, _, cx| {
                                d.inventory_do(
                                    SessionsAction::CopyText {
                                        text: id.clone(),
                                        what: "session id",
                                    },
                                    cx,
                                )
                            }),
                        ),
                    ),
            )
            .child(
                row()
                    .gap_1()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family("JetBrains Mono")
                            .text_size(px(11.))
                            .text_color(rgb(MUTED))
                            .child(file_text.clone()),
                    )
                    .child(
                        small_button(
                            "inv-reveal",
                            ic::FOLDER_OPEN,
                            "Show the file in the file manager",
                        )
                        .on_click(cx.listener(move |d, _, _, cx| {
                            d.inventory_do(SessionsAction::Reveal(reveal.clone()), cx)
                        })),
                    )
                    .child(
                        small_button("inv-copy-path", ic::COPY, "Copy the file path").on_click(
                            cx.listener(move |d, _, _, cx| {
                                d.inventory_do(
                                    SessionsAction::CopyText {
                                        text: file_text.clone(),
                                        what: "session path",
                                    },
                                    cx,
                                )
                            }),
                        ),
                    ),
            )
            .child(
                row()
                    .gap_1()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(rgb(if e.cwd_exists { INK } else { DANGER }))
                            .child(e.cwd.display().to_string()),
                    )
                    .when(e.cwd_exists, |r| {
                        r.child(
                            small_button(
                                "inv-open-folder",
                                ic::EXTERNAL_LINK,
                                "Open the project folder",
                            )
                            .on_click(cx.listener(
                                move |d, _, _, cx| {
                                    d.inventory_do(SessionsAction::OpenFolder(cwd.clone()), cx)
                                },
                            )),
                        )
                    }),
            );
        for fact in detail_facts(sess, view.input.now) {
            body = match fact {
                Fact::Section(title) => body.child(section(title)),
                Fact::Pair(key, value) => body.child(
                    row()
                        .items_start()
                        .gap_2()
                        .child(label(key).w(px(92.)).flex_shrink_0())
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(12.5))
                                .text_color(rgb(INK))
                                .child(value),
                        ),
                ),
                Fact::Note(text) => body.child(label(text)),
                Fact::Failure(text) => body.child(
                    div()
                        .text_color(rgb(DANGER))
                        .text_size(px(12.5))
                        .child(text),
                ),
            };
        }
        if let Some(parent) = parent {
            body = body.child(section("Fork of")).child(self.detail_link(
                "inv-fork-of".into(),
                parent.label(),
                parent.path(),
                cx,
            ));
        }
        if !forks.is_empty() {
            body = body.child(section(&format!("Forks ({})", forks.len())));
            for (i, f) in forks.into_iter().enumerate() {
                body =
                    body.child(self.detail_link(("inv-fork", i).into(), f.label(), f.path(), cx));
            }
        }
        pane()
            .w(px(DETAIL_W))
            .flex_shrink_0()
            .gap_1p5()
            .child(row().child(caption("Details")).child(div().flex_1()).child(
                small_button("inv-detail-close", ic::X, "Close the details").on_click(
                    cx.listener(|d, _, _, cx| d.inventory_edit(cx, |e| e.model.detail = None)),
                ),
            ))
            .child(body)
            .child(self.detail_buttons(sess, view, cx))
    }

    fn detail_link(
        &self,
        id: ElementId,
        text: &str,
        path: &std::path::Path,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let path = path.to_path_buf();
        div()
            .id(id)
            .truncate()
            .cursor_pointer()
            .text_size(px(12.5))
            .text_color(rgb(BLUE))
            .hover(|s| s.text_color(rgb(INK)))
            .child(text.to_owned())
            .on_click(cx.listener(move |d, _, _, cx| {
                let p = path.clone();
                d.inventory_edit(cx, move |e| e.model.detail = Some(p));
            }))
    }

    fn detail_buttons(&self, row: &Row, view: &HubView<'_>, cx: &Context<Self>) -> Div {
        let input = &view.input;
        let idle = input.op.is_none();
        let path = row.path().to_path_buf();
        let (open, rename, kill, delete) = (path.clone(), path.clone(), path.clone(), path.clone());
        let (mark_id, mark_on) = (row.entry.id.clone(), !row.bookmarked);
        let mut buttons = row_wrap()
            .child(
                action_button("inv-d-open", ic::EXTERNAL_LINK, "Open", input.omp, false)
                    .tooltip(tip("Open the session in a tab"))
                    .when(input.omp, |b| {
                        b.on_click(cx.listener(move |d, _, _, cx| {
                            d.inventory_do(SessionsAction::Open(open.clone()), cx)
                        }))
                    }),
            )
            .child(
                action_button(
                    "inv-d-mark",
                    ic::BOOKMARK,
                    if row.bookmarked {
                        "Remove bookmark"
                    } else {
                        "Bookmark"
                    },
                    input.omp,
                    false,
                )
                .tooltip(tip(bookmark_tip(row)))
                .when(input.omp, |b| {
                    b.on_click(cx.listener(move |d, _, _, cx| {
                        d.inventory_do(
                            SessionsAction::Pin {
                                id: mark_id.clone(),
                                pinned: mark_on,
                            },
                            cx,
                        )
                    }))
                }),
            )
            .child(
                action_button(
                    "inv-d-rename",
                    ic::PENCIL,
                    "Rename…",
                    input.omp && idle,
                    false,
                )
                .tooltip(tip("Rename the session (Ctrl+R)"))
                .when(input.omp && idle, |b| {
                    b.on_click(cx.listener(move |d, _, _, cx| {
                        d.inventory_do(SessionsAction::Rename(rename.clone()), cx)
                    }))
                }),
            )
            .child(self.transfer_button(
                "inv-d-copy",
                TransferKind::Copy,
                input.omp && idle,
                vec![path.clone()],
                false,
                cx,
            ))
            .child(self.transfer_button(
                "inv-d-move",
                TransferKind::Move,
                input.omp && idle,
                vec![path.clone()],
                false,
                cx,
            ));
        if row.live.running {
            buttons = buttons.child(
                action_button(
                    "inv-d-kill",
                    ic::CIRCLE_STOP,
                    "Kill process",
                    input.can_stop && idle,
                    true,
                )
                .tooltip(tip(
                    "Kill this session's omp process (the session file stays)",
                ))
                .when(input.can_stop && idle, |b| {
                    b.on_click(cx.listener(move |d, _, _, cx| {
                        d.inventory_do(SessionsAction::Stop(vec![kill.clone()]), cx)
                    }))
                }),
            );
        }
        buttons.child(
            action_button(
                "inv-d-delete",
                ic::TRASH,
                "Delete…",
                input.omp && idle,
                true,
            )
            .when(input.omp && idle, |b| {
                b.on_click(cx.listener(move |d, _, _, cx| {
                    d.inventory_do(SessionsAction::Delete(vec![delete.clone()]), cx)
                }))
            }),
        )
    }

    // ---------------------------------------------------------------- footer

    fn sessions_footer(&self, view: &HubView<'_>, cx: &Context<Self>) -> Div {
        let model = view.model;
        let input = &view.input;
        let totals: Totals = model.selection_totals();
        let paths = desktop_selected_paths(model);
        let live: Vec<std::path::PathBuf> = model
            .selected_rows()
            .iter()
            .filter(|r| r.live.running)
            .map(|r| r.entry.path.clone())
            .collect();
        let running = live.len();
        let idle = input.op.is_none();
        let on = input.omp && idle && totals.count > 0;
        let left = if let Some(op) = input.op {
            let frac = if op.total == 0 {
                0.
            } else {
                (op.done as f32 / op.total as f32).clamp(0., 1.)
            };
            row()
                .gap_3()
                .child(heading(format!("{} {} / {}…", op.verb, op.done, op.total)))
                .child(
                    div()
                        .w(px(160.))
                        .h(px(6.))
                        .rounded_full()
                        .bg(rgb(LINE))
                        .child(
                            div()
                                .h_full()
                                .w(px(160. * frac))
                                .rounded_full()
                                .bg(rgb(BLUE)),
                        ),
                )
        } else if totals.count == 0 {
            row().child(label(
                "Select sessions with the checkboxes (Shift for a range)",
            ))
        } else {
            row()
                .gap_3()
                .child(heading(format!(
                    "{} selected · frees {}",
                    totals.count,
                    human_size(totals.bytes)
                )))
                .when(running > 0, |r| {
                    r.child(label(format!("{running} running")).text_color(rgb(GOLD)))
                })
                .child(link("inv-sel-clear", "Clear").on_click(
                    cx.listener(|d, _, _, cx| d.inventory_edit(cx, |e| e.model.sel.clear())),
                ))
        };
        let can_stop = input.can_stop && idle && running > 0;
        let (delete_paths, kill_paths) = (paths.clone(), live);
        row()
            .h(px(FOOT_H))
            .flex_shrink_0()
            .gap_2()
            .child(div().flex_1().min_w_0().child(left))
            .child(self.transfer_button(
                "inv-f-copy",
                TransferKind::Copy,
                on,
                paths.clone(),
                true,
                cx,
            ))
            .child(self.transfer_button("inv-f-move", TransferKind::Move, on, paths, true, cx))
            .child(
                action_button(
                    "inv-f-kill",
                    ic::CIRCLE_STOP,
                    "Kill process",
                    can_stop,
                    true,
                )
                .tooltip(tip("Kill the omp process of the selected running sessions"))
                .when(can_stop, |b| {
                    b.on_click(cx.listener(move |d, _, _, cx| {
                        d.inventory_do(SessionsAction::Stop(kill_paths.clone()), cx)
                    }))
                }),
            )
            .child(
                action_button("inv-f-delete", ic::TRASH, "Delete…", on, true)
                    .tooltip(tip(
                        "Delete the selected sessions and their artifacts (Del)",
                    ))
                    .when(on, |b| {
                        b.on_click(cx.listener(move |d, _, _, cx| {
                            d.inventory_do(SessionsAction::Delete(delete_paths.clone()), cx)
                        }))
                    }),
            )
    }
}

fn desktop_selected_paths(model: &desktop::inventory::Model) -> Vec<std::path::PathBuf> {
    model
        .selected_rows()
        .iter()
        .map(|r| r.entry.path.clone())
        .collect()
}

/// Wrapping row of buttons.
fn row_wrap() -> Div {
    row().flex_wrap().gap(px(6.)).flex_shrink_0()
}

fn row_cell_pills() -> Div {
    row().gap_1().overflow_hidden()
}

/// A section title of the details pane.
pub(super) fn section(text: &str) -> Div {
    div().pt_1().child(caption(text))
}

/// A small icon button with a hover hint.
pub(super) fn small_button(id: &'static str, glyph: &'static str, hint: &str) -> Stateful<Div> {
    button(id)
        .size(px(24.))
        .p_0()
        .justify_center()
        .flex_shrink_0()
        .tooltip(tip(hint))
        .child(icon(glyph).text_size(px(14.)))
}

/// A list row's frame: hover pops the outline, the detail row and checked rows are tinted.
pub(super) fn row_base(id: impl Into<ElementId>, selected: bool, active: bool) -> Stateful<Div> {
    row()
        .id(id)
        .group("inv-row")
        .h(px(ROW_H))
        .flex_shrink_0()
        .gap_0()
        .rounded_md()
        .border_1()
        .border_color(rgb(if active { BLUE } else { PANE_EDGE }))
        .when(active, |d| d.bg(rgb(SELECT)))
        .when(selected && !active, |d| d.bg(rgb(0x182f4a)))
        .cursor_pointer()
        .hover(|s| crate::chrome::lift(s).bg(rgb(HOVER_BG)))
}

const PANE_EDGE: u32 = 0x0f1a2a;

/// One project line of the projects pane.
fn project_row(
    id: impl Into<ElementId>,
    glyph: &'static str,
    name: &str,
    count: usize,
    bytes: u64,
    on: bool,
    missing: bool,
) -> Stateful<Div> {
    let ink = if missing { DANGER } else { INK };
    row()
        .id(id)
        .px_2()
        .py_1()
        .flex_shrink_0()
        .gap_2()
        .rounded_md()
        .border_1()
        .cursor_pointer()
        .border_color(rgb(if on { BLUE } else { PANE_EDGE }))
        .when(on, |d| d.bg(rgb(SELECT)))
        .hover(|s| crate::chrome::lift(s).bg(rgb(HOVER_BG)))
        .child(
            icon(glyph)
                .text_size(px(15.))
                .flex_shrink_0()
                .text_color(rgb(if missing { DANGER } else { BLUE })),
        )
        .child(
            column()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .truncate()
                        .text_size(px(13.))
                        .text_color(rgb(ink))
                        .child(name.to_owned()),
                )
                .child(label(format!("{count} · {}", human_size(bytes))).text_size(px(11.5))),
        )
}
