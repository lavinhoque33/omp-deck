//! The model dropdown of an agent or an advisor: the catalog the session picker shows, choosing
//! into the page's own draft instead of switching the session.

use desktop::{LoadState, ModelRow, PickerAction, extensions::ModelPick};
use gpui::{prelude::*, *};

use super::*;
use crate::chrome::ink as rgb;

/// Whose model the dropdown sets.
#[derive(Clone)]
pub(super) enum Target {
    Agent(std::rc::Rc<desktop::extensions::AgentModelTarget>, usize),
    Advisor(usize),
    HandoffSource,
    HandoffTarget(String, usize),
}

pub(super) struct Open {
    target: Target,
    previous: Option<FocusHandle>,
    search: Entity<Search>,
    scroll: UniformListScrollHandle,
    /// The selector the model currently is (the dropdown marks it and offers its levels).
    current: Option<String>,
    level: Option<String>,
    /// The model can be removed.
    clear: bool,
}

impl Deck {
    pub(super) fn extensions_open_picker(
        &mut self,
        target: Target,
        current: Option<String>,
        level: Option<String>,
        clear: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(target, Target::HandoffSource | Target::HandoffTarget(..))
            && !self.desktop.catalog().is_loading()
        {
            self.desktop.extensions_model_control(PickerAction::Refresh);
        }
        let search = cx.new(|cx| Search::new("Search models", cx));
        cx.subscribe(&search, |_, _, _: &Changed, cx| cx.notify())
            .detach();
        let previous = w.focused(cx);
        search.update(cx, |s, cx| s.focus(w, cx));
        self.extensions.picker = Some(Open {
            target,
            previous,
            search,
            scroll: UniformListScrollHandle::new(),
            current,
            level,
            clear,
        });
        cx.notify();
    }

    fn extensions_choose(&mut self, pick: ModelPick, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(open) = self.extensions.picker.take() {
            match open.target {
                Target::Agent(target, index) => self.desktop.agents_edit_models(
                    &target,
                    desktop::extensions::AgentModelEdit::Pick(index, pick),
                ),
                Target::Advisor(i) => self.desktop.advisor_pick(i, pick),
                target @ (Target::HandoffSource | Target::HandoffTarget(..)) => {
                    if let ModelPick::Switch { selector, .. } = pick {
                        self.handoff_pick(target, selector, w, cx);
                    }
                }
            }
        }
        cx.notify();
    }

    pub(crate) fn handoff_picker(&self, cx: &Context<Self>) -> Option<Div> {
        let p = self.extensions.picker.as_ref()?;
        matches!(p.target, Target::HandoffSource | Target::HandoffTarget(..))
            .then(|| self.extensions_picker(p, cx))
    }

