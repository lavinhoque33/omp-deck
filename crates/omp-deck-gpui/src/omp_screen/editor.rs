//! Omp owns the editor. Pointer edits carry the length of the observed text in UTF-16;
//! only the selection and uncommitted IME preedit are local.
use super::*;
use desktop::ComposerSel;
use serde_json::Value;
use std::ops::Range;

fn byte(text: &str, at: usize) -> usize {
    text.char_indices().nth(at).map_or(text.len(), |(i, _)| i)
}
pub(crate) fn secret(n: &SNode) -> bool {
    n.flag("secret") || n.flag("password") || n.flag("masked") || n.str("type") == Some("password")
}

fn editor_selection(n: &SNode, local: Option<&ComposerSel>) -> UTF16Selection {
    if let Some(sel) = local.filter(|sel| sel.is_for(&n.id, n.text())) {
        let (from, to) = sel.utf16();
        return UTF16Selection {
            range: from as usize..to as usize,
            reversed: sel.head < sel.anchor,
        };
    }
    let len = n.text().encode_utf16().count();
    let head = n
        .num("cursor")
        .map_or(len, |cursor| (cursor as usize).min(len));
    let anchor = n
        .num("anchor")
        .map_or(head, |anchor| (anchor as usize).min(len));
    UTF16Selection {
        range: head.min(anchor)..head.max(anchor),
        reversed: head < anchor,
    }
}

fn ime_edit(snap: &Snap, n: &SNode, range: Range<usize>, text: &str) -> deck_tsp::wire::Event {
    // Convert through the actual text so even an explicit IME replacement cannot split a
    // surrogate pair. `replace` sends the document's observed length and the new UTF-16 cursor.
    ComposerSel::new(
        &n.id,
        n.text(),
        desktop::utf16_to_char(n.text(), range.start),
        desktop::utf16_to_char(n.text(), range.end),
    )
    .replace(&snap.sf, text)
}

/// What is selected in `n`, or its caret, as bytes of its text.
pub(crate) fn editor_range(n: &SNode, local: Option<&ComposerSel>) -> Range<usize> {
    let selection = editor_selection(n, local).range;
    let text = n.text();
    let at = |utf16| byte(text, desktop::utf16_to_char(text, utf16));
    at(selection.start)..at(selection.end)
}

/// Puts `with` in place of what is selected in `n`.
pub(crate) fn replace_selection(
    snap: &Snap,
    n: &SNode,
    local: Option<&ComposerSel>,
    with: &str,
) -> deck_tsp::wire::Event {
    ime_edit(snap, n, editor_selection(n, local).range, with)
}

/// Keep the highlight local and move omp's caret to the same end as a drag.
pub(crate) fn select_field(snap: &Snap, n: &SNode) -> (ComposerSel, Option<deck_tsp::wire::Event>) {
    let end = n.text().chars().count();
    let edit = (snap.can_edit && !n.flag("readonly"))
        .then(|| desktop::caret_edit(&snap.sf, &n.id, n.text(), end));
    (ComposerSel::new(&n.id, n.text(), 0, end), edit)
}

