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

fn text_fields<'a>(e: &EntryView<'a>) -> [(&'static str, Kind, Text, &'a str); 4] {
    let a = e.draft;
    [
        ("name", Kind::Line("name"), Text::Name, &a.name),
        (
            "interval",
            Kind::Line("omp's default"),
            Text::Interval,
            &a.review_interval,
        ),
        (
            "notes",
            Kind::Line("omp's default"),
            Text::MaxNotes,
            &a.max_notes,
        ),
        (
            "instructions",
            Kind::Block,
            Text::Instructions,
            &a.instructions,
        ),
    ]
}

pub(super) fn advisor_modified(view: &desktop::extensions::AdvisorView<'_>) -> bool {
    view.dirty || (view.ready && !view.new_file)
}

impl Deck {
    pub(super) fn flush_advisor_fields(&mut self, cx: &App) {
        let v = self.desktop.advisor_view();
        if !v.ready {
            return;
        }
        let fields = &mut self.extensions.fields;
        let instructions = fields.pending(SHARED_INSTRUCTIONS, cx);
        let max_notes = fields.pending(SHARED_NOTES, cx);
        let mut pushes: Vec<Push> = Vec::new();
        for e in v.advisors.iter().filter(|e| e.open) {
            let i = e.index;
            for (what, _, field, _) in text_fields(e) {
                if let Some(text) = fields.pending(&key(e.uid, what), cx) {
                    pushes.push(Box::new(move |d| d.advisor_set_text(i, field, &text)));
                }
            }
        }
        if instructions.is_some() || max_notes.is_some() {
            self.desktop
                .advisor_set_shared(instructions.as_deref(), max_notes.as_deref());
        }
        self.extensions_push(pushes);
    }

