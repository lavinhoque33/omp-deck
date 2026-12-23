use super::{text, *};
use crate::context_menu::{Item, Menu, Popup};
use crate::omp_screen::{secret as masked, select_field};
use desktop::chat_events;
use serde_json::Value;
use std::{
    ops::Range,
    time::{Duration, Instant},
};

#[derive(Clone)]
struct Node {
    id: String,
    generation: u64,
}

impl Node {
    fn new(n: &SNode) -> Self {
        Self {
            id: n.id.clone(),
            generation: n.gen_,
        }
    }

    fn get<'a>(&self, snap: &'a Snap) -> Option<&'a SNode> {
        snap.get(&self.id)
            .filter(|n| n.gen_ == self.generation && !n.hidden())
    }
}

enum Target {
    Transcript,
    Card { node: Node, foldable: bool },
    Editor { node: Node, page: bool },
}

pub(crate) struct ChatMenu {
    popup: Popup,
    uid: u64,
    reset: u64,
    surface: String,
    target: Target,
}

#[derive(Clone, PartialEq, Eq)]
enum Pick {
    Copy,
    Quote,
    SelectAll,
    Cut,
    Paste,
    Fold,
    Command,
    Output,
    Task,
    Open,
    Send(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CopyKind {
    Command,
    Output,
    Task,
}

impl Pick {
    fn copy_kind(&self) -> Option<CopyKind> {
        match self {
            Self::Command => Some(CopyKind::Command),
            Self::Output => Some(CopyKind::Output),
            Self::Task => Some(CopyKind::Task),
            _ => None,
        }
    }
}

const COPY_FLASH: Duration = Duration::from_millis(1200);

pub(super) struct CopyFlash {
    when: Instant,
    uid: u64,
    reset: u64,
    node: Node,
    kind: CopyKind,
}

impl CopyFlash {
    fn applies(&self, snap: &Snap, uid: u64, n: &SNode, pick: &Pick) -> bool {
        self.uid == uid
            && self.reset == snap.resets
            && self.node.id == n.id
            && self.node.generation == n.gen_
            && pick.copy_kind() == Some(self.kind)
            && self.when.elapsed() < COPY_FLASH
    }
}

pub(crate) struct Offered<'a> {
    pub(crate) id: &'a str,
    pub(crate) label: Option<&'a str>,
    pub(crate) keys: Option<&'a str>,
    pub(crate) glyph: Option<&'a str>,
    pub(crate) danger: bool,
    pub(crate) disabled: bool,
    pub(crate) separator: bool,
}

fn node_menu(n: &SNode) -> &[Value] {
    n.obj("actions")
        .and_then(|a| a.get("menu"))
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

pub(crate) fn offered_actions(n: &SNode) -> impl Iterator<Item = Offered<'_>> {
    let mut separator = false;
    n.arr("tools")
        .iter()
        .chain(node_menu(n))
        .filter_map(move |entry| {
            let get = |key: &str| entry.get(key).and_then(Value::as_str);
            if entry.as_str() == Some("-") {
                separator = true;
                return None;
            }
            let id = entry.as_str().or_else(|| get("id"))?;
            if matches!(id, "toggle" | "zoom" | "select" | "activate") {
                return None;
            }
            Some(Offered {
                id,
                label: get("label"),
                keys: get("keys"),
                glyph: get("icon"),
                danger: entry.get("danger").and_then(Value::as_bool) == Some(true),
                disabled: entry
                    .get("disabled")
                    .is_some_and(|v| v.as_bool() != Some(false)),
                separator: std::mem::take(&mut separator),
            })
        })
}

pub(crate) fn action_glyph(id: &str) -> &'static str {
    let id = id.split_once('=').map_or(id, |(action, _)| action);
    match id {
        "retry" | "rerun" | "refresh" => "refresh",
        "stop" | "kill" | "cancel" | "abort" => "stop",
        "rewind" | "undo" => "rewind",
        "edit" => "edit",
        "delete" | "remove" => "trash",
        "expand" | "collapse" | "toggle" => "chev",
        "copy" => "copy",
        "branch" => "branch",
        "history" => "history",
        "inject" | "send" => "send",
        "focus" => "message",
        "open" => "external-link",
        _ => id
            .rsplit_once(['-', '.'])
            .map_or("dot", |(_, last)| action_glyph(last)),
    }
}

