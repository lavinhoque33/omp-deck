//! A bounded static preview, not a browser. Only layout and paint primitives are
//! carried into the SVG; HTML attributes and stylesheets are never forwarded.

use std::borrow::Cow;
use std::cell::Cell;
use std::fmt::{self, Write as _};

use ego_tree::NodeRef;
use scraper::{ElementRef, Html, Node};
use simplecss::{
    AttributeOperator, DeclarationTokenizer, PseudoClass, Selector, SelectorTokenizer,
};

use super::{MAX_SOURCE as BYTE_LIMIT, Palette};

const HTML_NS: &str = "http://www.w3.org/1999/xhtml";
const SVG_NS: &str = "http://www.w3.org/2000/svg";
const XLINK_NS: &str = "http://www.w3.org/1999/xlink";
const XML_NS: &str = "http://www.w3.org/XML/1998/namespace";
const XMLNS_NS: &str = "http://www.w3.org/2000/xmlns/";
const SVG_SCOPE: &str = "omp-preview-svg-";
const WIDTH: f32 = 800.0;
const HEIGHT_LIMIT: f32 = 3600.0;
const LIMIT: &str = "HTML preview exceeds its layout or size limit";
const UNSAFE: &str = "HTML preview cannot load resources or run active content";
const CSS: &str = "Unsupported or invalid CSS in HTML preview";
const ELEMENT: &str = "Unsupported element or structure in HTML preview";

type Result<T, E = &'static str> = std::result::Result<T, E>;
type Dom<'a> = NodeRef<'a, Node>;

pub(super) fn to_svg(source: &str, palette: Palette) -> Result<String> {
    if source.len() > BYTE_LIMIT {
        return Err(LIMIT);
    }
    let document = Html::parse_document(source);
    let root = document.root_element();
    let mut raw_css = String::new();
    let mut remaining = 1000;
    inspect(document.tree.root(), false, 0, &mut remaining, &mut raw_css)?;
    let css = clean_css(&raw_css)?;
    let styles = Styles::parse(&css)?;
    let body = root
        .child_elements()
        .find(|el| el.value().name() == "body")
        .ok_or(ELEMENT)?;
    let html_style = styles.compute(root, Text::new(palette.fg), palette)?;
    let mut body_style = styles.compute(body, html_style.text, palette)?;
    if html_style.display == Display::Skip || body_style.display == Display::Skip {
        return Err("HTML preview has no visible content");
    }
    let background = html_style
        .background
        .map(|color| color.resolve(html_style.text.color))
        .or_else(|| {
            body_style
                .background
                .take()
                .map(|color| color.resolve(body_style.text.color))
        });
    let mut scene = Scene {
        styles,
        palette,
        draws: Vec::new(),
        visible: false,
    };
    let area = Area {
        x: 0.0,
        y: 0.0,
        w: WIDTH,
    };
    let height = scene.block(body, body_style, area)?.height;
    if (!scene.visible && background.is_none()) || height <= 0.0 {
        return Err("HTML preview has no visible content");
    }
    let height = height.ceil() as u32;
    let mut svg = Output(String::new());
    write!(svg, "<svg xmlns='{SVG_NS}' xmlns:xlink='{XLINK_NS}' width='{WIDTH}' height='{height}' viewBox='0 0 {WIDTH} {height}' font-family='sans-serif'>").map_err(|_| LIMIT)?;
    svg.rect(area, height as f32, 0.0, Paint::rgb(palette.surface))
        .map_err(|_| LIMIT)?;
    if let Some(background) = background {
        svg.rect(area, height as f32, 0.0, background)
            .map_err(|_| LIMIT)?;
    }
    for draw in scene.draws {
        draw.emit(&mut svg)?;
    }
    svg.write_str("</svg>").map_err(|_| LIMIT)?;
    Ok(svg.0)
}

fn inspect(
    node: Dom<'_>,
    in_svg: bool,
    depth: usize,
    remaining: &mut usize,
    css: &mut String,
) -> Result<()> {
    *remaining = remaining.checked_sub(1).ok_or(LIMIT)?;
    if depth > 24 {
        return Err(LIMIT);
    }
    let mut in_svg = in_svg;
    if let Some(el) = node.value().as_element() {
        let name = el.name();
        let ns: &str = el.name.ns.as_ref();
        if matches!(
            name,
            "script"
                | "iframe"
                | "frame"
                | "frameset"
                | "object"
                | "embed"
                | "link"
                | "base"
                | "img"
                | "image"
                | "audio"
                | "video"
                | "source"
                | "track"
                | "foreignObject"
                | "animate"
                | "animateMotion"
                | "animateTransform"
                | "set"
                | "form"
        ) {
            return Err(UNSAFE);
        }
        if ns == SVG_NS && (in_svg || name == "svg") {
            in_svg = true;
        } else if ns != HTML_NS || in_svg || kind(name).is_none() {
            return Err(ELEMENT);
        }
        for (attr, value) in &el.attrs {
            let name = attr.local.as_ref();
            let value: &str = value;
            if name.starts_with("on")
                || matches!(
                    name,
                    "src"
                        | "srcset"
                        | "srcdoc"
                        | "poster"
                        | "background"
                        | "action"
                        | "formaction"
                        | "ping"
                        | "http-equiv"
                )
            {
                return Err(UNSAFE);
            }
            if name == "href" {
                let value = value.trim();
                if in_svg && !value.starts_with('#') {
                    return Err(UNSAFE);
                }
                // HTML links are painted as text; their targets are not copied.
                if !in_svg
                    && !value.starts_with('#')
                    && value.contains(':')
                    && !["https:", "http:", "mailto:"].iter().any(|scheme| {
                        value
                            .get(..scheme.len())
                            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(scheme))
                    })
                {
                    return Err(UNSAFE);
                }
            }
            if in_svg {
                if name == "id" && value.starts_with(SVG_SCOPE) {
                    return Err(ELEMENT);
                }
                if matches!(
                    name,
                    "style"
                        | "fill"
                        | "stroke"
                        | "clip-path"
                        | "mask"
                        | "filter"
                        | "marker"
                        | "marker-start"
                        | "marker-mid"
                        | "marker-end"
                ) {
                    check_svg_urls(value)?;
                }
            }
        }
        if !in_svg && name == "style" {
            if el.attr("media").is_some_and(|media| media != "all")
                || el.attr("type").is_some_and(|kind| kind != "text/css")
            {
                return Err(CSS);
            }
            for child in node.children() {
                let text = child.value().as_text().ok_or(CSS)?;
                if css.len() + text.len() > 16 * 1024 {
                    return Err(LIMIT);
                }
                css.push_str(text);
            }
            css.push('\n');
        }
        if in_svg && name == "style" {
            for child in node.children() {
                check_svg_urls(child.value().as_text().ok_or(CSS)?)?;
            }
        }
        if !in_svg && let Some(inline) = el.attr("style") {
            if inline.len() > 2048 {
                return Err(LIMIT);
            }
            check_html_css(inline)?;
        }
    } else if let Some(doctype) = node.value().as_doctype()
        && (!doctype.public_id.is_empty() || !doctype.system_id.is_empty())
    {
        return Err(UNSAFE);
    } else if node.value().as_processing_instruction().is_some() {
        return Err(UNSAFE);
    }
    for child in node.children() {
        inspect(child, in_svg, depth + 1, remaining, css)?;
    }
    Ok(())
}

// The shared SVG renderer validates the entire translated XML, including its
// allowlist and local-reference graph. Reject obvious resource loads here too.
fn check_svg_urls(mut value: &str) -> Result<()> {
    if value.contains(['@', '\\']) {
        return Err(UNSAFE);
    }
    while let Some(start) = value
        .as_bytes()
        .windows(4)
        .position(|s| s.eq_ignore_ascii_case(b"url("))
    {
        let (target, rest) = value[start + 4..].split_once(')').ok_or(UNSAFE)?;
        if !target.trim().trim_matches(['\'', '"']).starts_with('#') {
            return Err(UNSAFE);
        }
        value = rest;
    }
    Ok(())
}

fn clean_css(css: &str) -> Result<Cow<'_, str>> {
    check_html_css(css)?;
    strip_css_comments(css)
}

fn check_html_css(css: &str) -> Result<()> {
    // CSS is not passed on to an interpreter. Reject imports, escaped tokens,
    // and URL functions even when the declaration would otherwise be inert.
    if css.contains(['@', '\\'])
        || css
            .as_bytes()
            .windows(4)
            .any(|s| s.eq_ignore_ascii_case(b"url("))
    {
        return Err(UNSAFE);
    }
    Ok(())
}

