//! The omp settings catalog and the compatibility and health report, drawn natively over the
//! window. The models, writes and checks are the desktop's own (`desktop::advanced`); this
//! module owns the view-local state: the filter, the open editor, the list scroll and the keys.

mod health;
mod settings;

use crate::{
    Deck,
    chrome::{ink as rgb, *},
    inventory::{action_button, tip},
    search::Search,
};
use gpui::{prelude::*, *};

#[derive(Default)]
pub(super) struct Advanced {
    collapsed: [bool; 3],
    search: Option<Entity<Search>>,
    edit: Option<settings::Editor>,
    editing_last_frame: bool,
    focus: Option<FocusHandle>,
    /// What Refresh does now: false while a health check runs or the gateway cannot diagnose.
    can_refresh: bool,
    list: Option<ListState>,
    /// Filter changes invalidate the key; catalog loads and project overrides bump the revision.
    index_key: Option<(u64, usize)>,
    items: Vec<settings::Item>,
    hits: Vec<usize>,
    /// The setting whose key was just copied.
    copied: Option<String>,
}

/// Native controls stay reachable by keyboard.
fn focusable(b: Stateful<Div>) -> Stateful<Div> {
    b.role(Role::Button)
        .tab_index(0)
        .focus_visible(|s| s.border_color(rgb(BLUE)))
}

impl Deck {
    /// Esc: cancels the open editor, else clears the filter, else closes.
    pub(super) fn close_advanced(&mut self, cx: &mut Context<Self>) {
        if !self.dismiss_advanced(cx) {
            self.leave_advanced(cx);
        }
    }

    /// Cancels the open editor or clears the filter; false when there was neither.
    fn dismiss_advanced(&mut self, cx: &mut Context<Self>) -> bool {
        if self.advanced.edit.take().is_some() {
            cx.notify();
            return true;
        }
        if let Some(s) = &self.advanced.search
            && !s.read(cx).value().is_empty()
        {
            s.update(cx, |s, cx| s.clear(cx));
            return true;
        }
        false
    }

    fn leave_advanced(&mut self, cx: &mut Context<Self>) {
        self.desktop.close_advanced();
        self.advanced = Default::default();
        self.request_focus = true;
        cx.notify();
    }

    fn refresh_advanced(&mut self, health: bool, cx: &mut Context<Self>) {
        if health {
            if self.advanced.can_refresh {
                self.desktop.refresh_health();
            }
        } else {
            self.desktop.load_settings(true);
        }
        cx.notify();
    }

    pub(super) fn advanced_key(
        &mut self,
        e: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let k = &e.keystroke;
        let m = k.modifiers;
        let primary = m.control || m.platform;
        let plain = !m.control && !m.alt && !m.platform && !m.shift;
        let health = self.desktop.advanced_page() == Some(usize::MAX);
        match k.key.as_str() {
            "escape" => self.close_advanced(cx),
            "tab" if !m.control && !m.alt && !m.platform => {
                if m.shift {
                    w.focus_prev(cx);
                } else {
                    w.focus_next(cx);
                }
            }
            "f5" if plain => self.refresh_advanced(health, cx),
            "r" if primary && !m.alt => self.refresh_advanced(health, cx),
            "f" if primary && !health => {
                if let Some(s) = &self.advanced.search {
                    s.update(cx, |s, cx| s.focus(w, cx));
                }
            }
            key @ ("pageup" | "pagedown") if primary && !health => {
                self.step_category(if key == "pagedown" { 1 } else { -1 }, cx);
            }
            key @ ("pageup" | "pagedown") if plain && !health && self.advanced.edit.is_none() => {
                let Some(list) = &self.advanced.list else {
                    return;
                };
                let page = list.viewport_bounds().size.height * 0.85;
                list.scroll_by(if key == "pagedown" { page } else { -page });
                cx.notify();
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    pub(super) fn advanced_panel(
        &mut self,
        index: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let health = index == usize::MAX;
        let report = health.then(|| self.desktop.diagnostics());
        let refreshing = report
            .as_ref()
            .map_or_else(|| self.desktop.catalog_state().1, |r| r.pending);
        let enabled = report.as_ref().map_or(!refreshing, |r| r.can_refresh);
        self.advanced.can_refresh = enabled;
        let focus = self
            .advanced
            .focus
            .get_or_insert_with(|| {
                let f = cx.focus_handle();
                f.focus(w, cx);
                f
            })
            .clone();
        let width = (w.viewport_size().width * 0.94).min(if health { px(920.) } else { px(1280.) });
        let padding = if width >= px(540.) { px(16.) } else { px(10.) };
        let compact = width < px(760.);
        let (subtitle, body) = match report {
            Some(report) => (
                "Versions, session host, live control and the mobile link".to_owned(),
                self.health_body(report, cx).into_any_element(),
            ),
            None => self.settings_body(index, compact, w, cx),
        };
        // A removed inline field cannot keep the keyboard focus. Return it to the filter.
        if self.advanced.editing_last_frame
            && self.advanced.edit.is_none()
            && let Some(search) = &self.advanced.search
        {
            search.update(cx, |s, cx| s.focus(w, cx));
        }
        self.advanced.editing_last_frame = self.advanced.edit.is_some();
        let header = row()
            .flex_shrink_0()
            .flex_wrap()
            .gap_3()
            .pb_3()
            .border_b_1()
            .border_color(rgb(LINE))
            .child(
                row().bg(rgb(SELECT)).rounded_lg().p_2().child(
                    icon(if health { "\u{e038}" } else { "\u{e154}" })
                        .text_color(rgb(BLUE))
                        .text_size(px(17.)),
                ),
            )
            .child(
                column()
                    .flex_1()
                    .min_w(px(160.))
                    .gap_1()
                    .child(
                        heading(if health {
                            "Compatibility and health"
                        } else {
                            "omp settings"
                        })
                        .text_size(rems(1.15)),
                    )
                    .child(label(subtitle).truncate()),
            )
            .child({
                let button = action_button(
                    "refresh-advanced",
                    "\u{e145}",
                    if refreshing { "Checking…" } else { "Refresh" },
                    enabled,
                    false,
                )
                .tooltip(tip("Refresh (F5)"));
                if enabled {
                    focusable(button).on_click(cx.listener(move |d, _, _, cx| {
                        d.refresh_advanced(health, cx);
                    }))
                } else {
                    button
                }
            })
            .child(
                focusable(action_button(
                    "close-advanced",
                    "\u{e1b2}",
                    "Close",
                    true,
                    false,
                ))
                .tooltip(tip("Close (Esc)"))
                .on_click(cx.listener(|d, _, _, cx| d.leave_advanced(cx))),
            );
        let card = panel()
            .id("advanced-dialog")
            .w(width)
            .h(relative(0.9))
            .shadow_lg()
            .p(padding)
            .gap_3()
            .occlude()
            .track_focus(&focus)
            .tab_group()
            .tab_stop(false)
            .child(header)
            .child(body);
        div()
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .id("advanced-scrim")
                    .absolute()
                    .inset_0()
                    .bg(rgba(0x030714bb))
                    // A stray click cancels an open editor before it closes the window.
                    .on_click(cx.listener(|d, _, _, cx| {
                        if d.advanced.edit.is_some() {
                            d.dismiss_advanced(cx);
                        } else {
                            d.leave_advanced(cx);
                        }
                    })),
            )
            .child(card)
    }
}
