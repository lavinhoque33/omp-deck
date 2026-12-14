//! Settings → Agents: the definitions omp knows (built-in, user, project), with the prompt
//! editor, the model, the enabled switch, creating and deleting.

use deck_core::agent_defs::Scope;
use desktop::extensions::{AgentDetail, CreateView, Tone};
use gpui::{prelude::*, *};

use super::{picker::Target, *};
use crate::chrome::ink as rgb;

#[derive(Default)]
pub(super) struct Ui {
    /// The "Customize" menu of the shown agent is open.
    pub(super) customize: bool,
}

const FILTER: &str = "agents-filter";
const NEW_NAME: &str = "agent-new-name";
const NEW_DESCRIPTION: &str = "agent-new-desc";
const NEW_BODY: &str = "agent-new-body";

fn scope_tag(scope: Scope) -> (&'static str, u32) {
    match scope {
        Scope::User => ("user", BLUE),
        Scope::Project => ("project", TEAL),
        Scope::Bundled => ("built-in", MUTED),
    }
}

impl Deck {
    /// Per frame, before drawing: the page's reads, and the editors' typing into the models.
    pub(super) fn agents_sync(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.desktop.agents_pump();
        let mut pushes: Vec<Push> = Vec::new();
        {
            let view = self.desktop.agents_view();
            let fields = &mut self.extensions.fields;
            if let Some(t) =
                fields.sync(FILTER, Some(view.filter), Kind::Line("Filter agents…"), cx)
            {
                pushes.push(Box::new(move |d| d.agents_filter(&t)));
            }
            if let Some(detail) = &view.detail
                && let Some(prompt) = &detail.prompt
            {
                let key = prompt_key(detail);
                if let Some(t) = fields.sync(&key, Some(prompt.text), Kind::Block, cx) {
                    pushes.push(Box::new(move |d| d.agents_draft(&t)));
                }
            }
            if view.create.is_some() {
                let a = fields.sync(NEW_NAME, None, Kind::Line("name-with-dashes"), cx);
                let b = fields.sync(
                    NEW_DESCRIPTION,
                    None,
                    Kind::Line("What the agent is for"),
                    cx,
                );
                let c = fields.sync(NEW_BODY, None, Kind::Block, cx);
                if a.is_some() || b.is_some() || c.is_some() {
                    let name = fields.get(NEW_NAME, cx).to_owned();
                    let description = fields.get(NEW_DESCRIPTION, cx).to_owned();
                    let body = fields.get(NEW_BODY, cx).to_owned();
                    pushes.push(Box::new(move |d| {
                        d.agents_create_fields(&name, &description, &body)
                    }));
                }
                if fields.fresh(NEW_NAME) {
                    fields.focus(NEW_NAME, w, cx);
                }
            }
        }
        self.extensions_push(pushes);
    }

