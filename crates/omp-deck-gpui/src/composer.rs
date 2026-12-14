//! Native multiline composer: one `Entity<Composer>` per open tab.
//!
//! The composer owns its draft (text, selection, IME state, attachments) and turns user intent
//! into [`Intent`]s; the parent owns the session. A submission is delivered as
//! [`Intent::Submit`] and answered with [`Composer::finish`]; only the delivered draft is
//! cleared, and only when it was not edited meanwhile.

use crate::chrome::ink as rgb;
mod area;
mod recall;
mod text;

use std::{
    ops::Range,
    path::{Path, PathBuf},
};

use deck_service::{
    attachments::AttachmentStore, controller::Command, inject::ComposeMode, session_actions::Action,
};
use gpui::{prelude::*, *};

use self::{
    area::{Area, Layout},
    text::{
        byte_offset, byte_range, line_end, line_start, next_boundary, normalize, prev_boundary,
        utf16_offset, utf16_range, word_at, word_end, word_start,
    },
};
use super::{
    chrome::{BLUE, GOLD, INK, LINE, MUTED, PANEL, SELECT, TEAL, button, column, icon, label, row},
    context_menu::{Item, Popup, keyboard_open},
    controls::DockActions,
    inventory::tip,
};

const KEY_CONTEXT: &str = "Composer";
const FIELD: u32 = 0x0b1523;
const DANGER: u32 = 0xff8f8f;
const HISTORY: usize = 100;
/// Pasted images are stored under this owner of the attachment store.
const ATTACHMENT_OWNER: &str = "gpui-composer";

#[derive(Action, Clone, Copy, PartialEq)]
#[action(namespace = composer, no_json, no_register)]
pub(super) enum Edit {
    Left,
    Right,
    Up,
    Down,
    SelectLeft,
    SelectRight,
    SelectUp,
    SelectDown,
    WordLeft,
    WordRight,
    SelectWordLeft,
    SelectWordRight,
    Home,
    End,
    SelectHome,
    SelectEnd,
    DocStart,
    DocEnd,
    SelectDocStart,
    SelectDocEnd,
    SelectAll,
    Backspace,
    Delete,
    BackspaceWord,
    DeleteWord,
    CopyText,
    CutText,
    PasteText,
    Newline,
    Submit,
    FollowUp,
    Insert,
    Undo,
    Redo,
}

/// What the composer asks of its parent.
pub(super) enum Intent {
    /// Run this command in the tab's session, then answer with [`Composer::finish`].
    Submit(Command),
    Complete(SharedString),
    /// A session gesture that does not change the local draft.
    NativeKey {
        key: &'static str,
        mods: deck_term::input::Mods,
    },
    /// Open the model and thinking-level picker.
    Models,
}

/// The draft as it was handed to the parent.
struct Snapshot {
    text: SharedString,
    attachments: Vec<PathBuf>,
}

enum Inflight {
    Delivery(Snapshot),
    Stop,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EditKind {
    Insert,
    Delete,
    Compose,
    Other,
}

struct Revision {
    text: SharedString,
    anchor: usize,
    caret: usize,
    downstream: bool,
}

type FieldSubmit = Box<dyn Fn(&mut Window, &mut App)>;

pub(super) struct Composer {
    focus: FocusHandle,
    /// The Actions trigger: Tab from the editor lands here.
    actions_focus: FocusHandle,
    actions_available: bool,
    field: bool,
    on_field_submit: Option<FieldSubmit>,
    expanded: bool,
    text: SharedString,
    // GPUI's line geometry and Rust strings both use UTF-8 byte offsets.
    anchor: usize,
    caret: usize,
    /// The caret at a soft wrap is drawn at the start of the next row, not the end of this one.
    downstream: bool,
    marked: Option<Range<usize>>,
    dragging: bool,
    menu: Option<Popup>,
    /// Column kept across consecutive Up/Down moves.
    goal_x: Option<Pixels>,
    scroll: Pixels,
    /// The next paint scrolls the caret into view.
    reveal: bool,
    layout: Option<Layout>,
    attachments: Vec<PathBuf>,
    picking: bool,
    error: Option<SharedString>,
    busy: bool,
    enabled: bool,
    model: Option<SharedString>,
    thinking: Option<SharedString>,
    inflight: Option<Inflight>,
    recall: Option<recall::Recall>,
    history: Vec<Revision>,
    future: Vec<Revision>,
    last_edit: Option<EditKind>,
}

impl EventEmitter<Intent> for Composer {}

impl Composer {
    pub(super) fn new(cx: &mut Context<Self>) -> Self {
        Self {
            focus: cx.focus_handle(),
            actions_focus: cx.focus_handle(),
            actions_available: false,
            text: "".into(),
            anchor: 0,
            caret: 0,
            downstream: false,
            marked: None,
            dragging: false,
            menu: None,
            goal_x: None,
            scroll: px(0.),
            reveal: false,
            layout: None,
            attachments: Vec::new(),
            picking: false,
            error: None,
            busy: false,
            enabled: false,
            field: false,
            on_field_submit: None,
            expanded: false,
            model: None,
            thinking: None,
            inflight: None,
            recall: None,
            history: Vec::new(),
            future: Vec::new(),
            last_edit: None,
        }
    }

    pub(super) fn session(history: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut composer = Self::new(cx);
        composer.recall = Some(recall::Recall::new(history));
        cx.on_blur(&composer.focus, window, |composer, _, _| {
            composer.cancel_recall_load();
        })
        .detach();
        composer
    }

