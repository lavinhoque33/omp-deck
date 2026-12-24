//! What is drawn on a picture, and the picture that comes out of it.
//!
//! Marks are kept in pixels of the whole picture. The exported picture is built from the pixels the
//! user looked at, never from a second read of the file. A redaction replaces its pixels, so nothing
//! of what was under it is in the result: no blur, no transparency, no layer, no metadata.
use std::{
    path::Path,
    sync::{Arc, LazyLock},
};

use gpui::RenderImage;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, RgbaImage};
use resvg::{
    tiny_skia::{
        Color, ColorU8, FillRule, LineCap, LineJoin, Paint, Path as Shape, PathBuilder, Pixmap,
        PixmapMut, PixmapPaint, PremultipliedColorU8, Rect, Stroke, Transform,
    },
    usvg,
};

pub(super) const RED: [u8; 3] = [255, 66, 84];
/// The edge that tells a redaction from a black part of the picture.
pub(super) const REDACTION_EDGE: u8 = 0x78;
const MAX_PIXELS: u64 = 16_000_000;

/// A place in the picture. Whole numbers are pixel corners.
pub(super) type At = (f32, f32);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Area {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl Area {
    /// Every pixel of `self` that a drag from `a` to `b` touches, even in part.
    pub(super) fn touched(self, a: At, b: At) -> Option<Area> {
        let span = |a: f32, b: f32, start: u32, len: u32| {
            let from = a.min(b).floor().max(start as f32) as u32;
            let to = a.max(b).ceil().min((start + len) as f32) as u32;
            (to > from).then(|| (from, to - from))
        };
        let (x, w) = span(a.0, b.0, self.x, self.w)?;
        let (y, h) = span(a.1, b.1, self.y, self.h)?;
        Some(Area { x, y, w, h })
    }

    pub(super) fn clamp(self, at: At) -> At {
        (
            at.0.clamp(self.x as f32, (self.x + self.w) as f32),
            at.1.clamp(self.y as f32, (self.y + self.h) as f32),
        )
    }

    /// What sizes of lines and letters go by: the shorter side.
    fn unit(self) -> f32 {
        self.w.min(self.h) as f32
    }

    pub(super) fn line_width(self) -> f32 {
        (self.unit() * 0.005).max(2.)
    }

    pub(super) fn text_size(self) -> f32 {
        (self.unit() * 0.03).max(14.)
    }
}

/// Text as it will be in the picture, so the editor shows what is sent.
#[derive(Clone)]
pub(super) struct Stamp {
    pixels: Arc<Pixmap>,
    pub shown: Arc<RenderImage>,
}

#[derive(Clone)]
pub(super) enum Mark {
    Line { points: Vec<At>, width: f32 },
    Arrow { from: At, to: At, width: f32 },
    Frame { area: Area, width: f32 },
    Text { at: (i32, i32), stamp: Stamp },
    Redact(Area),
    Crop(Area),
}

/// The part of the picture that is left.
pub(super) fn kept(whole: Area, marks: &[Mark]) -> Area {
    marks
        .iter()
        .rev()
        .find_map(|mark| match mark {
            Mark::Crop(area) => Some(*area),
            _ => None,
        })
        .unwrap_or(whole)
}

/// The end of the shaft and the corners of the head, tip first.
pub(super) fn arrow(from: At, to: At, width: f32) -> (At, [At; 3]) {
    let (dx, dy) = (to.0 - from.0, to.1 - from.1);
    let length = dx.hypot(dy).max(f32::EPSILON);
    let (dx, dy) = (dx / length, dy / length);
    let head = (width * 5.).min(length);
    let half = head * 0.45;
    let base = (to.0 - dx * head, to.1 - dy * head);
    // The shaft ends inside the head, not at its edge.
    let end = (to.0 - dx * head * 0.8, to.1 - dy * head * 0.8);
    (
        end,
        [
            to,
            (base.0 - dy * half, base.1 + dx * half),
            (base.0 + dy * half, base.1 - dx * half),
        ],
    )
}

fn reader(path: &Path) -> anyhow::Result<ImageReader<std::io::BufReader<std::fs::File>>> {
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
            Some(ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP)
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

/// The picture upright, as pixels both the editor and the export use.
pub(super) fn open(path: &Path) -> anyhow::Result<Arc<RenderImage>> {
    let mut decoder = reader(path)?.into_decoder()?;
    let (w, h) = decoder.dimensions();
    anyhow::ensure!(
        w > 0 && h > 0 && u64::from(w) * u64::from(h) <= MAX_PIXELS,
        "Image exceeds the annotation size limit"
    );
    let orientation = decoder.orientation()?;
    let mut picture = DynamicImage::from_decoder(decoder)?;
    picture.apply_orientation(orientation);
    let mut pixels = picture.into_rgba8();
    swap_red_and_blue(&mut pixels);
    Ok(Arc::new(RenderImage::new(vec![image::Frame::new(pixels)])))
}

pub(super) fn size(picture: &RenderImage) -> Area {
    let size = picture.size(0);
    Area {
        x: 0,
        y: 0,
        w: size.width.0.max(0) as u32,
        h: size.height.0.max(0) as u32,
    }
}

fn swap_red_and_blue(pixels: &mut RgbaImage) {
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
}

/// The bundled faces and the ones of this computer, for scripts the bundled ones do not have.
static FONTS: LazyLock<Arc<usvg::fontdb::Database>> = LazyLock::new(|| {
    let mut fonts = usvg::fontdb::Database::new();
    for face in desktop::bundled_fonts() {
        fonts.load_font_source(usvg::fontdb::Source::Binary(Arc::new(face)));
    }
    fonts.load_system_fonts();
    Arc::new(fonts)
});

/// Finding the fonts takes a moment. Do it while the user picks a place for the text.
pub(super) fn prepare_fonts() {
    LazyLock::force(&FONTS);
}

/// `text` in red with a light edge, readable on any picture. `None` when nothing of it can be drawn.
pub(super) fn write(text: &str, size: f32) -> Option<Stamp> {
    let mut escaped = String::with_capacity(text.len());
    for c in text.chars().filter(|c| !c.is_control()) {
        match c {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            c => escaped.push(c),
        }
    }
    let [r, g, b] = RED;
    let svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"8\" height=\"8\">\
         <text xml:space=\"preserve\" font-size=\"{size}\" fill=\"rgb({r},{g},{b})\" \
         stroke=\"#fff\" stroke-width=\"{}\" stroke-linejoin=\"round\" \
         paint-order=\"stroke\">{escaped}</text></svg>",
        size * 0.16,
    );
    let options = usvg::Options {
        font_family: "Inter".into(),
        fontdb: Arc::clone(&FONTS),
        ..Default::default()
    };
    let tree = usvg::Tree::from_str(&svg, &options).ok()?;
    let edge = tree.root().abs_stroke_bounding_box();
    let side = |length: f32| (length.ceil() as u32).checked_add(2);
    if edge.width() < 1. || edge.height() < 1. {
        return None;
    }
    let mut pixels = Pixmap::new(side(edge.width())?, side(edge.height())?)?;
    resvg::render(
        &tree,
        Transform::from_translate(1. - edge.x(), 1. - edge.y()),
        &mut pixels.as_mut(),
    );
    let mut shown = RgbaImage::from_raw(
        pixels.width(),
        pixels.height(),
        pixels.clone().take_demultiplied(),
    )?;
    swap_red_and_blue(&mut shown);
    Some(Stamp {
        pixels: Arc::new(pixels),
        shown: Arc::new(RenderImage::new(vec![image::Frame::new(shown)])),
    })
}

/// The part of the picture that is left, with everything drawn on it in the order it was drawn.
pub(super) fn flatten(picture: &RenderImage, marks: &[Mark]) -> anyhow::Result<RgbaImage> {
    let whole = size(picture);
    let view = kept(whole, marks);
    let source = picture.as_bytes(0).unwrap_or_default();
    let (row, from, len) = (
        whole.w as usize * 4,
        view.x as usize * 4,
        view.w as usize * 4,
    );
    let mut data = Vec::with_capacity(len * view.h as usize);
    for line in source
        .chunks_exact(row)
        .skip(view.y as usize)
        .take(view.h as usize)
    {
        for &[b, g, r, a] in line[from..from + len].as_chunks::<4>().0 {
            let c = ColorU8::from_rgba(r, g, b, a).premultiply();
            data.extend([c.red(), c.green(), c.blue(), c.alpha()]);
        }
    }
    let mut canvas = PixmapMut::from_bytes(&mut data, view.w, view.h)
        .ok_or_else(|| anyhow::anyhow!("The picture is empty"))?;
    for mark in marks {
        draw(&mut canvas, view, mark);
    }
    for pixel in data.as_chunks_mut::<4>().0 {
        if pixel[3] != u8::MAX {
            let [r, g, b, a] = *pixel;
            let c = PremultipliedColorU8::from_rgba(r, g, b, a)
                .map_or(ColorU8::from_rgba(0, 0, 0, 0), |c| c.demultiply());
            *pixel = [c.red(), c.green(), c.blue(), c.alpha()];
        }
    }
    RgbaImage::from_raw(view.w, view.h, data)
        .ok_or_else(|| anyhow::anyhow!("The picture is incomplete"))
}

fn draw(canvas: &mut PixmapMut<'_>, view: Area, mark: &Mark) {
    let mut paint = Paint::default();
    let [r, g, b] = RED;
    paint.set_color(Color::from_rgba8(r, g, b, u8::MAX));
    let place = Transform::from_translate(-(view.x as f32), -(view.y as f32));
    let stroke = |width| Stroke {
        width,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Default::default()
    };
    match mark {
        Mark::Line { points, width } => {
            if let Some(path) = polyline(points) {
                canvas.stroke_path(&path, &paint, &stroke(*width), place, None);
            }
        }
        Mark::Arrow { from, to, width } => {
            let (end, head) = arrow(*from, *to, *width);
            if let Some(shaft) = polyline(&[*from, end]) {
                canvas.stroke_path(&shaft, &paint, &stroke(*width), place, None);
            }
            let mut path = PathBuilder::new();
            path.move_to(head[0].0, head[0].1);
            path.line_to(head[1].0, head[1].1);
            path.line_to(head[2].0, head[2].1);
            path.close();
            if let Some(path) = path.finish() {
                canvas.fill_path(&path, &paint, FillRule::Winding, place, None);
            }
        }
        Mark::Frame { area, width } => {
            let (x, y, w, h) = (area.x as f32, area.y as f32, area.w as f32, area.h as f32);
            let mut path = PathBuilder::new();
            if let Some(outer) = Rect::from_xywh(x, y, w, h) {
                path.push_rect(outer);
            }
            if let Some(inner) =
                Rect::from_xywh(x + width, y + width, w - width * 2., h - width * 2.)
            {
                path.push_rect(inner);
            }
            if let Some(path) = path.finish() {
                canvas.fill_path(&path, &paint, FillRule::EvenOdd, place, None);
            }
        }
        Mark::Text { at, stamp } => canvas.draw_pixmap(
            at.0 - view.x as i32,
            at.1 - view.y as i32,
            stamp.pixels.as_ref().as_ref(),
            &PixmapPaint::default(),
            Transform::identity(),
            None,
        ),
        Mark::Redact(area) => redact(canvas, view, *area),
        Mark::Crop(_) => {}
    }
}

fn polyline(points: &[At]) -> Option<Shape> {
    let mut path = PathBuilder::new();
    let (&(x, y), rest) = points.split_first()?;
    path.move_to(x, y);
    if rest.is_empty() {
        // Round ends make a dot of it.
        path.line_to(x + 0.01, y);
    }
    for &(x, y) in rest {
        path.line_to(x, y);
    }
    path.finish()
}

/// Writes the pixels themselves: no blending, so nothing below can shine through.
fn redact(canvas: &mut PixmapMut<'_>, view: Area, area: Area) {
    let Some(shown) = view.touched(
        (area.x as f32, area.y as f32),
        ((area.x + area.w) as f32, (area.y + area.h) as f32),
    ) else {
        return;
    };
    let edge = redaction_edge(area);
    let row = view.w as usize * 4;
    let data = canvas.data_mut();
    for y in shown.y..shown.y + shown.h {
        let start = (y - view.y) as usize * row + (shown.x - view.x) as usize * 4;
        let line = &mut data[start..start + shown.w as usize * 4];
        let rim = y - area.y < edge || area.y + area.h - y <= edge;
        for (x, pixel) in (shown.x..).zip(line.as_chunks_mut::<4>().0) {
            let rim = rim || x - area.x < edge || area.x + area.w - x <= edge;
            let tone = if rim { REDACTION_EDGE } else { 0 };
            *pixel = [tone, tone, tone, u8::MAX];
        }
    }
}

/// How many pixels the visible edge of a redaction takes. Small ones are plain black.
pub(super) fn redaction_edge(area: Area) -> u32 {
    let side = area.w.min(area.h);
    if side < 8 { 0 } else { (side / 40).clamp(1, 3) }
}

/// A PNG. A large photo that would be too big as one becomes a JPEG.
pub(super) fn encode(pixels: RgbaImage, limit: u64) -> anyhow::Result<(Vec<u8>, &'static str)> {
    let mut picture = DynamicImage::ImageRgba8(pixels);
    let opaque = picture
        .as_rgba8()
        .is_some_and(|p| p.pixels().all(|p| p[3] == u8::MAX));
    if opaque {
        picture = DynamicImage::ImageRgb8(picture.into_rgb8());
    }
    let mut png = std::io::Cursor::new(Vec::new());
    picture.write_to(&mut png, ImageFormat::Png)?;
    let png = png.into_inner();
    if png.len() as u64 <= limit || !opaque {
        return Ok((png, "png"));
    }
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 92).encode_image(&picture)?;
    Ok((jpeg, "jpg"))
}

