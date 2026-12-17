use super::{button, cycle_tab, disabled, group, overlay, reports};
use crate::{
    Deck,
    chrome::{ink as rgb, *},
    inventory::{DANGER, tip},
    search::{Changed, Search},
};
use deck_service::gateway::protocol::{LoginOutcome, LoginView, OmpAccountsView, SecretText};
use desktop::usage::{self, LoginAction as L, Step};
use gpui::{prelude::*, *};
use std::time::Duration;

const ANSWER_HOLD: Duration = Duration::from_secs(4);

#[derive(Default)]
pub(super) struct Wizard {
    focus: Option<FocusHandle>,
    previous: Option<FocusHandle>,
    providers: Option<Entity<Search>>,
    prompt: AnswerSlot,
    manual: AnswerSlot,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct AnswerKey {
    job: u64,
    seq: u64,
}

#[derive(Default)]
struct AnswerSlot {
    field: Option<(AnswerKey, Entity<Search>)>,
    sent: Option<AnswerKey>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AnswerKind {
    Prompt,
    Manual,
}

impl AnswerKind {
    const ALL: [Self; 2] = [Self::Prompt, Self::Manual];

    fn id(self) -> &'static str {
        match self {
            Self::Prompt => "provider-prompt",
            Self::Manual => "provider-manual",
        }
    }
}

struct Request<'a> {
    key: AnswerKey,
    message: &'a str,
    hint: Option<&'a str>,
    masked: bool,
    allow_empty: bool,
    trim: bool,
}

impl<'a> Request<'a> {
    fn from_flow(flow: &'a LoginView, kind: AnswerKind) -> Option<Self> {
        let job = flow.job;
        Some(match kind {
            AnswerKind::Prompt => {
                let p = flow.prompt.as_ref()?;
                Self {
                    key: AnswerKey { job, seq: p.seq },
                    message: &p.message,
                    hint: p.placeholder.as_deref().filter(|_| !p.masked),
                    masked: p.masked,
                    allow_empty: p.allow_empty,
                    trim: false,
                }
            }
            AnswerKind::Manual => Self {
                key: AnswerKey {
                    job,
                    seq: flow.manual?,
                },
                message: "Paste the final redirect URL or authorization code if the browser did not complete sign-in.",
                hint: None,
                masked: true,
                allow_empty: false,
                trim: true,
            },
        })
    }
}

impl AnswerSlot {
    fn waiting(&self, key: AnswerKey) -> bool {
        self.sent == Some(key)
    }

    fn clear_field(&mut self, cx: &mut App) {
        if let Some((_, field)) = self.field.take() {
            field.update(cx, |f, cx| f.populate("", cx));
        }
    }

    fn retire(&mut self, current: Option<AnswerKey>, cx: &mut App) {
        if self
            .field
            .as_ref()
            .is_some_and(|(key, _)| Some(*key) != current)
        {
            self.clear_field(cx);
        }
        if self.sent != current {
            self.sent = None;
        }
    }
}

impl Deck {
    pub(crate) fn set_login_return_focus(&mut self, previous: Option<FocusHandle>) {
        if self.usage.login.focus.is_none() {
            self.usage.login.previous = previous;
        }
    }

    pub(crate) fn close_provider_login(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.desktop.login_action(L::Close);
        self.usage.login.retire(cx);
        let previous = self.usage.login.previous.take();
        self.usage.login = Wizard::default();
        if let Some(focus) = previous.or_else(|| self.usage.focus.clone()) {
            focus.focus(w, cx);
        } else {
            self.request_focus = true;
        }
        cx.notify();
    }

