use super::{
    PageKey, UsageUi, button, group,
    reports::{badge, disclosure},
};
use crate::{
    Deck,
    chrome::{ink as rgb, *},
};
use deck_core::usage::{Date, DayTotals, Heatmap};
use desktop::usage::Usage;
use gpui::{prelude::*, *};
use std::{cell::Cell, rc::Rc};

const DAY_W: f32 = 30.;
const MONTH_H: f32 = 19.;
const MIN_STEP: f32 = 10.;
const GAP: f32 = 2.;
const WEEKDAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

#[derive(Default)]
pub(super) struct CalendarUi {
    focus: Option<FocusHandle>,
    scroll: Option<ScrollHandle>,
    picked: Option<Date>,
    hover: Option<(usize, Point<Pixels>)>,
}

impl CalendarUi {
    pub(super) fn clear_hover(&mut self) {
        self.hover = None;
    }
}

#[derive(Clone, Copy)]
struct Grid {
    step: f32,
    weeks: usize,
    last: usize,
}

impl Grid {
    fn new(width: Pixels, hm: &Heatmap) -> Self {
        Self {
            step: ((f32::from(width) - DAY_W) / hm.weeks as f32).clamp(MIN_STEP, 17.),
            weeks: hm.weeks,
            last: (hm.today.days() - hm.start.days()) as usize,
        }
    }

    fn width(self) -> Pixels {
        px(DAY_W + self.step * self.weeks as f32)
    }

    fn height(self) -> Pixels {
        px(MONTH_H + self.step * 7.)
    }

    fn cell(self, day: usize) -> Bounds<Pixels> {
        Bounds::new(
            point(
                px(DAY_W + self.step * (day / 7) as f32),
                px(MONTH_H + self.step * (day % 7) as f32),
            ),
            size(px(self.step - GAP), px(self.step - GAP)),
        )
    }

    fn day_at(self, p: Point<Pixels>, origin: Point<Pixels>) -> Option<usize> {
        let x = f32::from(p.x - origin.x) - DAY_W;
        let y = f32::from(p.y - origin.y) - MONTH_H;
        if x < 0. || y < 0. || x >= self.step * self.weeks as f32 || y >= self.step * 7. {
            return None;
        }
        let day = 7 * (x / self.step) as usize + (y / self.step) as usize;
        (day <= self.last && x % self.step < self.step - GAP && y % self.step < self.step - GAP)
            .then_some(day)
    }
}

fn level_color(level: u8) -> Hsla {
    if level == 0 {
        rgb(LINE).into()
    } else {
        rgb(TEAL)
            .alpha(match level {
                1 => 0.29,
                2 => 0.49,
                3 => 0.71,
                _ => 1.,
            })
            .into()
    }
}

fn date_label(date: Date) -> String {
    format!(
        "{}, {} {}, {}",
        WEEKDAYS[date.weekday_mon0() as usize],
        MONTHS[date.month as usize - 1],
        date.day,
        date.year
    )
}

fn digits(n: u64) -> String {
    use std::fmt::Write as _;
    if n < 1000 {
        return n.to_string();
    }
    fn append(out: &mut String, n: u64) {
        if n < 1000 {
            let _ = write!(out, "{n}");
        } else {
            append(out, n / 1000);
            let _ = write!(out, ",{0:03}", n % 1000);
        }
    }
    let mut out = String::new();
    append(&mut out, n);
    out
}

fn day_label(date: Date, totals: DayTotals) -> Div {
    let day = heading(date_label(date));
    row().gap_2().flex_wrap().child(day).when(
        totals.requests == 0 && totals.cost <= 0. && totals.tokens == 0,
        |r| r.child(badge("No activity", MUTED)),
    )
}

