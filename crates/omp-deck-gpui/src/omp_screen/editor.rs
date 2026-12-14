//! Omp owns the editor. Pointer edits carry the length of the observed text in UTF-16;
//! only a drag selection and uncommitted IME preedit are local.
use super::*;
use desktop::ComposerSel;
use std::ops::Range;

fn byte(text: &str, at: usize) -> usize {
    text.char_indices().nth(at).map_or(text.len(), |(i, _)| i)
}
fn secret(n: &SNode) -> bool {
    n.flag("secret") || n.flag("password") || n.flag("masked") || n.str("type") == Some("password")
}
impl Deck {
    pub(super) fn field_key(&mut self, uid: u64, k: &Keystroke, cx: &mut Context<Self>) -> bool {
        let m = k.modifiers;
        let paste = (m.control && k.key == "v") || (m.shift && k.key == "insert");
        let snap = self.remote_doc();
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
                    return true;
                }
            }
            let clip = if paste {
                cx.read_from_clipboard().and_then(|c| c.text())
            } else {
                None
            };
            let replacement = if (m.control && k.key == "x")
                || matches!(k.key.as_str(), "backspace" | "delete")
            {
                Some("")
            } else if paste {
                clip.as_deref()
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
        if !matches!(k.key.as_str(), "shift" | "control" | "alt" | "ctrl") {
            self.live.field_selection = None;
        }
        if paste
            && let Some(term) = self.desktop.terminal_mut(uid)
            && term.tsp().live()
            && !term.input_held()
        {
            term.paste_clipboard();
            return true;
        }
        false
    }
    pub(super) fn remote_editor(&self, s: &Snap, n: &SNode, cx: &Context<Self>) -> Div {
        let Some(uid) = self.desktop.active() else {
            return div();
        };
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
        let (start, end) = self
            .live
            .field_selection
            .as_ref()
            .filter(|v| v.is_for(&n.id, raw))
            .map_or((anchor.min(cursor), anchor.max(cursor)), ComposerSel::range);
        if start < end && focused && !masked {
            spans.push((
                byte(&text, start)..byte(&text, end),
                HighlightStyle {
                    background_color: Some(rgba(0x539cff80).into()),
                    ..Default::default()
                },
            ));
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
            .when(n.flag("sendable") && self.live.page.is_none(), |b| {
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
        if focused && let Some(focus) = self.live.remote_focus.clone() {
            let view = cx.weak_entity();
            let field = id.clone();
            let marked = self.live.preedit.encode_utf16().count();
            b = b.child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, w, cx| {
                        let at = layout
                            .position_for_index(cursor_byte)
                            .unwrap_or(bounds.origin);
                        let caret = Bounds::new(at, size(px(1.5), px(17.)));
                        if focus.is_focused(w) {
                            w.paint_quad(fill(caret, rgb(BLUE)));
                        }
                        w.handle_input(
                            &focus,
                            RemoteIme {
                                view,
                                uid,
                                field,
                                caret,
                                marked,
                            },
                            cx,
                        );
                    },
                )
                .absolute()
                .inset_0(),
            );
            if !masked && !self.live.preedit.is_empty() {
                b = b.child(label(self.live.preedit.clone()).text_color(rgb(BLUE)));
            }
        }
        b = b.on_mouse_down(MouseButton::Right, self.remote_edit_menu(uid, s, n, cx));
        if !n.flag("readonly") && !n.flag("disabled") {
            b = b
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |d, e: &MouseDownEvent, _, cx| {
                        if d.was_modal || d.desktop.active() != Some(uid) {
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
                        cx.notify();
                    }),
                )
                .on_mouse_move(cx.listener(move |d, e: &MouseMoveEvent, _, cx| {
                    if e.pressed_button != Some(MouseButton::Left) {
                        return;
                    }
                    if let Some(sel) = d.live.field_selection.as_mut().filter(|v| v.node == moving)
                    {
                        let i = drag.index_for_position(e.position).unwrap_or_else(|i| i);
                        sel.head = sel.text[..sel.text.floor_char_boundary(i.min(sel.text.len()))]
                            .chars()
                            .count();
                        cx.notify();
                    }
                }));
        }
        div().w_full().child(b)
    }
}
struct RemoteIme {
    view: WeakEntity<Deck>,
    uid: u64,
    field: String,
    caret: Bounds<Pixels>,
    marked: usize,
}
impl RemoteIme {
    fn apply(&self, text: &str, commit: bool, cx: &mut App) {
        let _ = self.view.update(cx, |d, cx| {
            if d.was_modal
                || d.desktop.active() != Some(self.uid)
                || !d.remote_doc().holds_keys(&self.field)
                || d.remote_doc()
                    .get(&self.field)
                    .is_none_or(|n| n.hidden() || n.flag("disabled") || n.flag("readonly"))
            {
                return;
            }
            d.live.preedit.clear();
            if commit {
                if let Some(term) = d.desktop.terminal_mut(self.uid)
                    && term.tsp().live()
                    && !term.input_held()
                {
                    d.live
                        .keys
                        .route(term, &[KeyEvent::Commit(text)], Mods::default());
                }
            } else if d.remote_doc().get(&self.field).is_some_and(|n| !secret(n)) {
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
        Some(UTF16Selection {
            range: self.marked..self.marked,
            reversed: false,
        })
    }
    fn marked_text_range(&mut self, _: &mut Window, _: &mut App) -> Option<Range<usize>> {
        (self.marked > 0).then_some(0..self.marked)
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
        _: Option<Range<usize>>,
        t: &str,
        _: &mut Window,
        cx: &mut App,
    ) {
        self.marked = 0;
        self.apply(t, true, cx);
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
        self.apply(t, false, cx);
    }
    fn unmark_text(&mut self, _: &mut Window, cx: &mut App) {
        self.marked = 0;
        self.apply("", false, cx);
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
