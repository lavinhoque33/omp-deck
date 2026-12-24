use super::*;
use deck_core::{
    agents::AgentStatus,
    ctl::{LiveStatus, TodoStatus},
};
use desktop::fleet::{DashState, Gate, PopupTab, Scope};

fn fill_color(frac: f32) -> u32 {
    if frac >= 0.9 {
        DANGER
    } else if frac >= 0.75 {
        GOLD
    } else {
        BLUE
    }
}

fn agent_state(
    live: Option<LiveStatus>,
    status: AgentStatus,
    doing: fleet::Doing,
) -> (SharedString, u32) {
    if let fleet::Doing::Waiting(_) = doing {
        return (doing.label().into(), BLUE);
    }
    let (label, color) = match live {
        Some(LiveStatus::Running) => ("Running", BLUE),
        Some(LiveStatus::Idle) => ("Idle", MUTED),
        Some(LiveStatus::Parked) => ("Parked", GOLD),
        Some(LiveStatus::Aborted) => ("Aborted", DANGER),
        None => (
            fleet::status_label(status),
            match status {
                AgentStatus::Running => BLUE,
                AgentStatus::Done => TEAL,
                AgentStatus::Failed => DANGER,
                AgentStatus::Aborted | AgentStatus::Interrupted => GOLD,
            },
        ),
    };
    (label.into(), color)
}

fn todo_look(s: &TodoStatus) -> (&'static str, u32) {
    match s {
        TodoStatus::Completed => (g::CHECK, MUTED),
        TodoStatus::InProgress => (g::PLAY, BLUE),
        TodoStatus::Blocked => (g::BAN, DANGER),
        TodoStatus::Abandoned => (g::MINUS, MUTED),
        TodoStatus::Pending | TodoStatus::Unknown => (g::CIRCLE, MUTED),
    }
}

fn metric(caption: &'static str, value: impl Into<SharedString>) -> Div {
    column()
        .min_w(px(76.))
        .gap(px(2.))
        .child(label(caption).text_size(px(11.)))
        .child(
            div()
                .text_size(px(12.))
                .font_family(MONO)
                .child(value.into()),
        )
}

/// Keep the reason available on hover, but don't register a click handler.
fn off(b: Stateful<Div>, why: &str) -> Stateful<Div> {
    b.opacity(0.5)
        .cursor_default()
        .tooltip(crate::inventory::tip(why))
}

/// Todo progress of a collapsed card: the bar, `3/7`, and the task in progress (or the goal).
fn progress_line(p: &deck_core::ctl::Progress) -> Option<Div> {
    let all = || p.phases.iter().flat_map(|ph| &ph.tasks);
    let total = all().count();
    if total == 0 {
        return p
            .goal
            .as_ref()
            .map(|goal| fact(g::TARGET, goal.objective.clone(), MUTED));
    }
    let done = all().filter(|t| t.status == TodoStatus::Completed).count();
    let current = all().find(|t| t.status == TodoStatus::InProgress);
    Some(
        row()
            .flex_wrap()
            .gap_2()
            .child(
                row()
                    .gap_1()
                    .child(
                        meter(done as f32 / total as f32, BLUE)
                            .w(px(54.))
                            .flex_none(),
                    )
                    .child(label(format!("{done}/{total}")).text_size(px(11.))),
            )
            .when_some(current, |r, t| {
                r.child(
                    div()
                        .flex_1()
                        .min_w(px(120.))
                        .truncate()
                        .text_size(px(12.))
                        .text_color(rgb(MUTED))
                        .child(t.content.clone()),
                )
            }),
    )
}

impl Deck {
    pub(crate) fn reader_actions(
        &self,
        key: &CardKey,
        session: &std::path::Path,
        agent: &deck_core::agents::AgentSummary,
        inspector: bool,
        cx: &Context<Deck>,
    ) -> Div {
        let mut actions = row().flex_wrap().min_w_0().gap_1();
        let inspector_uid = match key {
            CardKey::Tab(uid) if inspector => Some(*uid),
            _ => None,
        };
        let session = std::sync::Arc::<std::path::Path>::from(session);
        if let Some(uid) = inspector_uid {
            let chat =
                act("inspect-chat", g::OPEN, "Open in chat", false).map(crate::chrome::raised);
            actions = actions.child(
                if let Some(why) = self.desktop.agent_chat_blocked(key, agent.advisor) {
                    off(chat, why)
                } else {
                    let agent = agent.clone();
                    let session = session.clone();
                    chat.on_click(cx.listener(move |d, _, _, cx| {
                        d.desktop.inspect_agent(uid, &session, &agent.id, None);
                        cx.notify();
                    }))
                },
            );
        }
        for (tab, name, glyph) in [
            (PopupTab::Transcript, "Read transcript", g::LIST),
            (PopupTab::Output, "Output", g::EYE),
            (PopupTab::Task, "Task", g::TARGET),
        ] {
            let button = act(name, glyph, name, false);
            if tab == PopupTab::Output && agent.output_path.is_none() {
                actions = actions.child(off(button, "No output file yet"));
                continue;
            }
            if tab == PopupTab::Task && agent.task.is_empty() {
                continue;
            }
            let agent = agent.clone();
            let session = session.clone();
            actions = actions.child(button.on_click(cx.listener(move |d, _, _, cx| {
                if let Some(uid) = inspector_uid {
                    d.desktop.inspect_agent(uid, &session, &agent.id, Some(tab));
                } else {
                    d.desktop.dashboard_action(A::Agent {
                        session: session.to_path_buf(),
                        id: agent.id.clone(),
                    });
                    d.desktop.detail_tab(tab);
                }
                cx.notify();
            })));
        }
        actions
    }