    pub(super) fn bind(cx: &mut App) {
        use Edit::*;
        let keys = [
            ("right", Right),
            ("alt-left", WordLeft),
            ("alt-right", WordRight),
            ("up", Up),
            ("down", Down),
            ("shift-left", SelectLeft),
            ("shift-right", SelectRight),
            ("shift-up", SelectUp),
            ("shift-down", SelectDown),
            ("home", Home),
            ("end", End),
            ("shift-home", SelectHome),
            ("shift-end", SelectEnd),
            ("backspace", Backspace),
            ("delete", Delete),
            ("enter", Submit),
            ("shift-enter", Newline),
            ("alt-enter", FollowUp),
            ("shift-insert", PasteText),
            ("ctrl-left", WordLeft),
            ("ctrl-right", WordRight),
            ("ctrl-shift-left", SelectWordLeft),
            ("ctrl-shift-right", SelectWordRight),
            ("ctrl-backspace", BackspaceWord),
            ("ctrl-delete", DeleteWord),
            ("ctrl-a", SelectAll),
            ("ctrl-c", CopyText),
            ("ctrl-x", CutText),
            ("ctrl-v", PasteText),
            ("copy", CopyText),
            ("cut", CutText),
            ("paste", PasteText),
            ("ctrl-z", Undo),
            ("ctrl-shift-z", Redo),
            ("ctrl-enter", FollowUp),
            ("ctrl-shift-enter", Insert),
            ("ctrl-home", DocStart),
            ("ctrl-end", DocEnd),
            ("ctrl-shift-home", SelectDocStart),
            ("ctrl-shift-end", SelectDocEnd),
            ("ctrl-y", Redo),
        ];
        cx.bind_keys(keys.map(|(key, edit)| KeyBinding::new(key, edit, Some(KEY_CONTEXT))));
        cx.bind_keys(
            [
                ("ctrl-j", Newline),
                ("ctrl-q", FollowUp),
                ("ctrl--", Undo),
                ("ctrl-_", Undo),
                ("ctrl-shift--", Undo),
                ("ctrl-shift-_", Undo),
                ("ctrl-^", Redo),
                ("ctrl-shift-^", Redo),
                ("ctrl-shift-6", Redo),
                ("ctrl-shift-c", CopyText),
                ("ctrl-shift-v", PasteText),
            ]
            .map(|(key, edit)| KeyBinding::new(key, edit, Some("SessionComposer"))),
        );
    }

    /// Mirrors the tab's session state; called on every render, notifies only on a change.
    pub(super) fn configure(
        &mut self,
        busy: bool,
        enabled: bool,
        model: Option<&str>,
        thinking: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let mut changed = false;
        if self.busy != busy {
            self.busy = busy;
            changed = true;
        }
        if self.enabled != enabled {
            self.enabled = enabled;
            changed = true;
        }
        if self.model.as_deref() != model {
            self.model = model.map(|model| model.to_owned().into());
            changed = true;
        }
        if self.thinking.as_deref() != thinking {
            self.thinking = thinking.map(|level| level.to_owned().into());
            changed = true;
        }
        if changed {
            cx.notify();
        }
    }

    /// Tab reaches the adjacent gutter button only while it is mounted.
    pub(super) fn bind_actions(&mut self, actions: DockActions) -> Option<DockActions> {
        self.actions_available = actions.available();
        self.actions_available
            .then(|| actions.keyboard(self.actions_focus.clone(), self.focus.clone()))
    }

    pub(super) fn focused(&self, window: &Window) -> bool {
        self.focus.is_focused(window)
    }

    pub(super) fn focus(&self, window: &mut Window, cx: &mut App) {
        self.focus.focus(window, cx);
    }

    /// The parent's answer to the last [`Intent::Submit`]. A delivered draft is cleared only if
    /// it is still exactly what was delivered; a failure keeps everything and shows the error.
    pub(super) fn finish(&mut self, result: Result<(), String>, cx: &mut Context<Self>) {
        let Some(inflight) = self.inflight.take() else {
            return;
        };
        match result {
            Ok(()) => {
                self.error = None;
                if let Inflight::Delivery(sent) = inflight
                    && sent.text == self.text
                    && sent.attachments == self.attachments
                {
                    self.text = "".into();
                    self.anchor = 0;
                    self.caret = 0;
                    self.downstream = false;
                    self.marked = None;
                    self.goal_x = None;
                    self.scroll = px(0.);
                    self.attachments.clear();
                    self.end_recall();
                    self.history.clear();
                    self.future.clear();
                    self.last_edit = None;
                }
            }
            Err(error) => self.error = Some(error.into()),
        }
        cx.notify();
    }

    // ----- submission -----

    fn has_text(&self) -> bool {
        self.text.chars().any(|ch| !ch.is_whitespace())
    }

    fn can_submit(&self) -> bool {
        self.enabled
            && self.inflight.is_none()
            && (self.has_text() || (!self.busy && !self.attachments.is_empty()))
    }

    /// Enter: send when idle, steer when busy. `follow_up` queues for after the turn instead.
    fn submit(&mut self, follow_up: bool, cx: &mut Context<Self>) {
        if !self.can_submit() || self.marked.is_some() {
            return;
        }
        let body = self.text.trim_end().to_owned();
        let command = if self.busy {
            if self.attachments.is_empty() {
                Command::Steer {
                    text: body,
                    follow_up,
                }
            } else {
                Command::Compose {
                    attachments: self.attachments.clone(),
                    text: body,
                    mode: if follow_up {
                        ComposeMode::FollowUp
                    } else {
                        ComposeMode::Steer
                    },
                }
            }
        } else {
            Command::Compose {
                attachments: self.attachments.clone(),
                text: body,
                mode: ComposeMode::Send,
            }
        };
        self.deliver(command, cx);
    }

    fn can_insert(&self) -> bool {
        self.enabled && self.inflight.is_none() && (self.has_text() || !self.attachments.is_empty())
    }

    /// Pastes the draft and attachments into omp's own editor without submitting, in any
    /// activity state. The native dock then follows the remote editor.
    fn insert(&mut self, cx: &mut Context<Self>) {
        if !self.can_insert() || self.marked.is_some() {
            return;
        }
        let command = Command::Compose {
            attachments: self.attachments.clone(),
            text: self.text.trim_end().to_owned(),
            mode: ComposeMode::Insert,
        };
        self.deliver(command, cx);
    }

