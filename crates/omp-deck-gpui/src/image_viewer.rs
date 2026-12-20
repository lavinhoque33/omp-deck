//! One viewer for chat images, composer attachments and rasterized drawings.
use crate::{
    Deck,
    chrome::{INK, LINE, MUTED, PANEL, chosen, icon, ink, label, raised_button, row},
};
use gpui::{prelude::*, *};
use std::sync::Arc;

const STEP: f32 = 1.25;

#[derive(Clone)]
pub(crate) enum Picture {
    Encoded(Arc<Image>),
    Decoded(Arc<RenderImage>),
}

impl Picture {
    pub(crate) fn render_image(
        &self,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Arc<RenderImage>> {
        match self {
            Self::Encoded(image) => image.clone().use_render_image(window, cx),
            Self::Decoded(image) => Some(image.clone()),
        }
    }
}

enum ViewerImage {
    Picture(Picture),
    Blob(crate::preview::BlobPicture),
}

pub(super) struct Viewer {
    image: ViewerImage,
    view: View,
    drag: Option<Drag>,
}

impl From<Arc<Image>> for Viewer {
    fn from(image: Arc<Image>) -> Self {
        Picture::Encoded(image).into()
    }
}

impl From<crate::preview::BlobPicture> for Viewer {
    fn from(image: crate::preview::BlobPicture) -> Self {
        Self {
            image: ViewerImage::Blob(image),
            view: View::default(),
            drag: None,
        }
    }
}

impl From<Picture> for Viewer {
    fn from(image: Picture) -> Self {
        Self {
            image: ViewerImage::Picture(image),
            view: View::default(),
            drag: None,
        }
    }
}

struct Drag {
    last: Point<Pixels>,
    moved: bool,
}

#[derive(Default)]
struct View {
    // Geometry is logical; magnification is in physical pixels per source pixel.
    // None means follow the viewport, even after moving to another display.
    zoom: Option<f32>,
    pan: Point<Pixels>,
    frame: Size<Pixels>,
    native: Size<Pixels>,
}

impl View {
    fn resize(&mut self, frame: Size<Pixels>, image: Size<DevicePixels>, scale: f32) {
        self.frame = frame;
        self.native = image.map(|n| px(n.0 as f32 / scale));
        self.constrain();
    }

    fn fit(&self) -> f32 {
        (self.frame.width / self.native.width).min(self.frame.height / self.native.height)
    }

    fn factor(&self) -> f32 {
        self.zoom.unwrap_or_else(|| self.fit())
    }

    fn extent(&self) -> Size<Pixels> {
        self.native.map(|n| n * self.factor())
    }

    fn constrain(&mut self) {
        let size = self.extent();
        let limit = |delta: Pixels| (delta * 0.5).max(px(0.));
        let x = limit(size.width - self.frame.width);
        let y = limit(size.height - self.frame.height);
        self.pan.x = self.pan.x.clamp(-x, x);
        self.pan.y = self.pan.y.clamp(-y, y);
    }

    fn shift(&mut self, delta: Point<Pixels>) {
        self.pan += delta;
        self.constrain();
    }

    // Anchor is relative to the viewport center. Keep the source point beneath
    // the cursor fixed unless doing so would expose space past an image edge.
    fn magnify(&mut self, by: f32, anchor: Point<Pixels>) {
        let old = self.factor();
        let next = (old * by).clamp(self.fit().min(0.05), self.fit().max(16.));
        self.zoom = Some(next);
        self.pan = anchor - (anchor - self.pan).map(|n| n * (next / old));
        self.constrain();
    }

    fn command(&mut self, key: &str) -> bool {
        match key {
            "0" | "1" => {
                self.zoom = (key == "1").then_some(1.);
                self.pan = Point::default();
            }
            "+" | "=" => self.magnify(STEP, Point::default()),
            "-" => self.magnify(1. / STEP, Point::default()),
            "left" => self.shift(point(px(64.), px(0.))),
            "right" => self.shift(point(px(-64.), px(0.))),
            "up" => self.shift(point(px(0.), px(64.))),
            "down" => self.shift(point(px(0.), px(-64.))),
            _ => return false,
        }
        true
    }
}

impl Viewer {
    pub(super) fn key(&mut self, key: &str) -> bool {
        self.view.native.width > px(0.) && self.view.command(key)
    }