    // Dashboard snapshots intentionally carry only an excerpt. Resolve the
    // active branch on demand instead of loading every session when opening it.
    fn toggle_reply(&mut self, key: CardKey, cx: &mut Context<Self>) {
        if self.fleet.replies.remove(&key).is_none() {
            let Some(card) = self
                .desktop
                .dashboard()
                .and_then(|dash| dash.cards.iter().find(|c| c.key == key))
            else {
                return;
            };
            let Some(excerpt) = card.metrics.as_ref().and_then(|m| m.last_reply.clone()) else {
                return;
            };
            let pending = card.session.clone().map(|path| {
                let key = key.clone();
                cx.spawn(async move |this, cx| {
                    let full = cx
                        .background_executor()
                        .spawn(async move {
                            deck_core::agents::TranscriptReader::recent_reply(&path)
                                .map(|(text, _)| SharedString::from(text))
                        })
                        .await;
                    let _ = this.update(cx, |deck, cx| {
                        if let Some(reply) = deck.fleet.replies.get_mut(&key) {
                            reply.full = full;
                            if let Some(task) = reply.pending.take() {
                                task.detach();
                            }
                            cx.notify();
                        }
                    });
                })
            });
            self.fleet.replies.insert(
                key,
                ExpandedReply {
                    excerpt,
                    pending,
                    full: None,
                },
            );
        }
        cx.notify();
    }

