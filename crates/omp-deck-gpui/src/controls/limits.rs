//! The model picker's limits editor: where one model compacts and how large its context window is.

use super::*;
use deck_core::omp::{ModelInfo, ModelLimits};
use deck_service::statusfmt::fmt_tokens;
use desktop::{Limit, LimitState};

pub(super) struct LimitEdit {
    pub(super) selector: String,
    fields: [(Limit, Entity<Search>); 2],
}

impl LimitEdit {
    pub(super) fn inputs(&self) -> [&Entity<Search>; 2] {
        self.fields.each_ref().map(|(_, field)| field)
    }
}

fn title(limit: Limit) -> &'static str {
    match limit {
        Limit::Compact => "Compact at",
        Limit::Window => "Context window",
    }
}

/// The model has a limit of its own.
pub(super) fn customized(l: &ModelLimits) -> bool {
    l.own.is_some() || l.own_window.is_some()
}

fn window_text(l: &ModelLimits) -> String {
    let count = |n: Option<u64>| n.map_or_else(|| "unknown".to_owned(), fmt_tokens);
    match l.own_window {
        None => "From omp's catalog".to_owned(),
        // omp can hold a model below the window models.yml asks for.
        Some(own) if l.window != Some(own) => format!(
            "models.yml asks for {}; omp uses {}",
            fmt_tokens(own),
            count(l.window)
        ),
        Some(_) => match l.catalog_window {
            Some(n) => format!("Set in models.yml · catalog: {}", fmt_tokens(n)),
            None => "Set in models.yml".to_owned(),
        },
    }
}

impl Deck {
    pub(super) fn open_limits(&mut self, selector: String, w: &mut Window, cx: &mut Context<Self>) {
        let Some(limits) = self
            .desktop
            .catalog()
            .get(&selector)
            .and_then(|m| m.limits.clone())
        else {
            return;
        };
        self.desktop.change_model(PickerAction::ForgetLimit);
        let fields = [
            (Limit::Compact, "600k or 80%", "\u{e1bf}"),
            (Limit::Window, "400k or 1m", "\u{e29a}"),
        ]
        .map(|(limit, placeholder, glyph)| {
            let field = cx.new(|cx| {
                let mut f = Search::with_glyph(placeholder, glyph, cx);
                f.populate(&desktop::limit_text(&limits, limit), cx);
                f
            });
            cx.subscribe(&field, |d, _, _: &Changed, cx| {
                d.desktop.change_model(PickerAction::ForgetLimit);
                cx.notify();
            })
            .detach();
            (limit, field)
        });
        fields[0].1.update(cx, |f, cx| f.focus_and_select(w, cx));
        if let Some(p) = &mut self.picker {
            p.limits = Some(LimitEdit { selector, fields });
        }
        cx.notify();
    }

    pub(super) fn close_limits(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.desktop.change_model(PickerAction::ForgetLimit);
        if let Some(p) = &mut self.picker {
            p.limits = None;
            p.search.update(cx, |s, cx| s.focus(w, cx));
        }
        cx.notify();
    }

    fn save_limit(&mut self, limit: Limit, cx: &mut Context<Self>) {
        let Some(edit) = self.picker.as_ref().and_then(|p| p.limits.as_ref()) else {
            return;
        };
        let Some((_, field)) = edit.fields.iter().find(|(l, _)| *l == limit) else {
            return;
        };
        let warned = matches!(
            self.desktop.limit_state(&edit.selector, limit),
            Some(LimitState::Confirm { .. })
        );
        let action = if warned {
            PickerAction::ConfirmLimit
        } else {
            PickerAction::SetLimit {
                selector: edit.selector.clone(),
                limit,
                text: field.read(cx).value().to_owned(),
            }
        };
        self.desktop.change_model(action);
        cx.notify();
    }

    /// Keys while the editor is open; `false`: the picker's own keys apply.
    pub(super) fn limit_key(
        &mut self,
        event: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(edit) = self.picker.as_ref().and_then(|p| p.limits.as_ref()) else {
            return false;
        };
        let focused = edit.fields.iter().position(|(_, f)| f.read(cx).focused(w));
        let k = &event.keystroke;
        if event.prefer_character_input
            || focused.is_some_and(|i| edit.fields[i].1.read(cx).composing())
        {
            return focused.is_some();
        }
        if k.key == "escape" && !k.modifiers.modified() {
            if !event.is_held {
                self.close_limits(w, cx);
            }
            cx.stop_propagation();
            return true;
        }
        let Some(i) = focused else { return false };
        if matches!(
            shortcuts::workspace(event),
            Some(Shortcut::Open(NativeAction::Models))
        ) {
            return false;
        }
        match k.key.as_str() {
            "tab" => {
                let next = edit.fields[1 - i].1.clone();
                next.update(cx, |f, cx| f.focus_and_select(w, cx));
            }
            "enter" if !event.is_held => {
                let limit = edit.fields[i].0;
                self.save_limit(limit, cx);
            }
            "enter" => {}
            // Typing and editing belong to the field.
            _ => return true,
        }
        cx.stop_propagation();
        cx.notify();
        true
    }

