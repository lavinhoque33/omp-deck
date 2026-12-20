use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::ops::Range;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, LazyLock};

use resvg::{tiny_skia, usvg};
use roxmltree::{Document, Node};
use usvg::fontdb;

use super::{MAX_SOURCE, Palette};

const SVG_NS: &str = "http://www.w3.org/2000/svg";
const XML_NS: &str = "http://www.w3.org/XML/1998/namespace";
const XLINK_NS: &str = "http://www.w3.org/1999/xlink";
const UNSUPPORTED: &str = "Unsupported SVG feature";
const INVALID: &str = "Invalid SVG";
const TOO_COMPLEX: &str = "SVG is too complex to preview";
const MAX_DEPTH: usize = 48;
const MAX_WORK: usize = 80_000;
const MAX_EDGE: f64 = 2048.0;
const MAX_PIXELS: f64 = 3_000_000.0;

static FONTS: LazyLock<Arc<fontdb::Database>> = LazyLock::new(|| {
    let mut db = fontdb::Database::new();
    for bytes in desktop::bundled_fonts() {
        let ids = db.load_font_source(fontdb::Source::Binary(Arc::new(bytes)));
        for id in ids {
            let Some(face) = db.face(id) else { continue };
            let Some((_, language)) = face.families.iter().find(|(name, _)| name == "Inter") else {
                continue;
            };
            let language = *language;
            let mut face = face.clone();
            face.families.push(("Arial".into(), language));
            face.families.push(("Helvetica".into(), language));
            db.remove_face(id);
            db.push_face_info(face);
        }
    }
    db.set_sans_serif_family("Inter");
    db.set_serif_family("Inter");
    db.set_monospace_family("JetBrains Mono");
    Arc::new(db)
});

pub(super) fn render(source: &str, palette: Palette) -> Result<Vec<u8>, &'static str> {
    render_with_limit(source, palette, MAX_SOURCE)
}

pub(super) fn render_with_limit(
    source: &str,
    palette: Palette,
    limit: usize,
) -> Result<Vec<u8>, &'static str> {
    if source.len() > limit {
        return Err(TOO_COMPLEX);
    }
    let doc = parse(source)?;
    let themed = theme(source, &doc, palette)?;
    let themed_doc;
    let doc = if let Cow::Owned(themed) = &themed {
        themed_doc = parse(themed)?;
        &themed_doc
    } else {
        &doc
    };
    validate(doc)?;

    let options = usvg::Options {
        font_family: "Inter".into(),
        fontdb: Arc::clone(&FONTS),
        // No default resolver may read files, even if the permitted markup changes.
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _| None),
            resolve_string: Box::new(|_, _| None),
        },
        ..Default::default()
    };
    // from_str would enable DTDs; pass our strictly parsed tree instead.
    // usvg 0.49 unwraps the object-bounding-box mask region after transforming
    // it. Author-supplied coordinates can make that rectangle overflow or round
    // down to zero, even when both input rectangles were valid.
    let tree = catch_unwind(AssertUnwindSafe(|| usvg::Tree::from_xmltree(doc, &options)))
        .map_err(|_| INVALID)?
        .map_err(|_| INVALID)?;
    let (width, height, scale) = raster_size(tree.size());
    let transform = tiny_skia::Transform::from_scale(scale as f32, scale as f32);
    let raster = RasterBounds {
        surface: tiny_skia::IntRect::from_xywh(0, 0, width, height).ok_or(TOO_COMPLEX)?,
        max_layer: tiny_skia::IntRect::from_xywh(
            -2 * width as i32,
            -2 * height as i32,
            5 * width,
            5 * height,
        )
        .ok_or(TOO_COMPLEX)?,
    };
    inspect_children(
        tree.root(),
        raster,
        transform,
        0.0,
        &mut RasterWork::default(),
    )?;
    let mut pixels = tiny_skia::Pixmap::new(width, height).ok_or(TOO_COMPLEX)?;
    resvg::render(&tree, transform, &mut pixels.as_mut());
    pixels
        .encode_png()
        .map_err(|_| "Could not encode SVG preview")
}

fn parse(source: &str) -> Result<Document<'_>, &'static str> {
    Document::parse_with_options(
        source,
        roxmltree::ParsingOptions {
            nodes_limit: 4096,
            ..Default::default()
        },
    )
    .map_err(|err| match err {
        roxmltree::Error::NodesLimitReached => TOO_COMPLEX,
        _ => INVALID,
    })
}

fn is_paint(name: &str) -> bool {
    matches!(
        name,
        "color" | "fill" | "stroke" | "stop-color" | "solid-color"
    )
}