    pub(super) fn agents_body(&self, cx: &Context<Self>) -> Div {
        let v = self.desktop.agents_view();
        let mut root = column().relative().flex_1().gap_2();
        if !v.ready {
            if v.loading {
                root = root.child(label("Loading agents…"));
            }
            if let Some(e) = v.error {
                root = root.child(
                    banner(format!("Could not read the agents: {e}"), DANGER).child(
                        button("ext-agents-retry")
                            .child("Retry")
                            .on_click(cx.listener(|d, _, _, cx| {
                                d.desktop.agents_reload();
                                cx.notify();
                            })),
                    ),
                );
            }
            return root;
        }
        let mut list = column()
            .id("ext-agent-list")
            .overflow_y_scroll()
            .flex_1()
            .gap_1();
        let mut n = 0usize;
        for (gi, g) in v.groups.iter().enumerate() {
            let (scope, color) = scope_tag(g.scope);
            let mut head = row()
                .mt_2()
                .gap_1()
                .child(tag(scope, color))
                .child(heading(g.title.clone()).flex_1());
            if let Some(target) = g.create_target {
                head = head.child(button(("ext-agent-new", gi)).child("+ New").on_click(
                    cx.listener(move |d, _, _, cx| {
                        d.desktop.agents_new(target);
                        cx.notify();
                    }),
                ));
            }
            if g.openable {
                let dir = g.dir.to_path_buf();
                head = head.child(button(("ext-agent-folder", gi)).child("Open").on_click(
                    cx.listener(move |d, _, _, cx| {
                        d.desktop.agents_open_folder(dir.clone());
                        cx.notify();
                    }),
                ));
            }
            list = list.child(head).child(label(g.caption.clone()));
            if let Some(e) = &g.error {
                list = list.child(label(e.clone()).text_color(rgb(DANGER)));
            }
            if g.empty && g.error.is_none() {
                list = list.child(label("No agents here yet"));
            }
            for r in &g.rows {
                let path = r.path.to_path_buf();
                let mut tags = row().gap_1().flex_shrink_0();
                if r.dirty {
                    tags = tags.child(tag("unsaved", GOLD));
                }
                if r.disabled {
                    tags = tags.child(tag("off", MUTED));
                }
                if r.overridden {
                    tags = tags.child(tag("override", BLUE));
                }
                if r.replaced {
                    tags = tags.child(tag("replaced", MUTED));
                }
                if r.issue {
                    tags = tags.child(tag("issue", DANGER));
                }
                list = list.child(
                    button(("ext-agent", n))
                        .w_full()
                        .gap_2()
                        .when(r.selected, |b| b.bg(rgb(SELECT)).text_color(rgb(TEAL)))
                        .when(r.muted && !r.selected, |b| b.opacity(0.6))
                        .child(
                            column()
                                .flex_1()
                                .child(div().truncate().child(r.name.to_owned()))
                                .child(label(r.sub.clone()).truncate()),
                        )
                        .child(tags)
                        .on_click(cx.listener(move |d, _, _, cx| {
                            d.extensions.agents.customize = false;
                            d.desktop.agents_select(&path);
                            cx.notify();
                        })),
                );
                n += 1;
            }
        }
        if v.groups.is_empty() {
            list = list.child(label("No agents match"));
        }
        let left = column()
            .w(px(340.))
            .flex_shrink_0()
            .gap_2()
            .child(
                row()
                    .child(div().flex_1().child(self.extensions.fields.element(FILTER)))
                    .child(
                        button("ext-agents-reload")
                            .child("Reload")
                            .on_click(cx.listener(|d, _, _, cx| {
                                d.desktop.agents_reload();
                                cx.notify();
                            })),
                    ),
            )
            .child(list);
        let right = match &v.detail {
            Some(d) => self.agents_detail(d, cx),
            None => column()
                .id("ext-no-agent")
                .flex_1()
                .items_center()
                .justify_center()
                .child(label("Select an agent")),
        };
        root = root
            .when_some(v.error, |r, e| {
                r.child(banner(format!("Could not read the agents: {e}"), DANGER))
            })
            .child(
                row()
                    .flex_1()
                    .min_h_0()
                    .items_start()
                    .gap_3()
                    .child(left)
                    .child(right),
            );
        if let Some(c) = &v.create {
            root = root.child(self.agents_create_dialog(c, cx));
        }
        if let Some(del) = &v.delete {
            root = root.child(overlay(
                dialog("ext-agent-delete", 440.)
                    .child(heading(del.title.clone()))
                    .child(label(del.body.clone()))
                    .child(
                        row()
                            .justify_end()
                            .child(button("ext-agent-delete-no").child("Cancel").on_click(
                                cx.listener(|d, _, _, cx| {
                                    d.desktop.agents_cancel_delete();
                                    cx.notify();
                                }),
                            ))
                            .child(
                                button("ext-agent-delete-yes")
                                    .child("Delete")
                                    .text_color(rgb(DANGER))
                                    .on_click(cx.listener(|d, _, _, cx| {
                                        d.desktop.agents_confirm_delete();
                                        cx.notify();
                                    })),
                            ),
                    ),
            ));
        }
        root
    }