fn day_values(totals: DayTotals) -> Div {
    let mut values = row().flex_wrap().gap_2();
    if totals.requests != 0 || totals.cost > 0. || totals.tokens != 0 {
        for (key, value, tone) in [
            ("Cost", deck_service::statusfmt::fmt_cost(totals.cost), GOLD),
            ("Requests", digits(totals.requests), BLUE),
            ("Tokens", digits(totals.tokens), TEAL),
        ] {
            values = values.child(row().gap_1().child(label(key)).child(badge(value, tone)));
        }
    }
    values
}

fn totals(hm: &Heatmap, day: usize) -> DayTotals {
    hm.totals[day % 7][day / 7]
}

pub(super) fn activity(
    usage: &Usage,
    ui: &mut UsageUi,
    width: Pixels,
    cx: &Context<Deck>,
) -> Stateful<Div> {
    let a = usage.activity();
    let measure = match a.filter(|a| !a.empty) {
        Some(a) if a.heatmap.by_cost => "By cost",
        Some(_) => "By requests",
        None => "Past year",
    };
    let (header, folded) = disclosure(
        ui,
        PageKey::Activity,
        "activity".into(),
        "Activity",
        badge(measure, BLUE),
        cx,
    );
    let mut tile = group().id("usage-activity").child(header);
    if folded {
        return tile;
    }
    if let Some(err) = usage.activity_error() {
        tile = tile.child(label(format!("Could not read activity: {err}")).text_color(rgb(GOLD)));
    }
    let Some(a) = a else {
        return tile.child(label(if usage.activity_loading() {
            "Reading local activity…"
        } else {
            "Activity data is unavailable."
        }));
    };
    if a.empty {
        return tile.child(label(
            "No activity yet. omp records requests locally as you work.",
        ));
    }

    let hm = &a.heatmap;
    let available = width - px(28.);
    let grid = Grid::new(available, hm);
    let overflow = (grid.width() - available).max(px(0.));
    let scroll = ui
        .calendar
        .scroll
        .get_or_insert_with(|| {
            let scroll = ScrollHandle::new();
            scroll.set_offset(point(-overflow, px(0.)));
            scroll
        })
        .clone();
    let focus = ui
        .calendar
        .focus
        .get_or_insert_with(|| cx.focus_handle())
        .clone();
    let origin = Rc::new(Cell::new(point(px(0.), px(0.))));
    let picked = ui.calendar.picked.and_then(|d| {
        usize::try_from(d.days() - hm.start.days())
            .ok()
            .filter(|&n| n <= grid.last)
    });
    let hovered = ui.calendar.hover.filter(|(day, _)| *day <= grid.last);
    let snapshot = a.clone();
    let origin_for_canvas = origin.clone();
    let art = canvas(
        move |bounds, _, _| origin_for_canvas.set(bounds.origin),
        move |bounds, (), w, _| {
            let hm = &snapshot.heatmap;
            let clip = w.content_mask().bounds;
            let colors = [0, 1, 2, 3, 4].map(level_color);
            for (row, levels) in hm.cells.iter().enumerate() {
                for (week, level) in levels.iter().copied().enumerate() {
                    let Some(level) = level else {
                        continue;
                    };
                    let day = 7 * week + row;
                    let mut cell = grid.cell(day);
                    cell.origin += bounds.origin;
                    if !cell.intersects(&clip) {
                        continue;
                    }
                    let active = hovered.is_some_and(|(n, _)| n == day) || picked == Some(day);
                    let outline = if active {
                        rgb(INK).into()
                    } else {
                        transparent_black()
                    };
                    w.paint_quad(quad(
                        cell,
                        px(2.),
                        colors[usize::from(level)],
                        if active { px(1.) } else { px(0.) },
                        outline,
                        BorderStyle::default(),
                    ));
                }
            }
        },
    )
    .absolute()
    .inset_0();
    let mut last_label_x = f32::NEG_INFINITY;
    let month_labels = hm
        .month_labels
        .iter()
        .enumerate()
        .filter_map(|(week, month)| {
            let month = (*month)?;
            let x = DAY_W + week as f32 * grid.step;
            if x - last_label_x < 27. {
                return None;
            }
            last_label_x = x;
            Some(
                label(month)
                    .absolute()
                    .left(px(x))
                    .top(px(0.))
                    .text_size(rems(0.72)),
            )
        });
    let graph = div()
        .relative()
        .w(grid.width())
        .h(grid.height())
        .flex_shrink_0()
        .child(art)
        .children(month_labels)
        .children(WEEKDAYS.into_iter().enumerate().map(|(i, day)| {
            label(day)
                .absolute()
                .left(px(0.))
                .top(px(MONTH_H + i as f32 * grid.step))
                .h(px(grid.step - GAP))
                .flex()
                .items_center()
                .text_size(rems(0.66))
        }));
    let start = hm.start;
    let mut scroller = div()
        .id("activity-grid")
        .w_full()
        .flex_shrink_0()
        .track_focus(&focus)
        .tab_index(0)
        .map(crate::scrollbar::horizontal)
        .restrict_scroll_to_axis()
        .track_scroll(&scroll)
        .rounded_md()
        .border_1()
        .border_color(transparent_black())
        .focus_visible(|s| s.border_color(rgb(BLUE)))
        .aria_label(if let Some(day) = picked {
            let t = totals(hm, day);
            format!("Activity calendar. {}: {} requests, {} tokens, {} cost. Use arrow keys to inspect dates.", date_label(start.add_days(day as i64)), digits(t.requests), digits(t.tokens), deck_service::statusfmt::fmt_cost(t.cost))
        } else {
            "Activity calendar. Use arrow keys to inspect dates.".to_owned()
        })
        .on_mouse_move({
            let origin = origin.clone();
            cx.listener(move |d, e: &MouseMoveEvent, _, cx| {
                let at = origin.get();
                let day = grid.day_at(e.position, at);
                if d.usage.calendar.hover.map(|(day, _)| day) != day {
                    d.usage.calendar.hover = day.map(|i| {
                        let cell = grid.cell(i);
                        (i, point(at.x + cell.left(), at.y + cell.bottom() + px(5.)))
                    });
                    cx.notify();
                }
            })
        })
        .on_hover(cx.listener(|d, inside: &bool, _, cx| {
            if !*inside && d.usage.calendar.hover.take().is_some() { cx.notify(); }
        }))
        .on_scroll(cx.listener(|d, _, _, cx| {
            if d.usage.calendar.hover.take().is_some() { cx.notify(); }
        }))
        .on_click(cx.listener(move |d, click: &ClickEvent, _, cx| {
            if !matches!(click, ClickEvent::Keyboard(_))
                && let Some(day) = grid.day_at(click.position(), origin.get())
            {
                d.usage.calendar.picked = Some(start.add_days(day as i64));
                d.usage.calendar.clear_hover();
                cx.notify();
            }
        }))
        .on_key_down({
            let scroll = scroll.clone();
            cx.listener(move |d, e: &KeyDownEvent, _, cx| {
                if e.keystroke.modifiers.modified() { return; }
                let date = d.usage.calendar.picked.unwrap_or(start.add_days(grid.last as i64));
                let day = date.days() - start.days();
                let next = match e.keystroke.key.as_str() {
                    "left" => day - 7,
                    "right" => day + 7,
                    "up" => day - 1,
                    "down" => day + 1,
                    "home" => 0,
                    "end" => grid.last as i64,
                    _ => return,
                }.clamp(0, grid.last as i64) as usize;
                let cell = grid.cell(next);
                let view = scroll.bounds().size.width;
                let x = scroll.offset().x;
                if x + cell.left() < px(0.) {
                    scroll.set_offset(point(-cell.left(), px(0.)));
                } else if x + cell.right() > view {
                    scroll.set_offset(point(view - cell.right(), px(0.)));
                }
                d.usage.calendar.hover = None;
                d.usage.calendar.picked = Some(start.add_days(next as i64));
                cx.stop_propagation();
                cx.notify();
            })
        })
        .child(graph);
    if let Some((day, at)) = hovered {
        let date = start.add_days(day as i64);
        let t = totals(hm, day);
        let popup = panel()
            .max_w(px(360.))
            .px_3()
            .py_2()
            .gap_2()
            .shadow_lg()
            .child(
                div()
                    .pb_1()
                    .border_b_1()
                    .border_color(rgb(LINE))
                    .child(day_label(date, t)),
            )
            .when(t.requests != 0 || t.cost > 0. || t.tokens != 0, |p| {
                p.child(day_values(t))
            });
        scroller = scroller.child(
            deferred(
                anchored()
                    .position(at)
                    .snap_to_window_with_margin(px(8.))
                    .child(popup),
            )
            .with_priority(2),
        );
    }
    tile = tile
        .child(
            row()
                .flex_wrap()
                .justify_between()
                .child(label(format!(
                    "{} weeks · {} active {} · longest streak: {} {}",
                    hm.weeks,
                    hm.active_days,
                    if hm.active_days == 1 { "day" } else { "days" },
                    hm.longest_streak,
                    if hm.longest_streak == 1 {
                        "day"
                    } else {
                        "days"
                    }
                )))
                .when(overflow > px(0.), |r| {
                    r.child(
                        row()
                            .gap_1()
                            .child(scroll_button(&scroll, "Earlier", 1., cx))
                            .child(scroll_button(&scroll, "Later", -1., cx)),
                    )
                }),
        )
        .child(scroller)
        .child(
            row()
                .flex_wrap()
                .justify_between()
                .child(label("Select a day or use the arrow keys to inspect it."))
                .child(
                    row()
                        .gap_1()
                        .child(label("Less"))
                        .children(
                            (0..=4).map(|n| div().size(px(10.)).rounded_sm().bg(level_color(n))),
                        )
                        .child(label("More")),
                ),
        );
    if let Some(day) = picked {
        let date = start.add_days(day as i64);
        let t = totals(hm, day);
        tile = tile.child(
            column()
                .p_2()
                .gap_1()
                .rounded_md()
                .bg(rgb(PANEL))
                .child(day_label(date, t))
                .child(day_values(t)),
        );
    }
    tile
}