fn theme<'a>(
    source: &'a str,
    doc: &Document<'a>,
    palette: Palette,
) -> Result<Cow<'a, str>, &'static str> {
    let root = doc.root_element();
    if root.tag_name().name() != "svg" {
        return Err(INVALID);
    }
    let mut edits: Vec<(Range<usize>, String)> = Vec::new();
    let mut uses_current_color = false;
    for node in doc.descendants().filter(Node::is_element) {
        if node.has_tag_name("style") {
            if node
                .children()
                .any(|child| !child.is_text() && !child.is_comment())
            {
                return Err(UNSUPPORTED);
            }
            if let Some(text) = node.text() {
                uses_current_color |= text.contains("currentColor");
                if let Cow::Owned(replaced) = substitute_vars(text, palette)? {
                    // roxmltree merges adjacent XML text and CDATA but keeps
                    // the source range of just their first token.
                    let first = node.first_child().ok_or(INVALID)?;
                    let end = if let Some(next) = first.next_sibling() {
                        next.range().start
                    } else {
                        let range = node.range();
                        range.start + source[range].rfind("</").ok_or(INVALID)?
                    };
                    edits.push((first.range().start..end, xml_escape(&replaced)));
                }
            }
        }
        for attr in node.attributes() {
            if is_paint(attr.name()) || attr.name() == "style" {
                uses_current_color |= attr.value().contains("currentColor");
                if let Cow::Owned(replaced) = substitute_vars(attr.value(), palette)? {
                    edits.push((attr.range_value(), xml_escape(&replaced)));
                }
            }
        }
    }
    if uses_current_color && root.attribute("color").is_none() {
        let start = root.range().start + 1;
        let end = start
            + source[start..]
                .find(|ch: char| ch.is_ascii_whitespace() || matches!(ch, '/' | '>'))
                .ok_or(INVALID)?;
        edits.push((end..end, format!(" color=\"#{:06x}\"", palette.fg)));
    }
    if edits.is_empty() {
        return Ok(Cow::Borrowed(source));
    }
    edits.sort_unstable_by_key(|(range, _)| range.start);
    let mut themed = String::with_capacity(source.len());
    let mut offset = 0;
    for (range, replacement) in edits {
        themed.push_str(&source[offset..range.start]);
        themed.push_str(&replacement);
        offset = range.end;
    }
    themed.push_str(&source[offset..]);
    Ok(Cow::Owned(themed))
}

fn substitute_vars(value: &str, palette: Palette) -> Result<Cow<'_, str>, &'static str> {
    let Some(mut start) = value.find("var(") else {
        return Ok(Cow::Borrowed(value));
    };
    let mut output = String::with_capacity(value.len());
    let mut remaining = value;
    loop {
        output.push_str(&remaining[..start]);
        let expr = &remaining[start + 4..];
        let first_separator = expr.find([',', ')']).ok_or(INVALID)?;
        let name = expr[..first_separator].trim();
        let end = if expr.as_bytes()[first_separator] == b')' {
            first_separator
        } else {
            // A known theme variable takes precedence over its fallback, including
            // fallbacks like rgb(...) or var(...).
            let mut depth = 0;
            expr[first_separator + 1..]
                .bytes()
                .position(|byte| match byte {
                    b'(' => {
                        depth += 1;
                        false
                    }
                    b')' if depth == 0 => true,
                    b')' => {
                        depth -= 1;
                        false
                    }
                    _ => false,
                })
                .map(|end| first_separator + 1 + end)
                .ok_or(INVALID)?
        };
        let color = match name {
            "--fg" => palette.fg,
            "--muted" => palette.muted,
            "--border" => palette.border,
            "--surface" => palette.surface,
            "--accent" => palette.accent,
            "--success" => palette.success,
            "--warning" => palette.warning,
            "--error" => palette.error,
            _ => {
                let [b'-', b'-', b'c', series @ b'1'..=b'6'] = name.as_bytes() else {
                    return Err(UNSUPPORTED);
                };
                palette.series[usize::from(*series - b'1')]
            }
        };
        write!(output, "#{color:06x}").expect("writing to String cannot fail");
        remaining = &expr[end + 1..];
        match remaining.find("var(") {
            Some(next) => start = next,
            None => {
                output.push_str(remaining);
                return Ok(Cow::Owned(output));
            }
        }
    }
}

fn xml_escape(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '\'' => escaped.push_str("&apos;"),
            '"' => escaped.push_str("&quot;"),
            _ => escaped.push(ch),
        }
    }
    escaped
}

fn is_shape(tag: &str) -> bool {
    matches!(
        tag,
        "path" | "rect" | "circle" | "ellipse" | "line" | "polyline" | "polygon"
    )
}

fn is_gradient(tag: &str) -> bool {
    matches!(tag, "linearGradient" | "radialGradient")
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum ReferenceKind {
    Use,
    Gradient,
    Clip,
    Mask,
    TextPath,
    MarkerStart,
    MarkerMid,
    MarkerEnd,
    MarkerAll,
}

fn url_offset(value: &str) -> Option<usize> {
    value
        .as_bytes()
        .windows(4)
        .position(|part| part.eq_ignore_ascii_case(b"url("))
}

fn fragment(value: &str) -> Result<&str, &'static str> {
    let id = value.strip_prefix('#').ok_or(UNSUPPORTED)?;
    if id.is_empty()
        || id.contains(|ch: char| {
            ch.is_whitespace() || matches!(ch, '(' | ')' | '\'' | '"' | '\\' | '#')
        })
    {
        return Err(UNSUPPORTED);
    }
    Ok(id)
}

