//! Toast stack (bottom-right): info / success / error, auto-dismiss, optional action button.

use std::time::{Duration, Instant};

use crate::summary::summarize;

const MAX_VISIBLE: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToastKind {
    Info,
    Success,
    Error,
}

impl ToastKind {
    fn lifetime(self, has_action: bool) -> f32 {
        match (self, has_action) {
            (_, true) => 9.0,
            (ToastKind::Error, _) => 7.0,
            _ => 3.5,
        }
    }
}

/// Button shown inside a toast; `id` is returned by [`Toasts::show`] when it is clicked.
#[derive(Clone, Debug)]
pub struct ToastAction {
    pub label: String,
    pub id: u64,
}

struct Item {
    id: u64,
    kind: ToastKind,
    /// First line of the message, bounded in length.
    text: String,
    /// The full message when `text` left something out.
    detail: Option<String>,
    action: Option<ToastAction>,
    born: Instant,
}

/// What the user clicked in a toast.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToastClick {
    Action(u64),
    /// "Copy details": the full message to put on the clipboard.
    Details(String),
}

/// A frame-local view: long details stay in the queue until explicitly copied.
pub struct Notice<'a> {
    pub id: u64,
    pub kind: ToastKind,
    pub text: &'a str,
    pub action: Option<&'a str>,
    pub has_details: bool,
}

#[derive(Default)]
pub struct Toasts {
    items: Vec<Item>,
    next_id: u64,
}

impl Toasts {
    pub(crate) fn visible(
        &mut self,
        ctx: &crate::runtime::Runtime,
    ) -> impl ExactSizeIterator<Item = Notice<'_>> {
        let now = Instant::now();
        let mut next = Duration::MAX;
        self.items.retain(|item| {
            let life = Duration::from_secs_f32(item.kind.lifetime(item.action.is_some()));
            let left = life.saturating_sub(now.duration_since(item.born));
            if !left.is_zero() {
                next = next.min(left);
            }
            !left.is_zero()
        });
        if next != Duration::MAX {
            ctx.request_repaint_after(next);
        }
        self.items.iter().map(|t| Notice {
            id: t.id,
            kind: t.kind,
            text: &t.text,
            action: t.action.as_ref().map(|a| a.label.as_str()),
            has_details: t.detail.is_some(),
        })
    }

    pub(crate) fn take(&mut self, id: u64, details: bool) -> Option<ToastClick> {
        let index = self.items.iter().position(|t| t.id == id)?;
        let t = self.items.remove(index);
        if details {
            t.detail.map(ToastClick::Details)
        } else {
            t.action.map(|a| ToastClick::Action(a.id))
        }
    }

    pub(crate) fn dismiss(&mut self, id: u64) {
        self.items.retain(|t| t.id != id);
    }

    pub fn info(&mut self, ctx: &crate::runtime::Runtime, text: impl Into<String>) {
        self.push(ctx, ToastKind::Info, text.into(), None);
    }

    pub fn success(&mut self, ctx: &crate::runtime::Runtime, text: impl Into<String>) {
        self.push(ctx, ToastKind::Success, text.into(), None);
    }

    pub fn error(&mut self, ctx: &crate::runtime::Runtime, text: impl Into<String>) {
        self.push(ctx, ToastKind::Error, text.into(), None);
    }

    /// Plain toast of any kind (used for results arriving from worker threads).
    pub fn notify(
        &mut self,
        ctx: &crate::runtime::Runtime,
        kind: ToastKind,
        text: impl Into<String>,
    ) {
        self.push(ctx, kind, text.into(), None);
    }

    pub fn with_action(
        &mut self,
        ctx: &crate::runtime::Runtime,
        kind: ToastKind,
        text: impl Into<String>,
        action: ToastAction,
    ) {
        self.push(ctx, kind, text.into(), Some(action));
    }

    fn push(
        &mut self,
        ctx: &crate::runtime::Runtime,
        kind: ToastKind,
        text: String,
        action: Option<ToastAction>,
    ) {
        self.next_id += 1;
        let (line, more) = summarize(&text);
        self.items.push(Item {
            id: self.next_id,
            kind,
            detail: more.then_some(text),
            text: line,
            action,
            born: Instant::now(),
        });
        if self.items.len() > MAX_VISIBLE {
            self.items.remove(0);
        }
        ctx.request_repaint();
    }
}
