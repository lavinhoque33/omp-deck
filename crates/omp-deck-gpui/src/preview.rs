//! Static previews only. Visible rows own their work and images, rather than
//! retaining a conversation-long cache of decoded media.
mod html;
pub(crate) mod markup;
mod raster;
mod svg;

use crate::{
    Deck,
    chrome::{BLUE, GOLD, INK, LINE, MUTED, TEAL, ink, label},
    image_viewer::Picture,
};
use gpui::{prelude::*, *};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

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

    pub fn title(self) -> &'static str {
        match self {
            Self::Svg => "SVG",
            Self::Html => "HTML",
        }
    }
}

fn drawing(svg: &str, palette: Palette) -> Result<Picture, &'static str> {
    svg::render(svg, palette)
        .map(|bytes| Picture::Encoded(Arc::new(Image::from_bytes(ImageFormat::Png, bytes))))
}

pub(crate) const MAX_SOURCE: usize = 128 * 1024;

#[derive(Clone, PartialEq, Eq)]
pub(crate) enum Input {
    Markup(Format, SharedString),
    ImageTag(SharedString),
    ImageLink {
        src: SharedString,
        alt: SharedString,
    },
}

struct Preview {
    alt: SharedString,
    picture: Result<Picture, &'static str>,
}

fn image(src: &str, alt: SharedString, palette: Palette, root: Option<&Path>) -> Preview {
    let picture = if let Some(data) = src.strip_prefix("data:image/svg+xml") {
        raster::svg_data(data).and_then(|svg| drawing(&svg, palette))
    } else {
        raster::load(src, root).map(Picture::Decoded)
    };
    Preview { alt, picture }
}

impl Input {
    fn render(&self, palette: Palette, root: Option<&Path>) -> Result<Vec<Preview>, &'static str> {
        let plain = |picture| Preview {
            alt: SharedString::default(),
            picture,
        };
        match self {
            Self::Markup(Format::Svg, source) => Ok(vec![plain(Ok(drawing(source, palette)?))]),
            Self::Markup(Format::Html, source) => {
                let mut refs = Vec::new();
                let mut clean = String::new();
                let mut from = 0;
                for range in markup::images(source) {
                    if refs.len() == 4 {
                        return Err("HTML preview contains too many images");
                    }
                    let Some((src, alt)) = raster::html_img(&source[range.clone()]) else {
                        continue;
                    };
                    clean.push_str(&source[from..range.start]);
                    clean.push_str("<span>");
                    if alt.is_empty() {
                        clean.push_str("Image");
                    } else {
                        for c in alt.chars() {
                            match c {
                                '&' => clean.push_str("&amp;"),
                                '<' => clean.push_str("&lt;"),
                                '>' => clean.push_str("&gt;"),
                                c => clean.push(c),
                            }
                        }
                    }
                    clean.push_str("</span>");
                    from = range.end;
                    refs.push((src, alt));
                }
                let source = if from == 0 {
                    source.as_ref()
                } else {
                    clean.push_str(&source[from..]);
                    clean.as_str()
                };
                // Do not resolve any project path unless the containing HTML passed the static validator.
                let svg = html::to_svg(source, palette)?;
                let mut previews = vec![plain(Ok(drawing(&svg, palette)?))];
                previews.extend(
                    refs.into_iter()
                        .map(|(src, alt)| image(&src, alt, palette, root)),
                );
                Ok(previews)
            }
            Self::ImageTag(source) => {
                let (src, alt) = raster::html_img(source).ok_or("Invalid image tag")?;
                Ok(vec![image(&src, alt, palette, root)])
            }
            Self::ImageLink { src, alt } => Ok(vec![image(src, alt.clone(), palette, root)]),
        }
    }
}

#[derive(IntoElement)]
pub(crate) struct Drawing {
    pub id: String,
    pub input: Input,
    pub root: Option<PathBuf>,
}

struct State {
    input: Input,
    root: Option<PathBuf>,
    palette: Palette,
    _task: Task<()>,
    result: Option<Result<Arc<[Preview]>, &'static str>>,
}