fn reference<'a>(
    tag: &str,
    name: &str,
    value: &'a str,
) -> Result<Option<(ReferenceKind, &'a str)>, &'static str> {
    let value = value.trim();
    if name == "href" {
        let kind = match tag {
            "use" => ReferenceKind::Use,
            "textPath" => ReferenceKind::TextPath,
            tag if is_gradient(tag) => ReferenceKind::Gradient,
            _ => return Err(UNSUPPORTED),
        };
        return Ok(Some((kind, fragment(value)?)));
    }
    if (name == "filter" && value != "none")
        || (name == "clip-path" && value == "inherit")
        || name.starts_with("animation")
        || name.starts_with("transition")
    {
        return Err(UNSUPPORTED);
    }
    let Some(start) = url_offset(value) else {
        // Inheriting a mask would create a dependency not in the reference graph.
        return if name == "mask" && value != "none" {
            Err(UNSUPPORTED)
        } else {
            Ok(None)
        };
    };
    if start != 0 {
        return Err(UNSUPPORTED);
    }
    let Some((inner, tail)) = value[4..].split_once(')') else {
        return Err(INVALID);
    };
    let kind = match name {
        "fill" | "stroke" => ReferenceKind::Gradient,
        "clip-path" => ReferenceKind::Clip,
        "mask" => ReferenceKind::Mask,
        "marker-start" => ReferenceKind::MarkerStart,
        "marker-mid" => ReferenceKind::MarkerMid,
        "marker-end" => ReferenceKind::MarkerEnd,
        "marker" => ReferenceKind::MarkerAll,
        _ => return Err(UNSUPPORTED),
    };
    if url_offset(tail).is_some() || (kind != ReferenceKind::Gradient && !tail.trim().is_empty()) {
        return Err(UNSUPPORTED);
    }
    let inner = inner.trim();
    let inner = inner
        .strip_prefix('\'')
        .and_then(|v| v.strip_suffix('\''))
        .or_else(|| inner.strip_prefix('"').and_then(|v| v.strip_suffix('"')))
        .unwrap_or(inner);
    Ok(Some((kind, fragment(inner.trim())?)))
}

struct CssNode<'a, 'input>(Node<'a, 'input>);

impl simplecss::Element for CssNode<'_, '_> {
    fn parent_element(&self) -> Option<Self> {
        self.0.parent_element().map(Self)
    }

    fn prev_sibling_element(&self) -> Option<Self> {
        self.0.prev_sibling_element().map(Self)
    }

    fn has_local_name(&self, name: &str) -> bool {
        self.0.tag_name().name() == name
    }

    fn attribute_matches(&self, name: &str, operator: simplecss::AttributeOperator<'_>) -> bool {
        self.0
            .attribute(name)
            .is_some_and(|value| operator.matches(value))
    }

    fn pseudo_class_matches(&self, class: simplecss::PseudoClass<'_>) -> bool {
        matches!(class, simplecss::PseudoClass::FirstChild)
            && self.0.prev_sibling_element().is_none()
    }
}

fn stylesheet<'a>(
    elements: &[Node<'a, '_>],
    depth: usize,
) -> Result<simplecss::StyleSheet<'a>, &'static str> {
    let mut sheet = simplecss::StyleSheet::new();
    let mut bytes = 0;
    for node in elements.iter().filter(|node| node.has_tag_name("style")) {
        if !matches!(node.attribute("type"), None | Some("text/css")) {
            return Err(UNSUPPORTED);
        }
        let Some(css) = node.text() else { continue };
        bytes += css.len();
        if bytes > 8192 {
            return Err(TOO_COMPLEX);
        }
        if css.contains(['@', '\\']) {
            return Err(UNSUPPORTED);
        }
        sheet.parse_more(css);
    }
    if sheet
        .rules
        .iter()
        .map(|rule| rule.declarations.len())
        .sum::<usize>()
        > 256
    {
        return Err(TOO_COMPLEX);
    }
    let mut work = 0_usize;
    for rule in &sheet.rules {
        // Bound recursion and descendant backtracking in simplecss. Display
        // separates combinators with spaces; quoted whitespace only overcounts.
        let selector = rule.selector.to_string();
        let mut words = 0;
        let mut paths = 1_usize;
        let mut previous_component = false;
        for word in selector.split_ascii_whitespace() {
            words += 1;
            let component = !matches!(word, ">" | "+");
            if component && previous_component {
                paths = paths.saturating_mul(depth);
            }
            previous_component = component;
        }
        work = work.saturating_add(
            paths
                .saturating_mul(selector.len())
                .saturating_mul(elements.len()),
        );
        if words > 4 || work > 24_000_000 {
            return Err(TOO_COMPLEX);
        }
        for declaration in &rule.declarations {
            reference("", declaration.name, declaration.value)?;
        }
    }
    Ok(sheet)
}

#[derive(Default)]
struct Dependencies {
    work: usize,
    edges: Vec<(usize, usize)>,
}