pub(crate) fn action_label(id: &str) -> String {
    let label = id
        .split_once('=')
        .map_or(id, |(action, _)| action)
        .replace(['-', '_'], " ");
    let mut chars = label.chars();
    let mut out = String::new();
    if let Some(first) = chars.next() {
        out.extend(first.to_uppercase());
        out.push_str(chars.as_str());
    }
    out
}

pub(super) fn has_menu(n: &SNode) -> bool {
    !n.arr("tools").is_empty() || !node_menu(n).is_empty()
}

fn command(n: &SNode) -> Option<&str> {
    n.str("command").filter(|c| !c.trim().is_empty())
}

fn command_target(n: &SNode) -> Option<&Value> {
    (n.str("targetKind") == Some("command")
        || n.arr("tools")
            .iter()
            .any(|e| e.get("id").and_then(Value::as_str) == Some("copy")))
    .then(|| n.get("target"))
    .flatten()
}

fn has_prop_text(value: &Value) -> bool {
    value.as_str().map_or_else(
        || !desktop::prop_value(value).trim().is_empty(),
        |s| !text::clean(s).trim().is_empty(),
    )
}

fn task(n: &SNode) -> Option<String> {
    n.get("task")
        .map(desktop::prop_value)
        .filter(|value| !value.trim().is_empty())
}

fn output_kind(n: &SNode) -> bool {
    !n.hidden()
        && match n.kind.as_str() {
            "code" => !n.role().ends_with(".command") && !n.role().ends_with(".input"),
            "diff" => true,
            _ => text::eval_result(n),
        }
}

fn output(snap: &Snap, n: &SNode) -> String {
    fn walk(snap: &Snap, n: &SNode, out: &mut String, eval: bool) {
        let cell = eval && n.role() == "omp.run";
        for child in snap.kids(n).filter(|child| !child.hidden()) {
            if cell && !text::eval_result(child) {
                continue;
            }
            if !output_kind(child) {
                walk(snap, child, out, eval);
                continue;
            }
            let plain = crate::omp_screen::copy_text(snap, child);
            if !plain.trim().is_empty() {
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(plain.trim_end_matches('\n'));
            }
        }
    }
    let mut out = String::new();
    walk(snap, n, &mut out, text::eval_tool(n));
    out
}

fn href(n: &SNode) -> Option<&str> {
    n.str("href")
        .filter(|_| n.kind == "image" || n.str("targetKind") == Some("path"))
}

pub(super) fn target_link(n: &SNode) -> Option<&str> {
    href(n).filter(|url| openable(url))
}

fn openable(url: &str) -> bool {
    url.starts_with("https://")
        || url.starts_with("http://")
        || url.starts_with("mailto:")
        || url.starts_with("file:///")
}

fn card_items(snap: &Snap, n: &SNode, connected: bool) -> Vec<Item<Pick>> {
    fn has_body(snap: &Snap, n: &SNode) -> bool {
        snap.kids(n)
            .filter(|child| !child.hidden())
            .any(|child| output_kind(child) || has_body(snap, child))
    }
    let has_output = has_body(snap, n);
    let has_task = n.kind == "agent" && n.get("task").is_some_and(has_prop_text);
    let has_command =
        n.kind != "agent" && (command(n).is_some() || command_target(n).is_some_and(has_prop_text));
    let copy = || {
        if has_command {
            Some(Item::new(Pick::Command, "Copy command", "copy"))
        } else if has_task {
            Some(Item::new(Pick::Task, "Copy task", "copy"))
        } else {
            has_output.then(|| Item::new(Pick::Output, "Copy output", "file-text"))
        }
    };
    let open =
        || href(n).map(|url| Item::new(Pick::Open, "Open", "external-link").enabled(openable(url)));
    let mut items: Vec<Item<Pick>> = Vec::new();
    let mut add = |item: Item<Pick>| {
        if !items.iter().any(|existing| existing.action == item.action) {
            items.push(item);
        }
    };
    for entry in offered_actions(n) {
        let item = match entry.id {
            "copy" => copy(),
            "open" => open(),
            id => Some(
                Item::new(
                    Pick::Send(id.to_owned()),
                    action_label(id),
                    action_glyph(id),
                )
                .enabled(connected && !n.flag("readonly")),
            ),
        };
        if let Some(mut item) = item {
            if let Some(label) = entry.label {
                item.label = label.into();
            }
            if let Some(glyph) = entry.glyph {
                item.glyph = desktop::chat_glyph(glyph);
            }
            item.keys = entry.keys.map(Into::into);
            item.enabled &= !entry.disabled;
            item.danger = entry.danger;
            item.separator = entry.separator;
            add(item);
        }
    }
    // Object entries are a complete, curated menu (e.g. /btw), not suggestions.
    if !node_menu(n).iter().any(Value::is_object) {
        if let Some(item) = open() {
            add(item);
        }
        if let Some(item) = copy() {
            add(item);
        }
        if has_output {
            add(Item::new(Pick::Output, "Copy output", "file-text"));
        }
    }
    items
}