    fn gesture(deck: &mut Deck, by: f32, anchor: Point<Pixels>, cx: &mut Context<Deck>) {
        cx.stop_propagation();
        if let Some(viewer) = &mut deck.live.zoom
            && by != 1.
        {
            viewer.drag = None;
            viewer.view.magnify(by, anchor);
            cx.notify();
        }
    }

    pub(super) fn render(&mut self, window: &mut Window, cx: &mut Context<Deck>) -> Div {
        let viewport = window.viewport_size();
        let rem = window.rem_size();
        let bar = rem * 3.;
        let margin = rem;
        let frame = size(
            (viewport.width - margin * 2.).max(px(1.)),
            (viewport.height - bar - margin * 2.).max(px(1.)),
        );
        let center = point(viewport.width * 0.5, (viewport.height + bar) * 0.5);
        let mut overlay = div()
            .absolute()
            .inset_0()
            .occlude()
            .overflow_hidden()
            .bg(ink(PANEL).alpha(0.96));
        let mut toolbar = row()
            .w_full()
            .h(bar)
            .px_3()
            .bg(ink(0x142238))
            .border_b_1()
            .border_color(ink(LINE));
        let mut stage = div()
            .absolute()
            .top(bar)
            .bottom_0()
            .left_0()
            .right_0()
            .overflow_hidden();
        let decoded = match &self.image {
            ViewerImage::Picture(image) => image.render_image(window, cx),
            ViewerImage::Blob(image) => image.render_image(window, cx),
        };
        if let Some(decoded) = decoded {
            let pixels = decoded.size(0);
            self.view.resize(frame, pixels, window.scale_factor());
            let view = &self.view;
            let extent = view.extent();
            let origin = center + view.pan - point(extent.width * 0.5, extent.height * 0.5);
            let snap = |n: Pixels| (n * window.scale_factor()).round() / window.scale_factor();
            let action =
                |id: &'static str, title: &'static str, key: &'static str, active: bool| {
                    raised_button(id)
                        .flex_none()
                        .when(active, |b| b.map(chosen))
                        .child(title)
                        .on_click(cx.listener(move |d, _, _, cx| {
                            cx.stop_propagation();
                            if let Some(viewer) = &mut d.live.zoom {
                                viewer.key(key);
                                cx.notify();
                            }
                        }))
                };
            toolbar = toolbar
                .when(viewport.width > rem * 43., |t| {
                    t.child(label(format!("{} × {}", pixels.width.0, pixels.height.0)))
                })
                .child(div().flex_1())
                .child(action("image-minus", "−", "-", false))
                .child(
                    div()
                        .w(rems(4.))
                        .text_center()
                        .text_color(ink(INK))
                        .child(format!("{:.0}%", view.factor() * 100.)),
                )
                .child(action("image-plus", "+", "+", false))
                .child(action("image-fit", "Fit", "0", view.zoom.is_none()))
                .child(action(
                    "image-actual",
                    "Actual size",
                    "1",
                    view.zoom == Some(1.),
                ))
                .child(div().flex_1())
                .when(viewport.width > rem * 63., |t| {
                    t.child(label("Scroll to zoom · Drag to pan").text_color(ink(MUTED)))
                });
            // A definite box keeps GPUI from sizing the layout to the intrinsic
            // image. Mask only this box, so no control obscures the image.
            stage = stage
                .child(
                    div()
                        .absolute()
                        .left(margin)
                        .top(margin)
                        .w(frame.width)
                        .h(frame.height)
                        .overflow_hidden()
                        .child(
                            img(decoded)
                                .absolute()
                                .left(snap(origin.x) - margin)
                                .top(snap(origin.y) - bar - margin)
                                .w(extent.width)
                                .h(extent.height)
                                .object_fit(ObjectFit::Contain),
                        ),
                )
                .when(
                    extent.width > frame.width || extent.height > frame.height,
                    |s| {
                        s.cursor(if self.drag.is_some() {
                            CursorStyle::ClosedHand
                        } else {
                            CursorStyle::OpenHand
                        })
                    },
                )
                .on_scroll(cx.listener(move |d, e: &ScrollEvent, _, cx| {
                    // A typical wheel notch scrolls three lines, not three zoom steps.
                    let steps = (e.delta.pixel_delta(px(16.)).y / px(48.)).clamp(-4., 4.);
                    Self::gesture(d, STEP.powf(steps), e.position - center, cx);
                }))
                .on_pinch(cx.listener(move |d, e: &PinchEvent, _, cx| {
                    Self::gesture(d, 1. + e.delta, e.position - center, cx)
                }));
        } else if let Some(source) = match &self.image {
            ViewerImage::Picture(Picture::Encoded(image)) => Some(image.clone().into()),
            ViewerImage::Blob(image) => Some(image.source()),
            ViewerImage::Picture(Picture::Decoded(_)) => None,
        } {
            toolbar = toolbar.child(label("Image preview")).child(div().flex_1());
            stage = stage.flex().items_center().justify_center().child(
                img(source)
                    .with_loading(|| label("Loading image…").into_any_element())
                    .with_fallback(|| label("Could not decode image").into_any_element()),
            );
        }
        toolbar = toolbar.child(
            crate::chrome::danger_button("image-close")
                .child(icon("\u{e1b2}"))
                .tooltip(crate::inventory::tip("Close preview · Esc"))
                .on_click(cx.listener(|d, _, _, cx| {
                    d.live.zoom = None;
                    cx.stop_propagation();
                    cx.notify();
                })),
        );
        stage = stage.on_mouse_down(
            MouseButton::Left,
            cx.listener(|d, e: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                if let Some(viewer) = &mut d.live.zoom {
                    viewer.drag = Some(Drag {
                        last: e.position,
                        moved: false,
                    });
                    cx.notify();
                }
            }),
        );
        overlay = overlay.on_mouse_move(cx.listener(|d, e: &MouseMoveEvent, _, cx| {
            let Some(viewer) = &mut d.live.zoom else {
                return;
            };
            let Some(drag) = &mut viewer.drag else { return };
            if e.pressed_button != Some(MouseButton::Left) {
                viewer.drag = None;
            } else {
                let delta = e.position - drag.last;
                if !drag.moved && delta.magnitude() < 4. {
                    return;
                }
                drag.moved = true;
                drag.last = e.position;
                viewer.view.shift(delta);
            }
            cx.notify();
        }));
        overlay
            .child(toolbar)
            .child(stage)
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|d, e: &MouseUpEvent, _, cx| {
                    if let Some(drag) = d.live.zoom.as_mut().and_then(|v| v.drag.take()) {
                        if !drag.moved && (e.position - drag.last).magnitude() < 4. {
                            d.live.zoom = None;
                        }
                        cx.stop_propagation();
                        cx.notify();
                    }
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|d, _, _, cx| {
                    if let Some(viewer) = &mut d.live.zoom
                        && viewer.drag.take().is_some()
                    {
                        cx.notify();
                    }
                }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::View;
    use gpui::{DevicePixels, Point, point, px, size};

    #[test]
    fn actual_size_tracks_physical_pixels_and_fit_tracks_resize() {
        let mut view = View::default();
        let image = size(DevicePixels(1600), DevicePixels(800));
        view.resize(size(px(600.), px(400.)), image, 2.);
        assert_eq!(view.extent(), size(px(600.), px(300.)));
        view.command("1");
        assert_eq!(view.extent(), size(px(800.), px(400.)));
        view.resize(size(px(900.), px(300.)), image, 1.25);
        assert_eq!(view.extent(), size(px(1280.), px(640.)));
        view.command("0");
        assert_eq!(view.extent(), size(px(600.), px(300.)));
    }

    #[test]
    fn anchored_zoom_clamps_pan_and_recenter_on_fit() {
        let mut view = View::default();
        view.resize(
            size(px(400.), px(400.)),
            size(DevicePixels(400), DevicePixels(800)),
            1.,
        );
        view.magnify(2., point(px(20.), px(60.)));
        assert_eq!(view.pan, point(px(0.), px(-60.)));
        view.shift(point(px(200.), px(500.)));
        assert_eq!(view.pan, point(px(0.), px(200.)));
        view.shift(point(px(-500.), px(-700.)));
        assert_eq!(view.pan, point(px(0.), px(-200.)));
        view.command("0");
        assert_eq!(view.pan, Point::default());
        assert_eq!(view.extent(), size(px(200.), px(400.)));
    }
}
