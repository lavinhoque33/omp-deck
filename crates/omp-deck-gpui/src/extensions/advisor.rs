//! Settings → Advisor: the advisors of a project's or the user's `WATCHDOG.yml`.

use deck_core::omp::AdvisorScope;
use desktop::extensions::{Choice, EntryView, Flag, Text};
use gpui::{prelude::*, *};

use super::{picker::Target, *};
use crate::chrome::ink as rgb;

const SHARED_INSTRUCTIONS: &str = "advisor-shared-instructions";
const SHARED_NOTES: &str = "advisor-shared-notes";

fn key(uid: u64, what: &str) -> String {
    format!("advisor:{uid}:{what}")
}

impl Deck {
    pub(super) fn advisor_sync(&mut self, _w: &mut Window, cx: &mut Context<Self>) {
        if !self.desktop.extensions_omp_found() {
            return;
        }
        self.desktop.advisor_pump();
        let mut pushes: Vec<Push> = Vec::new();
        {
            let view = self.desktop.advisor_view();
            let fields = &mut self.extensions.fields;
            if view.ready {
                if let Some(t) = fields.sync(
                    SHARED_INSTRUCTIONS,
                    Some(view.instructions),
                    Kind::Block,
                    cx,
                ) {
                    pushes.push(Box::new(move |d| d.advisor_set_shared(Some(&t), None)));
                }
                if let Some(t) = fields.sync(
                    SHARED_NOTES,
                    Some(view.max_notes),
                    Kind::Line("unlimited"),
                    cx,
                ) {
                    pushes.push(Box::new(move |d| d.advisor_set_shared(None, Some(&t))));
                }
                for e in view.advisors.iter().filter(|e| e.open) {
                    let i = e.index;
                    let a = e.draft;
                    let plan: [(&str, &str, Kind, Text); 4] = [
                        ("name", a.name.as_str(), Kind::Line("name"), Text::Name),
                        (
                            "interval",
                            a.review_interval.as_str(),
                            Kind::Line("omp's default"),
                            Text::Interval,
                        ),
                        (
                            "notes",
                            a.max_notes.as_str(),
                            Kind::Line("omp's default"),
                            Text::MaxNotes,
                        ),
                        (
                            "instructions",
                            a.instructions.as_str(),
                            Kind::Block,
                            Text::Instructions,
                        ),
                    ];
                    for (what, stable, kind, field) in plan {
                        if let Some(t) = fields.sync(&key(e.uid, what), Some(stable), kind, cx) {
                            pushes.push(Box::new(move |d| d.advisor_set_text(i, field, &t)));
                        }
                    }
                }
            }
        }
        self.extensions_push(pushes);
    }