    fn deliver(&mut self, command: Command, cx: &mut Context<Self>) {
        self.cancel_recall_load();
        self.inflight = Some(Inflight::Delivery(Snapshot {
            text: self.text.clone(),
            attachments: self.attachments.clone(),
        }));
        self.error = None;
        cx.emit(Intent::Submit(command));
        cx.notify();
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        if !self.busy || !self.enabled || self.inflight.is_some() {
            return;
        }
        self.inflight = Some(Inflight::Stop);
        self.error = None;
        cx.emit(Intent::Submit(Command::Action(Action::Stop)));
        cx.notify();
    }

    // ----- attachments -----

    fn attach(&mut self, cx: &mut Context<Self>) {
        if self.picking {
            return;
        }
        self.picking = true;
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Attach".into()),
        });
        cx.spawn(async move |this, cx| {
            let picked = picked.await;
            this.update(cx, |composer, cx| {
                composer.picking = false;
                match picked {
                    Ok(Ok(Some(paths))) => composer.add_attachments(paths, cx),
                    Ok(Err(error)) => {
                        composer.error =
                            Some(format!("Opening the file picker failed: {error}").into());
                        cx.notify();
                    }
                    _ => {}
                }
            })
            .ok();
        })
        .detach();
    }

    fn add_attachments(
        &mut self,
        paths: impl IntoIterator<Item = PathBuf>,
        cx: &mut Context<Self>,
    ) {
        let (mut added, mut skipped) = (false, 0);
        for path in paths {
            if !path.is_absolute() || !path.is_file() {
                skipped += 1;
            } else if !self.attachments.contains(&path) {
                self.attachments.push(path);
                added = true;
            }
        }
        if added {
            self.end_recall();
        }
        if skipped > 0 {
            self.error = Some(
                format!("Skipped {skipped} item(s): only existing files can be attached").into(),
            );
        } else if added {
            self.error = None;
        }
        if added || skipped > 0 {
            cx.notify();
        }
    }

    fn detach(&mut self, ix: usize, cx: &mut Context<Self>) {
        if ix < self.attachments.len() {
            self.end_recall();
            self.attachments.remove(ix);
            cx.notify();
        }
    }

    /// Stores a pasted image in the attachment store and attaches the stored file.
    fn attach_image(&mut self, image: Image, cx: &mut Context<Self>) {
        let name = format!("pasted-{}.{}", image.id, image.format.extension());
        let stored = cx.background_executor().spawn(async move {
            AttachmentStore::open()
                .and_then(|store| store.store(ATTACHMENT_OWNER, &name, &image.bytes))
        });
        cx.spawn(async move |this, cx| {
            let stored = stored.await;
            this.update(cx, |composer, cx| match stored {
                Ok(path) => composer.add_attachments([path], cx),
                Err(error) => {
                    composer.error =
                        Some(format!("Attaching the pasted image failed: {error}").into());
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    // ----- editing -----

    pub(super) fn field(value: &str, cx: &mut Context<Self>) -> Self {
        let mut field = Self::new(cx);
        field.field = true;
        field.enabled = true;
        field.text = value.to_owned().into();
        field.caret = value.len();
        field.anchor = value.len();
        field
    }

    pub(super) fn single_line(
        value: &str,
        on_submit: impl Fn(&mut Window, &mut App) + 'static,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut field = Self::field(value, cx);
        field.on_field_submit = Some(Box::new(on_submit));
        field
    }

    pub(super) fn value(&self) -> &str {
        &self.text
    }

    fn display(&self) -> (SharedString, bool) {
        if self.text.is_empty() {
            let hint = if self.field {
                "Type here…"
            } else if !self.enabled {
                "Session unavailable"
            } else if self.busy {
                "Steer the running turn…"
            } else {
                "Message omp…"
            };
            (SharedString::from(hint), true)
        } else {
            (self.text.clone(), false)
        }
    }

    fn selection(&self) -> Range<usize> {
        self.anchor.min(self.caret)..self.anchor.max(self.caret)
    }

    /// The last paint's layout, if it still describes the current text.
    fn layout(&self) -> Option<&Layout> {
        self.layout.as_ref().filter(|layout| {
            if self.text.is_empty() {
                layout.placeholder
            } else {
                !layout.placeholder && layout.text == self.text
            }
        })
    }

    fn set(
        &mut self,
        anchor: usize,
        caret: usize,
        downstream: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.cancel_recall_load();
        self.last_edit = None;
        if (self.anchor, self.caret, self.downstream) != (anchor, caret, downstream) {
            self.anchor = anchor;
            self.caret = caret;
            self.downstream = downstream;
            self.reveal = true;
            window.notify_text_selection_changed(&self.focus);
            cx.notify();
        }
    }

    /// A selection change that is not a vertical move forgets the remembered column.
    fn select(&mut self, anchor: usize, caret: usize, window: &Window, cx: &mut Context<Self>) {
        self.goal_x = None;
        self.set(anchor, caret, false, window, cx);
    }

    fn snapshot(&self) -> Revision {
        Revision {
            text: self.text.clone(),
            anchor: self.anchor,
            caret: self.caret,
            downstream: self.downstream,
        }
    }

    fn record(&mut self, kind: EditKind) {
        self.end_recall();
        let coalesce = self.last_edit.is_some_and(|last| {
            last == EditKind::Compose || (last == kind && kind != EditKind::Other)
        });
        if !coalesce {
            if self.history.len() == HISTORY {
                self.history.remove(0);
            }
            let revision = self.snapshot();
            self.history.push(revision);
        }
        self.future.clear();
        self.last_edit = Some(kind);
    }

    fn restore(&mut self, revision: Revision, window: &Window, cx: &mut Context<Self>) {
        self.text = revision.text;
        self.anchor = revision.anchor;
        self.caret = revision.caret;
        self.downstream = revision.downstream;
        self.marked = None;
        self.goal_x = None;
        self.last_edit = None;
        self.reveal = true;
        self.error = None;
        window.notify_text_input_changed(&self.focus);
        cx.notify();
    }

    fn undo(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.cancel_recall_load();
        if let Some(previous) = self.history.pop() {
            let current = self.snapshot();
            self.future.push(current);
            self.restore(previous, window, cx);
        }
    }

    fn redo(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.cancel_recall_load();
        if let Some(next) = self.future.pop() {
            let current = self.snapshot();
            self.history.push(current);
            self.restore(next, window, cx);
        }
    }

    fn replace(
        &mut self,
        range: Range<usize>,
        text: &str,
        composition: Option<Range<usize>>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.cancel_recall_load();
        let mut text = normalize(text);
        if self.on_field_submit.is_some() && text.contains('\n') {
            text = text.replace('\n', " ").into();
        }
        let start = range.start;
        let end = start + text.len();
        let (marked, anchor, caret) = match &composition {
            Some(selection) if !text.is_empty() => (
                Some(start..end),
                start + byte_offset(&text, selection.start),
                start + byte_offset(&text, selection.end),
            ),
            _ => (None, end, end),
        };
        let changed = self.text[range.clone()] != *text;
        if !changed && self.marked == marked {
            self.set(anchor, caret, false, window, cx);
            return;
        }
        if changed {
            let kind = if composition.is_some() {
                EditKind::Compose
            } else if text.is_empty() {
                EditKind::Delete
            } else if range.is_empty() && !text.contains('\n') {
                EditKind::Insert
            } else {
                EditKind::Other
            };
            self.record(kind);
            let mut value = String::with_capacity(self.text.len() - range.len() + text.len());
            value.push_str(&self.text[..start]);
            value.push_str(&text);
            value.push_str(&self.text[range.end..]);
            self.text = value.into();
        }
        self.anchor = anchor;
        self.caret = caret;
        self.downstream = false;
        self.marked = marked;
        self.goal_x = None;
        self.reveal = true;
        self.error = None;
        window.notify_text_input_changed(&self.focus);
        cx.notify();
    }

    fn replacement(&self, range: Option<Range<usize>>) -> Range<usize> {
        range
            .map(|range| byte_range(&self.text, range))
            .or_else(|| self.marked.clone())
            .unwrap_or_else(|| self.selection())
    }

    pub(super) fn insert_paths(&mut self, text: &str, window: &Window, cx: &mut Context<Self>) {
        if !text.is_empty() {
            self.replace(self.selection(), text, None, window, cx);
        }
    }

    fn paste(&mut self, item: ClipboardItem, window: &Window, cx: &mut Context<Self>) {
        let mut paths = Vec::new();
        let mut text = String::new();
        let mut image = None;
        for entry in item.into_entries() {
            match entry {
                ClipboardEntry::ExternalPaths(external) => {
                    paths.extend(external.paths().iter().cloned())
                }
                ClipboardEntry::String(string) => text.push_str(&string.text),
                ClipboardEntry::Image(pasted) => image = Some(pasted),
            }
        }
        if self.field && text.is_empty() {
            return;
        }
        if !self.field && !paths.is_empty() {
            self.add_attachments(paths, cx);
        } else if !text.is_empty() {
            self.replace(self.selection(), &text, None, window, cx);
        } else if let Some(image) = image {
            self.attach_image(image, cx);
        }
    }

    /// The start or end of the caret's visual row, and the affinity that draws it there.
    fn row_edge(&self, end: bool) -> (usize, bool) {
        let row = self
            .layout()
            .filter(|layout| !layout.placeholder)
            .and_then(|layout| layout.rows.get(layout.row_of(self.caret, self.downstream)));
        match row {
            Some(row) if end => (row.end, false),
            Some(row) => (row.start, true),
            None if end => (line_end(&self.text, self.caret), false),
            None => (line_start(&self.text, self.caret), true),
        }
    }

    fn vertical(&mut self, delta: isize, extend: bool, window: &Window, cx: &mut Context<Self>) {
        let Some((goal, caret, downstream)) = self.layout().map(|layout| {
            let row = layout.row_of(self.caret, self.downstream);
            let goal = self
                .goal_x
                .unwrap_or_else(|| layout.x_in_row(row, self.caret));
            let target = row as isize + delta;
            let (caret, downstream) = if target < 0 {
                (0, true)
            } else if target as usize >= layout.rows.len() {
                (self.text.len(), false)
            } else {
                let line = layout.line_height;
                layout.index_for(point(goal, line * target as usize + line / 2.))
            };
            (goal, caret, downstream)
        }) else {
            return;
        };
        self.goal_x = Some(goal);
        let anchor = if extend { self.anchor } else { caret };
        self.set(anchor, caret, downstream, window, cx);
    }

    fn command(&mut self, command: &Edit, window: &mut Window, cx: &mut Context<Self>) {
        use Edit::*;
        if !self.focused(window)
            || (self.marked.is_some() && matches!(*command, Up | Down | SelectUp | SelectDown))
        {
            cx.propagate();
            return;
        }
        let range = self.selection();
        let text = &self.text;
        let (anchor, caret) = match *command {
            Left | Right => {
                let next = match (*command == Left, range.is_empty()) {
                    (true, true) => prev_boundary(text, self.caret),
                    (true, false) => range.start,
                    (false, true) => next_boundary(text, self.caret),
                    (false, false) => range.end,
                };
                (next, next)
            }
            SelectLeft => (self.anchor, prev_boundary(text, self.caret)),
            SelectRight => (self.anchor, next_boundary(text, self.caret)),
            WordLeft => {
                let next = word_start(text, self.caret);
                (next, next)
            }
            WordRight => {
                let next = word_end(text, self.caret);
                (next, next)
            }
            SelectWordLeft => (self.anchor, word_start(text, self.caret)),
            SelectWordRight => (self.anchor, word_end(text, self.caret)),
            Up | Down | SelectUp | SelectDown => {
                let delta = if matches!(*command, Up | SelectUp) {
                    -1
                } else {
                    1
                };
                if !matches!(*command, Up | Down) || !self.recall_arrow(delta < 0, window, cx) {
                    self.vertical(delta, matches!(*command, SelectUp | SelectDown), window, cx);
                }
                return;
            }
            Home | End | SelectHome | SelectEnd => {
                let (edge, downstream) = self.row_edge(matches!(*command, End | SelectEnd));
                let anchor = if matches!(*command, SelectHome | SelectEnd) {
                    self.anchor
                } else {
                    edge
                };
                self.goal_x = None;
                self.set(anchor, edge, downstream, window, cx);
                return;
            }
            DocStart => (0, 0),
            DocEnd => (text.len(), text.len()),
            SelectDocStart => (self.anchor, 0),
            SelectDocEnd => (self.anchor, text.len()),
            SelectAll => (0, text.len()),
            Backspace | Delete | BackspaceWord | DeleteWord => {
                let range = if !range.is_empty() {
                    range
                } else {
                    match *command {
                        Backspace => prev_boundary(text, self.caret)..self.caret,
                        Delete => self.caret..next_boundary(text, self.caret),
                        BackspaceWord => word_start(text, self.caret)..self.caret,
                        _ => self.caret..word_end(text, self.caret),
                    }
                };
                self.replace(range, "", None, window, cx);
                return;
            }
            CopyText | CutText | PasteText => {
                self.clipboard_edit(*command, window, cx);
                return;
            }
            Submit | Insert | FollowUp | Newline if self.on_field_submit.is_some() => {
                if *command == Submit {
                    if self.marked.take().is_some() {
                        window.notify_text_input_changed(&self.focus);
                        cx.notify();
                    } else if let Some(submit) = &self.on_field_submit {
                        submit(window, cx);
                    }
                }
                return;
            }
            Submit | Insert | FollowUp if self.field => {
                if self.marked.take().is_none() {
                    self.replace(range, "\n", None, window, cx);
                }
                return;
            }
            Newline => {
                self.replace(range, "\n", None, window, cx);
                return;
            }
            Insert => {
                if self.marked.is_none() {
                    self.insert(cx);
                }
                return;
            }
            Submit | FollowUp => {
                if self.marked.is_some() {
                    // Enter confirms an IME composition instead of sending.
                    self.marked = None;
                    window.notify_text_input_changed(&self.focus);
                    cx.notify();
                } else {
                    self.submit(*command == FollowUp, cx);
                }
                return;
            }
            Undo => {
                self.undo(window, cx);
                return;
            }
            Redo => {
                self.redo(window, cx);
                return;
            }
        };
        self.select(anchor, caret, window, cx);
    }

    fn clipboard_edit(&mut self, command: Edit, window: &Window, cx: &mut Context<Self>) {
        match command {
            Edit::CopyText | Edit::CutText => {
                let range = self.selection();
                if !range.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(
                        self.text[range.clone()].into(),
                    ));
                    if command == Edit::CutText {
                        self.replace(range, "", None, window, cx);
                    }
                }
            }
            Edit::PasteText => {
                if let Some(item) = cx.read_from_clipboard() {
                    self.paste(item, window, cx);
                }
            }
            _ => {}
        }
    }

    fn open_edit_menu(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dragging = false;
        // This owns a local draft; a disconnected session disables sending, not editing.
        self.menu = Some(Popup::open(
            position,
            Some(self.focus.clone()),
            window,
            cx,
            |c, _, _, cx| {
                c.menu = None;
                cx.notify();
            },
        ));
        window.prevent_default();
        cx.stop_propagation();
        cx.notify();
    }

    fn pick_edit_menu(
        &mut self,
        command: Option<Edit>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(menu) = self.menu.take() else { return };
        menu.restore_focus(window, cx);
        if command == Some(Edit::SelectAll) {
            self.select(0, self.text.len(), window, cx);
        } else if let Some(command) = command {
            self.clipboard_edit(command, window, cx);
        }
        cx.notify();
    }

    fn edit_menu(&self, window: &Window, cx: &Context<Self>) -> Option<AnyElement> {
        let has = self.anchor != self.caret;
        self.menu.as_ref().map(|menu| {
            menu.render(
                if self.field { "Text field" } else { "Composer" },
                vec![
                    Item::new(Edit::CutText, "Cut", "scissors")
                        .keys("Ctrl+X")
                        .enabled(has),
                    Item::new(Edit::CopyText, "Copy", "copy")
                        .keys("Ctrl+C")
                        .enabled(has),
                    Item::new(Edit::PasteText, "Paste", "clipboard").keys("Ctrl+V"),
                    Item::new(Edit::SelectAll, "Select all", "list")
                        .keys("Ctrl+A")
                        .separate()
                        .enabled(!self.text.is_empty()),
                ],
                window,
                cx,
                Self::pick_edit_menu,
            )
        })
    }

    fn with_edit_menu(
        &self,
        editor: impl IntoElement,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        if let Some(menu) = self.edit_menu(window, cx) {
            // The popup must not inherit the editor's key bindings (notably Enter to send).
            column()
                .w_full()
                .child(editor)
                .child(menu)
                .into_any_element()
        } else {
            editor.into_any_element()
        }
    }

    // ----- pointer -----

    fn hit(&self, position: Point<Pixels>) -> (usize, bool) {
        self.layout().map_or((self.text.len(), false), |layout| {
            layout.index_for(position - layout.origin)
        })
    }

    // Route ordinary key text to the focused editor synchronously. The platform
    // handler may still belong to the preceding field. IME commits stay native.
    fn before_input(&mut self, event: &KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        if !self.focused(w) {
            return;
        }
        let k = &event.keystroke;
        if keyboard_open(k) {
            let position = self.layout().map_or_else(
                || w.mouse_position(),
                |layout| {
                    let p = layout.origin + layout.point_for(self.caret, self.downstream);
                    point(
                        p.x,
                        (p.y + layout.line_height)
                            .clamp(layout.bounds.top(), layout.bounds.bottom()),
                    )
                },
            );
            self.open_edit_menu(position, w, cx);
            return;
        }
        let m = k.modifiers;
        if !event.prefer_character_input && !m.platform && !m.function && self.marked.is_none() {
            let session_key = !self.field && self.enabled && self.menu.is_none();
            let key = match (m.control, m.alt, m.shift, k.key.as_str()) {
                (false, false, false, "left") => {
                    if session_key && self.text.is_empty() && self.attachments.is_empty() {
                        Some("left")
                    } else {
                        self.command(&Edit::Left, w, cx);
                        cx.stop_propagation();
                        return;
                    }
                }
                (false, false, false, "tab") if !self.field => {
                    self.complete_or_focus_actions(cx, w);
                    return;
                }
                (false, false, true, "tab") => Some("tab"), // cycle thinking, not completion
                (false, false, false, "escape") => Some("escape"),
                (false, false, false, "f5") => Some("f5"),
                (false, true, false, "a") => Some("a"),
                (false, true, false, "m") => Some("m"),
                (false, true, false, "r") => Some("r"),
                (true, false, false, "r") => Some("r"), // omp's prompt-history search
                (true, false, false, "s") => Some("s"),
                (true, false, _, "p") => Some("p"),
                (true, false, _, "o") => Some("o"),
                _ => None,
            };
            if let Some(key) = key
                && session_key
            {
                self.cancel_recall_load();
                if !event.is_held {
                    cx.emit(Intent::NativeKey {
                        key,
                        mods: deck_term::input::Mods {
                            ctrl: m.control,
                            alt: m.alt,
                            shift: m.shift,
                        },
                    });
                }
                cx.stop_propagation();
                return;
            }
        }
        if !event.prefer_character_input
            && self.marked.is_none()
            && !k.modifiers.control
            && !k.modifiers.platform
            && !k.modifiers.alt
            && let Some(t) = k
                .key_char
                .as_deref()
                .filter(|t| !t.is_empty() && !t.chars().any(char::is_control))
        {
            self.replace(self.replacement(None), t, None, w, cx);
            cx.stop_propagation();
        }
    }
    fn complete_or_focus_actions(&mut self, cx: &mut Context<Self>, window: &mut Window) {
        if self.text.starts_with('/') && self.attachments.is_empty() {
            if self.can_insert() {
                cx.emit(Intent::Complete(self.text.clone()));
                self.insert(cx);
            }
            cx.stop_propagation();
        } else if self.actions_available {
            self.actions_focus.focus(window, cx);
            cx.stop_propagation();
        }
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus(window, cx);
        window.request_virtual_keyboard();
        let (index, downstream) = self.hit(event.position);
        self.goal_x = None;
        match event.click_count {
            1 => {
                self.dragging = true;
                let anchor = if event.modifiers.shift {
                    self.anchor
                } else {
                    index
                };
                self.set(anchor, index, downstream, window, cx);
            }
            2 => {
                let word = word_at(&self.text, index);
                self.set(word.start, word.end, false, window, cx);
            }
            _ => {
                let (start, end) = (line_start(&self.text, index), line_end(&self.text, index));
                self.set(start, end, false, window, cx);
            }
        }
    }

    fn drag(&mut self, event: &MouseMoveEvent, window: &Window, cx: &mut Context<Self>) {
        if event.pressed_button != Some(MouseButton::Left) {
            self.dragging = false;
            return;
        }
        let Some(layout) = self.layout() else {
            return;
        };
        // Dragging past the field's edge scrolls it.
        let bounds = layout.bounds;
        let most = (layout.height() - bounds.size.height).max(px(0.));
        let overshoot = if event.position.y < bounds.top() {
            event.position.y - bounds.top()
        } else if event.position.y > bounds.bottom() {
            event.position.y - bounds.bottom()
        } else {
            px(0.)
        };
        let (index, downstream) = layout.index_for(event.position - layout.origin);
        if overshoot != px(0.) {
            self.scroll = (self.scroll + overshoot).max(px(0.)).min(most);
            cx.notify();
        }
        self.set(self.anchor, index, downstream, window, cx);
    }

    fn wheel(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
        let Some(layout) = self.layout() else {
            return;
        };
        let most = (layout.height() - layout.bounds.size.height).max(px(0.));
        if most == px(0.) {
            return;
        }
        let next = (self.scroll - event.delta.pixel_delta(layout.line_height).y)
            .max(px(0.))
            .min(most);
        if next != self.scroll {
            self.scroll = next;
            cx.notify();
            cx.stop_propagation();
        }
    }

    // ----- render -----

    fn hint(&self) -> &'static str {
        match (self.enabled, self.busy) {
            (false, _) => "",
            (true, false) => "↵ send · ⇧↵ new line",
            (true, true) if cfg!(target_os = "macos") => "↵ steer · ⌘↵ follow up",
            (true, true) => "↵ steer · Ctrl+↵ follow up",
        }
    }

    fn chip(&self, ix: usize, path: &Path, cx: &Context<Self>) -> Stateful<Div> {
        let name: SharedString = path
            .file_name()
            .map_or_else(
                || path.display().to_string(),
                |name| name.to_string_lossy().into_owned(),
            )
            .into();
        let image = path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| {
                matches!(
                    extension.to_ascii_lowercase().as_str(),
                    "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "svg" | "tif" | "tiff"
                )
            });
        row()
            .id(("attachment", ix))
            .min_w_0()
            .max_w_full()
            .h(px(26.))
            .pl_2()
            .pr_1()
            .gap_1()
            .rounded_md()
            .border_1()
            .border_color(rgb(LINE))
            .bg(rgb(SELECT))
            .text_size(px(12.))
            .text_color(rgb(INK))
            .child(
                icon(if image { "\u{e0f6}" } else { "\u{e0c0}" })
                    .text_size(px(13.))
                    .text_color(rgb(TEAL))
                    .flex_shrink_0(),
            )
            .child(div().min_w_0().max_w(px(220.)).truncate().child(name))
            .child(
                div()
                    .id(("detach", ix))
                    .size(px(18.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_sm()
                    .cursor_pointer()
                    .text_color(rgb(MUTED))
                    .hover(|style| style.bg(rgb(LINE)).text_color(rgb(INK)))
                    .child(icon("\u{e1b2}").text_size(px(12.)))
                    .on_click(cx.listener(move |composer, _, window, cx| {
                        composer.detach(ix, cx);
                        composer.focus(window, cx);
                    })),
            )
    }
}

fn action_button(id: &'static str, glyph: &'static str, text: &'static str) -> Stateful<Div> {
    row()
        .id(id)
        .h(px(28.))
        .px_2()
        .gap(px(5.))
        .flex_shrink_0()
        .rounded_lg()
        .border_1()
        .border_color(rgb(crate::chrome::CONTROL_LINE))
        .text_size(px(12.))
        .whitespace_nowrap()
        .child(icon(glyph).text_size(px(14.)))
        .child(text)
}

fn primary(glyph: &'static str, text: &'static str, active: bool) -> Stateful<Div> {
    let base = action_button("send", glyph, text)
        .px_3()
        .font_weight(FontWeight::SEMIBOLD);
    if active {
        base.cursor_pointer()
            .map(crate::chrome::raised)
            .hover(|style| {
                crate::chrome::lift(style)
                    .bg(rgb(BLUE))
                    .border_color(rgb(INK))
                    .text_color(rgb(FIELD))
            })
    } else {
        base.bg(rgb(FIELD)).text_color(rgb(MUTED))
    }
}

fn secondary(
    id: &'static str,
    glyph: &'static str,
    text: &'static str,
    active: bool,
    accent: u32,
) -> Stateful<Div> {
    let base = action_button(id, glyph, text).bg(rgb(FIELD));
    if active {
        if accent != INK {
            return crate::chrome::toned(base.cursor_pointer(), accent);
        }
        base.bg(crate::chrome::button_face(FIELD))
            .text_color(rgb(INK))
            .cursor_pointer()
            .hover(|style| crate::chrome::lift(style).bg(rgb(SELECT)))
    } else {
        base.text_color(rgb(MUTED)).opacity(0.65)
    }
}

impl Render for Composer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.field {
            let editor = column()
                .id(("field", cx.entity_id()))
                .key_context(KEY_CONTEXT)
                .track_focus(&self.focus)
                .w_full()
                .flex_shrink_0()
                .rounded_lg()
                .border_1()
                .border_color(rgb(LINE))
                .bg(rgb(FIELD))
                .p_2()
                .focus(|s| s.border_color(rgb(BLUE)))
                .cursor(CursorStyle::IBeam)
                .on_action(cx.listener(Self::command))
                .on_key_down(cx.listener(Self::before_input))
                .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|c, e: &MouseDownEvent, w, cx| {
                        c.open_edit_menu(e.position, w, cx);
                    }),
                )
                .on_scroll(cx.listener(|c, e: &ScrollEvent, _, cx| c.wheel(e, cx)))
                .child(Area {
                    entity: cx.entity(),
                });
            return self.with_edit_menu(editor, window, cx);
        }
        let compact = window.viewport_size().height / window.rem_size() < 35.;
        let pending = self.inflight.is_some();
        let can_submit = self.can_submit();
        let can_insert = self.can_insert();
        let stopping = matches!(self.inflight, Some(Inflight::Stop));

        let send = if pending && !stopping {
            primary("\u{e296}", "Sending…", false)
        } else if self.busy {
            primary("\u{e049}", "Steer", can_submit)
        } else {
            primary("\u{e04a}", "Send", can_submit)
        };

        let options = row()
            .gap(px(6.))
            .min_w(px(if compact { 94. } else { 166. }))
            .flex_1()
            .child(
                button("attach")
                    .size(px(28.))
                    .p_0()
                    .justify_center()
                    .flex_shrink_0()
                    .bg(rgb(FIELD))
                    .border_color(rgb(LINE))
                    .child(icon("\u{e12d}").text_size(px(16.)))
                    .tooltip(tip("Attach files"))
                    .on_click(cx.listener(|composer, _, window, cx| {
                        composer.attach(cx);
                        composer.focus(window, cx);
                    })),
            )
            .child(
                button("composer-model")
                    .h(px(28.))
                    .gap(px(5.))
                    .rounded_full()
                    .min_w_0()
                    .bg(rgb(SELECT))
                    .border_color(rgb(LINE))
                    .text_color(rgb(INK))
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(
                        icon("\u{e0a9}")
                            .text_size(px(14.))
                            .text_color(rgb(BLUE))
                            .flex_shrink_0(),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .max_w(px(240.))
                            .truncate()
                            .child(self.model.clone().unwrap_or_else(|| "Select model".into())),
                    )
                    .when_some(self.thinking.clone().filter(|_| !compact), |chip, level| {
                        chip.child(
                            div()
                                .max_w(px(74.))
                                .flex_shrink_0()
                                .rounded_full()
                                .bg(rgb(FIELD))
                                .px(px(5.))
                                .text_size(px(11.))
                                .text_color(rgb(GOLD))
                                .truncate()
                                .child(level),
                        )
                    })
                    .child(
                        icon("\u{e06d}")
                            .text_size(px(12.))
                            .text_color(rgb(MUTED))
                            .flex_shrink_0(),
                    )
                    .tooltip(tip("Choose model and thinking level"))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(Intent::Models))),
            );

        let actions = row()
            .ml_auto()
            .min_w_0()
            .max_w_full()
            .flex_wrap()
            .justify_end()
            .gap(px(6.))
            .when(self.busy, |bar| {
                bar.child(
                    secondary(
                        "stop",
                        "\u{e167}",
                        if stopping { "Stopping…" } else { "Stop" },
                        self.enabled && !pending,
                        DANGER,
                    )
                    .when(self.enabled && !pending, |stop| {
                        stop.on_click(cx.listener(|composer, _, _, cx| composer.stop(cx)))
                    }),
                )
                .child(
                    secondary("follow-up", "\u{e0a2}", "Follow up", can_submit, TEAL).when(
                        can_submit,
                        |queue| {
                            queue.on_click(cx.listener(|composer, _, window, cx| {
                                composer.submit(true, cx);
                                composer.focus(window, cx);
                            }))
                        },
                    ),
                )
            })
            .child(
                secondary("insert", "\u{e183}", "Insert", can_insert, INK).when(
                    can_insert,
                    |insert| {
                        insert.on_click(cx.listener(|composer, _, window, cx| {
                            composer.insert(cx);
                            composer.focus(window, cx);
                        }))
                    },
                ),
            )
            .child(send.when(can_submit, |send| {
                send.on_click(cx.listener(|composer, _, window, cx| {
                    composer.submit(false, cx);
                    composer.focus(window, cx);
                }))
            }));

        let toolbar = row()
            .flex_shrink_0()
            .mx_1()
            .mb_1()
            .px_2()
            .py(px(3.))
            .gap(px(6.))
            .flex_wrap()
            .rounded_xl()
            .border_1()
            .border_color(rgb(LINE))
            .bg(rgb(PANEL))
            .child(options)
            .child(actions);

        let expanded = self.expanded;
        let editor_tools = row()
            .flex_shrink_0()
            .pl(px(14.))
            .pr_2()
            .pb_1()
            .when(!compact || expanded, |r| {
                r.child(
                    label(self.hint())
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(11.)),
                )
            })
            .child(
                button("expand-composer")
                    .size(px(20.))
                    .p_0()
                    .justify_center()
                    .flex_shrink_0()
                    .child(icon(if expanded { "\u{e228}" } else { "\u{e211}" }).text_size(px(14.)))
                    .tooltip(tip(if expanded {
                        "Shrink editor"
                    } else {
                        "Expand editor"
                    }))
                    .on_click(cx.listener(|composer, _, window, cx| {
                        composer.expanded = !composer.expanded;
                        composer.reveal = true;
                        composer.focus(window, cx);
                        cx.notify();
                    })),
            );

        let editor =
            div()
                .id("composer")
                .key_context("Composer SessionComposer")
                .on_key_down(cx.listener(Self::before_input))
                .track_focus(&self.focus)
                .w_full()
                .flex()
                .flex_col()
                .rounded_2xl()
                .border_1()
                .border_color(rgb(LINE))
                .bg(rgb(FIELD))
                .shadow_md()
                .focus(|style| style.border_color(rgb(BLUE)).shadow_lg())
                .drag_over::<ExternalPaths>(|style, _, _, _| style.border_color(rgb(TEAL)))
                .on_drop(cx.listener(|composer, paths: &ExternalPaths, window, cx| {
                    composer.add_attachments(paths.paths().iter().cloned(), cx);
                    composer.focus(window, cx);
                }))
                .on_action(cx.listener(Self::command))
                .when(!self.attachments.is_empty(), |card| {
                    card.child(
                        div()
                            .id("attachments")
                            .max_h(px(82.))
                            .overflow_y_scroll()
                            .flex()
                            .flex_wrap()
                            .gap_1()
                            .px_3()
                            .pt_2()
                            .children(
                                self.attachments
                                    .iter()
                                    .enumerate()
                                    .map(|(ix, path)| self.chip(ix, path, cx)),
                            ),
                    )
                })
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .px(px(12.))
                        .when(compact && !expanded, |r| r.pr(px(36.)))
                        .pt(px(6.))
                        .pb(px(3.))
                        .cursor(CursorStyle::IBeam)
                        .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(|c, e: &MouseDownEvent, w, cx| {
                                c.open_edit_menu(e.position, w, cx);
                            }),
                        )
                        .on_scroll(cx.listener(|composer, event: &ScrollEvent, _, cx| {
                            composer.wheel(event, cx)
                        }))
                        .child(Area {
                            entity: cx.entity(),
                        }),
                )
                .when_some(self.error.clone(), |card, error| {
                    card.child(
                        row()
                            .px_3()
                            .pb_1()
                            .gap_1()
                            .text_size(px(12.))
                            .text_color(rgb(DANGER))
                            .child(icon("\u{e1b2}").text_size(px(12.)).flex_shrink_0())
                            .child(div().min_w_0().child(error)),
                    )
                })
                .relative()
                .child(editor_tools.when(compact && !expanded, |r| r.absolute().right_0().top_1()))
                .child(toolbar);
        self.with_edit_menu(editor, window, cx)
    }
}

