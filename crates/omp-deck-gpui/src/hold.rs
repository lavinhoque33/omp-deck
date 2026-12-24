//! Only a focused editor advertising this specific key can start dictation.
use super::*;
use deck_tsp::wire::Event;
use std::time::Duration;

pub(super) struct Hold {
    pub(super) uid: u64,
    epoch: u64,
    sf: String,
    id: String,
    name: String,
    key: String,
    tap: Option<(Entity<Composer>, String)>,
    pub(super) started: bool,
    _timer: Task<()>,
}

fn key_name(k: &Keystroke) -> String {
    let mut s = String::new();
    let m = k.modifiers;
    for (pressed, prefix) in [
        (m.control, "ctrl+"),
        (m.alt, "alt+"),
        (m.shift, "shift+"),
        (m.platform, "cmd+"),
    ] {
        if pressed {
            s.push_str(prefix);
        }
    }
    s.push_str(match k.key.as_str() {
        "pageup" => "page_up",
        "pagedown" => "page_down",
        key => key,
    });
    s
}

impl Hold {
    fn event(&self, on: bool) -> Event {
        Event::Hold {
            sf: self.sf.clone(),
            id: self.id.clone(),
            key: self.name.clone(),
            on,
        }
    }
}

impl Deck {
    fn hold_target(&self, window: &Window, cx: &App) -> Option<(u64, &desktop::snap::SNode, bool)> {
        let tab = self.tabs.get(self.active?)?;
        if tab.exited
            || tab.terminal
            || self.was_modal
            || self.questions.open
            || self.menu.is_some()
            || self.live.page.is_some()
            || self.raw_fallback
            || !window.is_window_active()
            || self.desktop.active() != Some(tab.uid)
        {
            return None;
        }
        let snap = &self.live.snap;
        let editor = match snap.focus.as_deref() {
            Some(id) => snap.get(id)?,
            None => snap.composer()?,
        };
        if !matches!(editor.kind.as_str(), "editor" | "input")
            || editor.arr("hold").is_empty()
            || editor.hidden()
            || editor.flag("disabled")
            || editor.flag("readonly")
            || crate::omp_screen::secret(editor)
            || snap.ask_pending()
        {
            return None;
        }
        let local = self
            .drafts
            .get(&tab.uid)
            .is_some_and(|e| e.read(cx).focused(window));
        (local
            || self
                .live
                .remote_focus
                .as_ref()
                .is_some_and(|f| f.is_focused(window)))
        .then_some((tab.uid, editor, local))
    }

    pub(super) fn hold_down(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let k = &ev.keystroke;
        // GPUI on X11 coalesces the synthetic key-up but marks repeats as fresh presses.
        if self.hold.as_ref().is_some_and(|h| h.key == k.key) {
            return true;
        }
        self.end_hold(window, cx);
        if ev.is_held || ev.prefer_character_input && (k.modifiers.alt || k.modifiers.control) {
            return false;
        }
        let Some((uid, editor, local)) = self.hold_target(window, cx) else {
            return false;
        };
        let name = key_name(k);
        if !editor.arr("hold").iter().any(|v| v.as_str() == Some(&name)) {
            return false;
        }
        let Some((_, epoch)) = self.live.snap.stamp else {
            return false;
        };
        let tap = if local && !k.modifiers.control && !k.modifiers.alt && !k.modifiers.platform {
            let text = if k.key == "space" {
                Some(" ")
            } else {
                k.key_char.as_deref().filter(|c| c.chars().count() == 1)
            };
            text.map(|s| (self.drafts[&uid].clone(), s.to_owned()))
        } else {
            None
        };
        let id = editor.id.clone();
        let timer = cx.spawn_in(window, async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(450))
                .await;
            let _ = cx.update(|w, cx| this.update(cx, |d, cx| d.start_hold(w, cx)));
        });
        self.hold = Some(Hold {
            uid,
            epoch,
            sf: self.live.snap.sf.clone(),
            id,
            key: k.key.clone(),
            name,
            tap,
            started: false,
            _timer: timer,
        });
        // The hosted editor rolls back its own keystroke on hold. A local tap is
        // committed on release or before the next press, never into omp by mistake.
        local
    }

    fn start_hold(&mut self, w: &Window, cx: &mut Context<Self>) {
        let Some(h) = &self.hold else {
            return;
        };
        let Some((uid, editor, local)) = self.hold_target(w, cx) else {
            return;
        };
        if uid != h.uid
            || editor.id != h.id
            || self.live.snap.sf != h.sf
            || self.live.snap.stamp.map(|s| s.1) != Some(h.epoch)
            || !editor
                .arr("hold")
                .iter()
                .any(|v| v.as_str() == Some(&h.name))
            || (local && !self.prepare_dictation(uid, cx))
        {
            return;
        }
        if let Some(h) = &mut self.hold {
            h.started = true;
            h.tap = None;
            self.desktop.chat_event(uid, h.event(true));
        }
    }

    pub(super) fn hold_up(&mut self, e: &KeyUpEvent, w: &mut Window, cx: &mut Context<Self>) {
        if e.keystroke.key == "r" {
            self.review.r_down = false;
        }
        if self.hold.as_ref().is_some_and(|h| h.key == e.keystroke.key) {
            self.end_hold(w, cx);
        }
    }

    pub(super) fn end_hold(&mut self, w: &Window, cx: &mut Context<Self>) {
        if let Some(mut h) = self.hold.take() {
            if let Some((field, text)) = h.tap.take() {
                field.update(cx, |c, cx| c.insert_text(&text, w, cx));
            }
            if h.started {
                self.stop_voice(&h);
            }
        }
    }

    pub(super) fn stop_voice(&mut self, h: &Hold) {
        // Focus may already belong to another split. Release the original field.
        let release = |term: &mut deck_term::Terminal| {
            if term.tsp().epoch() == h.epoch {
                // Completing a previously accepted press must not wait behind an injection.
                let _ = term.inject_tsp(&h.event(false));
            }
        };
        if let Some(term) = self.desktop.terminal_mut(h.uid) {
            release(term);
        } else {
            self.desktop.blur_terminal(h.uid, release);
        }
    }
}