    /// The opener leads the dashboard; other sessions start as compact summaries.
    pub(super) fn session_card(
        &self,
        i: usize,
        dash: &DashState,
        gates: &HashMap<CardKey, Gate>,
        cx: &Context<Deck>,
    ) -> Stateful<Div> {
        let c = &dash.cards[i];
        let status = tone(c.status.as_tab());
        let title = if c.title == "omp" || c.title.is_empty() {
            c.session
                .as_deref()
                .and_then(|path| self.nav.lookup(path))
                .map_or(c.title.as_str(), |(_, e)| e.session.label())
        } else {
            &c.title
        };
        let featured = self.fleet.featured(&c.key);
        let expanded = self
            .fleet
            .session_folds
            .get(&c.key)
            .copied()
            .unwrap_or(featured);
        let agents_expanded = self
            .fleet
            .agent_folds
            .get(&c.key)
            .copied()
            .unwrap_or(featured);
        let fold_key = c.key.clone();
        let open_key = c.key.clone();
        let mut info = format!("Id  {}\nFolder  {}", c.id, c.project);
        if let Some(b) = &c.branch {
            info.push_str(&format!("\nBranch  {b}"));
        }
        if let Some(s) = &c.session {
            info.push_str(&format!("\nFile  {}", s.display()));
        }
        let mut body = column()
            .child(
                row()
                    .flex_wrap()
                    .child(
                        disclosure("fold", expanded)
                            .flex_1()
                            .min_w(px(120.))
                            .child(session_heading(title).flex_1().min_w_0().text_size(px(14.)))
                            .tooltip(crate::inventory::tip(&info))
                            .on_navigate(cx.listener(move |d, _, _, cx| {
                                d.fleet.session_folds.insert(fold_key.clone(), !expanded);
                                cx.notify();
                            })),
                    )
                    .when(featured, |r| r.child(tag("Current session", MUTED)))
                    .child(tag(c.status.label(), status))
                    .child(
                        act("focus", g::OPEN, "", false)
                            .tooltip(crate::inventory::tip("Open session"))
                            .on_click(cx.listener(move |d, _, _, cx| {
                                d.desktop.dashboard_action(A::OpenCard(open_key.clone()));
                                cx.notify();
                            })),
                    ),
            )
            .child(
                row()
                    .flex_wrap()
                    .child(fact(g::FOLDER, c.project.clone(), MUTED).flex_1())
                    .when_some(c.branch.as_ref(), |r, b| {
                        r.child(badge(
                            g::BRANCH,
                            if c.worktree {
                                format!("{b} · worktree")
                            } else {
                                b.clone()
                            },
                            MUTED,
                        ))
                    })
                    .when(!c.age.is_empty(), |r| r.child(label(c.age.clone()))),
            );
        if let Some(m) = &c.metrics {
            body = body.child(
                row()
                    .flex_wrap()
                    .gap_1()
                    .when(!m.model.is_empty(), |r| {
                        r.child(badge(g::CPU, m.model.clone(), MUTED))
                    })
                    .when_some(m.thinking.as_ref(), |r, t| {
                        r.child(badge(g::BRAIN, t.clone(), MUTED))
                    })
                    .when(!expanded, |r| {
                        r.child(tag(m.cost.clone(), MUTED))
                            .when_some(m.ctx.as_ref(), |r, v| {
                                let hot = v.frac.filter(|f| *f >= 0.75).map(fill_color);
                                r.child(tag(format!("ctx {}", v.label), hot.unwrap_or(MUTED)))
                            })
                    })
                    .when(m.failed, |r| r.child(tag("last turn failed", DANGER))),
            );
        }
        if !expanded && let Some(line) = c.progress.as_ref().and_then(progress_line) {
            body = body.child(line);
        }
        if expanded {
            let mut details = column().gap_2();
            if let Some(m) = &c.metrics {
                details = details
                    .child(
                        row()
                            .flex_wrap()
                            .gap_x(px(34.))
                            .gap_y_2()
                            .py_1()
                            .child(metric("Cost", m.cost.clone()))
                            .child(metric("Input", m.input.clone()))
                            .child(metric("Output", m.output.clone()))
                            .when_some(m.ctx.as_ref(), |r, v| {
                                r.child(
                                    row()
                                        .gap_1()
                                        .child(metric("Context", v.label.clone()))
                                        .when_some(v.frac, |r, f| {
                                            r.child(meter(f, fill_color(f)).w(px(54.)))
                                        }),
                                )
                            }),
                    )
                    .when_some(m.last_reply.as_deref(), |b, r| {
                        let key = c.key.clone();
                        let expanded = self.fleet.replies.get(&key);
                        let section = b.child(
                            disclosure("last-reply", expanded.is_some())
                                .child(label("Latest response"))
                                .when(expanded.is_some_and(|e| e.pending.is_some()), |r| {
                                    r.child(busy_ring())
                                })
                                .on_navigate(
                                    cx.listener(move |d, _, _, cx| d.toggle_reply(key.clone(), cx)),
                                ),
                        );
                        match expanded {
                            Some(e) if e.excerpt == r && e.full.is_some() => section.child(
                                column()
                                    .id("reply-body")
                                    .max_h(px(256.))
                                    .map(crate::scrollbar::vertical)
                                    .child(quote(
                                        e.full.as_deref().unwrap_or(r),
                                        TEAL,
                                        0,
                                        Some("fleet-full-reply"),
                                    )),
                            ),
                            Some(e) => section.child(quote(r, LINE, 0, None)).when(
                                e.pending.is_none(),
                                |c| {
                                    c.child(label(if e.excerpt == r {
                                        "Preview only · Open the session for more"
                                    } else {
                                        "Reply changed · Reopen to refresh"
                                    }))
                                },
                            ),
                            None => section.child(quote(r, LINE, 2, None)),
                        }
                    });
            }
            if let Some(f) = &c.files {
                details = details.child(
                    row()
                        .flex_wrap()
                        .gap_1()
                        .when(f.is_clean(), |r| {
                            r.child(fact(g::CHECK, "No changes", MUTED))
                        })
                        .when(f.staged > 0, |r| {
                            r.child(tag(format!("{} staged", f.staged), TEAL))
                        })
                        .when(f.unstaged > 0, |r| {
                            r.child(tag(format!("{} modified", f.unstaged), GOLD))
                        })
                        .when(f.untracked > 0, |r| {
                            r.child(tag(format!("{} untracked", f.untracked), MUTED))
                        }),
                );
            }
            if let Some(p) = &c.progress {
                details = details.child(todo_block(i, p));
            }
            details = details.child(self.subagent_panel(i, agents_expanded, dash, gates, cx));
            body = body.child(details);
        }
        let id = match &c.key {
            CardKey::Tab(uid) => ElementId::from(("session-card", *uid as usize)),
            CardKey::Backend(name) => ElementId::from(SharedString::from(name.clone())),
        };
        let card = shell(id, body, true).flex_shrink_0();
        if featured || expanded {
            card.w_full()
        } else {
            card.w(px(310.)).max_w_full().flex_grow(1.)
        }
    }

