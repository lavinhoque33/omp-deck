//! omp's settings catalog: categories, a filter across all of them, and typed editors. The
//! catalog stays in the desktop's model; this view keeps only a list of (tab, row) indices and
//! builds the elements of the rows in view.

use super::{Advanced, focusable};
use crate::{
    Composer, Deck,
    chrome::{ink as rgb, *},
    inventory::{DANGER, OK, action_button, chip, empty, link, pill, tip},
    search::{Changed, Search},
};
use deck_core::omp::SettingKind as K;
use desktop::advanced::{self as model, summarize};
use gpui::{prelude::*, *};
use serde_json::Value;
use std::{
    collections::HashSet,
    hash::{DefaultHasher, Hash, Hasher},
};

const FIELD: u32 = 0x0b1523;
const EDITING: u32 = 0x10223a;

/// Lucide glyphs of this view.
mod g {
    pub const ALERT: &str = "\u{e077}";
    pub const CHECK: &str = "\u{e06c}";
    pub const COPY: &str = "\u{e09e}";
    pub const INFO: &str = "\u{e0f9}";
    pub const KEY: &str = "\u{e4a3}";
    pub const LOCK: &str = "\u{e10b}";
    pub const PENCIL: &str = "\u{e1f9}";
    pub const RESET: &str = "\u{e148}";
    pub const SEARCH_X: &str = "\u{e4ad}";
    pub const TRASH: &str = "\u{e18e}";
    pub const X: &str = "\u{e1b2}";
}

/// One line of the virtual list: a card title, or a setting row of `Model::tabs[tab].rows[row]`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Item {
    Title {
        tab: usize,
        /// `Some`: that section of the tab (category view); `None`: the tab's matches (filter).
        section: Option<usize>,
        count: usize,
    },
    Row {
        tab: usize,
        row: usize,
        last: bool,
    },
}

pub(super) struct Editor {
    key: String,
    field: Field,
    /// A refused save (secrets are checked on Save only, so a half-typed value is never judged).
    error: Option<String>,
}

enum Field {
    Line(Entity<Search>),
    Block(Entity<Composer>),
}

enum Outcome {
    Set(Value),
    Reset,
    Same,
}

/// What saving `text` in the editor of `r` does. Errors never quote the text (it may be secret).
fn evaluate(r: &model::Row, text: &str) -> Result<Outcome, String> {
    let s = &r.setting;
    if s.secret {
        return if matches!(s.kind, K::Record) {
            model::parse_json_for(&s.kind, text)
                .map(Outcome::Set)
                .map_err(|_| "Enter a valid JSON object.".to_owned())
        } else if text.is_empty() {
            Err("Enter a value or use Clear.".into())
        } else {
            Ok(Outcome::Set(Value::String(text.to_owned())))
        };
    }
    match &s.kind {
        K::Array | K::Record => model::parse_json_for(&s.kind, text).map(|value| {
            if Some(&value) == r.effective() {
                Outcome::Same
            } else {
                Outcome::Set(value)
            }
        }),
        K::Number | K::String if text == model::value_text(r.effective()) => Ok(Outcome::Same),
        K::Number => model::parse_number(text).map(Outcome::Set),
        // Clearing a text setting restores its default instead of storing "".
        K::String if text.is_empty() => Ok(Outcome::Reset),
        _ => Ok(Outcome::Set(Value::String(text.to_owned()))),
    }
}

fn matches_scope(row: &model::Row, project: bool, modified: bool) -> bool {
    let overridden = row.overridden_by.is_some();
    if project {
        !modified || overridden
    } else {
        !row.hidden() && (!modified || row.setting.is_modified())
    }
}

/// The rows of the view: the category's sections, or every tab's matches for `terms`.
fn collect(
    m: &model::Model,
    tab: usize,
    terms: &[String],
    project: bool,
    modified: bool,
    folded: &HashSet<(usize, Option<usize>)>,
    out: &mut Vec<Item>,
) {
    fn close(out: &mut Vec<Item>, start: usize, folded: bool) {
        let n = out.len() - start - 1;
        if n == 0 {
            out.truncate(start);
            return;
        }
        if let Item::Title { count, .. } = &mut out[start] {
            *count = n;
        }
        if folded {
            out.truncate(start + 1);
        } else if let Some(Item::Row { last, .. }) = out.last_mut() {
            *last = true;
        }
    }
    if terms.is_empty() {
        let Some(t) = m.tabs.get(tab) else { return };
        for (si, s) in t.sections.iter().enumerate() {
            let start = out.len();
            out.push(Item::Title {
                tab,
                section: Some(si),
                count: 0,
            });
            for &row in &s.rows {
                if matches_scope(&t.rows[row], project, modified) {
                    out.push(Item::Row {
                        tab,
                        row,
                        last: false,
                    });
                }
            }
            close(out, start, folded.contains(&(tab, Some(si))));
        }
    } else {
        for (tab, t) in m.tabs.iter().enumerate() {
            let start = out.len();
            out.push(Item::Title {
                tab,
                section: None,
                count: 0,
            });
            for (row, r) in t.rows.iter().enumerate() {
                if matches_scope(r, project, modified) && r.matches(terms) {
                    out.push(Item::Row {
                        tab,
                        row,
                        last: false,
                    });
                }
            }
            close(out, start, folded.contains(&(tab, None)));
        }
    }
}