fn strip_css_comments(css: &str) -> Result<Cow<'_, str>> {
    if !css.contains("/*") {
        return Ok(Cow::Borrowed(css));
    }
    let mut rest = css;
    let mut clean = String::with_capacity(css.len());
    while let Some((before, comment)) = rest.split_once("/*") {
        clean.push_str(before);
        clean.push(' ');
        rest = comment.split_once("*/").ok_or(CSS)?.1;
    }
    clean.push_str(rest);
    Ok(Cow::Owned(clean))
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Display {
    Skip,
    Inline,
    Block,
    Table,
    Group,
    Row,
    Cell,
    Vector,
    Break,
    Flex,
    Grid,
}

fn kind(name: &str) -> Option<Display> {
    use Display::*;
    Some(match name {
        "head" | "meta" | "style" | "title" => Skip,
        "a" | "abbr" | "b" | "cite" | "code" | "del" | "em" | "i" | "kbd" | "label" | "mark"
        | "s" | "samp" | "small" | "span" | "strong" | "u" | "var" => Inline,
        "html" | "body" | "address" | "article" | "aside" | "blockquote" | "button" | "caption"
        | "dd" | "div" | "dl" | "dt" | "figcaption" | "figure" | "footer" | "h1" | "h2" | "h3"
        | "h4" | "h5" | "h6" | "header" | "hr" | "li" | "main" | "nav" | "ol" | "p" | "pre"
        | "section" | "summary" | "ul" => Block,
        "table" => Table,
        "thead" | "tbody" | "tfoot" => Group,
        "tr" => Row,
        "th" | "td" => Cell,
        "svg" => Vector,
        "br" => Break,
        _ => return None,
    })
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Paint {
    Color(u32, u8),
    Named(&'static str),
    Current,
}

impl Paint {
    const fn rgb(rgb: u32) -> Self {
        Self::Color(rgb, 255)
    }

    fn resolve(self, current: Self) -> Self {
        if self == Self::Current { current } else { self }
    }

    fn parse(value: &str) -> Result<Option<Self>> {
        const NAMES: &str = "\
            aliceblue antiquewhite aqua aquamarine azure beige bisque black blanchedalmond blue \
            blueviolet brown burlywood cadetblue chartreuse chocolate coral cornflowerblue cornsilk \
            crimson cyan darkblue darkcyan darkgoldenrod darkgray darkgreen darkgrey darkkhaki \
            darkmagenta darkolivegreen darkorange darkorchid darkred darksalmon darkseagreen \
            darkslateblue darkslategray darkslategrey darkturquoise darkviolet deeppink deepskyblue \
            dimgray dimgrey dodgerblue firebrick floralwhite forestgreen fuchsia gainsboro ghostwhite \
            gold goldenrod gray green greenyellow grey honeydew hotpink indianred indigo ivory \
            khaki lavender lavenderblush lawngreen lemonchiffon lightblue lightcoral lightcyan \
            lightgoldenrodyellow lightgray lightgreen lightgrey lightpink lightsalmon lightseagreen \
            lightskyblue lightslategray lightslategrey lightsteelblue lightyellow lime limegreen \
            linen magenta maroon mediumaquamarine mediumblue mediumorchid mediumpurple mediumseagreen \
            mediumslateblue mediumspringgreen mediumturquoise mediumvioletred midnightblue mintcream \
            mistyrose moccasin navajowhite navy oldlace olive olivedrab orange orangered orchid \
            palegoldenrod palegreen paleturquoise palevioletred papayawhip peachpuff peru pink plum \
            powderblue purple red rosybrown royalblue saddlebrown salmon sandybrown seagreen seashell \
            sienna silver skyblue slateblue slategray slategrey snow springgreen steelblue tan teal \
            thistle tomato turquoise violet wheat white whitesmoke yellow yellowgreen";
        let value = value.trim();
        if value.eq_ignore_ascii_case("transparent") {
            return Ok(None);
        }
        if value.eq_ignore_ascii_case("currentcolor") {
            return Ok(Some(Self::Current));
        }
        if value.eq_ignore_ascii_case("rebeccapurple") {
            return Ok(Some(Self::rgb(0x663399)));
        }
        if let Some(hex) = value.strip_prefix('#') {
            if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(CSS);
            }
            let n = u32::from_str_radix(hex, 16).map_err(|_| CSS)?;
            let (rgb, a) = match hex.len() {
                3 => (((n & 0xf00) << 8 | (n & 0xf0) << 4 | (n & 0xf)) * 17, 255),
                4 => (
                    ((n & 0xf000) << 4 | n & 0xf00 | (n & 0xf0) >> 4) * 17,
                    (n & 0xf) as u8 * 17,
                ),
                6 => (n, 255),
                8 => (n >> 8, n as u8),
                _ => return Err(CSS),
            };
            return Ok(Some(Self::Color(rgb, a)));
        }
        if let Some((name, args)) = value.split_once('(') {
            if !name.eq_ignore_ascii_case("rgb") && !name.eq_ignore_ascii_case("rgba") {
                return Err(CSS);
            }
            let mut parts = args
                .strip_suffix(')')
                .ok_or(CSS)?
                .split(|c: char| c.is_ascii_whitespace() || matches!(c, ',' | '/'))
                .filter(|s| !s.is_empty());
            let mut rgb = 0;
            for _ in 0..3 {
                rgb = rgb << 8 | u32::from(component(parts.next().ok_or(CSS)?, 255.0)?);
            }
            let alpha = parts
                .next()
                .map(|value| component(value, 1.0))
                .transpose()?
                .unwrap_or(255);
            if parts.next().is_some() {
                return Err(CSS);
            }
            return Ok(Some(Self::Color(rgb, alpha)));
        }
        NAMES
            .split_ascii_whitespace()
            .find(|n| n.eq_ignore_ascii_case(value))
            .map(|n| Some(Self::Named(n)))
            .ok_or(CSS)
    }
}

fn number(value: &str) -> Result<f32> {
    value
        .parse::<f32>()
        .ok()
        .filter(|n| n.is_finite())
        .ok_or(CSS)
}

fn component(value: &str, unit: f32) -> Result<u8> {
    let n = if let Some(n) = value.strip_suffix('%') {
        number(n)? / 100.0
    } else {
        number(value)? / unit
    };
    Ok((n.clamp(0.0, 1.0) * 255.0).round() as u8)
}

#[derive(Clone, Copy, Debug)]
enum Length {
    Px(f32),
    Em(f32),
    Percent(f32),
}

impl Length {
    fn parse(value: &str) -> Result<Self> {
        let length = if let Some(px) = value.strip_suffix("px") {
            Self::Px(number(px)?)
        } else if let Some(em) = value.strip_suffix("rem") {
            Self::Px(number(em)? * 16.0)
        } else if let Some(em) = value.strip_suffix("em") {
            Self::Em(number(em)?)
        } else if let Some(percent) = value.strip_suffix('%') {
            Self::Percent(number(percent)? / 100.0)
        } else if number(value)? == 0.0 {
            Self::Px(0.0)
        } else {
            return Err(CSS);
        };
        Ok(length)
    }

    fn px(self, font: f32, available: f32) -> f32 {
        match self {
            Self::Px(px) => px,
            Self::Em(em) => em * font,
            Self::Percent(fraction) => fraction * available,
        }
    }
}

fn lengths<T: Copy>(value: &str, parse: impl Fn(&str) -> Result<T>) -> Result<[T; 4]> {
    let mut parts = value.split_ascii_whitespace().map(parse);
    let a = parts.next().ok_or(CSS)??;
    let b = parts.next().transpose()?.unwrap_or(a);
    let c = parts.next().transpose()?.unwrap_or(a);
    let d = parts.next().transpose()?.unwrap_or(b);
    if parts.next().is_some() {
        return Err(CSS);
    }
    Ok([a, b, c, d])
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Align {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Text {
    color: Paint,
    size: f32,
    leading: f32,
    weight: u16,
    italic: bool,
    decoration: &'static str,
    family: &'static str,
    preserve: bool,
    align: Align,
}

impl Text {
    fn new(fg: u32) -> Self {
        Self {
            color: Paint::rgb(fg),
            size: 16.0,
            leading: 1.35,
            weight: 400,
            italic: false,
            decoration: "none",
            family: "sans-serif",
            preserve: false,
            align: Align::Left,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Border {
    width: Length,
    color: Option<Paint>,
    solid: bool,
}

impl Border {
    const NONE: Self = Self {
        width: Length::Px(0.0),
        color: Some(Paint::Current),
        solid: true,
    };

    fn parse(value: &str) -> Result<Self> {
        if value == "none" || value == "0" {
            return Ok(Self::NONE);
        }
        let mut border = Self {
            width: Length::Px(1.0),
            ..Self::NONE
        };
        let mut rest = value;
        while !rest.is_empty() {
            let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            let first = &rest[..end];
            let end = if first.contains('(') {
                rest.find(')').ok_or(CSS)? + 1
            } else {
                end
            };
            let part = &rest[..end];
            if part != "solid" {
                if let Ok(width) = Length::parse(part) {
                    border.width = width;
                } else {
                    border.color = Paint::parse(part)?;
                }
            }
            rest = rest[end..].trim_start();
        }
        Ok(border)
    }
}

#[derive(Clone, Copy, Debug)]
struct Style {
    display: Display,
    text: Text,
    margin: [Option<Length>; 4],
    padding: [Length; 4],
    border: [Border; 4],
    background: Option<Paint>,
    width: Option<Length>,
    max_width: Option<Length>,
    height: Option<Length>,
    min_height: Option<Length>,
    font_size: Option<Length>,
    line_height: Option<Length>,
    radius: Length,
    gap: Length,
    border_box: bool,
    column: bool,
    columns: usize,
}

impl Style {
    fn defaults(el: ElementRef<'_>, mut text: Text, palette: Palette) -> Result<Self> {
        let name = el.value().name();
        let display = kind(name).ok_or(ELEMENT)?;
        let mut margin = [Some(Length::Px(0.0)); 4];
        let mut padding = [Length::Px(0.0); 4];
        let mut border = [Border::NONE; 4];
        let mut background = None;
        let mut radius = Length::Px(0.0);
        let mut vertical_margin = |top, bottom| {
            margin[0] = Some(Length::Px(top));
            margin[2] = Some(Length::Px(bottom));
        };
        match name {
            "body" => margin = [Some(Length::Px(16.0)); 4],
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                let heading = usize::from(name.as_bytes()[1] - b'1');
                text.size = [34.0, 28.0, 23.0, 20.0, 17.0, 15.0][heading];
                text.weight = 700;
                vertical_margin(12.0, 8.0);
            }
            "b" | "strong" | "dt" => text.weight = 700,
            "address" | "cite" | "em" | "i" | "var" => text.italic = true,
            "del" | "s" => text.decoration = "line-through",
            "u" => text.decoration = "underline",
            "a" => {
                text.decoration = "underline";
                text.color = Paint::rgb(palette.accent);
            }
            "pre" | "code" | "samp" | "kbd" => {
                text.family = "monospace";
                if name == "pre" {
                    text.preserve = true;
                    padding = [Length::Px(10.0); 4];
                    border = [Border {
                        width: Length::Px(1.0),
                        color: Some(Paint::rgb(palette.border)),
                        solid: true,
                    }; 4];
                    radius = Length::Px(4.0);
                    vertical_margin(6.0, 6.0);
                }
            }
            "small" => text.size *= 0.85,
            "mark" => background = Some(Paint::rgb(palette.warning)),
            "p" | "figure" | "table" | "hr" => vertical_margin(6.0, 8.0),
            "ul" | "ol" | "dd" => {
                vertical_margin(4.0, 6.0);
                padding[3] = Length::Px(22.0);
            }
            "blockquote" => {
                vertical_margin(6.0, 8.0);
                padding[3] = Length::Px(12.0);
                border[3] = Border {
                    width: Length::Px(3.0),
                    color: Some(Paint::rgb(palette.border)),
                    solid: true,
                };
            }
            "th" | "td" => {
                padding = [
                    Length::Px(6.0),
                    Length::Px(9.0),
                    Length::Px(6.0),
                    Length::Px(9.0),
                ];
                border[2] = Border {
                    width: Length::Px(1.0),
                    color: Some(Paint::rgb(palette.border)),
                    solid: true,
                };
                if name == "th" {
                    text.weight = 700;
                }
            }
            "button" => {
                padding = [
                    Length::Px(6.0),
                    Length::Px(10.0),
                    Length::Px(6.0),
                    Length::Px(10.0),
                ];
                border = [Border {
                    width: Length::Px(1.0),
                    color: Some(Paint::rgb(palette.border)),
                    solid: true,
                }; 4];
                radius = Length::Px(4.0);
            }
            _ => {}
        }
        if el.attr("hidden").is_some() {
            return Ok(Self {
                display: Display::Skip,
                ..Self::empty(text)
            });
        }
        Ok(Self {
            display,
            text,
            margin,
            padding,
            border,
            background,
            radius,
            ..Self::empty(text)
        })
    }

    fn empty(text: Text) -> Self {
        Self {
            display: Display::Block,
            text,
            margin: [Some(Length::Px(0.0)); 4],
            padding: [Length::Px(0.0); 4],
            border: [Border::NONE; 4],
            background: None,
            width: None,
            max_width: None,
            height: None,
            min_height: None,
            font_size: None,
            line_height: None,
            radius: Length::Px(0.0),
            gap: Length::Px(0.0),
            border_box: false,
            column: false,
            columns: 1,
        }
    }

    fn apply(&mut self, name: &str, value: &str) -> Result<()> {
        let length = || Length::parse(value);
        let size = || {
            if value == "auto" {
                Ok(None)
            } else {
                length().map(Some)
            }
        };
        match name {
            "display" => {
                self.display = match value {
                    "none" => Display::Skip,
                    "inline" => Display::Inline,
                    "block" | "inline-block" => Display::Block,
                    "table" => Display::Table,
                    "flex" | "inline-flex" => Display::Flex,
                    "grid" | "inline-grid" => Display::Grid,
                    _ => return Err(CSS),
                }
            }
            "color" => {
                if let Some(color) = Paint::parse(value)? {
                    self.text.color = color.resolve(self.text.color);
                } else {
                    self.text.color = Paint::Color(0, 0);
                }
            }
            "background" | "background-color" => self.background = Paint::parse(value)?,
            "font-size" => self.font_size = Some(length()?),
            "font-family" => {
                self.text.family = if value.split(',').any(|part| {
                    matches!(
                        part.trim().trim_matches(['\'', '"']),
                        "monospace"
                            | "ui-monospace"
                            | "Consolas"
                            | "Menlo"
                            | "Courier"
                            | "Courier New"
                    )
                }) {
                    "monospace"
                } else if value.split(',').any(|part| part.trim() == "serif") {
                    "serif"
                } else {
                    "sans-serif"
                };
            }
            "font-style" => {
                self.text.italic = match value {
                    "normal" => false,
                    "italic" | "oblique" => true,
                    _ => return Err(CSS),
                }
            }
            "font-weight" => {
                self.text.weight = match value {
                    "normal" => 400,
                    "bold" | "bolder" => 700,
                    "lighter" => 300,
                    _ => value
                        .parse::<u16>()
                        .ok()
                        .filter(|n| (1..=1000).contains(n))
                        .ok_or(CSS)?,
                }
            }
            "line-height" => {
                self.line_height = if value == "normal" {
                    Some(Length::Em(1.35))
                } else if let Ok(n) = number(value) {
                    Some(Length::Em(n))
                } else {
                    Some(length()?)
                };
            }
            "text-align" => {
                self.text.align = match value {
                    "left" | "start" => Align::Left,
                    "center" => Align::Center,
                    "right" | "end" => Align::Right,
                    _ => return Err(CSS),
                }
            }
            "text-decoration" | "text-decoration-line" => {
                self.text.decoration = match value {
                    "none" => "none",
                    "underline" => "underline",
                    "line-through" => "line-through",
                    "overline" => "overline",
                    _ => return Err(CSS),
                }
            }
            "white-space" => {
                self.text.preserve = match value {
                    "normal" => false,
                    "pre" | "pre-wrap" | "break-spaces" => true,
                    _ => return Err(CSS),
                }
            }
            "width" => self.width = size()?,
            "max-width" => self.max_width = if value == "none" { None } else { size()? },
            "height" => self.height = size()?,
            "min-height" => self.min_height = size()?,
            "margin" => {
                self.margin = lengths(value, |s| {
                    if s == "auto" {
                        Ok(None)
                    } else {
                        Length::parse(s).map(Some)
                    }
                })?
            }
            "padding" => self.padding = lengths(value, Length::parse)?,
            "margin-top" | "margin-right" | "margin-bottom" | "margin-left" => {
                self.margin[side(name)?] = size()?
            }
            "padding-top" | "padding-right" | "padding-bottom" | "padding-left" => {
                self.padding[side(name)?] = length()?
            }
            "border" => self.border = [Border::parse(value)?; 4],
            "border-top" | "border-right" | "border-bottom" | "border-left" => {
                self.border[side(name)?] = Border::parse(value)?
            }
            "border-width" => {
                for (border, width) in self.border.iter_mut().zip(lengths(value, Length::parse)?) {
                    border.width = width;
                }
            }
            "border-color" => {
                if let Ok(color) = Paint::parse(value) {
                    for border in &mut self.border {
                        border.color = color;
                    }
                } else {
                    for (border, color) in self.border.iter_mut().zip(lengths(value, Paint::parse)?)
                    {
                        border.color = color;
                    }
                }
            }
            "border-style" => {
                for (border, solid) in self.border.iter_mut().zip(lengths(value, |s| match s {
                    "solid" => Ok(true),
                    "none" | "hidden" => Ok(false),
                    _ => Err(CSS),
                })?) {
                    if solid && matches!(border.width, Length::Px(0.0)) {
                        border.width = Length::Px(1.0);
                    }
                    border.solid = solid;
                }
            }
            "border-radius" => self.radius = length()?,
            "box-sizing" => {
                self.border_box = match value {
                    "content-box" => false,
                    "border-box" => true,
                    _ => return Err(CSS),
                }
            }
            "flex-direction" => {
                self.column = match value {
                    "row" => false,
                    "column" => true,
                    _ => return Err(CSS),
                }
            }
            "gap" => self.gap = length()?,
            "grid-template-columns" => {
                let repeat = value
                    .strip_prefix("repeat(")
                    .and_then(|s| s.strip_suffix(')'))
                    .and_then(|s| s.split_once(','));
                let n = if let Some((n, "1fr")) = repeat.map(|(n, f)| (n.trim(), f.trim())) {
                    n.parse::<usize>().map_err(|_| CSS)?
                } else if value.split_ascii_whitespace().all(|v| v == "1fr") {
                    value.split_ascii_whitespace().count()
                } else {
                    return Err(CSS);
                };
                if !(1..=12).contains(&n) {
                    return Err(LIMIT);
                }
                self.columns = n;
            }
            "border-collapse" if matches!(value, "collapse" | "separate") => {}
            "border-spacing" if matches!(value, "0" | "0px") => {}
            "list-style" | "list-style-type" if matches!(value, "disc" | "decimal") => {}
            _ => return Err(CSS),
        }
        Ok(())
    }
}

fn side(property: &str) -> Result<usize> {
    match property.rsplit('-').next() {
        Some("top") => Ok(0),
        Some("right") => Ok(1),
        Some("bottom") => Ok(2),
        Some("left") => Ok(3),
        _ => Err(CSS),
    }
}

struct Declaration<'a> {
    name: &'a str,
    value: &'a str,
    important: bool,
}

fn declarations(css: &str) -> Result<Vec<Declaration<'_>>> {
    css.split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|part| {
            let (name, value) = part.split_once(':').ok_or(CSS)?;
            let (value, important) = if let Some((value, bang)) = value.rsplit_once('!') {
                if !bang.trim().eq_ignore_ascii_case("important") {
                    return Err(CSS);
                }
                (value.trim(), true)
            } else {
                (value.trim(), false)
            };
            let name = name.trim();
            // The tokenizer recognizes the supported CSS value syntax. Comparing the
            // full token rejects a declaration for which it recovered only a prefix.
            let mut tokens = DeclarationTokenizer::from(part);
            if !tokens.next().is_some_and(|token| {
                token.name == name && token.value == value && token.important == important
            }) || tokens.next().is_some()
            {
                return Err(CSS);
            }
            Ok(Declaration {
                name,
                value,
                important,
            })
        })
        .collect()
}

struct Rule<'a> {
    selector: Selector<'a>,
    group: usize,
}
struct Styles<'a> {
    rules: Vec<Rule<'a>>,
    declarations: Vec<Vec<Declaration<'a>>>,
    selector_budget: Cell<usize>,
}

