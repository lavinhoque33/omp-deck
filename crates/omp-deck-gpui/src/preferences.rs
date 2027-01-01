//! The Configuration Studio owns one navigation, search and keyboard shell. The existing app,
//! omp catalog, diagnostics and extensions models still own their respective writes and drafts.

mod catalog;
mod memory;
mod reset;
mod rows;
pub(super) mod widgets;

use super::{
    Deck,
    chrome::*,
    phone::Tab as MobileTab,
    search::{Changed, Search},
};
use crate::{chrome::ink as rgb, inventory::tip};
use catalog::{ITEMS, Id, Section, applies};
use deck_core::config::AppConfig;
use desktop::{PreferenceChange, PreferencePage, PreferenceStatus, extensions::Page};
use gpui::{prelude::*, *};
use std::{collections::HashSet, time::Duration};
use widgets::{action, card_header};

/// App scale re-lays out the app and would move the control during repeated clicks.
const SCALE_DEBOUNCE: Duration = Duration::from_millis(350);

pub(super) struct Preferences {
    search: Entity<Search>,
    section: Section,
    backup_return: Option<PreferencePage>,
    collapsed: HashSet<&'static str>,
    output_tab: bool,
    scale: Option<f32>,
    _commit: Option<Task<()>>,
    focus: FocusHandle,
    focus_search: bool,
    scroll: ScrollHandle,
    drawer: bool,
    modified: bool,
    renewal: Result<bool, String>,
}

struct Env<'a> {
    cfg: &'a AppConfig,
    status: PreferenceStatus<'a>,
    renewal: Option<&'a Result<bool, String>>,
    scale: f32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Destination {
    Desktop(Section),
    Omp,
    Agents,
    Plugins,
    Advisor,
    Health,
    Backup,
    Sync,
}

impl Destination {
    fn host_page(self) -> Option<PreferencePage> {
        Some(match self {
            Self::Desktop(_) => return None,
            Self::Omp => PreferencePage::OmpSettings,
            Self::Agents => PreferencePage::Agents,
            Self::Plugins => PreferencePage::Plugins,
            Self::Advisor => PreferencePage::Advisor,
            Self::Health => PreferencePage::Health,
            Self::Backup => PreferencePage::Backup,
            Self::Sync => PreferencePage::Sync,
        })
    }

    const RUNTIME: [Self; 4] = [Self::Omp, Self::Agents, Self::Plugins, Self::Advisor];
    const MAINTENANCE: [Self; 3] = [Self::Health, Self::Backup, Self::Sync];

    fn title(self) -> &'static str {
        match self {
            Self::Desktop(s) => s.title(),
            Self::Omp => "omp catalog",
            Self::Agents => "Agents",
            Self::Plugins => "Plugins",
            Self::Advisor => "Advisor",
            Self::Health => "Health",
            Self::Backup => "Backup",
            Self::Sync => "Project sync",
        }
    }

    fn subtitle(self) -> &'static str {
        match self {
            Self::Desktop(s) => s.blurb(),
            Self::Omp => "Models, context, providers, tools and the settings omp exposes",
            Self::Agents => "Global and project agent definitions, models and system instructions",
            Self::Plugins => "Installed extensions, features and configuration",
            Self::Advisor => "Global and project watchdog documents",
            Self::Health => {
                "Runtime compatibility, session host and controls, relay and device diagnostics"
            }
            Self::Backup => "Back up and restore your configuration and sessions",
            Self::Sync => "Manage project folders on your backup destination",
        }
    }

    fn glyph(self) -> &'static str {
        match self {
            Self::Desktop(s) => s.glyph(),
            Self::Omp => "\u{e154}",
            Self::Agents => "\u{e425}",
            Self::Plugins => "\u{e128}",
            Self::Advisor => "\u{e3c6}",
            Self::Health => "\u{e038}",
            Self::Backup => "\u{e0a9}",
            Self::Sync => "\u{e145}",
        }
    }
}

impl Deck {
    pub(super) fn configuration_open(&self) -> bool {
        (self.preferences.is_some()
            || self.desktop.advanced_page().is_some()
            || self.desktop.extensions_open())
            && self.desktop.backups_page().is_none()
    }