    /// The panel of a session's subagents: counts and totals in its header, the delete controls
    /// (select mode, clean up) below it, then one nested card per agent.
    fn subagent_panel(
        &self,
        i: usize,
        open: bool,
        dash: &DashState,
        gates: &HashMap<CardKey, Gate>,
        cx: &Context<Deck>,
    ) -> Stateful<Div> {
        let c = &dash.cards[i];
        let view = c
            .session
            .as_ref()
            .and_then(|p| dash.sessions.get(p))
            .map(|s| &s.view);
        let agents = view.map_or(&[][..], |view| view.agents());
        let waiting = view.map_or(0, |v| {
            let waits = |c: &&fleet::AgentCard| c.doing.show() == fleet::Show::Waiting;
            v.cards.iter().filter(waits).count()
        });
        let (running, done, failed, stopped, parked) = view.map_or((0, 0, 0, 0, 0), |v| {
            let n = &v.counts;
            (
                n.running - waiting,
                n.done,
                n.failed,
                n.aborted + n.interrupted,
                n.parked,
            )
        });
        let key = c.key.clone();
        let gate = gates.get(&c.key).copied();
        let picked = dash.picked(&c.key);
        let none = HashSet::new();
        let collapsed = self.fleet.collapsed.get(&c.key).unwrap_or(&none);
        let order = view
            .filter(|_| open)
            .map(|v| fleet::roster(agents, |n| v.cards[n].live, dash.tree, collapsed))
            .unwrap_or_default();
        let head = row().flex_wrap().child(
            disclosure("expand", open)
                .flex_1()
                .flex_wrap()
                .tooltip(crate::inventory::tip(if open {
                    "Hide the subagents"
                } else {
                    "Show the subagents"
                }))
                .child(icon(g::BOT).text_size(px(14.)).text_color(rgb(MUTED)))
                .child(heading("Subagents"))
                .when(view.is_some(), |r| {
                    r.child(tag(agents.len().to_string(), MUTED))
                })
                .when(running > 0, |r| {
                    r.child(tag(format!("{running} running"), BLUE))
                })
                .when(waiting > 0, |r| {
                    r.child(
                        tag(format!("{waiting} waiting"), BLUE)
                            .id("waiting")
                            .tooltip(crate::inventory::tip(
                                "Running, but waiting for other agents, jobs or messages",
                            )),
                    )
                })
                .when(done > 0, |r| r.child(tag(format!("{done} done"), MUTED)))
                .when(parked > 0, |r| {
                    r.child(tag(format!("{parked} parked"), MUTED))
                })
                .when(failed > 0, |r| {
                    r.child(tag(format!("{failed} failed"), DANGER))
                })
                .when(stopped > 0, |r| {
                    r.child(tag(format!("{stopped} stopped"), GOLD))
                })
                .children(
                    view.into_iter()
                        .flat_map(|v| &v.aggregate)
                        .map(|m| tag(m.text.clone(), MUTED)),
                )
                .on_navigate(cx.listener(move |d, _, _, cx| {
                    d.fleet.agent_folds.insert(key.clone(), !open);
                    cx.notify();
                })),
        );
        let mut pane = inset().child(head);
        if open {
            let mut roster = column().gap_2();
            // The active card's controls need omp's live link; the others need their tab opened.
            if let Some(Gate::Blocked(why)) = gate
                && !agents.is_empty()
            {
                if c.active {
                    let ctl = self.desktop.agent_controls();
                    let note = match ctl.link {
                        fleet::Link::Live => why,
                        fleet::Link::Connecting => "Connecting to omp…",
                        fleet::Link::ReadOnly => {
                            "Live control is unavailable. Agents are read-only."
                        }
                        fleet::Link::Lost => "Live control disconnected.",
                        fleet::Link::Ended => "This session is no longer running.",
                    };
                    roster = roster.child(
                        row()
                            .flex_wrap()
                            .gap_2()
                            .px(px(5.))
                            .child(fact(g::ALERT, note, GOLD).flex_1().min_w(px(160.)))
                            .when(ctl.restart == fleet::Restart::Busy, |r| {
                                r.child(tag("Restart when idle", GOLD))
                            })
                            .when(ctl.restart == fleet::Restart::Ready, |r| {
                                r.child(
                                    act(
                                        "restart-live",
                                        g::REVIVE,
                                        "Restart with live control",
                                        false,
                                    )
                                    .tooltip(crate::inventory::tip(
                                        "Stops this omp process and resumes the same \
                                             session here, with the control extension loaded \
                                             (offered only while omp is idle)",
                                    ))
                                    .on_click(cx.listener(
                                        |d, _, _, cx| {
                                            d.desktop.dashboard_action(A::Restart);
                                            cx.notify();
                                        },
                                    )),
                                )
                            }),
                    );
                } else {
                    roster = roster.child(fact(g::ALERT, why, GOLD).px(px(5.)));
                }
            }
            if let Some(gate) = gate
                && !agents.is_empty()
                && let Some(path) = &c.session
            {
                roster = roster.child(self.agent_tools(
                    c.key.clone(),
                    path,
                    gate,
                    agents,
                    &order,
                    picked,
                    cx,
                ));
            }
            if view.is_none() && c.session.is_some() {
                roster = roster.child(label("Waiting for session data…").px(px(5.)));
            } else if agents.is_empty() {
                roster = roster.child(label("This session has not spawned subagents.").px(px(5.)));
            } else {
                for j in order {
                    roster = roster.child(self.agent_card(i, j, gate, picked, collapsed, dash, cx));
                }
            }
            pane = pane.child(roster);
        }
        div().id("subagents").child(pane)
    }

