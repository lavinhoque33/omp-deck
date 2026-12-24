//! Marking up a picture before it is sent: pen, arrow, frame, text, redaction and crop.
//!
//! The file the user attached is never written. "Attach edited image" puts a new file in its place,
//! and until that file exists the message can't be sent, so an unfinished redaction never goes out
//! as the original.
use std::{
    cell::Cell,
    io,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
};

use gpui::{prelude::*, *};

use super::markup::{self, Area, At, Mark, RED, REDACTION_EDGE};
use super::{
    ATTACHMENT_OWNER, Composer, GOLD, Intent, LINE, MUTED, PANEL, column, icon, label, rgb, row,
};
use crate::chrome::{accent_button, choice, danger_button, icon_button, neutral_button};

pub(super) type Loaded = (Vec<PathBuf>, Option<SharedString>);

/// How far a drag must go to be one, in window pixels.
const DRAG: f32 = 4.;
const MAX_TEXT: usize = 200;
const FIELD: f32 = 300.;

pub(super) fn playable(path: &Path) -> bool {
    path.extension().and_then(|s| s.to_str()).is_some_and(|s| {
        matches!(
            s.to_ascii_lowercase().as_str(),
            "wav"
                | "mp3"
                | "ogg"
                | "oga"
                | "opus"
                | "flac"
                | "aac"
                | "m4a"
                | "aiff"
                | "mp4"
                | "m4v"
                | "webm"
                | "mov"
                | "mkv"
                | "avi"
                | "mpeg"
                | "mpg"
                | "wmv"
        )
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tool {
    Pen,
    Arrow,
    Frame,
    Text,
    Redact,
    Crop,
}

impl Tool {
    const ALL: [Self; 6] = [
        Self::Pen,
        Self::Arrow,
        Self::Frame,
        Self::Text,
        Self::Redact,
        Self::Crop,
    ];

    /// Glyph, key, name and what to do with it.
    fn about(self) -> (&'static str, &'static str, &'static str, &'static str) {
        match self {
            Self::Pen => ("\u{e1f9}", "p", "Pen", "Draw on the picture."),
            Self::Arrow => ("\u{e493}", "a", "Arrow", "Drag towards what you mean."),
            Self::Frame => ("\u{e167}", "r", "Rectangle", "Drag around what you mean."),
            Self::Text => (
                "\u{e198}",
                "t",
                "Text",
                "Click where the text goes, type and press Enter.",
            ),
            Self::Redact => (
                "\u{e0bb}",
                "x",
                "Redact",
                "Drag over what nobody may see. The edited picture has a solid box there and nothing below it.",
            ),
            Self::Crop => ("\u{e0ab}", "c", "Crop", "Drag over the part to keep."),
        }
    }
}

pub(crate) struct Annotation {
    composer: WeakEntity<Composer>,
    path: PathBuf,
    picture: Arc<RenderImage>,
    tool: Tool,
    marks: Vec<Mark>,
    undone: Vec<Mark>,
    /// Where the pointer has been since it was pressed.
    drag: Option<Vec<At>>,
    /// The text being typed, its place, and what had the keyboard before.
    text: Option<(At, Entity<Composer>, Option<FocusHandle>)>,
    /// The text is being drawn. True when the picture is to be attached right after.
    writing: Option<bool>,
    frame: Rc<Cell<Bounds<Pixels>>>,
    error: Option<SharedString>,
    /// Escape or Cancel was used once with unsaved marks.
    leaving: bool,
    saving: bool,
}

impl Annotation {
    fn new(composer: WeakEntity<Composer>, path: PathBuf, picture: Arc<RenderImage>) -> Self {
        Self {
            composer,
            path,
            picture,
            tool: Tool::Arrow,
            marks: Vec::new(),
            undone: Vec::new(),
            drag: None,
            text: None,
            writing: None,
            frame: Rc::default(),
            error: None,
            leaving: false,
            saving: false,
        }
    }

    fn view(&self) -> Area {
        markup::kept(markup::size(&self.picture), &self.marks)
    }

    fn busy(&self) -> bool {
        self.saving || self.writing.is_some()
    }

    /// The picture on screen is not the one in the file.
    fn unfinished(&self) -> bool {
        self.busy() || !self.marks.is_empty() || self.drag.is_some() || self.text.is_some()
    }

    fn at(&self, pos: Point<Pixels>) -> Option<At> {
        let (frame, view) = (self.frame.get(), self.view());
        if frame.size.width <= px(0.) || frame.size.height <= px(0.) {
            return None;
        }
        Some(view.clamp((
            view.x as f32 + (pos.x - frame.left()) / frame.size.width * view.w as f32,
            view.y as f32 + (pos.y - frame.top()) / frame.size.height * view.h as f32,
        )))
    }

    /// The mark the current drag makes, once it is more than a click.
    fn dragged(&self) -> Option<Mark> {
        let path = self.drag.as_ref()?;
        let (&from, &to) = path.first().zip(path.last())?;
        let view = self.view();
        let width = view.line_width();
        let scale = self.frame.get().size.width / px(view.w.max(1) as f32);
        let far = (to.0 - from.0).hypot(to.1 - from.1) * scale >= DRAG;
        match self.tool {
            Tool::Pen => Some(Mark::Line {
                points: path.clone(),
                width,
            }),
            _ if !far => None,
            Tool::Arrow => Some(Mark::Arrow { from, to, width }),
            Tool::Frame => (view.touched(from, to)).map(|area| Mark::Frame { area, width }),
            Tool::Redact => view.touched(from, to).map(Mark::Redact),
            Tool::Crop => view.touched(from, to).map(Mark::Crop),
            Tool::Text => None,
        }
    }

    fn press(&mut self, pos: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        self.leaving = false;
        self.error = None;
        if self.text.is_some() {
            self.finish_text(false, window, cx);
            return;
        }
        let Some(at) = self.at(pos) else { return };
        if self.tool == Tool::Text {
            self.start_text(at, window, cx);
        } else {
            self.drag = Some(vec![at]);
        }
        cx.notify();
    }

    fn follow(&mut self, pos: Point<Pixels>, held: bool, cx: &mut Context<Self>) {
        let Some(at) = self.at(pos) else { return };
        let pen = self.tool == Tool::Pen;
        let Some(path) = &mut self.drag else { return };
        if !held {
            // The button was let go where no window heard it.
            return self.release(cx);
        }
        if path.last() == Some(&at) {
            return;
        }
        if !pen {
            path.truncate(1);
        }
        path.push(at);
        cx.notify();
    }

    fn release(&mut self, cx: &mut Context<Self>) {
        if self.settle() {
            cx.notify();
        }
    }

    /// Ends a drag: what it shows becomes a mark. False when there was none.
    fn settle(&mut self) -> bool {
        let mark = self.dragged();
        let held = self.drag.take().is_some();
        if let Some(mark) = mark {
            self.add(mark);
        }
        held
    }

    /// What to write in place of the attachment: everything that is on screen, also what is still
    /// being drawn. `None` when the picture is as it was.
    fn export(&mut self) -> Option<(PathBuf, Arc<RenderImage>, Vec<Mark>)> {
        self.settle();
        (!self.marks.is_empty()).then(|| {
            self.saving = true;
            self.leaving = false;
            self.error = None;
            (self.path.clone(), self.picture.clone(), self.marks.clone())
        })
    }

    fn add(&mut self, mark: Mark) {
        self.undone.clear();
        self.marks.push(mark);
    }

    fn step(&mut self, back: bool, cx: &mut Context<Self>) {
        if self.busy() || self.drag.is_some() || self.text.is_some() {
            return;
        }
        let (from, to) = if back {
            (&mut self.marks, &mut self.undone)
        } else {
            (&mut self.undone, &mut self.marks)
        };
        if let Some(mark) = from.pop() {
            to.push(mark);
            self.leaving = false;
            cx.notify();
        }
    }

    fn choose(&mut self, tool: Tool, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        if self.text.is_some() {
            self.finish_text(false, window, cx);
        }
        if tool == Tool::Text {
            cx.background_executor()
                .spawn(async { markup::prepare_fonts() })
                .detach();
        }
        self.drag = None;
        self.leaving = false;
        self.tool = tool;
        cx.notify();
    }

    fn start_text(&mut self, at: At, window: &mut Window, cx: &mut Context<Self>) {
        let editor = cx.weak_entity();
        let field = cx.new(|cx| {
            Composer::single_line(
                "",
                move |window, cx| {
                    let editor = editor.clone();
                    window.defer(cx, move |window, cx| {
                        let _ = editor.update(cx, |a, cx| a.finish_text(false, window, cx));
                    });
                },
                cx,
            )
            .with_hint("Type, then Enter")
        });
        let before = window.focused(cx);
        field.update(cx, |field, cx| field.focus(window, cx));
        self.text = Some((at, field, before));
    }

    fn close_text(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<(At, String)> {
        let (at, field, before) = self.text.take()?;
        if let Some(before) = before {
            before.focus(window, cx);
        }
        cx.notify();
        let text: String = field
            .read(cx)
            .value()
            .trim()
            .chars()
            .take(MAX_TEXT)
            .collect();
        (!text.is_empty()).then_some((at, text))
    }

    /// Puts the typed text into the picture. False when there was none.
    fn finish_text(&mut self, attach: bool, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some((at, text)) = self.close_text(window, cx) else {
            return false;
        };
        let size = self.view().text_size();
        self.writing = Some(attach);
        let written = cx
            .background_executor()
            .spawn(async move { markup::write(&text, size) });
        cx.spawn(async move |this, cx| {
            let stamp = written.await;
            let attach = this.update(cx, |a, cx| {
                cx.notify();
                let attach = a.writing.take() == Some(true);
                let Some(stamp) = stamp else {
                    a.error = Some("No font on this computer has these characters.".into());
                    return None;
                };
                let height = stamp.shown.size(0).height.0 as f32;
                let at = (at.0.round() as i32, (at.1 - height * 0.5).round() as i32);
                a.add(Mark::Text { at, stamp });
                attach.then(|| a.composer.clone())
            });
            if let Ok(Some(composer)) = attach {
                let _ = composer.update(cx, |c, cx| c.apply_annotation(None, cx));
            }
        })
        .detach();
        true
    }

    fn toolbar(&self, wide: bool, cx: &mut Context<Self>) -> Div {
        let idle = !self.busy();
        let step = |id, glyph, tip: &'static str, back: bool, any: bool| {
            icon_button(id, glyph)
                .tooltip(crate::inventory::tip(tip))
                .when(!any || !idle, |b| b.opacity(0.4).cursor_not_allowed())
                .on_click(cx.listener(move |a, _, _, cx| a.step(back, cx)))
        };
        let (cancel, attach) = (self.composer.clone(), self.composer.clone());
        row()
            .flex_none()
            .w_full()
            .h(rems(3.))
            .px_3()
            .gap_2()
            .bg(rgb(0x142238))
            .border_b_1()
            .border_color(rgb(LINE))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .when(wide, |bar| {
                bar.child(label("Edit image").font_weight(FontWeight::SEMIBOLD).mr_2())
            })
            .children(Tool::ALL.into_iter().map(|tool| {
                let (glyph, key, name, _) = tool.about();
                choice(("annotation-tool", tool as usize), self.tool == tool)
                    .relative()
                    .size(px(30.))
                    .p_0()
                    .justify_center()
                    .aria_label(name)
                    .aria_selected(self.tool == tool)
                    .tooltip(crate::inventory::tip(&format!(
                        "{name} · {}",
                        key.to_uppercase()
                    )))
                    .child(icon(glyph).text_size(px(16.)))
                    .on_click(cx.listener(move |a, _, window, cx| a.choose(tool, window, cx)))
            }))
            .child(div().w(px(1.)).h(px(20.)).mx_1().bg(rgb(LINE)))
            .child(step(
                "annotation-undo",
                "\u{e2a1}",
                "Undo · Ctrl+Z",
                true,
                !self.marks.is_empty(),
            ))
            .child(step(
                "annotation-redo",
                "\u{e2a0}",
                "Redo · Ctrl+Shift+Z",
                false,
                !self.undone.is_empty(),
            ))
            .child(div().flex_1())
            .child(
                (if self.leaving {
                    danger_button("annotation-cancel").child("Discard edits")
                } else {
                    neutral_button("annotation-cancel").child("Cancel")
                })
                .when(self.saving, |b| b.opacity(0.4).cursor_not_allowed())
                .on_click(move |_, _, cx| {
                    let _ = cancel.update(cx, |c, cx| c.leave_annotation(cx));
                }),
            )
            .child(
                accent_button("annotation-apply")
                    .when(!idle, |b| b.opacity(0.56).cursor_not_allowed())
                    .child(if idle {
                        "Attach edited image"
                    } else {
                        "Saving…"
                    })
                    .tooltip(crate::inventory::tip("Ctrl+Enter"))
                    .on_click(move |_, window, cx| {
                        let _ = attach.update(cx, |c, cx| c.apply_annotation(Some(window), cx));
                    }),
            )
    }
}

/// Draws the picture and its marks into `frame`, which shows `view`.
fn paint(
    picture: &Arc<RenderImage>,
    marks: &[&Mark],
    crop: Option<Area>,
    view: Area,
    frame: Bounds<Pixels>,
    window: &mut Window,
) {
    let scale = f32::from(frame.size.width) / view.w.max(1) as f32;
    let pos = |(x, y): At| {
        frame.origin
            + point(
                px((x - view.x as f32) * scale),
                px((y - view.y as f32) * scale),
            )
    };
    let place = |x: f32, y: f32, w: f32, h: f32| {
        Bounds::new(pos((x, y)), size(px(w * scale), px(h * scale)))
    };
    let area = |a: Area| place(a.x as f32, a.y as f32, a.w as f32, a.h as f32);
    let [r, g, b] = RED;
    let red = gpui::rgb(u32::from_be_bytes([0, r, g, b]));
    let line = |width: f32| {
        PathBuilder::stroke(px((width * scale).max(1.))).with_style(PathStyle::Stroke(
            StrokeOptions {
                line_width: (width * scale).max(1.),
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                ..Default::default()
            },
        ))
    };
    window.with_content_mask(Some(ContentMask { bounds: frame }), |window| {
        let image = |bounds, image: &Arc<RenderImage>, window: &mut Window| {
            // A picture that can't be drawn leaves an empty frame.
            let _ = window.paint_image(bounds, bounds, Corners::default(), image.clone(), 0, false);
        };
        image(area(markup::size(picture)), picture, window);
        for mark in marks {
            match mark {
                Mark::Line { points, width } => {
                    if let [dot] = points[..] {
                        let half = width * 0.5;
                        let dot = place(dot.0 - half, dot.1 - half, *width, *width);
                        window.paint_quad(fill(dot, red).corner_radii(dot.size.width * 0.5));
                        continue;
                    }
                    let mut path = line(*width);
                    for (i, &at) in points.iter().enumerate() {
                        if i == 0 {
                            path.move_to(pos(at));
                        } else {
                            path.line_to(pos(at));
                        }
                    }
                    if let Ok(path) = path.build() {
                        window.paint_path(path, red);
                    }
                }
                Mark::Arrow { from, to, width } => {
                    let (end, head) = markup::arrow(*from, *to, *width);
                    let mut shaft = line(*width);
                    shaft.move_to(pos(*from));
                    shaft.line_to(pos(end));
                    let mut tip = PathBuilder::fill();
                    tip.move_to(pos(head[0]));
                    tip.line_to(pos(head[1]));
                    tip.line_to(pos(head[2]));
                    tip.close();
                    for path in [shaft, tip] {
                        if let Ok(path) = path.build() {
                            window.paint_path(path, red);
                        }
                    }
                }
                Mark::Frame { area: a, width } => window.paint_quad(quad(
                    area(*a),
                    px(0.),
                    transparent_black(),
                    px((width * scale).max(1.)),
                    red,
                    BorderStyle::Solid,
                )),
                Mark::Text { at, stamp } => {
                    let size = stamp.shown.size(0);
                    let bounds = place(
                        at.0 as f32,
                        at.1 as f32,
                        size.width.0 as f32,
                        size.height.0 as f32,
                    );
                    image(bounds, &stamp.shown, window);
                }
                Mark::Redact(a) => {
                    let tone = u32::from(REDACTION_EDGE) * 0x10101;
                    let edge = markup::redaction_edge(*a) as f32;
                    window.paint_quad(quad(
                        area(*a),
                        px(0.),
                        gpui::rgb(0),
                        px(if edge == 0. {
                            0.
                        } else {
                            (edge * scale).max(1.)
                        }),
                        gpui::rgb(tone),
                        BorderStyle::Solid,
                    ));
                }
                Mark::Crop(_) => {}
            }
        }
        if let Some(crop) = crop {
            let (kept, shade) = (area(crop), gpui::rgba(0x000000a6));
            for side in [
                Bounds::from_corners(frame.origin, point(frame.right(), kept.top())),
                Bounds::from_corners(
                    point(frame.left(), kept.bottom()),
                    point(frame.right(), frame.bottom()),
                ),
                Bounds::from_corners(
                    point(frame.left(), kept.top()),
                    point(kept.left(), kept.bottom()),
                ),
                Bounds::from_corners(
                    point(kept.right(), kept.top()),
                    point(frame.right(), kept.bottom()),
                ),
            ] {
                window.paint_quad(fill(side, shade));
            }
            window.paint_quad(outline(kept, gpui::rgb(0xffffff), BorderStyle::Solid));
        }
    });
}

impl Render for Annotation {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (viewport, rem) = (window.viewport_size(), window.rem_size());
        let view = self.view();
        let room = size(
            (viewport.width - rem * 2.).max(px(1.)),
            (viewport.height - rem * 7.5).max(px(1.)),
        );
        // A small picture is enlarged a little, so that marks can be placed well.
        let scale = (room.width / px(view.w as f32))
            .min(room.height / px(view.h as f32))
            .min(2.);
        let shown = size(px(view.w as f32 * scale), px(view.h as f32 * scale));
        let (bounds, editor) = (self.frame.clone(), cx.entity());
        let stage = div()
            .id("attachment-annotation-canvas")
            .relative()
            .flex_none()
            .w(shown.width)
            .h(shown.height)
            .cursor(if self.tool == Tool::Text {
                CursorStyle::IBeam
            } else {
                CursorStyle::Crosshair
            })
            .child(
                canvas(
                    move |frame, _, _| bounds.set(frame),
                    move |frame, (), window, cx| {
                        let a = editor.read(cx);
                        let live = a.dragged();
                        let crop = match live {
                            Some(Mark::Crop(area)) => Some(area),
                            _ => None,
                        };
                        let marks: Vec<_> = a.marks.iter().chain(&live).collect();
                        paint(&a.picture, &marks, crop, view, frame, window);
                    },
                )
                .absolute()
                .inset_0(),
            )
            .children(self.text.as_ref().map(|(at, field, _)| {
                let x = px((at.0 - view.x as f32) * scale);
                let y = px((at.1 - view.y as f32) * scale) - px(18.);
                div()
                    .absolute()
                    .left(x.min(shown.width - px(FIELD)).max(px(0.)))
                    .top(y.min(shown.height - px(36.)).max(px(0.)))
                    .w(px(FIELD))
                    .p_1()
                    .rounded_md()
                    .border_1()
                    .border_color(gpui::rgb(u32::from_be_bytes([0, RED[0], RED[1], RED[2]])))
                    .bg(rgb(PANEL))
                    .shadow_lg()
                    .cursor_text()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(field.clone())
            }));
        let (_, _, _, how) = self.tool.about();
        let note = match &self.error {
            Some(error) => label(error.clone()).text_color(rgb(crate::live::DANGER)),
            None if self.leaving => {
                label("Your edits are not saved. Press Escape again to discard them.")
                    .text_color(rgb(GOLD))
            }
            None => label(how).text_color(rgb(MUTED)),
        };
        column()
            .id("attachment-annotation")
            .absolute()
            .inset_0()
            .occlude()
            .overflow_hidden()
            .bg(rgb(PANEL).alpha(0.98))
            .child(self.toolbar(viewport.width > rem * 52., cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(stage),
            )
            .child(
                row()
                    .flex_none()
                    .w_full()
                    .h(rems(2.75))
                    .px_3()
                    .gap_3()
                    .border_t_1()
                    .border_color(rgb(LINE))
                    .child(note.flex_1().min_w_0().truncate())
                    .child(
                        label(format!("{} × {} px", view.w, view.h))
                            .flex_none()
                            .text_color(rgb(MUTED)),
                    ),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|a, e: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    let inside = a.frame.get().contains(&e.position);
                    if inside || a.text.is_some() {
                        // The press must not move the keyboard focus after the field took it.
                        window.prevent_default();
                        a.press(e.position, window, cx);
                    }
                }),
            )
            .on_mouse_move(cx.listener(|a, e: &MouseMoveEvent, _, cx| {
                a.follow(e.position, e.pressed_button == Some(MouseButton::Left), cx);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|a, _: &MouseUpEvent, _, cx| a.release(cx)),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|a, _: &MouseUpEvent, _, cx| a.release(cx)),
            )
    }
}

impl Composer {
    pub(super) fn play_attachment(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(path) = self.attachments.get(ix).filter(|p| playable(p)).cloned() else {
            return;
        };
        let played = cx.background_executor().spawn(async move {
            if !path.is_file() {
                return Err(io::Error::from(io::ErrorKind::NotFound));
            }
            deck_core::platform::open_path(path.as_os_str())
        });
        cx.spawn(async move |field, cx| {
            if let Err(error) = played.await {
                let _ = field.update(cx, |c, cx| {
                    c.error = Some(format!("Could not play attachment: {error}").into());
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Reads the picture and opens the editor over the window.
    pub(super) fn annotate_attachment(&mut self, ix: usize, cx: &mut Context<Self>) {
        if self.inflight.is_some() || self.handoff.is_some() || self.annotation.is_some() {
            return;
        }
        let Some(path) = self.attachments.get(ix).cloned() else {
            return;
        };
        self.cancel_recall_load();
        let source = path.clone();
        let opened = cx
            .background_executor()
            .spawn(async move { markup::open(&source) });
        cx.spawn(async move |field, cx| {
            let opened = opened.await;
            let _ = field.update(cx, |c, cx| {
                if !c.attachments.contains(&path)
                    || c.inflight.is_some()
                    || c.handoff.is_some()
                    || c.annotation.is_some()
                {
                    return;
                }
                match opened {
                    Ok(picture) => {
                        c.queued_submission = None;
                        c.error = None;
                        let composer = cx.weak_entity();
                        let view = cx.new(|cx| {
                            cx.on_release(|a: &mut Annotation, cx| {
                                cx.drop_image(a.picture.clone(), None);
                                for mark in a.marks.drain(..).chain(a.undone.drain(..)) {
                                    if let Mark::Text { stamp, .. } = mark {
                                        cx.drop_image(stamp.shown, None);
                                    }
                                }
                            })
                            .detach();
                            Annotation::new(composer, path, picture)
                        });
                        cx.observe(&view, |c, view, cx| {
                            if c.annotation.as_ref() == Some(&view) {
                                let a = view.read(cx);
                                let path = a.unfinished().then(|| a.path.clone());
                                c.set_unfinished(path, cx);
                            }
                        })
                        .detach();
                        c.annotation = Some(view);
                    }
                    Err(error) => {
                        c.error = Some(format!("Could not edit this image: {error}").into())
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The picture being edited for this message.
    pub(crate) fn annotation(&self) -> Option<&Entity<Annotation>> {
        self.annotation.as_ref()
    }

    /// Returns whether the key is used up. While text is typed, the field gets the rest.
    pub(crate) fn annotation_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(view) = self.annotation.clone() else {
            return false;
        };
        let (key, m) = (event.keystroke.key.as_str(), event.keystroke.modifiers);
        let command = m.secondary(cx) && !m.alt;
        let typing = view.read(cx).text.is_some();
        match key {
            "escape" if event.is_held => {}
            "escape" => {
                let inner = view.update(cx, |a, cx| {
                    let drag = a.drag.take().is_some();
                    let text = a.text.is_some();
                    a.close_text(window, cx);
                    cx.notify();
                    drag || text
                });
                if !inner {
                    self.leave_annotation(cx);
                }
            }
            "enter" if command && !event.is_held => self.apply_annotation(Some(window), cx),
            _ if typing => return false,
            "z" if command => view.update(cx, |a, cx| a.step(!m.shift, cx)),
            "y" if command => view.update(cx, |a, cx| a.step(false, cx)),
            _ if !m.modified() => {
                if let Some(tool) = Tool::ALL.into_iter().find(|tool| tool.about().1 == key) {
                    view.update(cx, |a, cx| a.choose(tool, window, cx));
                }
            }
            _ => {}
        }
        true
    }

    /// Closes the editor. Marks are thrown away only when asked twice: the message then goes out
    /// with the picture as it was.
    fn leave_annotation(&mut self, cx: &mut Context<Self>) {
        let Some(view) = &self.annotation else {
            return;
        };
        let stay = view.update(cx, |a, cx| {
            let stay = a.saving || !a.marks.is_empty() && !a.leaving;
            a.leaving |= stay && !a.saving;
            cx.notify();
            stay
        });
        if !stay {
            self.close_annotation(cx);
        }
    }

    /// The saved draft leaves out a picture whose edits would be lost with this window: it must
    /// not come back as the original.
    fn set_unfinished(&mut self, path: Option<PathBuf>, cx: &mut Context<Self>) {
        if self.unfinished != path {
            self.unfinished = path;
            self.persist_draft(cx);
        }
    }

    fn close_annotation(&mut self, cx: &mut Context<Self>) {
        self.annotation = None;
        self.set_unfinished(None, cx);
        if self.clipboard_ready() {
            cx.emit(Intent::Paste);
        }
        cx.notify();
    }

    /// Writes the edited picture and puts it in the place of the attachment. Until that worked the
    /// editor stays open, and with it the message stays unsent.
    fn apply_annotation(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        let Some(view) = self.annotation.clone() else {
            return;
        };
        if view.read(cx).busy() {
            return;
        }
        if let Some(window) = window
            && view.update(cx, |a, cx| {
                a.text.is_some() && a.finish_text(true, window, cx)
            })
        {
            return;
        }
        let export = view.update(cx, |a, cx| {
            cx.notify();
            a.export()
        });
        let Some((path, picture, marks)) = export else {
            return self.close_annotation(cx);
        };
        let source = path.clone();
        let saved = cx
            .background_executor()
            .spawn(async move { save(&source, &picture, &marks) });
        let pending = super::storage::begin_paste(cx);
        cx.spawn(async move |field, cx| {
            let saved = saved.await;
            let _ = field.update(cx, |composer, cx| {
                if composer.annotation.as_ref() != Some(&view) {
                    return;
                }
                let place = composer.attachments.iter().position(|p| *p == path);
                let failed = match (saved, place) {
                    (Ok(edited), Some(ix)) => {
                        composer.attachments[ix] = edited;
                        composer.error = None;
                        composer.unfinished = None;
                        composer.persist_draft(cx);
                        return composer.close_annotation(cx);
                    }
                    (Ok(_), None) => "it is no longer attached to this message".to_owned(),
                    (Err(error), _) => error.to_string(),
                };
                view.update(cx, |a, cx| {
                    a.saving = false;
                    a.error = Some(format!("The edited image was not attached: {failed}").into());
                    cx.notify();
                });
            });
            drop(pending);
        })
        .detach();
        cx.notify();
    }
}

fn save(path: &Path, picture: &RenderImage, marks: &[Mark]) -> anyhow::Result<PathBuf> {
    let limit = deck_service::attachments::MAX_FILE;
    let (bytes, kind) = markup::encode(markup::flatten(picture, marks)?, limit)?;
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let stem = stem.strip_suffix("-edited").unwrap_or(&stem);
    Ok(deck_service::attachments::AttachmentStore::open()?.store(
        ATTACHMENT_OWNER,
        &format!("{stem}-edited.{kind}"),
        &bytes,
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    /// An editor over a 40×20 picture without a black pixel, shown at twice its size.
    fn editor(tool: Tool) -> Annotation {
        let pixels = image::RgbaImage::from_pixel(40, 20, image::Rgba([200, 120, 40, 255]));
        let picture = Arc::new(RenderImage::new(vec![image::Frame::new(pixels)]));
        let mut editor = Annotation::new(WeakEntity::new_invalid(), "/a.png".into(), picture);
        editor.tool = tool;
        editor.frame.set(Bounds {
            origin: point(px(0.), px(0.)),
            size: size(px(80.), px(40.)),
        });
        editor
    }

    #[test]
    fn a_redaction_that_is_still_being_dragged_is_in_the_attached_picture() {
        let mut held = editor(Tool::Redact);
        held.drag = Some(vec![(5., 5.), (15., 12.)]);
        assert!(held.unfinished());
        let (_, picture, marks) = held.export().expect("the picture is not as it was");
        assert!(held.saving && held.drag.is_none());
        let sent = markup::flatten(&picture, &marks).expect("picture");
        let covered = |x, y| sent.get_pixel(x, y).0 == [0, 0, 0, 255];
        assert!((6..14).all(|x| (6..11).all(|y| covered(x, y))));
        assert!(!covered(2, 2) && !covered(30, 15));
    }

    #[test]
    fn every_tool_attaches_what_it_shows_while_held() {
        for tool in [Tool::Pen, Tool::Arrow, Tool::Frame, Tool::Crop] {
            let mut held = editor(tool);
            held.drag = Some(vec![(5., 5.), (25., 15.)]);
            assert!(held.dragged().is_some());
            assert!(held.export().is_some(), "{tool:?}");
        }
        // A press that shows nothing leaves the picture as it was.
        let mut pressed = editor(Tool::Redact);
        pressed.drag = Some(vec![(5., 5.)]);
        assert!(pressed.dragged().is_none() && pressed.export().is_none());
        assert!(!pressed.unfinished());
    }
}