fn validate(doc: &Document<'_>) -> Result<(), &'static str> {
    if doc.descendants().any(|node| node.is_pi()) {
        return Err(UNSUPPORTED);
    }
    let elements: Vec<_> = doc.descendants().filter(Node::is_element).collect();
    let mut ids = HashMap::new();
    let mut indices = HashMap::with_capacity(elements.len());
    let mut depth = 1;
    for (index, &node) in elements.iter().enumerate() {
        let tag = node.tag_name().name();
        if !matches!(node.tag_name().namespace(), None | Some(SVG_NS))
            || !(is_shape(tag)
                || is_gradient(tag)
                || matches!(
                    tag,
                    "svg"
                        | "g"
                        | "defs"
                        | "symbol"
                        | "use"
                        | "text"
                        | "tspan"
                        | "textPath"
                        | "title"
                        | "desc"
                        | "metadata"
                        | "style"
                        | "stop"
                        | "clipPath"
                        | "mask"
                        | "marker"
                ))
        {
            return Err(UNSUPPORTED);
        }
        if (is_shape(tag) || matches!(tag, "title" | "desc" | "metadata"))
            && node
                .children()
                .filter(Node::is_element)
                .any(|child| !is_shape(tag) || !matches!(child.tag_name().name(), "title" | "desc"))
        {
            return Err(UNSUPPORTED);
        }
        depth = depth.max(node.ancestors().take(MAX_DEPTH + 2).count());
        if depth > MAX_DEPTH + 1 {
            return Err(TOO_COMPLEX);
        }
        if let Some(id) = node.attribute("id")
            && ids.insert(id, index).is_some()
        {
            return Err(INVALID);
        }
        indices.insert(node.id(), index);
    }
    let sheet = stylesheet(&elements, depth)?;
    let mut graph: Vec<_> = (0..elements.len())
        .map(|_| Dependencies::default())
        .collect();
    let mut text_bytes = 0;
    for (index, &node) in elements.iter().enumerate() {
        let tag = node.tag_name().name();
        let geometry = match tag {
            "path" => node.attribute("d"),
            "polyline" | "polygon" => node.attribute("points"),
            _ => None,
        }
        .unwrap_or_default();
        let text = if matches!(tag, "text" | "tspan" | "textPath") {
            node.children()
                .filter(Node::is_text)
                .filter_map(|child| child.text())
                .map(str::len)
                .sum()
        } else {
            0
        };
        text_bytes += text;
        if text_bytes > 16 * 1024 {
            return Err(TOO_COMPLEX);
        }
        graph[index].work = 1 + geometry.len() + text * 2;
        if let Some(parent) = node.parent_element() {
            graph[indices[&parent.id()]].edges.push((index, 1));
        }
        let mut refs = HashMap::new();
        let mut add = |name, value| -> Result<(), &'static str> {
            if let Some((kind, id)) = reference(tag, name, value)? {
                let &target = ids.get(id).ok_or(INVALID)?;
                let target_tag = elements[target].tag_name().name();
                let weight = reference_weight(kind, tag, target_tag, geometry)?;
                refs.insert((target, kind), weight);
            }
            Ok(())
        };
        for attr in node.attributes() {
            let name = attr.name();
            let value = attr.value();
            if name
                .get(..2)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case("on"))
                || !matches!(
                    (attr.namespace(), name),
                    (None, _) | (Some(XLINK_NS), "href") | (Some(XML_NS), "space" | "lang")
                )
            {
                return Err(UNSUPPORTED);
            }
            if name == "style" {
                if value.len() > 1024 || value.contains(['@', '\\']) {
                    return Err(UNSUPPORTED);
                }
                for decl in simplecss::DeclarationTokenizer::from(value) {
                    add(decl.name, decl.value)?;
                }
            } else {
                add(name, value)?;
            }
        }
        for rule in &sheet.rules {
            if rule.selector.matches(&CssNode(node)) {
                for decl in &rule.declarations {
                    add(decl.name, decl.value)?;
                }
            }
        }
        graph[index].edges.extend(
            refs.into_iter()
                .map(|((target, _), weight)| (target, weight)),
        );
    }
    // Work is charged for every instantiation, not once per ID, and includes
    // references reachable through children (e.g. use -> group -> use).
    expansion(0, 1, &graph, &mut vec![Visit::Unseen; graph.len()])?;
    Ok(())
}

fn reference_weight(
    kind: ReferenceKind,
    tag: &str,
    target: &str,
    geometry: &str,
) -> Result<usize, &'static str> {
    let weight = match kind {
        ReferenceKind::Use => {
            if !(is_shape(target) || matches!(target, "g" | "symbol" | "svg" | "text" | "use")) {
                return Err(UNSUPPORTED);
            }
            1
        }
        ReferenceKind::Gradient if is_gradient(target) => 1,
        ReferenceKind::Clip if target == "clipPath" => 1,
        ReferenceKind::Mask if target == "mask" => 1,
        ReferenceKind::TextPath if target == "path" => 1,
        kind @ (ReferenceKind::MarkerStart
        | ReferenceKind::MarkerMid
        | ReferenceKind::MarkerEnd
        | ReferenceKind::MarkerAll)
            if is_shape(tag) && target == "marker" =>
        {
            // CSS markers inherit. Restrict their attachment to concrete shapes so
            // both cycles and the number of instances can be checked before usvg.
            let ends = 1 + geometry
                .bytes()
                .filter(|byte| matches!(byte, b'M' | b'm'))
                .count();
            // A path command can generate multiple vertices (notably arcs).
            let mids = (2 * geometry.len()).max(16);
            match kind {
                ReferenceKind::MarkerStart | ReferenceKind::MarkerEnd => ends,
                ReferenceKind::MarkerMid => mids,
                _ => 2 * ends + mids,
            }
        }
        _ => return Err(UNSUPPORTED),
    };
    Ok(weight)
}

