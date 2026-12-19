use super::*;
use desktop::inventory::Column;
use serde_json::{Value, json};
use std::{path::Path, time::SystemTime};

pub(super) const PROJECT_MIN: f32 = 138.;
pub(super) const PROJECT_MAX: f32 = 305.;
pub(super) const DETAIL_MIN: f32 = 292.;
pub(super) const DETAIL_MAX: f32 = 480.;
pub(super) fn column_max(col: Column) -> f32 {
    if col == Column::Title { 1100. } else { 540. }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum LibraryMenu {
    Columns,
    Sort,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Divider {
    Projects,
    Detail,
    Column(Column),
}

#[derive(Clone, Copy)]
pub(super) struct Resize {
    pub divider: Divider,
    pub origin: Pixels,
    pub width: f32,
    pub min: f32,
    pub max: f32,
    pub changed: bool,
}

#[derive(Default)]
pub(super) struct Layout(Value);

impl Layout {
    pub fn read(text: &str) -> Self {
        Self(
            serde_json::from_str::<Value>(text)
                .ok()
                .filter(Value::is_object)
                .unwrap_or_default(),
        )
    }

    fn set(&mut self, key: &str, value: Value) {
        if self.0.is_null() {
            self.0 = json!({});
        }
        self.0[key] = value;
    }

    pub fn cards(&self) -> bool {
        self.0["view"].as_str() == Some("cards")
    }

    pub fn set_cards(&mut self, cards: bool) {
        self.set("view", json!(if cards { "cards" } else { "table" }));
    }

    pub fn shown(&self, col: Column) -> bool {
        col == Column::Title
            || self.0["columns"][column_key(col)]
                .as_bool()
                .unwrap_or(matches!(
                    col,
                    Column::Project | Column::Size | Column::Activity | Column::Status
                ))
    }

    pub fn toggle_column(&mut self, col: Column) {
        let shown = !self.shown(col);
        if !self.0["columns"].is_object() {
            self.set("columns", json!({}));
        }
        self.0["columns"][column_key(col)] = json!(shown);
    }

    pub fn reset_table(&mut self) {
        if let Some(layout) = self.0.as_object_mut() {
            layout.remove("columns");
            layout.remove("widths");
        }
    }

    pub fn title_sized(&self) -> bool {
        self.0["widths"][column_key(Column::Title)].is_number()
    }

    pub fn width(&self, divider: Divider) -> f32 {
        let (value, default, min, max) = match divider {
            Divider::Projects => (&self.0["projects"], 182., PROJECT_MIN, PROJECT_MAX),
            Divider::Detail => (&self.0["detail"], 330., DETAIL_MIN, DETAIL_MAX),
            Divider::Column(c) => (
                &self.0["widths"][column_key(c)],
                column_width(c),
                column_min(c),
                column_max(c),
            ),
        };
        value
            .as_f64()
            .map_or(default, |n| (n as f32).clamp(min, max))
    }

    fn reset_width(&mut self, divider: Divider) {
        let (fields, key) = match divider {
            Divider::Projects => (self.0.as_object_mut(), "projects"),
            Divider::Detail => (self.0.as_object_mut(), "detail"),
            Divider::Column(c) => (
                self.0.get_mut("widths").and_then(Value::as_object_mut),
                column_key(c),
            ),
        };
        if let Some(obj) = fields {
            obj.remove(key);
        }
    }

    fn set_width(&mut self, divider: Divider, width: f32) {
        match divider {
            Divider::Projects => self.set("projects", json!(width)),
            Divider::Detail => self.set("detail", json!(width)),
            Divider::Column(c) => {
                if !self.0["widths"].is_object() {
                    self.set("widths", json!({}));
                }
                self.0["widths"][column_key(c)] = json!(width);
            }
        }
    }
}

pub(super) fn column_min(col: Column) -> f32 {
    match col {
        Column::Title => 148.,
        Column::Status => 128.,
        Column::Project => 92.,
        Column::Created | Column::Activity => 78.,
        _ => 70.,
    }
}

fn column_width(col: Column) -> f32 {
    match col {
        Column::Title => 248.,
        Column::Project => 132.,
        Column::Size | Column::Created | Column::Cost => 88.,
        Column::Ram | Column::Messages => 84.,
        Column::Tokens => 112.,
        Column::Model => 140.,
        Column::Activity => 94.,
        Column::Status => 172.,
    }
}

fn column_key(col: Column) -> &'static str {
    match col {
        Column::Title => "session",
        Column::Project => "project",
        Column::Size => "size",
        Column::Ram => "ram",
        Column::Messages => "messages",
        Column::Tokens => "tokens",
        Column::Cost => "cost",
        Column::Model => "model",
        Column::Created => "created",
        Column::Activity => "activity",
        Column::Status => "status",
    }
}

pub(super) enum Reply {
    Loading,
    Empty,
    Ready {
        text: SharedString,
        excerpt: Option<SharedString>,
        model: Option<SharedString>,
    },
}

pub(super) struct Preview {
    key: (PathBuf, SystemTime),
    pub reply: Reply,
    pub expanded: bool,
    pub response_open: bool,
    pub facts_open: bool,
    pub lineage_open: bool,
}

impl Preview {
    pub fn matches(&self, path: &Path, modified: SystemTime) -> bool {
        self.key.0.as_path() == path && self.key.1 == modified
    }
}

impl Deck {
    pub(super) fn save_library(&mut self, cx: &mut Context<Self>) {
        self.desktop
            .save_library_layout(self.inventory.layout.0.to_string());
        cx.notify();
    }

    pub(super) fn resize_library(&mut self, x: Pixels, cx: &mut Context<Self>) {
        let Some(drag) = self.inventory.resize.as_mut() else {
            return;
        };
        let dx = f32::from(x - drag.origin);
        let dx = if drag.divider == Divider::Detail {
            -dx
        } else {
            dx
        };
        let w = (drag.width + dx).clamp(drag.min, drag.max).round();
        if (!drag.changed && (drag.width - w).abs() < 1.)
            || (drag.changed && self.inventory.layout.width(drag.divider) == w)
        {
            return;
        }
        drag.changed = true;
        self.inventory.layout.set_width(drag.divider, w);
        cx.notify();
    }

    pub(super) fn finish_library_resize(&mut self, cx: &mut Context<Self>) {
        if let Some(drag) = self.inventory.resize.take() {
            if drag.changed {
                self.save_library(cx);
            } else {
                cx.notify();
            }
        }
    }

    pub(super) fn library_drag_surface(&self, cx: &Context<Self>) -> Div {
        div()
            .absolute()
            .inset_0()
            .occlude()
            .cursor(CursorStyle::ResizeLeftRight)
            .on_mouse_move(cx.listener(|d, e: &MouseMoveEvent, _, cx| {
                if e.pressed_button == Some(MouseButton::Left) {
                    d.resize_library(e.position.x, cx);
                } else {
                    d.finish_library_resize(cx);
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|d, e: &MouseUpEvent, _, cx| {
                    d.resize_library(e.position.x, cx);
                    d.finish_library_resize(cx);
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|d, _, _, cx| d.finish_library_resize(cx)),
            )
    }

    pub(super) fn library_grip(
        &self,
        target: Divider,
        width: f32,
        min: f32,
        max: f32,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let (id, hint, zone) = match target {
            Divider::Projects => (
                "inv-size-projects",
                "Resize projects · double-click to reset",
                9.,
            ),
            Divider::Detail => (
                "inv-size-detail",
                "Resize preview · double-click to reset",
                9.,
            ),
            Divider::Column(c) => (column_key(c), "Resize column · double-click to reset", 8.),
        };
        let active = self.inventory.resize.is_some_and(|d| d.divider == target);
        div()
            .id(id)
            .flex_shrink_0()
            .h_full()
            .w(px(zone))
            .flex()
            .items_center()
            .justify_center()
            .cursor(CursorStyle::ResizeLeftRight)
            .hover(|s| s.bg(rgb(BLUE).alpha(0.18)))
            .when(active, |g| g.bg(rgb(BLUE).alpha(0.24)))
            .tooltip(tip(hint))
            .child(
                div()
                    .w(px(1.))
                    .h(relative(0.72))
                    .rounded_sm()
                    .bg(rgb(if active { BLUE } else { LINE })),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |d, e: &MouseDownEvent, w, cx| {
                    d.inventory.menu = None;
                    d.inventory.library_menu = None;
                    d.inventory_blur(w, cx);
                    w.prevent_default();
                    cx.stop_propagation();
                    if e.click_count > 1 {
                        d.inventory.layout.reset_width(target);
                        d.save_library(cx);
                    } else {
                        d.inventory.resize = Some(Resize {
                            divider: target,
                            origin: e.position.x,
                            width,
                            min,
                            max,
                            changed: false,
                        });
                        cx.notify();
                    }
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|d, _, _, cx| d.finish_library_resize(cx)),
            )
    }

    pub(super) fn sync_library_preview(
        &mut self,
        key: Option<(PathBuf, SystemTime)>,
        cx: &mut Context<Self>,
    ) {
        self.inventory.preview_task = None;
        let previous = self
            .inventory
            .preview
            .take()
            .filter(|p| key.as_ref().is_some_and(|new| new.0 == p.key.0));
        if previous.is_none() {
            self.inventory.preview_scroll.set_offset(Point::default());
        }
        let Some(key) = key else { return };
        self.inventory.preview = Some(match previous {
            Some(p) => Preview {
                key: key.clone(),
                ..p
            },
            None => Preview {
                key: key.clone(),
                reply: Reply::Loading,
                expanded: false,
                response_open: true,
                facts_open: false,
                lineage_open: true,
            },
        });
        let path = key.0.clone();
        let read = cx.background_executor().spawn(async move {
            match deck_core::agents::TranscriptReader::recent_reply(&path) {
                Some((mut text, model)) => {
                    text.truncate(text.trim_end().len());
                    Reply::Ready {
                        excerpt: reply_excerpt(&crate::live::markdown(&text).0),
                        text: text.into(),
                        model: model.map(Into::into),
                    }
                }
                None => Reply::Empty,
            }
        });
        self.inventory.preview_task = Some(cx.spawn(async move |this, cx| {
            let reply = read.await;
            let _ = this.update(cx, |d, cx| {
                if let Some(preview) = d.inventory.preview.as_mut().filter(|p| p.key == key) {
                    preview.reply = reply;
                    cx.notify();
                }
            });
        }));
    }
}

fn reply_excerpt(text: &str) -> Option<SharedString> {
    let mut breaks = 0;
    let end = text
        .char_indices()
        .enumerate()
        .find_map(|(chars, (i, c))| {
            breaks += usize::from(c == '\n');
            (chars == 180 || breaks == 5).then_some(i)
        })?;
    Some(format!("{}…", text[..end].trim_end()).into())
}

#[cfg(test)]
mod tests {
    use super::{Column, Divider, Layout, reply_excerpt};

    #[test]
    fn response_excerpt_respects_utf8_and_keeps_later_lines_in_the_full_reply() {
        let text = "界".repeat(181);
        let excerpt = reply_excerpt(&text).unwrap();
        assert_eq!(&*excerpt, format!("{}…", "界".repeat(180)));
        assert!(reply_excerpt("one\ntwo\nthree\nfour\nfive").is_none());
        assert_eq!(
            &*reply_excerpt("one\ntwo\nthree\nfour\nfive\nsix").unwrap(),
            "one\ntwo\nthree\nfour\nfive…",
        );
    }

    #[test]
    fn damaged_preferences_keep_other_choices_and_ignore_unusable_widths() {
        let mut layout = Layout::read(
            r#"{"view":"cards","projects":-1,"detail":9999,"widths":{"size":"wide","model":263},"columns":{"model":true,"session":false}}"#,
        );
        assert!(layout.cards());
        assert!(layout.shown(Column::Title));
        assert!(layout.shown(Column::Model));
        assert_eq!(layout.width(Divider::Projects), 138.);
        assert_eq!(layout.width(Divider::Detail), 480.);
        assert_eq!(layout.width(Divider::Column(Column::Size)), 88.);
        assert_eq!(layout.width(Divider::Column(Column::Model)), 263.);
        layout.reset_table();
        let reopened = Layout::read(&layout.0.to_string());
        assert!(reopened.cards());
        assert!(!reopened.shown(Column::Model));
        assert_eq!(reopened.width(Divider::Projects), 138.);
        assert_eq!(reopened.width(Divider::Column(Column::Model)), 140.);
    }
}