fn sync_items(
    m: &model::Model,
    adv: &mut Advanced,
    tab: usize,
    query: &str,
    revision: u64,
    modified: bool,
) -> ListState {
    let list = adv
        .list
        .get_or_insert_with(|| ListState::new(0, ListAlignment::Top, px(480.)))
        .clone();
    // The model revision tracks loads/project layers, not individual write completions.
    // Include the modified membership so an asynchronous reset can remove the row.
    let project = adv.project_scope;
    let modified_key = modified.then(|| {
        let mut state = DefaultHasher::new();
        for (t, group) in m.tabs.iter().enumerate() {
            for (i, row) in group.rows.iter().enumerate() {
                if matches_scope(row, project, true) {
                    (t, i).hash(&mut state);
                }
            }
        }
        state.finish()
    });
    let key = (revision, tab, modified_key, project);
    if adv.index_key != Some(key) {
        adv.index_key = Some(key);
        adv.items.clear();
        collect(
            m,
            tab,
            &model::query_terms(query),
            project,
            modified,
            &adv.folded_settings,
            &mut adv.items,
        );
        adv.hits.clear();
        if !query.is_empty() {
            adv.hits.resize(m.tabs.len(), 0);
            for item in &adv.items {
                if let Item::Title { tab, count, .. } = item {
                    adv.hits[*tab] += *count;
                }
            }
        }
        list.reset(adv.items.len());
        adv.copied = None;
        if let Some(e) = &adv.edit {
            let shown = adv.items.iter().any(|i| {
                matches!(i, Item::Row { tab, row, .. }
                    if m.tabs[*tab].rows[*row].setting.key == e.key)
            });
            if !shown {
                adv.edit = None;
            }
        }
    }
    list
}

fn tab_glyph(id: &str) -> &'static str {
    match id {
        "appearance" => "\u{e1dd}",
        "model" => "\u{e3c6}",
        "interaction" => "\u{e284}",
        "context" => "\u{e348}",
        "memory" => "\u{e0a9}",
        "files" => "\u{e0d7}",
        "shell" => "\u{e181}",
        "tools" => "\u{e1b1}",
        "tasks" => "\u{e1d0}",
        "providers" => "\u{e088}",
        "internal" => "\u{e245}",
        _ => "\u{e408}",
    }
}