impl<'a> Styles<'a> {
    fn parse(mut css: &'a str) -> Result<Self> {
        let mut rules = Vec::new();
        let mut groups = Vec::new();
        while !css.trim().is_empty() {
            let (group, body) = css.split_once('{').ok_or(CSS)?;
            let (body, rest) = body.split_once('}').ok_or(CSS)?;
            let group_id = groups.len();
            groups.push(declarations(body)?);
            for selector in group.split(',').map(str::trim) {
                if rules.len() == 128 || selector.len() > 180 {
                    return Err(LIMIT);
                }
                if SelectorTokenizer::from(selector).take(20).count() >= 20 {
                    return Err(LIMIT);
                }
                let selector = Selector::parse(selector).ok_or(CSS)?;
                rules.push(Rule {
                    selector,
                    group: group_id,
                });
            }
            css = rest;
        }
        rules.sort_by_cached_key(|rule| rule.selector.specificity());
        Ok(Self {
            rules,
            declarations: groups,
            selector_budget: Cell::new(250_000),
        })
    }

    fn compute(&self, el: ElementRef<'_>, parent: Text, palette: Palette) -> Result<Style> {
        let mut style = Style::defaults(el, parent, palette)?;
        if style.display == Display::Skip {
            return Ok(style);
        }
        let element = CssElement {
            el,
            budget: &self.selector_budget,
        };
        let matching: Vec<_> = self
            .rules
            .iter()
            .filter(|rule| rule.selector.matches(&element))
            .collect();
        if self.selector_budget.get() == 0 {
            return Err(LIMIT);
        }
        let vector = style.display == Display::Vector;
        // The embedded root's own presentation attributes and declarations
        // belong to the SVG, not the HTML box surrounding it.
        let inline = if vector {
            None
        } else {
            el.attr("style").map(clean_css).transpose()?
        };
        let inline = inline
            .as_deref()
            .map(declarations)
            .transpose()?
            .unwrap_or_default();
        for important in [false, true] {
            for d in matching
                .iter()
                .flat_map(|rule| &self.declarations[rule.group])
                .chain(&inline)
                .filter(|d| d.important == important)
            {
                style.apply(d.name, d.value)?;
            }
        }
        if vector && style.display != Display::Skip {
            style.display = Display::Vector;
        }
        if let Some(size) = style.font_size {
            style.text.size = size.px(parent.size, parent.size).clamp(6.0, 144.0);
        }
        if let Some(leading) = style.line_height {
            style.text.leading =
                (leading.px(style.text.size, style.text.size) / style.text.size).clamp(0.8, 5.0);
        }
        Ok(style)
    }
}

