//! The saved-session library: collections, filters, a virtualized table or cards, and preview.

use super::{
    library::{
        DETAIL_MAX, DETAIL_MIN, Divider, PROJECT_MAX, PROJECT_MIN, Reply, column_max, column_min,
    },
    resume::primary_button,
    *,
};
use desktop::inventory::{
    Check, Column, ColumnSpec, Fact, Row, bookmark_tip, column_specs, compact, detail_facts,
    split_project_label,
};
use std::{fmt::Write, ops::Range, sync::LazyLock};

const CHECK_W: f32 = 30.;
const MARK_W: f32 = 26.;
const LEAD_W: f32 = CHECK_W + MARK_W;
const DIVIDER_W: f32 = 9.;
const PANE_INSETS: f32 = 18.;
const DOCK_LIST_MIN: f32 = 330.;

type TableColumn = (ColumnSpec, f32);

fn library_columns() -> &'static [ColumnSpec] {
    static COLUMNS: LazyLock<Vec<ColumnSpec>> = LazyLock::new(|| column_specs(true));
    &COLUMNS
}

fn cell(w: f32, right: bool) -> Div {
    div()
        .w(px(w))
        .flex_shrink_0()
        .h_full()
        .flex()
        .items_center()
        .when(right, |d| d.justify_end())
        .px(px(8.))
        .overflow_hidden()
}

fn sort_arrow(desc: bool) -> Div {
    icon(if desc { ic::ARROW_DOWN } else { ic::ARROW_UP })
        .flex_shrink_0()
        .text_size(rems(12. / 14.))
        .text_color(rgb(BLUE))
}

#[derive(Clone, Copy)]
enum QuickFilter {
    Age,
    Size,
    Stubs,
    Missing,
    Running,
    Parked,
}

impl QuickFilter {
    fn apply(self, filter: &mut desktop::inventory::Filter, remove: bool) {
        match self {
            Self::Age if remove => filter.older_days = None,
            Self::Age => filter.cycle_older(),
            Self::Size if remove => filter.larger_mb = None,
            Self::Size => filter.cycle_larger(),
            Self::Stubs => filter.stubs = !remove,
            Self::Missing => filter.missing = !remove,
            Self::Running => {
                filter.running = !remove;
                if !remove {
                    filter.not_running = false;
                }
            }
            Self::Parked => {
                filter.not_running = !remove;
                if !remove {
                    filter.running = false;
                }
            }
        }
    }
}

impl Deck {
    pub(super) fn sessions_mode(
        &self,
        view: &HubView<'_>,
        content_w: f32,
        cx: &Context<Self>,
    ) -> Div {
        let detail_row = view
            .model
            .detail
            .as_deref()
            .and_then(|p| view.model.row_by_path(p));
        let drawer = content_w < DETAIL_DRAWER_AT;
        let project_max = (content_w * 0.3).clamp(PROJECT_MIN, PROJECT_MAX);
        let projects = self
            .inventory
            .layout
            .width(Divider::Projects)
            .min(project_max);
        let detail_max = if drawer {
            content_w - 310.
        } else {
            content_w - projects - 2. * DIVIDER_W - DOCK_LIST_MIN
        }
        .clamp(DETAIL_MIN, DETAIL_MAX);
        let detail = self.inventory.layout.width(Divider::Detail).min(detail_max);
        let table_w = content_w
            - projects
            - DIVIDER_W
            - if detail_row.is_some() && !drawer {
                detail + DIVIDER_W
            } else {
                0.
            };

        let preview = detail_row.map(|sess| {
            row()
                .gap_0()
                .items_stretch()
                .flex_shrink_0()
                .when(drawer, |d| d.absolute().top_0().bottom_0().right_0())
                .child(self.library_grip(Divider::Detail, detail, DETAIL_MIN, detail_max, cx))
                .child(self.detail_pane(sess, view, detail, drawer, cx))
        });

        column()
            .relative()
            .flex_1()
            .gap(px(8.))
            .child(self.library_toolbar(view, cx))
            .child(self.filter_row(view, cx))
            .child(
                row()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .gap_0()
                    .items_stretch()
                    .child(self.projects_pane(view, projects, cx))
                    .child(self.library_grip(
                        Divider::Projects,
                        projects,
                        PROJECT_MIN,
                        project_max,
                        cx,
                    ))
                    .child(self.table_pane(view, table_w, cx))
                    .children(preview),
            )
            .children(self.sessions_footer(view, cx))
            .children(
                self.inventory
                    .library_menu
                    .map(|menu| self.library_popup(menu, view, cx)),
            )
    }