    pub(super) fn advisor_body(&self, cx: &Context<Self>) -> Div {
        let mut root = column().relative().flex_1().gap_2();
        if !self.desktop.extensions_omp_found() {
            return root.child(banner(
                "omp was not found: advisors are run by omp, install it to use this page.",
                GOLD,
            ));
        }
        let v = self.desktop.advisor_view();
        root = root.child(
            row()
                .gap_2()
                .child(heading("Advisor"))
                .child(div().flex_1())
                .child(
                    inactive_when(v.dirty, button("ext-advisor-reread").child("Reread")).on_click(
                        cx.listener(|d, _, _, cx| {
                            d.desktop.advisor_reread();
                            cx.notify();
                        }),
                    ),
                ),
        );
        if v.enabled == Some(false) {
            root = root.child(
                banner(
                    "Advisors are switched off in omp (advisor.enabled): saved advisors do not run.",
                    GOLD,
                )
                .child(button("ext-advisor-setting").child("Open setting").on_click(
                    cx.listener(|d, _, _, cx| {
                        d.desktop.advisor_open_setting();
                        cx.notify();
                    }),
                )),
            );
        }
        if let Some(f) = &v.foreign {
            root = root.child(
                banner(
                    format!(
                        "Unsaved changes to {} are still open; the active tab uses {}.",
                        f.theirs, f.ours
                    ),
                    GOLD,
                )
                .child(
                    button("ext-advisor-foreign-save")
                        .child("Save them")
                        .on_click(cx.listener(|d, _, _, cx| {
                            d.desktop.advisor_save();
                            cx.notify();
                        })),
                )
                .child(
                    button("ext-advisor-foreign-drop")
                        .child("Discard them")
                        .on_click(cx.listener(|d, _, _, cx| {
                            d.desktop.advisor_discard();
                            cx.notify();
                        })),
                ),
            );
        }
        let can_switch = v.has_project && !v.dirty;
        let scopes = [AdvisorScope::Project, AdvisorScope::User]
            .into_iter()
            .map(|s| {
                (
                    SharedString::from(match s {
                        AdvisorScope::Project => "Project",
                        AdvisorScope::User => "User",
                    }),
                    v.scope == s,
                    s,
                )
            })
            .collect();
        let mut scope_row = row().gap_2().child(label("Document"));
        scope_row = scope_row.child(div().when(!can_switch, |d| d.opacity(0.5)).child(chips(
            "ext-advisor-scope",
            scopes,
            cx,
            move |d, s, _| {
                if can_switch {
                    d.desktop.advisor_set_scope(s);
                }
            },
        )));
        if let Some(p) = &v.path {
            scope_row = scope_row.child(label(p.clone()).truncate());
        }
        if v.new_file {
            scope_row = scope_row.child(tag("empty document", MUTED));
        }
        if v.path.is_some() {
            scope_row = scope_row.child(button("ext-advisor-copy").child("Copy path").on_click(
                cx.listener(|d, _, _, cx| {
                    d.desktop.advisor_copy_path();
                    cx.notify();
                }),
            ));
        }
        root = root.child(scope_row);
        if !v.has_project {
            root = root.child(label(
                "Open a session tab to edit a project's advisors; only the user document is available.",
            ));
        } else if v.dirty {
            root = root.child(label("Save or revert before switching document."));
        }
        if v.loading {
            root = root.child(label("Loading…"));
        }
        if let Some(e) = v.load_error {
            root = root.child(
                banner(format!("Could not read the advisors: {e}"), DANGER).child(
                    button("ext-advisor-retry")
                        .child("Retry")
                        .on_click(cx.listener(|d, _, _, cx| {
                            d.desktop.advisor_reread();
                            cx.notify();
                        })),
                ),
            );
        }
        if !v.ready {
            return root;
        }
        for w in v.warnings {
            root = root.child(banner(w.clone(), GOLD));
        }
        for (error, text) in &v.issues {
            root = root.child(banner(text.clone(), if *error { DANGER } else { GOLD }));
        }
        let fields = &self.extensions.fields;
        let mut list = column()
            .id("ext-advisor-list")
            .overflow_y_scroll()
            .flex_1()
            .gap_2()
            .child(caption("Instructions shared by every advisor"))
            .child(fields.element(SHARED_INSTRUCTIONS))
            .child(caption("Notes kept per advisor (all advisors)"))
            .child(fields.element(SHARED_NOTES));
        if v.max_notes_invalid {
            list = list.child(label("Whole number expected").text_color(rgb(DANGER)));
        }
        list = list.child(caption(format!("Advisors ({})", v.advisors.len())));
        for e in &v.advisors {
            list = list.child(self.advisor_card(e, cx));
        }
        list =
            list.child(
                row().child(button("ext-advisor-add").child("+ Add advisor").on_click(
                    cx.listener(|d, _, _, cx| {
                        d.desktop.advisor_add();
                        cx.notify();
                    }),
                )),
            );
        let can = v.dirty && !v.saving;
        root = root.child(list).child(
            row()
                .gap_2()
                .pt_2()
                .border_t_1()
                .border_color(rgb(LINE))
                .child(
                    inactive_when(
                        !can,
                        button("ext-advisor-save")
                            .child("Save")
                            .text_color(rgb(if can { TEAL } else { MUTED })),
                    )
                    .on_click(cx.listener(move |d, _, _, cx| {
                        if can {
                            d.desktop.advisor_save();
                        }
                        cx.notify();
                    })),
                )
                .child(
                    inactive_when(!can, button("ext-advisor-revert").child("Revert")).on_click(
                        cx.listener(move |d, _, _, cx| {
                            if can {
                                d.desktop.advisor_revert();
                            }
                            cx.notify();
                        }),
                    ),
                )
                .child(label(if v.saving {
                    "Saving…"
                } else if v.dirty {
                    "Unsaved changes"
                } else if v.live_tab {
                    "Saved advisors apply to the open session."
                } else {
                    ""
                })),
        );
        if let Some(del) = &v.confirm_delete {
            root = root.child(overlay(
                dialog("ext-advisor-delete", 460.)
                    .child(heading("Delete the file?"))
                    .child(label(format!(
                        "No advisor is left, so saving deletes {} ({} document).",
                        del.path,
                        match del.scope {
                            AdvisorScope::Project => "project",
                            AdvisorScope::User => "user",
                        }
                    )))
                    .child(
                        row()
                            .justify_end()
                            .child(button("ext-advisor-del-no").child("Cancel").on_click(
                                cx.listener(|d, _, _, cx| {
                                    d.desktop.advisor_cancel_delete();
                                    cx.notify();
                                }),
                            ))
                            .child(
                                button("ext-advisor-del-yes")
                                    .child("Delete")
                                    .text_color(rgb(DANGER))
                                    .on_click(cx.listener(|d, _, _, cx| {
                                        d.desktop.advisor_confirm_delete();
                                        cx.notify();
                                    })),
                            ),
                    ),
            ));
        }
        root
    }

