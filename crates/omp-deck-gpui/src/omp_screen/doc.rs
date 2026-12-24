use super::*;
use crate::composer::Composer;

pub(super) struct DocEdit {
    id: String,
    fence: NodeFence,
    editor: Entity<Composer>,
}

impl DocEdit {
    pub(super) fn valid(&self, s: &Snap) -> bool {
        s.get(&self.id).is_some_and(|n| {
            self.fence.same_node(s, n) && n.kind == "doc" && n.flag("edit") && !n.hidden()
        })
    }

    pub(super) fn focused(&self, w: &Window, cx: &App) -> bool {
        self.editor.read(cx).focused(w)
    }
}

impl Surface<'_> {
    pub(super) fn document(&self, s: &Snap, n: &SNode, cx: &Context<Deck>) -> Div {
        let uid = self.uid;
        let owner = cx.weak_entity();
        let fence = NodeFence::new(s, n);
        if let Some(edit) = self
            .live
            .hosted
            .doc
            .as_ref()
            .filter(|edit| edit.id == n.id && edit.valid(s))
        {
            let close = owner.clone();
            let leave = edit.editor.downgrade();
            let editor = column()
                .gap_2()
                .child(
                    row().justify_end().child(
                        button(("chip-doc-done", n.ord as usize))
                            .child("Done")
                            .on_click(move |e, w, cx| {
                                cx.stop_propagation();
                                let _ = close.update(cx, |d, cx| {
                                    if d.hosted_input(uid) && fence.get(d.remote_doc()).is_some() {
                                        d.live.hosted.doc = None;
                                        d.return_to_omp(e, w, cx);
                                        cx.notify();
                                    }
                                });
                            }),
                    ),
                )
                .child(
                    div()
                        .id(("chip-doc-editor", n.ord as usize))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(edit.editor.clone()),
                )
                .id(("chip-doc-editing", n.ord as usize))
                .on_mouse_down_out(move |_, _, cx| {
                    let _ = owner.update(cx, |d, cx| {
                        if d.hosted_input(uid)
                            && d.live
                                .hosted
                                .doc
                                .as_ref()
                                .is_some_and(|doc| doc.editor.downgrade() == leave)
                        {
                            d.live.hosted.doc = None;
                            cx.notify();
                        }
                    });
                });
            return column().child(editor);
        }
        let choices = self.live.markdown_choices(&n.id);
        let state = choices.clone();
        let view = owner.clone();
        let controls = crate::live::rich_markdown::Controls::new(
            n.ord,
            &choices,
            None,
            move |id, value, cx| {
                state.set(id, value);
                let _ = view.update(cx, |_, cx| cx.notify());
            },
        );
        let start = move |_: &ClickEvent, w: &mut Window, cx: &mut App| {
            cx.stop_propagation();
            let _ = owner.update(cx, |d, cx| {
                if !d.hosted_input(uid) || d.plan_waits(cx) {
                    return;
                }
                let Some(n) = fence
                    .get(d.remote_doc())
                    .filter(|n| n.kind == "doc" && n.flag("edit"))
                else {
                    return;
                };
                let mut sent = n.text().to_owned();
                let editor = cx.new(|cx| Composer::field(&sent, cx));
                let id = n.id.clone();
                let target = fence.clone();
                let field = id.clone();
                cx.observe(&editor, move |d, editor, cx| {
                    if !d.hosted_input(uid)
                        || !d
                            .live
                            .hosted
                            .doc
                            .as_ref()
                            .is_some_and(|edit| edit.editor == editor)
                    {
                        return;
                    }
                    let snap = d.remote_doc();
                    if !snap.get(&field).is_some_and(|n| {
                        target.same_node(snap, n)
                            && n.flag("edit")
                            && !d.live.hosted.hides_branch(snap, n)
                    }) {
                        return;
                    }
                    let text = editor.read(cx).value();
                    if text == sent {
                        return;
                    }
                    sent.clear();
                    sent.push_str(text);
                    d.desktop.chat_event(
                        uid,
                        deck_tsp::wire::Event::Change {
                            sf: snap.sf.clone(),
                            id: field.clone(),
                            data: deck_tsp::wire::Change::Document {
                                text: text.to_owned(),
                            },
                        },
                    );
                })
                .detach();
                editor.update(cx, |editor, cx| editor.focus(w, cx));
                d.live.hosted.doc = Some(DocEdit {
                    id,
                    fence: fence.clone(),
                    editor,
                });
                cx.notify();
            });
        };
        let start = std::rc::Rc::new(start);
        column()
            .gap_2()
            .when(n.flag("edit") && !n.flag("disabled"), |body| {
                let open = start.clone();
                body.child(
                    row().justify_end().child(
                        button(("chip-doc-edit", n.ord as usize))
                            .child("Edit")
                            .on_click(move |e, w, cx| open(e, w, cx)),
                    ),
                )
            })
            .child(
                div()
                    .id(("chip-doc-preview", n.ord as usize))
                    .when(n.flag("edit") && !n.flag("disabled"), |body| {
                        body.on_click(move |e, w, cx| {
                            if e.click_count() == 2 {
                                start(e, w, cx);
                            }
                        })
                    })
                    .child(if n.flag("comment") {
                        self.commented(s, n, controls, cx)
                    } else {
                        crate::live::rich_markdown::hosted(n.text(), controls)
                    }),
            )
    }
}
