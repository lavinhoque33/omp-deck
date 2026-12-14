use deck_core::agents::{ImageRef, read_blob};
use gpui::{prelude::*, *};
use std::{
    cell::RefCell,
    collections::{HashSet, VecDeque},
    io::Cursor,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
};

use super::rgb;
use crate::{Deck, chrome::*};

const MAX_IMAGE: u64 = 20 << 20;
const CACHE_BYTES: usize = 32 << 20;

#[derive(Default)]
pub(super) struct Images {
    ready: VecDeque<(String, Option<Arc<RenderImage>>)>,
    loading: HashSet<String>,
    bytes: usize,
}

impl Images {
    fn insert(&mut self, id: String, image: Option<Arc<RenderImage>>, cx: &mut App) {
        self.loading.remove(&id);
        self.bytes += image_bytes(image.as_deref());
        self.ready.push_back((id, image));
        while self.ready.len() > 64 || self.bytes > CACHE_BYTES {
            if let Some((_, Some(image))) = self.ready.pop_front() {
                self.bytes -= image_bytes(Some(&image));
                cx.drop_image(image, None);
            }
        }
    }

    pub fn dispose(&mut self, cx: &mut App) {
        for (_, image) in self.ready.drain(..) {
            if let Some(image) = image {
                cx.drop_image(image, None);
            }
        }
    }
}

fn image_bytes(image: Option<&RenderImage>) -> usize {
    image.and_then(|i| i.as_bytes(0)).map_or(0, <[u8]>::len)
}

pub(super) type Cache = Rc<RefCell<Images>>;

pub(super) fn preview(cache: &Cache, image: &ImageRef, pending: &mut Vec<String>) -> Div {
    let mut cache = cache.borrow_mut();
    let ready = cache.ready.iter().position(|(id, _)| id == &image.blob);
    let thumbnail = column()
        .rounded_lg()
        .border_1()
        .border_color(rgb(LINE))
        .bg(rgb(0x0b1523))
        .overflow_hidden();
    if let Some(entry) = ready.and_then(|index| cache.ready.remove(index)) {
        let picture = entry.1.clone();
        cache.ready.push_back(entry);
        return match picture {
            Some(picture) => thumbnail.child(
                img(picture)
                    .w_full()
                    .h(px(190.))
                    .object_fit(ObjectFit::Contain),
            ),
            None => thumbnail.child(label("Image preview unavailable").p_2()),
        };
    }
    if image.bytes > MAX_IMAGE {
        return thumbnail.child(label("Image exceeds the preview size limit").p_2());
    }
    if cache.loading.insert(image.blob.clone()) {
        pending.push(image.blob.clone());
    }
    thumbnail
        .h(px(190.))
        .items_center()
        .justify_center()
        .child(label("Loading image…"))
}

pub(super) struct Request {
    pub path: PathBuf,
    pub cache: Cache,
    pub pending: Vec<String>,
    pub list: ListState,
    pub row: usize,
}

impl Request {
    pub fn load(self, view: WeakEntity<Deck>, window: &Window, cx: &mut App) {
        let Self {
            path,
            cache,
            pending,
            list,
            row,
        } = self;
        window.defer(cx, move |_, cx| {
            let Some(deck) = view.upgrade() else { return };
            deck.update(cx, |_, cx| {
                let load = cx.background_executor().spawn(async move {
                    pending
                        .into_iter()
                        .map(|id| {
                            let image = from_transcript(&path, &id);
                            (id, image)
                        })
                        .collect::<Vec<_>>()
                });
                cx.spawn(async move |deck, cx| {
                    let loaded = load.await;
                    let _ = deck.update(cx, |d, cx| {
                        let Some(detail) = d
                            .fleet
                            .detail
                            .as_ref()
                            .filter(|detail| Rc::ptr_eq(&detail.images, &cache))
                        else {
                            return;
                        };
                        for (id, image) in loaded {
                            detail.images.borrow_mut().insert(id, image, cx);
                        }
                        if row < list.item_count() {
                            list.remeasure_items(row..row + 1);
                        }
                        cx.notify();
                    });
                })
                .detach();
            });
        });
    }
}

fn from_transcript(path: &Path, id: &str) -> Option<Arc<RenderImage>> {
    let (mime, bytes) = read_blob(path, id, MAX_IMAGE).ok().flatten()?;
    let format = match mime.as_str() {
        "image/png" => image::ImageFormat::Png,
        "image/jpeg" => image::ImageFormat::Jpeg,
        "image/webp" => image::ImageFormat::WebP,
        "image/gif" => image::ImageFormat::Gif,
        _ => return None,
    };
    let mut reader = image::ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(80 << 20);
    limits.max_image_width = Some(12_000);
    limits.max_image_height = Some(12_000);
    reader.limits(limits);
    let decoded = reader.decode().ok()?;
    let mut pixels = if decoded.width() > 1000 || decoded.height() > 380 {
        decoded.thumbnail(1000, 380).into_rgba8()
    } else {
        decoded.into_rgba8()
    };
    // GPUI's atlas consumes BGRA rather than the decoder's RGBA.
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(pixels)])))
}
