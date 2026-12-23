//! The bar over selected text: where it is from, Copy, and Add to message.
use crate::{
    Deck,
    chrome::{ink as rgb, *},
    workspace::Insert,
};
use gpui::{prelude::*, *};
use std::{cell::Cell, rc::Rc};

pub(crate) const KEYS: &str = "Ctrl+Alt+Shift+L";

/// Where text is selected.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Source {
    Conversation,
    Diff,
}

/// Where the bar of each [`Source`] was last painted. A press on it keeps the selection, which any
/// other press ends.
pub(crate) type Areas = [Rc<Cell<Bounds<Pixels>>>; 2];

impl Deck {
    pub(crate) fn on_selection_bar(&self, at: Point<Pixels>) -> bool {
        self.selection_bars
            .iter()
            .any(|area| area.get().contains(&at))
    }

    /// The bar of the conversation's selection, once it is made.
    pub(crate) fn conversation_bar(&self, uid: u64, cx: &Context<Self>) -> Option<Stateful<Div>> {
        if self.live.dragging || !self.live.has_selection() {
            return None;
        }
        let cwd = &self.tabs.iter().find(|tab| tab.uid == uid)?.cwd;
        Some(self.selection_bar(Source::Conversation, self.live.selected_place(cwd), cx))
    }

    pub(crate) fn selection_bar(
        &self,
        source: Source,
        place: Option<SharedString>,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let area = self.selection_bars[source as usize].clone();
        let action = |id, glyph: &'static str, text| {
            raised_button(id)
                .map(compact)
                .child(icon(glyph).text_size(px(12.5)))
                .child(text)
        };
        row()
            .id(("selection-bar", source as usize))
            .relative()
            .max_w_full()
            .occlude()
            .gap(px(7.))
            .py(px(5.))
            .pl(px(10.))
            .pr(px(6.))
            .rounded_lg()
            .border_1()
            .border_color(rgb(HOVER_LINE))
            .bg(rgb(PANEL))
            .shadow_lg()
            .text_size(rems(0.86))
            .child(
                canvas(move |bounds, _, _| area.set(bounds), |_, (), _, _| {})
                    .absolute()
                    .inset_0(),
            )
            .child(match place {
                Some(place) => div()
                    .min_w_0()
                    .max_w(px(360.))
                    .truncate()
                    .font_family("JetBrains Mono")
                    .text_color(rgb(INK))
                    .child(place),
                None => div().text_color(rgb(MUTED)).child("Selected text"),
            })
            .child(
                action("selection-copy", desktop::chat_glyph("copy"), "Copy")
                    .tooltip(crate::inventory::tip("Copy the selected text · Ctrl+C"))
                    .on_click(cx.listener(move |d, _, _, cx| {
                        match source {
                            Source::Conversation => drop(d.live.copy(cx)),
                            Source::Diff => d.copy_diff_selection(cx),
                        }
                        d.end_selection(source);
                        cx.notify();
                    })),
            )
            .child(
                action("selection-quote", "\u{e572}", "Add to message")
                    .tooltip(crate::inventory::tip(&format!(
                        "Put it into your message with its file and lines · {KEYS}"
                    )))
                    .on_click(cx.listener(move |d, _, w, cx| {
                        d.quote_selection(Some(source), w, cx);
                    })),
            )
    }

    /// Puts the selected text into the active tab's message at the caret; nothing is sent. False
    /// when no text is selected.
    pub(crate) fn quote_selection(
        &mut self,
        source: Option<Source>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(tab) = self
            .desktop
            .active()
            .and_then(|uid| self.tabs.iter().find(|tab| tab.uid == uid))
        else {
            return false;
        };
        let (uid, cwd, terminal) = (tab.uid, &tab.cwd, tab.terminal);
        let quote = |source| match source {
            Source::Conversation if terminal => None,
            Source::Conversation => self.live.quote(cwd),
            Source::Diff => self.quote_diff(cwd),
        };
        let mut order = [Source::Conversation, Source::Diff];
        if self.review.owns_keys(window, cx) {
            order.reverse();
        }
        let Some((source, quoted)) = order
            .into_iter()
            .filter(|s| source.is_none_or(|only| only == *s))
            .find_map(|s| Some((s, quote(s)?)))
        else {
            return false;
        };
        if self.insert(uid, Insert::Lines(quoted.text), window, cx) {
            self.end_selection(source);
            // The message is behind a review that fills the window.
            self.review.expanded = false;
        } else {
            self.desktop.note(
                "This session can't take text right now. Your selection is still there: try again once its input is free.",
            );
        }
        cx.notify();
        true
    }

    fn end_selection(&mut self, source: Source) {
        match source {
            Source::Conversation => self.live.clear_selection(),
            Source::Diff => self.review.clear_selection(),
        };
    }
}