struct CssElement<'a, 'b> {
    el: ElementRef<'a>,
    budget: &'b Cell<usize>,
}

impl CssElement<'_, '_> {
    fn spend(&self) -> bool {
        let previous = self.budget.get();
        self.budget.set(previous.saturating_sub(1));
        previous != 0
    }
}

impl simplecss::Element for CssElement<'_, '_> {
    fn parent_element(&self) -> Option<Self> {
        if !self.spend() {
            return None;
        }
        Some(Self {
            el: self.el.parent().and_then(ElementRef::wrap)?,
            budget: self.budget,
        })
    }
    fn prev_sibling_element(&self) -> Option<Self> {
        let mut prev = self.el.prev_sibling();
        while let Some(node) = prev.filter(|_| self.spend()) {
            if let Some(el) = ElementRef::wrap(node) {
                return Some(Self {
                    el,
                    budget: self.budget,
                });
            }
            prev = node.prev_sibling();
        }
        None
    }
    fn has_local_name(&self, name: &str) -> bool {
        self.spend() && self.el.value().name().eq_ignore_ascii_case(name)
    }
    fn attribute_matches(&self, name: &str, operator: AttributeOperator<'_>) -> bool {
        self.spend()
            && self.el.attr(name).is_some_and(|value| {
                if let AttributeOperator::Contains(word) = operator {
                    value.split_ascii_whitespace().any(|w| w == word)
                } else {
                    operator.matches(value)
                }
            })
    }
    fn pseudo_class_matches(&self, class: PseudoClass<'_>) -> bool {
        self.spend()
            && match class {
                PseudoClass::FirstChild => self.prev_sibling_element().is_none(),
                PseudoClass::Link => {
                    self.el.value().name() == "a" && self.el.attr("href").is_some()
                }
                PseudoClass::Lang(lang) => self
                    .el
                    .ancestors()
                    .filter_map(ElementRef::wrap)
                    .find_map(|el| el.attr("lang"))
                    .is_some_and(|value| AttributeOperator::StartsWith(lang).matches(value)),
                _ => false,
            }
    }
}

#[derive(Clone, Copy, Debug)]
struct Area {
    x: f32,
    y: f32,
    w: f32,
}
struct Placed {
    height: f32,
    panel: Option<usize>,
}
struct Scene<'a, 'b> {
    styles: Styles<'b>,
    palette: Palette,
    draws: Vec<Draw<'a>>,
    visible: bool,
}