    fn agents_detail(&self, d: &AgentDetail, cx: &Context<Self>) -> Stateful<Div> {
        let (scope, color) = scope_tag(d.scope);
        let path = d.path.to_path_buf();
        let mut head = row()
            .gap_2()
            .child(heading(d.name.clone()))
            .child(tag(scope, color));
        if d.disabled {
            head = head.child(tag("disabled", MUTED));
        }
        if let Some(part) = d.busy {
            head = head.child(label(format!("Saving {part:?}…")));
        }
        head = head.child(div().flex_1());
        if !d.builtin {
            let (p1, p2) = (path.clone(), path.clone());
            head = head
                .child(
                    button("ext-agent-open")
                        .child("Open file")
                        .on_click(cx.listener(move |dk, _, _, cx| {
                            dk.desktop.agents_open_file(p1.clone());
                            cx.notify();
                        })),
                )
                .child(
                    button("ext-agent-copy")
                        .child("Copy path")
                        .on_click(cx.listener(move |dk, _, _, cx| {
                            dk.desktop.agents_copy_path(&p2);
                            cx.notify();
                        })),
                );
        }
        let mut body = column()
            .id("ext-agent-detail")
            .overflow_y_scroll()
            .flex_1()
            .min_w_0()
            .gap_2()
            .child(head)
            .child(label(d.location.clone()).truncate());
        if let Some(text) = d.description {
            body = body.child(div().child(text.to_owned()));
        }
        if let Some(r) = d.relation {
            body = body.child(label(r.to_owned()));
        }
        if let Some(i) = &d.issue {
            body = body.child(banner(format!("omp skips this file: {i}"), DANGER));
        }
        if let Some(f) = &d.failure {
            body = body.child(
                banner(f.clone(), DANGER).child(
                    button("ext-agent-dismiss")
                        .child("Dismiss")
                        .on_click(cx.listener(|d, _, _, cx| {
                            d.desktop.agents_dismiss_failure();
                            cx.notify();
                        })),
                ),
            );
        }
        if let Some(e) = d.settings_error {
            body = body.child(banner(format!("omp's agent settings: {e}"), GOLD));
        }
        if let Some(r) = &d.replaced {
            let p = r.path.to_path_buf();
            body = body.child(
                banner(r.text.clone(), GOLD).child(
                    button("ext-agent-replacement")
                        .child("Show")
                        .on_click(cx.listener(move |dk, _, _, cx| {
                            dk.desktop.agents_select(&p);
                            cx.notify();
                        })),
                ),
            );
        }
        if let Some(on) = d.enabled {
            let busy = d.setting_busy;
            body = body.child(row().child(label("Enabled in omp")).child(
                inactive_when(busy, switch("ext-agent-enabled", on)).on_click(cx.listener(
                    move |dk, _, _, cx| {
                        if !busy {
                            dk.desktop.agents_set_enabled(!on);
                        }
                        cx.notify();
                    },
                )),
            ));
        }
        // Model.
        let chip = &d.model;
        let mut model = row().gap_2().child(label("Model")).child(
            div()
                .truncate()
                .child(chip.name.clone())
                .text_color(rgb(if chip.set { TEAL } else { INK })),
        );
        if let Some(l) = &chip.level {
            model = model.child(tag(l.clone(), BLUE));
        }
        model = model.child(div().flex_1());
        if d.model_editable {
            let (current, level, set) = (chip.current.clone(), chip.level.clone(), chip.set);
            model = model.child(
                button("ext-agent-model")
                    .child("Change…")
                    .on_click(cx.listener(move |dk, _, w, cx| {
                        dk.extensions_open_picker(
                            Target::Agent,
                            current.clone(),
                            level.clone(),
                            set,
                            w,
                            cx,
                        );
                    })),
            );
        }
        if let Some(o) = &d.overridden {
            model = model.child(tag(format!("override: {o}"), BLUE)).child(
                button("ext-agent-unoverride")
                    .child("Remove override")
                    .on_click(cx.listener(|dk, _, _, cx| {
                        dk.desktop.agents_remove_override();
                        cx.notify();
                    })),
            );
        }
        body = body.child(model).child(label(d.model_hint.clone()));
        // Customize.
        if !d.customize.is_empty() {
            let open = self.extensions.agents.customize;
            body = body.child(
                row().child(
                    button("ext-agent-customize")
                        .child(if d.customizing {
                            "Customizing…"
                        } else {
                            "Customize…"
                        })
                        .when(open, |b| b.bg(rgb(SELECT)))
                        .on_click(cx.listener(|dk, _, _, cx| {
                            dk.extensions.agents.customize = !dk.extensions.agents.customize;
                            cx.notify();
                        })),
                ),
            );
            if open {
                let mut menu = column()
                    .gap_1()
                    .p_2()
                    .rounded_lg()
                    .border_1()
                    .border_color(rgb(LINE));
                for t in &d.customize {
                    let index = t.index;
                    let taken = t.taken;
                    menu = menu.child(
                        column()
                            .child(
                                inactive_when(
                                    taken || d.customizing,
                                    button(("ext-agent-target", index)).child(t.label.clone()),
                                )
                                .on_click(cx.listener(
                                    move |dk, _, _, cx| {
                                        if !taken {
                                            dk.extensions.agents.customize = false;
                                            dk.desktop.agents_customize(index);
                                        }
                                        cx.notify();
                                    },
                                )),
                            )
                            .child(label(t.tip.clone())),
                    );
                }
                body = body.child(menu);
            }
        }
        // Prompt.
        body = body.child(caption("System prompt"));
        match &d.prompt {
            Some(p) => {
                if p.disk_changed {
                    body = body.child(
                        banner("The file changed on disk while you were editing.", GOLD)
                            .child(button("ext-agent-keep").child("Keep my edits").on_click(
                                cx.listener(|dk, _, _, cx| {
                                    dk.desktop.agents_keep_edits();
                                    cx.notify();
                                }),
                            ))
                            .child(button("ext-agent-usefile").child("Use the file").on_click(
                                cx.listener(|dk, _, _, cx| {
                                    dk.desktop.agents_revert_prompt();
                                    cx.notify();
                                }),
                            )),
                    );
                }
                let can_save = p.dirty && !p.saving && !p.disk_changed;
                body = body
                    .child(self.extensions.fields.element(&prompt_key(d)))
                    .child(
                        row()
                            .child(
                                inactive_when(
                                    !can_save,
                                    button("ext-agent-save")
                                        .child("Save")
                                        .text_color(rgb(if can_save { TEAL } else { MUTED })),
                                )
                                .on_click(cx.listener(
                                    move |dk, _, _, cx| {
                                        if can_save {
                                            dk.desktop.agents_save_prompt();
                                        }
                                        cx.notify();
                                    },
                                )),
                            )
                            .child(
                                inactive_when(!p.dirty, button("ext-agent-revert").child("Revert"))
                                    .on_click(cx.listener(|dk, _, _, cx| {
                                        dk.desktop.agents_revert_prompt();
                                        cx.notify();
                                    })),
                            )
                            .child(label(if p.saving {
                                "Saving…"
                            } else if p.dirty {
                                "Unsaved changes"
                            } else {
                                ""
                            })),
                    );
            }
            None => {
                body = body.child(
                    column()
                        .id("ext-agent-prompt-ro")
                        .max_h(px(320.))
                        .overflow_y_scroll()
                        .p_2()
                        .rounded_lg()
                        .border_1()
                        .border_color(rgb(LINE))
                        .child(label(d.body.to_owned())),
                );
            }
        }
        if d.deletable {
            body = body.child(
                row().child(
                    button("ext-agent-ask-delete")
                        .child("Delete agent")
                        .text_color(rgb(DANGER))
                        .on_click(cx.listener(|dk, _, _, cx| {
                            dk.desktop.agents_ask_delete();
                            cx.notify();
                        })),
                ),
            );
        }
        body
    }