    fn advisor_card(&self, e: &EntryView, cx: &Context<Self>) -> Div {
        let i = e.index;
        let a = e.draft;
        let fields = &self.extensions.fields;
        let mut head = row()
            .gap_2()
            .child(
                button(("ext-adv-toggle", i))
                    .flex_1()
                    .child(if e.open { "▾" } else { "▸" })
                    .child(div().truncate().child(e.title.clone()))
                    .on_click(cx.listener(move |d, _, _, cx| {
                        d.desktop.advisor_toggle(i);
                        cx.notify();
                    })),
            )
            .child(label(e.model.clone()));
        match a.enabled {
            Some(false) => head = head.child(tag("off", MUTED)),
            Some(true) => head = head.child(tag("on", TEAL)),
            None => {}
        }
        head = head.child(
            button(("ext-adv-remove", i))
                .child("Remove")
                .text_color(rgb(DANGER))
                .on_click(cx.listener(move |d, _, _, cx| {
                    d.desktop.advisor_remove(i);
                    cx.notify();
                })),
        );
        let mut card = column()
            .p_3()
            .gap_2()
            .rounded_lg()
            .border_1()
            .border_color(rgb(LINE))
            .child(head);
        if !e.open {
            return card;
        }
        let uid = e.uid;
        let (current, level, has_model) = (e.current.clone(), e.level.clone(), a.model.is_some());
        card =
            card.child(self.advisor_flags(i, uid, "enabled", Flag::Enabled, a.enabled, cx))
                .child(caption("Name"))
                .child(fields.element(&key(uid, "name")))
                .child(caption("Model"))
                .child(
                    row()
                        .gap_2()
                        .child(div().truncate().child(e.model.clone()))
                        .child(button(("ext-adv-model", i)).child("Change…").on_click(
                            cx.listener(move |d, _, w, cx| {
                                d.extensions_open_picker(
                                    Target::Advisor(i),
                                    current.clone(),
                                    level.clone(),
                                    has_model,
                                    w,
                                    cx,
                                );
                            }),
                        )),
                )
                .child(caption("Review mode"))
                .child(advisor_choice(
                    i,
                    uid,
                    "mode",
                    Choice::ReviewMode,
                    a.review_mode.as_deref(),
                    cx,
                ))
                .child(caption("Review interval"))
                .child(fields.element(&key(uid, "interval")))
                .when(e.interval_invalid, |c| {
                    c.child(label("Whole number expected").text_color(rgb(DANGER)))
                })
                .child(caption("Sync backlog"))
                .child(advisor_choice(
                    i,
                    uid,
                    "backlog",
                    Choice::SyncBacklog,
                    a.sync_backlog.as_deref(),
                    cx,
                ))
                .child(caption("Notes kept"))
                .child(fields.element(&key(uid, "notes")))
                .when(e.notes_invalid, |c| {
                    c.child(label("Whole number expected").text_color(rgb(DANGER)))
                })
                .child(caption("Scope"))
                .child(advisor_choice(
                    i,
                    uid,
                    "scope",
                    Choice::Scope,
                    a.scope.as_deref(),
                    cx,
                ))
                .child(caption("Include reasoning"))
                .child(self.advisor_flags(
                    i,
                    uid,
                    "reasoning",
                    Flag::Reasoning,
                    a.include_reasoning,
                    cx,
                ))
                .child(caption("Tools"));
        let default = e.tools_default;
        card = card.child(chips(
            format!("ext-adv-tools-{uid}"),
            vec![
                ("omp's default".into(), default, true),
                ("Custom list".into(), !default, false),
            ],
            cx,
            move |d, v: bool, _| d.desktop.advisor_tools_default(i, v),
        ));
        if !default {
            let mut tools = row().flex_wrap().gap_1();
            for (ti, t) in e.tools.iter().enumerate() {
                let (name, on) = (t.name.clone(), t.on);
                tools = tools.child(
                    button(SharedString::from(format!("ext-adv-tool-{uid}-{ti}")))
                        .child(format!(
                            "{} {}{}",
                            if on { "☑" } else { "☐" },
                            t.name,
                            if t.extra { " (unknown)" } else { "" }
                        ))
                        .when(on, |b| b.text_color(rgb(TEAL)))
                        .on_click(cx.listener(move |d, _, _, cx| {
                            d.desktop.advisor_tool(i, &name, !on);
                            cx.notify();
                        })),
                );
            }
            card = card.child(tools);
        }
        card.child(caption("Instructions"))
            .child(fields.element(&key(uid, "instructions")))
    }