    fn library_toolbar(&self, view: &HubView<'_>, cx: &Context<Self>) -> Div {
        let cards = self.inventory.layout.cards();
        let sort = view.model.sort;
        let name = library_columns()
            .iter()
            .find(|c| c.col == sort.col)
            .map_or("Session", |c| c.label);
        let mut tools = row().h(rems(2.3)).flex_shrink_0().gap_2();
        if let Some(search) = &self.inventory.filter {
            tools = tools.child(self.input_slot(search, None, cx).max_w(px(420.)));
        }
        tools = tools.child(div().flex_1().min_w_0()).child(
            row()
                .gap_0p5()
                .flex_shrink_0()
                .p(px(2.))
                .bg(rgb(FIELD))
                .border_1()
                .border_color(rgb(LINE))
                .rounded_lg()
                .children(
                    [
                        (false, "inv-view-table", "Table"),
                        (true, "inv-view-cards", "Cards"),
                    ]
                    .into_iter()
                    .map(|(value, id, text)| {
                        chip(id, text, value == cards)
                            .h(rems(1.8))
                            .border_color(if value == cards {
                                Hsla::from(rgb(BLUE))
                            } else {
                                transparent_black()
                            })
                            .on_click(cx.listener(move |d, _, _, cx| {
                                if d.inventory.layout.cards() != value {
                                    d.inventory.layout.set_cards(value);
                                    d.save_library(cx);
                                }
                            }))
                    }),
                ),
        );
        tools = tools.child(self.library_menu_button(
            "inv-sort",
            format!("Sort: {name}"),
            LibraryMenu::Sort,
            Some(sort.desc),
            cx,
        ));
        tools.when(!cards, |r| {
            r.child(self.library_menu_button(
                "inv-columns",
                "Columns".into(),
                LibraryMenu::Columns,
                None,
                cx,
            ))
        })
    }

