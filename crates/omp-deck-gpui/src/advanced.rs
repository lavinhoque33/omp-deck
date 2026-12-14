//! Native omp catalog and Health content for the Configuration Studio.

mod health;
mod settings;

use crate::{
    Deck,
    chrome::{ink as rgb, *},
    inventory::{action_button, tip},
    search::Search,
};
use gpui::{prelude::*, *};
use std::collections::HashSet;

#[derive(Default)]
pub(super) struct Advanced {
    collapsed: [bool; 3],
    folded_settings: HashSet<(usize, Option<usize>)>,
    search: Option<Entity<Search>>,
    requested: Option<String>,
    edit: Option<settings::Editor>,
    editing_last_frame: bool,
    can_refresh: bool,
    list: Option<ListState>,
    index_key: Option<(u64, usize, Option<u64>, bool)>,
    items: Vec<settings::Item>,
    hits: Vec<usize>,
    copied: Option<String>,
    project_scope: bool,
}

/// Native controls stay reachable by keyboard.
fn focusable(b: Stateful<Div>) -> Stateful<Div> {
    b.role(Role::Button)
        .tab_index(0)
        .focus_visible(|s| s.border_color(rgb(BLUE)))
}

impl Deck {
    pub(super) fn find_catalog_setting(&mut self, key: &str, cx: &mut Context<Self>) {
        if let Some((tab, row)) = self.desktop.settings_catalog().0.and_then(|m| {
            m.tabs.iter().enumerate().find_map(|(tab, group)| {
                group
                    .rows
                    .iter()
                    .find(|r| r.setting.key == key)
                    .map(|r| (tab, r))
            })
        }) {
            self.advanced.project_scope =
                row.hidden() || (row.overridden_by.is_some() && !row.setting.is_modified());
            self.advanced.folded_settings.remove(&(tab, None));
        }
        if let Some(search) = &self.advanced.search {
            search.update(cx, |s, cx| s.populate(key, cx));
        } else {
            self.advanced.requested = Some(key.to_owned());
        }
        self.advanced.index_key = None;
        cx.notify();
    }

    pub(super) fn catalog_page_left(&mut self) {
        self.advanced.search = None;
        self.advanced.requested = None;
        self.advanced.index_key = None;
    }

    pub(super) fn advanced_editor_open(&self) -> bool {
        self.advanced.edit.is_some()
    }

    pub(super) fn dismiss_advanced_editor(&mut self, cx: &mut Context<Self>) -> bool {
        let had_editor = self.advanced.edit.take().is_some();
        if had_editor {
            cx.notify();
        }
        had_editor
    }

    pub(super) fn clear_catalog_search(&self, cx: &mut Context<Self>) -> bool {
        if self
            .desktop
            .advanced_page()
            .is_some_and(|i| i != usize::MAX)
            && let Some(s) = &self.advanced.search
            && !s.read(cx).value().is_empty()
        {
            s.update(cx, |s, cx| s.clear(cx));
            return true;
        }
        false
    }

    fn leave_advanced(&mut self, cx: &mut Context<Self>) {
        self.close_preferences(cx);
    }

    fn refresh_advanced(&mut self, health: bool, cx: &mut Context<Self>) {
        if self.advanced_editor_open() {
            return;
        }
        if health {
            if self.advanced.can_refresh {
                self.desktop.refresh_health();
            }
        } else {
            self.desktop.load_settings(true);
        }
        cx.notify();
    }

    pub(super) fn advanced_studio_key(
        &mut self,
        e: &KeyDownEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let k = &e.keystroke;
        let m = k.modifiers;
        let primary = m.control || m.platform;
        let plain = !primary && !m.alt && !m.shift;
        let health = self.desktop.advanced_page() == Some(usize::MAX);
        if self.advanced_editor_open() {
            return;
        }
        match k.key.as_str() {
            "f5" if plain => self.refresh_advanced(health, cx),
            "r" if primary && !m.alt => self.refresh_advanced(health, cx),
            key @ ("pageup" | "pagedown") if primary && !health => {
                self.step_category(if key == "pagedown" { 1 } else { -1 }, cx);
            }
            key @ ("pageup" | "pagedown") if plain && !health => {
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

    pub(super) fn advanced_studio_body(
        &mut self,
        index: usize,
        width: Pixels,
        modified: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let health = index == usize::MAX;
        let report = health.then(|| self.desktop.diagnostics());
        let refreshing = report
            .as_ref()
            .map_or_else(|| self.desktop.catalog_state().1, |r| r.pending);
        let (subtitle, body) = match report {
            Some(report) => {
                self.advanced.can_refresh = report.can_refresh;
                (
                    "Checks do not change installed components".to_owned(),
                    self.health_body(report, cx).into_any_element(),
                )
            }
            None => self.settings_body(index, width < px(770.), modified, w, cx),
        };
        if self.advanced.editing_last_frame
            && self.advanced.edit.is_none()
            && let Some(search) = &self.advanced.search
        {
            search.update(cx, |s, cx| s.focus(w, cx));
        }
        self.advanced.editing_last_frame = self.advanced.edit.is_some();
        let enabled = if health {
            self.advanced.can_refresh
        } else {
            !refreshing && !self.advanced_editor_open()
        };
        let refresh = action_button(
            "studio-advanced-refresh",
            "\u{e145}",
            if refreshing { "Checking…" } else { "Refresh" },
            enabled,
            false,
        )
        .tooltip(tip("Refresh (F5)"));
        let refresh = if enabled {
            focusable(refresh)
                .on_click(cx.listener(move |d, _, _, cx| d.refresh_advanced(health, cx)))
        } else {
            refresh
        };
        column()
            .flex_1()
            .min_h_0()
            .gap_2()
            .child(
                row()
                    .flex_shrink_0()
                    .gap_2()
                    .child(label(subtitle).flex_1().min_w_0().truncate())
                    .child(refresh),
            )
            .child(body)
            .into_any_element()
    }
}