fn cursor(n: &SNode) -> usize {
    n.num("cursor").map_or_else(
        || n.text().chars().count(),
        |cursor| desktop::utf16_to_char(n.text(), cursor as usize),
    )
}

fn editor_selection(live: &Conversation, n: &SNode) -> Option<Range<usize>> {
    if masked(n) {
        return None;
    }
    let range = if let Some(s) = live
        .field_selection
        .as_ref()
        .filter(|s| s.is_for(&n.id, n.text()))
    {
        let (start, end) = s.range();
        start..end
    } else {
        let caret = cursor(n);
        let anchor = n
            .num("anchor")
            .map_or(caret, |a| desktop::utf16_to_char(n.text(), a as usize));
        anchor.min(caret)..anchor.max(caret)
    };
    (!range.is_empty()).then_some(range)
}

fn editor_edit(
    snap: &Snap,
    n: &SNode,
    range: Range<usize>,
    replacement: &str,
) -> deck_tsp::wire::Event {
    let mut from = 0;
    let mut to = 0;
    let mut len = 0;
    for (i, ch) in n.text().chars().enumerate() {
        let units = ch.len_utf16() as u32;
        if i < range.start {
            from += units;
        }
        if i < range.end {
            to += units;
        }
        len += units;
    }
    let cursor = from + replacement.encode_utf16().count() as u32;
    chat_events::edit(&snap.sf, &n.id, from, to, replacement, cursor, len)
}

impl Deck {
    fn open_chat_menu(
        &mut self,
        uid: u64,
        target: Target,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.desktop.active() != Some(uid) || self.was_modal {
            return;
        }
        let editor = matches!(target, Target::Editor { .. });
        let snap = if matches!(target, Target::Editor { page: true, .. }) {
            let Some(page) = &self.live.page else { return };
            page
        } else {
            &self.live.snap
        };
        let node = match &target {
            Target::Transcript => None,
            Target::Card { node, .. } | Target::Editor { node, .. } => Some(node),
        };
        if node.is_some_and(|node| node.get(snap).is_none()) {
            return;
        }
        let reset = snap.resets;
        let surface = snap.sf.clone();
        let return_to = if editor {
            self.live
                .remote_focus
                .clone()
                .or_else(|| window.focused(cx))
        } else {
            Some(self.workspace_focus.clone())
        };
        self.live.end_drag();
        self.request_focus = false;
        let popup = Popup::open(position, return_to, window, cx, |d, _, _, cx| {
            if matches!(d.menu, Some(Menu::Chat(_))) {
                d.menu = None;
                cx.notify();
            }
        });
        self.menu = Some(Menu::Chat(ChatMenu {
            popup,
            uid,
            reset,
            surface,
            target,
        }));
        cx.stop_propagation();
        cx.notify();
    }

    pub(crate) fn transcript_menu_key(
        &mut self,
        key: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.workspace_focus.is_focused(window) || self.was_modal {
            return false;
        }
        let (Some(uid), Some(state)) = (self.desktop.active(), &self.live.state) else {
            return false;
        };
        if crate::context_menu::keyboard_open(key) {
            let bounds = state.viewport_bounds();
            self.open_transcript_menu(uid, bounds.origin + point(px(12.), px(12.)), window, cx);
            return true;
        }
        if key.modifiers.control
            && !key.modifiers.shift
            && !key.modifiers.alt
            && !key.modifiers.platform
        {
            match key.key.as_str() {
                "a" => {
                    self.live.select_all();
                    cx.notify();
                }
                "c" if self.live.copy(cx) => {}
                _ => return false,
            }
            cx.stop_propagation();
            return true;
        }
        false
    }

    pub(super) fn open_transcript_menu(
        &mut self,
        uid: u64,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_chat_menu(uid, Target::Transcript, position, window, cx);
    }

