//! TSP blob previews never open a path or URL. Decode only the formats the wire
//! advertises, with bounded raster work and the static SVG sandbox.
use super::{Palette, raster, svg};
use gpui::*;
use std::{
    cell::RefCell,
    hash::{Hash, Hasher},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

#[derive(Clone)]
struct Source {
    key: u64,
    bytes: Arc<[u8]>,
    mime: Option<Arc<str>>,
}

impl Hash for Source {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.key.hash(state);
    }
}

struct Decode;

impl Asset for Decode {
    type Source = Source;
    type Output = Result<Arc<RenderImage>, ImageCacheError>;

    fn load(source: Source, _: &mut App) -> impl Future<Output = Self::Output> + Send + 'static {
        let palette = Palette::current();
        async move {
            let mime = source
                .mime
                .as_deref()
                .map(|mime| mime.split(';').next().unwrap_or(mime).trim());
            let result = if mime == Some("image/svg+xml") {
                std::str::from_utf8(&source.bytes)
                    .map_err(|_| "Invalid SVG encoding")
                    .and_then(|text| svg::render_with_limit(text, palette, 256 * 1024))
                    .and_then(|png| raster::decode_blob(Some("image/png"), &png))
            } else {
                raster::decode_blob(mime, &source.bytes)
            };
            result.map_err(|why| ImageCacheError::Asset(why.into()))
        }
    }
}

struct Stored {
    source: Source,
    // The same decoded pixels serve the thumbnail, hover card and zoom. Remove
    // the asset and release its GPU frames once nobody keeps the picture alive.
    lifetime: RefCell<Option<Entity<()>>>,
}

#[derive(Clone)]
pub(crate) struct BlobPicture(Rc<Stored>);

impl BlobPicture {
    pub(crate) fn new(bytes: Arc<[u8]>, mime: Option<Arc<str>>) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(Rc::new(Stored {
            source: Source {
                key: NEXT.fetch_add(1, Ordering::Relaxed),
                bytes,
                mime,
            },
            lifetime: Default::default(),
        }))
    }

    pub(crate) fn matches(&self, bytes: &Arc<[u8]>, mime: Option<&str>) -> bool {
        Arc::ptr_eq(bytes, &self.0.source.bytes) && self.0.source.mime.as_deref() == mime
    }

    fn load(
        &self,
        w: &mut Window,
        cx: &mut App,
    ) -> Option<Result<Arc<RenderImage>, ImageCacheError>> {
        let source = &self.0.source;
        self.0.lifetime.borrow_mut().get_or_insert_with(|| {
            let source = source.clone();
            cx.new(|cx| {
                cx.on_release(move |_, cx| {
                    if let Some(Ok(image)) = cx.fetch_asset::<Decode>(&source) {
                        cx.drop_image(image, None);
                    }
                    cx.remove_asset::<Decode>(&source);
                })
                .detach();
            })
        });
        w.use_asset::<Decode>(source, cx)
    }

    pub(crate) fn render_image(&self, w: &mut Window, cx: &mut App) -> Option<Arc<RenderImage>> {
        self.load(w, cx).and_then(Result::ok)
    }

    pub(crate) fn source(&self) -> ImageSource {
        let picture = self.clone();
        ImageSource::from(move |w: &mut Window, cx: &mut App| picture.load(w, cx))
    }
}