#[derive(Clone, Copy)]
enum Visit {
    Unseen,
    InProgress,
    Done { work: usize, height: usize },
}

fn expansion(
    index: usize,
    depth: usize,
    graph: &[Dependencies],
    visited: &mut [Visit],
) -> Result<(usize, usize), &'static str> {
    if depth > MAX_DEPTH {
        return Err(TOO_COMPLEX);
    }
    match visited[index] {
        Visit::InProgress => return Err("Recursive SVG reference"),
        Visit::Done { work, height } => {
            return if depth + height - 1 <= MAX_DEPTH {
                Ok((work, height))
            } else {
                Err(TOO_COMPLEX)
            };
        }
        Visit::Unseen => visited[index] = Visit::InProgress,
    }
    let mut work = graph[index].work;
    let mut height = 1;
    for &(target, count) in &graph[index].edges {
        let (nested, nested_height) = expansion(target, depth + 1, graph, visited)?;
        work = work.saturating_add(nested.saturating_mul(count));
        height = height.max(nested_height + 1);
        if work > MAX_WORK {
            return Err(TOO_COMPLEX);
        }
    }
    if work > MAX_WORK {
        return Err(TOO_COMPLEX);
    }
    visited[index] = Visit::Done { work, height };
    Ok((work, height))
}

fn raster_size(size: usvg::Size) -> (u32, u32, f64) {
    let w = f64::from(size.width());
    let h = f64::from(size.height());
    let scale = 6.0_f64
        .min(MAX_EDGE / w.max(h))
        .min((MAX_PIXELS / (w * h)).sqrt());
    let (width, height) = ((w * scale).floor().max(1.0), (h * scale).floor().max(1.0));
    (
        width as u32,
        height as u32,
        (width / w).min(height / h).min(scale),
    )
}

#[derive(Clone, Copy)]
struct RasterBounds {
    surface: tiny_skia::IntRect,
    max_layer: tiny_skia::IntRect,
}

impl RasterBounds {
    fn area(self) -> f64 {
        f64::from(self.surface.width()) * f64::from(self.surface.height())
    }

    fn paint_area(self, bounds: tiny_skia::Rect, transform: tiny_skia::Transform) -> f64 {
        let Some(bounds) = bounds
            .transform(transform)
            .and_then(|rect| rect.outset(1.0, 1.0))
        else {
            return self.area();
        };
        let width = (bounds.right().ceil().min(self.surface.right() as f32)
            - bounds.left().floor().max(self.surface.left() as f32))
        .max(0.0);
        let height = (bounds.bottom().ceil().min(self.surface.bottom() as f32)
            - bounds.top().floor().max(self.surface.top() as f32))
        .max(0.0);
        f64::from(width) * f64::from(height)
    }

    fn layer(
        self,
        group: &usvg::Group,
        transform: tiny_skia::Transform,
    ) -> Option<(Self, tiny_skia::Transform)> {
        // Mirror resvg's unfiltered layer bounds and rebase. Mask subtrees are
        // drawn in this layer's coordinates, not the document's abs_transform.
        let bbox = group.layer_bounding_box().transform(transform)?;
        let layer = tiny_skia::IntRect::from_xywh(
            (bbox.x().floor() as i32).checked_sub(2)?,
            (bbox.y().floor() as i32).checked_sub(2)?,
            (bbox.width().ceil() as u32).checked_add(4)?,
            (bbox.height().ceil() as u32).checked_add(4)?,
        )?
        .intersect(&self.max_layer)?;
        let dx = bbox.x() - (bbox.x() - layer.x() as f32);
        let dy = bbox.y() - (bbox.y() - layer.y() as f32);
        Some((
            Self {
                surface: layer.translate_to(0, 0)?,
                ..self
            },
            tiny_skia::Transform::from_translate(-dx, -dy).pre_concat(transform),
        ))
    }
}

#[derive(Default)]
struct RasterWork {
    pixels: f64,
    dashes: f64,
}

impl RasterWork {
    fn check(&self, layers: f64) -> Result<(), &'static str> {
        if self.pixels > 110_000_000.0 || layers > 12_000_000.0 || self.dashes > 120_000.0 {
            return Err(TOO_COMPLEX);
        }
        Ok(())
    }
}

fn inspect_group(
    group: &usvg::Group,
    raster: RasterBounds,
    transform: tiny_skia::Transform,
    layers: f64,
    work: &mut RasterWork,
) -> Result<(), &'static str> {
    let transform = transform.pre_concat(group.transform());
    if !group.should_isolate() {
        return inspect_children(group, raster, transform, layers, work);
    }
    let Some((raster, transform)) = raster.layer(group, transform) else {
        return Ok(()); // resvg will skip this group without allocating a layer.
    };
    let area = raster.area();
    let layers = layers + area;
    work.pixels += 2.0 * area;
    work.check(layers)?;
    inspect_children(group, raster, transform, layers, work)?;
    if let Some(clip) = group.clip_path() {
        inspect_clip(clip, area, layers, work)?;
    }
    if let Some(mask) = group.mask() {
        inspect_mask(mask, raster, transform, layers, work)?;
    }
    Ok(())
}

