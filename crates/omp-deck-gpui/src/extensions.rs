//! The Agents, Plugins and Advisor settings pages, drawn natively. The pages' state, drafts,
//! guards and every save, delete, enable and secret flow belong to [`desktop::extensions`] (the
//! legacy page models run over the one gateway); this module owns the widgets, the text editors
//! and their focus. A text editor mirrors a model text: what the user types is pushed to the
//! model, and a text the model changed by itself (revert, reload) replaces the editor's.

mod advisor;
mod agents;
mod picker;
mod plugins;
mod studio_search;

use std::collections::{HashMap, HashSet};

use desktop::{Desktop, extensions::Page};
use gpui::{prelude::*, *};

use crate::{
    Composer, Deck,
    chrome::{ink as rgb, *},
    search::{Changed, Search},
};

/// Warnings and failures.
const DANGER: u32 = 0xff8f8f;

/// A change of the desktop's model, decided while its view was borrowed and run afterwards.
type Push = Box<dyn FnOnce(&mut Desktop)>;

/// Everything the pages keep between frames; the models keep the data.
#[derive(Default)]
pub(super) struct State {
    fields: Fields,
    picker: Option<picker::Open>,
    agents: agents::Ui,
    previews: HashSet<String>,
    plugin_focus: Option<String>,
    plugin_setting_focus: Option<String>,
    advisor_focus: Option<u64>,
    advisor_reveal: Option<(u64, String)>,
}

/// What a text editor is.
enum Kind {
    Line(&'static str),
    Secret,
    Block,
}

enum Input {
    Line(Entity<Search>),
    Block(Entity<Composer>),
}

impl Input {
    fn make(kind: &Kind, text: &str, cx: &mut Context<Deck>) -> Input {
        match kind {
            Kind::Line(placeholder) => {
                let e = cx.new(|cx| {
                    let mut s = Search::new(placeholder, cx);
                    s.populate(text, cx);
                    s
                });
                cx.subscribe(&e, |_, _, _: &Changed, cx| cx.notify())
                    .detach();
                Input::Line(e)
            }
            Kind::Secret => {
                let e = cx.new(Search::masked);
                cx.subscribe(&e, |_, _, _: &Changed, cx| cx.notify())
                    .detach();
                Input::Line(e)
            }
            Kind::Block => {
                let e = cx.new(|cx| Composer::field(text, cx));
                // The composer only notifies itself: the page must see the typing.
                cx.observe(&e, |_, _, cx| cx.notify()).detach();
                Input::Block(e)
            }
        }
    }

    fn value<'a>(&'a self, cx: &'a App) -> &'a str {
        match self {
            Input::Line(e) => e.read(cx).value(),
            Input::Block(e) => e.read(cx).value(),
        }
    }
}

struct Field {
    input: Input,
    /// The editor's text when it was last compared: a different one is the user's typing.
    seen: String,
    /// The model text the editor last agreed with.
    model: String,
    used: u64,
    born: u64,
}

/// The text editors of the visible fields, by key.
#[derive(Default)]
struct Fields {
    map: HashMap<String, Field>,
    frame: u64,
}

impl Fields {
    fn begin(&mut self) {
        self.frame += 1;
    }

    /// Drops the editors of fields no longer shown (their text stays in the models).
    fn sweep(&mut self) {
        let frame = self.frame;
        self.map.retain(|_, f| f.used == frame);
    }

    fn pending(&mut self, key: &str, cx: &App) -> Option<String> {
        let field = self.map.get_mut(key)?;
        let current = field.input.value(cx);
        if current == field.seen {
            return None;
        }
        let typed = current.to_owned();
        field.seen.clone_from(&typed);
        field.model.clone_from(&typed);
        Some(typed)
    }

    /// Keeps the editor `key` in step with the model's `stable` text (`None`: the model has no
    /// text to read back, the editor only starts empty). Returns what the user typed since the
    /// last frame, to be pushed to the model.
    fn sync(
        &mut self,
        key: &str,
        stable: Option<&str>,
        kind: Kind,
        cx: &mut Context<Deck>,
    ) -> Option<String> {
        let frame = self.frame;
        // A write-only field is mounted but never mirrored into the draft strings.
        let typed = if matches!(kind, Kind::Secret) {
            None
        } else {
            self.pending(key, cx)
        };
        if let Some(f) = self.map.get_mut(key) {
            f.used = frame;
            if typed.is_some() || stable.is_none_or(|s| s == f.model) {
                return typed;
            }
        }
        let stable = stable.unwrap_or("");
        let input = Input::make(&kind, stable, cx);
        let seen = input.value(cx).to_owned();
        self.map.insert(
            key.to_owned(),
            Field {
                input,
                seen,
                model: stable.to_owned(),
                used: frame,
                born: frame,
            },
        );
        None
    }