    pub(crate) fn provider_login_panel(&mut self, w: &mut Window, cx: &mut Context<Self>) -> Div {
        if !self.desktop.usage_open() {
            self.desktop.update_usage();
        }
        let wizard = &mut self.usage.login;
        let focus = wizard
            .focus
            .get_or_insert_with(|| {
                wizard.previous = wizard.previous.take().or_else(|| w.focused(cx));
                let focus = cx.focus_handle();
                focus.focus(w, cx);
                focus
            })
            .clone();
        let view = self.desktop.account_view();
        let Some(step) = self.desktop.login_step(view.as_deref()) else {
            return div();
        };
        let contents = wizard.render(
            step,
            view.as_deref(),
            self.desktop.login_error(),
            self.desktop.login_provider(),
            w,
            cx,
        );
        let card = panel()
            .id("provider-login-dialog")
            .w((w.viewport_size().width * 0.94).min(px(610.)))
            .h(relative(0.88))
            .shadow_lg()
            .occlude()
            .p_3()
            .gap_2()
            .track_focus(&focus)
            .tab_group()
            .tab_stop(false)
            .on_key_down(cx.listener(|d, e: &KeyDownEvent, w, cx| {
                if cycle_tab(&e.keystroke, w, cx) {
                    cx.stop_propagation();
                } else if e.keystroke.key == "enter" && e.keystroke.modifiers == Modifiers::none() {
                    for kind in AnswerKind::ALL {
                        if let Some((key, field)) = &d.usage.login.slot(kind).field
                            && field.read(cx).focused(w)
                        {
                            d.submit_provider_answer(kind, *key, w, cx);
                            cx.stop_propagation();
                            break;
                        }
                    }
                }
            }))
            .child(row().flex_wrap().justify_between().flex_shrink_0().pb_2().border_b_1().border_color(rgb(LINE))
                .child(column().gap_1()
                    .child(heading("Provider sign-in").text_size(rems(1.24)))
                    .child(label("omp stores your credentials. OmpDeck never shows a stored key or token.")))
                .child(button("close-provider-login").map(crate::chrome::neutral).child("Close").tooltip(tip("Close (Esc)")).on_click(
                    cx.listener(|d, _, w, cx| d.close_provider_login(w, cx)),
                )))
            .child(contents);
        overlay("provider-login-scrim", card)
    }

