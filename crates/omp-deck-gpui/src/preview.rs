//! Safe embedded previews. Visible markup blocks own their work and images;
//! TSP pictures share one bounded decode across the thumbnail, hover, and viewer.
mod blob;
pub(crate) use blob::BlobPicture;
mod diagram;
mod html;
pub(crate) mod markup;
mod raster;
pub(crate) use raster::jpeg;
mod svg;

use crate::{
    Deck,
    chrome::{BLUE, GOLD, INK, LINE, MUTED, TEAL, column, ink, label, output_family, toned_button},
    image_viewer::Picture,
    live::rich_markdown::Choices,
};
use deck_core::platform::outside_image_path;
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
    Mermaid,
}

impl Format {
    pub fn parse(lang: &str) -> Option<Self> {
        if lang.eq_ignore_ascii_case("svg") {
            Some(Self::Svg)
        } else if lang.eq_ignore_ascii_case("html") || lang.eq_ignore_ascii_case("htm") {
            Some(Self::Html)
        } else if lang.eq_ignore_ascii_case("mermaid") || lang.eq_ignore_ascii_case("mmd") {
            Some(Self::Mermaid)
        } else {
            None
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Svg => "SVG",
            Self::Html => "HTML",
            Self::Mermaid => "Diagram",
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

enum Content {
    Inline(Result<Picture, &'static str>),
    Outside(Arc<Path>),
}

struct Preview {
    alt: SharedString,
    content: Content,
    /// Drawn no wider than this.
    width: Option<f32>,
}

fn image(src: &str, alt: SharedString, palette: Palette, root: Option<&Path>) -> Preview {
    let content = if let Some(data) = src.strip_prefix("data:image/svg+xml") {
        Content::Inline(raster::svg_data(data).and_then(|svg| drawing(&svg, palette)))
    } else if let Some(path) = root
        .filter(|_| src.len() <= raster::MAX_PATH)
        .and_then(|root| outside_image_path(root, src))
    {
        Content::Outside(path.into())
    } else {
        Content::Inline(raster::load(src, root).map(Picture::Decoded))
    };
    Preview {
        alt,
        content,
        width: None,
    }
}

impl Input {
    fn render(&self, palette: Palette, root: Option<&Path>) -> Result<Vec<Preview>, &'static str> {
        let plain = |picture| Preview {
            alt: SharedString::default(),
            content: Content::Inline(Ok(picture)),
            width: None,
        };
        match self {
            Self::Markup(Format::Mermaid, source) => {
                let diagram = diagram::to_svg(source, palette)?;
                Ok(vec![Preview {
                    width: Some(diagram.width),
                    ..plain(drawing(&diagram.svg, palette)?)
                }])
            }
            Self::Markup(Format::Svg, source) => Ok(vec![plain(drawing(source, palette)?)]),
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
                // Do not resolve image paths unless the containing HTML passed the static validator.
                let svg = html::to_svg(source, palette)?;
                let mut previews = vec![plain(drawing(&svg, palette)?)];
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
    pub choices: Choices,
    pub block: usize,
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
                match &preview.content {
                    Content::Inline(Ok(Picture::Encoded(image))) => {
                        Arc::clone(image).release_asset(cx);
                    }
                    Content::Inline(Ok(Picture::Decoded(image))) => {
                        cx.drop_image(image.clone(), None);
                    }
                    _ => {}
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
                        if let Content::Inline(Ok(Picture::Encoded(image))) = &preview.content {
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

// Only instantiated for approved images. Decoded images and jobs stay with the
// visible element; the message's Choices holds only the approved path.
struct OutsideState {
    path: Arc<Path>,
    _task: Task<()>,
    result: Option<Result<Arc<RenderImage>, &'static str>>,
}

impl OutsideState {
    fn start(path: Arc<Path>, cx: &mut Context<Self>) -> Self {
        let work = path.clone();
        let task = cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { raster::load_outside(&work) })
                .await;
            let _ = this.update(cx, |state, cx| {
                state.result = Some(result);
                cx.notify();
            });
        });
        Self {
            path,
            _task: task,
            result: None,
        }
    }

    fn release(&mut self, cx: &mut App) {
        if let Some(Ok(image)) = self.result.take() {
            cx.drop_image(image, None);
        }
    }
}

fn outside_warning(
    id: String,
    path: &Path,
    show: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Div {
    column()
        .w_full()
        .min_w_0()
        .items_start()
        .gap_1()
        .p_2()
        .child(label("Image is outside this project").text_color(ink(GOLD)))
        .child(
            label(path.display().to_string())
                .font_family(output_family())
                .whitespace_normal()
                .max_w_full(),
        )
        .child(
            toned_button(id, GOLD)
                .map(crate::chrome::compact)
                .role(Role::Button)
                .tab_index(0)
                .focus_visible(|style| style.border_color(ink(BLUE)))
                .child(label("Show image"))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(show),
        )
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
        let Self {
            id,
            input,
            root,
            choices,
            block,
        } = self;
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
        let mut panel = column().w_full();
        for (index, preview) in previews.iter().enumerate() {
            let picture = match &preview.content {
                Content::Inline(Ok(picture)) => picture.clone(),
                Content::Inline(Err(reason)) => {
                    panel = panel.child(unavailable(reason, &preview.alt));
                    continue;
                }
                Content::Outside(path) => {
                    let slot = (block, index);
                    if !choices.allows_image(slot, path) {
                        let (choices, approved, state) =
                            (choices.clone(), path.clone(), state.clone());
                        panel = panel.child(outside_warning(
                            format!("show-{id}-{index}"),
                            path,
                            move |_, _, cx| {
                                cx.stop_propagation();
                                choices.allow_image(slot, approved.clone());
                                state.update(cx, |_, cx| cx.notify());
                            },
                        ));
                        continue;
                    }
                    let outside =
                        window.use_keyed_state(format!("outside-{id}-{index}"), cx, |_, cx| {
                            cx.on_release(OutsideState::release).detach();
                            OutsideState::start(path.clone(), cx)
                        });
                    if outside.read(cx).path != *path {
                        outside.update(cx, |old, cx| {
                            old.release(cx);
                            *old = OutsideState::start(path.clone(), cx);
                        });
                    }
                    match &outside.read(cx).result {
                        Some(Ok(image)) => Picture::Decoded(image.clone()),
                        Some(Err(reason)) => {
                            panel = panel.child(unavailable(reason, &preview.alt));
                            continue;
                        }
                        None => {
                            panel = panel.child(label("Loading image…").p_3());
                            continue;
                        }
                    }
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
            let width = preview
                .width
                .map_or(width, |natural| width.min(px(natural)));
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

#[cfg(test)]
mod tests {
    use super::{Content, Format, Input, Palette, Picture, Preview};

    #[test]
    fn relative_outside_images_are_deferred_in_markdown_and_html() {
        let dir = tempfile::Builder::new()
            .prefix("ompdeck-")
            .tempdir()
            .unwrap();
        let root = dir.path().join("project");
        let expected = dir.path().join("outside image.png");
        let src = "%2e%2e/outside%20image.png";
        for input in [
            Input::ImageLink {
                src: src.into(),
                alt: "Diagram".into(),
            },
            Input::ImageTag(format!("<img src='{src}' alt='Diagram' width='480'>").into()),
        ] {
            // Neither the project directory nor the outside file needs to exist to ask.
            let previews = input.render(Palette::current(), Some(&root)).unwrap();
            assert!(matches!(
                &previews[0].content,
                Content::Outside(path) if path.as_ref() == expected.as_path()
            ));
            assert_eq!(previews[0].alt.as_ref(), "Diagram");
        }
    }

    #[test]
    fn outside_images_do_not_replace_other_html_preview_content() {
        let dir = tempfile::Builder::new()
            .prefix("ompdeck-")
            .tempdir()
            .unwrap();
        let root = dir.path().join("project");
        let src = "<p>Before<img src='../one.png'>between<img src='../two.jpg'>\
                   <img src='https://example.test/remote.png'>after</p>";
        let previews = Input::Markup(Format::Html, src.into())
            .render(Palette::current(), Some(&root))
            .unwrap();
        assert!(matches!(
            previews.as_slice(),
            [
                Preview { content: Content::Inline(Ok(Picture::Encoded(_))), .. },
                Preview { content: Content::Outside(one), .. },
                Preview { content: Content::Outside(two), .. },
                Preview { content: Content::Inline(Err("Remote images are not loaded")), .. },
            ] if one.as_ref() == dir.path().join("one.png").as_path()
                && two.as_ref() == dir.path().join("two.jpg").as_path()
        ));
    }
}