    /// The editor was made this frame (a dialog's first field takes the focus then).
    fn fresh(&self, key: &str) -> bool {
        self.map.get(key).is_some_and(|f| f.born == self.frame)
    }

    /// The editor's current text.
    fn get<'a>(&'a self, key: &str, cx: &'a App) -> &'a str {
        self.map.get(key).map_or("", |f| f.input.value(cx))
    }

    fn element(&self, key: &str) -> AnyElement {
        match self.map.get(key).map(|f| &f.input) {
            Some(Input::Line(e)) => e.clone().into_any_element(),
            Some(Input::Block(e)) => e.clone().into_any_element(),
            None => div().into_any_element(),
        }
    }

    fn focus(&self, key: &str, window: &mut Window, cx: &mut App) {
        match self.map.get(key).map(|f| &f.input) {
            Some(Input::Line(e)) => e.update(cx, |f, cx| f.focus(window, cx)),
            Some(Input::Block(e)) => e.update(cx, |f, cx| f.focus(window, cx)),
            None => {}
        }
    }
}

fn tag(text: impl Into<SharedString>, color: u32) -> Div {
    div()
        .px_2()
        .rounded_md()
        .border_1()
        .border_color(rgb(color))
        .text_color(rgb(color))
        .text_size(px(11.))
        .child(text.into())
}

fn banner(text: impl Into<SharedString>, color: u32) -> Div {
    row()
        .items_start()
        .p_2()
        .rounded_lg()
        .border_1()
        .border_color(rgb(color))
        .text_color(rgb(color))
        .child(div().flex_1().min_w_0().child(text.into()))
}

/// A section caption.
fn caption(text: impl Into<SharedString>) -> Div {
    label(text).text_color(rgb(BLUE)).mt_2()
}

fn markdown_preview(text: &str) -> Div {
    let content = if text.trim().is_empty() {
        label("No instructions.").into_any_element()
    } else {
        let (text, highlights) = crate::live::markdown(text);
        div()
            .whitespace_normal()
            .child(StyledText::new(text).with_highlights(highlights))
            .into_any_element()
    };
    column()
        .gap_2()
        .p_3()
        .rounded_lg()
        .border_1()
        .border_color(rgb(LINE))
        .bg(rgb(0x0b1523))
        .child(content)
}

fn switch(id: impl Into<ElementId>, on: bool) -> Stateful<Div> {
    button(id)
        .child(if on { "On" } else { "Off" })
        .when(on, |b| b.bg(rgb(SELECT)).text_color(rgb(TEAL)))
}

/// A button drawn dim and not pointing when `off` (its click handler must check the same).
fn inactive_when(off: bool, b: Stateful<Div>) -> Stateful<Div> {
    if off {
        b.opacity(0.5).cursor_default()
    } else {
        b
    }
}

/// A dim layer with `content` centered on it, above the page.
fn overlay(content: impl IntoElement) -> Div {
    div()
        .absolute()
        .inset_0()
        .occlude()
        .flex()
        .items_center()
        .justify_center()
        .p_4()
        .bg(rgba(0x030714cc))
        .child(content)
}

/// A dialog's panel.
fn dialog(id: &'static str, width: f32) -> Stateful<Div> {
    panel()
        .id(id)
        .shadow_lg()
        .w(px(width))
        .max_w_full()
        .max_h_full()
        .overflow_y_scroll()
        .p_4()
        .gap_2()
}

/// A row of choices: `pick` runs with the chosen value.
fn chips<T: Clone + 'static>(
    id: impl Into<SharedString>,
    items: Vec<(SharedString, bool, T)>,
    cx: &Context<Deck>,
    pick: impl Fn(&mut Deck, T, &mut Context<Deck>) + Clone + 'static,
) -> Div {
    let id = id.into();
    let mut r = row().flex_wrap().gap_1();
    for (i, (text, on, value)) in items.into_iter().enumerate() {
        let pick = pick.clone();
        r = r.child(
            button((id.clone(), i))
                .role(Role::Button)
                .tab_index(0)
                .child(text)
                .when(on, |b| b.bg(rgb(SELECT)).text_color(rgb(TEAL)))
                .on_click(cx.listener(move |d, _, _, cx| {
                    pick(d, value.clone(), cx);
                    cx.notify();
                })),
        );
    }
    r
}

impl Deck {
    pub(super) fn extension_modal_open(&self) -> bool {
        self.extensions.picker.is_some()
            || match self.desktop.extensions_page() {
                Some(Page::Agents) => {
                    self.desktop.agents_creating() || self.desktop.agents_view().delete.is_some()
                }
                Some(Page::Plugins) => self.desktop.plugins_modal_open(),
                Some(Page::Advisor) => self.desktop.advisor_view().confirm_delete.is_some(),
                None => false,
            }
    }