    fn library_menu_button(
        &self,
        id: &'static str,
        text: String,
        menu: LibraryMenu,
        desc: Option<bool>,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        button(id)
            .h(rems(2.3))
            .flex_shrink_0()
            .gap_1()
            .border_color(rgb(if self.inventory.library_menu == Some(menu) {
                BLUE
            } else {
                LINE
            }))
            .bg(rgb(RAISED))
            .text_size(rems(12. / 14.))
            .text_color(rgb(INK))
            .child(text)
            .children(desc.map(sort_arrow))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|d, _, w, cx| {
                    d.inventory_blur(w, cx);
                    cx.stop_propagation();
                }),
            )
            .on_click(cx.listener(move |d, _, _, cx| {
                d.inventory.menu = None;
                d.inventory.library_menu = (d.inventory.library_menu != Some(menu)).then_some(menu);
                cx.notify();
            }))
    }

    fn library_popup(&self, menu: LibraryMenu, view: &HubView<'_>, cx: &Context<Self>) -> Div {
        let is_columns = menu == LibraryMenu::Columns;
        let sort = view.model.sort;
        let options = library_columns().iter().enumerate().map(|(i, col)| {
            let c = col.col;
            let shown = self.inventory.layout.shown(c);
            let active = c == sort.col;
            let enabled = !is_columns || c != Column::Title;
            crate::chrome::neutral_button(("inv-library-option", i))
                .h(rems(1.86))
                .flex_shrink_0()
                .text_size(rems(12.5 / 14.))
                .text_color(rgb(if (!is_columns && active) || (is_columns && shown) {
                    INK
                } else {
                    MUTED
                }))
                .when(!enabled, |r| {
                    r.cursor_default()
                        .tooltip(tip("The session title is always visible"))
                })
                .when(is_columns, |r| r.child(checkbox(if shown { 2 } else { 0 })))
                .child(div().flex_1().child(col.label))
                .when(!enabled, |r| {
                    r.child(label("Required").text_size(rems(11. / 14.)))
                })
                .when(!is_columns && active, |r| r.child(sort_arrow(sort.desc)))
                .when(enabled, |r| {
                    r.on_click(cx.listener(move |d, _, _, cx| {
                        if is_columns {
                            d.inventory.layout.toggle_column(c);
                            d.save_library(cx);
                        } else {
                            d.inventory.library_menu = None;
                            d.sort_library(c, cx);
                        }
                    }))
                })
        });
        column()
            .absolute()
            .right_0()
            .top(px(38.))
            .w(px(220.))
            .p_2()
            .gap_1()
            .bg(rgb(PANEL))
            .rounded_lg()
            .border_1()
            .border_color(rgb(HOT))
            .shadow_lg()
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                row()
                    .px_2()
                    .pb_1()
                    .border_b_1()
                    .border_color(rgb(LINE))
                    .child(caption(if is_columns {
                        "Visible columns"
                    } else {
                        "Sort sessions"
                    }))
                    .child(div().flex_1())
                    .when(is_columns, |r| {
                        r.child(
                            link("inv-columns-reset", "Reset")
                                .tooltip(tip("Restore the default columns and widths"))
                                .on_click(cx.listener(|d, _, _, cx| {
                                    d.inventory.layout.reset_table();
                                    d.inventory.table_x.set_offset(point(px(0.), px(0.)));
                                    d.save_library(cx);
                                })),
                        )
                    }),
            )
            .child(column().children(options))
    }

    fn sort_library(&mut self, col: Column, cx: &mut Context<Self>) {
        self.inventory_edit(cx, |e| {
            e.model.sort.click(col);
            e.model.mark_view_dirty();
        });
    }

    // ---------------------------------------------------------------- filters

    fn filter_row(&self, view: &HubView<'_>, cx: &Context<Self>) -> Div {
        let f = &view.model.filter;
        let older = f
            .older_days
            .map_or_else(|| "Age".into(), |d| format!("Older than {d} days"));
        let larger = f
            .larger_mb
            .map_or_else(|| "Size".into(), |m| format!("Larger than {m} MB"));
        let chips = [
            (
                QuickFilter::Age,
                older,
                f.older_days.is_some(),
                "Cycle 7 / 30 / 90 days by last activity",
            ),
            (
                QuickFilter::Size,
                larger,
                f.larger_mb.is_some(),
                "Cycle 10 / 100 MB on disk",
            ),
            (
                QuickFilter::Stubs,
                "Empty stubs".into(),
                f.stubs,
                "No title or prompt",
            ),
            (
                QuickFilter::Missing,
                "Folder missing".into(),
                f.missing,
                "The project folder no longer exists",
            ),
            (
                QuickFilter::Running,
                "Running".into(),
                f.running,
                "Only running sessions",
            ),
            (
                QuickFilter::Parked,
                "Not running".into(),
                f.not_running,
                "Hide running sessions",
            ),
        ];
        row()
            .gap_1p5()
            .flex_shrink_0()
            .flex_wrap()
            .child(caption("Filters").mr_1())
            .children(
                chips
                    .into_iter()
                    .enumerate()
                    .map(|(i, (kind, text, active, hint))| {
                        row()
                            .flex_shrink_0()
                            .gap_0()
                            .h(rems(1.86))
                            .rounded_lg()
                            .border_1()
                            .border_color(rgb(LINE))
                            .when(active, crate::chrome::chosen)
                            .child(
                                button(("inv-filter", i))
                                    .h_full()
                                    .border_color(transparent_black())
                                    .py_0()
                                    .text_size(rems(12. / 14.))
                                    .text_color(rgb(if active { INK } else { MUTED }))
                                    .tooltip(tip(hint))
                                    .child(text)
                                    .on_click(cx.listener(move |d, _, _, cx| {
                                        let toggle =
                                            !matches!(kind, QuickFilter::Age | QuickFilter::Size);
                                        d.inventory_edit(cx, |e| {
                                            kind.apply(&mut e.model.filter, active && toggle);
                                            e.model.mark_view_dirty();
                                        });
                                    })),
                            )
                            .when(active, |r| {
                                r.child(
                                    button(("inv-remove-filter", i))
                                        .size(px(23.))
                                        .p_0()
                                        .justify_center()
                                        .tooltip(tip("Remove this filter"))
                                        .child(icon(ic::X).text_size(rems(12. / 14.)))
                                        .on_click(cx.listener(move |d, _, _, cx| {
                                            d.inventory_edit(cx, |e| {
                                                kind.apply(&mut e.model.filter, true);
                                                e.model.mark_view_dirty();
                                            });
                                        })),
                                )
                            })
                    }),
            )
            .when(f.is_active(), |r| {
                r.child(
                    link("inv-f-clear", "Clear all")
                        .ml_1()
                        .on_click(cx.listener(|d, _, _, cx| d.clear_session_filters(cx))),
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

    fn projects_pane(&self, view: &HubView<'_>, width: f32, cx: &Context<Self>) -> Div {
        let model = view.model;
        let all_bytes: u64 = model.projects().iter().map(|p| p.bytes).sum();
        let marks = model.bookmark_totals();
        let bookmarks_on = model.filter.bookmarked;
        let mut list = column()
            .id("inv-projects")
            .flex_1()
            .gap_1()
            .map(crate::scrollbar::vertical);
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
            .w(px(width))
            .flex_shrink_0()
            .gap_2()
            .child(
                row()
                    .px_2()
                    .h(rems(1.8))
                    .flex_shrink_0()
                    .child(caption("Projects"))
                    .child(div().flex_1())
                    .child(label(model.projects().len().to_string()).text_size(rems(11. / 14.))),
            )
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
        } else if self.inventory.layout.cards() {
            column()
                .flex_1()
                .gap_1()
                .child(self.card_header(view, cx))
                .child(crate::scrollbar::uniform(
                    "inv-cards-scroll",
                    &self.inventory.cards,
                    uniform_list(
                        "inv-cards",
                        model.visible().len(),
                        cx.processor(move |d, range: Range<usize>, _, cx| {
                            d.table_rows(range, &[], cx)
                        }),
                    )
                    .track_scroll(&self.inventory.cards)
                    .w_full()
                    .min_h_0()
                    .flex_1(),
                ))
        } else {
            self.session_table(view, avail_w - PANE_INSETS, cx)
        };
        pane().flex_1().min_w_0().child(body)
    }

    fn session_table(&self, view: &HubView<'_>, avail: f32, cx: &Context<Self>) -> Div {
        let mut cols: Vec<_> = library_columns()
            .iter()
            .copied()
            .filter(|c| self.inventory.layout.shown(c.col))
            .map(|c| (c, self.inventory.layout.width(Divider::Column(c.col))))
            .collect();
        let natural = LEAD_W + 2. + cols.iter().map(|(_, w)| w).sum::<f32>();
        if natural < avail
            && !self.inventory.layout.title_sized()
            && let Some((_, width)) = cols.iter_mut().find(|(c, _)| c.col == Column::Title)
        {
            *width = (*width + avail - natural).min(column_max(Column::Title));
        }
        let table_w = natural.max(avail);
        let header = self.table_header(view, &cols, cx);
        let n = view.model.visible().len();
        column()
            .flex_1()
            .child(
                div()
                    .id("inv-table-horizontal")
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .map(crate::scrollbar::horizontal)
                    .track_scroll(&self.inventory.table_x)
                    .child(
                        column()
                            .w(px(table_w))
                            .flex_shrink_0()
                            .gap_1()
                            .child(header)
                            .child(crate::scrollbar::uniform(
                                "inv-table-scroll",
                                &self.inventory.table,
                                uniform_list(
                                    "inv-table",
                                    n,
                                    cx.processor(move |d, range: Range<usize>, _, cx| {
                                        d.table_rows(range, &cols, cx)
                                    }),
                                )
                                .w_full()
                                .min_h_0()
                                .track_scroll(&self.inventory.table)
                                .flex_1(),
                            )),
                    ),
            )
            .when(natural > avail, |r| {
                r.child(self.column_navigation(avail, cx))
            })
    }

    fn column_navigation(&self, avail: f32, cx: &Context<Self>) -> Div {
        let step = px((avail * 0.58).max(100.));
        row()
            .h(rems(1.86))
            .flex_shrink_0()
            .pt_1()
            .border_t_1()
            .border_color(rgb(LINE))
            .gap_1()
            .child(label("More columns").text_size(rems(11.5 / 14.)))
            .child(div().flex_1())
            .children(
                [
                    (
                        "inv-scroll-left",
                        ic::CHEVRON_LEFT,
                        "Show columns to the left",
                        -step,
                    ),
                    (
                        "inv-scroll-right",
                        ic::CHEVRON_RIGHT,
                        "Show columns to the right",
                        step,
                    ),
                ]
                .into_iter()
                .map(|(id, glyph, hint, delta)| {
                    crate::chrome::raised_button(id)
                        .w(px(29.))
                        .h(px(22.))
                        .p_0()
                        .justify_center()
                        .tooltip(tip(hint))
                        .child(icon(glyph).text_size(rems(15. / 14.)))
                        .on_click(cx.listener(move |d, _, _, cx| {
                            let scroll = &d.inventory.table_x;
                            let x =
                                (scroll.offset().x - delta).clamp(-scroll.max_offset().x, px(0.));
                            scroll.set_offset(point(x, px(0.)));
                            cx.notify();
                        }))
                }),
            )
    }

    fn select_visible(&self, view: &HubView<'_>, cx: &Context<Self>) -> Stateful<Div> {
        let state = match view.model.header_check() {
            Check::None => 0,
            Check::Some => 1,
            Check::All => 2,
        };
        div()
            .id("inv-check-all")
            .w(px(CHECK_W))
            .h_full()
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .tooltip(tip("Select / clear every visible session"))
            .child(checkbox(state))
            .on_click(
                cx.listener(|d, _, _, cx| d.inventory_edit(cx, |e| e.model.toggle_all_visible())),
            )
    }

    fn card_header(&self, view: &HubView<'_>, cx: &Context<Self>) -> Div {
        row()
            .gap_1()
            .h(rems(HEAD_H / 14.))
            .flex_shrink_0()
            .rounded_md()
            .border_1()
            .border_color(rgb(LINE))
            .bg(rgb(RAISED))
            .child(self.select_visible(view, cx))
            .child(caption("Sessions"))
            .child(div().flex_1())
            .child(row().pr_2().children(pending_usage(view)).child(
                label(format!("{} shown", view.model.visible().len())).text_size(rems(12. / 14.)),
            ))
    }

    fn table_header(&self, view: &HubView<'_>, cols: &[TableColumn], cx: &Context<Self>) -> Div {
        let sort = view.model.sort;
        row()
            .gap_0()
            .h(rems(HEAD_H / 14.))
            .flex_shrink_0()
            .rounded_md()
            .border_1()
            .border_color(rgb(LINE))
            .bg(rgb(RAISED))
            .child(self.select_visible(view, cx))
            .child(
                div()
                    .id("inv-head-mark")
                    .w(px(MARK_W))
                    .h_full()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(rgb(MUTED))
                    .tooltip(tip("Bookmark or unbookmark a session"))
                    .child(icon(ic::BOOKMARK).text_size(rems(1.))),
            )
            .children(cols.iter().enumerate().map(|(i, &(c, width))| {
                let col = c.col;
                let active = col == sort.col;
                row()
                    .gap_0()
                    .h_full()
                    .w(px(width))
                    .flex_shrink_0()
                    .child(
                        button(("inv-head", i))
                            .gap_1()
                            .min_w_0()
                            .flex_1()
                            .h_full()
                            .py_0()
                            .when(c.right, |b| b.justify_end())
                            .text_size(rems(12. / 14.))
                            .text_color(rgb(if active { INK } else { MUTED }))
                            .tooltip(tip(c.tip))
                            .child(div().truncate().child(c.label))
                            .children(active.then(|| sort_arrow(sort.desc)))
                            .on_click(cx.listener(move |d, _, _, cx| d.sort_library(col, cx))),
                    )
                    .child(self.library_grip(
                        Divider::Column(col),
                        width,
                        column_min(col),
                        column_max(col),
                        cx,
                    ))
            }))
    }

    fn table_rows(
        &self,
        range: Range<usize>,
        cols: &[TableColumn],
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
        cols: &[TableColumn],
        view: &HubView<'_>,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let model = view.model;
        let omp = view.input.omp;
        let selected = model.sel.contains(row.path());
        let detail_on = model.detail.as_deref() == Some(row.path());
        let failed = model.error(row.path());
        let click_path = row.path().to_path_buf();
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
            .child(icon(ic::BOOKMARK).text_size(rems(1.)))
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
        let cards = cols.is_empty();
        let mut line = row_base(("inv-row", pos), selected, detail_on)
            .when(cards, |r| {
                r.h_full().when(!selected && !detail_on, |r| {
                    r.bg(rgb(FIELD)).border_color(rgb(LINE))
                })
            })
            .tooltip(tip(&session_row_tip(row, failed)))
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
        if cards {
            line = line.child(self.card_body(row, failed.is_some()));
        } else {
            for &(c, w) in cols {
                line = line.child(self.session_cell(c, w, row, failed));
            }
        }
        let line = line.on_click(cx.listener(move |d, e: &ClickEvent, _, cx| {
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
        }));
        if cards {
            div()
                .id(("inv-card-frame", pos))
                .h(rems(4.5))
                .py(px(2.))
                .child(line)
        } else {
            line
        }
    }

    fn card_body(&self, sess: &Row, failed: bool) -> Div {
        let cells = &sess.cells;
        let (status, tone) = primary_status(sess, failed).unwrap_or(("Saved", MUTED));
        column()
            .flex_1()
            .min_w_0()
            .pr_2()
            .gap_1()
            .child(
                row()
                    .min_w_0()
                    .gap_1()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(rems(13.5 / 14.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(INK))
                            .child(session_title(&cells.title)),
                    )
                    .child(pill(status, tone)),
            )
            .child(
                row()
                    .min_w_0()
                    .gap_2()
                    .child(
                        label(split_project_label(&cells.project).0.to_owned())
                            .text_size(rems(11.5 / 14.))
                            .truncate(),
                    )
                    .child(
                        label(cells.model.clone())
                            .flex_1()
                            .min_w_0()
                            .text_size(rems(11.5 / 14.))
                            .truncate(),
                    )
                    .child(
                        label(cells.size.clone())
                            .text_size(rems(11.5 / 14.))
                            .flex_shrink_0(),
                    )
                    .child(
                        label(cells.activity.clone())
                            .text_size(rems(11.5 / 14.))
                            .flex_shrink_0(),
                    ),
            )
    }

    fn session_cell(&self, c: ColumnSpec, width: f32, row: &Row, failed: Option<&str>) -> Div {
        let cells = &row.cells;
        let text = |t: &str, size: f32, color: u32| {
            div()
                .truncate()
                .text_size(rems(size / 14.))
                .text_color(rgb(color))
                .child(t.to_owned())
        };
        let base = cell(width, c.right);
        match c.col {
            Column::Title => base.child(
                div()
                    .truncate()
                    .text_size(rems(13.5 / 14.))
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
                base.children(primary_status(row, failed.is_some()).map(|(status, tone)| {
                    let extra = row.badges.len() + usize::from(failed.is_some()) - 1;
                    crate::chrome::row()
                        .gap_1()
                        .child(pill(status, tone))
                        .when(extra > 0, |r| {
                            r.child(label(format!("+{extra}")).text_size(rems(11. / 14.)))
                        })
                }))
            }
        }
    }

    // ---------------------------------------------------------------- details

    fn detail_pane(
        &self,
        sess: &Row,
        view: &HubView<'_>,
        width: f32,
        drawer: bool,
        cx: &Context<Self>,
    ) -> Div {
        let model = view.model;
        let preview = self.inventory.preview.as_ref();
        let ready = preview.map(|p| &p.reply);
        let latest_model = match ready {
            Some(Reply::Ready {
                model: Some(model), ..
            }) => Some(model.clone()),
            _ => sess
                .stats()
                .and_then(|s| s.models.first())
                .map(|m| SharedString::from(m.clone())),
        };
        let tokens = sess.stats().map(|s| {
            format!(
                "{} in · {} out",
                compact(s.input_tokens),
                compact(s.output_tokens)
            )
        });
        let project = split_project_label(&sess.cells.project).0;
        let mut summary = column()
            .gap_2()
            .child(
                div()
                    .text_size(rems(16. / 14.))
                    .line_clamp(3)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(INK))
                    .child(session_title(sess.label())),
            )
            .child(
                row()
                    .gap_1()
                    .min_w_0()
                    .text_color(rgb(MUTED))
                    .child(icon(ic::FOLDER).text_size(rems(1.)).flex_shrink_0())
                    .child(label(project.to_owned()).truncate())
                    .child(div().flex_1().min_w_0())
                    .child(label(sess.cells.activity.clone()).flex_shrink_0()),
            )
            .children(
                model
                    .error(sess.path())
                    .map(|err| div().text_color(rgb(DANGER)).child(err.to_owned())),
            )
            .when(!sess.badges.is_empty(), |s| {
                s.child(
                    row()
                        .flex_wrap()
                        .gap_1()
                        .children(sess.badges.iter().map(|b| pill(b.short(), badge_color(b)))),
                )
            });
        summary = summary.child(
            detail_card()
                .child(preview_metric(
                    "Model",
                    latest_model.unwrap_or_else(|| "—".into()),
                ))
                .child(
                    row()
                        .gap_3()
                        .items_start()
                        .child(preview_metric(
                            "Tokens",
                            tokens.unwrap_or_else(|| "—".into()),
                        ))
                        .child(preview_metric("On disk", sess.cells.size.clone())),
                ),
        );
        let expanded = preview.is_some_and(|p| p.expanded);
        let response_open = preview.is_none_or(|p| p.response_open);
        let reply_text = match ready {
            Some(Reply::Ready { text, excerpt, .. }) if response_open => div()
                .whitespace_normal()
                .text_size(rems(12.5 / 14.))
                .text_color(rgb(INK))
                .map(|d| match excerpt {
                    Some(excerpt) if !expanded => d.child(excerpt.clone()),
                    _ => d.child(crate::live::rich_markdown::document(
                        "inv-reply-markdown",
                        text.clone(),
                    )),
                }),
            Some(Reply::Empty) => label("No assistant response found in the recent transcript."),
            _ => label("Reading the latest response…"),
        };
        let mut body = column().flex_shrink_0().gap_2().child(summary).child(
            detail_card()
                .child(
                    row()
                        .gap_1()
                        .child(
                            preview_section(
                                "inv-latest-response",
                                "Latest response",
                                response_open,
                            )
                            .flex_1()
                            .min_w_0()
                            .on_click(cx.listener(|d, _, _, cx| {
                                if let Some(preview) = d.inventory.preview.as_mut() {
                                    preview.response_open = !preview.response_open;
                                    cx.notify();
                                }
                            })),
                        )
                        .when(
                            response_open
                                && matches!(
                                    ready,
                                    Some(Reply::Ready {
                                        excerpt: Some(_),
                                        ..
                                    })
                                ),
                            |r| {
                                r.child(
                                    link(
                                        "inv-reply-expand",
                                        if expanded { "Show less" } else { "Show more" },
                                    )
                                    .on_click(cx.listener(
                                        |d, _, _, cx| {
                                            if let Some(preview) = d.inventory.preview.as_mut() {
                                                preview.expanded = !preview.expanded;
                                                cx.notify();
                                            }
                                        },
                                    )),
                                )
                            },
                        ),
                )
                .when(response_open, |d| d.child(reply_text)),
        );
        let parent = model.parent_of(sess);
        let forks = model.forks_of(sess.path());
        let lineage_open = preview.is_none_or(|p| p.lineage_open);
        if parent.is_some() || sess.entry.parent.is_some() || !forks.is_empty() {
            let mut lineage = detail_card().child(
                preview_section("inv-lineage", "Lineage", lineage_open).on_click(cx.listener(
                    |d, _, _, cx| {
                        if let Some(preview) = d.inventory.preview.as_mut() {
                            preview.lineage_open = !preview.lineage_open;
                            cx.notify();
                        }
                    },
                )),
            );
            if lineage_open {
                if let Some(parent) = parent {
                    lineage = lineage.child(caption("Fork of")).child(self.detail_link(
                        "inv-fork-of".into(),
                        parent.label(),
                        parent.path(),
                        cx,
                    ));
                } else if sess.entry.parent.is_some() {
                    lineage = lineage.child(label("Parent session not found"));
                }
                if !forks.is_empty() {
                    lineage = lineage.child(caption(&format!("Forks ({})", forks.len())));
                    for (i, f) in forks.into_iter().enumerate() {
                        lineage = lineage.child(self.detail_link(
                            ("inv-fork", i).into(),
                            f.label(),
                            f.path(),
                            cx,
                        ));
                    }
                }
            }
            body = body.child(lineage);
        }
        let facts_open = preview.is_some_and(|p| p.facts_open);
        body = body.child(
            detail_card()
                .child(
                    preview_section("inv-facts", "Session information", facts_open).on_click(
                        cx.listener(|d, _, _, cx| {
                            if let Some(preview) = d.inventory.preview.as_mut() {
                                preview.facts_open = !preview.facts_open;
                                cx.notify();
                            }
                        }),
                    ),
                )
                .when(facts_open, |d| d.child(self.session_facts(sess, view, cx))),
        );
        pane()
            .w(px(width))
            .flex_shrink_0()
            .gap_2()
            .when(drawer, |d| {
                d.occlude()
                    .shadow_lg()
                    .border_color(rgb(HOT))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|d, _, w, cx| {
                            d.inventory_blur(w, cx);
                            if d.inventory.dismiss_menus() {
                                cx.notify();
                            }
                            cx.stop_propagation();
                        }),
                    )
            })
            .child(
                row()
                    .px_1()
                    .pb_1()
                    .flex_shrink_0()
                    .border_b_1()
                    .border_color(rgb(LINE))
                    .child(caption("Session preview"))
                    .child(div().flex_1())
                    .child(
                        small_button("inv-detail-close", ic::X, "Close the preview").on_click(
                            cx.listener(|d, _, _, cx| {
                                d.inventory_edit(cx, |e| e.model.detail = None)
                            }),
                        ),
                    ),
            )
            .child(
                column()
                    .id("inv-detail")
                    .flex_1()
                    .min_h_0()
                    .map(crate::scrollbar::vertical)
                    .track_scroll(&self.inventory.preview_scroll)
                    .child(body),
            )
            .child(
                self.detail_buttons(sess, view, cx)
                    .pt_2()
                    .border_t_1()
                    .border_color(rgb(LINE)),
            )
    }

    fn session_facts(&self, sess: &Row, view: &HubView<'_>, cx: &Context<Self>) -> Div {
        let e = &sess.entry;
        let id = e.id.clone();
        let link = e.id.clone();
        let file = e.path.clone();
        let file_text = file.display().to_string();
        let reveal = file.clone();
        let cwd = e.cwd.clone();
        let mut body = column()
            .gap_1()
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
                            .text_size(rems(11.5 / 14.))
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
                    )
                    .child(
                        small_button(
                            "inv-copy-link",
                            desktop::chat_glyph("link"),
                            "Copy a link to this session",
                        )
                        .on_click(cx.listener(move |d, _, _, cx| {
                            d.inventory_do(SessionsAction::CopyLink(link.clone()), cx)
                        })),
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
                            .text_size(rems(11. / 14.))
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
                            .text_size(rems(12. / 14.))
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
                                .text_size(rems(12.5 / 14.))
                                .text_color(rgb(INK))
                                .child(value),
                        ),
                ),
                Fact::Note(text) => body.child(label(text)),
                Fact::Failure(text) => body.child(
                    div()
                        .text_color(rgb(DANGER))
                        .text_size(rems(12.5 / 14.))
                        .child(text),
                ),
            };
        }
        body
    }

    fn detail_link(
        &self,
        id: ElementId,
        text: &str,
        path: &std::path::Path,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let path = path.to_path_buf();
        crate::chrome::raised_button(id)
            .gap_1()
            .text_size(rems(12.5 / 14.))
            .tooltip(tip(text))
            .child(
                icon(ic::CORNER_DOWN_RIGHT)
                    .text_size(rems(13. / 14.))
                    .flex_shrink_0(),
            )
            .child(div().truncate().child(session_title(text)))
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
                primary_button("inv-d-open", ic::EXTERNAL_LINK, "Open", input.omp)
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

    fn sessions_footer(&self, view: &HubView<'_>, cx: &Context<Self>) -> Option<Div> {
        let input = &view.input;
        let cards = self.inventory.layout.cards();
        if let Some(op) = input.op {
            let frac = if op.total == 0 {
                0.
            } else {
                (op.done as f32 / op.total as f32).clamp(0., 1.)
            };
            return Some(
                bulk_bar().child(
                    row()
                        .gap_3()
                        .child(heading(format!("{} {} / {}…", op.verb, op.done, op.total)))
                        .child(
                            div()
                                .w(px(148.))
                                .h(px(5.))
                                .rounded_full()
                                .bg(rgb(LINE))
                                .child(
                                    div()
                                        .h_full()
                                        .w(relative(frac))
                                        .rounded_full()
                                        .bg(rgb(BLUE)),
                                ),
                        ),
                ),
            );
        }
        if view.model.sel.is_empty() {
            return (view.input.loaded && !view.model.visible().is_empty() && !cards).then(|| {
                row()
                    .flex_shrink_0()
                    .px_2()
                    .child(
                        label(format!("{} shown", view.model.visible().len()))
                            .text_size(rems(11.5 / 14.)),
                    )
                    .children(pending_usage(view))
                    .child(div().flex_1())
                    .child(
                        label("Shift + click a checkbox to select a range")
                            .text_size(rems(11.5 / 14.)),
                    )
            });
        }
        let selected = view.model.selected_rows();
        let count = selected.len();
        let mut paths = Vec::with_capacity(count);
        let mut live = Vec::new();
        let mut bytes = 0;
        let mut ram = 0;
        let mut readings = 0;
        for r in selected {
            paths.push(r.entry.path.clone());
            bytes += r.entry.total_bytes();
            if r.live.running {
                live.push(r.entry.path.clone());
                if let Some(m) = r.ram {
                    ram += m.bytes;
                    readings += 1;
                }
            }
        }
        let running = live.len();
        let on = input.omp && count > 0;
        let can_stop = input.can_stop && running > 0;
        let ram_label = match (running, readings) {
            (0, _) => "No live RAM".to_owned(),
            (_, 0) => "RAM unavailable".to_owned(),
            (n, known) if n == known => format!("≈{} RAM", human_size(ram)),
            _ => format!("≈{} RAM (partial)", human_size(ram)),
        };
        let delete = paths.clone();
        Some(
            bulk_bar()
                .child(
                    row()
                        .gap_2()
                        .flex_wrap()
                        .child(heading(format!("{count} selected")).flex_shrink_0())
                        .child(label(format!("{} on disk", human_size(bytes))).flex_shrink_0())
                        .child(
                            label(ram_label)
                                .id("inv-sel-ram")
                                .flex_shrink_0()
                                .tooltip(tip(
                                    "Estimated memory of the selected running process trees",
                                )),
                        )
                        .child(link("inv-sel-clear", "Clear").flex_shrink_0().on_click(
                            cx.listener(|d, _, _, cx| {
                                d.inventory_edit(cx, |e| e.model.sel.clear())
                            }),
                        )),
                )
                .child(
                    row()
                        .gap_1p5()
                        .flex_wrap()
                        .child(self.transfer_button(
                            "inv-f-copy",
                            TransferKind::Copy,
                            on,
                            paths.clone(),
                            true,
                            cx,
                        ))
                        .child(self.transfer_button(
                            "inv-f-move",
                            TransferKind::Move,
                            on,
                            paths,
                            true,
                            cx,
                        ))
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
                                    d.inventory_do(SessionsAction::Stop(live.clone()), cx)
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
                                        d.inventory_do(SessionsAction::Delete(delete.clone()), cx)
                                    }))
                                }),
                        ),
                ),
        )
    }
}