    /// The strip above a card's subagents: Select and Clean up, or in select mode the select-all
    /// box, the count, Clear, Cancel and Delete. Every delete goes through the host's gated
    /// confirmation; a card that cannot delete shows the controls disabled with the reason.
    #[allow(clippy::too_many_arguments)]
    fn agent_tools(
        &self,
        key: CardKey,
        path: &std::path::Path,
        gate: Gate,
        agents: &[deck_core::agents::AgentSummary],
        order: &[usize],
        picked: Option<&HashSet<String>>,
        cx: &Context<Deck>,
    ) -> Div {
        let tip = crate::inventory::tip;
        let mut tools = row().flex_wrap().gap_1();
        let Some(picked) = picked else {
            let select = act("select-mode", g::CHECK_CIRCLE, "Select", false);
            tools = tools.child(if gate.ready() {
                let key = key.clone();
                select
                    .tooltip(tip("Check subagents to delete several at once"))
                    .on_click(cx.listener(move |d, _, _, cx| {
                        d.desktop.dashboard_mut().select_agents(&key, true);
                        cx.notify();
                    }))
            } else {
                off(select, gate.why())
            });
            let Some(plan) = self
                .desktop
                .dashboard()
                .and_then(|dash| dash.cleanup_plan(&key))
            else {
                return tools;
            };
            let nothing = plan.is_empty();
            let name = if plan.total > 0 && gate != Gate::Busy {
                format!("Clean up ({})", plan.total)
            } else {
                "Clean up".to_owned()
            };
            let clean = act("cleanup", g::BROOM, &name, false);
            tools = tools.child(if !gate.ready() {
                off(clean, gate.why())
            } else if nothing {
                off(
                    clean,
                    "Nothing to clean up: every subagent is running or has a running child",
                )
            } else {
                let session = path.to_path_buf();
                let key = key.clone();
                clean
                    .tooltip(tip("Delete every subagent that is not running…"))
                    .on_click(cx.listener(move |d, _, _, cx| {
                        let Some(plan) = d
                            .desktop
                            .dashboard()
                            .and_then(|dash| dash.cleanup_plan(&key))
                            .cloned()
                        else {
                            return;
                        };
                        d.desktop.dashboard_action(A::Delete {
                            key: key.clone(),
                            session: session.clone(),
                            scope: Scope::CleanUp,
                            plan,
                        });
                        cx.notify();
                    }))
            });
            return tools.when(gate == Gate::Busy, |r| {
                r.child(tag("Deleting…", BLUE).h(px(26.)))
            });
        };
        // Advisors are never deleted; collapsed children are not offered by select-all.
        let ids = order.iter().map(|&j| &agents[j]).filter(|a| !a.advisor);
        let shown = ids.clone().filter(|a| picked.contains(&a.id)).count();
        let state = if shown == 0 {
            0
        } else if shown == ids.count() {
            2
        } else {
            1
        };
        let n = agents
            .iter()
            .filter(|a| !a.advisor && picked.contains(&a.id))
            .count();
        let plan = fleet::selected(agents, picked);
        let all_key = key.clone();
        tools = tools
            .child(
                button("pick-all")
                    .h(px(26.))
                    .gap_2()
                    .child(crate::inventory::checkbox(state))
                    .child(div().min_w(px(84.)).child(if n == 0 {
                        "None selected".to_owned()
                    } else {
                        format!("{n} selected")
                    }))
                    .tooltip(tip("Select or unselect every agent in the list"))
                    .on_click(cx.listener(move |d, _, _, cx| {
                        let none = HashSet::new();
                        let collapsed = d.fleet.collapsed.get(&all_key).unwrap_or(&none);
                        d.desktop
                            .dashboard_mut()
                            .pick_agents(&all_key, collapsed, None);
                        cx.notify();
                    })),
            )
            .when(n > 0, |r| {
                let key = key.clone();
                r.child(
                    act("clear-picked", g::MINUS, "Clear", false)
                        .tooltip(tip("Uncheck everything"))
                        .on_click(cx.listener(move |d, _, _, cx| {
                            d.desktop.dashboard_mut().select_agents(&key, true);
                            cx.notify();
                        })),
                )
            });
        let cancel_key = key.clone();
        let delete = act("delete-picked", g::TRASH, "Delete…", true);
        tools
            .child(div().flex_1())
            .when(gate == Gate::Busy, |r| {
                r.child(tag("Deleting…", BLUE).h(px(26.)))
            })
            .child(
                act("cancel-picked", g::X, "Cancel", false)
                    .tooltip(tip("Leave select mode (Esc)"))
                    .on_click(cx.listener(move |d, _, _, cx| {
                        d.desktop.dashboard_mut().select_agents(&cancel_key, false);
                        cx.notify();
                    })),
            )
            .child(if !gate.ready() {
                off(delete, gate.why())
            } else if plan.is_empty() {
                off(delete, "Check at least one agent")
            } else {
                let session = path.to_path_buf();
                delete
                    .tooltip(tip("Delete the checked agents…"))
                    .on_click(cx.listener(move |d, _, _, cx| {
                        d.desktop.dashboard_action(A::Delete {
                            key: key.clone(),
                            session: session.clone(),
                            scope: Scope::Selected,
                            plan: plan.clone(),
                        });
                        cx.notify();
                    }))
            })
    }

