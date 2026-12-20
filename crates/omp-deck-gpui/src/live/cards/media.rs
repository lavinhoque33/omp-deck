use super::*;

pub(super) const THINK_LINE: f32 = 20.;
const TAIL: f32 = 6. * THINK_LINE;
pub(super) const THINK_CONTROL: f32 = 20.;

/// The body participates in normal layout, at its full height. Only the wrapper
/// is capped; shifting and masking the body at prepaint keeps its real text
/// layouts, links, and selection positions instead of re-creating its text.
pub(super) struct ThinkingTail {
    pub body: AnyElement,
    pub control: AnyElement,
    pub expanded: bool,
    pub background: Rgba,
}

fn tail_height(content: f32, frame: f32) -> Option<f32> {
    (content > TAIL + THINK_LINE / 2.).then(|| (frame - THINK_CONTROL).clamp(0., TAIL))
}

impl Element for ThinkingTail {
    type RequestLayoutState = LayoutId;
    type PrepaintState = (Option<Bounds<Pixels>>, bool);

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, LayoutId) {
        let body = self.body.request_layout(window, cx);
        let mut style = Style {
            display: Display::Flex,
            flex_direction: FlexDirection::Column,
            ..Default::default()
        };
        if self.expanded {
            style.padding.bottom = px(THINK_CONTROL).into();
        } else {
            style.max_size.height = px(TAIL + THINK_CONTROL).into();
        }
        (window.request_layout(style, [body], cx), body)
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        body: &mut LayoutId,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let content = window.layout_bounds(*body).size.height;
        let tail = tail_height(content.into(), bounds.size.height.into());
        let clip = tail.filter(|_| !self.expanded).map(|height| Bounds {
            origin: bounds.origin,
            size: size(bounds.size.width, px(height)),
        });
        if let Some(clip) = clip {
            window.with_content_mask(Some(ContentMask { bounds: clip }), |window| {
                window.with_element_offset(point(px(0.), clip.size.height - content), |window| {
                    self.body.prepaint(window, cx);
                });
            });
        } else {
            self.body.prepaint(window, cx);
        }
        if tail.is_some() {
            let y = clip.map_or(content, |b| b.size.height);
            self.control.prepaint_as_root(
                bounds.origin + point(px(0.), y),
                size(
                    AvailableSpace::Definite(bounds.size.width),
                    AvailableSpace::MinContent,
                ),
                window,
                cx,
            );
        }
        (clip, tail.is_some())
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut LayoutId,
        (clip, control): &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        window.with_content_mask(clip.map(|bounds| ContentMask { bounds }), |window| {
            self.body.paint(window, cx);
            if let Some(clip) = clip {
                let fade = Bounds {
                    size: size(clip.size.width, px(THINK_LINE)),
                    ..*clip
                };
                window.paint_quad(fill(
                    fade,
                    linear_gradient(
                        180.,
                        linear_color_stop(self.background, 0.),
                        linear_color_stop(wash(self.background, 0.), 1.),
                    ),
                ));
            }
        });
        if *control {
            self.control.paint(window, cx);
        }
    }
}

fn positive(value: f64) -> Option<f32> {
    let x = value as f32;
    (x.is_finite() && x > 0.).then_some(x)
}

fn image_length(value: Option<&Value>, suffix: &str, unit: f32) -> Option<f32> {
    let value = value?;
    if let Some(number) = value.as_f64() {
        return positive(number);
    }
    let text = value.as_str()?;
    let (number, scale) = if let Some(number) = text.strip_suffix("px") {
        (number, 1.)
    } else {
        (text.strip_suffix(suffix)?, unit)
    };
    positive(number.trim().parse::<f64>().ok()? * f64::from(scale))
}

fn limits(max: Option<&Value>) -> (f32, f32) {
    let w = image_length(max.and_then(|v| v.get("w")), "ch", 7.5)
        .or_else(|| max.and_then(Value::as_f64).and_then(positive))
        .unwrap_or(480.);
    let h = image_length(max.and_then(|v| v.get("h")), "lines", 19.).unwrap_or(20. * 19.);
    (w, h)
}

fn fit((w, h): (f32, f32), (max_w, max_h): (f32, f32)) -> (f32, f32) {
    let scale = 1_f32.min(max_w / w).min(max_h / h);
    (w * scale, h * scale)
}

fn blob_dimensions(snap: &Snap, id: &str) -> Option<(f32, f32)> {
    // Unknown original dimensions are uncommon. Read the in-memory header only;
    // do not decode pixels here or issue a second blob request.
    let bytes = snap.blob(id)?.bytes.as_ref();
    let format = image::guess_format(bytes).ok()?;
    let (w, h) = image::ImageReader::with_format(std::io::Cursor::new(bytes), format)
        .into_dimensions()
        .ok()?;
    Some((positive(f64::from(w))?, positive(f64::from(h))?))
}

pub(crate) fn image_size(snap: &Snap, n: &SNode, fallback: (f32, f32)) -> (f32, f32) {
    let max = n.get("max").map_or(fallback, |max| limits(Some(max)));
    let original = n
        .num("w")
        .and_then(positive)
        .zip(n.num("h").and_then(positive))
        .or_else(|| n.str("blob").and_then(|id| blob_dimensions(snap, id)));
    fit(original.unwrap_or(max), max)
}

