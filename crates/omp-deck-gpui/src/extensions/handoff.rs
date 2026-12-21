//! Handoff destinations are concrete catalog models, never aliases or session switches.
use super::{picker::Target, *};
use crate::inventory::tip;
use deck_core::config::{HandoffRule, HandoffTarget};
use desktop::PreferenceChange;

impl Deck {
    pub(super) fn handoff_pick(
        &mut self,
        target: Target,
        model: String,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match target {
            Target::HandoffSource => {
                // Do not save a half-configured rule if the second picker is dismissed.
                if self
                    .desktop
                    .preferences()
                    .handoff
                    .rules
                    .contains_key(&model)
                {
                    self.extensions.handoff_source = Some(model);
                } else {
                    self.extensions_open_picker(
                        Target::HandoffTarget(model, 0),
                        None,
                        None,
                        false,
                        w,
                        cx,
                    );
                    return;
                }
            }
            Target::HandoffTarget(source, i) => {
                let mut next = self.desktop.preferences().handoff.clone();
                let rule = next
                    .rules
                    .entry(source.clone())
                    .or_insert_with(|| HandoffRule {
                        targets: Vec::new(),
                        session_fallback: true,
                    });
                if i == rule.targets.len() {
                    rule.targets.push(HandoffTarget {
                        model,
                        effort: None,
                    });
                } else if let Some(old) = rule.targets.get_mut(i)
                    && old.model != model
                {
                    *old = HandoffTarget {
                        model,
                        effort: None,
                    };
                } else {
                    return;
                }
                self.extensions.handoff_source = Some(source);
                self.desktop
                    .change_preference(PreferenceChange::Handoff(next));
            }
            _ => return,
        }
        self.focus_configuration(w, cx);
    }

    fn edit_handoff(
        &mut self,
        source: &str,
        edit: impl FnOnce(&mut HandoffRule),
        cx: &mut Context<Self>,
    ) {
        let mut next = self.desktop.preferences().handoff.clone();
        let Some(rule) = next.rules.get_mut(source) else {
            return;
        };
        edit(rule);
        if rule.targets.is_empty() {
            next.rules.remove(source);
            self.extensions.handoff_source = None;
        }
        self.desktop
            .change_preference(PreferenceChange::Handoff(next));
        cx.notify();
    }