    pub(crate) fn remote_edit_menu(
        &self,
        uid: u64,
        s: &Snap,
        n: &SNode,
        deck: WeakEntity<Self>,
    ) -> impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static + use<> {
        let node = Node::new(n);
        let sf = s.sf.clone();
        move |e, window, cx| {
            let _ = deck.update(cx, |d, cx| {
                let doc = d.live.page.as_ref().unwrap_or(&d.live.snap);
                if doc.sf == sf {
                    window.prevent_default();
                    d.open_chat_menu(
                        uid,
                        Target::Editor {
                            node: node.clone(),
                            page: d.live.page.is_some(),
                        },
                        e.position,
                        window,
                        cx,
                    );
                }
            });
        }
    }

    fn menu_doc(&self, menu: &ChatMenu) -> Option<&Snap> {
        let snap = match menu.target {
            Target::Editor { page: true, .. } => self.live.page.as_ref()?,
            Target::Editor { page: false, .. } if self.live.page.is_some() => return None,
            _ => &self.live.snap,
        };
        (self.desktop.active() == Some(menu.uid)
            && snap.resets == menu.reset
            && snap.sf == menu.surface)
            .then_some(snap)
    }

    fn chat_menu_items(&self, menu: &ChatMenu) -> Option<(SharedString, Vec<Item<Pick>>)> {
        let snap = self.menu_doc(menu)?;
        let selects = self.live.has_selection();
        let connected =
            self.desktop.connected() && self.active.is_some_and(|i| !self.tabs[i].exited);
        let mut items = Vec::new();
        let title = match &menu.target {
            Target::Transcript | Target::Card { .. } => {
                items.push(
                    Item::new(Pick::Copy, "Copy", "copy")
                        .keys("Ctrl+C")
                        .enabled(selects),
                );
                items.push(
                    Item::new(Pick::Quote, "Add to message", "quote")
                        .keys(crate::selection_bar::KEYS)
                        .enabled(selects),
                );
                items.push(
                    Item::new(Pick::SelectAll, "Select all", "list")
                        .keys("Ctrl+A")
                        .enabled(self.live.selection_extent().is_some()),
                );
                if let Target::Card { node, foldable } = &menu.target {
                    if let Some(n) = node.get(snap) {
                        let mut card = card_items(snap, n, connected);
                        if let Some(first) = card.first_mut() {
                            first.separator = true;
                        }
                        items.extend(card);
                        if *foldable {
                            let (label, glyph) = if self.live.collapsed(n) {
                                ("Expand", "chev")
                            } else {
                                ("Collapse", "chev-up")
                            };
                            items.push(Item::new(Pick::Fold, label, glyph).separate());
                        }
                        if n.role_under("omp.btw.note") {
                            "Side question".into()
                        } else {
                            text::clean(
                                n.str("name")
                                    .or_else(|| n.str("title"))
                                    .filter(|s| !s.trim().is_empty())
                                    .unwrap_or(n.kind.as_str()),
                            )
                            .into_owned()
                            .into()
                        }
                    } else {
                        "Conversation".into()
                    }
                } else {
                    "Conversation".into()
                }
            }
            Target::Editor { node, .. } => {
                let n = node.get(snap)?;
                let selects = editor_selection(&self.live, n).is_some();
                let editable = snap.can_edit && !n.flag("readonly") && connected;
                items = vec![
                    Item::new(Pick::Cut, "Cut", "scissors")
                        .keys("Ctrl+X")
                        .enabled(selects && editable),
                    Item::new(Pick::Copy, "Copy", "copy")
                        .keys("Ctrl+C")
                        .enabled(selects),
                    Item::new(Pick::Paste, "Paste", "clipboard")
                        .keys("Ctrl+V")
                        .enabled(editable),
                    Item::new(Pick::SelectAll, "Select all", "list")
                        .keys("Ctrl+A")
                        .separate()
                        .enabled(!masked(n) && !n.text().is_empty()),
                ];
                if n.flag("sendable") {
                    "Composer".into()
                } else {
                    "Text field".into()
                }
            }
        };
        Some((title, items))
    }

    pub(crate) fn chat_context_menu(
        &self,
        menu: &ChatMenu,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let (title, items) = self
            .chat_menu_items(menu)
            .unwrap_or_else(|| ("Selection".into(), Vec::new()));
        menu.popup
            .render(title, items, window, cx, Self::pick_chat_menu)
    }

