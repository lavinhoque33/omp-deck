use super::{limits::LimitEdit, *};

/// Filtering and ranking can inspect thousands of model IDs. Share the result
/// between keyboard navigation and virtual rows until the actual inputs change.
pub(super) struct CatalogRows {
    generation: u64,
    provider: Option<String>,
    favorites: Vec<String>,
    tasks: bool,
    query: String,
    rows: Rc<[ModelRow]>,
}

impl Picker {
    pub(super) fn reset_results(&mut self) {
        self.preview = None;
        self.highlighted = None;
        self.limits = None;
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
    }

    /// Keeps the keyboard in one of the picker's fields: the limits editor's while it is open,
    /// else the search.
    pub(crate) fn hold_focus(&self, w: &mut Window, cx: &mut App) {
        let limits = self.limits.as_ref().map(LimitEdit::inputs);
        let focused = |f: &Entity<Search>| f.read(cx).focused(w);
        if focused(&self.search)
            || focused(&self.provider_filter)
            || limits
                .as_ref()
                .is_some_and(|l| l.iter().any(|f| focused(f)))
        {
            return;
        }
        let field = limits.map_or(&self.search, |[first, _]| first);
        field.update(cx, |f, cx| f.focus(w, cx));
    }
}

fn navigate(key: &str, current: Option<usize>, count: usize) -> Option<usize> {
    let last = count.checked_sub(1)?;
    Some(match key {
        "pageup" => current.unwrap_or(0).saturating_sub(7),
        "pagedown" => current.unwrap_or(0).saturating_add(7).min(last),
        "up" => current.map_or(last, |i| i.saturating_sub(1)),
        "down" => current.map_or(0, |i| (i + 1).min(last)),
        _ => current.unwrap_or(0),
    })
}

impl Deck {
    pub(super) fn model_rows(&self, p: &Picker, cx: &Context<Self>) -> Rc<[ModelRow]> {
        let catalog = self.desktop.catalog();
        let provider = self.desktop.provider();
        let query = p.search.read(cx).value();
        let favorites = self.desktop.favorites();
        if let Some(c) = p.cache.borrow().as_ref()
            && c.generation == catalog.generation
            && c.provider.as_deref() == provider
            && c.favorites == favorites
            && c.tasks == p.tasks
            && c.query == query
        {
            return c.rows.clone();
        }
        let roles = if p.tasks { &[][..] } else { catalog.roles() };
        let mut rows =
            desktop::build_rows_with_roles(catalog.all(), roles, query, provider, favorites);
        if p.tasks && query.trim().is_empty() {
            rows.insert(0, ModelRow::ClearOverride);
        }
        let rows: Rc<[ModelRow]> = rows.into();
        p.cache.replace(Some(CatalogRows {
            generation: catalog.generation,
            provider: provider.map(str::to_owned),
            favorites: favorites.to_vec(),
            tasks: p.tasks,
            query: query.to_owned(),
            rows: rows.clone(),
        }));
        rows
    }

    fn providers(&self, p: &Picker, cx: &Context<Self>) -> Vec<(Option<String>, usize)> {
        let query = p.provider_filter.read(cx).value().trim().to_lowercase();
        let catalog = self.desktop.catalog();
        (query.is_empty())
            .then_some((None, catalog.all().len()))
            .into_iter()
            .chain(
                catalog
                    .providers()
                    .iter()
                    .filter(|(name, _)| {
                        query.is_empty()
                            || name.to_lowercase().contains(&query)
                            || catalog.provider_label(name).to_lowercase().contains(&query)
                    })
                    .map(|(name, n)| (Some(name.clone()), *n)),
            )
            .collect()
    }

    fn select_provider(&mut self, name: Option<String>, w: &mut Window, cx: &mut Context<Self>) {
        self.desktop.change_model(PickerAction::SetProvider(name));
        if let Some(p) = &mut self.picker {
            p.reset_results();
            p.search.update(cx, |s, cx| s.focus(w, cx));
        }
        cx.notify();
    }