impl Deck {
    pub(super) fn field_key(&mut self, uid: u64, k: &Keystroke, cx: &mut Context<Self>) -> bool {
        let m = k.modifiers;
        let paste = (m.control && k.key == "v") || (m.shift && k.key == "insert");
        let snap = self.remote_doc();
        if paste {
            let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
                return true;
            };
            let text = if snap.composer().is_some_and(|n| snap.holds_keys(&n.id)) {
                crate::composer::paste::literal(&text)
            } else {
                std::borrow::Cow::Borrowed(text.as_str())
            };
            let edit = self
                .live
                .field_selection
                .as_ref()
                .filter(|sel| {
                    snap.can_edit
                        && !sel.is_empty()
                        && snap.holds_keys(&sel.node)
                        && snap.get(&sel.node).is_some_and(|n| {
                            sel.is_for(&n.id, n.text())
                                && !n.hidden()
                                && !n.flag("disabled")
                                && !n.flag("readonly")
                                && !secret(n)
                        })
                })
                .map(|sel| sel.replace(&snap.sf, ""));
            let stamp = snap.stamp;
            let Some(bytes) = self
                .desktop
                .terminal_mut(uid)
                .filter(|term| term.tsp().live() && !term.input_held())
                .and_then(|term| term.paste_bytes(&text))
                .filter(|bytes| !bytes.is_empty())
            else {
                return true;
            };
            // The selection is Deck-local. Delete it first, then let omp process the
            // actual paste (including its secret and large-paste policies) at that caret.
            if let Some(edit) = edit {
                self.send_editor_edit(uid, stamp, &edit);
            }
            self.live.field_selection = None;
            if let Some(term) = self.desktop.terminal_mut(uid) {
                term.write(&bytes);
            }
            return true;
        }
        if k.key == "a"
            && m.control
            && !m.alt
            && !m.shift
            && !m.platform
            && !m.function
            && self.live.preedit.is_empty()
            && let Some(n) = snap.composer()
            && snap.holds_keys(&n.id)
            && !n.hidden()
            && !n.flag("disabled")
            && !secret(n)
            && !n.text().is_empty()
        {
            let (selection, edit) = select_field(snap, n);
            self.live.field_selection = Some(selection);
            if let Some(edit) = edit {
                self.desktop.chat_event(uid, edit);
            }
            return true;
        }
        if let Some(sel) = self.live.field_selection.as_ref().filter(|sel| {
            !sel.is_empty()
                && snap.holds_keys(&sel.node)
                && snap
                    .get(&sel.node)
                    .is_some_and(|n| sel.is_for(&n.id, n.text()) && !secret(n))
        }) {
            if m.control && matches!(k.key.as_str(), "c" | "x") {
                cx.write_to_clipboard(ClipboardItem::new_string(sel.selected()));
                if k.key == "c" {
                    self.live.field_selection = None;
                    return true;
                }
            }
            let replacement = if (m.control && k.key == "x")
                || matches!(k.key.as_str(), "backspace" | "delete")
            {
                Some("")
            } else if !m.control && !m.alt && !m.platform {
                k.key_char
                    .as_deref()
                    .filter(|s| !s.chars().any(char::is_control))
            } else {
                None
            };
            if let Some(text) = replacement
                && snap.can_edit
                && snap
                    .get(&sel.node)
                    .is_some_and(|n| !n.hidden() && !n.flag("disabled") && !n.flag("readonly"))
            {
                let edit = sel.replace(&snap.sf, text);
                self.live.field_selection = None;
                self.desktop.chat_event(uid, edit);
                return true;
            }
        }
        if k.key == "backspace"
            && !m.control
            && !m.alt
            && !m.shift
            && !m.platform
            && !m.function
            && self.live.preedit.is_empty()
            && self.live.page.is_none()
            && let Some(n) = snap.composer().filter(|node| {
                node.flag("sendable")
                    && !node.hidden()
                    && !node.flag("disabled")
                    && !node.flag("readonly")
                    && !secret(node)
                    && snap.holds_keys(&node.id)
            })
            && editor_selection(n, self.live.field_selection.as_ref()).range == (0..0)
            && let Some(chip) = crate::workspace::pending_compaction(snap)
        {
            let event = chat_events::action(&snap.sf, &chip.id, desktop::snap::CANCEL_COMPACTION);
            self.send_editor_edit(uid, snap.stamp, &event);
            return true;
        }
        if !matches!(k.key.as_str(), "shift" | "control" | "alt" | "ctrl") {
            self.live.field_selection = None;
        }
        false
    }

    pub(crate) fn remote_editor_for(
        &self,
        live: &crate::live::Conversation,
        uid: u64,
        s: &Snap,
        n: &SNode,
        deck: WeakEntity<Deck>,
    ) -> Div {
        let focused = s.holds_keys(&n.id);
        let raw = n.text();
        let masked = secret(n);
        let mut text = if masked {
            "•".repeat(raw.chars().count())
        } else {
            raw.to_owned()
        };
        let mut spans = Vec::new();
        let cursor = n.num("cursor").map_or_else(
            || raw.chars().count(),
            |u| desktop::utf16_to_char(raw, u as usize),
        );
        let cursor_byte = byte(&text, cursor);
        let anchor = n
            .num("anchor")
            .map_or(cursor, |u| desktop::utf16_to_char(raw, u as usize));
        let (start, end) = live
            .field_selection
            .as_ref()
            .filter(|v| v.is_for(&n.id, raw))
            .map_or((anchor.min(cursor), anchor.max(cursor)), ComposerSel::range);
        if start < end && focused && !masked {
            spans.push((byte(&text, start)..byte(&text, end), selection_style()));
        }
        let placeholder = text.is_empty();
        if placeholder {
            text.push_str(
                n.str("placeholder")
                    .or_else(|| n.str("label"))
                    .unwrap_or(" "),
            );
        }
        let styled = StyledText::new(text).with_highlights(spans);
        let layout = styled.layout().clone();
        let hit = layout.clone();
        let drag = layout.clone();
        let id = n.id.clone();
        let moving = id.clone();
        let sf = s.sf.clone();
        let stamp = n.gen_;
        let mut b = div()
            .id(("remote-field", n.ord as usize))
            .relative()
            .min_w(px(100.))
            .w_full()
            .flex_shrink_0()
            .min_h(px(31.))
            .p_2()
            .rounded_md()
            .bg(rgb(SELECT))
            .when(n.flag("sendable") && live.page.is_none(), |b| {
                b.min_h(px(76.))
                    .p_3()
                    .rounded_lg()
                    .bg(rgb(0x0b1523))
                    .text_size(px(14.))
                    .line_height(px(20.))
            })
            .border_1()
            .border_color(rgb(if focused { BLUE } else { LINE }))
            .cursor(CursorStyle::IBeam)
            .text_color(rgb(if placeholder { MUTED } else { INK }))
            .child(styled);
        let anchored = s.region("layer").is_some_and(|root| {
            s.kids(root)
                .any(|n| !n.hidden() && super::layers::caret_field(n) == Some(id.as_str()))
        });
        if anchored || focused && live.remote_focus.is_some() {
            let focus = live.remote_focus.clone();
            let view = deck.clone();
            let field = id.clone();
            let marked = live.preedit.encode_utf16().count();
            let selection = (!masked).then(|| editor_selection(n, live.field_selection.as_ref()));
            let remote_caret = live.remote_caret.clone();
            let caret_sf = s.sf.clone();
            let epoch = s.stamp.map(|(_, epoch)| epoch);
            b = b.child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, w, cx| {
                        let at = layout
                            .position_for_index(cursor_byte)
                            .unwrap_or(bounds.origin);
                        let caret = Bounds::new(at, size(px(1.5), px(17.)));
                        if anchored {
                            let mut previous = remote_caret.borrow_mut();
                            if previous.as_ref().is_none_or(|(sf, id, p)| {
                                sf != &caret_sf || id != &field || *p != at
                            }) {
                                *previous = Some((caret_sf.clone(), field.clone(), at));
                                w.request_animation_frame();
                            }
                        }
                        if focused && let Some(focus) = &focus {
                            if focus.is_focused(w) {
                                w.paint_quad(fill(caret, rgb(BLUE)));
                            }
                            w.handle_input(
                                focus,
                                RemoteIme {
                                    view,
                                    uid,
                                    field,
                                    surface: caret_sf,
                                    epoch,
                                    generation: stamp,
                                    caret,
                                    marked,
                                    selection,
                                },
                                cx,
                            );
                        }
                    },
                )
                .absolute()
                .inset_0(),
            );
            if focused && !masked && !live.preedit.is_empty() {
                b = b.child(label(live.preedit.clone()).text_color(rgb(BLUE)));
            }
        }
        b = b.on_mouse_down(
            MouseButton::Right,
            self.remote_edit_menu(uid, s, n, deck.clone()),
        );
        if !n.flag("readonly") && !n.flag("disabled") {
            let pointer = deck.clone();
            let drag_view = deck.clone();
            b = b
                .on_mouse_down(MouseButton::Left, move |e: &MouseDownEvent, window, cx| {
                    let _ = pointer.update(cx, |d, cx| {
                        if d.was_modal || d.questions.open || d.desktop.active() != Some(uid) {
                            return;
                        }
                        let doc = d.remote_doc();
                        let Some(n) = doc.get(&id).filter(|n| {
                            n.gen_ == stamp
                                && doc.sf == sf
                                && !n.hidden()
                                && !n.flag("disabled")
                                && !n.flag("readonly")
                        }) else {
                            return;
                        };
                        let text = n.text();
                        let pos = hit.index_for_position(e.position).unwrap_or_else(|i| i);
                        let at = if masked {
                            (pos / 3).min(text.chars().count())
                        } else {
                            text[..text.floor_char_boundary(pos.min(text.len()))]
                                .chars()
                                .count()
                        };
                        let (a, h) = match e.click_count {
                            2 => desktop::word_at(text, at),
                            3.. => desktop::line_at(text, at),
                            _ => (at, at),
                        };
                        let caret = doc.can_edit.then(|| desktop::caret_edit(&sf, &id, text, h));
                        let focus = !doc.holds_keys(&id);
                        d.live.field_selection =
                            (!masked).then(|| ComposerSel::new(&id, text, a, h));
                        if focus {
                            d.desktop
                                .chat_event(uid, chat_events::focus_field(&sf, &id));
                        }
                        if let Some(ev) = caret {
                            d.desktop.chat_event(uid, ev);
                        }
                        if let Some(focus) = &d.live.remote_focus {
                            // An inline ask lives outside the dock's tracked focus subtree.
                            // Don't let the workspace reclaim this press on the bubble pass.
                            window.prevent_default();
                            focus.focus(window, cx);
                        }
                        cx.notify();
                    });
                })
                .on_mouse_move(move |e: &MouseMoveEvent, _, cx| {
                    if e.pressed_button != Some(MouseButton::Left) {
                        return;
                    }
                    let _ = drag_view.update(cx, |d, cx| {
                        if d.desktop.active() == Some(uid)
                            && let Some(sel) =
                                d.live.field_selection.as_mut().filter(|v| v.node == moving)
                        {
                            let i = drag.index_for_position(e.position).unwrap_or_else(|i| i);
                            sel.head = sel.text
                                [..sel.text.floor_char_boundary(i.min(sel.text.len()))]
                                .chars()
                                .count();
                            cx.notify();
                        }
                    });
                });
        }
        let field = div().w_full().child(b);
        if n.role() != "omp.ask.note.editor"
            || n.obj("actions")
                .and_then(|a| a.get("outside"))
                .and_then(Value::as_str)
                != Some("save-note")
            || n.flag("disabled")
            || n.flag("readonly")
        {
            return field;
        }
        column()
            .w_full()
            .gap_1()
            .child(label(n.str("title").unwrap_or("Note").to_owned()))
            .child(field)
            .child(
                row().justify_end().child(
                    action::focusable(raised_button(("save-note", n.ord as usize)))
                        .map(crate::chrome::compact)
                        .child("Save note")
                        .on_click(Self::choice_action(
                            Some(uid),
                            deck,
                            s,
                            n,
                            |doc, field, _| {
                                Some(chat_events::action(&doc.sf, &field.id, "save-note"))
                            },
                        )),
                ),
            )
    }
}
struct RemoteIme {
    view: WeakEntity<Deck>,
    uid: u64,
    field: String,
    surface: String,
    epoch: Option<u64>,
    generation: u64,
    caret: Bounds<Pixels>,
    marked: usize,
    selection: Option<UTF16Selection>,
}
impl RemoteIme {
    fn apply(&self, text: &str, commit: bool, range: Option<Range<usize>>, cx: &mut App) {
        let _ = self.view.update(cx, |d, cx| {
            if d.was_modal || d.questions.open || d.desktop.active() != Some(self.uid) {
                return;
            }
            let snap = d.remote_doc();
            let Some(node) = snap.get(&self.field).filter(|node| {
                snap.sf == self.surface
                    && snap.stamp.map(|(_, epoch)| epoch) == self.epoch
                    && node.gen_ == self.generation
                    && snap.holds_keys(&node.id)
                    && !node.hidden()
                    && !node.flag("disabled")
                    && !node.flag("readonly")
            }) else {
                return;
            };
            let masked = secret(node);
            let edit = if commit && !masked && snap.can_edit {
                let selection = editor_selection(node, d.live.field_selection.as_ref());
                let replacement = range.unwrap_or(selection.range);
                (!replacement.is_empty()).then(|| ime_edit(snap, node, replacement, text))
            } else {
                None
            };
            let stamp = snap.stamp;
            d.live.preedit.clear();
            if commit {
                d.live.field_selection = None;
                if let Some(edit) = edit {
                    d.send_editor_edit(self.uid, stamp, &edit);
                } else if !text.is_empty()
                    && let Some(term) = d.desktop.terminal_mut(self.uid)
                    && term.tsp().live()
                    && !term.input_held()
                {
                    d.live
                        .keys
                        .route(term, &[KeyEvent::Commit(text)], Mods::default());
                }
            } else if !masked {
                d.live.preedit.push_str(text);
            }
            cx.notify();
        });
    }
}
impl InputHandler for RemoteIme {
    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut App,
    ) -> Option<UTF16Selection> {
        self.selection.as_ref().map(|selection| {
            if self.marked == 0 {
                UTF16Selection {
                    range: selection.range.clone(),
                    reversed: selection.reversed,
                }
            } else {
                let end = selection.range.start + self.marked;
                UTF16Selection {
                    range: end..end,
                    reversed: false,
                }
            }
        })
    }
    fn marked_text_range(&mut self, _: &mut Window, _: &mut App) -> Option<Range<usize>> {
        let start = self.selection.as_ref()?.range.start;
        (self.marked > 0).then_some(start..start + self.marked)
    }
    fn text_for_range(
        &mut self,
        _: Range<usize>,
        _: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut App,
    ) -> Option<String> {
        None
    }
    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        t: &str,
        _: &mut Window,
        cx: &mut App,
    ) {
        // A marked range describes the local preedit, which was never sent to omp.
        let range = if self.marked == 0 { range } else { None };
        self.marked = 0;
        self.apply(t, true, range, cx);
    }
    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        t: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut App,
    ) {
        self.marked = t.encode_utf16().count();
        self.apply(t, false, None, cx);
    }
    fn unmark_text(&mut self, _: &mut Window, cx: &mut App) {
        self.marked = 0;
        self.apply("", false, None, cx);
    }
    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        _: &mut Window,
        _: &mut App,
    ) -> Option<Bounds<Pixels>> {
        Some(self.caret)
    }
    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut App,
    ) -> Option<usize> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::{Insert, tests::editor_fixture};
    use deck_tsp::wire::Event;
    use serde_json::json;
    use std::prelude::v1::test;

    #[test]
    fn ime_replaces_both_pointer_and_omp_selections_in_utf16() {
        let snap = editor_fixture(
            json!({"sendable":true,"text":"a🍿é界","cursor":1,"anchor":4}),
            json!([]),
        );
        let editor = snap.composer().unwrap();
        let remote = editor_selection(editor, None);
        assert!(remote.reversed);
        let dropped = Insert::Paths("/file".into()).fit(editor.text(), editor_range(editor, None));
        assert!(matches!(replace_selection(&snap, editor, None, &dropped),
            Event::Edit { from: 1, to: 4, len: 5, cursor: 8, text, .. } if text == " /file "));
        assert!(matches!(ime_edit(&snap, editor, remote.range, "🦊"),
            Event::Edit { from: 1, to: 4, len: 5, cursor: 3, text, .. } if text == "🦊"));
        let pointer = ComposerSel::new(&editor.id, editor.text(), 4, 2);
        let local = editor_selection(editor, Some(&pointer));
        assert!(matches!(ime_edit(&snap, editor, local.range, "猫"),
            Event::Edit { from: 3, to: 5, len: 5, cursor: 4, text, .. } if text == "猫"));
    }
}