    fn submit_provider_answer(
        &mut self,
        kind: AnswerKind,
        key: AnswerKey,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = self.desktop.account_view();
        let Some(Step::Flow(flow)) = self.desktop.login_step(view.as_deref()) else {
            return;
        };
        let Some(request) = Request::from_flow(flow, kind).filter(|r| r.key == key) else {
            return;
        };
        let slot = self.usage.login.slot_mut(kind);
        let Some((_, field)) = slot
            .field
            .as_ref()
            .filter(|(field_key, _)| *field_key == key)
        else {
            return;
        };
        let value = field.read(cx).value();
        let value = if request.trim { value.trim() } else { value };
        if value.is_empty() && !request.allow_empty {
            return;
        }
        let value = SecretText::new(value);
        slot.clear_field(cx);
        slot.sent = Some(key);
        self.desktop.login_action(L::Answer {
            job: key.job,
            seq: key.seq,
            value,
        });
        // Keep the other pending field and its contents; only move focus off the field just sent.
        let wizard = &self.usage.login;
        let other = if kind == AnswerKind::Prompt {
            AnswerKind::Manual
        } else {
            AnswerKind::Prompt
        };
        if let Some((_, field)) = &wizard.slot(other).field {
            field.update(cx, |field, cx| field.focus(w, cx));
        } else if let Some(focus) = &wizard.focus {
            focus.focus(w, cx);
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(ANSWER_HOLD).await;
            let _ = this.update(cx, |d, cx| {
                let slot = d.usage.login.slot_mut(kind);
                if slot.sent == Some(key) {
                    slot.sent = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }
}

fn login_button<F>(id: &'static str, name: &'static str, cx: &Context<Deck>, f: F) -> Stateful<Div>
where
    F: Fn(&mut Deck, &mut Window, &mut Context<Deck>) + 'static,
{
    button(id)
        .child(name)
        .on_click(cx.listener(move |d, _, w, cx| {
            f(d, w, cx);
            cx.notify();
        }))
}

fn back(name: &'static str, cx: &Context<Deck>) -> Stateful<Div> {
    login_button("login-back", name, cx, |d, _, cx| {
        d.usage.login.retire(cx);
        d.usage.login.providers = None;
        d.desktop.login_back();
    })
}

fn recover(provider: Option<&str>, cx: &Context<Deck>) -> Div {
    row()
        .flex_wrap()
        .child(back("Back to providers", cx))
        .when_some(provider, |r, provider| {
            let provider = provider.to_owned();
            r.child(login_button(
                "retry-provider-login",
                "Try again",
                cx,
                move |d, _, cx| {
                    d.usage.login.retire(cx);
                    d.desktop.login_action(L::Start(provider.clone()));
                },
            ))
        })
}

impl Wizard {
    fn slot(&self, kind: AnswerKind) -> &AnswerSlot {
        match kind {
            AnswerKind::Prompt => &self.prompt,
            AnswerKind::Manual => &self.manual,
        }
    }

    fn slot_mut(&mut self, kind: AnswerKind) -> &mut AnswerSlot {
        match kind {
            AnswerKind::Prompt => &mut self.prompt,
            AnswerKind::Manual => &mut self.manual,
        }
    }

    fn retire(&mut self, cx: &mut App) {
        self.prompt.retire(None, cx);
        self.manual.retire(None, cx);
    }

    fn render(
        &mut self,
        step: Step<'_>,
        view: Option<&OmpAccountsView>,
        error: Option<&str>,
        provider: Option<&str>,
        w: &mut Window,
        cx: &mut Context<Deck>,
    ) -> crate::scrollbar::Area {
        let body = column()
            .id("login-steps")
            .map(crate::scrollbar::vertical)
            .gap_2()
            .flex_1();
        if !matches!(&step, Step::Flow(_)) {
            if AnswerKind::ALL.iter().any(|&kind| {
                self.slot(kind)
                    .field
                    .as_ref()
                    .is_some_and(|(_, field)| field.read(cx).focused(w))
            }) && let Some(focus) = &self.focus
            {
                focus.focus(w, cx);
            }
            self.retire(cx);
        }
        if !matches!(&step, Step::Pick)
            && let Some(search) = self.providers.take()
            && search.read(cx).focused(w)
            && let Some(focus) = &self.focus
        {
            focus.focus(w, cx);
        }
        match step {
            Step::Pick => body.child(self.picker(view, w, cx)),
            Step::Starting => body.child(
                group().child(
                    row()
                        .child(busy_ring())
                        .child(label("Starting omp sign-in…")),
                ),
            ),
            Step::Refused => body.child(
                group()
                    .child(heading("Could not start sign-in").text_color(rgb(DANGER)))
                    .child(label(
                        error
                            .unwrap_or("omp refused the sign-in request")
                            .to_owned(),
                    ))
                    .child(recover(provider, cx)),
            ),
            Step::Gone => body.child(
                group()
                    .child(heading("This login is no longer active"))
                    .child(label(
                        "Start it again if the provider did not finish signing you in.",
                    ))
                    .child(recover(provider, cx)),
            ),
            Step::Result(l, LoginOutcome::Done { label: who }) => body.child(
                group()
                    .child(reports::badge("Signed in", TEAL))
                    .child(heading(who.as_ref().map_or_else(
                        || l.name.clone(),
                        |who| format!("{} · {who}", l.name),
                    )))
                    .child(label(
                        "Running sessions pick up the account on their next request.",
                    ))
                    .child(
                        row()
                            .flex_wrap()
                            .child(login_button("login-done", "Done", cx, |d, w, cx| {
                                d.close_provider_login(w, cx)
                            }))
                            .child(back("Log in to another", cx)),
                    ),
            ),
            Step::Result(l, outcome) => {
                let (message, tint) = match outcome {
                    LoginOutcome::Failed(error) => (error.clone(), DANGER),
                    _ => ("The login was cancelled.".to_owned(), GOLD),
                };
                body.child(
                    group()
                        .child(heading(l.name.clone()))
                        .child(label(message).text_color(rgb(tint)))
                        .child(recover(Some(&l.provider), cx)),
                )
            }
            Step::Flow(l) => body.child(self.flow(l, w, cx)),
        }
    }

    fn picker(
        &mut self,
        view: Option<&OmpAccountsView>,
        w: &mut Window,
        cx: &mut Context<Deck>,
    ) -> Div {
        let search = self.providers.get_or_insert_with(|| {
            let field = cx.new(|cx| Search::new("Find a login provider", cx));
            cx.subscribe(&field, |_, _, _: &Changed, cx| cx.notify())
                .detach();
            field.update(cx, |field, cx| field.focus(w, cx));
            field
        });
        let query = search.read(cx).value().to_lowercase();
        let mut pick = column()
            .gap_2()
            .flex_shrink_0()
            .child(search.clone())
            .child(
                row()
                    .flex_wrap()
                    .justify_between()
                    .child(label("Choose a provider to connect"))
                    .child(login_button(
                        "refresh-login-providers",
                        "Reload providers",
                        cx,
                        |d, _, _| d.desktop.login_action(L::Reload),
                    )),
            );
        if let Some(view) = view {
            if let Some(error) = &view.error {
                pick = pick.child(label(error.clone()).text_color(rgb(DANGER)));
            }
            if view.loading {
                pick = pick.child(row().child(busy_ring()).child(label("Reading providers…")));
            }
            let mut providers = view
                .providers
                .iter()
                .filter(|p| {
                    query.split_whitespace().all(|word| {
                        [&p.name, &p.id, &p.store]
                            .iter()
                            .any(|s| s.to_lowercase().contains(word))
                    })
                })
                .peekable();
            if providers.peek().is_none() && !view.loading {
                pick = pick.child(label("No matching providers."));
            }
            pick = pick.children(providers.map(|p| {
                let id = p.id.clone();
                let available = p.available && !p.disabled;
                let info = row()
                    .flex_wrap()
                    .child(heading(p.name.clone()))
                    .child(label(id.clone()))
                    .when_some(usage::origin_badge(p), |r, text| {
                        r.child(reports::badge(text, MUTED))
                    });
                let option = group().id(format!("login-provider-{id}")).p_2();
                if !available {
                    return option.child(info.child(reports::badge("Unavailable", GOLD)));
                }
                option
                    .child(info)
                    .tab_index(0)
                    .cursor_pointer()
                    .focus_visible(|s| s.border_color(rgb(INK)))
                    .hover(|s| {
                        s.bg(rgb(MUTED).alpha(0.16))
                            .border_color(rgb(MUTED))
                            .shadow(vec![
                                BoxShadow::new(px(0.), px(1.), gpui::white().alpha(0.12))
                                    .blur_radius(px(2.))
                                    .inset(),
                                BoxShadow::new(px(0.), px(3.), gpui::black().alpha(0.28))
                                    .blur_radius(px(5.)),
                            ])
                    })
                    .on_click(cx.listener(move |d, _, _, cx| {
                        d.desktop.login_action(L::Start(id.clone()));
                        cx.notify();
                    }))
            }));
        } else {
            pick = pick.child(row().child(busy_ring()).child(label("Reading providers…")));
        }
        pick
    }

    fn flow(&mut self, flow: &LoginView, w: &mut Window, cx: &mut Context<Deck>) -> Div {
        let mut body = column().gap_2().flex_shrink_0().child(
            group()
                .child(heading(flow.name.clone()))
                .when_some(flow.progress.last(), |b, text| b.child(label(text.clone()))),
        );
        if let Some(auth) = &flow.auth {
            let url = usage::browser_url(auth).to_owned();
            let link = auth.url.clone();
            let mut auth_card = group().child(heading("Complete sign-in in your browser"));
            if let Some(instructions) = &auth.instructions {
                if let Some(code) = usage::device_code(instructions) {
                    let code = code.to_owned();
                    auth_card = auth_card.child(
                        row()
                            .flex_wrap()
                            .child(label("Device code"))
                            .child(heading(code.clone()).text_size(rems(1.3)))
                            .child(login_button(
                                "copy-provider-code",
                                "Copy device code",
                                cx,
                                move |d, _, _| {
                                    d.desktop.login_action(L::Copy(code.clone(), "device code"));
                                },
                            )),
                    );
                }
                auth_card = auth_card.child(label(instructions.clone()));
            }
            body = body.child(
                auth_card.child(
                    row()
                        .flex_wrap()
                        .child(login_button(
                            "open-provider-browser",
                            "Open browser",
                            cx,
                            move |d, _, _| d.desktop.login_action(L::OpenUrl(url.clone())),
                        ))
                        .child(login_button(
                            "copy-provider-url",
                            "Copy sign-in link",
                            cx,
                            move |d, _, _| {
                                d.desktop
                                    .login_action(L::Copy(link.clone(), "sign-in link"))
                            },
                        )),
                ),
            );
        }
        let mut focus_new = !AnswerKind::ALL.iter().any(|&kind| {
            self.slot(kind).field.as_ref().is_some_and(|(key, field)| {
                Request::from_flow(flow, kind).is_some_and(|r| r.key == *key)
                    && field.read(cx).focused(w)
            })
        });
        for kind in AnswerKind::ALL {
            let request = Request::from_flow(flow, kind);
            let slot = self.slot_mut(kind);
            slot.retire(request.as_ref().map(|r| r.key), cx);
            let Some(r) = request else { continue };
            let mut panel = group()
                .id(kind.id())
                .child(heading(match kind {
                    AnswerKind::Prompt => "Provider question",
                    AnswerKind::Manual => "Manual authorization",
                }))
                .child(label(r.message.to_owned()));
            if slot.waiting(r.key) {
                body = body.child(panel.child(label("Answer sent · waiting for omp…")));
                continue;
            }
            let (_, field) = slot.field.get_or_insert_with(|| {
                let field = cx.new(|cx| {
                    if r.masked {
                        Search::masked(cx)
                    } else {
                        Search::new("Your answer", cx)
                    }
                });
                cx.subscribe(&field, |_, _, _: &Changed, cx| cx.notify())
                    .detach();
                if focus_new {
                    field.update(cx, |field, cx| field.focus(w, cx));
                    focus_new = false;
                }
                (r.key, field)
            });
            panel = panel
                .when_some(r.hint, |b, hint| b.child(label(hint.to_owned())))
                .child(field.clone());
            let value = field.read(cx).value();
            let enabled = r.allow_empty
                || if r.trim {
                    !value.trim().is_empty()
                } else {
                    !value.is_empty()
                };
            let key = r.key;
            let name = if kind == AnswerKind::Manual {
                "Submit authorization"
            } else {
                "Continue"
            };
            let submit = if enabled {
                login_button("send-provider-answer", name, cx, move |d, w, cx| {
                    d.submit_provider_answer(kind, key, w, cx)
                })
            } else {
                disabled("send-provider-answer-disabled", name)
            };
            body = body.child(panel.child(row().child(submit)));
        }
        let job = flow.job;
        body.child(row().child(login_button(
            "cancel-provider-login",
            "Cancel login",
            cx,
            move |d, _, _| d.desktop.login_action(L::Cancel(job)),
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::{AnswerKey, AnswerKind, LoginView, Request, Wizard};
    use deck_service::gateway::protocol::LoginPrompt;

    #[test]
    fn a_pending_prompt_does_not_hide_the_manual_fallback() {
        let flow = LoginView {
            job: 9,
            provider: "test".into(),
            name: "Test".into(),
            auth: None,
            manual: Some(1),
            prompt: Some(LoginPrompt {
                seq: 2,
                message: "Continue?".into(),
                placeholder: None,
                allow_empty: true,
                masked: false,
            }),
            progress: vec![],
            outcome: None,
        };
        let manual = Request::from_flow(&flow, AnswerKind::Manual).unwrap();
        let prompt = Request::from_flow(&flow, AnswerKind::Prompt).unwrap();
        let mut wizard = Wizard::default();
        wizard.slot_mut(AnswerKind::Prompt).sent = Some(prompt.key);
        assert!(wizard.slot(AnswerKind::Prompt).waiting(prompt.key));
        assert!(!wizard.slot(AnswerKind::Manual).waiting(manual.key));
        assert!(!wizard.slot(AnswerKind::Prompt).waiting(AnswerKey {
            job: 10,
            seq: prompt.key.seq
        }));
    }
}