    /// One subagent: state, role, model and effort, assignment, usage and its actions.
    #[allow(clippy::too_many_arguments)]
    fn agent_card(
        &self,
        i: usize,
        j: usize,
        gate: Option<Gate>,
        picked: Option<&HashSet<String>>,
        collapsed: &HashSet<String>,
        dash: &DashState,
        cx: &Context<Deck>,
    ) -> Stateful<Div> {
        let tip = crate::inventory::tip;
        let c = &dash.cards[i];
        let path = c.session.clone().unwrap_or_default();
        let view = &dash.sessions[&path].view;
        let a = &view.agents()[j];
        let v = &view.cards[j];
        let (state, scolor) = agent_state(v.live, a.status, v.doing);
        let ctl = self.desktop.agent_controls();
        let pending = c.active && ctl.pending(&a.id).is_some();
        let tree_indent = if dash.tree {
            a.depth.min(8) as f32 * 14.
        } else {
            0.
        };
        let mut title = row().gap_2();
        if let Some(picked) = picked
            && !a.advisor
        {
            let key = c.key.clone();
            let id = a.id.clone();
            let on = picked.contains(&id);
            title = title.child(
                button("pick")
                    .px(px(3.))
                    .py(px(3.))
                    .child(crate::inventory::checkbox(if on { 2 } else { 0 }))
                    .tooltip(tip(if on {
                        "Selected for deletion"
                    } else {
                        "Select for deletion"
                    }))
                    .on_click(cx.listener(move |d, e: &ClickEvent, _, cx| {
                        let none = HashSet::new();
                        let collapsed = d.fleet.collapsed.get(&key).unwrap_or(&none);
                        d.desktop.dashboard_mut().pick_agents(
                            &key,
                            collapsed,
                            Some((&id, e.modifiers().shift)),
                        );
                        cx.notify();
                    })),
            );
        }
        if dash.tree && a.depth > 0 {
            title = title.child(icon(g::ELBOW).text_size(px(12.)).text_color(rgb(MUTED)));
        }
        title = title
            .child(dot(scolor))
            .child(heading(a.id.clone()).flex_1().min_w_0())
            .when(v.unread > 0, |r| {
                r.child(
                    tag(format!("{} unread", v.unread), GOLD)
                        .id(("unread", j))
                        .tooltip(tip("IRC messages the main session has not read")),
                )
            })
            .child(tag(state, scolor))
            .when(dash.tree && v.children > 0, |r| {
                let key = c.key.clone();
                let id = a.id.clone();
                let closed = collapsed.contains(&a.id);
                r.child(
                    button(("kids", j))
                        .h(px(22.))
                        .px(px(5.))
                        .gap_1()
                        .text_size(px(11.))
                        .child(chevron(!closed))
                        .child(v.children.to_string())
                        .tooltip(tip(if closed {
                            "Expand children"
                        } else {
                            "Collapse children"
                        }))
                        .on_navigate(cx.listener(move |d, _, _, cx| {
                            let s = d.fleet.collapsed.entry(key.clone()).or_default();
                            if !s.remove(&id) {
                                s.insert(id.clone());
                            }
                            cx.notify();
                        })),
                )
            });
        let mut ids = row().flex_wrap().gap_1();
        if a.advisor {
            ids = ids.child(tag("advisor", GOLD));
        }
        if let Some(kind) = &a.agent {
            ids = ids.child(tag(kind.clone(), BLUE));
        }
        if !v.role.is_empty() {
            ids = ids.child(
                tag(v.role.clone(), MUTED)
                    .id(("role", j))
                    .tooltip(tip("Model role")),
            );
        }
        ids = ids
            .child(badge(
                g::CPU,
                if v.short_model.is_empty() {
                    "Unknown model".to_owned()
                } else {
                    v.short_model.clone()
                },
                BLUE,
            ))
            // omp records no level for an agent that never set one.
            .when_some(
                a.thinking
                    .clone()
                    .or_else(|| Some(v.thinking.clone()).filter(|t| !t.is_empty())),
                |ids, level| ids.child(badge(g::BRAIN, level, MUTED)),
            );
        let mut body = column().child(title).child(ids);
        if !a.task.is_empty() {
            let expanded = self.fleet.tasks.contains(&a.path);
            let source = a.clone();
            body = body
                .child(
                    disclosure("assignment", expanded)
                        .child(label("Assignment"))
                        .on_navigate(cx.listener(move |d, _, _, cx| {
                            if !d.fleet.tasks.remove(&source.path) {
                                d.fleet.tasks.insert(source.path.clone());
                            }
                            cx.notify();
                        })),
                )
                .child(if expanded {
                    column()
                        .id("full-assignment")
                        .max_h(px(218.))
                        .map(crate::scrollbar::vertical)
                        .child(quote(&a.task, BLUE, 0, Some("fleet-assignment")))
                        .into_any_element()
                } else {
                    label(v.gist.clone()).line_clamp(2).into_any()
                });
        }
        if a.status == AgentStatus::Failed
            && let Some(e) = &a.error
        {
            body = body.child(fact(g::ALERT, e.clone(), DANGER));
        } else if a.status == AgentStatus::Running
            && let Some(cur) = &a.current
        {
            body = body.child(fact(g::ACTIVITY, cur.clone(), BLUE));
        }
        let mut tools = row()
            .flex_wrap()
            .gap_1()
            .border_t_1()
            .border_color(rgb(LINE))
            .pt_2();
        let view_btn = act(("view", j), g::OPEN, "Open in chat", false).map(crate::chrome::raised);
        tools = tools.child(match self.desktop.agent_chat_blocked(&c.key, a.advisor) {
            Some(why) => off(view_btn, why),
            None => {
                let session = path.clone();
                let id = a.id.clone();
                view_btn
                    .tooltip(tip("Open this agent in the session's chat view"))
                    .on_click(cx.listener(move |d, _, _, cx| {
                        d.desktop.dashboard_action(A::OpenInChat {
                            session: session.clone(),
                            id: id.clone(),
                        });
                        cx.notify();
                    }))
            }
        });
        tools = tools.child(self.reader_actions(&c.key, &path, a, false, cx));
        if c.active
            && let Some(err) = ctl.error(&a.id)
        {
            body = body.child(fact(g::ALERT, err.to_owned(), DANGER));
        }
        if pending {
            tools = tools.child(tag("Working…", BLUE));
        }
        if !a.advisor
            && c.active
            && !pending
            && ctl.link == fleet::Link::Live
            && let Some(status) = v.live
        {
            let id = a.id.clone();
            let key = c.key.clone();
            let revive = matches!(status, LiveStatus::Parked | LiveStatus::Aborted);
            let agent = id.clone();
            tools = tools.child(
                act(
                    ("control", j),
                    if revive { g::REVIVE } else { g::STOP },
                    if revive { "Revive" } else { "Kill…" },
                    !revive,
                )
                .tooltip(tip(if revive {
                    "Revive this agent"
                } else {
                    "Kill this agent…"
                }))
                .on_click(cx.listener(move |d, _, _, cx| {
                    if d.desktop.active().map(CardKey::Tab) == Some(key.clone()) {
                        d.desktop.dashboard_action(if revive {
                            A::Revive(id.clone())
                        } else {
                            A::Kill(id.clone())
                        });
                        cx.notify();
                    }
                })),
            );
            let key = c.key.clone();
            let message = act(("message", j), g::SEND, "Message", false);
            tools = tools.child(
                if let Some(why) = fleet::chat_disabled_reason(ctl.link, v.live) {
                    off(message, why)
                } else {
                    message
                        .tooltip(tip("Send this agent a message"))
                        .on_click(cx.listener(move |d, _, w, cx| {
                            let field = cx.new(|cx| Composer::field("", cx));
                            field.update(cx, |e, cx| e.focus(w, cx));
                            d.fleet.message = Some((key.clone(), agent.clone(), field));
                            cx.notify();
                        }))
                },
            );
        }
        // Advisors are never deleted, and select mode deletes through its own strip.
        if !a.advisor
            && picked.is_none()
            && let Some(gate) = gate
        {
            let delete = act(("delete", j), g::TRASH, "", true);
            tools = tools.child(if gate.ready() {
                let key = c.key.clone();
                let session = path.clone();
                let id = a.id.clone();
                delete
                    .tooltip(tip("Delete this agent…"))
                    .on_click(cx.listener(move |d, _, _, cx| {
                        let plan = d
                            .desktop
                            .dashboard()
                            .and_then(|dash| dash.sessions.get(&session))
                            .map(|s| fleet::selected(s.view.agents(), &HashSet::from([id.clone()])))
                            .unwrap_or_default();
                        if !plan.is_empty() {
                            d.desktop.dashboard_action(A::Delete {
                                key: key.clone(),
                                session: session.clone(),
                                scope: Scope::One(id.clone()),
                                plan,
                            });
                        }
                        cx.notify();
                    }))
            } else {
                off(delete, gate.why())
            });
        }
        body = body
            .child(
                row().flex_wrap().child(
                    row()
                        .flex_1()
                        .min_w_0()
                        .flex_wrap()
                        .gap_1()
                        .children(v.metrics.iter().map(|m| tag(m.text.clone(), MUTED)))
                        .when(!v.age.is_empty(), |r| r.child(label(v.age.clone())))
                        .when_some(v.ctx.as_ref(), |r, x| {
                            r.child(
                                row()
                                    .id(("ctx", j))
                                    .w(px(96.))
                                    .gap_1()
                                    .tooltip(tip(&x.tip))
                                    .child(meter(x.frac, fill_color(x.frac)))
                                    .child(
                                        label(format!("{:.0}%", x.frac * 100.)).text_size(px(11.)),
                                    ),
                            )
                        })
                        .when(!dash.tree && v.parent.is_some(), |r| {
                            r.child(
                                fact(g::ELBOW, v.parent.clone().unwrap_or_default(), MUTED)
                                    .id(("parent", j))
                                    .tooltip(tip("Spawned by this agent")),
                            )
                        }),
                ),
            )
            .child(tools);
        if let Some((key, id, edit)) = &self.fleet.message
            && key == &c.key
            && id == &a.id
        {
            body = body.child(
                row()
                    .flex_wrap()
                    .items_start()
                    .gap_1()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(160.))
                            .capture_action(cx.listener(
                                |d, action: &crate::composer::Edit, _, cx| {
                                    if matches!(action, crate::composer::Edit::Submit) {
                                        cx.stop_propagation();
                                        d.send_agent_message(cx);
                                    }
                                },
                            ))
                            .child(edit.clone()),
                    )
                    .child({
                        let send = act("send-agent", g::SEND, "Send", false);
                        if self.desktop.can_message_agent(key, id) {
                            send.tooltip(tip("Enter sends · Shift+Enter adds a line"))
                                .on_click(cx.listener(|d, _, _, cx| d.send_agent_message(cx)))
                        } else {
                            off(send, "This agent cannot receive messages right now")
                        }
                    })
                    .child(
                        act("cancel-agent-chat", g::X, "Cancel", false)
                            .tooltip(tip("Discard this message (Esc)"))
                            .on_click(cx.listener(|d, _, _, cx| {
                                d.fleet.message = None;
                                cx.notify();
                            })),
                    ),
            );
        }
        column().id(("agent", j)).pl(px(tree_indent)).child(
            shell("agent-card", body, false)
                .border_l_2()
                .border_color(blend(LINE, scolor, 0.48)),
        )
    }
}

