//! Settings → Agents: the definitions omp knows (built-in, user, project), with the prompt
//! editor, the model, the enabled switch, creating and deleting.

use deck_core::agent_defs::{Scope, model_patterns};
use desktop::extensions::{AgentDetail, AgentModelEdit, CreateView, Tone};
use gpui::{prelude::*, *};

use super::{picker::Target, *};
use crate::{chrome::ink as rgb, inventory::tip};
use std::path::PathBuf;

#[derive(Default)]
pub(super) struct Ui {
    /// The "Customize" menu of the shown agent is open.
    pub(super) customize: bool,
    scope: AgentScope,
    width: Option<Pixels>,
    drag: Option<(Pixels, Pixels)>,
    compact_editor: bool,
    folded: HashSet<PathBuf>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum AgentScope {
    #[default]
    All,
    Global,
    Project,
}

impl AgentScope {
    fn includes(self, scope: Scope) -> bool {
        match self {
            Self::All => true,
            Self::Global => scope != Scope::Project,
            Self::Project => scope == Scope::Project,
        }
    }
}

const FILTER: &str = "agents-filter";
const NEW_NAME: &str = "agent-new-name";
const NEW_DESCRIPTION: &str = "agent-new-desc";
const NEW_BODY: &str = "agent-new-body";

fn scope_tag(scope: Scope) -> (&'static str, u32) {
    match scope {
        Scope::User => ("Global", BLUE),
        Scope::Project => ("Project", TEAL),
        Scope::Bundled => ("Built-in", MUTED),
    }
}

impl Deck {
    pub(super) fn flush_agent_prompt(&mut self, cx: &App) {
        let key = self
            .desktop
            .agents_view()
            .detail
            .as_ref()
            .filter(|d| d.prompt.is_some())
            .map(prompt_key);
        if let Some(key) = key
            && let Some(text) = self.extensions.fields.pending(&key, cx)
        {
            self.desktop.agents_draft(&text);
        }
    }

    pub(super) fn reveal_agent(&mut self, path: &std::path::Path) {
        self.desktop.agents_filter("");
        if let Some(g) = self
            .desktop
            .agents_view()
            .groups
            .iter()
            .find(|g| g.rows.iter().any(|r| r.path == path))
        {
            self.extensions.agents.folded.remove(g.dir);
        }
        self.desktop.agents_select(path);
        self.extensions.agents.scope = AgentScope::All;
        self.extensions.agents.compact_editor = true;
        self.extensions.agents.customize = false;
    }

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