    fn advisor_flags(
        &self,
        i: usize,
        uid: u64,
        what: &str,
        flag: Flag,
        value: Option<bool>,
        cx: &Context<Self>,
    ) -> Div {
        let items = vec![
            ("default".into(), value.is_none(), None),
            ("on".into(), value == Some(true), Some(true)),
            ("off".into(), value == Some(false), Some(false)),
        ];
        row().gap_2().child(chips(
            format!("ext-adv-flag-{what}-{uid}"),
            items,
            cx,
            move |d, v: Option<bool>, _| d.desktop.advisor_set_flag(i, flag, v),
        ))
    }
}

fn advisor_choice(
    i: usize,
    uid: u64,
    what: &str,
    field: Choice,
    current: Option<&str>,
    cx: &Context<Deck>,
) -> Div {
    let mut items: Vec<(SharedString, bool, Option<String>)> =
        vec![("default".into(), current.is_none(), None)];
    items.extend(field.options().iter().map(|o| {
        (
            SharedString::from(*o),
            current == Some(*o),
            Some((*o).to_owned()),
        )
    }));
    chips(
        format!("ext-adv-{what}-{uid}"),
        items,
        cx,
        move |d, v: Option<String>, _| d.desktop.advisor_set_choice(i, field, v.as_deref()),
    )
}