fn pending_usage(view: &HubView<'_>) -> Option<Div> {
    let pending = view.model.pending_stats();
    (pending > 0)
        .then(|| label(format!("· Reading usage ({pending} left)")).text_size(rems(11.5 / 14.)))
}

fn bulk_bar() -> Div {
    row()
        .self_center()
        .max_w_full()
        .flex_shrink_0()
        .flex_wrap()
        .justify_center()
        .gap_2()
        .px_3()
        .py_2()
        .rounded_xl()
        .border_1()
        .border_color(rgb(HOT))
        .bg(rgb(SELECT))
        .shadow_lg()
}

fn detail_card() -> Div {
    column()
        .flex_shrink_0()
        .gap_2()
        .p_2()
        .border_1()
        .border_color(rgb(LINE))
        .rounded_lg()
        .bg(rgb(PANEL))
}

fn preview_metric(key: &str, value: impl Into<SharedString>) -> Div {
    column()
        .min_w_0()
        .flex_1()
        .gap_0p5()
        .child(caption(key))
        .child(
            div()
                .text_size(rems(12.5 / 14.))
                .text_color(rgb(INK))
                .child(value.into()),
        )
}

fn preview_section(id: &'static str, title: &'static str, open: bool) -> Stateful<Div> {
    crate::chrome::section_header(id)
        .px_1()
        .py_0()
        .child(caption(title))
        .child(div().flex_1())
        .child(
            icon(if open {
                ic::CHEVRON_DOWN
            } else {
                ic::CHEVRON_RIGHT
            })
            .text_size(rems(1.)),
        )
}