fn inspect_children(
    group: &usvg::Group,
    raster: RasterBounds,
    transform: tiny_skia::Transform,
    layers: f64,
    work: &mut RasterWork,
) -> Result<(), &'static str> {
    for child in group.children() {
        match child {
            usvg::Node::Group(group) => inspect_group(group, raster, transform, layers, work)?,
            usvg::Node::Text(text) => {
                inspect_group(text.flattened(), raster, transform, layers, work)?;
            }
            usvg::Node::Path(path) if path.is_visible() => {
                work.pixels += raster.paint_area(path.stroke_bounding_box(), transform);
                if let Some(dashes) = path.stroke().and_then(usvg::Stroke::dasharray) {
                    // The control polygon bounds the length of each curve. Double
                    // it to include closing edges not stored in the point list.
                    let length: f64 = path
                        .data()
                        .points()
                        .windows(2)
                        .map(|pair| {
                            let dx = f64::from(pair[0].x) - f64::from(pair[1].x);
                            let dy = f64::from(pair[0].y) - f64::from(pair[1].y);
                            dx.hypot(dy)
                        })
                        .sum();
                    work.dashes +=
                        length * dashes.len() as f64 / f64::from(dashes.iter().sum::<f32>());
                }
                work.check(layers)?;
            }
            usvg::Node::Image(_) => return Err(UNSUPPORTED),
            _ => {}
        }
    }
    Ok(())
}

fn inspect_mask(
    mut mask: &usvg::Mask,
    raster: RasterBounds,
    transform: tiny_skia::Transform,
    mut layers: f64,
    work: &mut RasterWork,
) -> Result<(), &'static str> {
    let area = raster.area();
    loop {
        if !mask.root().has_children() {
            work.pixels += area; // resvg clears the masked layer and returns.
            return work.check(layers);
        }
        // resvg allocates a color pixmap and a one-byte-per-pixel alpha buffer
        // matching the masked layer, not the (possibly huge) mask region.
        // Charge the full-layer clears, region clipping, conversion and apply.
        work.pixels += 6.0 * area;
        let peak = layers + 1.25 * area;
        work.check(peak)?;
        inspect_children(mask.root(), raster, transform, peak, work)?;
        let Some(next) = mask.mask() else {
            return Ok(());
        };
        // While rendering a linked mask, the preceding color pixmap stays live.
        layers += area;
        mask = next;
    }
}

fn inspect_clip(
    clip: &usvg::ClipPath,
    area: f64,
    layers: f64,
    work: &mut RasterWork,
) -> Result<(), &'static str> {
    let layers = layers + 1.25 * area;
    work.pixels += 2.0 * area;
    work.check(layers)?;
    inspect_clip_group(clip.root(), area, layers, work)?;
    if let Some(next) = clip.clip_path() {
        inspect_clip(next, area, layers, work)?;
    }
    Ok(())
}