    fn ensure_studio(&mut self, cx: &mut Context<Self>) {
        if self.preferences.is_some() {
            return;
        }
        let search = cx.new(|cx| Search::new("Search all configuration…", cx));
        cx.subscribe(&search, |d, _, _: &Changed, cx| {
            if let Some(p) = &mut d.preferences {
                p.scroll.set_offset(point(px(0.), px(0.)));
                p.drawer = false;
            }
            cx.notify();
        })
        .detach();
        self.preferences = Some(Preferences {
            search,
            section: Section::General,
            backup_return: None,
            collapsed: HashSet::new(),
            output_tab: false,
            scale: None,
            _commit: None,
            focus: cx.focus_handle(),
            focus_search: true,
            scroll: ScrollHandle::new(),
            drawer: false,
            modified: false,
            renewal: self.desktop.anthropic_renewal(),
        });
    }

    pub(super) fn open_preferences(&mut self, cx: &mut Context<Self>) {
        self.tools = None;
        self.picker = None;
        self.ensure_studio(cx);
        if let Some(p) = &mut self.preferences {
            p.focus_search = true;
        }
        cx.notify();
    }

    pub(super) fn close_preferences(&mut self, cx: &mut Context<Self>) {
        self.flush_extension_draft(cx);
        self.commit_scale(cx);
        self.preferences = None;
        self.advanced = Default::default();
        self.extensions = Default::default();
        if self.desktop.advanced_page().is_some() || self.desktop.extensions_open() {
            self.desktop.close_advanced();
        }
        self.request_focus = true;
        cx.notify();
    }

    /// Answers the open confirmation. Settings behind it take the keyboard back.
    pub(super) fn answer_confirmation(
        &mut self,
        yes: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.desktop.confirm(yes);
        self.request_focus = true;
        self.focus_configuration(w, cx);
        cx.notify();
    }

    pub(super) fn focus_configuration(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(p) = &self.preferences {
            p.focus.focus(w, cx);
        }
    }

    pub(super) fn preferences_page(&mut self, page: PreferencePage, cx: &mut Context<Self>) {
        match page {
            PreferencePage::General => {
                self.select_destination(Destination::Desktop(Section::General), cx)
            }
            PreferencePage::Notifications => {
                self.select_destination(Destination::Desktop(Section::Notifications), cx)
            }
            PreferencePage::Appearance => {
                self.select_destination(Destination::Desktop(Section::Appearance), cx)
            }
            PreferencePage::AgentTools => {
                self.select_destination(Destination::Desktop(Section::AgentTools), cx)
            }
            page => self.open_full(page, cx),
        }
    }

    fn open_full(&mut self, page: PreferencePage, cx: &mut Context<Self>) {
        let into_studio = match page {
            PreferencePage::Health => Some(Destination::Health),
            PreferencePage::Agents => Some(Destination::Agents),
            PreferencePage::Plugins => Some(Destination::Plugins),
            PreferencePage::Advisor => Some(Destination::Advisor),
            PreferencePage::OmpSettings => Some(Destination::Omp),
            _ => None,
        };
        if let Some(destination) = into_studio {
            self.select_destination(destination, cx);
            return;
        }
        self.close_preferences(cx);
        match page {
            PreferencePage::Updates => self.updates = Some(crate::updates::Center::new(cx)),
            page => self.desktop.open_full_settings(page),
        }
        cx.notify();
    }

    fn destination(&self, p: &Preferences) -> Destination {
        match self.desktop.extensions_page() {
            Some(Page::Agents) => Destination::Agents,
            Some(Page::Plugins) => Destination::Plugins,
            Some(Page::Advisor) => Destination::Advisor,
            None => match self.desktop.advanced_page() {
                Some(usize::MAX) => Destination::Health,
                Some(_) => Destination::Omp,
                None => Destination::Desktop(p.section),
            },
        }
    }

    fn activate_destination(
        &mut self,
        target: Destination,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if target == Destination::Desktop(Section::Mobile) {
            self.open_mobile_access(w, cx);
        } else {
            self.select_destination(target, cx);
        }
    }