/// Wrapping row of buttons.
fn row_wrap() -> Div {
    row().flex_wrap().gap(px(6.)).flex_shrink_0()
}

fn primary_status(sess: &Row, failed: bool) -> Option<(&'static str, u32)> {
    if failed {
        return Some(("Failed", DANGER));
    }
    let badge = sess.badges.iter().min_by_key(|b| match b {
        Badge::Error | Badge::Aborted => 0,
        Badge::Busy => 1,
        Badge::Running => 2,
        Badge::FolderMissing => 3,
        Badge::InTab => 4,
        Badge::Stub | Badge::Fork(_) => 5,
        Badge::Bookmarked => 6,
    })?;
    Some((badge.short(), badge_color(badge)))
}

fn session_row_tip(sess: &Row, error: Option<&str>) -> String {
    let mut text = format!(
        "{}\n{}\n{}",
        sess.label(),
        sess.entry.cwd.display(),
        sess.cells.model
    );
    for badge in &sess.badges {
        let _ = write!(text, "\n{}", badge.text());
    }
    if let Some(error) = error {
        let _ = write!(text, "\n{error}");
    }
    text
}

/// A section title of the details pane.
pub(super) fn section(text: &str) -> Div {
    div().pt_1().child(caption(text))
}

/// A small icon button with a hover hint.
pub(super) fn small_button(id: &'static str, glyph: &'static str, hint: &str) -> Stateful<Div> {
    (if glyph == ic::X {
        crate::chrome::danger_button(id)
    } else {
        button(id)
    })
    .size(px(24.))
    .p_0()
    .justify_center()
    .flex_shrink_0()
    .tooltip(tip(hint))
    .child(icon(glyph).text_size(rems(1.)))
}

/// A list row's frame: hover pops the outline, the detail row and checked rows are tinted.
pub(super) fn row_base(id: impl Into<ElementId>, selected: bool, active: bool) -> Stateful<Div> {
    row()
        .id(id)
        .group("inv-row")
        .h(rems(ROW_H / 14.))
        .flex_shrink_0()
        .gap_0()
        .rounded_md()
        .border_1()
        .border_color(rgb(PANE_EDGE))
        .when(active, crate::chrome::chosen_row)
        .when(selected && !active, |d| d.bg(rgb(0x182f4a)))
        .cursor_pointer()
        .hover(crate::chrome::lift)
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
        .border_color(rgb(PANE_EDGE))
        .when(on, crate::chrome::chosen_row)
        .hover(crate::chrome::lift)
        .child(
            icon(glyph)
                .text_size(rems(15. / 14.))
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
                        .text_size(rems(13. / 14.))
                        .text_color(rgb(ink))
                        .child(name.to_owned()),
                )
                .child(
                    label(format!("{count} · {}", human_size(bytes))).text_size(rems(11.5 / 14.)),
                ),
        )
}