    fn pick_chat_menu(&mut self, pick: Option<Pick>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Menu::Chat(menu)) = self.menu.take() else {
            return;
        };
        menu.popup.restore_focus(window, cx);
        cx.notify();
        let Some(pick) = pick else { return };
        if !self
            .chat_menu_items(&menu)
            .is_some_and(|(_, items)| items.iter().any(|item| item.action == pick && item.enabled))
        {
            return;
        }
        let Some(snap) = self.menu_doc(&menu) else {
            return;
        };
        match &menu.target {
            Target::Editor { node, .. } => {
                let Some(n) = node.get(snap) else { return };
                let selection = editor_selection(&self.live, n);
                let focus = !snap.holds_keys(&n.id);
                let uid = menu.uid;
                let sf = &snap.sf;
                match pick {
                    Pick::Copy | Pick::Cut => {
                        let Some(sel) = selection else { return };
                        cx.write_to_clipboard(ClipboardItem::new_string(
                            n.text().chars().skip(sel.start).take(sel.len()).collect(),
                        ));
                        if pick == Pick::Cut {
                            let event = editor_edit(snap, n, sel, "");
                            let focus = focus.then(|| chat_events::focus_field(sf, &n.id));
                            self.live.field_selection = None;
                            if let Some(event) = focus {
                                self.desktop.chat_event(uid, event);
                            }
                            self.desktop.chat_event(uid, event);
                        }
                    }
                    Pick::Paste => {
                        let Some(text) = cx
                            .read_from_clipboard()
                            .and_then(|c| c.text())
                            .filter(|t| !t.is_empty())
                        else {
                            return;
                        };
                        let range = selection.unwrap_or_else(|| {
                            let caret = cursor(n);
                            caret..caret
                        });
                        let event = editor_edit(snap, n, range, &text);
                        let focus = focus.then(|| chat_events::focus_field(sf, &n.id));
                        self.live.field_selection = None;
                        if let Some(event) = focus {
                            self.desktop.chat_event(uid, event);
                        }
                        self.desktop.chat_event(uid, event);
                    }
                    Pick::SelectAll => {
                        let (selection, edit) = select_field(snap, n);
                        let focus = focus.then(|| chat_events::focus_field(sf, &n.id));
                        self.live.field_selection = Some(selection);
                        if let Some(event) = focus {
                            self.desktop.chat_event(uid, event);
                        }
                        if let Some(event) = edit {
                            self.desktop.chat_event(uid, event);
                        }
                    }
                    _ => {}
                }
            }
            _ => match pick {
                Pick::Copy => {
                    self.live.copy(cx);
                }
                Pick::Quote => {
                    let source = crate::selection_bar::Source::Conversation;
                    self.quote_selection(Some(source), window, cx);
                }
                Pick::SelectAll => self.live.select_all(),
                _ => {
                    let Target::Card { node, .. } = &menu.target else {
                        return;
                    };
                    self.perform_card_menu(menu.uid, node, pick, cx);
                }
            },
        }
    }

    fn perform_card_menu(&mut self, uid: u64, node: &Node, pick: Pick, cx: &mut Context<Self>) {
        let snap = &self.live.snap;
        let Some(n) = node.get(snap) else { return };
        let kind = pick.copy_kind();
        let value = match pick {
            Pick::Command => command(n)
                .map(|text| text::clean(text).into_owned())
                .or_else(|| command_target(n).map(desktop::prop_value)),
            Pick::Task => task(n),
            Pick::Output => Some(output(snap, n)),
            Pick::Open => {
                if let Some(url) = target_link(n) {
                    cx.open_url(url);
                }
                return;
            }
            Pick::Fold => return self.chat_toggle(Some(uid), &node.id, cx),
            Pick::Send(action) => {
                self.desktop
                    .chat_event(uid, chat_events::action(&snap.sf, &node.id, &action));
                return;
            }
            _ => return,
        };
        if let Some((value, kind)) = value.filter(|value| !value.trim().is_empty()).zip(kind) {
            cx.write_to_clipboard(ClipboardItem::new_string(value));
            let when = Instant::now();
            self.live.card_copy = Some(CopyFlash {
                when,
                uid,
                reset: snap.resets,
                node: node.clone(),
                kind,
            });
            cx.notify();
            cx.spawn(async move |deck, cx| {
                cx.background_executor().timer(COPY_FLASH).await;
                let _ = deck.update(cx, |d, cx| {
                    if d.live
                        .card_copy
                        .as_ref()
                        .is_some_and(|flash| flash.when == when)
                    {
                        d.live.card_copy = None;
                        cx.notify();
                    }
                });
            })
            .detach();
        }
    }
}

