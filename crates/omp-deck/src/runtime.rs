//! Cross-thread wakeups and window effects consumed by the GPUI event loop.
use crate::WindowEffect;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};
use std::time::Duration;

#[derive(Clone)]
pub(crate) struct Runtime(Arc<Inner>);

struct Inner {
    wake: deck_term::Wake,
    frame: AtomicU64,
    effects: Mutex<Vec<WindowEffect>>,
}

impl Runtime {
    pub fn new(wake: impl Fn(Duration) + Send + Sync + 'static) -> Self {
        Self(Arc::new(Inner {
            wake: Arc::new(wake),
            frame: AtomicU64::new(0),
            effects: Mutex::default(),
        }))
    }

    pub fn wake(&self) -> deck_term::Wake {
        self.0.wake.clone()
    }
    pub fn request_repaint(&self) {
        self.request_repaint_after(Duration::ZERO);
    }
    pub fn request_repaint_after(&self, delay: Duration) {
        (self.0.wake)(delay);
    }
    pub fn begin_frame(&self) {
        self.0.frame.fetch_add(1, Ordering::Relaxed);
    }
    pub fn frame_nr(&self) -> u64 {
        self.0.frame.load(Ordering::Relaxed)
    }

    pub fn copy_text(&self, text: String) {
        self.emit(WindowEffect::Copy(text));
    }
    pub fn emit(&self, effect: WindowEffect) {
        self.0
            .effects
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(effect);
        self.request_repaint();
    }
    pub fn take_effects(&self) -> Vec<WindowEffect> {
        std::mem::take(&mut *self.0.effects.lock().unwrap_or_else(|e| e.into_inner()))
    }
}