    fn agents_create_dialog(&self, c: &CreateView, cx: &Context<Self>) -> Div {
        let color = match c.tone {
            Tone::Weak => MUTED,
            Tone::Info => BLUE,
            Tone::Danger => DANGER,
        };
        let fields = &self.extensions.fields;
        let targets = c
            .targets
            .iter()
            .enumerate()
            .map(|(i, t)| (SharedString::from(t.label.clone()), i == c.target, i))
            .collect();
        let can = c.can_create && !c.busy;
        let mut d = dialog("ext-agent-create", 560.)
            .child(heading("New agent"))
            .child(caption("Where"))
            .child(chips("ext-agent-where", targets, cx, |d, i, _| {
                d.desktop.agents_create_target(i);
            }))
            .child(label(c.location_hint))
            .child(caption("Name"))
            .child(fields.element(NEW_NAME))
            .child(label(c.note.clone()).text_color(rgb(color)))
            .child(caption("Description"))
            .child(fields.element(NEW_DESCRIPTION))
            .child(caption("System prompt"))
            .child(fields.element(NEW_BODY));
        if let Some(e) = c.error {
            d = d.child(banner(e.to_owned(), DANGER));
        }
        overlay(
            d.child(
                row()
                    .justify_end()
                    .child(
                        inactive_when(c.busy, button("ext-agent-create-no").child("Cancel"))
                            .on_click(cx.listener(|d, _, _, cx| {
                                d.desktop.agents_create_cancel();
                                cx.notify();
                            })),
                    )
                    .child(
                        inactive_when(
                            !can,
                            button("ext-agent-create-yes")
                                .child(if c.busy { "Creating…" } else { "Create" })
                                .text_color(rgb(if can { TEAL } else { MUTED })),
                        )
                        .on_click(cx.listener(move |d, _, _, cx| {
                            if can {
                                d.desktop.agents_create_submit();
                            }
                            cx.notify();
                        })),
                    ),
            ),
        )
    }
}

fn prompt_key(d: &AgentDetail) -> String {
    format!("agent-prompt:{}", d.path.display())
}