fn scroll_button(
    scroll: &ScrollHandle,
    name: &'static str,
    direction: f32,
    cx: &Context<Deck>,
) -> Stateful<Div> {
    let scroll = scroll.clone();
    button(name)
        .child(name)
        .on_click(cx.listener(move |_, _, _, cx| {
            let delta = scroll.bounds().size.width * 0.7 * direction;
            let x = (scroll.offset().x + delta).clamp(-scroll.max_offset().x, px(0.));
            scroll.set_offset(point(x, px(0.)));
            cx.notify();
        }))
}

pub(super) fn sparkline(daily: &[f64]) -> impl IntoElement {
    // The shared activity view always supplies the last 30 days, including quiet days.
    let peak = daily.iter().copied().fold(0., f64::max);
    let mut series = [0.; 30];
    if peak > 0. {
        for (out, value) in series.iter_mut().zip(daily) {
            *out = (*value / peak) as f32;
        }
    }
    canvas(
        |_, _, _| (),
        move |bounds, (), w, _| {
            let mut stroke = PathBuilder::stroke(px(1.5));
            for (i, &value) in series.iter().enumerate() {
                let p = point(
                    bounds.left() + bounds.size.width * (i as f32 / 29.),
                    bounds.bottom() - px(1.) - (bounds.size.height - px(2.)) * value,
                );
                if i == 0 {
                    stroke.move_to(p);
                } else {
                    stroke.line_to(p);
                }
            }
            if let Ok(path) = stroke.build() {
                w.paint_path(path, rgb(TEAL));
            }
        },
    )
    .w_full()
    .h(px(16.))
}