impl State {
    fn release(&mut self, cx: &mut App) {
        if let Some(Ok(previews)) = self.result.take() {
            for preview in previews.iter() {
                match &preview.picture {
                    Ok(Picture::Encoded(image)) => Arc::clone(image).release_asset(cx),
                    Ok(Picture::Decoded(image)) => cx.drop_image(image.clone(), None),
                    Err(_) => {}
                }
            }
        }
    }

    fn start(
        input: Input,
        root: Option<PathBuf>,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> Self {
        let work = input.clone();
        let work_root = root.clone();
        let task = cx.spawn(async move |this, cx| {
            // Dropping the state cancels work that went offscreen, or a superseded streaming revision.
            cx.background_executor()
                .timer(Duration::from_millis(100))
                .await;
            let result = cx
                .background_executor()
                .spawn(async move {
                    work.render(palette, work_root.as_deref())
                        .map(Arc::<[Preview]>::from)
                })
                .await;
            let _ = this.update(cx, |state, cx| {
                if let Ok(previews) = &result {
                    for preview in previews.iter() {
                        if let Ok(Picture::Encoded(image)) = &preview.picture {
                            image.claim_asset(cx);
                        }
                    }
                }
                state.result = Some(result);
                cx.notify();
            });
        });
        Self {
            input,
            root,
            palette,
            _task: task,
            result: None,
        }
    }
}

fn unavailable(reason: &str, alt: &str) -> Div {
    let message = if alt.is_empty() {
        format!("Preview unavailable: {reason}")
    } else {
        format!("{alt} · {reason}")
    };
    label(message)
        .whitespace_normal()
        .p_2()
        .text_color(ink(GOLD))
}

impl RenderOnce for Drawing {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self { id, input, root } = self;
        let palette = Palette::current();
        let state = window.use_keyed_state(id.clone(), cx, |_, cx| {
            cx.on_release(State::release).detach();
            State::start(input.clone(), root.clone(), palette, cx)
        });
        let old = state.read(cx);
        if old.input != input || old.root != root || old.palette != palette {
            state.update(cx, |old, cx| {
                old.release(cx);
                *old = State::start(input, root, palette, cx);
            });
        }
        let previews = match &state.read(cx).result {
            None => return label("Rendering preview…").p_3().into_any_element(),
            Some(Err(reason)) => return unavailable(reason, "").into_any_element(),
            Some(Ok(previews)) => previews.clone(),
        };
        let mut panel = crate::chrome::column().w_full();
        for (index, preview) in previews.iter().enumerate() {
            let picture = match &preview.picture {
                Ok(picture) => picture.clone(),
                Err(reason) => {
                    panel = panel.child(unavailable(reason, &preview.alt));
                    continue;
                }
            };
            let Some(decoded) = picture.render_image(window, cx) else {
                panel = panel.child(label("Rendering preview…").p_3());
                continue;
            };
            let dims = decoded.size(0);
            let ratio = dims.width.0 as f32 / dims.height.0 as f32;
            let height = (window.viewport_size().height * 0.58).min(px(560.));
            let width = if matches!(&picture, Picture::Decoded(_)) {
                (height * ratio).min(px(dims.width.0 as f32))
            } else {
                height * ratio
            };
            let tip = if preview.alt.is_empty() {
                "Enlarge preview".into()
            } else {
                format!("Enlarge preview · {}", preview.alt)
            };
            panel = panel.child(
                div()
                    .id(format!("enlarge-{id}-{index}"))
                    .flex()
                    .justify_center()
                    .w_full()
                    .p_2()
                    .cursor_pointer()
                    .tooltip(crate::inventory::tip(&tip))
                    .child(
                        div()
                            .relative()
                            .w(width)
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
                                d.live.zoom = Some(picture.clone().into());
                                cx.notify();
                            });
                        }
                    }),
            );
        }
        panel.into_any_element()
    }
}
