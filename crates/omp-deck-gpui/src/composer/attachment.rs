//! Non-destructive annotations on draft attachments. The original is never rewritten.
use std::{
    cell::Cell,
    io,
    path::{Path, PathBuf},
    rc::Rc,
};

use gpui::{prelude::*, *};
use image::{ImageReader, Rgba, RgbaImage};

use super::{ATTACHMENT_OWNER, Composer, Intent, LINE, MUTED, button, column, label, rgb, row};

pub(super) type Loaded = (Vec<PathBuf>, Option<SharedString>);

type Stroke = Vec<(f32, f32)>;
const RED: [u8; 4] = [255, 66, 84, 255];
const MAX_PIXELS: u64 = 16_000_000;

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

fn raster(path: &Path) -> anyhow::Result<ImageReader<std::io::BufReader<std::fs::File>>> {
    let file = std::fs::File::open(path)?;
    let metadata = file.metadata()?;
    anyhow::ensure!(
        metadata.is_file() && metadata.len() <= deck_service::attachments::MAX_FILE,
        "Image exceeds the preview size limit"
    );
    let mut reader = ImageReader::new(std::io::BufReader::new(file)).with_guessed_format()?;
    anyhow::ensure!(
        matches!(
            reader.format(),
            Some(image::ImageFormat::Png | image::ImageFormat::Jpeg | image::ImageFormat::WebP)
        ),
        "Annotation supports PNG, JPEG and WebP images"
    );
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    Ok(reader)
}

fn dimensions(path: &Path) -> anyhow::Result<(u32, u32)> {
    let (w, h) = raster(path)?.into_dimensions()?;
    anyhow::ensure!(
        w > 0 && h > 0 && u64::from(w) * u64::from(h) <= MAX_PIXELS,
        "Image exceeds the annotation size limit"
    );
    Ok((w, h))
}

fn pen(width: f32, height: f32) -> f32 {
    width.min(height) * 0.009
}

fn draw(image: &mut RgbaImage, strokes: &[Stroke]) {
    let (w, h) = image.dimensions();
    let radius = (pen(w as f32, h as f32) * 0.5).max(1.0);
    let dab = |image: &mut RgbaImage, x: f32, y: f32| {
        let x = x.clamp(0., (w - 1) as f32);
        let y = y.clamp(0., (h - 1) as f32);
        for iy in
            ((y - radius).floor() as i32).max(0)..=((y + radius).ceil() as i32).min(h as i32 - 1)
        {
            for ix in ((x - radius).floor() as i32).max(0)
                ..=((x + radius).ceil() as i32).min(w as i32 - 1)
            {
                if (ix as f32 - x).powi(2) + (iy as f32 - y).powi(2) <= radius * radius {
                    image.put_pixel(ix as u32, iy as u32, Rgba(RED));
                }
            }
        }
    };
    for stroke in strokes {
        if let Some(&(x, y)) = stroke.first() {
            dab(image, x * w as f32, y * h as f32);
        }
        for segment in stroke.windows(2) {
            let (x, y) = (segment[0].0 * w as f32, segment[0].1 * h as f32);
            let (dx, dy) = (segment[1].0 * w as f32 - x, segment[1].1 * h as f32 - y);
            let steps = (dx.hypot(dy) / radius).ceil() as usize;
            for step in 1..=steps {
                let t = step as f32 / steps as f32;
                dab(image, x + t * dx, y + t * dy);
            }
        }
    }
}

fn save(path: &Path, expected: (u32, u32), strokes: &[Stroke]) -> anyhow::Result<PathBuf> {
    let mut pixels = raster(path)?.decode()?.into_rgba8();
    anyhow::ensure!(
        pixels.dimensions() == expected,
        "The source image size changed"
    );
    draw(&mut pixels, strokes);
    let mut png = io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(pixels).write_to(&mut png, image::ImageFormat::Png)?;
    let name = format!(
        "{}-annotated.png",
        path.file_stem().unwrap_or_default().to_string_lossy()
    );
    Ok(deck_service::attachments::AttachmentStore::open()?.store(
        ATTACHMENT_OWNER,
        &name,
        png.get_ref(),
    )?)
}

pub(super) struct Annotation {
    path: PathBuf,
    dimensions: (u32, u32),
    strokes: Vec<Stroke>,
    bounds: Rc<Cell<Bounds<Pixels>>>,
    drawing: bool,
    saving: bool,
}