    pub(super) fn extensions_picker(&self, p: &Open, cx: &Context<Self>) -> Div {
        let catalog = self.desktop.catalog();
        let models = catalog.all();
        let fav = self.desktop.favorites();
        let provider = self.desktop.provider();
        let handoff = matches!(p.target, Target::HandoffSource | Target::HandoffTarget(..));
        let roles = if handoff { &[][..] } else { catalog.roles() };
        let mut rows =
            desktop::build_rows_with_roles(models, roles, p.search.read(cx).value(), provider, fav);
        if p.clear {
            rows.insert(0, ModelRow::ClearOverride);
        }
        let mut providers = row()
            .id("ext-providers")
            .map(crate::scrollbar::horizontal)
            .flex_shrink_0()
            .gap_1();
        let names = models
            .iter()
            .map(|m| m.provider.as_str())
            .collect::<std::collections::BTreeSet<_>>();
        for (i, name) in std::iter::once(None)
            .chain(names.into_iter().map(Some))
            .enumerate()
        {
            let name = name.map(str::to_owned);
            providers = providers.child(
                crate::chrome::choice(("ext-provider", i), provider == name.as_deref())
                    .flex_shrink_0()
                    .child(name.clone().unwrap_or_else(|| "All".into()))
                    .on_click(cx.listener(move |d, _, _, cx| {
                        d.desktop
                            .extensions_model_control(PickerAction::SetProvider(name.clone()));
                        if let Some(p) = &d.extensions.picker {
                            p.scroll.scroll_to_item(0, ScrollStrategy::Top);
                        }
                        cx.notify();
                    })),
            );
        }
        let mut levels = row().flex_wrap().gap_1();
        if !handoff && let Some(model) = p.current.as_deref().and_then(|s| catalog.get(s)) {
            for (i, l) in desktop::level_options(Some(model)).into_iter().enumerate() {
                levels = levels.child(
                    crate::chrome::choice(("ext-level", i), p.level.as_ref() == Some(&l))
                        .flex_shrink_0()
                        .child(l.clone())
                        .on_click(cx.listener(move |d, _, w, cx| {
                            d.extensions_choose(ModelPick::Effort(l.clone()), w, cx);
                        })),
                );
            }
        }
        let empty = rows.is_empty();
        let current = p.current.clone();
        let list = crate::scrollbar::uniform(
            "ext-catalog-scroll",
            &p.scroll,
            uniform_list(
                "ext-catalog",
                rows.len(),
                cx.processor(move |d, range: std::ops::Range<usize>, _, cx| {
                    range
                        .map(|i| d.extensions_model_row(&rows[i], i, current.as_deref(), cx))
                        .collect::<Vec<_>>()
                }),
            )
            .track_scroll(&p.scroll)
            .w_full()
            .flex_1()
            .min_h_0(),
        );
        let content = panel()
            .shadow_lg()
            .w(px(610.))
            .max_w_full()
            .h(px(540.))
            .max_h_full()
            .p_4()
            .gap_2()
            .child(
                row()
                    .child(
                        heading(match &p.target {
                            Target::Agent(_, 0) => "Primary model".to_owned(),
                            Target::Agent(_, i) => format!("Fallback {i}"),
                            Target::Advisor(_) => "Model & effort".to_owned(),
                            Target::HandoffSource => "Session model".to_owned(),
                            Target::HandoffTarget(_, 0) => "Primary handoff model".to_owned(),
                            Target::HandoffTarget(_, i) => format!("Handoff fallback {i}"),
                        })
                        .flex_1(),
                    )
                    .child(
                        crate::chrome::raised_button("ext-model-refresh")
                            .child("Refresh")
                            .on_click(cx.listener(|d, _, _, cx| {
                                d.desktop.extensions_model_control(PickerAction::Refresh);
                                cx.notify();
                            })),
                    )
                    .child(
                        crate::chrome::raised_button("ext-model-login")
                            .child("Log in")
                            .on_click(cx.listener(|d, _, _, cx| {
                                let previous = d.extensions.picker.take().and_then(|p| p.previous);
                                d.set_login_return_focus(previous);
                                d.desktop
                                    .extensions_model_control(PickerAction::Login(None));
                                cx.notify();
                            })),
                    )
                    .child(
                        crate::chrome::icon_button("ext-model-close", "\u{e1b2}").on_click(
                            cx.listener(|d, _, _, cx| {
                                d.extensions.picker = None;
                                cx.notify();
                            }),
                        ),
                    ),
            )
            .child(p.search.clone())
            .child(providers)
            .child(levels)
            .when(catalog.is_loading(), |d| {
                d.child(label("Refreshing models…"))
            })
            .when_some(
                if let LoadState::Failed(msg) = &catalog.state {
                    Some(msg)
                } else {
                    None
                },
                |d, msg| d.child(label(msg.clone()).text_color(rgb(GOLD))),
            )
            .when(empty && !catalog.is_loading(), |d| {
                d.child(label("No matching models"))
            })
            .child(list);
        overlay(content)
    }

    fn extensions_model_row(
        &self,
        r: &ModelRow,
        i: usize,
        current: Option<&str>,
        cx: &Context<Self>,
    ) -> Div {
        use ModelRow::*;
        let cat = self.desktop.catalog();
        let mut line = row().h(px(36.)).gap_1();
        let (selector, name, star, enabled) = match r {
            Header(name) => return line.child(label(name.clone()).text_color(rgb(BLUE))),
            FavoritesHeader => return line.child(label("Favorites").text_color(rgb(GOLD))),
            RolesHeader => return line.child(label(cat.roles_title()).text_color(rgb(TEAL))),
            Role(j) => {
                let role = &cat.roles()[*j];
                (
                    role.selector(),
                    format!(
                        "@{}   {}",
                        role.role,
                        role.model.as_deref().unwrap_or("Not configured")
                    ),
                    None,
                    role.model.is_some(),
                )
            }
            ClearOverride => (String::new(), "Remove the model".to_owned(), None, true),
            Model(j) | Favorite(j) => {
                let m = &cat.all()[*j];
                (
                    m.selector.clone(),
                    m.selector.clone(),
                    Some(self.desktop.favorites().contains(&m.selector)),
                    true,
                )
            }
            UnavailableFavorite(j) => {
                let s = &self.desktop.favorites()[*j];
                (
                    s.clone(),
                    format!("{s} · Not available now"),
                    Some(true),
                    false,
                )
            }
        };
        if let Some(on) = star {
            let key = selector.clone();
            line = line.child(
                button(("ext-star", i))
                    .when(on, |b| b.text_color(rgb(GOLD)))
                    .child(if on { "★" } else { "☆" })
                    .on_click(cx.listener(move |d, _, _, cx| {
                        d.desktop
                            .extensions_model_control(PickerAction::ToggleFavorite(key.clone()));
                        cx.notify();
                    })),
            );
        }
        if !enabled {
            return line.child(label(name));
        }
        line.child(
            button(("ext-pick", i))
                .flex_1()
                .when(
                    current == Some(selector.as_str()),
                    crate::chrome::chosen_row,
                )
                .child(div().truncate().child(name))
                .on_click(cx.listener(move |d, _, w, cx| {
                    let pick = if selector.is_empty() {
                        ModelPick::Clear
                    } else {
                        ModelPick::Switch {
                            selector: selector.clone(),
                            level: None,
                        }
                    };
                    d.extensions_choose(pick, w, cx);
                })),
        )
    }
}
