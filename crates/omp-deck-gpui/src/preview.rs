//! Static drawings only. Parsing and rasterization run off the UI thread; a visible
//! fence owns its task and decoded image, not a session-long cache of every frame.
mod html;
mod svg;

use crate::{
    Deck,
    chrome::{BLUE, GOLD, INK, LINE, MUTED, TEAL, ink, label},
};
use gpui::{prelude::*, *};
use std::{sync::Arc, time::Duration};

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) struct Palette {
    pub fg: u32,
    pub muted: u32,
    pub border: u32,
    pub surface: u32,
    pub accent: u32,
    pub success: u32,
    pub warning: u32,
    pub error: u32,
    pub series: [u32; 6],
}

impl Palette {
    fn current() -> Self {
        let color = |token| u32::from(ink(token)) >> 8;
        Self {
            fg: color(INK),
            muted: color(MUTED),
            border: color(LINE),
            surface: color(0x142238),
            accent: color(BLUE),
            success: color(TEAL),
            warning: color(GOLD),
            error: color(0xff8e9e),
            series: [0xff8e9e, 0x9bd36c, BLUE, GOLD, 0x8dddeb, 0xff9cc8].map(color),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Format {
    Svg,
    Html,
}

impl Format {
    pub fn parse(lang: &str) -> Option<Self> {
        if lang.eq_ignore_ascii_case("svg") {
            Some(Self::Svg)
        } else if lang.eq_ignore_ascii_case("html") || lang.eq_ignore_ascii_case("htm") {
            Some(Self::Html)
        } else {
            None
        }
    }

    fn raster(self, source: &str, palette: Palette) -> Result<Arc<Image>, &'static str> {
        let document;
        let svg = match self {
            Self::Svg => source,
            Self::Html => {
                document = html::to_svg(source, palette)?;
                &document
            }
        };
        svg::render(svg, palette).map(|bytes| Arc::new(Image::from_bytes(ImageFormat::Png, bytes)))
    }
}

pub(crate) const MAX_SOURCE: usize = 128 * 1024;

#[derive(IntoElement)]
pub(crate) struct Drawing {
    pub id: String,
    pub format: Format,
    pub source: SharedString,
}

struct State {
    source: SharedString,
    format: Format,
    palette: Palette,
    _task: Task<()>,
    result: Option<Result<Arc<Image>, &'static str>>,
}

impl State {
    fn release(&mut self, cx: &mut App) {
        if let Some(Ok(image)) = self.result.take() {
            image.release_asset(cx);
        }
    }

    fn start(
        source: SharedString,
        format: Format,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> Self {
        let text = source.clone();
        let task = cx.spawn(async move |this, cx| {
            // A streaming fence can change every few milliseconds. Dropping the
            // task cancels obsolete work before dispatch, including on scroll-out.
            cx.background_executor()
                .timer(Duration::from_millis(100))
                .await;
            let result = cx
                .background_executor()
                .spawn(async move { format.raster(&text, palette) })
                .await;
            let _ = this.update(cx, |state, cx| {
                if let Ok(image) = &result {
                    image.claim_asset(cx);
                }
                state.result = Some(result);
                cx.notify();
            });
        });
        Self {
            source,
            format,
            palette,
            _task: task,
            result: None,
        }
    }
}

impl RenderOnce for Drawing {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self { id, source, format } = self;
        let palette = Palette::current();
        let state = window.use_keyed_state(id.clone(), cx, |_, cx| {
            cx.on_release(State::release).detach();
            State::start(source.clone(), format, palette, cx)
        });
        let old = state.read(cx);
        if old.source != source || old.format != format || old.palette != palette {
            state.update(cx, |old, cx| {
                old.release(cx);
                *old = State::start(source, format, palette, cx);
            });
        }
        let current = state.read(cx);
        let image = match &current.result {
            None => return label("Rendering preview…").p_3().into_any_element(),
            Some(Err(reason)) => {
                return crate::chrome::column()
                    .child(
                        label(format!("Preview unavailable: {reason}"))
                            .whitespace_normal()
                            .p_2()
                            .text_color(ink(GOLD)),
                    )
                    .child(
                        div()
                            .id(format!("fallback-{id}"))
                            .map(crate::scrollbar::horizontal)
                            .child(
                                div()
                                    .font_family(crate::chrome::output_family())
                                    .whitespace_nowrap()
                                    .text_size(rems(0.82))
                                    .line_height(rems(1.25))
                                    .p_2()
                                    .child(current.source.clone()),
                            ),
                    )
                    .into_any_element();
            }
            Some(Ok(image)) => image.clone(),
        };
        let Some(decoded) = image.clone().use_render_image(window, cx) else {
            return label("Rendering preview…").p_3().into_any_element();
        };
        let dims = decoded.size(0);
        let ratio = dims.width.0 as f32 / dims.height.0 as f32;
        let height = (window.viewport_size().height * 0.58).min(px(560.));
        div()
            .id(format!("enlarge-{id}"))
            .flex()
            .justify_center()
            .w_full()
            .p_2()
            .cursor_pointer()
            .tooltip(crate::inventory::tip("Enlarge preview"))
            .child(
                div()
                    .relative()
                    .w(height * ratio)
                    .max_w_full()
                    .aspect_ratio(ratio)
                    .child(
                        img(decoded)
                            .absolute()
                            .inset_0()
                            .size_full()
                            .object_fit(ObjectFit::Contain),
                    ),
            )
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                if let Some(Some(deck)) = window.root::<Deck>() {
                    deck.update(cx, |d, cx| {
                        d.live.zoom = Some(image.clone().into());
                        cx.notify();
                    });
                }
            })
            .into_any_element()
    }
}