    pub(super) fn agents_body(&self, width: Pixels, modified: bool, cx: &Context<Self>) -> Div {
        let v = self.desktop.agents_view();
        let ui = &self.extensions.agents;
        let compact = width < px(555.);
        let max_list = (width - px(306.)).max(px(188.)).min(px(550.));
        let list_width = ui
            .width
            .unwrap_or((width * 0.31).clamp(px(205.), px(320.)))
            .clamp(px(188.), max_list);
        let mut root = column().relative().flex_1().min_h_0().gap_2();
        if !v.ready {
            if v.loading {
                root = root.child(label("Loading agents…"));
            }
            if let Some(e) = v.error {
                root = root.child(
                    banner(format!("Could not read the agents: {e}"), DANGER).child(
                        crate::chrome::raised_button("ext-agents-retry")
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
            .map(crate::scrollbar::vertical)
            .flex_1()
            .min_h_0()
            .gap_2();
        let mut n = 0usize;
        let mut groups = 0;
        for (gi, g) in v.groups.iter().enumerate() {
            if !ui.scope.includes(g.scope)
                || (modified
                    && g.error.is_none()
                    && !g.rows.iter().any(|r| agent_modified(g.scope, r)))
            {
                continue;
            }
            groups += 1;
            let (scope, color) = scope_tag(g.scope);
            let group_dir = g.dir.to_path_buf();
            let folded = ui.folded.contains(g.dir);
            let mut head = row().flex_wrap().gap_1().child(
                button(("ext-agent-group", gi))
                    .flex_1()
                    .min_w_0()
                    .role(Role::Button)
                    .tab_index(0)
                    .child(icon(if folded { "\u{e06f}" } else { "\u{e06d}" }))
                    .child(heading(g.title.clone()).truncate())
                    .on_click(cx.listener(move |d, _, _, cx| {
                        let state = &mut d.extensions.agents.folded;
                        if !state.remove(&group_dir) {
                            state.insert(group_dir.clone());
                        }
                        cx.notify();
                    })),
            );
            if let Some(target) = g.create_target {
                head = head.child(
                    crate::chrome::raised_button(("ext-agent-new", gi))
                        .child("+ New")
                        .on_click(cx.listener(move |d, _, _, cx| {
                            d.desktop.agents_new(target);
                            cx.notify();
                        })),
                );
            }
            if g.openable {
                let dir = g.dir.to_path_buf();
                head = head.child(
                    crate::chrome::raised_button(("ext-agent-folder", gi))
                        .child("Open")
                        .on_click(cx.listener(move |d, _, _, cx| {
                            d.desktop.agents_open_folder(dir.clone());
                            cx.notify();
                        })),
                );
            }
            let mut group = panel().flex_shrink_0().p_1().gap_1().child(head);
            if folded {
                list = list.child(group);
                continue;
            }
            group = group.child(
                row()
                    .px_1()
                    .gap_1()
                    .child(tag(scope, color))
                    .child(label(g.caption.clone()).min_w_0().truncate()),
            );
            if let Some(e) = &g.error {
                group = group.child(label(e.clone()).text_color(rgb(DANGER)));
            }
            if g.empty && g.error.is_none() {
                group = group.child(label("No agents here yet").p_1());
            }
            for r in &g.rows {
                if modified && !agent_modified(g.scope, r) {
                    continue;
                }
                let path = r.path.to_path_buf();
                let mut tags = row().flex_wrap().gap_1();
                let mut patterns = model_patterns(&r.sub);
                let primary = patterns.next().unwrap_or("session model");
                let fallbacks = patterns.count();
                if fallbacks != 0 {
                    tags = tags.child(tag(
                        format!(
                            "{fallbacks} fallback{}",
                            if fallbacks == 1 { "" } else { "s" }
                        ),
                        BLUE,
                    ));
                }
                if r.dirty {
                    tags = tags.child(tag("Unsaved", GOLD));
                }
                if r.disabled {
                    tags = tags.child(tag("Disabled", MUTED));
                }
                if r.overridden {
                    tags = tags.child(tag("Overridden", BLUE));
                }
                if r.replaced {
                    tags = tags.child(tag("replaced", MUTED));
                }
                if r.issue {
                    tags = tags.child(tag("issue", DANGER));
                }
                group = group.child(
                    button(("ext-agent", n))
                        .w_full()
                        .gap_2()
                        .role(Role::Button)
                        .tab_index(0)
                        .tooltip(tip(&r.tip))
                        .when(r.selected, crate::chrome::chosen_row)
                        .when(r.muted && !r.selected, |b| b.opacity(0.6))
                        .child(
                            column()
                                .flex_1()
                                .min_w_0()
                                .gap_1()
                                .child(div().truncate().child(r.name.to_owned()))
                                .child(
                                    label(if primary == "session model" {
                                        "Session model · inherits thinking level".to_owned()
                                    } else if !primary.contains(':') {
                                        format!("{primary} · inherits thinking level")
                                    } else {
                                        primary.to_owned()
                                    })
                                    .truncate(),
                                )
                                .child(tags),
                        )
                        .on_click(cx.listener(move |d, _, _, cx| {
                            d.flush_agent_prompt(cx);
                            d.extensions.agents.customize = false;
                            d.extensions.agents.compact_editor = true;
                            d.desktop.agents_select(&path);
                            cx.notify();
                        })),
                );
                n += 1;
            }
            list = list.child(group);
        }
        if groups == 0 {
            list = list.child(label(if modified {
                "No modified agents in this scope."
            } else {
                "No agents in this scope match."
            }));
        }
        let project = v.groups.iter().any(|g| g.scope == Scope::Project)
            || self.desktop.extensions_project().is_some();
        let scope_choices = [AgentScope::All, AgentScope::Global, AgentScope::Project]
            .into_iter()
            .filter(|s| *s != AgentScope::Project || project)
            .map(|s| {
                (
                    SharedString::from(match s {
                        AgentScope::All => "All",
                        AgentScope::Global => "Global",
                        AgentScope::Project => "Project",
                    }),
                    ui.scope == s,
                    s,
                )
            })
            .collect();
        let left = column()
            .when(compact, |b| b.flex_1())
            .when(!compact, |b| b.w(list_width).flex_shrink_0())
            .min_h_0()
            .min_w_0()
            .gap_2()
            .child(chips(
                "ext-agent-scope",
                scope_choices,
                cx,
                |d, scope, _| {
                    d.extensions.agents.scope = scope;
                    d.extensions.agents.compact_editor = false;
                },
            ))
            .child(
                row()
                    .child(div().flex_1().child(self.extensions.fields.element(FILTER)))
                    .child(
                        crate::chrome::raised_button("ext-agents-reload")
                            .child("Reload")
                            .on_click(cx.listener(|d, _, _, cx| {
                                d.desktop.agents_reload();
                                cx.notify();
                            })),
                    ),
            )
            .child(list);
        let detail = v.detail.as_ref().filter(|d| ui.scope.includes(d.scope));
        let right = match detail {
            Some(d) => self.agents_detail(d, cx).into_any_element(),
            None => column()
                .id("ext-no-agent")
                .flex_1()
                .items_center()
                .justify_center()
                .child(label("Select an agent"))
                .into_any_element(),
        };
        root = root.when_some(v.error, |r, e| {
            r.child(banner(format!("Could not read the agents: {e}"), DANGER))
        });
        if compact {
            if ui.compact_editor && detail.is_some() {
                root = root
                    .child(
                        row().flex_shrink_0().child(
                            crate::chrome::neutral_button("ext-agent-list-back")
                                .child("‹ Agent list")
                                .on_click(cx.listener(|d, _, _, cx| {
                                    d.extensions.agents.compact_editor = false;
                                    cx.notify();
                                })),
                        ),
                    )
                    .child(right);
            } else {
                root = root.child(left);
            }
        } else {
            let grip = div()
                .id("ext-agent-split")
                .relative()
                .w(px(11.))
                .flex_shrink_0()
                .flex()
                .justify_center()
                .cursor(CursorStyle::ResizeLeftRight)
                .tab_index(0)
                .hover(|s| s.bg(crate::chrome::hover_wash()))
                .focus_visible(|s| s.bg(crate::chrome::hover_wash()))
                .tooltip(tip("Resize agent list and editor · drag or use Left/Right"))
                .child(div().w(px(1.)).h_full().bg(rgb(if ui.drag.is_some() {
                    BLUE
                } else {
                    LINE
                })))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |d, e: &MouseDownEvent, _, cx| {
                        d.extensions.agents.drag = Some((e.position.x, list_width));
                        cx.stop_propagation();
                        cx.notify();
                    }),
                )
                .on_key_down(cx.listener(move |d, e: &KeyDownEvent, _, cx| {
                    let step = match e.keystroke.key.as_str() {
                        "left" => -20.,
                        "right" => 20.,
                        _ => return,
                    };
                    d.extensions.agents.width =
                        Some((list_width + px(step)).clamp(px(188.), max_list));
                    cx.stop_propagation();
                    cx.notify();
                }));
            root = root.child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .gap_2()
                    .on_mouse_move(cx.listener(move |d, e: &MouseMoveEvent, _, cx| {
                        let Some((from, start)) = d.extensions.agents.drag else {
                            return;
                        };
                        if e.pressed_button == Some(MouseButton::Left) {
                            let next = (start + e.position.x - from).clamp(px(188.), max_list);
                            if d.extensions.agents.width == Some(next) {
                                return;
                            }
                            d.extensions.agents.width = Some(next);
                        } else {
                            d.extensions.agents.drag = None;
                        }
                        cx.notify();
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|d, _, _, cx| {
                            if d.extensions.agents.drag.take().is_some() {
                                cx.notify();
                            }
                        }),
                    )
                    .on_mouse_up_out(
                        MouseButton::Left,
                        cx.listener(|d, _, _, cx| {
                            if d.extensions.agents.drag.take().is_some() {
                                cx.notify();
                            }
                        }),
                    )
                    .child(left)
                    .child(grip)
                    .child(right),
            );
        }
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
                            .child(
                                crate::chrome::neutral_button("ext-agent-delete-no")
                                    .child("Cancel")
                                    .on_click(cx.listener(|d, _, _, cx| {
                                        d.desktop.agents_cancel_delete();
                                        cx.notify();
                                    })),
                            )
                            .child(
                                crate::chrome::toned_button("ext-agent-delete-yes", DANGER)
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

    fn agent_models(&self, d: &AgentDetail, cx: &Context<Self>) -> Div {
        let count = d.models.len();
        let picker = |index: usize, title: &'static str| {
            let target = Target::Agent(d.model_target.clone(), index);
            let current = d.models.get(index).and_then(|chip| chip.current.clone());
            let level = d.models.get(index).and_then(|chip| chip.level.clone());
            crate::chrome::raised_button(("agent-pick", index))
                .child(title)
                .on_click(cx.listener(move |deck, _, w, cx| {
                    deck.extensions_open_picker(
                        target.clone(),
                        current.clone(),
                        level.clone(),
                        false,
                        w,
                        cx,
                    );
                }))
        };
        let action = |id: &'static str, i: usize, title: &'static str, edit: AgentModelEdit| {
            let target = d.model_target.clone();
            crate::chrome::raised_button((id, i))
                .child(title)
                .on_click(cx.listener(move |deck, _, _, cx| {
                    deck.desktop.agents_edit_models(&target, edit.clone());
                    cx.notify();
                }))
        };
        let mut section = column().gap_2().flex_shrink_0();
        if !d.builtin
            && let Some(value) = &d.overridden
        {
            let mut info = column().gap_1().child(
                row().flex_wrap().child(tag("Active override", GOLD)).child(
                    inactive_when(
                        d.setting_busy,
                        crate::chrome::raised_button("ext-agent-unoverride"),
                    )
                    .child("Remove override")
                    .on_click(cx.listener(|dk, _, _, cx| {
                        dk.desktop.agents_remove_override();
                        cx.notify();
                    })),
                ),
            );
            for (i, pattern) in model_patterns(value).enumerate() {
                info = info.child(
                    row()
                        .child(priority(i))
                        .child(div().min_w_0().child(pattern.to_owned())),
                );
            }
            section = section
                .child(info.child(label("This override takes precedence over the file below.")));
        }
        let mut header = row()
            .flex_wrap()
            .child(caption("Models"))
            .child(div().flex_1());
        if d.model_editable {
            if d.builtin && d.overridden.is_some() {
                header = header.child(action(
                    "agent-default",
                    0,
                    "Restore default",
                    AgentModelEdit::Reset,
                ));
            }
            header = header.child(picker(
                count,
                if count == 0 {
                    "Choose model…"
                } else {
                    "Add fallback…"
                },
            ));
        }
        section = section.child(header);
        if count == 0 {
            section = section.child(row().flex_wrap().child(tag("Session model", TEAL)).child(
                tag(
                    d.inherited_effort.unwrap_or("Inherited effort").to_owned(),
                    BLUE,
                ),
            ));
        }
        for (i, chip) in d.models.iter().enumerate() {
            let identity = row()
                .min_w_0()
                .flex_grow(1.)
                .gap_1()
                .child(priority(i))
                .child(
                    div()
                        .id(("agent-pattern", i))
                        .min_w_0()
                        .truncate()
                        .tooltip(tip(&chip.tip))
                        .child(chip.name.clone()),
                )
                .child(
                    tag(
                        chip.level
                            .as_deref()
                            .unwrap_or("Inherited effort")
                            .to_owned(),
                        BLUE,
                    )
                    .flex_none(),
                );
            let mut line = row().flex_wrap().gap_1().child(identity);
            if d.model_editable {
                let mut actions = row().gap_1().flex_none().child(picker(i, "Change…"));
                if i > 0 {
                    actions = actions.child(
                        action("agent-up", i, "↑", AgentModelEdit::Move(i, i - 1))
                            .tooltip(tip("Move earlier · first model is primary")),
                    );
                }
                if i + 1 < count {
                    actions = actions.child(
                        action("agent-down", i, "↓", AgentModelEdit::Move(i, i + 1))
                            .tooltip(tip("Move later")),
                    );
                }
                if count > 1 || !d.builtin {
                    actions = actions.child(
                        action("agent-remove", i, "Remove", AgentModelEdit::Remove(i)).tooltip(
                            tip(if count == 1 {
                                "Inherit the session model"
                            } else if i == 0 {
                                "Promote the first fallback to primary"
                            } else {
                                "Remove this fallback"
                            }),
                        ),
                    );
                }
                line = line.child(actions);
            }
            section = section.child(line);
        }
        section.child(label(d.model_hint.clone()))
    }

    fn agents_detail(&self, d: &AgentDetail, cx: &Context<Self>) -> crate::scrollbar::Area {
        let (scope, color) = scope_tag(d.scope);
        let path = d.path.to_path_buf();
        let mut head = row()
            .flex_wrap()
            .gap_2()
            .child(heading(d.name.clone()))
            .child(tag(scope, color));
        if d.disabled {
            head = head.child(tag("Disabled", MUTED));
        }
        if d.prompt.as_ref().is_some_and(|p| p.dirty) {
            head = head.child(tag("Unsaved", GOLD));
        }
        if let Some(part) = d.busy {
            head = head.child(label(format!("Saving {part:?}…")));
        }
        head = head.child(div().flex_1());
        if !d.builtin {
            let (p1, p2) = (path.clone(), path.clone());
            head = head
                .child(
                    crate::chrome::raised_button("ext-agent-open")
                        .child("Open file")
                        .on_click(cx.listener(move |dk, _, _, cx| {
                            dk.desktop.agents_open_file(p1.clone());
                            cx.notify();
                        })),
                )
                .child(
                    crate::chrome::raised_button("ext-agent-copy")
                        .child("Copy path")
                        .on_click(cx.listener(move |dk, _, _, cx| {
                            dk.desktop.agents_copy_path(&p2);
                            cx.notify();
                        })),
                );
        }
        let mut body = column()
            .id(SharedString::from(format!(
                "ext-agent-detail:{}",
                d.path.display()
            )))
            .map(crate::scrollbar::vertical)
            .flex_1()
            .min_w_0()
            .min_h_0()
            .gap_2()
            .child(head.flex_shrink_0())
            .child(label(d.location.clone()).truncate());
        if let Some(text) = d.description {
            body = body.child(
                div()
                    .whitespace_normal()
                    .child(crate::live::rich_markdown::inline(text)),
            );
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
                    crate::chrome::neutral_button("ext-agent-dismiss")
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
                    crate::chrome::raised_button("ext-agent-replacement")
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
        body = body.child(self.agent_models(d, cx));
        // Customize.
        if !d.customize.is_empty() {
            let open = self.extensions.agents.customize;
            body = body.child(
                row().child(
                    crate::chrome::raised_button("ext-agent-customize")
                        .child(if d.customizing {
                            "Customizing…"
                        } else {
                            "Customize…"
                        })
                        .when(open, crate::chrome::chosen)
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
        body = body.child(caption("System instructions"));
        match &d.prompt {
            Some(p) => {
                if p.disk_changed {
                    body = body.child(
                        banner("The file changed on disk while you were editing.", GOLD)
                            .child(
                                crate::chrome::raised_button("ext-agent-keep")
                                    .child("Keep my edits")
                                    .on_click(cx.listener(|dk, _, _, cx| {
                                        dk.desktop.agents_keep_edits();
                                        cx.notify();
                                    })),
                            )
                            .child(
                                crate::chrome::raised_button("ext-agent-usefile")
                                    .child("Use the file")
                                    .on_click(cx.listener(|dk, _, _, cx| {
                                        dk.desktop.agents_revert_prompt();
                                        cx.notify();
                                    })),
                            ),
                    );
                }
                let can_save = p.dirty && !p.saving && !p.disk_changed;
                body = body
                    .child(self.instructions_field(&prompt_key(d), p.text, cx))
                    .child(
                        row()
                            .child(
                                inactive_when(
                                    !can_save,
                                    crate::chrome::toned_button("ext-agent-save", TEAL)
                                        .child("Save")
                                        .text_color(rgb(if can_save { TEAL } else { MUTED })),
                                )
                                .on_click(cx.listener(
                                    move |dk, _, _, cx| {
                                        if can_save {
                                            dk.flush_agent_prompt(cx);
                                            dk.desktop.agents_save_prompt();
                                        }
                                        cx.notify();
                                    },
                                )),
                            )
                            .child(
                                inactive_when(
                                    !p.dirty,
                                    crate::chrome::raised_button("ext-agent-revert")
                                        .child("Revert"),
                                )
                                .on_click(cx.listener(
                                    |dk, _, _, cx| {
                                        dk.desktop.agents_revert_prompt();
                                        cx.notify();
                                    },
                                )),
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
                        .map(crate::scrollbar::vertical)
                        .p_2()
                        .rounded_lg()
                        .border_1()
                        .border_color(rgb(LINE))
                        .child(markdown_preview(d.body)),
                );
            }
        }
        if d.deletable {
            body = body.child(
                row().child(
                    crate::chrome::toned_button("ext-agent-ask-delete", DANGER)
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
            .child(caption("System instructions"))
            .child(self.instructions_field(NEW_BODY, fields.get(NEW_BODY, cx), cx));
        if let Some(e) = c.error {
            d = d.child(banner(e.to_owned(), DANGER));
        }
        overlay(
            d.child(
                row()
                    .justify_end()
                    .child(
                        inactive_when(
                            c.busy,
                            crate::chrome::neutral_button("ext-agent-create-no").child("Cancel"),
                        )
                        .on_click(cx.listener(|d, _, _, cx| {
                            d.desktop.agents_create_cancel();
                            cx.notify();
                        })),
                    )
                    .child(
                        inactive_when(
                            !can,
                            crate::chrome::toned_button("ext-agent-create-yes", TEAL)
                                .child(if c.busy { "Creating…" } else { "Create" })
                                .text_color(rgb(if can { TEAL } else { MUTED })),
                        )
                        .on_click(cx.listener(move |d, _, _, cx| {
                            if can {
                                let fields = &d.extensions.fields;
                                d.desktop.agents_create_fields(
                                    fields.get(NEW_NAME, cx),
                                    fields.get(NEW_DESCRIPTION, cx),
                                    fields.get(NEW_BODY, cx),
                                );
                                d.desktop.agents_create_submit();
                            }
                            cx.notify();
                        })),
                    ),
            ),
        )
    }
}

pub(super) fn agent_modified(scope: Scope, row: &desktop::extensions::AgentRow<'_>) -> bool {
    scope != Scope::Bundled || row.dirty || row.overridden || row.disabled || row.replaced
}

fn priority(index: usize) -> Div {
    if index == 0 {
        tag("Primary", TEAL)
    } else {
        tag(format!("Fallback {index}"), BLUE)
    }
    .flex_none()
}

fn prompt_key(d: &AgentDetail) -> String {
    format!("agent-prompt:{}", d.path.display())
}