pub(super) fn wire_card(
    card: Stateful<Div>,
    deck: &Entity<Deck>,
    uid: u64,
    n: &SNode,
    foldable: bool,
) -> Stateful<Div> {
    let mouse = deck.downgrade();
    let hover = mouse.clone();
    let node = Node::new(n);
    let id = n.id.clone();
    card.on_mouse_down(MouseButton::Right, move |e, window, cx| {
        cx.stop_propagation();
        let _ = mouse.update(cx, |d, cx| {
            window.prevent_default();
            d.open_chat_menu(
                uid,
                Target::Card {
                    node: node.clone(),
                    foldable,
                },
                e.position,
                window,
                cx,
            );
        });
    })
    .on_hover(move |inside, _, cx| {
        let _ = hover.update(cx, |d, cx| {
            if d.desktop.active() != Some(uid) {
                return;
            }
            let changed = if *inside {
                !d.live.hovered_cards.contains(&id) && d.live.hovered_cards.insert(id.clone())
            } else {
                d.live.hovered_cards.remove(&id)
            };
            if changed {
                cx.notify();
            }
        });
    })
}

/// Runs the same card actions as the popup, without preparing output until it is copied.
pub(super) fn hover_actions(
    live: &Conversation,
    n: &SNode,
    pass: &super::cards::Pass<'_>,
) -> Option<AnyElement> {
    const MAX_SLOTS: usize = 4;
    let uid = pass.uid?;
    let hovered = live.hovered_cards.contains(&n.id);
    let deck = pass.deck.read(pass.cx);
    let connected = deck.desktop.connected() && deck.active.is_some_and(|i| !deck.tabs[i].exited);
    let actions = card_items(&live.snap, n, connected);
    if actions.is_empty() {
        return None;
    }
    let slots = actions.len().min(MAX_SLOTS);
    let controls = row()
        .id(("chat-card-controls", n.ord as usize))
        .flex_none()
        .flex_wrap()
        .overflow_hidden()
        .max_w(relative(0.35))
        .w(px((25 * slots - 2) as f32))
        .h(px(23.))
        .items_start()
        .gap(px(2.));
    if !hovered {
        return Some(controls.into_any_element());
    }
    let view = pass.deck.downgrade();
    let node = Node::new(n);
    let reset = live.snap.resets;
    Some(
        controls
            .children(
                actions
                    .into_iter()
                    .take(slots)
                    .enumerate()
                    .map(|(i, item)| {
                        let view = view.clone();
                        let node = node.clone();
                        let enabled = item.enabled;
                        let copied = live
                            .card_copy
                            .as_ref()
                            .is_some_and(|flash| flash.applies(&live.snap, uid, n, &item.action));
                        button(("chat-card-action", i))
                            // The enclosing header toggles on press, before this action's click.
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .size(px(23.))
                            .p_0()
                            .justify_center()
                            .text_color(rgb(if copied {
                                TEAL
                            } else if item.danger {
                                DANGER
                            } else {
                                MUTED
                            }))
                            .child(
                                icon(if copied { "\u{e06c}" } else { item.glyph })
                                    .text_size(px(13.)),
                            )
                            .tooltip(crate::inventory::tip(item.label.as_ref()))
                            .when(!enabled, |b| b.cursor_not_allowed().opacity(0.56))
                            .when(enabled, |b| {
                                b.on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    let _ = view.update(cx, |d, cx| {
                                        if d.desktop.active() == Some(uid)
                                            && d.live.snap.resets == reset
                                            && d.live
                                                .snap
                                                .get(&node.id)
                                                .filter(|n| n.gen_ == node.generation)
                                                .is_some_and(|n| {
                                                    let connected = d.desktop.connected()
                                                        && d.active
                                                            .is_some_and(|i| !d.tabs[i].exited);
                                                    card_items(&d.live.snap, n, connected)
                                                        .iter()
                                                        .any(|a| {
                                                            a.action == item.action && a.enabled
                                                        })
                                                })
                                        {
                                            d.perform_card_menu(
                                                uid,
                                                &node,
                                                item.action.clone(),
                                                cx,
                                            );
                                        }
                                    });
                                })
                            })
                    }),
            )
            .into_any_element(),
    )
}