impl<'a> Scene<'a, '_> {
    fn push(&mut self, draw: Draw<'a>) -> Result<usize> {
        if self.draws.len() >= 1500 {
            return Err(LIMIT);
        }
        self.draws.push(draw);
        Ok(self.draws.len() - 1)
    }

    fn block(&mut self, el: ElementRef<'a>, style: Style, slot: Area) -> Result<Placed> {
        let size = style.text.size;
        let [mt, mr, mb, ml] = style
            .margin
            .map(|v| v.map_or(0.0, |v| v.px(size, slot.w)).clamp(-128.0, WIDTH));
        let [pt, pr, pb, pl] = style.padding.map(|v| v.px(size, slot.w).clamp(0.0, WIDTH));
        let borders = style.border.map(|b| {
            if b.solid {
                b.width.px(size, slot.w).clamp(0.0, 32.0)
            } else {
                0.0
            }
        });
        let [bt, br, bb, bl] = borders;
        let decoration = pl + pr + bl + br;
        let available = slot.w - ml - mr;
        let chosen = style.width.map_or(available, |v| {
            v.px(size, slot.w) + if style.border_box { 0.0 } else { decoration }
        });
        let max = style.max_width.map_or(available, |w| {
            w.px(size, slot.w) + if style.border_box { 0.0 } else { decoration }
        });
        let width = chosen.min(max).min(available);
        if width <= decoration || width > WIDTH {
            return Err(LIMIT);
        }
        let auto_left = if style.margin[3].is_some() {
            0.0
        } else if style.margin[1].is_none() {
            (available - width) / 2.0
        } else {
            available - width
        };
        let outer = Area {
            x: slot.x + ml + auto_left,
            y: slot.y + mt,
            w: width,
        };
        let radius = style.radius.px(size, width).clamp(0.0, width / 2.0);
        let colors = style
            .border
            .map(|b| b.color.map(|color| color.resolve(style.text.color)));
        let bg = style
            .background
            .map(|color| color.resolve(style.text.color));
        let panel = if bg.is_some() || borders.iter().any(|w| *w > 0.0) {
            if el.value().name() != "body" {
                self.visible = true;
            }
            Some(self.push(Draw::Panel {
                area: outer,
                height: 0.0,
                radius,
                bg,
                borders,
                colors,
            })?)
        } else {
            None
        };
        let content = Area {
            x: outer.x + pl + bl,
            y: outer.y + pt + bt,
            w: width - decoration,
        };
        let end = match el.value().name() {
            "hr" => {
                self.visible = true;
                self.push(Draw::Panel {
                    area: content,
                    height: 1.0,
                    radius: 0.0,
                    bg: Some(Paint::rgb(self.palette.border)),
                    borders: [0.0; 4],
                    colors: [None; 4],
                })?;
                content.y + 1.0
            }
            _ => match style.display {
                Display::Skip => content.y,
                Display::Vector => self.vector(el, style, content)?,
                Display::Table => self.table(el, style.text, content)?,
                Display::Flex | Display::Grid => self.columns(el, style, content)?,
                _ => self.children(el, style.text, content)?,
            },
        };
        let inset = pt + pb + bt + bb;
        let height = [style.height, style.min_height]
            .into_iter()
            .flatten()
            .fold(end - content.y + inset, |h, v| {
                h.max(v.px(size, HEIGHT_LIMIT) + if style.border_box { 0.0 } else { inset })
            });
        let next = bound(outer.y + height + mb)?;
        self.expand_panel(panel, height);
        Ok(Placed {
            height: next - slot.y,
            panel,
        })
    }

    fn expand_panel(&mut self, panel: Option<usize>, height: f32) {
        if let Some(index) = panel
            && let Draw::Panel { height: old, .. } = &mut self.draws[index]
        {
            *old = old.max(height);
        }
    }

    fn children(&mut self, el: ElementRef<'a>, text: Text, area: Area) -> Result<f32> {
        let mut flow = Flow::new(area, text);
        if el.value().name() == "li" {
            let marker = if let Some(parent) = el
                .parent()
                .and_then(ElementRef::wrap)
                .filter(|p| p.value().name() == "ol")
            {
                let n = parent
                    .child_elements()
                    .filter(|child| child.value().name() == "li")
                    .take_while(|child| child.id() != el.id())
                    .count()
                    + 1;
                format!("{n}. ")
            } else {
                "• ".to_owned()
            };
            flow.word(self, &marker, text, None)?;
        }
        for child in el.children() {
            self.flow(child, text, &mut flow)?;
        }
        flow.flush(self, false)?;
        Ok(flow.area.y)
    }

    fn flow(&mut self, node: Dom<'a>, text: Text, flow: &mut Flow) -> Result<()> {
        let Some(el) = ElementRef::wrap(node) else {
            if let Some(content) = node.value().as_text() {
                flow.text(self, content, text, None)?;
            }
            return Ok(());
        };
        self.flow_element(el, text, None, flow)
    }

    fn flow_element(
        &mut self,
        el: ElementRef<'a>,
        text: Text,
        bg: Option<Paint>,
        flow: &mut Flow,
    ) -> Result<()> {
        let style = self.styles.compute(el, text, self.palette)?;
        match style.display {
            Display::Skip => {}
            Display::Break => flow.flush(self, true)?,
            Display::Inline => {
                let bg = style
                    .background
                    .map(|color| color.resolve(style.text.color))
                    .or(bg);
                for child in el.children() {
                    if let Some(el) = ElementRef::wrap(child) {
                        self.flow_element(el, style.text, bg, flow)?;
                    } else if let Some(content) = child.value().as_text() {
                        flow.text(self, content, style.text, bg)?;
                    }
                }
            }
            Display::Group | Display::Row | Display::Cell => return Err(ELEMENT),
            _ => {
                flow.flush(self, false)?;
                flow.area.y += self.block(el, style, flow.area)?.height;
            }
        }
        Ok(())
    }

    fn vector(&mut self, el: ElementRef<'a>, style: Style, area: Area) -> Result<f32> {
        let dimension = |name| -> Result<Option<f32>> {
            el.attr(name)
                .map(|value| {
                    let n = if let Some(pct) = value.strip_suffix('%') {
                        number(pct)? * area.w / 100.0
                    } else {
                        number(value.strip_suffix("px").unwrap_or(value))?
                    };
                    if n <= 0.0 {
                        return Err(ELEMENT);
                    }
                    Ok(n)
                })
                .transpose()
        };
        let view = if let Some(value) = el.attr("viewBox") {
            let mut parts = value
                .split(|c: char| c.is_ascii_whitespace() || c == ',')
                .filter(|s| !s.is_empty())
                .map(number);
            let mut next = || parts.next().ok_or(ELEMENT)?;
            let view = [next()?, next()?, next()?, next()?];
            if view[2] <= 0.0 || view[3] <= 0.0 || parts.next().is_some() {
                return Err(ELEMENT);
            }
            Some(view)
        } else {
            None
        };
        let width = style.width.map(|_| area.w).or(dimension("width")?);
        let height = style
            .height
            .map(|h| h.px(style.text.size, HEIGHT_LIMIT))
            .or(dimension("height")?);
        let aspect = view.map_or(2.0, |v| v[2] / v[3]);
        let width = width
            .or_else(|| height.map(|h| h * aspect))
            .or_else(|| view.map(|v| v[2]))
            .unwrap_or(300.0);
        let height = height.unwrap_or(width / aspect);
        let scale = (area.w / width).min(1.0);
        let (width, height) = (width * scale, height * scale);
        if width < 1.0 || height < 1.0 || !width.is_finite() || !height.is_finite() {
            return Err(LIMIT);
        }
        let end = bound(area.y + height)?;
        let area = Area { w: width, ..area };
        self.visible = true;
        let scope = el
            .descendent_elements()
            .any(|child| child.value().name() == "style")
            .then_some(self.draws.len());
        self.push(Draw::Vector {
            el,
            area,
            height,
            view: view.unwrap_or([0.0, 0.0, width / scale, height / scale]),
            color: style.text.color,
            scope,
        })?;
        Ok(end)
    }

    fn table(&mut self, table: ElementRef<'a>, text: Text, mut area: Area) -> Result<f32> {
        let mut rows = Vec::new();
        for child in table.child_elements() {
            let style = self.styles.compute(child, text, self.palette)?;
            if style.display == Display::Skip {
                continue;
            }
            match child.value().name() {
                "caption" => area.y += self.block(child, style, area)?.height,
                "tr" => rows.push((child, style)),
                "thead" | "tbody" | "tfoot" => {
                    for row in child.child_elements() {
                        if row.value().name() != "tr" {
                            return Err(ELEMENT);
                        }
                        let mut row_style = self.styles.compute(row, style.text, self.palette)?;
                        if row_style.display != Display::Skip {
                            row_style.background = row_style.background.or(style.background);
                            rows.push((row, row_style));
                        }
                    }
                }
                _ => return Err(ELEMENT),
            }
        }
        let mut columns = 0;
        for (row, _) in &rows {
            let mut total = 0;
            for cell in row.child_elements() {
                total += colspan(cell)?;
            }
            columns = columns.max(total);
            if columns > 24 {
                return Err(LIMIT);
            }
        }
        if columns == 0 {
            return Ok(area.y);
        }
        let w = area.w / columns as f32;
        for (row, style) in rows {
            let row_panel = style
                .background
                .map(|bg| {
                    self.push(Draw::Panel {
                        area,
                        height: 0.0,
                        radius: 0.0,
                        bg: Some(bg.resolve(style.text.color)),
                        borders: [0.0; 4],
                        colors: [None; 4],
                    })
                })
                .transpose()?;
            let mut x = area.x;
            let mut row_height: f32 = 0.0;
            let mut panels = Vec::new();
            for cell in row.child_elements() {
                let width = w * colspan(cell)? as f32;
                let mut style = self.styles.compute(cell, style.text, self.palette)?;
                if style.display == Display::Skip {
                    continue;
                }
                style.width = None;
                style.max_width = None;
                style.margin = [Some(Length::Px(0.0)); 4];
                let placed = self.block(
                    cell,
                    style,
                    Area {
                        x,
                        y: area.y,
                        w: width,
                    },
                )?;
                row_height = row_height.max(placed.height);
                if let Some(panel) = placed.panel {
                    panels.push(panel);
                }
                x += width;
            }
            self.expand_panel(row_panel, row_height);
            for panel in panels {
                self.expand_panel(Some(panel), row_height);
            }
            area.y = bound(area.y + row_height)?;
        }
        Ok(area.y)
    }

    fn columns(&mut self, el: ElementRef<'a>, style: Style, mut area: Area) -> Result<f32> {
        let mut children = Vec::new();
        for child in el.children() {
            if let Some(el) = ElementRef::wrap(child) {
                let style = self.styles.compute(el, style.text, self.palette)?;
                if style.display != Display::Skip {
                    children.push((el, style));
                }
            } else if child
                .value()
                .as_text()
                .is_some_and(|text| !text.trim().is_empty())
            {
                return Err(ELEMENT);
            }
        }
        if children.is_empty() {
            return Ok(area.y);
        }
        let count = if style.display == Display::Grid {
            style.columns
        } else if style.column {
            1
        } else {
            children.len()
        };
        if count > 24 {
            return Err(LIMIT);
        }
        let gap = style.gap.px(style.text.size, area.w).clamp(0.0, WIDTH);
        let width = (area.w - gap * (count - 1) as f32) / count as f32;
        for (i, row) in children.chunks(count).enumerate() {
            if i > 0 {
                area.y = bound(area.y + gap)?;
            }
            let mut height: f32 = 0.0;
            for (j, &(el, style)) in row.iter().enumerate() {
                let slot = Area {
                    x: area.x + j as f32 * (width + gap),
                    y: area.y,
                    w: width,
                };
                height = height.max(self.block(el, style, slot)?.height);
            }
            area.y = bound(area.y + height)?;
        }
        Ok(area.y)
    }
}