    pub(crate) fn handoff_editor(&self, cx: &Context<Self>) -> Div {
        let config = &self.desktop.preferences().handoff;
        let selected = self
            .extensions
            .handoff_source
            .as_ref()
            .and_then(|s| config.rules.get_key_value(s))
            .or_else(|| config.rules.first_key_value());
        let add = raised_button("handoff-add")
            .child("Add session model…")
            .on_click(cx.listener(|d, _, w, cx| {
                d.extensions_open_picker(Target::HandoffSource, None, None, false, w, cx)
            }));
        let Some((source, rule)) = selected else {
            return row()
                .gap_3()
                .flex_wrap()
                .child(add)
                .child(label("No rules. All sessions use omp’s handoff model."));
        };
        let mut sources = column().w(px(236.)).max_w_full().gap_1().child(add);
        for (i, key) in config.rules.keys().enumerate() {
            let name = key.clone();
            sources = sources.child(
                choice(("handoff-source", i), key == source)
                    .w_full()
                    .min_w_0()
                    .child(div().truncate().child(key.clone()))
                    .tooltip(tip(key))
                    .on_click(cx.listener(move |d, _, _, cx| {
                        d.extensions.handoff_source = Some(name.clone());
                        cx.notify();
                    })),
            );
        }
        let mut chain = column()
            .flex_1()
            .min_w(px(290.))
            .gap_2()
            .child(heading(source.clone()));
        let picker = |i: usize, current: Option<String>, text: &'static str| {
            let key = source.clone();
            raised_button(("handoff-pick", i))
                .child(text)
                .on_click(cx.listener(move |d, _, w, cx| {
                    d.extensions_open_picker(
                        Target::HandoffTarget(key.clone(), i),
                        current.clone(),
                        None,
                        false,
                        w,
                        cx,
                    );
                }))
        };
        let count = rule.targets.len();
        for (i, target) in rule.targets.iter().enumerate() {
            let position = if i == 0 {
                "Primary".to_owned()
            } else {
                format!("Fallback {i}")
            };
            let mut line = row()
                .gap_2()
                .flex_wrap()
                .child(info_badge(position))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(115.))
                        .id(("handoff-name", i))
                        .truncate()
                        .child(target.model.clone())
                        .tooltip(tip(&target.model)),
                )
                .child(picker(i, Some(target.model.clone()), "Change…"));
            for (show, to, text, desc) in [
                (i > 0, i.saturating_sub(1), "↑", "Move earlier"),
                (i + 1 < count, i + 1, "↓", "Move later"),
            ] {
                if show {
                    let key = source.clone();
                    line = line.child(
                        raised_button((desc, i))
                            .child(text)
                            .tooltip(tip(desc))
                            .on_click(cx.listener(move |d, _, _, cx| {
                                d.edit_handoff(&key, |r| r.targets.swap(i, to), cx)
                            })),
                    );
                }
            }
            let key = source.clone();
            line = line.child(
                raised_button(("handoff-remove", i))
                    .child(if count == 1 { "Remove rule" } else { "Remove" })
                    .on_click(cx.listener(move |d, _, _, cx| {
                        d.edit_handoff(
                            &key,
                            |r| {
                                r.targets.remove(i);
                            },
                            cx,
                        )
                    })),
            );
            let entry = column()
                .gap_1()
                .pt_2()
                .border_t_1()
                .border_color(rgb(LINE))
                .child(line);
            if target.model == *source {
                chain = chain.child(entry.child(label(
                    "Session model · omp’s own context and thinking level",
                )));
                continue;
            }
            let model = self.desktop.catalog().get(&target.model);
            let mut levels = row().flex_wrap().gap_1().child(label("Thinking"));
            for (j, level) in std::iter::once(None)
                .chain(
                    desktop::level_options(model)
                        .into_iter()
                        .filter(|s| s != "auto" && s != "persistent")
                        .map(Some),
                )
                .enumerate()
            {
                let key = source.clone();
                levels = levels.child(
                    choice(("handoff-level", i * 32 + j), target.effort == level)
                        .child(level.clone().unwrap_or_else(|| "Inherit".into()))
                        .on_click(cx.listener(move |d, _, _, cx| {
                            d.edit_handoff(&key, |r| r.targets[i].effort.clone_from(&level), cx)
                        })),
                );
            }
            if model.is_none() {
                levels = levels.child(
                    label(format!(
                        "{} · Not in current catalog",
                        target.effort.as_deref().unwrap_or("Inherit")
                    ))
                    .text_color(rgb(GOLD)),
                );
            }
            chain = chain.child(entry.child(levels));
        }
        let key = source.clone();
        let last = crate::preferences::widgets::switch("handoff-last", rule.session_fallback, true)
            .on_click(cx.listener(move |d, _, _, cx| {
                d.edit_handoff(&key, |r| r.session_fallback = !r.session_fallback, cx)
            }));
        let footer = row()
            .gap_2()
            .flex_wrap()
            .child(picker(count, None, "Add fallback…"))
            .child(div().flex_1())
            .child(label("Use session model as last resort"))
            .child(last);
        chain = chain.child(footer).when(!config.enabled, |c| {
            c.child(
                label(
                    "Rules are saved but inactive. Enable custom handoff models above to use them.",
                )
                .text_color(rgb(GOLD)),
            )
        });
        row()
            .items_start()
            .flex_wrap()
            .gap_3()
            .w_full()
            .child(sources)
            .child(chain)
    }
}