#[cfg(test)]
mod tests {
    use super::{Area, Mark, RED, REDACTION_EDGE, arrow, encode, flatten, kept, open, size, write};
    use gpui::RenderImage;
    use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};

    const SECRET: [u8; 4] = [10, 200, 30, 255];

    fn picture(pixels: RgbaImage) -> RenderImage {
        let mut pixels = pixels;
        super::swap_red_and_blue(&mut pixels);
        RenderImage::new(vec![image::Frame::new(pixels)])
    }

    #[test]
    fn a_redaction_leaves_nothing_of_the_pixels_it_touches() {
        // A different colour per pixel, so any trace of the original would show.
        let source = RgbaImage::from_fn(60, 40, |x, y| {
            Rgba([
                (x * 4) as u8,
                (y * 6) as u8,
                150,
                if x < 30 { 255 } else { 90 },
            ])
        });
        let whole = size(&picture(source.clone()));
        // Dragged from inside one pixel to inside another: both are covered in full.
        let area = whole.touched((40.7, 30.2), (10.4, 5.9)).unwrap();
        assert_eq!((area.x, area.y, area.w, area.h), (10, 5, 31, 26));
        let out = flatten(&picture(source.clone()), &[Mark::Redact(area)]).unwrap();
        for (x, y, pixel) in out.enumerate_pixels() {
            let inside = (10..41).contains(&x) && (5..31).contains(&y);
            if inside {
                assert!(
                    [Rgba([0, 0, 0, 255]), {
                        let t = REDACTION_EDGE;
                        Rgba([t, t, t, 255])
                    }]
                    .contains(pixel),
                    "{x},{y}: {pixel:?}"
                );
            } else if x < 30 {
                assert_eq!(pixel, source.get_pixel(x, y));
            }
        }
        // Two pictures that differ only under the box come out as the same file.
        let mut other = source.clone();
        for y in 5..31 {
            for x in 10..41 {
                other.put_pixel(x, y, Rgba(SECRET));
            }
        }
        let file = |p: RgbaImage| {
            encode(
                flatten(&picture(p), &[Mark::Redact(area)]).unwrap(),
                u64::MAX,
            )
            .unwrap()
            .0
        };
        assert_eq!(file(source), file(other));
    }

    #[test]
    fn a_crop_keeps_only_its_pixels_and_marks_stay_where_they_were() {
        let mut source = RgbaImage::from_pixel(64, 32, Rgba([255; 4]));
        source.put_pixel(3, 3, Rgba(SECRET));
        let picture = picture(source);
        let whole = size(&picture);
        let area = whole.touched((8., 4.), (40., 24.)).unwrap();
        let marks = [
            Mark::Line {
                points: vec![(10., 14.), (30., 14.)],
                width: 4.,
            },
            Mark::Crop(area),
            Mark::Redact(Area {
                x: 0,
                y: 20,
                w: 20,
                h: 12,
            }),
        ];
        assert_eq!(kept(whole, &marks), area);
        let out = flatten(&picture, &marks).unwrap();
        assert_eq!(out.dimensions(), (32, 20));
        assert!(!out.pixels().any(|p| p.0 == SECRET));
        let red = Rgba([RED[0], RED[1], RED[2], 255]);
        assert_eq!(*out.get_pixel(12, 10), red);
        assert_eq!(*out.get_pixel(12, 5), Rgba([255; 4]));
        // The box began left of the crop and ends below it.
        assert_eq!(*out.get_pixel(5, 19), Rgba([0, 0, 0, 255]));
        assert_eq!(*out.get_pixel(12, 19), Rgba([255; 4]));
        // Undoing the crop brings the rest back.
        assert_eq!(kept(whole, &marks[..1]), whole);
    }

    #[test]
    fn arrows_frames_and_text_are_drawn_and_later_marks_lie_on_top() {
        let white = Rgba([255; 4]);
        let picture = picture(RgbaImage::from_pixel(200, 100, white));
        let red = Rgba([RED[0], RED[1], RED[2], 255]);
        let (end, head) = arrow((20., 50.), (120., 50.), 4.);
        assert!(end.0 < 120. && end.0 > head[1].0);
        assert_eq!(head[0], (120., 50.));
        let out = flatten(
            &picture,
            &[
                Mark::Arrow {
                    from: (20., 50.),
                    to: (120., 50.),
                    width: 4.,
                },
                Mark::Frame {
                    area: Area {
                        x: 130,
                        y: 10,
                        w: 40,
                        h: 30,
                    },
                    width: 3.,
                },
            ],
        )
        .unwrap();
        assert_eq!(*out.get_pixel(60, 50), red);
        assert_eq!(*out.get_pixel(114, 50), red);
        assert_eq!(*out.get_pixel(60, 56), white);
        assert_eq!(*out.get_pixel(131, 20), red);
        assert_eq!(*out.get_pixel(150, 25), white, "a frame is not filled");

        let stamp = write("Look <here> & \"there\"", 20.).unwrap();
        assert!(stamp.pixels.width() > 100 && stamp.pixels.height() < 40);
        assert!(write(" \u{7}", 20.).is_none());
        let text = |after: &[Mark]| {
            let mut marks = vec![Mark::Text {
                at: (5, 5),
                stamp: stamp.clone(),
            }];
            marks.extend_from_slice(after);
            flatten(&picture, &marks).unwrap()
        };
        let reddish = |out: &RgbaImage| out.pixels().filter(|p| **p == red).count();
        assert!(reddish(&text(&[])) > 50);
        let over = Mark::Redact(Area {
            x: 0,
            y: 0,
            w: 200,
            h: 100,
        });
        assert_eq!(reddish(&text(&[over])), 0);
    }

    #[test]
    fn a_picture_is_edited_upright_and_a_large_one_still_fits() {
        // An EXIF orientation of 6: the camera was turned, the first row is the right edge.
        let mut jpeg = Vec::new();
        let wide = DynamicImage::ImageRgb8(image::RgbImage::from_fn(32, 16, |x, _| {
            image::Rgb(if x < 16 { [250, 0, 0] } else { [0, 0, 250] })
        }));
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 100)
            .encode_image(&wide)
            .unwrap();
        let exif = b"\xff\xe1\x00\x22Exif\0\0II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0";
        jpeg.splice(2..2, exif.iter().copied());
        let dir = std::env::temp_dir().join(format!("omp-deck-markup-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("turned.jpg");
        std::fs::write(&path, &jpeg).unwrap();
        let picture = open(&path).unwrap();
        let whole = size(&picture);
        assert_eq!((whole.w, whole.h), (16, 32));
        let out = flatten(&picture, &[]).unwrap();
        assert!(out.get_pixel(8, 4)[0] > 200 && out.get_pixel(8, 28)[2] > 200);
        assert_eq!(std::fs::read(&path).unwrap(), jpeg, "the file stays");
        std::fs::remove_dir_all(&dir).unwrap();

        let (png, kind) = encode(out.clone(), u64::MAX).unwrap();
        assert_eq!(kind, "png");
        let (small, kind) = encode(out, png.len() as u64 - 1).unwrap();
        assert_eq!(kind, "jpg");
        assert_eq!(image::guess_format(&small).unwrap(), ImageFormat::Jpeg);
    }
}