fn inspect_clip_group(
    group: &usvg::Group,
    area: f64,
    layers: f64,
    work: &mut RasterWork,
) -> Result<(), &'static str> {
    for child in group.children() {
        match child {
            usvg::Node::Group(group) => {
                let mut layers = layers;
                if let Some(clip) = group.clip_path() {
                    layers += area;
                    work.pixels += 2.0 * area;
                    inspect_clip(clip, area, layers, work)?;
                }
                inspect_clip_group(group, area, layers, work)?;
            }
            usvg::Node::Text(text) => inspect_clip_group(text.flattened(), area, layers, work)?,
            usvg::Node::Path(_) => {
                work.pixels += area;
                work.check(layers)?;
            }
            usvg::Node::Image(_) => return Err(UNSUPPORTED),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const THEME: Palette = Palette {
        fg: 0xe1eafa,
        muted: 0x667c99,
        border: 0x32445a,
        surface: 0x102030,
        accent: 0x33a3f3,
        success: 0x66cb77,
        warning: 0xffca44,
        error: 0xff4577,
        series: [0x101010, 0x202020, 0x303030, 0x404040, 0x505050, 0x606060],
    };

    fn raster(source: &str, palette: Palette) -> tiny_skia::Pixmap {
        tiny_skia::Pixmap::decode_png(&render(source, palette).unwrap()).unwrap()
    }

    fn rgb(pixels: &tiny_skia::Pixmap, x: u32, y: u32) -> u32 {
        let p = pixels.pixel(x, y).unwrap();
        assert_eq!(p.alpha(), 255);
        (u32::from(p.red()) << 16) | (u32::from(p.green()) << 8) | u32::from(p.blue())
    }

    #[test]
    fn width_only_document_preserves_aspect_ratio_and_draws_bundled_text() {
        let pixels = raster(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="595" viewBox="0 0 595 770">
              <text x="20" y="60" fill="currentColor" font-size="40" font-family="Arial, Helvetica, sans-serif">Quarterly report</text>
              <text x="20" y="130" fill="currentColor" font-size="40" font-family="monospace">12:34 UTC</text>
              <rect y="769" width="595" height="1" fill="currentColor"/>
            </svg>"#,
            THEME,
        );
        let scale = f64::from(pixels.height()) / 770.0;
        assert!(scale > 2.0);
        assert!((f64::from(pixels.width()) - 595.0 * scale).abs() <= 1.0);
        for (top, bottom) in [(10.0, 75.0), (85.0, 145.0)] {
            let rows = (top * scale) as usize * pixels.width() as usize
                ..(bottom * scale) as usize * pixels.width() as usize;
            assert!(pixels.pixels()[rows].iter().any(|p| p.alpha() == 255));
        }
        assert_eq!(
            rgb(&pixels, pixels.width() / 2, pixels.height() - 2),
            THEME.fg
        );
    }

    #[test]
    fn palette_and_inherited_colors_render_with_static_css() {
        let source = r#"<svg width="40" height="10">
          <style>
            <![CDATA[.paper { fill: var(--surface, rgb(1, 2, 3)); } .series { fill: var(--c6); }]]>
          </style>
          <rect class="paper" width="10" height="10"/>
          <rect class="series" x="10" width="10" height="10"/>
          <g style="color: var( --accent )">
            <rect x="20" width="10" height="10" fill="currentColor"/>
            <svg x="30" width="10" height="10" viewBox="0 0 10 10" color="orange">
              <rect width="10" height="10" fill="currentColor"/>
            </svg>
          </g>
        </svg>"#;
        let original = raster(source, THEME);
        for (column, expected) in [THEME.surface, THEME.series[5], THEME.accent, 0xffa500]
            .into_iter()
            .enumerate()
        {
            assert_eq!(
                rgb(
                    &original,
                    original.width() * (column as u32 * 2 + 1) / 8,
                    original.height() / 2
                ),
                expected
            );
        }
        let other = raster(
            source,
            Palette {
                accent: 0x8617ca,
                ..THEME
            },
        );
        assert_eq!(
            rgb(&other, other.width() * 5 / 8, other.height() / 2),
            0x8617ca
        );
    }

    #[test]
    fn local_gradients_markers_and_use_are_drawn() {
        let pixels = raster(
            r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" viewBox="0 0 100 40">
              <style>.arrow { marker-end: url(#arrow); }</style>
              <defs>
                <linearGradient id="g"><stop stop-color="var(--success)"/><stop offset="1" stop-color="var(--error)"/></linearGradient>
                <linearGradient id="gradient" xlink:href="#g"/>
                <marker id="arrow" markerUnits="userSpaceOnUse" markerWidth="10" markerHeight="10" refX="5" refY="5" orient="auto"><path d="M0 0L10 5L0 10Z" fill="var(--warning)"/></marker>
                <rect id="bar" width="100" height="12" fill="url(#gradient)"/>
              </defs>
              <use href="#bar"/>
              <path class="arrow" d="M5 25H90" stroke="currentColor"/>
            </svg>"##,
            THEME,
        );
        let (left, right) = (rgb(&pixels, 6, 36), rgb(&pixels, 594, 36));
        assert!((left >> 16) < (right >> 16));
        assert_eq!(rgb(&pixels, 540, 150), THEME.warning);
    }

    #[test]
    fn heatmap_labels_render_through_a_themed_luminance_mask() {
        let source = r##"<svg width="100" height="40" font-family="sans-serif">
          <defs><mask id="chart-ink">
            <rect x="-10000" y="-10000" width="20000" height="20000" fill="var(--fg)"/>
          </mask></defs>
          <g transform="translate(10 5)">
            <rect width="35" height="30" rx="3" fill="var(--c1)"/>
            <text mask="url(#chart-ink)" x="17.5" y="22" text-anchor="middle" font-size="22" fill="var(--surface)">9</text>
          </g>
        </svg>"##;
        let pixel_palette = Palette {
            fg: 0xffffff,
            surface: 0xf0f0f0,
            ..THEME
        };
        let visible = raster(source, pixel_palette);
        let hidden = raster(
            source,
            Palette {
                fg: 0,
                ..pixel_palette
            },
        );
        assert_eq!(rgb(&visible, 70, 40), THEME.series[0]);
        let label_pixels = || (45..174).flat_map(|y| (80..250).map(move |x| (x, y)));
        assert!(label_pixels().any(|(x, y)| rgb(&visible, x, y) == pixel_palette.surface));
        assert!(label_pixels().all(|(x, y)| rgb(&hidden, x, y) == THEME.series[0]));
    }

    #[test]
    fn rejects_active_expensive_and_recursive_sources() {
        for body in [
            "<script/>",
            "<rect onclick='run()'/>",
            "<image href='file:///tmp/picture.png'/>",
            "<image href='data:image/png;base64,AA=='/>",
            "<use href='https://example.invalid/shape.svg#a'/>",
            "<style>@import 'https://example.invalid/style.css';</style>",
            "<rect style='filter:blur(1px)'/>",
            "<rect fill='url(&#35;unknown)'/>",
            "<g id='loop'><use href='#loop'/></g>",
            "<linearGradient id='a' href='#b'/><linearGradient id='b' href='#a'/>",
            "<style>.bad { marker-end:url(#m) }</style><marker id='m'><path class='bad' d='M0 0h1'/></marker>",
            "<clipPath id='a'><g clip-path='url(#b)'/></clipPath><clipPath id='b' clip-path='url(#a)'/>",
            "<g clip-path='url(#a)'><clipPath id='a' clip-path='inherit'/></g>",
            "<rect mask='url(file:///tmp/mask.svg#paint)'/>",
            "<style>.m { mask:url(https://example.invalid/mask.svg#ink) }</style>",
            "<rect mask='url(#a) url(#b)'/>",
            "<defs><rect id='a'/></defs><rect mask='url(#a)'/>",
            "<defs><mask id='a'/></defs><g mask='url(#a)'><rect mask='inherit'/></g>",
            "<style>.m { mask:url(#a) }</style><mask id='a'><rect class='m'/></mask>",
            "<defs><mask id='a' mask='url(#b)'/><mask id='b' mask='url(#c)'/><mask id='c' mask='url(#a)'/></defs>",
            "<defs><mask id='a'><use href='#shape'/></mask><rect id='shape' mask='url(#a)'/></defs>",
        ] {
            let source = format!("<svg width='10' height='10'>{body}</svg>");
            assert!(render(&source, THEME).is_err(), "rendered {source}");
        }
        let dtd = "<!DOCTYPE svg [<!ENTITY x SYSTEM 'file:///tmp/picture.svg'>]><svg>&x;</svg>";
        assert!(render(dtd, THEME).is_err());
        let source = format!("<svg><desc>{}</desc></svg>", "x".repeat(MAX_SOURCE));
        assert_eq!(render(&source, THEME), Err(TOO_COMPLEX));
    }

    #[test]
    fn degenerate_transformed_mask_regions_fall_back() {
        let source = "<svg width='100' height='10'><defs>\
                      <mask id='tiny' x='0' y='0' width='.000000001' height='1'>\
                      <rect width='100' height='10' fill='white'/></mask></defs>\
                      <rect x='50' width='10' height='10' mask='url(#tiny)'/></svg>";
        assert_eq!(render(source, THEME), Err(INVALID));
    }

    #[test]
    fn mask_expansion_and_intermediate_rasters_obey_existing_limits() {
        let start = "<svg width='1000' height='1000'><defs>";
        let mut source = String::from(start);
        source.push_str("<mask id='m0'><rect width='10' height='10'/></mask>");
        for level in 1..19 {
            write!(
                source,
                "<mask id='m{level}' mask='url(#m{prev})'><rect mask='url(#m{prev})'/></mask>",
                prev = level - 1
            )
            .unwrap();
        }
        source.push_str("</defs><rect width='10' height='10' mask='url(#m18)'/></svg>");
        assert_eq!(render(&source, THEME), Err(TOO_COMPLEX));

        let masked = "<rect width='1000' height='1000' mask='url(#ink)'/>";
        let source = format!(
            "{start}<mask id='ink'><g transform='scale(400)' opacity='.5'>\
             <rect x='-100' y='-100' width='200' height='200' fill='white'/></g>\
             </mask></defs>{masked}</svg>"
        );
        assert_eq!(render(&source, THEME), Err(TOO_COMPLEX));

        let mask_content = "<rect width='1000' height='1000' fill='white'/>";
        let source = format!(
            "{start}<mask id='ink'>{mask_content}</mask></defs>{}</svg>",
            masked.repeat(5)
        );
        assert_eq!(render(&source, THEME), Err(TOO_COMPLEX));

        let source = format!(
            "{start}<mask id='ink' mask='url(#a)'>{mask_content}</mask>\
             <mask id='a' mask='url(#b)'>{mask_content}</mask>\
             <mask id='b' mask='url(#c)'>{mask_content}</mask>\
             <mask id='c'>{mask_content}</mask></defs>{masked}</svg>"
        );
        assert_eq!(render(&source, THEME), Err(TOO_COMPLEX));
    }

    #[test]
    fn expanded_references_and_pixel_work_have_independent_limits() {
        let mut source =
            String::from("<svg viewBox='0 0 16 16'><defs><rect id='n0' width='5' height='5'/>");
        for level in 1..19 {
            write!(
                source,
                "<g id='n{level}'><use href='#n{prev}'/><use href='#n{prev}'/></g>",
                prev = level - 1
            )
            .unwrap();
        }
        source.push_str("</defs><use href='#n18'/></svg>");
        assert_eq!(render(&source, THEME), Err(TOO_COMPLEX));
        let layers = "<rect width='1000' height='1000'/>".repeat(80);
        let source = format!("<svg width='1000' height='1000'>{layers}</svg>");
        assert_eq!(render(&source, THEME), Err(TOO_COMPLEX));
        let dashed = "<svg viewBox='0 0 1000 1000'><path d='M0 0L1000 1000' stroke='black' stroke-dasharray='.001 .001'/></svg>";
        assert_eq!(render(dashed, THEME), Err(TOO_COMPLEX));
        let pixels = raster(
            "<svg viewBox='0 0 20000 20000'><rect width='20000' height='20000' fill='red'/></svg>",
            THEME,
        );
        assert!(f64::from(pixels.width()) * f64::from(pixels.height()) <= MAX_PIXELS);
        assert_eq!(
            rgb(&pixels, pixels.width() / 2, pixels.height() / 2),
            0xff0000
        );
    }
}