    pub(super) fn extension_page_left(&mut self, cx: &mut Context<Self>) {
        self.flush_extension_draft(cx);
        self.extensions.picker = None;
        self.extensions.agents.customize = false;
        self.extensions.plugin_focus = None;
        self.extensions.plugin_setting_focus = None;
        self.extensions.advisor_focus = None;
        self.extensions.advisor_reveal = None;
    }

    pub(super) fn flush_extension_draft(&mut self, cx: &App) {
        match self.desktop.extensions_page() {
            Some(Page::Agents) => self.flush_agent_prompt(cx),
            Some(Page::Plugins) => self.flush_plugin_fields(cx),
            Some(Page::Advisor) => self.flush_advisor_fields(cx),
            None => {}
        }
    }

    pub(super) fn extension_studio_body(
        &mut self,
        width: Pixels,
        modified: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Div, Option<Div>) {
        let Some(page) = self.desktop.extensions_page() else {
            return (div(), None);
        };
        self.extensions.fields.begin();
        match page {
            Page::Agents => self.agents_sync(w, cx),
            Page::Plugins => self.plugins_sync(w, cx),
            Page::Advisor => self.advisor_sync(w, cx),
        }
        self.extensions.fields.sweep();
        let body = match page {
            Page::Agents => self.agents_body(width, modified, cx),
            Page::Plugins => self.plugins_body(modified, cx),
            Page::Advisor => self.advisor_body(modified, cx),
        };
        (
            body,
            self.extensions
                .picker
                .as_ref()
                .map(|p| self.extensions_picker(p, cx)),
        )
    }

    fn instructions_field(&self, key: &str, text: &str, cx: &Context<Self>) -> Div {
        let preview = self.extensions.previews.contains(key);
        let field = if preview {
            markdown_preview(text).into_any_element()
        } else {
            self.extensions.fields.element(key)
        };
        let key = key.to_owned();
        column()
            .gap_2()
            .flex_shrink_0()
            .child(chips(
                SharedString::from(format!("instructions-mode-{key}")),
                vec![
                    ("Edit Markdown".into(), !preview, false),
                    ("Preview".into(), preview, true),
                ],
                cx,
                move |d, show, _| {
                    if show {
                        d.extensions.previews.insert(key.clone());
                    } else {
                        d.extensions.previews.remove(&key);
                    }
                },
            ))
            .child(field)
    }

    pub(super) fn save_extension(&mut self, cx: &App) {
        self.flush_extension_draft(cx);
        if self.extensions.picker.is_some() {
            return;
        }
        match self.desktop.extensions_page() {
            Some(Page::Agents) if !self.desktop.agents_creating() => {
                let v = self.desktop.agents_view();
                if v.delete.is_none()
                    && v.detail
                        .as_ref()
                        .and_then(|d| d.prompt.as_ref())
                        .is_some_and(|p| p.dirty && !p.saving && !p.disk_changed)
                {
                    self.desktop.agents_save_prompt();
                }
            }
            Some(Page::Advisor) => {
                let v = self.desktop.advisor_view();
                if v.confirm_delete.is_none() && v.dirty && !v.saving {
                    self.desktop.advisor_save();
                }
            }
            _ => {}
        }
    }

    /// The topmost extension dialog or menu gets the first Escape or Close.
    pub(super) fn dismiss_extension(&mut self, cx: &mut Context<Self>) -> bool {
        if self.extensions.picker.take().is_some() {
            cx.notify();
            return true;
        }
        let closed = match self.desktop.extensions_page() {
            Some(Page::Agents) => {
                if std::mem::take(&mut self.extensions.agents.customize) {
                    true
                } else if self.desktop.agents_creating() {
                    self.desktop.agents_create_cancel();
                    true
                } else if self.desktop.agents_view().delete.is_some() {
                    self.desktop.agents_cancel_delete();
                    true
                } else {
                    false
                }
            }
            Some(Page::Plugins) => {
                if self.desktop.plugins_modal_open() {
                    self.desktop.plugins_modal_cancel();
                    true
                } else {
                    false
                }
            }
            Some(Page::Advisor) if self.desktop.advisor_view().confirm_delete.is_some() => {
                self.desktop.advisor_cancel_delete();
                true
            }
            Some(Page::Advisor) | None => false,
        };
        if closed {
            cx.notify();
        }
        closed
    }

    /// Applies what the editors changed, once the page's views are no longer borrowed.
    fn extensions_push(&mut self, pushes: Vec<Push>) {
        for p in pushes {
            p(&mut self.desktop);
        }
    }
}