fn colspan(cell: ElementRef<'_>) -> Result<usize> {
    if !matches!(cell.value().name(), "td" | "th") || cell.attr("rowspan").is_some_and(|v| v != "1")
    {
        return Err(ELEMENT);
    }
    cell.attr("colspan").map_or(Ok(1), |v| {
        v.parse::<usize>()
            .ok()
            .filter(|n| (1..=24).contains(n))
            .ok_or(ELEMENT)
    })
}

fn bound(y: f32) -> Result<f32> {
    if y.is_finite() && (-128.0..=HEIGHT_LIMIT).contains(&y) {
        Ok(y)
    } else {
        Err(LIMIT)
    }
}

struct Run {
    text: Text,
    bg: Option<Paint>,
    contents: String,
    offset: f32,
    width: f32,
}
struct Flow {
    area: Area,
    base: Text,
    advance: f32,
    pending_space: Option<(Text, Option<Paint>)>,
    runs: Vec<Run>,
}

impl Flow {
    fn new(area: Area, base: Text) -> Self {
        Self {
            area,
            base,
            advance: 0.0,
            pending_space: None,
            runs: Vec::new(),
        }
    }

    fn flush(&mut self, scene: &mut Scene<'_, '_>, force: bool) -> Result<()> {
        if self.runs.is_empty() && !force {
            return Ok(());
        }
        let line_height = self
            .runs
            .iter()
            .map(|run| run.text.size * run.text.leading)
            .fold(self.base.size * self.base.leading, f32::max);
        let font = self
            .runs
            .iter()
            .map(|run| run.text.size)
            .fold(self.base.size, f32::max);
        if !self.runs.is_empty() {
            let gap = (self.area.w - self.advance).max(0.0);
            let align = match self.base.align {
                Align::Left => 0.0,
                Align::Center => gap * 0.5,
                Align::Right => gap,
            };
            scene.visible = true;
            scene.push(Draw::Line {
                x: self.area.x + align,
                baseline: self.area.y + (line_height + font * 0.61) / 2.0,
                runs: std::mem::take(&mut self.runs),
            })?;
        }
        self.area.y = bound(self.area.y + line_height)?;
        self.advance = 0.0;
        self.pending_space = None;
        Ok(())
    }

    fn text(
        &mut self,
        scene: &mut Scene<'_, '_>,
        value: &str,
        text: Text,
        bg: Option<Paint>,
    ) -> Result<()> {
        if text.preserve {
            for (i, line) in value.split('\n').enumerate() {
                if i > 0 {
                    self.flush(scene, true)?;
                }
                if line.contains('\t') {
                    self.word(scene, &line.replace('\t', "    "), text, bg)?;
                } else {
                    self.word(scene, line, text, bg)?;
                }
            }
        } else {
            for part in value.split_inclusive(|c: char| c.is_ascii_whitespace()) {
                let word = part.trim_ascii_end();
                if !word.is_empty() {
                    self.word(scene, word, text, bg)?;
                }
                if part.len() > word.len() {
                    self.pending_space.get_or_insert((text, bg));
                }
            }
        }
        Ok(())
    }

    fn word(
        &mut self,
        scene: &mut Scene<'_, '_>,
        word: &str,
        text: Text,
        bg: Option<Paint>,
    ) -> Result<()> {
        if word.is_empty() {
            return Ok(());
        }
        let width = word.chars().map(|c| glyph(c, text)).sum::<f32>();
        // A collapsed space belongs to the run that supplied it, not the
        // next word (which may start a highlighted or enlarged span).
        let pending = self.pending_space.take().filter(|_| self.advance > 0.0);
        let space = pending.map_or(0.0, |(style, _)| glyph(' ', style));
        if self.advance > 0.0 && self.advance + space + width > self.area.w {
            self.flush(scene, false)?;
        } else if let Some((style, background)) = pending {
            self.append(" ", style, background, space);
        }
        if width <= self.area.w {
            self.append(word, text, bg, width);
        } else {
            let mut start = 0;
            let mut width = 0.0;
            for (index, c) in word.char_indices() {
                let advance = glyph(c, text);
                if index > start && width + advance > self.area.w {
                    self.append(&word[start..index], text, bg, width);
                    self.flush(scene, false)?;
                    start = index;
                    width = 0.0;
                }
                width += advance;
            }
            self.append(&word[start..], text, bg, width);
        }
        Ok(())
    }

    fn append(&mut self, value: &str, text: Text, bg: Option<Paint>, width: f32) {
        if let Some(run) = self
            .runs
            .last_mut()
            .filter(|run| run.text == text && run.bg == bg)
        {
            run.contents.push_str(value);
            run.width += width;
        } else {
            self.runs.push(Run {
                text,
                bg,
                contents: value.to_owned(),
                offset: self.advance,
                width,
            });
        }
        self.advance += width;
    }
}

fn glyph(c: char, text: Text) -> f32 {
    (if text.family == "monospace" && c.is_ascii() {
        0.61
    } else if matches!(
        c,
        ' ' | '\u{a0}' | 'i' | 'l' | 'I' | '.' | ',' | '\'' | '!' | ':' | ';' | '|'
    ) {
        0.30
    } else if matches!(c, 'W' | 'M' | 'm' | 'w' | '@' | '%') {
        0.86
    } else if c.is_ascii_uppercase() {
        0.69
    } else if c <= '\u{2ff}' {
        0.57
    } else if matches!(c, '\u{300}'..='\u{36f}' | '\u{200d}' | '\u{fe00}'..='\u{fe0f}') {
        0.0
    } else if c >= '\u{2e80}' {
        1.0
    } else {
        0.63
    }) * text.size
}