/// The session's todo list: phases, tasks with their state, and the goal.
fn todo_block(i: usize, p: &deck_core::ctl::Progress) -> crate::scrollbar::Area {
    let all = || p.phases.iter().flat_map(|ph| &ph.tasks);
    let total = all().count();
    let done = all().filter(|t| t.status == TodoStatus::Completed).count();
    let mut b = inset()
        .id(("todo", i))
        .max_h(px(170.))
        .map(crate::scrollbar::vertical);
    if total > 0 {
        b = b.child(
            row()
                .child(meter(done as f32 / total as f32, BLUE))
                .child(label(format!("{done}/{total}")).text_size(px(11.))),
        );
    }
    if let Some(goal) = &p.goal {
        b = b.child(
            row()
                .items_start()
                .gap_1()
                .text_size(px(12.))
                .text_color(rgb(MUTED))
                .child(icon(g::TARGET).text_size(px(12.)).flex_shrink_0())
                .child(
                    div()
                        .min_w_0()
                        .whitespace_normal()
                        .child(crate::live::rich_markdown::inline(&goal.objective)),
                ),
        );
    }
    for phase in &p.phases {
        b = b.child(
            div()
                .text_size(px(11.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(MUTED))
                .child(phase.name.clone()),
        );
        for task in &phase.tasks {
            let (glyph, color) = todo_look(&task.status);
            b = b.child(
                row()
                    .items_start()
                    .gap_2()
                    .child(
                        div()
                            .h(px(17.))
                            .flex()
                            .items_center()
                            .child(icon(glyph).text_size(px(12.)).text_color(rgb(color))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.))
                            .line_height(px(17.))
                            .text_color(rgb(if color == MUTED { MUTED } else { INK }))
                            .child(crate::live::rich_markdown::inline(&task.content)),
                    ),
            );
        }
    }
    b
}