    /// The editor, in place of the model's facts.
    pub(super) fn limits_editor(&self, edit: &LimitEdit, m: &ModelInfo, cx: &Context<Self>) -> Div {
        let Some(l) = &m.limits else {
            return column();
        };
        column()
            .gap_2()
            .children(edit.fields.iter().map(|(limit, field)| {
                let limit = *limit;
                let state = self.desktop.limit_state(&m.selector, limit);
                let saving = self.desktop.limit_saving();
                let (now, about, own) = match limit {
                    Limit::Compact => (
                        l.tokens.map_or_else(|| "off".to_owned(), fmt_tokens),
                        desktop::compaction_text(m, l),
                        l.own.is_some(),
                    ),
                    Limit::Window => (
                        l.window.map_or_else(|| "unknown".to_owned(), fmt_tokens),
                        window_text(l),
                        l.own_window.is_some(),
                    ),
                };
                let above = (limit == Limit::Window)
                    .then(|| desktop::parse_tokens(field.read(cx).value()))
                    .flatten()
                    .zip(l.catalog_window)
                    .filter(|(typed, catalog)| typed > catalog);
                let id = |what: &str| SharedString::from(format!("limit-{what}-{limit:?}"));
                let idle = |b: Stateful<Div>, reset: bool| {
                    if saving {
                        return b.opacity(0.5).cursor_default();
                    }
                    b.on_click(cx.listener(move |d, _, w, cx| {
                        if reset
                            && let Some(edit) = d.picker.as_ref().and_then(|p| p.limits.as_ref())
                            && let Some((_, f)) = edit.fields.iter().find(|(l, _)| *l == limit)
                        {
                            f.clone().update(cx, |f, cx| {
                                f.populate("", cx);
                                f.focus(w, cx);
                            });
                            d.desktop.change_model(PickerAction::ForgetLimit);
                        }
                        d.save_limit(limit, cx);
                    }))
                };
                let warned = matches!(state, Some(LimitState::Confirm { .. }));
                column()
                    .p_2()
                    .gap(px(6.))
                    .rounded_lg()
                    .border_1()
                    .border_color(rgb(LINE))
                    .child(
                        row()
                            .justify_between()
                            .child(heading(title(limit)).text_size(px(13.)))
                            .child(crate::chrome::info_badge(now).flex_shrink_0()),
                    )
                    .child(label(about))
                    .child(field.clone())
                    .when_some(above, |d, (_, catalog)| {
                        d.child(
                            label(format!(
                                "Above the {} omp's catalog lists. The provider may reject \
                                 prompts past its real limit.",
                                fmt_tokens(catalog)
                            ))
                            .text_color(rgb(GOLD)),
                        )
                    })
                    .children(state.map(|s| match s {
                        LimitState::Saving => label("Saving…"),
                        LimitState::Confirm { warning, .. } => {
                            label(warning.clone()).text_color(rgb(GOLD))
                        }
                        LimitState::Failed(e) => label(e.clone()).text_color(rgb(0xff8e9e)),
                    }))
                    .child(
                        row()
                            .gap(px(6.))
                            .child(idle(
                                crate::chrome::accent_button(id("save")).child(if warned {
                                    "Save anyway"
                                } else {
                                    "Save"
                                }),
                                false,
                            ))
                            .when(own, |d| {
                                d.child(idle(
                                    crate::chrome::neutral_button(id("reset"))
                                        .child("Reset")
                                        .tooltip(crate::inventory::tip(match limit {
                                            Limit::Compact => {
                                                "Drop this model's own point and follow omp's setting"
                                            }
                                            Limit::Window => "Use the window of omp's catalog again",
                                        })),
                                    true,
                                ))
                            }),
                    )
            }))
            .child(label(
                "Running sessions follow. The window is saved in omp's models.yml after a backup copy.",
            ))
            .child(
                row().child(
                    crate::chrome::neutral_button("limits-done")
                        .child("Back to details")
                        .on_click(cx.listener(|d, _, w, cx| d.close_limits(w, cx))),
                ),
            )
    }
}