struct HoverPicture {
    image: crate::preview::BlobPicture,
    dims: Option<(f32, f32)>,
    caption: SharedString,
}

impl Render for HoverPicture {
    fn render(&mut self, w: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let viewport = w.viewport_size();
        let bounds = (
            (f32::from(viewport.width) * 0.62).min(640.),
            (f32::from(viewport.height) * 0.65).min(540.),
        );
        let (width, height) = fit(self.dims.unwrap_or(bounds), bounds);
        panel()
            .max_w(px(bounds.0) + w.rem_size())
            .shadow_lg()
            .p_2()
            .gap_1()
            .child(
                img(self.image.source())
                    .w(px(width))
                    .h(px(height))
                    .object_fit(ObjectFit::Contain),
            )
            .child(label(self.caption.clone()).truncate())
    }
}

impl Conversation {
    pub(crate) fn image_hover(
        &self,
        snap: &Snap,
        n: &SNode,
    ) -> Option<impl Fn(&mut Window, &mut App) -> AnyView + 'static + use<>> {
        let root = n.get("hovercard")?;
        let children = root
            .get("c")
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice);
        let find = |kind| {
            std::iter::once(root).chain(children).find_map(|node| {
                (node.get("k").and_then(Value::as_str) == Some(kind))
                    .then(|| node.get("p"))
                    .flatten()
            })
        };
        let props = find("image")?;
        let id = props.get("blob")?.as_str()?;
        let image = self.surface_image(snap, id)?;
        let caption: SharedString = find("text")
            .and_then(|p| p.get("text"))
            .or_else(|| props.get("alt"))
            .and_then(Value::as_str)
            .unwrap_or("Image")
            .to_owned()
            .into();
        let dims = props
            .get("w")
            .and_then(Value::as_f64)
            .and_then(positive)
            .zip(props.get("h").and_then(Value::as_f64).and_then(positive))
            .or_else(|| blob_dimensions(snap, id));
        Some(move |_: &mut Window, cx: &mut App| {
            cx.new(|_| HoverPicture {
                image: image.clone(),
                dims,
                caption: caption.clone(),
            })
            .into()
        })
    }

    pub(super) fn inline_image(&self, n: &SNode, p: &Pass) -> AnyElement {
        let blob = n.str("blob");
        let alt = n
            .str("alt")
            .filter(|alt| !alt.trim().is_empty())
            .unwrap_or("Image");
        let fallback = if n.role() == "omp.reads.image" {
            (240., 150.)
        } else {
            limits(None)
        };
        let (w, h) = image_size(&self.snap, n, fallback);
        let ready = blob.and_then(|id| self.surface_image(&self.snap, id));
        let mut frame = div()
            .id(("inline-image", n.ord as usize))
            .relative()
            .min_w_0()
            .self_start()
            .w(px(w))
            .max_w_full()
            .aspect_ratio(w / h)
            .overflow_hidden()
            .rounded_lg()
            .border_1()
            .border_color(rgb(LINE))
            .bg(rgb(PANEL));
        frame = if let Some(preview) = self.image_hover(&self.snap, n) {
            frame.tooltip(preview)
        } else {
            frame.tooltip(crate::inventory::tip(alt))
        };
        let Some(image) = ready else {
            return frame
                .child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .px_2()
                        .child(label(alt.to_owned()).truncate()),
                )
                .into_any_element();
        };
        let fallback: SharedString = alt.to_owned().into();
        frame = frame.child(
            img(image.source())
                .with_fallback(move || label(fallback.clone()).truncate().into_any_element())
                .absolute()
                .inset_0()
                .size_full()
                .object_fit(ObjectFit::Contain),
        );
        if let Some(uid) = p.uid {
            let target = p.deck.downgrade();
            let (reset, id, generation) = (self.snap.resets, n.id.clone(), n.gen_);
            frame = frame
                .cursor(CursorStyle::PointingHand)
                .hover(|s| s.border_color(rgb(crate::chrome::HOVER_LINE)))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    let _ = target.update(cx, |d, cx| {
                        if d.desktop.active() == Some(uid)
                            && d.live.snap.resets == reset
                            && d.live
                                .snap
                                .get(&id)
                                .is_some_and(|n| n.gen_ == generation && !n.hidden())
                        {
                            d.live.zoom = Some(image.clone().into());
                            cx.notify();
                        }
                    });
                });
        }
        frame.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::prelude::v1::test;

    #[test]
    fn wrapping_can_push_thinking_past_six_visual_lines() {
        assert_eq!(tail_height(6. * THINK_LINE, 6. * THINK_LINE), None);
        assert_eq!(
            tail_height(12. * THINK_LINE, TAIL + THINK_CONTROL),
            Some(TAIL)
        );
    }

    #[test]
    fn images_scale_down_on_either_axis_never_up() {
        let max = limits(Some(&json!({"w":"40ch", "h":"10lines"})));
        assert_eq!(max, (300., 190.));
        assert_eq!(fit((120., 50.), max), (120., 50.));
        assert_eq!(fit((600., 240.), max), (300., 120.));
        assert_eq!(fit((120., 380.), max), (60., 190.));
    }
}