    fn select_destination(&mut self, target: Destination, cx: &mut Context<Self>) {
        self.ensure_studio(cx);
        let current = self.destination(self.preferences.as_ref().unwrap());
        if current != target {
            self.commit_scale(cx);
            self.extension_page_left(cx);
            if current == Destination::Omp {
                self.catalog_page_left();
            }
            if let Some(page) = target.host_page() {
                if matches!(target, Destination::Backup | Destination::Sync) {
                    // Backup borrows the host's Settings slot. Keep Studio's own
                    // section, search and scroll position until the modal closes.
                    let p = self.preferences.as_mut().unwrap();
                    p.backup_return = current.host_page();
                    p.drawer = false;
                    p.focus_search = true;
                    self.desktop.open_full_settings(page);
                    cx.notify();
                    return;
                }
                self.desktop.open_full_settings(page);
            } else if let Destination::Desktop(section) = target {
                if self.desktop.advanced_page().is_some() || self.desktop.extensions_open() {
                    self.desktop.close_advanced();
                }
                self.preferences.as_mut().unwrap().section = section;
            }
        }
        let p = self.preferences.as_mut().unwrap();
        p.drawer = false;
        p.scroll.set_offset(point(px(0.), px(0.)));
        p.search.update(cx, |s, cx| s.clear(cx));
        cx.notify();
    }