    pub(super) fn advisor_sync(&mut self, _w: &mut Window, cx: &mut Context<Self>) {
        if !self.desktop.extensions_omp_found() {
            return;
        }
        self.desktop.advisor_pump();
        if let Some((uid, title)) = &self.extensions.advisor_reveal {
            let v = self.desktop.advisor_view();
            if !v.loading {
                let entry = v
                    .advisors
                    .iter()
                    .find(|e| e.uid == *uid && e.title == *title)
                    .or_else(|| v.advisors.iter().find(|e| e.title == *title));
                self.extensions.advisor_focus = entry.map(|e| e.uid);
                self.extensions.advisor_reveal = None;
                if let Some(index) = entry.filter(|e| !e.open).map(|e| e.index) {
                    self.desktop.advisor_toggle(index);
                }
            }
        }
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
                    for (what, kind, field, stable) in text_fields(e) {
                        if let Some(t) = fields.sync(&key(e.uid, what), Some(stable), kind, cx) {
                            pushes.push(Box::new(move |d| d.advisor_set_text(i, field, &t)));
                        }
                    }
                }
            }
        }
        self.extensions_push(pushes);
    }

    pub(super) fn advisor_body(&self, modified: bool, cx: &Context<Self>) -> Div {
        let mut root = column().relative().flex_1().min_h_0().gap_2();
        if !self.desktop.extensions_omp_found() {
            return root.child(banner(
                "omp was not found: advisors are run by omp, install it to use this page.",
                GOLD,
            ));
        }
        let v = self.desktop.advisor_view();
        root = root.child(
            row()
                .flex_shrink_0()
                .gap_2()
                .when(v.dirty, |r| r.child(tag("Unsaved", GOLD)))
                .when(v.enabled == Some(false), |r| {
                    r.child(tag("Disabled", MUTED))
                })
                .child(div().flex_1())
                .child(
                    inactive_when(
                        v.dirty,
                        crate::chrome::raised_button("ext-advisor-reread").child("Reread"),
                    )
                    .on_click(cx.listener(|d, _, _, cx| {
                        d.desktop.advisor_reread();
                        cx.notify();
                    })),
                ),
        );
        if v.enabled == Some(false) {
            root = root.child(
                banner(
                    "Advisors are switched off in omp (advisor.enabled): saved advisors do not run.",
                    GOLD,
                )
                .child(crate::chrome::raised_button("ext-advisor-setting").child("Open setting").on_click(
                    cx.listener(|d, _, _, cx| {
                        d.flush_advisor_fields(cx);
                        d.desktop.advisor_open_setting();
                        d.find_catalog_setting(desktop::extensions::ENABLE_KEY, cx);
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
                    crate::chrome::raised_button("ext-advisor-foreign-save")
                        .child("Save them")
                        .on_click(cx.listener(|d, _, _, cx| {
                            d.flush_advisor_fields(cx);
                            d.desktop.advisor_save();
                            cx.notify();
                        })),
                )
                .child(
                    crate::chrome::raised_button("ext-advisor-foreign-drop")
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
                        AdvisorScope::User => "Global",
                    }),
                    v.scope == s,
                    s,
                )
            })
            .collect();
        let mut scope_row = row().flex_wrap().gap_2().child(label("Document"));
        scope_row = scope_row.child(div().when(!can_switch, |d| d.opacity(0.5)).child(chips(
            "ext-advisor-scope",
            scopes,
            cx,
            move |d, s, cx| {
                if can_switch {
                    d.flush_advisor_fields(cx);
                    if !d.desktop.advisor_view().dirty {
                        d.extensions.advisor_focus = None;
                        d.desktop.advisor_set_scope(s);
                    }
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
            scope_row = scope_row.child(
                crate::chrome::raised_button("ext-advisor-copy")
                    .child("Copy path")
                    .on_click(cx.listener(|d, _, _, cx| {
                        d.desktop.advisor_copy_path();
                        cx.notify();
                    })),
            );
        }
        root = root.child(scope_row);
        if !v.has_project {
            root = root.child(label(
                "Open a session tab to edit a project's advisors; only the global document is available.",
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
                    crate::chrome::raised_button("ext-advisor-retry")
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
        if modified && !advisor_modified(&v) {
            return root.child(label("No modified advisor document in this scope."));
        }
        let fields = &self.extensions.fields;
        let focus = self.extensions.advisor_focus;
        let mut list = column()
            .id("ext-advisor-list")
            .map(crate::scrollbar::vertical)
            .flex_1()
            .min_h_0()
            .gap_2()
            .when(focus.is_none(), |list| {
                list.child(caption("Instructions shared by every advisor").flex_shrink_0())
                    .child(self.instructions_field(SHARED_INSTRUCTIONS, v.instructions, cx))
                    .child(caption("Notes kept per advisor (all advisors)").flex_shrink_0())
                    .child(fields.element(SHARED_NOTES))
            })
            .when(focus.is_some(), |list| {
                list.child(
                    row().flex_shrink_0().child(
                        crate::chrome::raised_button("ext-advisor-show-all")
                            .child("Show all")
                            .on_click(cx.listener(|d, _, _, cx| {
                                d.extensions.advisor_focus = None;
                                cx.notify();
                            })),
                    ),
                )
            });
        if v.max_notes_invalid && focus.is_none() {
            list = list.child(label("Whole number expected").text_color(rgb(DANGER)));
        }
        if focus.is_none() {
            list = list.child(caption(format!("Advisors ({})", v.advisors.len())).flex_shrink_0());
        }
        for e in &v.advisors {
            if focus.is_none_or(|uid| uid == e.uid) {
                list = list.child(self.advisor_card(e, cx).flex_shrink_0());
            }
        }
        list = list.child(
            row().child(
                crate::chrome::raised_button("ext-advisor-add")
                    .child("+ Add advisor")
                    .on_click(cx.listener(|d, _, _, cx| {
                        d.extensions.advisor_focus = None;
                        d.desktop.advisor_add();
                        cx.notify();
                    })),
            ),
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
                        crate::chrome::toned_button("ext-advisor-save", TEAL)
                            .child("Save")
                            .text_color(rgb(if can { TEAL } else { MUTED })),
                    )
                    .on_click(cx.listener(move |d, _, _, cx| {
                        if can {
                            d.flush_advisor_fields(cx);
                            d.desktop.advisor_save();
                        }
                        cx.notify();
                    })),
                )
                .child(
                    inactive_when(
                        !can,
                        crate::chrome::raised_button("ext-advisor-revert").child("Revert"),
                    )
                    .on_click(cx.listener(move |d, _, _, cx| {
                        if can {
                            d.desktop.advisor_revert();
                        }
                        cx.notify();
                    })),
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
                            .child(
                                crate::chrome::neutral_button("ext-advisor-del-no")
                                    .child("Cancel")
                                    .on_click(cx.listener(|d, _, _, cx| {
                                        d.desktop.advisor_cancel_delete();
                                        cx.notify();
                                    })),
                            )
                            .child(
                                crate::chrome::toned_button("ext-advisor-del-yes", DANGER)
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
            .flex_wrap()
            .gap_2()
            .child(
                button(("ext-adv-toggle", i))
                    .flex_1()
                    .child(if e.open { "▾" } else { "▸" })
                    .child(div().truncate().child(e.title.clone()))
                    .on_click(cx.listener(move |d, _, _, cx| {
                        d.flush_advisor_fields(cx);
                        d.desktop.advisor_toggle(i);
                        cx.notify();
                    })),
            )
            .child(label(e.model.clone()))
            .child(tag(
                e.level.as_deref().unwrap_or("Inherited effort").to_owned(),
                BLUE,
            ));
        match a.enabled {
            Some(false) => head = head.child(tag("Disabled", MUTED)),
            Some(true) => head = head.child(tag("Enabled", TEAL)),
            None => head = head.child(tag("Inherited", BLUE)),
        }
        head = head.child(
            crate::chrome::toned_button(("ext-adv-remove", i), DANGER)
                .child("Remove")
                .text_color(rgb(DANGER))
                .on_click(cx.listener(move |d, _, _, cx| {
                    d.flush_advisor_fields(cx);
                    d.extensions.advisor_focus = None;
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
        card = card
            .child(self.advisor_flags(i, uid, "enabled", Flag::Enabled, a.enabled, cx))
            .child(caption("Name"))
            .child(fields.element(&key(uid, "name")))
            .child(caption("Model"))
            .child(
                row()
                    .gap_2()
                    .child(div().truncate().child(e.model.clone()))
                    .child(
                        crate::chrome::raised_button(("ext-adv-model", i))
                            .child("Change…")
                            .on_click(cx.listener(move |d, _, w, cx| {
                                d.extensions_open_picker(
                                    Target::Advisor(i),
                                    current.clone(),
                                    level.clone(),
                                    has_model,
                                    w,
                                    cx,
                                );
                            })),
                    ),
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
            .child(self.instructions_field(&key(uid, "instructions"), &a.instructions, cx))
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
