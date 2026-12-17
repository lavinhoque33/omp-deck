use base64::{Engine, engine::general_purpose::STANDARD};
use deck_core::platform::{project_image_mime, project_image_relative, read_project_image};
use gpui::{RenderImage, SharedString};
use image::{ImageFormat, ImageReader};
use scraper::{Html, Selector};
use std::{
    io::Cursor,
    path::Path,
    sync::{Arc, LazyLock},
};

const MAX_BYTES: u64 = 8 * 1024 * 1024;
const MAX_SIDE: u32 = 8192;
const MAX_PIXELS: u64 = 8 * 1024 * 1024;

pub(super) fn svg_data(data: &str) -> Result<std::borrow::Cow<'_, str>, &'static str> {
    const BAD: &str = "Invalid SVG data URL";
    const LIMIT: &str = "SVG data exceeds the preview size limit";
    let (kind, text) = data.split_once(',').ok_or(BAD)?;
    let svg = match kind {
        ";base64" => {
            if text.len() > super::MAX_SOURCE.div_ceil(3) * 4 {
                return Err(LIMIT);
            }
            String::from_utf8(STANDARD.decode(text).map_err(|_| BAD)?)
                .map_err(|_| BAD)?
                .into()
        }
        "" | ";utf8" | ";charset=UTF-8" | ";charset=utf-8" => {
            if text.len() > super::MAX_SOURCE * 3 {
                return Err(LIMIT);
            }
            percent_encoding::percent_decode_str(text)
                .decode_utf8()
                .map_err(|_| BAD)?
        }
        _ => return Err(BAD),
    };
    if svg.len() > super::MAX_SOURCE {
        return Err(LIMIT);
    }
    Ok(svg)
}

pub(super) fn html_img(source: &str) -> Option<(SharedString, SharedString)> {
    static IMG: LazyLock<Selector> = LazyLock::new(|| Selector::parse("img").unwrap());
    let html = Html::parse_fragment(source);
    let image = html.select(&IMG).next()?.value();
    let src = image.attr("src").unwrap_or_default().trim();
    let alt = image.attr("alt").unwrap_or_default().trim();
    Some((
        src.to_owned().into(),
        alt.chars().take(256).collect::<String>().into(),
    ))
}

pub(super) fn load(src: &str, root: Option<&Path>) -> Result<Arc<RenderImage>, &'static str> {
    const UNSUPPORTED: &str =
        "Only PNG, JPEG, GIF and WebP project images or raster data URLs can be previewed";
    const INVALID: &str = "Invalid raster image";
    const LIMITED: &str = "Image exceeds the preview size limit";
    let (mime, bytes) = if let Some(url) = src.strip_prefix("data:") {
        let (mime, base64) = url.split_once(',').ok_or(INVALID)?;
        let mime = mime.strip_suffix(";base64").ok_or(UNSUPPORTED)?;
        if format(mime).is_none() {
            return Err(UNSUPPORTED);
        }
        if base64.len() as u64 > MAX_BYTES.div_ceil(3) * 4 {
            return Err(LIMITED);
        }
        (mime, STANDARD.decode(base64).map_err(|_| INVALID)?)
    } else {
        if src.starts_with("//")
            || src.split_once(':').is_some_and(|(scheme, _)| {
                scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")
            })
        {
            return Err("Remote images are not loaded");
        }
        if src.len() > 4096 {
            return Err(UNSUPPORTED);
        }
        let root = root.ok_or("The session project directory is unavailable")?;
        let relative = project_image_relative(root, src).ok_or(UNSUPPORTED)?;
        let mime = project_image_mime(&relative).ok_or(UNSUPPORTED)?;
        let bytes = read_project_image(root, &relative, MAX_BYTES)
            .ok()
            .flatten()
            .ok_or("Project image is unavailable or exceeds the preview size limit")?;
        (mime, bytes)
    };
    decode(mime, &bytes, INVALID, LIMITED)
}

fn format(mime: &str) -> Option<ImageFormat> {
    Some(match mime {
        "image/png" => ImageFormat::Png,
        "image/jpeg" => ImageFormat::Jpeg,
        "image/webp" => ImageFormat::WebP,
        "image/gif" => ImageFormat::Gif,
        _ => return None,
    })
}

fn decode(
    mime: &str,
    bytes: &[u8],
    invalid: &'static str,
    limited: &'static str,
) -> Result<Arc<RenderImage>, &'static str> {
    let format = format(mime).ok_or(invalid)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(limited);
    }
    if image::guess_format(bytes).ok() != Some(format) {
        return Err(invalid);
    }
    let reader = || {
        let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(MAX_SIDE);
        limits.max_image_height = Some(MAX_SIDE);
        limits.max_alloc = Some(64 * 1024 * 1024);
        reader.limits(limits);
        reader
    };
    let (width, height) = reader().into_dimensions().map_err(|_| invalid)?;
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err(limited);
    }
    // Decode one static frame, not an animation. The GPUI atlas consumes BGRA.
    let mut rgba = reader().decode().map_err(|_| invalid)?.into_rgba8();
    for pixel in rgba.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    Ok(Arc::new(RenderImage::new(vec![image::Frame::new(rgba)])))
}

#[cfg(test)]
mod tests {
    use super::{STANDARD, load};
    use base64::Engine;
    use image::{DynamicImage, ImageFormat, RgbaImage};
    use std::io::Cursor;

    #[test]
    fn svg_data_uses_the_same_bounded_markup_for_both_url_encodings() {
        let svg = "<svg><text>猫</text></svg>";
        let base64 = STANDARD.encode(svg);
        let percent_encoded = ",%3Csvg%3E%3Ctext%3E%E7%8C%AB%3C%2Ftext%3E%3C%2Fsvg%3E";
        assert_eq!(super::svg_data(&format!(";base64,{base64}")).unwrap(), svg);
        assert_eq!(super::svg_data(percent_encoded).unwrap(), svg);
        assert!(
            super::svg_data(&format!(",{}", "x".repeat(crate::preview::MAX_SOURCE + 1))).is_err()
        );
    }

    #[test]
    fn raster_support_requires_matching_bytes_and_project_containment() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        std::fs::create_dir(&root).unwrap();
        let mut encoded = Cursor::new(Vec::new());
        DynamicImage::ImageRgba8(RgbaImage::new(2, 1))
            .write_to(&mut encoded, ImageFormat::Png)
            .unwrap();
        let png = encoded.into_inner();
        std::fs::write(root.join("small image.png"), &png).unwrap();
        std::fs::write(dir.path().join("outside.png"), &png).unwrap();
        let base64 = STANDARD.encode(&png);
        assert_eq!(
            load(&format!("data:image/png;base64,{base64}"), None)
                .unwrap()
                .size(0)
                .width
                .0,
            2
        );
        assert!(load(&format!("data:image/jpeg;base64,{base64}"), None).is_err());
        assert!(load("small%20image.png", Some(&root)).is_ok());
        assert!(load("%2E%2E/outside.png", Some(&root)).is_err());
        assert!(load("https://example.test/image.png", Some(&root)).is_err());
    }
}