enum Draw<'a> {
    Panel {
        area: Area,
        height: f32,
        radius: f32,
        bg: Option<Paint>,
        borders: [f32; 4],
        colors: [Option<Paint>; 4],
    },
    Line {
        x: f32,
        baseline: f32,
        runs: Vec<Run>,
    },
    Vector {
        el: ElementRef<'a>,
        area: Area,
        height: f32,
        view: [f32; 4],
        color: Paint,
        scope: Option<usize>,
    },
}

impl Draw<'_> {
    fn emit(self, svg: &mut Output) -> Result<()> {
        match self {
            Self::Vector {
                el,
                area,
                height,
                view,
                color,
                scope,
            } => {
                if let Some(id) = scope {
                    write!(svg, "<g id='{SVG_SCOPE}{id}'>").map_err(|_| LIMIT)?;
                }
                let [a, b, c, d] = view;
                let Area { x, y, w } = area;
                write!(svg, "<svg x='{x:.2}' y='{y:.2}' width='{w:.2}' height='{height:.2}' viewBox='{a} {b} {c} {d}'").map_err(|_| LIMIT)?;
                if el.attr("color").is_none() {
                    let color = if let Paint::Color(rgb, _) = color {
                        Paint::rgb(rgb)
                    } else {
                        color
                    };
                    svg.paint("color", color).map_err(|_| LIMIT)?;
                }
                svg_attributes(svg, el, true)?;
                svg.write_char('>').map_err(|_| LIMIT)?;
                for node in el.children() {
                    svg_node(svg, node, scope)?;
                }
                svg.write_str(if scope.is_some() {
                    "</svg></g>"
                } else {
                    "</svg>"
                })
                .map_err(|_| LIMIT)
            }
            Self::Line { x, baseline, runs } => {
                for run in &runs {
                    if let Some(bg) = run.bg {
                        let area = Area {
                            x: x + run.offset,
                            y: baseline - run.text.size,
                            w: run.width,
                        };
                        svg.rect(area, run.text.size * 1.2, 0.0, bg)
                            .map_err(|_| LIMIT)?;
                    }
                }
                write!(
                    svg,
                    "<text x='{x:.2}' y='{baseline:.2}' xml:space='preserve'>"
                )
                .map_err(|_| LIMIT)?;
                for Run { text, contents, .. } in runs {
                    let style = if text.italic { "italic" } else { "normal" };
                    write!(svg, "<tspan font-size='{:.2}' font-family='{}' font-weight='{}' font-style='{style}' text-decoration='{}'", text.size, text.family, text.weight, text.decoration).map_err(|_| LIMIT)?;
                    svg.paint("fill", text.color).map_err(|_| LIMIT)?;
                    svg.write_char('>').map_err(|_| LIMIT)?;
                    svg.escape(&contents).map_err(|_| LIMIT)?;
                    svg.write_str("</tspan>").map_err(|_| LIMIT)?;
                }
                svg.write_str("</text>").map_err(|_| LIMIT)
            }
            Self::Panel {
                area,
                height,
                radius,
                bg,
                borders,
                colors,
            } => {
                if let Some(bg) = bg {
                    svg.rect(area, height, radius, bg).map_err(|_| LIMIT)?;
                }
                let [top, right, bottom, left] = borders;
                if top > 0.0
                    && borders.iter().all(|w| *w == top)
                    && colors.iter().all(|c| *c == colors[0])
                    && let Some(color) = colors[0]
                {
                    let half = top * 0.5;
                    let Area { x, y, w } = area;
                    write!(svg, "<rect x='{:.2}' y='{:.2}' width='{:.2}' height='{:.2}' rx='{:.2}' fill='none' stroke-width='{top:.2}'", x + half, y + half, (w - top).max(0.0), (height - top).max(0.0), (radius - half).max(0.0)).map_err(|_| LIMIT)?;
                    svg.paint("stroke", color).map_err(|_| LIMIT)?;
                    svg.write_str("/>").map_err(|_| LIMIT)?;
                } else {
                    let Area { x, y, w } = area;
                    let sides = [
                        (area, top, top),
                        (
                            Area {
                                x: x + w - right,
                                y,
                                w: right,
                            },
                            height,
                            right,
                        ),
                        (
                            Area {
                                x,
                                y: y + height - bottom,
                                w,
                            },
                            bottom,
                            bottom,
                        ),
                        (Area { w: left, ..area }, height, left),
                    ];
                    for ((area, h, thickness), color) in sides.into_iter().zip(colors) {
                        if thickness > 0.0
                            && let Some(color) = color
                        {
                            svg.rect(area, h, 0.0, color).map_err(|_| LIMIT)?;
                        }
                    }
                }
                Ok(())
            }
        }
    }
}

fn svg_node(svg: &mut Output, node: Dom<'_>, scope: Option<usize>) -> Result<()> {
    if let Some(el) = ElementRef::wrap(node) {
        let name = el.value().name();
        if !xml_name(name) {
            return Err(ELEMENT);
        }
        write!(svg, "<{name}").map_err(|_| LIMIT)?;
        svg_attributes(svg, el, false)?;
        svg.write_char('>').map_err(|_| LIMIT)?;
        if name == "style" {
            let id = scope.ok_or(ELEMENT)?;
            for child in el.children() {
                let text = child.value().as_text().ok_or(CSS)?;
                if text.len() > 4096 {
                    return Err(LIMIT);
                }
                let rules = strip_css_comments(text)?;
                let sheet = Styles::parse(&rules)?;
                // An SVG stylesheet is document-wide, even if placed inside a
                // nested viewport. Keep it from styling the surrounding HTML SVG.
                for rule in &sheet.rules {
                    write!(svg, "#{SVG_SCOPE}{id} ").map_err(|_| LIMIT)?;
                    svg.escape(&rule.selector.to_string()).map_err(|_| LIMIT)?;
                    svg.write_char('{').map_err(|_| LIMIT)?;
                    for d in &sheet.declarations[rule.group] {
                        svg.escape(d.name).map_err(|_| LIMIT)?;
                        svg.write_char(':').map_err(|_| LIMIT)?;
                        svg.escape(d.value).map_err(|_| LIMIT)?;
                        if d.important {
                            svg.write_str(" !important").map_err(|_| LIMIT)?;
                        }
                        svg.write_char(';').map_err(|_| LIMIT)?;
                    }
                    svg.write_char('}').map_err(|_| LIMIT)?;
                }
            }
        } else {
            for child in el.children() {
                svg_node(svg, child, scope)?;
            }
        }
        write!(svg, "</{name}>").map_err(|_| LIMIT)?;
    } else if let Some(text) = node.value().as_text() {
        svg.escape(text).map_err(|_| LIMIT)?;
    }
    Ok(())
}

fn svg_attributes(svg: &mut Output, el: ElementRef<'_>, root: bool) -> Result<()> {
    for (name, value) in &el.value().attrs {
        let local = name.local.as_ref();
        let ns: &str = name.ns.as_ref();
        if ns == XMLNS_NS || (root && matches!(local, "x" | "y" | "width" | "height" | "viewBox")) {
            continue;
        }
        let prefix = match ns {
            "" => "",
            XLINK_NS => "xlink:",
            XML_NS => "xml:",
            _ => return Err(ELEMENT),
        };
        if !xml_name(local) {
            return Err(ELEMENT);
        }
        write!(svg, " {prefix}{local}='").map_err(|_| LIMIT)?;
        svg.escape(value).map_err(|_| LIMIT)?;
        svg.write_char('\'').map_err(|_| LIMIT)?;
    }
    Ok(())
}

fn xml_name(name: &str) -> bool {
    name.as_bytes().split_first().is_some_and(|(first, rest)| {
        (first.is_ascii_alphabetic() || *first == b'_')
            && rest
                .iter()
                .all(|b| b.is_ascii_alphanumeric() || matches!(*b, b'-' | b'_' | b'.'))
    })
}

struct Output(String);

impl fmt::Write for Output {
    fn write_str(&mut self, value: &str) -> fmt::Result {
        if self.0.len() + value.len() > BYTE_LIMIT {
            return Err(fmt::Error);
        }
        self.0.push_str(value);
        Ok(())
    }
}

impl Output {
    fn escape(&mut self, value: &str) -> fmt::Result {
        let mut start = 0;
        for (i, c) in value.char_indices() {
            let escaped = match c {
                '&' => "&amp;",
                '<' => "&lt;",
                '>' => "&gt;",
                '\'' => "&apos;",
                '"' => "&quot;",
                '\x00'..='\x08' | '\x0b' | '\x0c' | '\x0e'..='\x1f' | '\u{fffe}' | '\u{ffff}' => {
                    "�"
                }
                _ => continue,
            };
            self.write_str(&value[start..i])?;
            self.write_str(escaped)?;
            start = i + c.len_utf8();
        }
        self.write_str(&value[start..])
    }