impl Annotation {
    fn add(&mut self, pos: Point<Pixels>, start: bool, cx: &mut Context<Self>) {
        let frame = self.bounds.get();
        if self.saving
            || (!start && !self.drawing)
            || frame.size.width <= px(0.)
            || frame.size.height <= px(0.)
        {
            return;
        }
        let p = (
            (pos.x - frame.left()) / frame.size.width,
            (pos.y - frame.top()) / frame.size.height,
        );
        let p = (p.0.clamp(0., 1.), p.1.clamp(0., 1.));
        if start {
            self.drawing = true;
            self.strokes.push(vec![p]);
        } else if let Some(stroke) = self.strokes.last_mut()
            && stroke.last() != Some(&p)
        {
            stroke.push(p);
        }
        cx.stop_propagation();
        cx.notify();
    }
}

impl Render for Annotation {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (w, h) = (self.dimensions.0 as f32, self.dimensions.1 as f32);
        let scale = (f32::from((window.viewport_size().width * 0.60).min(px(560.))) / w)
            .min(f32::from((window.viewport_size().height * 0.29).min(px(280.))) / h)
            .min(1.);
        let bounds = self.bounds.clone();
        let view = cx.entity();
        div()
            .id("attachment-annotation-canvas")
            .relative()
            .self_center()
            .w(px(w * scale))
            .h(px(h * scale))
            .overflow_hidden()
            .cursor(CursorStyle::Crosshair)
            .child(
                img(self.path.as_path())
                    .size_full()
                    .object_fit(ObjectFit::Fill),
            )
            .child(
                canvas(
                    move |frame, _, _| bounds.set(frame),
                    move |frame, (), window, cx| {
                        let annotation = view.read(cx);
                        let pos = |(x, y)| {
                            frame.origin + point(frame.size.width * x, frame.size.height * y)
                        };
                        let width = px(pen(
                            f32::from(frame.size.width),
                            f32::from(frame.size.height),
                        )
                        .max(2.));
                        let color = gpui::rgb(u32::from_be_bytes([0, RED[0], RED[1], RED[2]]));
                        for stroke in &annotation.strokes {
                            let Some(&start) = stroke.first() else {
                                continue;
                            };
                            if stroke.len() == 1 {
                                let origin = pos(start) - point(width / 2., width / 2.);
                                window.paint_quad(fill(
                                    Bounds::new(origin, size(width, width)),
                                    color,
                                ));
                                continue;
                            }
                            let mut path = PathBuilder::stroke(width);
                            path.move_to(pos(start));
                            for &point in &stroke[1..] {
                                path.line_to(pos(point));
                            }
                            if let Ok(path) = path.build() {
                                window.paint_path(path, color);
                            }
                        }
                    },
                )
                .absolute()
                .left_0()
                .top_0()
                .size_full(),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|editor, event: &MouseDownEvent, _, cx| {
                    editor.add(event.position, true, cx)
                }),
            )
            .on_mouse_move(cx.listener(|editor, event: &MouseMoveEvent, _, cx| {
                editor.add(event.position, false, cx)
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|editor, _: &MouseUpEvent, _, _| editor.drawing = false),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|editor, _: &MouseUpEvent, _, _| editor.drawing = false),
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

    pub(super) fn annotate_attachment(&mut self, ix: usize, cx: &mut Context<Self>) {
        if self.inflight.is_some() || self.handoff.is_some() || self.annotation.is_some() {
            return;
        }
        let Some(path) = self.attachments.get(ix).cloned() else {
            return;
        };
        let source = path.clone();
        let inspected = cx
            .background_executor()
            .spawn(async move { dimensions(&source) });
        cx.spawn(async move |field, cx| {
            let inspected = inspected.await;
            let _ = field.update(cx, |c, cx| {
                if !c.attachments.contains(&path)
                    || c.inflight.is_some()
                    || c.handoff.is_some()
                    || c.annotation.is_some()
                {
                    return;
                }
                match inspected {
                    Ok(dimensions) => {
                        c.queued_submission = None;
                        c.annotation = Some(cx.new(|_| Annotation {
                            path,
                            dimensions,
                            strokes: Vec::new(),
                            bounds: Rc::new(Cell::new(Bounds::default())),
                            drawing: false,
                            saving: false,
                        }));
                    }
                    Err(error) => {
                        c.error = Some(format!("Could not annotate attachment: {error}").into())
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn apply_annotation(&mut self, cx: &mut Context<Self>) {
        let Some(view) = self.annotation.clone() else {
            return;
        };
        if view.read(cx).strokes.is_empty() {
            self.annotation = None;
            if self.clipboard_ready() {
                cx.emit(Intent::Paste);
            }
            cx.notify();
            return;
        }
        let task = view.update(cx, |a, cx| {
            if a.saving {
                return None;
            }
            a.saving = true;
            a.drawing = false;
            cx.notify();
            Some((a.path.clone(), a.dimensions, a.strokes.clone()))
        });
        let Some((path, dimensions, strokes)) = task else {
            return;
        };
        let apply = cx.background_executor().spawn(async move {
            let result = save(&path, dimensions, &strokes);
            (path, result)
        });
        let pending = super::storage::begin_paste(cx);
        cx.spawn(async move |field, cx| {
            let (path, result) = apply.await;
            let _ = field.update(cx, |composer, cx| {
                if composer.annotation.as_ref() != Some(&view) {
                    return;
                }
                match result {
                    Ok(replacement) => {
                        if let Some(index) = composer.attachments.iter().position(|p| *p == path) {
                            composer.attachments[index] = replacement;
                            composer.persist_draft(cx);
                        }
                        composer.annotation = None;
                        composer.error = None;
                        if composer.clipboard_ready() {
                            cx.emit(Intent::Paste);
                        }
                    }
                    Err(error) => {
                        view.update(cx, |a, cx| {
                            a.saving = false;
                            cx.notify();
                        });
                        composer.error = Some(format!("Could not save annotation: {error}").into());
                    }
                }
                cx.notify();
            });
            drop(pending);
        })
        .detach();
        cx.notify();
    }

    pub(super) fn annotation_card(&self, view: &Entity<Annotation>, cx: &Context<Self>) -> Div {
        let undo = view.clone();
        let active = !view.read(cx).saving;
        column()
            .gap_2()
            .m_2()
            .p_2()
            .rounded_lg()
            .border_1()
            .border_color(rgb(LINE))
            .child(
                row()
                    .justify_between()
                    .border_b_1()
                    .border_color(rgb(LINE))
                    .pb_1()
                    .child(label("Annotate image").font_weight(FontWeight::SEMIBOLD))
                    .child(label("Draw to mark up this attachment").text_color(rgb(MUTED))),
            )
            .child(view.clone())
            .child(
                row()
                    .gap_2()
                    .justify_end()
                    .child(
                        button("annotation-undo")
                            .child("Undo stroke")
                            .on_click(cx.listener(move |_, _, _, cx| {
                                undo.update(cx, |a, cx| {
                                    if !a.saving {
                                        a.strokes.pop();
                                        cx.notify();
                                    }
                                });
                                cx.notify();
                            })),
                    )
                    .child(
                        button("annotation-cancel")
                            .child("Cancel")
                            .when(active, |b| {
                                b.on_click(cx.listener(|c, _, w, cx| {
                                    c.annotation = None;
                                    c.focus(w, cx);
                                    if c.clipboard_ready() {
                                        cx.emit(Intent::Paste);
                                    }
                                    cx.notify();
                                }))
                            }),
                    )
                    .child(
                        button("annotation-apply")
                            .child(if active {
                                "Apply annotation"
                            } else {
                                "Saving…"
                            })
                            .when(active, |b| {
                                b.on_click(cx.listener(|c, _, _, cx| c.apply_annotation(cx)))
                            }),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{RED, Rgba, RgbaImage, draw};

    #[test]
    fn annotation_composites_onto_source_at_normalized_positions() {
        let white = Rgba([255, 255, 255, 255]);
        let mut image = RgbaImage::from_pixel(64, 32, white);
        draw(&mut image, &[vec![(0.25, 0.5), (0.75, 0.5)]]);
        assert_eq!(*image.get_pixel(16, 16), Rgba(RED));
        assert_eq!(*image.get_pixel(32, 16), Rgba(RED));
        assert_eq!(*image.get_pixel(48, 16), Rgba(RED));
        assert_eq!(*image.get_pixel(32, 19), white);
    }
}