    fn pref(&mut self, change: PreferenceChange, cx: &mut Context<Self>) {
        if let PreferenceChange::AppScale(scale) = change {
            if let Some(p) = &mut self.preferences {
                p.scale = Some(scale);
                p._commit = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(SCALE_DEBOUNCE).await;
                    let _ = this.update(cx, |deck, cx| deck.commit_scale(cx));
                }));
            }
        } else {
            let renewal = matches!(change, PreferenceChange::AnthropicRenewal(_));
            self.desktop.change_preference(change);
            if renewal && let Some(p) = &mut self.preferences {
                p.renewal = self.desktop.anthropic_renewal();
            }
        }
        cx.notify();
    }

    fn commit_scale(&mut self, cx: &mut Context<Self>) {
        if let Some(p) = &mut self.preferences
            && let Some(scale) = p.scale.take()
        {
            self.desktop
                .change_preference(PreferenceChange::AppScale(scale));
            cx.notify();
        }
    }

    pub(super) fn configuration_key(
        &mut self,
        ev: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(p) = &self.preferences else { return };
        let k = &ev.keystroke;
        let m = k.modifiers;
        let primary = (m.control || m.platform) && !m.shift && !m.alt;
        let search = p.search.clone();
        let searching = !search.read(cx).value().trim().is_empty();
        let drawer = p.drawer;
        let section = p.section;
        let extensions = self.desktop.extensions_open();
        let advanced = self.desktop.advanced_page().is_some();
        let locked = self.configuration_locked();
        match k.key.as_str() {
            "escape" if self.extension_modal_open() && self.dismiss_extension(cx) => {}
            "escape" if extensions && !searching && self.dismiss_extension(cx) => {}
            "escape" if self.advanced_editor_open() => {
                self.dismiss_advanced_editor(cx);
            }
            "escape" if drawer => {
                self.preferences.as_mut().unwrap().drawer = false;
                cx.notify();
            }
            "escape" if searching => {
                search.update(cx, |s, cx| {
                    s.clear(cx);
                    s.focus(w, cx);
                });
            }
            "escape" if advanced && self.clear_catalog_search(cx) => {}
            "escape" => self.close_preferences(cx),
            "," if primary && !locked => self.close_preferences(cx),
            "s" if primary && extensions && !searching => {
                self.save_extension(cx);
                cx.notify();
            }
            "s" if primary && self.advanced_editor_open() => self.save_editor(cx),
            "f" if primary && !locked => search.update(cx, |s, cx| s.focus(w, cx)),
            "tab" if !m.control && !m.alt && !m.platform && !ev.prefer_character_input => {
                if m.shift {
                    w.focus_prev(cx);
                } else {
                    w.focus_next(cx);
                }
            }
            "pageup" | "pagedown" if primary && !locked && !advanced && !extensions => {
                let sections = Section::ALL;
                let mut at = sections.iter().position(|s| *s == section).unwrap_or(0);
                let delta = if k.key == "pageup" {
                    sections.len() - 1
                } else {
                    1
                };
                // Mobile access opens a wizard without changing the Studio section.
                at = (at + delta) % sections.len();
                if sections[at] == Section::Mobile {
                    at = (at + delta) % sections.len();
                }
                self.select_destination(Destination::Desktop(sections[at]), cx);
            }
            _ if advanced && !searching => return self.advanced_studio_key(ev, w, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    fn configuration_locked(&self) -> bool {
        self.advanced_editor_open() || self.extension_modal_open()
    }

    pub(super) fn configuration_panel(&mut self, w: &mut Window, cx: &mut Context<Self>) -> Div {
        self.ensure_studio(cx);
        if let Some(previous) = self.preferences.as_mut().unwrap().backup_return.take() {
            self.desktop.open_full_settings(previous);
        }
        let p = self.preferences.as_ref().unwrap();
        let destination = self.destination(p);
        let width = (w.viewport_size().width - px(28.)).min(px(1340.));
        let compact = width / w.rem_size() < 64.3;
        let drawer = compact && p.drawer;
        let modified = p.modified;
        let focus = p.focus.clone();
        let search = p.search.clone();
        if self.preferences.as_mut().unwrap().focus_search {
            self.preferences.as_mut().unwrap().focus_search = false;
            search.update(cx, |s, cx| s.focus(w, cx));
        }
        let query = search.read(cx).value().trim().to_owned();
        let searching = !query.is_empty();
        let mut picker = self.handoff_picker(cx);
        let body = if searching {
            self.flush_extension_draft(cx);
            self.desktop.load_settings(false);
            self.pump_configuration_search();
            self.studio_search(&query, modified, cx).into_any_element()
        } else if let Some(index) = self.desktop.advanced_page() {
            self.advanced_studio_body(
                index,
                width - px(if compact { 26. } else { 218. }),
                modified,
                w,
                cx,
            )
        } else if self.desktop.extensions_open() {
            let (body, overlay) = self.extension_studio_body(
                width - px(if compact { 26. } else { 218. }),
                modified,
                w,
                cx,
            );
            picker = overlay;
            body.into_any_element()
        } else {
            let p = self.preferences.as_ref().unwrap();
            let env = self.preference_env();
            self.preference_scroll(self.section_view(p, &env, modified, cx))
                .into_any_element()
        };
        let locked = self.configuration_locked();
        let show_modified = searching
            || matches!(
                destination,
                Destination::Desktop(_)
                    | Destination::Omp
                    | Destination::Agents
                    | Destination::Plugins
                    | Destination::Advisor
            );
        let header = row()
            .flex_shrink_0()
            .gap_2()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(rgb(LINE))
            .bg(rgb(PANEL))
            .when(compact, |r| {
                r.child(
                    action(
                        "studio-drawer",
                        Some("\u{e0a0}"),
                        if drawer { "Hide sections" } else { "Sections" },
                        !locked,
                    )
                    .on_click(cx.listener(move |d, _, _, cx| {
                        if !locked && let Some(p) = &mut d.preferences {
                            p.drawer = !p.drawer;
                            cx.notify();
                        }
                    })),
                )
            })
            .when(!compact, |r| {
                r.child(
                    row()
                        .w(px(185.))
                        .flex_shrink_0()
                        .gap_2()
                        .child(icon("\u{e154}").text_color(rgb(BLUE)))
                        .child(heading("Configuration Studio")),
                )
            })
            .child(div().flex_1().min_w_0().when_else(
                locked,
                |r| {
                    r.child(label(if self.advanced_editor_open() {
                        "Save or cancel the setting to navigate"
                    } else {
                        "Finish or dismiss the dialog to navigate"
                    }))
                },
                |r| r.child(search),
            ))
            .when(show_modified, |r| {
                r.child(
                    widgets::chip(
                        "studio-modified",
                        if compact { "Modified" } else { "Modified only" },
                        modified,
                        !locked,
                    )
                    .tooltip(tip("Show only modified settings and definitions"))
                    .on_click(cx.listener(move |d, _, _, cx| {
                        if !locked && let Some(p) = &mut d.preferences {
                            p.modified = !p.modified;
                            p.scroll.set_offset(point(px(0.), px(0.)));
                            cx.notify();
                        }
                    })),
                )
            })
            .child(
                crate::chrome::icon_button("studio-close", "\u{e1b2}")
                    .role(Role::Button)
                    .tab_index(0)
                    .focus_visible(|s| s.border_color(rgb(INK)))
                    .tooltip(tip("Close (Esc)"))
                    .on_click(cx.listener(|d, _, _, cx| d.studio_close_click(cx))),
            );
        let title = column()
            .flex_shrink_0()
            .gap_1()
            .pb_2()
            .child(
                label(if searching {
                    "CONFIGURATION STUDIO"
                } else {
                    match destination {
                        Destination::Desktop(_) => "OMPDECK SETTINGS",
                        Destination::Health => "MAINTENANCE",
                        _ => "OMP WORKSPACE",
                    }
                })
                .text_size(px(10.))
                .text_color(rgb(BLUE))
                .font_weight(FontWeight::SEMIBOLD),
            )
            .child(
                heading(if searching {
                    "Search results"
                } else {
                    destination.title()
                })
                .text_size(rems(1.3)),
            )
            .child(label(if searching {
                format!("All sections · “{query}”")
            } else {
                destination.subtitle().to_owned()
            }));
        let body = column()
            .relative()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .p_3()
            .child(title)
            .child(body);
        let area = div()
            .relative()
            .flex()
            .flex_1()
            .min_h_0()
            .when(!compact, |r| {
                r.child(self.studio_nav(destination, searching, locked, cx))
            })
            .child(body)
            .when(drawer, |r| {
                r.child(
                    div().absolute().inset_0().occlude().flex().children([
                        self.studio_nav(destination, searching, locked, cx)
                            .into_any_element(),
                        div()
                            .id("studio-drawer-scrim")
                            .flex_1()
                            .bg(rgba(0x03081388))
                            .on_click(cx.listener(|d, _, _, cx| {
                                d.preferences.as_mut().unwrap().drawer = false;
                                cx.notify();
                            }))
                            .into_any_element(),
                    ]),
                )
            });
        div()
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgba(0x030813bb))
            .child(
                panel()
                    .id("configuration-studio")
                    .w(width)
                    .h(relative(0.94))
                    .max_h(px(860.))
                    .relative()
                    .overflow_hidden()
                    .occlude()
                    .shadow_lg()
                    .track_focus(&focus)
                    .tab_group()
                    .tab_stop(false)
                    .child(header)
                    .child(area)
                    .when_some(picker, |p, picker| p.child(picker)),
            )
    }

    fn studio_close_click(&mut self, cx: &mut Context<Self>) {
        if !self.dismiss_extension(cx) && !self.dismiss_advanced_editor(cx) {
            self.close_preferences(cx);
        }
    }

    fn studio_nav(
        &self,
        current: Destination,
        searching: bool,
        locked: bool,
        cx: &Context<Self>,
    ) -> crate::scrollbar::Area {
        column()
            .id("studio-nav")
            .w(px(192.))
            .flex_shrink_0()
            .map(crate::scrollbar::vertical)
            .border_r_1()
            .border_color(rgb(LINE))
            .bg(rgb(PANEL))
            .p_2()
            .gap_2()
            .child(self.nav_group(
                "OmpDeck",
                Section::ALL.map(Destination::Desktop),
                current,
                searching,
                locked,
                cx,
            ))
            .child(self.nav_group(
                "omp workspace",
                Destination::RUNTIME,
                current,
                searching,
                locked,
                cx,
            ))
            .child(self.nav_group(
                "Maintenance",
                Destination::MAINTENANCE,
                current,
                searching,
                locked,
                cx,
            ))
    }

    fn nav_group(
        &self,
        title: &'static str,
        destinations: impl IntoIterator<Item = Destination>,
        current: Destination,
        searching: bool,
        locked: bool,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let mut stack = column()
            .id(SharedString::from(format!("studio-nav-{title}")))
            .role(Role::TabList)
            .flex_shrink_0()
            .gap_1()
            .child(
                label(title)
                    .px_2()
                    .text_size(px(11.))
                    .font_weight(FontWeight::SEMIBOLD),
            );
        for (i, target) in destinations.into_iter().enumerate() {
            let on = target == current && !searching;
            stack = stack.child(
                nav_item(
                    (title, i),
                    on,
                    row()
                        .gap_2()
                        .child(icon(target.glyph()).text_size(px(14.)))
                        .child(target.title()),
                )
                .w_full()
                .when(locked, |b| b.opacity(0.5).cursor_default())
                .on_click(cx.listener(move |d, _, w, cx| {
                    if !locked {
                        d.activate_destination(target, w, cx);
                    }
                })),
            );
        }
        stack
    }

    fn preference_env(&self) -> Env<'_> {
        let cfg = self.desktop.preferences();
        Env {
            cfg,
            status: self.desktop.preference_status(),
            renewal: self.preferences.as_ref().map(|p| &p.renewal),
            scale: self
                .preferences
                .as_ref()
                .and_then(|p| p.scale)
                .unwrap_or(cfg.ui_scale),
        }
    }

    pub(super) fn mobile_preference_rows(&self, tab: MobileTab, cx: &Context<Self>) -> Div {
        let env = self.preference_env();
        column().children(
            ITEMS
                .iter()
                .enumerate()
                .filter(|(_, item)| item.id.mobile_tab() == Some(tab))
                .map(|(i, item)| self.pref_row(i, item, &env, cx)),
        )
    }

    fn preference_scroll(&self, body: Div) -> crate::scrollbar::Area {
        column()
            .id("studio-scroll")
            .map(crate::scrollbar::vertical)
            .track_scroll(&self.preferences.as_ref().unwrap().scroll)
            .flex_1()
            .min_h_0()
            .min_w_0()
            .child(body.flex_shrink_0())
    }

    /// Show one picker when both font settings match. A filter that finds
    /// just one (e.g. "bash" or Modified only) opens that setting directly.
    fn studio_row(
        &self,
        i: usize,
        env: &Env<'_>,
        words: &[&str],
        cx: &Context<Self>,
    ) -> Option<Div> {
        let item = &ITEMS[i];
        if !matches!(item.id, Id::UiFont | Id::ChatOutputFont) {
            return Some(self.pref_row(i, item, env, cx));
        }
        let p = self.preferences.as_ref()?;
        let fonts = ITEMS
            .iter()
            .filter(|it| matches!(it.id, Id::UiFont | Id::ChatOutputFont));
        if !fonts
            .clone()
            .all(|it| it.matches(words) && (!p.modified || reset::change(it.id, env).is_some()))
        {
            return Some(self.pref_row(i, item, env, cx));
        }
        if (item.id == Id::ChatOutputFont) != p.output_tab {
            return None;
        }
        let tabs = row()
            .id("studio-font-tabs")
            .role(Role::TabList)
            .flex_wrap()
            .px_2()
            .border_t_1()
            .border_color(rgb(LINE))
            .children(fonts.map(|it| {
                let output = it.id == Id::ChatOutputFont;
                page_tab(
                    ("studio-font", usize::from(output)),
                    output == p.output_tab,
                    if output { "Chat output" } else { "UI font" },
                )
                .on_click(cx.listener(move |d, _, _, cx| {
                    if let Some(p) = &mut d.preferences {
                        p.output_tab = output;
                        cx.notify();
                    }
                }))
            }));
        Some(column().child(tabs).child(self.pref_row(i, item, env, cx)))
    }

    fn section_view(
        &self,
        p: &Preferences,
        env: &Env<'_>,
        modified: bool,
        cx: &Context<Self>,
    ) -> Div {
        let mut view = column().gap_2();
        let mut group = None;
        let mut card = None;
        for (i, item) in ITEMS.iter().enumerate() {
            if item.section != p.section
                || !applies(item.id, env.cfg)
                || (modified && reset::change(item.id, env).is_none())
            {
                continue;
            }
            if group != Some(item.group) {
                if let Some(c) = card.take() {
                    view = view.child(c);
                }
                group = Some(item.group);
                card = Some(self.studio_card("studio-pref-group", item.group, i, cx));
            }
            if !p.collapsed.contains(item.group) {
                card = card.map(|c| c.children(self.studio_row(i, env, &[], cx)));
            }
        }
        match card {
            Some(c) => view.child(c),
            None => view.child(label("No modified settings in this section.")),
        }
    }

    fn studio_card(
        &self,
        namespace: &'static str,
        title: &'static str,
        index: usize,
        cx: &Context<Self>,
    ) -> Div {
        let open = !self.preferences.as_ref().unwrap().collapsed.contains(title);
        panel().flex_shrink_0().child(
            card_header((namespace, index), title, open)
                .role(Role::Button)
                .tab_index(0)
                .on_click(cx.listener(move |d, _, _, cx| {
                    if let Some(p) = &mut d.preferences
                        && !p.collapsed.remove(title)
                    {
                        p.collapsed.insert(title);
                    }
                    cx.notify();
                })),
        )
    }

    fn studio_search(
        &mut self,
        raw: &str,
        modified: bool,
        cx: &Context<Self>,
    ) -> crate::scrollbar::Area {
        let terms = desktop::advanced::query_terms(raw);
        let agents = self.search_agents(&terms, modified);
        let p = self.preferences.as_ref().unwrap();
        let env = self.preference_env();
        let words: Vec<_> = terms.iter().map(String::as_str).collect();
        let mut view = column().gap_2();
        let mut found = false;
        if !modified {
            let mut links = row().flex_wrap().gap_2().p_2();
            for (i, target) in Section::ALL
                .into_iter()
                .map(Destination::Desktop)
                .chain(Destination::RUNTIME)
                .chain(Destination::MAINTENANCE)
                .enumerate()
            {
                if !matches_text(&terms, &[target.title(), target.subtitle()]) {
                    continue;
                }
                found = true;
                links = links.child(
                    action(
                        ("studio-search-dest", i),
                        Some(target.glyph()),
                        target.title(),
                        true,
                    )
                    .on_click(
                        cx.listener(move |d, _, w, cx| d.activate_destination(target, w, cx)),
                    ),
                );
            }
            if found {
                let card = self.studio_card("studio-search-sections", "Sections", 0, cx);
                view = view.child(if p.collapsed.contains("Sections") {
                    card
                } else {
                    card.child(links)
                });
            }
        }
        for (n, section) in Section::ALL.into_iter().enumerate() {
            let mut card = None;
            let title = section.title();
            for (i, item) in ITEMS.iter().enumerate() {
                if item.section != section
                    || !applies(item.id, env.cfg)
                    || !item.matches(&words)
                    || (modified && reset::change(item.id, &env).is_none())
                {
                    continue;
                }
                let c = card
                    .take()
                    .unwrap_or_else(|| self.studio_card("studio-search-desktop", title, n, cx));
                card = Some(if p.collapsed.contains(title) {
                    c
                } else if let Some(tab) = item.id.mobile_tab() {
                    c.child(self.search_result(
                        ("studio-mobile-hit", i),
                        item.title.to_owned(),
                        format!("Mobile access · {}", tab.title()),
                        cx.listener(move |d, _, w, cx| d.open_mobile_tab(tab, w, cx)),
                    ))
                } else {
                    c.children(self.studio_row(i, &env, &words, cx))
                });
            }
            if section == Section::Mobile && !modified {
                for (tab, keys) in [
                    (
                        MobileTab::Devices,
                        "pairing paired devices scan qr codes phone android relay",
                    ),
                    (MobileTab::Gateway, "mobile access gateway settings"),
                    (
                        MobileTab::Storage,
                        "mobile attachment storage phone uploads delete stored files clean up disk usage",
                    ),
                ] {
                    if matches_text(&terms, &[tab.title(), keys]) {
                        let c = card.take().unwrap_or_else(|| {
                            self.studio_card("studio-search-desktop", title, n, cx)
                        });
                        card = Some(if p.collapsed.contains(title) {
                            c
                        } else {
                            c.child(self.search_result(
                                ("studio-mobile-tab", tab as usize),
                                tab.title().to_owned(),
                                "Mobile access wizard".to_owned(),
                                cx.listener(move |d, _, w, cx| d.open_mobile_tab(tab, w, cx)),
                            ))
                        });
                    }
                }
            }
            if let Some(c) = card {
                found = true;
                view = view.child(c);
            }
        }
        let (catalog, _, error) = self.desktop.settings_catalog();
        if let Some(model) = catalog {
            let mut card = None;
            let mut count = 0usize;
            for tab in &model.tabs {
                for r in &tab.rows {
                    if !r.matches(&terms)
                        || (modified && !r.setting.is_modified() && r.overridden_by.is_none())
                    {
                        continue;
                    }
                    let c = card.take().unwrap_or_else(|| {
                        self.studio_card("studio-search-omp", "omp catalog", 0, cx)
                    });
                    card = Some(if p.collapsed.contains("omp catalog") {
                        c
                    } else {
                        let key = r.setting.key.clone();
                        c.child(self.search_result(
                            ("studio-omp-hit", count),
                            r.label.clone(),
                            key.clone(),
                            cx.listener(move |d, _, _, cx| {
                                d.select_destination(Destination::Omp, cx);
                                d.find_catalog_setting(&key, cx);
                            }),
                        ))
                    });
                    count += 1;
                }
            }
            if let Some(c) = card {
                found = true;
                view = view.child(c);
            }
        } else if self.desktop.catalog_state().1 {
            view = view.child(label("Searching the omp catalog…"));
        } else if error.is_some() {
            view = view.child(
                action(
                    "studio-search-omp-retry",
                    Some("\u{e145}"),
                    "Retry loading the omp catalog",
                    true,
                )
                .on_click(cx.listener(|d, _, _, cx| {
                    d.desktop.load_settings(true);
                    cx.notify();
                })),
            );
        }
        for (group, (destination, hits)) in [
            (Destination::Agents, agents),
            (Destination::Plugins, self.search_plugins(&terms, modified)),
            (Destination::Advisor, self.search_advisors(&terms, modified)),
        ]
        .into_iter()
        .enumerate()
        {
            if hits.is_empty() {
                continue;
            }
            found = true;
            let title = destination.title();
            let mut card = self.studio_card("studio-search-extensions", title, group, cx);
            if !p.collapsed.contains(title) {
                for (i, hit) in hits.into_iter().enumerate() {
                    card = card.child(self.search_result(
                        (title, i),
                        hit.title,
                        hit.description,
                        cx.listener(move |d, _, _, cx| {
                            d.select_destination(destination, cx);
                            d.reveal_extension_hit(&hit.target, cx);
                        }),
                    ));
                }
            }
            view = view.child(card);
        }
        if !found && !self.desktop.catalog_state().1 {
            view = view.child(label(if modified {
                "No modified configuration matches. Turn off Modified only to broaden the results."
            } else {
                "No configuration matches. Try the name, description, or a setting key."
            }));
        }
        self.preference_scroll(view)
    }

    fn search_result(
        &self,
        id: impl Into<ElementId>,
        title: String,
        description: String,
        clicked: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Stateful<Div> {
        button(id)
            .w_full()
            .rounded_none()
            .border_t_1()
            .border_color(rgb(LINE))
            .px_3()
            .py_2()
            .role(Role::Button)
            .tab_index(0)
            .child(
                column()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(div().truncate().child(title))
                    .child(label(description).truncate()),
            )
            .child(icon("\u{e06f}").text_color(rgb(BLUE)))
            .on_click(clicked)
    }
}

pub(super) fn matches_text(terms: &[String], fields: &[&str]) -> bool {
    terms
        .iter()
        .all(|word| fields.iter().any(|s| catalog::contains_fold(s, word)))
}
