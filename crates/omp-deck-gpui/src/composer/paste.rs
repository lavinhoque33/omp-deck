//! Clipboard text is an upstream paste event, never a local draft revision or a TSP send.
use std::{borrow::Cow, path::PathBuf};

use gpui::{ClipboardEntry, ClipboardItem, Context, Image, SharedString};

use super::{ATTACHMENT_OWNER, Composer, Intent, PasteHandoff, storage, text::normalize};

/// Text pasted into the composer is not consent to run a command. omp treats even
/// a real paste as typed when it is short (or the user takes the editable option).
/// Quote the first line in that case, without changing the line count used by omp's
/// paste thresholds. This prefix is visible in the editor and rendered as Markdown.
/// A typed command that already owns the line remains the user's explicit choice.
pub(crate) fn literal(text: &str) -> Cow<'_, str> {
    let text = normalize(text);
    // omp is implemented in JavaScript, where trim also treats a BOM as whitespace.
    let whitespace = |c: char| c.is_whitespace() || c == '\u{feff}';
    let head = text.trim_start_matches(whitespace);
    let token = head.split(whitespace).next().unwrap_or_default();
    let command = head.starts_with('!')
        || head.starts_with("$$")
        || head
            .strip_prefix('$')
            .is_some_and(|s| s.starts_with(whitespace))
        || token.strip_prefix('/').is_some_and(|s| {
            let name = s.split('/').next().unwrap_or_default();
            name.contains(':')
                || (!s.is_empty()
                    && s.chars()
                        .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_')))
        });
    if command {
        Cow::Owned(format!("> {text}"))
    } else {
        text
    }
}

pub(super) enum Part {
    Text(String),
    Paths(Vec<PathBuf>),
    Image(Image),
}

/// Keep the platform's transfer order, including images between text parts.
pub(super) fn parts(item: ClipboardItem) -> Vec<Part> {
    let mut parts = Vec::new();
    for entry in item.into_entries() {
        match entry {
            ClipboardEntry::ExternalPaths(paths) if !paths.paths().is_empty() => {
                parts.push(Part::Paths(paths.paths().to_vec()));
            }
            ClipboardEntry::String(string) => {
                let text = match normalize(&string.text) {
                    Cow::Borrowed(_) => string.text,
                    Cow::Owned(text) => text,
                };
                if !text.is_empty() {
                    if let Some(Part::Text(prior)) = parts.last_mut() {
                        prior.push_str(&text);
                    } else {
                        parts.push(Part::Text(text));
                    }
                }
            }
            ClipboardEntry::Image(image) => parts.push(Part::Image(image)),
            _ => {}
        }
    }
    parts
}

pub(super) fn store_image(
    image: &Image,
) -> Result<PathBuf, deck_service::attachments::AttachError> {
    let name = format!("pasted-{}.{}", image.id, image.format.extension());
    deck_service::attachments::AttachmentStore::open()?.store(ATTACHMENT_OWNER, &name, &image.bytes)
}

/// Seed only previously committed local text, never clipboard data. Keep byte edits
/// local and send a UTF-16 cursor for the remote editor.
pub(super) fn seed(
    text: &SharedString,
    selection: std::ops::Range<usize>,
) -> (SharedString, usize) {
    let cursor = super::text::utf16_offset(text, selection.start);
    if selection.is_empty() {
        return (text.clone(), cursor);
    }
    let mut seed = String::with_capacity(text.len() - selection.len());
    seed.push_str(&text[..selection.start]);
    seed.push_str(&text[selection.end..]);
    (seed.into(), cursor)
}

impl Composer {
    pub(crate) fn clipboard_pending(&self) -> bool {
        self.preparing_clipboard || !self.clipboard.is_empty()
    }

    pub(crate) fn paste_handoff(&self) -> bool {
        self.handoff
            .as_ref()
            .is_some_and(|handoff| handoff.paste.is_some())
    }

    pub(crate) fn transfer_holds_editor(&self) -> bool {
        self.handoff
            .as_ref()
            .is_some_and(|handoff| handoff.dictation || handoff.paste.is_some())
    }

    pub(crate) fn clipboard_ready(&self) -> bool {
        !self.clipboard.is_empty()
            && !self.preparing_clipboard
            && !self
                .clipboard
                .iter()
                .any(|part| matches!(part, Part::Image(_)))
            && !self.loading
            && !self.picking
            && self.attaching == 0
            && self.annotation.is_none()
            && self.inflight.is_none()
            && self.handoff.is_none()
            && self.marked.is_none()
    }

    pub(crate) fn clipboard_seed(&self) -> (SharedString, usize) {
        seed(&self.text, self.selection())
    }

