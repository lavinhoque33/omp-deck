use super::*;
use crate::context_menu::{Item, Menu, Popup};

enum Choice {
    Details(Fold, bool),
    Run(O),
}

pub(crate) struct Actions {
    popup: Popup,
    title: String,
    choices: Vec<(&'static str, &'static str, Choice, bool)>,
}

impl Actions {
    pub(crate) fn render(&self, w: &Window, cx: &Context<Deck>) -> Div {
        let items = self
            .choices
            .iter()
            .enumerate()
            .map(|(i, (label, glyph, _, enabled))| {
                let mut item = Item::new(i, *label, "info").enabled(*enabled);
                item.glyph = glyph;
                item.danger = *glyph == g::STOP;
                item.separator = item.danger;
                item
            })
            .collect();
        div().child(
            self.popup
                .render(self.title.clone(), items, w, cx, Deck::orch_pick),
        )
    }
}

impl Deck {
    fn orch_pick(&mut self, i: Option<usize>, w: &mut Window, cx: &mut Context<Self>) {
        let Some(Menu::Orch(m)) = self.menu.take() else {
            return;
        };
        m.popup.restore_focus(w, cx);
        cx.notify();
        if let Some((_, _, choice, true)) = i.and_then(|i| m.choices.into_iter().nth(i)) {
            match choice {
                Choice::Run(a) => self.orch_command(a, cx),
                Choice::Details(key, open) => {
                    self.fleet.folds.insert(key, open);
                }
            }
        }
    }
}

fn popup(e: &MouseDownEvent, w: &mut Window, cx: &mut Context<Deck>) -> Popup {
    cx.stop_propagation();
    w.prevent_default();
    Popup::open(e.position, w.focused(cx), w, cx, |d, _, _, cx| {
        if matches!(d.menu, Some(Menu::Orch(_))) {
            d.menu = None;
            cx.notify();
        }
    })
}

pub(super) fn node_menu(
    b: Stateful<Div>,
    key: Fold,
    open: bool,
    cx: &Context<Deck>,
) -> Stateful<Div> {
    b.on_mouse_down(
        MouseButton::Right,
        cx.listener(move |d, e: &MouseDownEvent, w, cx| {
            let Some(dash) = d.desktop.dashboard() else {
                return;
            };
            let cards = &dash.orch.cards;
            let (title, node) = match &key {
                Fold::Node(path) => {
                    let Some(n) = cards
                        .iter()
                        .flat_map(|c| {
                            std::iter::once(&c.root).chain(c.rows.iter().map(|r| &r.node))
                        })
                        .find(|n| n.session_path == *path)
                    else {
                        return;
                    };
                    (n.title.clone(), Some(n))
                }
                Fold::Task(id, no) => {
                    let Some(t) = cards
                        .iter()
                        .flat_map(|c| &c.plans)
                        .find(|p| p.id == *id)
                        .and_then(|p| p.tasks.iter().find(|t| t.number == *no))
                    else {
                        return;
                    };
                    (t.title.clone(), t.node.as_ref())
                }
                _ => return,
            };
            let mut choices = vec![(
                if open { "Hide details" } else { "Show details" },
                g::LIST,
                Choice::Details(key.clone(), !open),
                true,
            )];
            if let Some(n) = node {
                choices.push(("Open", g::OPEN, Choice::Run(O::Open(target(n))), true));
                choices.push((
                    "Open in split right",
                    g::SPLIT,
                    Choice::Run(O::OpenSplit(target(n))),
                    true,
                ));
                if n.decisions > 0 {
                    choices.push((
                        "Answer in Needs you",
                        g::ASK,
                        Choice::Run(O::NeedsYou),
                        true,
                    ));
                }
                if let Some(wt) = &n.worktree {
                    choices.push((
                        "Finish worktree",
                        g::MERGE,
                        Choice::Run(O::Finish(wt.path.clone())),
                        n.can_finish(),
                    ));
                }
                choices.push((
                    "Stop session…",
                    g::STOP,
                    Choice::Run(O::Stop(target(n))),
                    n.live,
                ));
            }
            d.menu = Some(Menu::Orch(Actions {
                title,
                choices,
                popup: popup(e, w, cx),
            }));
            cx.notify();
        }),
    )
}

pub(super) fn watch_menu(b: Stateful<Div>, id: String, cx: &Context<Deck>) -> Stateful<Div> {
    b.on_mouse_down(
        MouseButton::Right,
        cx.listener(move |d, e: &MouseDownEvent, w, cx| {
            let Some(watch) = d
                .desktop
                .dashboard()
                .and_then(|s| s.orch.watches.iter().find(|r| r.id == id))
            else {
                return;
            };
            let title = watch.watched.title.clone();
            let choices = vec![
                (
                    "Open watcher",
                    g::OPEN,
                    Choice::Run(O::Open(watch::end_ref(&watch.watcher))),
                    true,
                ),
                (
                    "Open watched",
                    g::EYE,
                    Choice::Run(O::Open(watch::end_ref(&watch.watched))),
                    true,
                ),
                (
                    "Stop watching",
                    g::STOP,
                    Choice::Run(O::StopWatch {
                        id: id.clone(),
                        title: title.clone(),
                    }),
                    true,
                ),
            ];
            d.menu = Some(Menu::Orch(Actions {
                title,
                choices,
                popup: popup(e, w, cx),
            }));
            cx.notify();
        }),
    )
}