impl EntityInputHandler for Composer {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = byte_range(&self.text, range);
        *actual = Some(utf16_range(&self.text, range.clone()));
        Some(self.text[range].into())
    }

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.text.encode_utf16().count())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: utf16_range(&self.text, self.selection()),
            reversed: self.caret < self.anchor,
        })
    }

    fn set_selected_text_range(
        &mut self,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = byte_range(&self.text, range);
        self.select(range.start, range.end, window, cx);
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked
            .clone()
            .map(|range| utf16_range(&self.text, range))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.marked.take().is_some() {
            window.notify_text_input_changed(&self.focus);
            cx.notify();
        }
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.replace(self.replacement(range), text, None, window, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selection: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let selection = selection.unwrap_or_else(|| {
            let end = text.encode_utf16().count();
            end..end
        });
        self.replace(self.replacement(range), text, Some(selection), window, cx);
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let layout = self.layout()?;
        let line = layout.line_height;
        if layout.placeholder {
            return Some(Bounds::new(layout.origin, size(px(0.), line)));
        }
        let range = byte_range(&self.text, range);
        let row = layout.row_of(range.start, true);
        let end = range.end.min(layout.rows.get(row)?.end).max(range.start);
        let left = layout.x_in_row(row, range.start);
        let right = layout.x_in_row(row, end);
        Some(layout.absolute(Bounds::new(
            point(left, line * row),
            size(right - left, line),
        )))
    }

    fn selection_bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Bounds<Pixels>> {
        let rects = self.layout().map(|layout| {
            layout
                .selection_rects(byte_range(&self.text, range.clone()))
                .into_iter()
                .map(|rect| layout.absolute(rect))
                .collect::<Vec<_>>()
        });
        match rects {
            Some(rects) if !rects.is_empty() => rects,
            _ => self
                .bounds_for_range(range, bounds, window, cx)
                .into_iter()
                .collect(),
        }
    }

    fn character_index_for_point(
        &mut self,
        position: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let layout = self.layout()?;
        layout.bounds.contains(&position).then_some(())?;
        let (index, _) = layout.index_for(position - layout.origin);
        Some(utf16_offset(&self.text, index))
    }
}