    pub(super) fn model_key(
        &mut self,
        event: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.limit_key(event, w, cx) {
            return;
        }
        let Some(p) = &self.picker else { return };
        let key = &event.keystroke;
        let m = key.modifiers;
        let k = key.key.as_str();
        let filtering = p.provider_filter.read(cx).focused(w);
        let search = if filtering {
            &p.provider_filter
        } else {
            &p.search
        };
        if event.prefer_character_input || search.read(cx).composing() {
            return;
        }
        if (k == "escape" && !m.modified())
            || matches!(
                shortcuts::workspace(event),
                Some(Shortcut::Open(NativeAction::Models))
            )
        {
            if !event.is_held {
                self.dismiss_models(cx);
            }
            cx.stop_propagation();
            return;
        }
        if k == "tab" && !m.control && !m.alt && !m.platform && !m.function {
            let target = if filtering {
                &p.search
            } else {
                &p.provider_filter
            };
            target.update(cx, |s, cx| s.focus(w, cx));
            cx.stop_propagation();
            cx.notify();
            return;
        }
        let ctrl_only = m.control && !m.shift && !m.alt && !m.platform && !m.function;
        if ctrl_only && k == "t" {
            if !event.is_held
                && let Some(p) = &mut self.picker
            {
                p.tasks = !p.tasks;
                p.reset_results();
            }
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if ctrl_only
            && !p.tasks
            && let Ok(n) = k.parse::<usize>()
            && n > 0
        {
            cx.stop_propagation();
            if event.is_held {
                return;
            }
            let levels = self.desktop.bar().level_options(self.desktop.catalog());
            if let Some(level) = levels.into_iter().nth(n - 1) {
                self.desktop.change_model(PickerAction::Effort(level));
                self.dismiss_models(cx);
            }
            return;
        }
        let star = !filtering && ctrl_only && k == "d";
        let limits = !filtering && ctrl_only && k == "l";
        if !(star || limits)
            && (key.modifiers.modified()
                || !matches!(k, "up" | "down" | "pageup" | "pagedown" | "enter"))
        {
            return;
        }
        cx.stop_propagation();
        if event.is_held && (star || limits || k == "enter") {
            return;
        }
        if filtering {
            let providers = self.providers(p, cx);
            let Some(i) = navigate(k, Some(p.provider_index), providers.len()) else {
                return;
            };
            if k == "enter" {
                if let Some((name, _)) = providers.into_iter().nth(i) {
                    self.select_provider(name, w, cx);
                }
            } else if let Some(p) = &mut self.picker {
                p.provider_index = i;
                p.provider_scroll.scroll_to_item(i, ScrollStrategy::Nearest);
                cx.notify();
            }
            return;
        }
        let rows = self.model_rows(p, cx);
        let cat = self.desktop.catalog();
        use ModelRow::*;
        let choices: Vec<_> = rows
            .iter()
            .enumerate()
            .filter_map(|(i, r)| {
                matches!(
                    r,
                    Model(_) | Favorite(_) | Role(_) | ClearOverride | UnavailableFavorite(_)
                )
                .then_some(i)
            })
            .collect();
        let current = p
            .preview
            .or(p.highlighted)
            .and_then(|i| choices.iter().position(|&j| j == i));
        if current.is_none() && k == "enter" {
            // Never clear a task override implicitly. Signed-out favorites and
            // unconfigured roles may precede the first selectable search hit.
            if p.tasks
                && (p.search.read(cx).value().trim().is_empty()
                    || self.desktop.task_model_blocked().is_some())
            {
                return;
            }
            if let Some(selector) = rows.iter().find_map(|r| match r {
                Role(j) if cat.roles()[*j].model.is_some() => Some(cat.roles()[*j].selector()),
                Model(j) | Favorite(j) => Some(cat.all()[*j].selector.clone()),
                _ => None,
            }) {
                self.choose_model(p.tasks, selector, cx);
            }
            return;
        }
        let Some(rank) = navigate(k, current, choices.len()) else {
            return;
        };
        let i = choices[rank];
        if limits {
            if let Some(selector) = self.row_model(&rows[i]).map(|m| m.selector.clone()) {
                if let Some(p) = &mut self.picker {
                    p.highlighted = Some(i);
                    p.preview = None;
                    p.scroll.scroll_to_item(i, ScrollStrategy::Nearest);
                }
                self.open_limits(selector, w, cx);
            }
            return;
        }
        if star {
            let selector = match rows[i] {
                Model(j) | Favorite(j) => cat.all()[j].selector.clone(),
                UnavailableFavorite(j) => self.desktop.favorites()[j].clone(),
                _ => return,
            };
            self.desktop
                .change_model(PickerAction::ToggleFavorite(selector));
            if let Some(p) = &mut self.picker {
                p.reset_results();
            }
        } else if k == "enter" {
            if p.tasks && self.desktop.task_model_blocked().is_some() {
                return;
            }
            let selector = match rows[i] {
                Model(j) | Favorite(j) => cat.all()[j].selector.clone(),
                Role(j) if cat.roles()[j].model.is_some() => cat.roles()[j].selector(),
                ClearOverride if p.highlighted == Some(i) => String::new(),
                _ => return,
            };
            self.choose_model(p.tasks, selector, cx);
        } else if let Some(p) = &mut self.picker {
            p.highlighted = Some(i);
            p.preview = None;
            p.limits = None;
            p.scroll.scroll_to_item(i, ScrollStrategy::Nearest);
        }
        cx.notify();
    }

    /// The catalog model a row stands for.
    fn row_model(&self, row: &ModelRow) -> Option<&deck_core::omp::ModelInfo> {
        let cat = self.desktop.catalog();
        match row {
            ModelRow::Model(i) | ModelRow::Favorite(i) => cat.all().get(*i),
            ModelRow::Role(i) => cat.get(cat.roles()[*i].target()?.0),
            _ => None,
        }
    }

    pub(super) fn provider_panel(&self, p: &Picker, wide: bool, cx: &Context<Self>) -> Div {
        let providers = self.providers(p, cx);
        let index = p.provider_index;
        let empty = providers.is_empty();
        let list = crate::scrollbar::uniform(
            "provider-list-scroll",
            &p.provider_scroll,
            uniform_list(
                "provider-list",
                providers.len(),
                cx.processor(move |deck, range: std::ops::Range<usize>, window, cx| {
                    let focused = deck
                        .picker
                        .as_ref()
                        .is_some_and(|p| p.provider_filter.read(cx).focused(window));
                    range
                        .map(|i| {
                            let (name, count) = &providers[i];
                            let active = deck.desktop.provider() == name.as_deref();
                            let name = name.clone();
                            picker_option(("provider", i), active)
                                .w_full()
                                .h(px(32.))
                                .min_w_0()
                                .when(focused && i == index, |b| b.border_color(rgb(BLUE)))
                                .child(
                                    dock_text(
                                        name.as_deref()
                                            .map_or("All models", |id| {
                                                deck.desktop.catalog().provider_label(id)
                                            })
                                            .to_owned(),
                                    )
                                    .flex_1(),
                                )
                                .child(label(count.to_string()).flex_shrink_0())
                                .on_click(cx.listener(move |d, _, w, cx| {
                                    d.select_provider(name.clone(), w, cx)
                                }))
                        })
                        .collect::<Vec<_>>()
                }),
            )
            .track_scroll(&p.provider_scroll)
            .w_full()
            .flex_1()
            .min_h_0(),
        );
        column()
            .w(px(if wide { 196. } else { 152. }))
            .flex_shrink_0()
            .gap_2()
            .child(p.provider_filter.clone())
            .when(empty, |d| d.child(label("No providers")))
            .child(list)
            .child(
                crate::chrome::raised_button("all-providers")
                    .child("Clear filter")
                    .on_click(cx.listener(|d, _, w, cx| {
                        if let Some(p) = &d.picker {
                            p.provider_filter.update(cx, |s, cx| s.clear(cx));
                        }
                        d.select_provider(None, w, cx);
                    })),
            )
    }

    pub(super) fn model_preview(
        &self,
        p: &Picker,
        rows: &[ModelRow],
        wide: bool,
        cx: &Context<Self>,
    ) -> Div {
        use ModelRow::*;
        let cat = self.desktop.catalog();
        let editing = p
            .limits
            .as_ref()
            .and_then(|e| Some((e, cat.get(&e.selector)?)));
        let selected = p
            .preview
            .or(p.highlighted)
            .and_then(|i| rows.get(i))
            .or_else(|| {
                rows.iter().find(|r| {
                    matches!(r, Model(_) | Favorite(_) | Role(_) | UnavailableFavorite(_))
                })
            });
        let mut body = column().p_3().gap_2().flex_shrink_0();
        let model = match selected {
            _ if editing.is_some() => editing.map(|(_, m)| m),
            Some(row @ (Model(_) | Favorite(_))) => self.row_model(row),
            Some(row @ Role(i)) => {
                let role = &cat.roles()[*i];
                body = body.child(heading(role.selector())).child(label(
                    role.model
                        .clone()
                        .unwrap_or_else(|| "Role is not configured".into()),
                ));
                self.row_model(row)
            }
            Some(UnavailableFavorite(i)) => {
                body = body
                    .child(heading(self.desktop.favorites()[*i].clone()))
                    .child(
                        label("Not available now · Sign in or refresh the catalog")
                            .text_color(rgb(GOLD)),
                    );
                None
            }
            Some(ClearOverride) => {
                body = body.child(heading("Clear override")).child(label(
                    "Return task agents to the configured model or inherit this session’s model.",
                ));
                None
            }
            _ => {
                body = body.child(label("No model selected"));
                None
            }
        };
        if let Some(m) = model {
            body = body
                .child(
                    div()
                        .font_weight(FontWeight::BOLD)
                        .text_size(px(16.))
                        .child(if m.name.is_empty() {
                            m.id.clone()
                        } else {
                            m.name.clone()
                        }),
                )
                .child(label(m.selector.clone()).text_color(rgb(BLUE)));
            if let Some((edit, _)) = editing {
                body = body.child(self.limits_editor(edit, m, cx));
            } else if !m.thinking.is_empty()
                || m.reasoning == Some(true)
                || m.input.iter().any(|s| s == "image")
            {
                body = body.child(
                    row()
                        .flex_wrap()
                        .gap_1()
                        .when(m.reasoning == Some(true), |d| {
                            d.child(crate::inventory::pill("Reasoning", TEAL))
                        })
                        .when(m.input.iter().any(|s| s == "image"), |d| {
                            d.child(crate::inventory::pill("Vision", BLUE))
                        })
                        .children(
                            m.thinking
                                .iter()
                                .map(|s| crate::inventory::pill(s.clone(), INK)),
                        ),
                );
            }
            let facts = if editing.is_some() {
                Vec::new()
            } else {
                desktop::model_facts(m)
            };
            for (name, value) in facts {
                let included = name == "Price" && cat.included(m);
                let list = included && value.starts_with('$');
                body = body.child(
                    column()
                        .border_t_1()
                        .border_color(rgb(LINE))
                        .pt_1()
                        .gap_1()
                        .child(label(name))
                        .when(list, |d| d.child(crate::inventory::pill("Included", TEAL)))
                        .child(
                            div()
                                .text_size(px(13.))
                                .when(list, |d| d.line_through().text_color(rgb(MUTED)))
                                .child(if included && !list {
                                    "Included".into()
                                } else {
                                    value
                                }),
                        ),
                );
            }
            if editing.is_none() && m.limits.is_some() {
                let selector = m.selector.clone();
                body = body.child(
                    row().pt_1().child(
                        crate::chrome::raised_button("edit-limits")
                            .child(icon("\u{e29a}").text_size(px(13.)))
                            .child("Edit limits")
                            .on_click(cx.listener(move |d, _, w, cx| {
                                d.open_limits(selector.clone(), w, cx);
                            })),
                    ),
                );
            }
        }
        column()
            .rounded_lg()
            .border_1()
            .border_color(rgb(LINE))
            .bg(rgb(PANEL))
            .when(wide, |d| d.w(px(286.)).flex_shrink_0())
            .when(!wide, |d| {
                d.h(px(if editing.is_some() { 300. } else { 112. }))
                    .flex_shrink_1()
            })
            .child(
                column()
                    .id(("model-facts", p.preview.or(p.highlighted).unwrap_or(0)))
                    .flex_1()
                    .map(crate::scrollbar::vertical)
                    .child(body),
            )
    }
}