/// A setting's value on one line, strings unquoted.
fn shown(current: Option<&Value>, max: usize) -> String {
    match current {
        Some(Value::String(t)) if !t.is_empty() => {
            let mut out: String = t
                .chars()
                .take(max + 1)
                .map(|c| if c.is_control() { ' ' } else { c })
                .collect();
            if out.chars().count() > max {
                out = out.chars().take(max.saturating_sub(1)).collect();
                out.push('…');
            }
            out
        }
        Some(Value::String(_)) | Some(Value::Null) | None => "empty".to_owned(),
        other => model::preview(other, max),
    }
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

impl Deck {
    fn select_category(&mut self, i: usize, cx: &mut Context<Self>) {
        if self.advanced_editor_open() {
            return;
        }
        let Some(id) = self
            .desktop
            .settings_catalog()
            .0
            .and_then(|m| m.tabs.get(i))
            .map(|t| t.id.clone())
        else {
            return;
        };
        self.desktop.settings_tab(&id);
        self.advanced.copied = None;
        if let Some(f) = &self.advanced.search {
            f.update(cx, |f, cx| f.clear(cx));
        }
        cx.notify();
    }

    /// Moves `delta` categories from the shown one, wrapping around.
    pub(super) fn step_category(&mut self, delta: isize, cx: &mut Context<Self>) {
        let len = self
            .desktop
            .settings_catalog()
            .0
            .map_or(0, |m| m.tabs.len() as isize);
        if len == 0 {
            return;
        }
        let at = self
            .desktop
            .advanced_page()
            .unwrap_or(0)
            .min(len as usize - 1) as isize;
        self.select_category((at + delta).rem_euclid(len) as usize, cx);
    }

    fn edit_setting(&mut self, key: &str, w: &mut Window, cx: &mut Context<Self>) {
        let Some(r) = self.desktop.settings_catalog().0.and_then(|m| m.find(key)) else {
            return;
        };
        if self.advanced.project_scope || self.advanced_editor_open() || r.pending || r.hidden() {
            return;
        }
        let field = if r.setting.secret {
            let e = cx.new(Search::masked);
            e.update(cx, |f, cx| f.focus(w, cx));
            cx.subscribe(&e, |d, _, _: &Changed, cx| d.edit_changed(cx))
                .detach();
            Field::Line(e)
        } else if let k @ (K::Array | K::Record) = &r.setting.kind {
            let init = model::pretty_json(k, r.effective());
            let e = cx.new(|cx| Composer::field(&init, cx));
            e.update(cx, |f, cx| f.focus(w, cx));
            // The composer only notifies itself: the page validates what is typed.
            cx.observe(&e, |_, _, cx| cx.notify()).detach();
            Field::Block(e)
        } else {
            let init = model::value_text(r.effective());
            let e = cx.new(|cx| {
                let mut f = Search::new("Value", cx);
                f.populate(&init, cx);
                f
            });
            e.update(cx, |f, cx| f.focus(w, cx));
            cx.subscribe(&e, |d, _, _: &Changed, cx| d.edit_changed(cx))
                .detach();
            Field::Line(e)
        };
        self.advanced.edit = Some(Editor {
            key: key.to_owned(),
            field,
            error: None,
        });
        cx.notify();
    }

    fn edit_changed(&mut self, cx: &mut Context<Self>) {
        if let Some(e) = &mut self.advanced.edit {
            e.error = None;
        }
        cx.notify();
    }

    pub(crate) fn save_editor(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = &mut self.advanced.edit else {
            return;
        };
        let Some(r) = self
            .desktop
            .settings_catalog()
            .0
            .and_then(|m| m.find(&edit.key))
        else {
            self.advanced.edit = None;
            cx.notify();
            return;
        };
        let text = match &edit.field {
            Field::Line(e) => e.read(cx).value(),
            Field::Block(e) => e.read(cx).value(),
        };
        let outcome = if r.pending {
            Err("A save is still in progress.".to_owned())
        } else if r.hidden() {
            Ok(Outcome::Same)
        } else {
            evaluate(r, text)
        };
        match outcome {
            Ok(Outcome::Set(value)) => {
                let key = std::mem::take(&mut edit.key);
                self.advanced.edit = None;
                self.desktop.save_setting(&key, Some(value));
            }
            Ok(Outcome::Reset) => {
                let key = std::mem::take(&mut edit.key);
                self.advanced.edit = None;
                self.desktop.save_setting(&key, None);
            }
            Ok(Outcome::Same) => self.advanced.edit = None,
            Err(e) => edit.error = Some(e),
        }
        cx.notify();
    }

    /// The body of the settings view and the header's subtitle.
    pub(super) fn settings_body(
        &mut self,
        index: usize,
        compact: bool,
        modified: bool,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) -> (String, AnyElement) {
        if self.desktop.needs_install() {
            let body = column()
                .flex_1()
                .items_center()
                .justify_center()
                .gap_3()
                .child(icon(g::ALERT).text_size(px(30.)).text_color(rgb(GOLD)))
                .child(heading("omp is not installed"))
                .child(label("Install it to load its settings."))
                .child(
                    focusable(crate::chrome::raised_button("settings-install"))
                        .child("Install omp")
                        .on_click(cx.listener(|d, _, _, cx| {
                            d.desktop.install_omp_from_settings();
                            d.close_preferences(cx);
                        })),
                );
            return ("omp is not installed".into(), body.into_any_element());
        }
        self.desktop.load_settings(false);
        let (catalog, initial, error) = self.desktop.settings_catalog();
        let requested = self.advanced.requested.take();
        let search = self
            .advanced
            .search
            .get_or_insert_with(|| {
                let e = cx.new(|cx| Search::new("Filter omp catalog…", cx));
                e.update(cx, |f, cx| {
                    f.populate(requested.as_deref().unwrap_or(initial), cx)
                });
                cx.subscribe(&e, |d, _, _: &Changed, cx| {
                    d.advanced.copied = None;
                    d.advanced.index_key = None;
                    cx.notify();
                })
                .detach();
                e
            })
            .clone();
        let Some(m) = catalog else {
            let body = match error {
                Some(e) => self.load_failure(e, cx),
                None => column()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .gap_3()
                    .child(busy_ring())
                    .child(heading("Waiting for omp’s settings catalog…"))
                    .child(label(self.desktop.link()).whitespace_normal()),
            };
            return ("Loading the catalog".into(), body.into_any_element());
        };
        let query = search.read(cx).value().trim();
        let searching = !query.is_empty();
        let tab = index.min(m.tabs.len().saturating_sub(1));
        let project = self.desktop.extensions_project();
        let editing = self.advanced_editor_open();
        if project.is_none() {
            self.advanced.project_scope = false;
        }
        let project_scope = self.advanced.project_scope;
        let state = sync_items(
            m,
            &mut self.advanced,
            tab,
            query,
            self.desktop.catalog_state().0,
            modified,
        );
        let hits = searching.then_some(self.advanced.hits.as_slice());
        let total: usize = self.advanced.hits.iter().sum();
        let subtitle = match (hits.as_ref(), m.tabs.get(tab)) {
            (Some(_), _) => format!("{} for “{query}”", plural(total, "result", "results")),
            (None, Some(t)) => format!(
                "{} · {}",
                t.label,
                plural(
                    t.rows
                        .iter()
                        .filter(|r| matches_scope(r, project_scope, modified))
                        .count(),
                    "setting",
                    "settings"
                )
            ),
            (None, None) => "No categories".to_owned(),
        };

        let mut top = column().flex_shrink_0().gap_2().child(
            row()
                .flex_wrap()
                .gap_2()
                .child(
                    focusable(chip("omp-global-scope", "Global", !project_scope))
                        .when(editing, |b| b.opacity(0.5).cursor_default())
                        .on_click(cx.listener(|d, _, _, cx| {
                            if !d.advanced_editor_open() {
                                d.advanced.project_scope = false;
                                cx.notify();
                            }
                        })),
                )
                .when_some(project.as_ref(), |r, (name, _)| {
                    r.child(
                        focusable(chip(
                            "omp-project-scope",
                            format!("Project · {name}"),
                            project_scope,
                        ))
                        .when(editing, |b| b.opacity(0.5).cursor_default())
                        .on_click(cx.listener(|d, _, _, cx| {
                            if !d.advanced_editor_open() {
                                d.advanced.project_scope = true;
                                cx.notify();
                            }
                        })),
                    )
                })
                .when(!editing, |r| {
                    r.child(div().flex_1().min_w(px(180.)).child(search.clone()))
                }),
        );
        if let Some(hits) = &hits {
            let groups = hits.iter().filter(|n| **n > 0).count();
            top = top.child(
                row()
                    .flex_wrap()
                    .gap_2()
                    .child(pill(
                        plural(total, "match", "matches"),
                        if total > 0 { BLUE } else { GOLD },
                    ))
                    .child(label(format!(
                        "in {} · every word must match the key, name or description",
                        plural(groups, "category", "categories")
                    )))
                    .child(div().flex_1())
                    .when(!editing, |r| {
                        r.child(focusable(link("clear-filter", "Clear filter")).on_click({
                            let search = search.clone();
                            move |_, _, cx| search.update(cx, |s, cx| s.clear(cx))
                        }))
                    }),
            );
        }
        if let Some(e) = error {
            top = top.child(self.load_failure(e, cx).flex_shrink_0());
        }
        top = top.child(
            row()
                .gap_2()
                .items_start()
                .text_size(px(11.5))
                .text_color(rgb(MUTED))
                .child(icon(g::INFO).text_size(px(13.)).text_color(rgb(BLUE)))
                .child(
                    div().flex_1().whitespace_normal().child(if project_scope {
                        "This view shows which settings the project supplies in .omp/settings.json. Inherited values come from Global.".to_owned()
                    } else {
                        format!("Global changes are written to {}/config.yml via omp config. Project overrides keep taking precedence.", m.config_dir)
                    }),
                ),
        );

        let categories =
            self.categories(m, (!searching).then_some(tab), hits, modified, compact, cx);
        let rows = if self.advanced.items.is_empty() {
            if searching {
                empty(
                    g::SEARCH_X,
                    "No matching settings",
                    "Try other words — every word must match the key, name or description.",
                )
                .into_any_element()
            } else if modified {
                empty(g::INFO, "No modified settings in this category", "").into_any_element()
            } else {
                empty(g::INFO, "Nothing to show in this category", "").into_any_element()
            }
        } else {
            crate::scrollbar::scrollable(
                "advanced-settings-scroll",
                &state,
                list(
                    state.clone(),
                    cx.processor(
                        |d: &mut Deck, ix: usize, _: &mut Window, cx: &mut Context<Deck>| {
                            d.settings_item(ix, cx)
                        },
                    ),
                )
                .w_full()
                .flex_1()
                .min_h_0(),
            )
            .into_any_element()
        };
        let rows = div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .child(rows);
        let main = if compact {
            column().flex_1().min_h_0().gap_2()
        } else {
            div().flex().flex_1().min_h_0().gap_3()
        };
        let main = main.child(categories).child(rows);
        let body = column().flex_1().min_h_0().gap_2().child(top).child(main);
        (subtitle, body.into_any_element())
    }

    fn load_failure(&self, error: &str, cx: &Context<Self>) -> Div {
        let (line, more) = summarize(error);
        let full = more.then(|| error.to_owned());
        row()
            .flex_wrap()
            .gap_2()
            .p_2()
            .rounded_lg()
            .border_1()
            .border_color(rgb(DANGER))
            .child(icon(g::ALERT).text_color(rgb(DANGER)))
            .child(
                div()
                    .flex_1()
                    .min_w(px(200.))
                    .whitespace_normal()
                    .text_color(rgb(DANGER))
                    .child(format!("Could not load omp’s settings: {line}")),
            )
            .when_some(full, |r, full| {
                r.child(
                    focusable(crate::chrome::raised_button("copy-load-error"))
                        .child("Copy details")
                        .on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(full.clone()))
                        }),
                )
            })
            .child(
                focusable(crate::chrome::raised_button("retry-load"))
                    .child("Retry")
                    .on_click(cx.listener(|d, _, _, cx| {
                        d.desktop.load_settings(true);
                        cx.notify();
                    })),
            )
    }

    /// The category list: a column beside the rows, or wrapped chips above them when narrow.
    /// `selected` is `None` while a filter spans all categories; `hits` then counts its matches.
    fn categories(
        &self,
        m: &model::Model,
        selected: Option<usize>,
        hits: Option<&[usize]>,
        modified: bool,
        compact: bool,
        cx: &Context<Self>,
    ) -> crate::scrollbar::Area {
        let mut chips = row()
            .id("settings-category-tabs")
            .role(Role::TabList)
            .flex_wrap()
            .gap_1();
        let mut stack = column()
            .id("settings-category-list")
            .role(Role::TabList)
            .gap_1();
        for (i, t) in m.tabs.iter().enumerate() {
            let on = selected == Some(i);
            let count = hits.map_or_else(
                || {
                    t.rows
                        .iter()
                        .filter(|r| matches_scope(r, self.advanced.project_scope, modified))
                        .count()
                },
                |h| h[i],
            );
            let quiet = hits.is_some() && count == 0;
            let go = cx.listener(move |d, _: &ClickEvent, _, cx| d.select_category(i, cx));
            if compact {
                chips = chips.child(
                    page_tab(("category", i), on, format!("{} · {count}", t.label))
                        .when(quiet, |c| c.opacity(0.5))
                        .on_click(go),
                );
            } else {
                stack = stack.child(
                    nav_item(
                        ("category", i),
                        on,
                        row()
                            .w_full()
                            .gap_2()
                            .child(icon(tab_glyph(&t.id)).text_size(px(14.)))
                            .child(div().flex_1().truncate().child(t.label.clone()))
                            .child(pill(
                                count.to_string(),
                                if hits.is_some() && count > 0 {
                                    BLUE
                                } else {
                                    MUTED
                                },
                            )),
                    )
                    .flex_shrink_0()
                    .when(quiet, |b| b.opacity(0.5))
                    .on_click(go),
                );
            }
        }
        if compact {
            column()
                .id("settings-categories")
                .flex_shrink_0()
                .max_h(px(96.))
                .map(crate::scrollbar::vertical)
                .child(chips)
        } else {
            column()
                .id("settings-categories")
                .map(crate::scrollbar::vertical)
                .w(px(212.))
                .flex_shrink_0()
                .child(stack)
        }
    }

    /// Element `ix` of the virtual list.
    fn settings_item(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(&item) = self.advanced.items.get(ix) else {
            return div().into_any_element();
        };
        let Some(m) = self.desktop.settings_catalog().0 else {
            return div().into_any_element();
        };
        match item {
            Item::Title {
                tab,
                section,
                count,
            } => {
                let Some(t) = m.tabs.get(tab) else {
                    return div().into_any_element();
                };
                let title = match section.and_then(|s| t.sections.get(s)) {
                    Some(s) => s.title.clone(),
                    None => t.label.clone(),
                };
                div()
                    .id(("settings-title", ix))
                    .w_full()
                    .px_1()
                    .child(
                        focusable(crate::chrome::section_header("omp-setting-group"))
                            .w_full()
                            .gap_2()
                            .px_3()
                            .py_2()
                            .rounded_t_lg()
                            .child(icon(
                                if self.advanced.folded_settings.contains(&(tab, section)) {
                                    "\u{e06f}"
                                } else {
                                    "\u{e06d}"
                                },
                            ))
                            .when(section.is_none(), |r| {
                                r.child(
                                    icon(tab_glyph(&t.id))
                                        .text_size(px(14.))
                                        .text_color(rgb(BLUE)),
                                )
                            })
                            .child(heading(title).flex_1().text_color(rgb(INK)))
                            .child(pill(count.to_string(), MUTED))
                            .on_click(cx.listener(move |d, _, _, cx| {
                                if d.advanced_editor_open() {
                                    return;
                                }
                                let group = (tab, section);
                                if !d.advanced.folded_settings.remove(&group) {
                                    d.advanced.folded_settings.insert(group);
                                }
                                d.advanced.index_key = None;
                                cx.notify();
                            })),
                    )
                    .into_any_element()
            }
            Item::Row {
                tab,
                row: index,
                last,
            } => match m.tabs.get(tab).and_then(|t| t.rows.get(index)) {
                Some(r) => self.setting_row(ix, r, last, cx),
                None => div().into_any_element(),
            },
        }
    }

    fn setting_row(&self, ix: usize, r: &model::Row, last: bool, cx: &Context<Self>) -> AnyElement {
        let s = &r.setting;
        let key = s.key.clone();
        let current = r.effective();
        let project = self.advanced.project_scope;
        let editor = self.advanced.edit.as_ref().filter(|e| e.key == s.key);
        let editing = self.advanced_editor_open();
        let copied = self.advanced.copied.as_deref() == Some(s.key.as_str());

        let mut title = row()
            .flex_wrap()
            .gap_2()
            .child(heading(r.label.clone()).text_color(rgb(INK)));
        if s.is_modified() && !project {
            title = title.child(pill("Modified", GOLD));
        }
        if project {
            title = title.child(if r.overridden_by.is_some() {
                pill("Project override", GOLD)
            } else {
                pill("Inherited from Global", BLUE)
            });
        } else if let Some(by) = &r.overridden_by {
            title = title.child(
                div()
                    .id(("overridden", ix))
                    .child(pill(format!("overridden by {by}"), GOLD))
                    .tooltip(tip(&format!(
                        "The {by}’s own settings file supplies this value in the active tab’s \
                         folder; the value saved here applies everywhere else."
                    ))),
            );
        }
        if let Some(preset) = self
            .desktop
            .settings_catalog()
            .0
            .and_then(|m| m.preset_over(&key))
        {
            title = title.child(
                div()
                    .id(("preset", ix))
                    .child(pill(format!("preset {preset}"), GOLD))
                    .tooltip(tip(&format!(
                        "New sessions start on the model preset {preset}, which sets its own \
                         value here. Change the preset with /modelpreset in a session, or \
                         reset “modelPreset” to use this setting again."
                    ))),
            );
        }
        if s.secret {
            title = title.child(pill("write-only", MUTED));
        }
        let copy_key = key.clone();
        let keyline = row()
            .id(("copy-key", ix))
            .gap_1()
            .px_1()
            .rounded_md()
            .cursor_pointer()
            .hover(|s| s.bg(crate::chrome::hover_wash()))
            .tooltip(tip("Click to copy the key"))
            .child(label(key.clone()).text_color(rgb(BLUE)))
            .child(
                icon(if copied { g::CHECK } else { g::COPY })
                    .text_size(px(12.))
                    .text_color(rgb(if copied { OK } else { MUTED })),
            )
            .on_click(cx.listener(move |d, _, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(copy_key.clone()));
                d.advanced.copied = Some(copy_key.clone());
                cx.notify();
            }));
        let info = column()
            .flex_1()
            .min_w(px(220.))
            .gap_1()
            .child(title)
            .child(row().child(keyline))
            .when(!s.description.is_empty(), |c| {
                c.child(
                    label("")
                        .whitespace_normal()
                        .child(crate::live::rich_markdown::inline(&s.description)),
                )
            });

        let mut ctrl = row()
            .flex_shrink_0()
            .flex_wrap()
            .justify_end()
            .max_w(px(480.))
            .gap_2();
        if project {
            ctrl = ctrl.child(label(if r.overridden_by.is_some() {
                "Defined in .omp/settings.json".to_owned()
            } else if s.secret {
                if s.value.is_some() {
                    "Global secret set".into()
                } else {
                    "Not set".into()
                }
            } else {
                shown(current, 48)
            }));
        } else if r.pending {
            ctrl = ctrl.child(busy_ring()).child(label("Saving…"));
        } else if !editing {
            if s.secret {
                let set = s.value.is_some();
                ctrl = ctrl.child(pill(
                    if set {
                        "•••••• set"
                    } else {
                        "not set"
                    },
                    if set { OK } else { MUTED },
                ));
            } else {
                match &s.kind {
                    K::Bool => {
                        let on = current.and_then(Value::as_bool).unwrap_or(false);
                        let k = key.clone();
                        ctrl = ctrl.child(
                            focusable(button(("bool", ix)))
                                .role(Role::Switch)
                                .gap_2()
                                .child(
                                    div()
                                        .w(px(34.))
                                        .h(px(18.))
                                        .p(px(2.))
                                        .flex()
                                        .rounded_full()
                                        .bg(rgb(if on { TEAL } else { LINE }))
                                        .when(on, |t| t.justify_end())
                                        .child(div().size(px(14.)).rounded_full().bg(rgb(INK))),
                                )
                                .child(if on { "On" } else { "Off" })
                                .when(on, |b| b.text_color(rgb(TEAL)))
                                .on_click(cx.listener(move |d, _, _, cx| {
                                    d.desktop.save_setting(&k, Some(Value::Bool(!on)));
                                    cx.notify();
                                })),
                        );
                    }
                    K::Enum(options) => {
                        let now = current.and_then(Value::as_str);
                        for (i, v) in options.iter().enumerate() {
                            let on = now == Some(v.as_str());
                            let k = key.clone();
                            let value = v.clone();
                            ctrl =
                                ctrl.child(focusable(chip(("option", i), v.clone(), on)).on_click(
                                    cx.listener(move |d, _, _, cx| {
                                        if !on {
                                            d.desktop.save_setting(
                                                &k,
                                                Some(Value::String(value.clone())),
                                            );
                                        }
                                        cx.notify();
                                    }),
                                ));
                        }
                    }
                    kind => {
                        let text = if matches!(kind, K::Array | K::Record) {
                            model::preview(current, 48)
                        } else {
                            shown(current, 48)
                        };
                        ctrl = ctrl.child(
                            div()
                                .max_w(px(260.))
                                .px_2()
                                .py_1()
                                .rounded_md()
                                .border_1()
                                .border_color(rgb(LINE))
                                .bg(rgb(FIELD))
                                .truncate()
                                .text_size(px(12.))
                                .text_color(rgb(if current.is_none() { MUTED } else { INK }))
                                .child(text),
                        );
                    }
                }
            }
            if s.secret || !matches!(s.kind, K::Bool | K::Enum(_)) {
                let k = key.clone();
                ctrl = ctrl.child(
                    focusable(crate::chrome::raised_button("edit"))
                        .gap_1()
                        .child(icon(if s.secret { g::KEY } else { g::PENCIL }).text_size(px(13.)))
                        .child(if s.secret { "Set…" } else { "Edit" })
                        .on_click(cx.listener(move |d, _, w, cx| d.edit_setting(&k, w, cx))),
                );
            }
            if s.is_modified() {
                let k = key.clone();
                ctrl = ctrl.child(
                    focusable(crate::chrome::raised_button("reset"))
                        .gap_1()
                        .tooltip(tip(if s.secret {
                            "Remove the stored value"
                        } else {
                            "Reset to the default"
                        }))
                        .child(icon(if s.secret { g::TRASH } else { g::RESET }).text_size(px(13.)))
                        .child(if s.secret { "Clear" } else { "Reset" })
                        .on_click(cx.listener(move |d, _, _, cx| {
                            d.desktop.save_setting(&k, None);
                            cx.notify();
                        })),
                );
            }
        }

        let mut card = column()
            .id(key)
            .w_full()
            .gap_2()
            .p_3()
            .bg(rgb(if editor.is_some() { EDITING } else { FIELD }))
            .border_x_1()
            .border_b_1()
            .border_color(rgb(LINE))
            .when(last, |c| c.rounded_b_lg())
            .child(
                row()
                    .items_start()
                    .flex_wrap()
                    .gap_3()
                    .child(info)
                    .child(ctrl),
            );
        if let Some(full) = &r.error {
            let (line, more) = if s.secret {
                (
                    "omp could not update this secret. Check the value and try again.".to_owned(),
                    false,
                )
            } else {
                summarize(full)
            };
            let full = more.then(|| full.clone());
            card = card.child(
                row()
                    .flex_wrap()
                    .items_start()
                    .gap_2()
                    .child(icon(g::ALERT).text_size(px(14.)).text_color(rgb(DANGER)))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(200.))
                            .whitespace_normal()
                            .text_size(px(12.))
                            .text_color(rgb(DANGER))
                            .child(line),
                    )
                    .when_some(full, |r, full| {
                        r.child(
                            focusable(crate::chrome::raised_button("copy-error"))
                                .child("Copy details")
                                .tooltip(tip("Copy the full message to the clipboard"))
                                .on_click(move |_, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(full.clone()))
                                }),
                        )
                    }),
            );
        }
        if let Some(e) = editor {
            card = card.child(self.editor_view(r, e, cx));
        }
        div()
            .w_full()
            .px_1()
            .pb(if last { px(14.) } else { px(0.) })
            .child(card)
            .into_any_element()
    }

    /// The open editor under its row: the field, what is wrong with the text, Save and Cancel.
    fn editor_view(&self, r: &model::Row, e: &Editor, cx: &Context<Self>) -> Div {
        let s = &r.setting;
        let (text, block, field) = match &e.field {
            Field::Line(f) => (f.read(cx).value(), false, f.clone().into_any_element()),
            Field::Block(f) => (f.read(cx).value(), true, f.clone().into_any_element()),
        };
        let live = (!s.secret).then(|| evaluate(r, text));
        let problem = match &live {
            Some(Err(m)) => Some(m.clone()),
            _ => e.error.clone(),
        };
        let valid = !r.pending
            && match &live {
                Some(l) => l.is_ok(),
                None => !text.is_empty(),
            };
        let note = |glyph: &'static str, color: u32, text: String| {
            row()
                .gap_1()
                .items_start()
                .text_size(px(12.))
                .text_color(rgb(color))
                .child(icon(glyph).text_size(px(13.)))
                .child(div().flex_1().whitespace_normal().child(text))
        };
        let status = if let Some(p) = problem {
            Some(note(g::ALERT, DANGER, p))
        } else if r.pending {
            Some(note(g::INFO, MUTED, "A save is still in progress.".into()))
        } else if s.secret {
            Some(note(
                g::LOCK,
                GOLD,
                if matches!(s.kind, K::Record) {
                    "Paste the JSON object. It is passed to omp and never shown again.".into()
                } else {
                    "The value is passed to omp and never shown again.".into()
                },
            ))
        } else if block {
            Some(note(g::CHECK, OK, "Valid JSON".into()))
        } else if matches!(s.kind, K::String) && text.is_empty() {
            Some(note(
                g::INFO,
                MUTED,
                "Saving an empty value restores the default.".into(),
            ))
        } else {
            None
        };
        let hint = if block {
            "Ctrl+S saves · Esc cancels"
        } else {
            "Enter saves · Esc cancels"
        };
        let save = action_button("save", g::CHECK, "Save", valid, false);
        let save = if valid {
            focusable(save).on_click(cx.listener(|d, _, _, cx| d.save_editor(cx)))
        } else {
            save
        };
        let cancel = focusable(action_button("cancel", g::X, "Cancel", true, false)).on_click(
            cx.listener(|d, _, _, cx| {
                d.advanced.edit = None;
                cx.notify();
            }),
        );
        column()
            .gap_2()
            .p_2()
            .rounded_lg()
            .border_1()
            .border_color(rgb(LINE))
            .bg(rgb(0x091221))
            .child(
                div()
                    .w_full()
                    .on_key_down(cx.listener(move |d, ev: &KeyDownEvent, _, cx| {
                        let k = &ev.keystroke;
                        let save = (k.key == "enter" && !block && !k.modifiers.shift)
                            || (k.key == "s" && (k.modifiers.control || k.modifiers.platform));
                        if save {
                            d.save_editor(cx);
                            cx.stop_propagation();
                        }
                    }))
                    .child(field),
            )
            .children(status)
            .child(
                row()
                    .flex_wrap()
                    .gap_2()
                    .child(save)
                    .child(cancel)
                    .child(label(hint).text_size(px(11.))),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{Item, collect, model};
    use deck_core::omp::{Setting, SettingKind, SettingsCatalog, SettingsTab};
    use serde_json::json;
    use std::collections::HashSet;

    #[test]
    fn modified_catalog_separates_global_changes_from_project_overrides() {
        let setting = |key: &str, value| Setting {
            key: key.to_owned(),
            kind: SettingKind::String,
            value,
            default: Some(json!("default")),
            description: String::new(),
            secret: false,
        };
        let mut m = model::Model::from_catalog(
            SettingsCatalog {
                tabs: vec![SettingsTab {
                    id: "context".to_owned(),
                    label: "Context".to_owned(),
                    settings: vec![
                        setting("contextFiles.extra", None),
                        setting("contextFiles.other", Some(json!("global"))),
                        setting("contextFiles.default", Some(json!("default"))),
                    ],
                }],
            },
            String::new(),
        );
        m.set_project_layer(Some(&json!({"contextFiles": {"extra": ["local.md"]}})));

        let mut items = Vec::new();
        let row = |i| Item::Row {
            tab: 0,
            row: i,
            last: true,
        };
        let title = Item::Title {
            tab: 0,
            section: Some(0),
            count: 1,
        };
        collect(&m, 0, &[], false, true, &HashSet::new(), &mut items);
        assert!(items.as_slice() == [title, row(1)]);
        items.clear();
        collect(&m, 0, &[], true, true, &HashSet::new(), &mut items);
        assert!(items.as_slice() == [title, row(0)]);
    }
}