    fn paint(&mut self, name: &str, paint: Paint) -> fmt::Result {
        match paint {
            Paint::Current => write!(self, " {name}='currentColor'"),
            Paint::Named(color) => write!(self, " {name}='{color}'"),
            Paint::Color(rgb, alpha) => {
                write!(self, " {name}='#{rgb:06x}'")?;
                if alpha < 255 {
                    write!(self, " {name}-opacity='{:.3}'", f32::from(alpha) / 255.0)?;
                }
                Ok(())
            }
        }
    }

    fn rect(&mut self, area: Area, height: f32, radius: f32, paint: Paint) -> fmt::Result {
        let Area { x, y, w } = area;
        write!(
            self,
            "<rect x='{x:.2}' y='{y:.2}' width='{w:.2}' height='{height:.2}' rx='{radius:.2}'"
        )?;
        self.paint("fill", paint)?;
        self.write_str("/>")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PALETTE: Palette = Palette {
        fg: 0xf0f0f0,
        muted: 0x999999,
        border: 0x556677,
        surface: 0x112233,
        accent: 0x66aaff,
        success: 0x55cc55,
        warning: 0xffcc22,
        error: 0xff6666,
        series: [0; 6],
    };

    #[test]
    fn table_cascade_and_wrapping_keep_columns_aligned() {
        let source = r#"<!doctype html><style>
            body { color: #123456; background: #fedcba; }
            table { width: 320px; border: 2px solid #aabbcc; }
            th, td { padding: 8px; }
            .summary td { color: red !important; }
            td { color: green !important; }
            </style>
            <h2>Status &amp; results</h2>
            <table><tr><th>Task</th><th>Result</th></tr>
            <tr class='summary'><td style='color: blue'>This longer report must wrap within its own column</td>
            <td style='background: rgba(12, 200, 40, 0.5)'>Ready</td></tr>
            <tr><td colspan='2'>Overall status</td></tr></table>"#;
        let rendered = to_svg(source, PALETTE).unwrap();
        let xml = roxmltree::Document::parse(&rendered).unwrap();
        let span = |text| {
            xml.descendants()
                .find(|n| n.has_tag_name((SVG_NS, "tspan")) && n.text() == Some(text))
                .unwrap()
        };
        assert_eq!(span("Status & results").attribute("fill"), Some("#123456"));
        let ready = span("Ready");
        assert_eq!(ready.attribute("fill"), Some("red"));
        assert_eq!(
            ready.parent().unwrap().attribute("x"),
            span("Result").parent().unwrap().attribute("x")
        );
        assert_eq!(
            ready.parent().unwrap().attribute("y"),
            span("This longer").parent().unwrap().attribute("y")
        );
        assert!(
            xml.descendants()
                .any(|n| n.attribute("fill") == Some("#0cc828")
                    && n.attribute("fill-opacity") == Some("0.502"))
        );
        assert!(
            xml.descendants()
                .any(|n| n.attribute("stroke") == Some("#aabbcc"))
        );
    }

    #[test]
    fn embedded_svg_keeps_viewport_and_text_without_copying_html() {
        let rendered = to_svg("<section><svg width='120' height='60' viewBox='10 20 40 20'><text x='11' y='30' fill='#fa3210'>SVG &amp; HTML</text><path d='M12 22h30' stroke='teal'/></svg><p>Then <em>styled</em> text.</p></section>", PALETTE).unwrap();
        let xml = roxmltree::Document::parse(&rendered).unwrap();
        let nested = xml
            .root_element()
            .first_element_child()
            .unwrap()
            .next_sibling_element()
            .unwrap();
        assert!(nested.has_tag_name((SVG_NS, "svg")));
        assert_eq!(nested.attribute("viewBox"), Some("10 20 40 20"));
        assert_eq!(nested.attribute("width"), Some("120.00"));
        let label = nested.first_element_child().unwrap();
        assert_eq!(label.text(), Some("SVG & HTML"));
        assert_eq!(label.attribute("fill"), Some("#fa3210"));
        assert!(
            xml.descendants()
                .any(|n| n.text() == Some("styled") && n.attribute("font-style") == Some("italic"))
        );
    }

    #[test]
    fn embedded_styles_target_only_their_own_viewport() {
        let source = "<p>Outside</p><svg viewBox='0 0 80 40'><style>text { fill: tomato; }</style><text x='1' y='20'>Inside</text></svg>";
        let rendered = to_svg(source, PALETTE).unwrap();
        let xml = roxmltree::Document::parse(&rendered).unwrap();
        let style = xml
            .descendants()
            .find(|node| node.has_tag_name((SVG_NS, "style")))
            .unwrap();
        let outside = xml
            .descendants()
            .find(|node| node.text() == Some("Outside"))
            .unwrap();
        let wrapper = style
            .ancestors()
            .find(|node| node.has_tag_name((SVG_NS, "g")))
            .unwrap();
        let scope = wrapper.attribute("id").unwrap();
        let prefix = format!("#{scope} text");
        assert!(style.text().unwrap().starts_with(prefix.as_str()));
        assert!(
            !outside
                .ancestors()
                .any(|node| node.attribute("id") == Some(scope))
        );
    }

    #[test]
    fn embedded_svg_renders_a_local_css_mask_over_the_html_background() {
        use resvg::tiny_skia::Pixmap;

        let source = "<section style='margin:0'><svg width='80' height='40' viewBox='0 0 80 40'>\
                      <style>.series { mask: url('#ink'); fill: var(--success); }</style>\
                      <defs><mask id='ink' maskContentUnits='objectBoundingBox' mask-type='alpha'>\
                      <rect width='.5' height='1' fill='black'/></mask></defs>\
                      <rect class='series' width='80' height='40'/></svg></section>";
        let rendered = to_svg(source, PALETTE).unwrap();
        let png = super::super::svg::render(&rendered, PALETTE).unwrap();
        let pixmap = Pixmap::decode_png(&png).unwrap();
        let scale = f64::from(pixmap.width()) / f64::from(WIDTH);
        let rgb = |x: f64| {
            let pixel = pixmap
                .pixel((x * scale) as u32, (20.0 * scale) as u32)
                .unwrap();
            assert_eq!(pixel.alpha(), 255);
            (u32::from(pixel.red()) << 16)
                | (u32::from(pixel.green()) << 8)
                | u32::from(pixel.blue())
        };
        assert_eq!(rgb(20.0), PALETTE.success);
        assert_eq!(rgb(60.0), PALETTE.surface);

        let cyclic = source.replace("mask-type='alpha'", "mask-type='alpha' mask='url(#ink)'");
        let rendered = to_svg(&cyclic, PALETTE).unwrap();
        assert_eq!(
            super::super::svg::render(&rendered, PALETTE),
            Err("Recursive SVG reference")
        );
    }

    #[test]
    fn active_resources_invalid_layout_and_excessive_depth_fall_back() {
        for source in [
            "<script>alert(1)</script><p>Visible</p>",
            "<p onclick='alert(1)'>Click</p>",
            "<p style='background:url(file:///etc/passwd)'>Resource</p>",
            "<style>@import 'elsewhere.css';</style><p>External CSS</p>",
            "<svg><use href='other.svg#a'/></svg>",
            "<svg><rect fill='url(https://example.com/gradient.svg#paint)' width='10' height='10'/></svg>",
            "<svg><rect mask='url(file:///tmp/mask.svg#ink)' width='10' height='10'/></svg>",
            "<svg><style>.series { mask:url(https://example.invalid/mask.svg#ink); }</style></svg>",
            "<svg><foreignObject><div>Unsupported</div></foreignObject></svg>",
            "<p style='position:absolute'>Unsupported layout</p>",
            "<p style='color:'>Malformed style</p>",
            "<table><tr><td rowspan=2>Unsupported span</td></tr></table>",
            "<p style='display:none'>Invisible</p>",
        ] {
            assert!(to_svg(source, PALETTE).is_err(), "accepted {source}");
        }
        let deep = format!("{}text{}", "<div>".repeat(30), "</div>".repeat(30));
        assert_eq!(to_svg(&deep, PALETTE), Err(LIMIT));
    }

    #[test]
    fn escaping_cannot_expand_embedded_output_past_the_byte_limit() {
        let source = format!(
            "<svg viewBox='0 0 80 40'><text>{}</text></svg>",
            "&".repeat(BYTE_LIMIT / 4)
        );
        assert_eq!(to_svg(&source, PALETTE), Err(LIMIT));
    }
}