    pub(super) fn retry_paste(&mut self, cx: &mut Context<Self>) {
        if self.preparing_clipboard {
            return;
        }
        self.error = None;
        if self
            .clipboard
            .iter()
            .any(|part| matches!(part, Part::Image(_)))
        {
            self.preparing_clipboard = true;
            let mut parts = std::mem::take(&mut self.clipboard);
            let prepared = cx.background_executor().spawn(async move {
                let mut error = None;
                for part in &mut parts {
                    if let Part::Image(image) = part {
                        match store_image(image) {
                            Ok(path) => *part = Part::Paths(vec![path]),
                            Err(failure) => error = Some(failure),
                        }
                    }
                }
                (parts, error)
            });
            let pending = storage::begin_paste(cx);
            cx.spawn(async move |field, cx| {
                let (mut parts, error) = prepared.await;
                let _ = field.update(cx, |composer, cx| {
                    composer.preparing_clipboard = false;
                    parts.append(&mut composer.clipboard);
                    composer.clipboard = parts;
                    if let Some(error) = error {
                        composer.error =
                            Some(format!("Could not prepare clipboard image: {error}").into());
                        if composer.paste_handoff() {
                            composer.handoff = None;
                        }
                    } else {
                        composer.retry_paste(cx);
                        if composer.paste_handoff() && !composer.preparing_clipboard {
                            cx.emit(Intent::Paste);
                        }
                    }
                    cx.notify();
                });
                drop(pending);
            })
            .detach();
        } else if self.clipboard_ready() {
            cx.emit(Intent::Paste);
        }
        cx.notify();
    }

    pub(crate) fn clipboard_bytes(
        &self,
        encode: impl Fn(&str) -> Option<Vec<u8>>,
    ) -> Option<Vec<u8>> {
        if self.preparing_clipboard {
            return None;
        }
        let mut bytes = Vec::new();
        let mut add = |text: &str| -> Option<()> {
            bytes.extend(encode(text)?);
            Some(())
        };
        let path = |path: &std::path::Path, add: &mut dyn FnMut(&str) -> Option<()>| {
            if !path.is_absolute() || path.to_str()?.chars().any(char::is_control) {
                return None;
            }
            // If omp treats a non-media path as plain text, don't glue it to an adjacent word.
            let quoted = format!(" {} ", deck_term::input::encode_dropped_paths([path]));
            add(&literal(&quoted))
        };
        for file in &self.attachments {
            path(file, &mut add)?;
        }
        for part in &self.clipboard {
            match part {
                Part::Text(text) => add(&literal(text))?,
                Part::Paths(paths) => {
                    for file in paths {
                        path(file, &mut add)?;
                    }
                }
                Part::Image(_) => return None,
            }
        }
        Some(bytes)
    }

    pub(crate) fn clipboard_sent(&mut self, revision: u64, cx: &mut Context<Self>) {
        if let Some(handoff) = &mut self.handoff {
            handoff.paste = Some(PasteHandoff::Sent { revision });
            handoff.since = std::time::Instant::now();
        }
        cx.notify();
    }

    pub(crate) fn clipboard_finished(&mut self, cx: &mut Context<Self>) {
        self.handoff = None;
        // A transport write alone is not proof that omp received the paste. Keep the
        // volatile clipboard until the composer or a protected-paste dialog acknowledges it.
        self.clipboard.clear();
        self.clear_draft();
        self.error = None;
        self.persist_draft(cx);
        cx.notify();
    }

    pub(crate) fn clipboard_failed(&mut self, error: &'static str, cx: &mut Context<Self>) {
        self.handoff = None;
        self.error = Some(error.into());
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_does_not_start_shell_python_or_slash_command() {
        for input in [
            "!echo x",
            "!!echo x",
            "$ print(1)",
            "$$ print(1)",
            " /exit",
            "\u{feff}!echo x",
            "/skill:group/name",
        ] {
            assert_eq!(literal(input), format!("> {input}"));
        }
        for input in [
            "$HOME",
            "/tmp/diagram.png",
            "'/tmp/my photo.png'",
            "ordinary text",
        ] {
            assert_eq!(literal(input), input);
        }
    }

    #[test]
    fn protected_paste_preserves_secret_candidate_for_omp_but_strips_terminal_controls() {
        let source = "GITHUB_TOKEN=ghp_example1234567890123456789012345\r\n\x1b[201~next";
        assert_eq!(
            literal(source),
            "GITHUB_TOKEN=ghp_example1234567890123456789012345\n[201~next"
        );
    }

    #[test]
    fn transfer_preserves_unicode_cursor_and_replaces_only_selection() {
        assert_eq!(
            seed(&"😀 keep [replace] suffix".into(), 10..19),
            ("😀 keep  suffix".into(), 8)
        );
    }
}
