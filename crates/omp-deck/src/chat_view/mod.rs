//! The native chat view: omp's Tern Surface Protocol `omp.session` surface drawn in egui instead
//! of the terminal grid. The conversation (`main`) is a virtualized, stick-to-bottom column; the
//! dock (composer, ask/approval, working line) floats above its bottom edge; the layer (pickers,
//! overlays, toasts) floats over everything. Keys go to omp as terminal input, gestures go back
//! as TSP events (`Terminal::send_tsp`); nothing is edited locally.
//!
//! One [`ChatState`] per chat view lives in egui's temp memory under the view's id: the surface
//! snapshot ([`snap::Snap`], re-synced only when the mirrored document moved) and the view's local
//! state (folds, measured heights, parse caches, textures).
//!
//! [`ChatView::hide_duplicates`] removes composer model/effort, context, cost and the stable
//! git/path/token/cache fact keys when OmpDeck's bar describes the only pane. It never filters
//! fullscreen pages or omp-only facts (plan/todo/collab/hooks/rate), mode indicators or the queue.
//! Split panes keep the composer facts since the shared bar follows only the focused pane.

mod ansi;
mod ask_card;
mod btw;
mod code;
mod ctx;
mod dock;
#[cfg(feature = "gpui-host")]
pub use dock::utf16_to_char;
pub mod events;
mod glyphs;
#[cfg(feature = "gpui-host")]
pub use ansi::{ansi_runs, fold_preview};
#[cfg(feature = "gpui-host")]
pub use code::{Kind as DiffKind, classify as classify_diff, parse_hunk as parse_diff_hunk};
#[cfg(feature = "gpui-host")]
pub use glyphs::lucide as chat_glyph;
#[cfg(feature = "gpui-host")]
pub use md::url_ranges;
mod highlight;
#[cfg(feature = "gpui-host")]
pub use highlight::{Cache as SyntaxCache, Hl, Source, Tok};
#[cfg(feature = "gpui-host")]
pub use text::node_plain;
mod layer;
#[cfg(feature = "gpui-host")]
pub use ctx::Toast as ChatToast;
#[cfg(feature = "gpui-host")]
pub use layer::{
    Entry as PickerEntry, PickerItems, merge_toasts, ordered, refresh_items, toast_of,
};
#[cfg(feature = "gpui-host")]
pub use text::{prop, prop_value};
mod md;
mod menu;
#[cfg(all(test, unix))]
mod native_canary;
mod page;
pub(crate) mod paint;
pub(crate) mod redirect;
mod render;
mod select;
#[cfg(feature = "gpui-host")]
pub use select::{ComposerSel, caret_edit, line_at, word_at};
pub mod snap;
mod style;
mod tan;
mod text;
mod tools;
#[cfg(feature = "gpui-host")]
pub use tools::{counts_left_out, irc_tool, thinking_level};
#[cfg(feature = "gpui-host")]
pub(crate) use tools::{named_agent, tile_agent};
mod transcript;
mod tsel;

use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use deck_term::{Terminal, TspRefused, input};
use egui::{Event, EventFilter, Rect, Sense, Ui, pos2, vec2};

pub(crate) use ctx::AgentMeta;
pub(crate) use ctx::Cx as MdCx;
use ctx::{Cx, Local};
pub(crate) use layer::decode_image_bytes;
pub(crate) use md::{
    Burst as MdBurst, Standalone as MdStandalone, StandaloneOut as MdStandaloneOut,
    begin_standalone as begin_md_standalone, mono_run as md_mono_run,
    show_standalone as show_md_standalone, show_text as md_show_text,
};
pub(crate) use paint::{hairline, pop};
pub use redirect::Redirect;
use snap::Snap;
pub(crate) use style::Ink;

/// Space between the composer and the bottom edge of the pane (px).
const BOTTOM_PAD: f32 = 16.0;
/// How far the conversation runs under the dock's top edge (px).
const OVERLAP: f32 = 14.0;
/// Height of the fade the conversation takes towards the composer (px).
const FADE: f32 = 46.0;
/// Height of the soft fade at the top of the transcript.
const TOP_FADE: f32 = 24.0;

/// The chat view of one terminal.
pub struct ChatView<'a> {
    term: &'a mut Terminal,
    font_size: f32,
    id_salt: Option<u64>,
    hide_duplicates: bool,
    agents: &'a [ctx::AgentMeta],
    focus_agent: Option<&'a str>,
}

/// How asking omp to view a subagent ([`ChatView::focus_agent`]) ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusOutcome {
    /// omp was asked, or already views that agent: nothing more to do.
    Done,
    /// omp cannot be asked (read-only, exited, disconnected): give up.
    Refused(TspRefused),
}

/// What a frame of the chat view reports back to the app.
pub struct ChatResponse {
    /// The whole chat area; `has_focus()` means the composer owns keyboard focus.
    pub response: egui::Response,
    /// A link or file activation the app should open.
    pub open_url: Option<String>,
    /// An event the terminal refused this frame.
    pub refused: Option<TspRefused>,
    /// An omp screen that OmpDeck answers with its own (see [`Redirect`]): the view already
    /// kept omp from opening it, or closed it again before drawing it.
    pub redirect: Option<Redirect>,
    /// The outcome of the pending [`ChatView::focus_agent`] request; `None` while it still waits
    /// for the session surface (composer shown, no page open) or for omp's input.
    pub focus: Option<FocusOutcome>,
}

/// Per-view state kept in egui memory.
#[derive(Default)]
struct ChatState {
    snap: Snap,
    loc: Local,
    /// The page omp shows in the session's place while one of its fullscreen overlays is open.
    page: Page,
    /// The omp surface being closed after it was redirected.
    latch: redirect::Latch,
}

/// The copy and the local state of the page surface (its node ids are its own: `main` of the page
/// is not `main` of the session, so nothing of the session's caches may be shared with it).
struct Page {
    snap: Snap,
    loc: Local,
}

impl Default for Page {
    fn default() -> Page {
        Page {
            snap: Snap::following(snap::Follow::Page),
            loc: Local::default(),
        }
    }
}

/// When each chat view was last drawn, by view id.
#[derive(Clone, Copy)]
struct Seen {
    at: Instant,
    /// The view's [`ChatView::id_salt`] (the tab), `None` without one.
    salt: Option<u64>,
    /// Its heavy caches were already released since it was last drawn.
    released: bool,
}

type SeenMap = std::collections::HashMap<egui::Id, Seen>;

fn seen_key() -> egui::Id {
    egui::Id::NULL.with("omp_deck::ChatView::seen")
}

/// The salt [`ChatView::id_salt`] derives from `salt` (what [`sweep`]'s `open` is asked about).
pub fn salt_of(salt: impl Hash) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    salt.hash(&mut hasher);
    hasher.finish()
}

/// Notes that the view `id` is drawn now.
fn mark_seen(ctx: &egui::Context, id: egui::Id, salt: Option<u64>, now: Instant) {
    ctx.data_mut(|d| {
        d.get_temp_mut_or_insert_with(seen_key(), SeenMap::new)
            .insert(
                id,
                Seen {
                    at: now,
                    salt,
                    released: false,
                },
            );
    });
}

/// What one view unshown for longer than the cache time loses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fate {
    /// Its tab is still open: the heavy caches go, the reader's state stays.
    Release,
    /// Its tab is gone, or another view of the same tab was drawn after it: everything goes.
    Drop,
}

/// Decides what the views unshown for longer than `cache` lose, and when the next one is due.
fn plan_sweep(
    seen: &SeenMap,
    now: Instant,
    cache: std::time::Duration,
    open: &dyn Fn(u64) -> bool,
) -> (Vec<(egui::Id, Fate)>, Option<std::time::Duration>) {
    let mut fates = Vec::new();
    let mut next: Option<std::time::Duration> = None;
    for (id, s) in seen {
        let idle = now.saturating_duration_since(s.at);
        if idle < cache {
            let left = cache - idle;
            next = Some(next.map_or(left, |n| n.min(left)));
            continue;
        }
        let superseded = |salt: u64| {
            seen.iter()
                .any(|(other, o)| other != id && o.salt == Some(salt) && o.at > s.at)
        };
        // A released view whose tab closes later still goes entirely.
        let fate = match s.salt {
            Some(salt) if open(salt) && !superseded(salt) => Fate::Release,
            Some(_) => Fate::Drop,
            None => Fate::Release,
        };
        if fate == Fate::Release && s.released {
            continue;
        }
        fates.push((*id, fate));
    }
    (fates, next)
}

/// Releases the heavy caches of chat views not drawn for `cache` (parsed markdown, laid-out
/// text, highlights, textures, measured heights) and forgets the views of closed tabs entirely.
/// The snapshot, folds, scroll position, selections and other reader state of open tabs stay, so
/// a tab shown again rebuilds only what it lays out. Call once per frame after every chat view
/// was drawn (a shown view is never due); `open(salt)` tells whether the tab with that
/// [`salt_of`] still exists. Returns when the next view becomes due: repaint then, so caches
/// are released while nothing else draws.
pub fn sweep(
    ctx: &egui::Context,
    now: Instant,
    cache: std::time::Duration,
    open: &dyn Fn(u64) -> bool,
) -> Option<std::time::Duration> {
    let (fates, next) = ctx.data_mut(|d| {
        let seen = d.get_temp_mut_or_default::<SeenMap>(seen_key());
        let (fates, next) = plan_sweep(seen, now, cache, open);
        for (id, fate) in &fates {
            match fate {
                Fate::Drop => {
                    seen.remove(id);
                }
                Fate::Release => {
                    if let Some(s) = seen.get_mut(id) {
                        s.released = true;
                    }
                }
            }
        }
        (fates, next)
    });
    for (id, fate) in fates {
        let key = id.with("state");
        match fate {
            Fate::Drop => {
                ctx.data_mut(|d| d.remove::<Arc<Mutex<ChatState>>>(key));
            }
            Fate::Release => {
                if let Some(state) = ctx.data(|d| d.get_temp::<Arc<Mutex<ChatState>>>(key)) {
                    let mut st = state.lock().unwrap_or_else(PoisonError::into_inner);
                    st.loc.release();
                    st.page.loc.release();
                }
            }
        }
    }
    next
}

impl<'a> ChatView<'a> {
    pub fn new(term: &'a mut Terminal) -> Self {
        ChatView {
            term,
            font_size: 14.0,
            id_salt: None,
            hide_duplicates: false,
            agents: &[],
            focus_agent: None,
        }
    }

    /// Separates the state of several chat views (the tab's uid).
    pub fn id_salt(mut self, salt: impl Hash) -> Self {
        self.id_salt = Some(salt_of(salt));
        self
    }

    /// The terminal font size: monospace blocks follow it and the column width is measured in it.
    pub fn font_size(mut self, px: f32) -> Self {
        self.font_size = px;
        self
    }

    /// Omit composer status already shown by OmpDeck's bar. Leave this off in split view,
    /// where the bar only describes the focused pane. Fullscreen omp pages are unaffected.
    pub fn hide_duplicates(mut self, hide: bool) -> Self {
        self.hide_duplicates = hide;
        self
    }

    /// The tab's subagents (identity + model per registry id), enriching rows omp's TSP
    /// leaves bare (the `wait` card's job tiles). Borrowed: the caller keeps it alive and
    /// refreshed; empty when the tab has no agent data.
    pub fn agents(mut self, agents: &'a [ctx::AgentMeta]) -> Self {
        self.agents = agents;
        self
    }

    /// Retargets omp's chat at this subagent once the session surface shows its composer
    /// (omp's own "open transcript": `focus:<id>`); the outcome is [`ChatResponse::focus`].
    /// Keep passing it until the response reports an outcome.
    pub fn focus_agent(mut self, agent: Option<&'a str>) -> Self {
        self.focus_agent = agent;
        self
    }

    pub fn show(self, ui: &mut Ui) -> ChatResponse {
        let ChatView {
            term,
            font_size,
            id_salt,
            hide_duplicates,
            agents,
            focus_agent,
        } = self;
        term.poll();
        let ctx = ui.ctx().clone();
        let ppp = ctx.pixels_per_point();
        let now = Instant::now();

        let sense = Sense::click_and_drag().union(Sense::focusable_noninteractive());
        let (_, rect) = ui.allocate_space(ui.available_size());
        let id = match id_salt {
            Some(salt) => ui.make_persistent_id(("omp_deck::ChatView", salt)),
            None => ui.scope_id().with("omp_deck::ChatView"),
        };
        // Registered first: everything drawn after it sits above and takes its own clicks.
        let response = ui.interact(rect, id, sense);

        // Focus: a press anywhere on the chat itself (not on a floating layer above it).
        let pressed_at = ui.input(|i| {
            if i.pointer.primary_pressed() {
                i.pointer.interact_pos().filter(|p| rect.contains(*p))
            } else {
                None
            }
        });
        // (Outside the input lock: `layer_id_at` takes the context lock too.)
        let pressed_here =
            pressed_at.is_some_and(|p| ctx.layer_id_at(p).is_none_or(|l| l == ui.layer_id()));
        if response.clicked() || response.drag_started() || pressed_here {
            response.request_focus();
        }
        let focused = response.has_focus();
        if focused {
            ui.memory_mut(|m| {
                m.set_focus_lock_filter(
                    response.id,
                    EventFilter {
                        tab: true,
                        horizontal_arrows: true,
                        vertical_arrows: true,
                        escape: true,
                    },
                )
            });
        }
        term.set_focused(focused);

        // A session that exited takes no input: nothing is sent to its (dead) omp.
        let exit = term.exit_code();

        // The surface, synced only when the document moved (the toast ring with it: omp deletes
        // a toast's node a frame after adding it, so the tree alone never shows one).
        let handle = term.tsp();
        let (rev, epoch) = (handle.revision(), handle.epoch());
        mark_seen(&ctx, id, id_salt, now);
        let state = ctx.data_mut(|d| {
            d.get_temp_mut_or_insert_with(id.with("state"), || {
                Arc::new(Mutex::new(ChatState::default()))
            })
            .clone()
        });
        let mut guard = state.lock().unwrap_or_else(PoisonError::into_inner);
        let ChatState {
            snap: session_snap,
            loc: session_loc,
            page,
            latch,
        } = &mut *guard;
        if !session_snap.is_current(rev, epoch) || !page.snap.is_current(rev, epoch) {
            handle.with_stamp(|doc, rev, epoch| {
                let moved = session_snap.sync(doc, rev, epoch);
                let page_moved = page.snap.sync(doc, rev, epoch);
                let ring: Vec<_> = doc
                    .toasts(now)
                    .filter(|r| !r.text.trim().is_empty())
                    .map(layer::toast_of)
                    .collect();
                layer::merge_toasts(&mut session_loc.toasts, ring.iter().cloned(), now);
                layer::merge_toasts(&mut page.loc.toasts, ring, now);
                if moved {
                    session_loc.prune(session_snap, now);
                }
                if page_moved {
                    page.loc.prune(&page.snap, now);
                }
            });
        }
        // While omp shows a page (a fullscreen overlay: `/git`, …) it owns the
        // keyboard and the session surface is frozen: the page is what the view draws and what
        // the pointer and keys address. A dead session keeps the session surface (and its banner).
        // An omp screen with an OmpDeck counterpart is closed again before it is drawn.
        let page_open = exit.is_none() && page.snap.is_open();
        let page_caught = page_open
            .then(|| redirect::catch_page(&page.snap))
            .flatten();
        let paged = page_open && page_caught.is_none();
        let caught = match page_caught {
            _ if exit.is_some() => None,
            Some(c) => Some(c),
            None if paged => None,
            None => redirect::catch_layer(session_snap),
        };
        let mut verdict = latch.judge(caught, now);
        let mut redirected = verdict.redirect.take();
        let hidden = match &verdict.hide {
            Some(redirect::Surface::Node(id)) => Some(id.as_str()),
            _ => None,
        };
        let (snap, loc) = if paged {
            (&page.snap, &mut page.loc)
        } else {
            (&*session_snap, &mut *session_loc)
        };
        loc.toasts.retain(|t| now < t.at + t.ttl);
        loc.toast_galleys
            .retain(|seq, _| loc.toasts.iter().any(|t| t.seq == *seq));

        // A press starting outside a node with `actions.outside` (an active `/tan` card or
        // `/btw` note) tells omp, as Tern does: the composer goes back to Main. Where the nodes
        // and the composer were drawn last frame decides; a press on a popup above is not ours.
        let mut refused = None;
        if exit.is_none()
            && pressed_here
            && let Some(p) = pressed_at
            && !loc.outside.is_empty()
        {
            for e in events::outside(snap, &mut loc.outside, loc.composer_rect, p) {
                if let Err(r) = term.send_tsp(&e) {
                    refused.get_or_insert(r);
                }
            }
        }

        // Selections, then the keys to omp (before drawing: the echo of this frame's typing shows
        // next frame). See `select` for what Ctrl+C and typing over a selection do.
        loc.tsel.begin(snap);
        if let Some(s) = &loc.sel
            && (!snap.composer().is_some_and(|c| s.is_for(&c.id, c.text()))
                || loc.tsel.has_selection())
        {
            loc.sel = None;
        }
        // A press in a field without omp's keys moves them there (Tern's focus follows the
        // pointer) before anything typed after it in this frame; what came before still goes to
        // the field that had them. The fields are where they were drawn last frame.
        let events: Vec<Event> = if exit.is_none() {
            ui.input(|i| i.events.clone())
        } else {
            Vec::new()
        };
        let press = field_press(&events, loc.fields.as_slice(), |pos| {
            rect.contains(pos) && ctx.layer_id_at(pos).is_none_or(|l| l == ui.layer_id())
        })
        .filter(|(_, id)| !snap.holds_keys(id));
        loc.fields.clear();
        loc.focus_sent = press.as_ref().map(|(_, id)| id.clone());
        let split = press.as_ref().map_or(events.len(), |(at, _)| *at);
        let modifiers = ui.input(|i| i.modifiers);
        // `moved`: the field the segment's press asked omp to focus; what follows the press is
        // that field's, though the snapshot still shows the focus before it.
        let mut route = |events: &[Event], moved: Option<&str>| {
            if let Some(id) = moved
                && let Err(r) = term.send_tsp(&events::focus_field(snap.sf.as_str(), id))
            {
                refused.get_or_insert(r);
            }
            if !focused {
                return;
            }
            // The composer's selection is what typing replaces only while the composer has
            // omp's keys; elsewhere the keys belong to the field that has them. A press that
            // moved the keys ends it either way (one in the composer starts a new selection).
            let mut idle = None;
            let composer = snap
                .composer()
                .filter(|c| moved.is_none() && snap.holds_keys(&c.id));
            let sel = if composer.is_some() {
                &mut loc.sel
            } else {
                &mut idle
            };
            let plan = select::plan(
                events,
                sel,
                snap.sf.as_str(),
                snap.can_edit,
                loc.tsel.has_selection(),
                &mut loc.swallowed,
                composer.map(|c| select::Composer {
                    node: &c.id,
                    text: c.text(),
                    editable: snap.can_edit && !c.flag("readonly"),
                }),
            );
            for e in &plan.send {
                if let Err(r) = term.send_tsp(e) {
                    refused.get_or_insert(r);
                }
            }
            if let Some(text) = plan.copy {
                ctx.copy_text(text);
            }
            if plan.copy_transcript {
                // Made once the frame's view is known (below); the selection stays.
                loc.tsel.want_copy = true;
            }
            let mut keys = plan.keys;
            if plan.clear_transcript {
                loc.tsel.clear();
                // Esc interrupts a running turn, so a busy omp still gets it; an idle one
                // doesn't (the Esc only ended the selection, release included).
                if !snap.busy() {
                    keys.retain(|e| {
                        !matches!(
                            e,
                            Event::Key {
                                key: egui::Key::Escape,
                                pressed: true,
                                ..
                            }
                        )
                    });
                    select::swallow(&mut loc.swallowed, egui::Key::Escape);
                }
            }
            if plan.send.is_empty()
                && let Some((r, clear)) =
                    redirect::intercept(snap, &mut keys, &mut loc.swallowed, moved)
            {
                if let Some(Err(e)) = clear.as_ref().map(|c| term.send_tsp(c)) {
                    refused.get_or_insert(e);
                }
                redirected.get_or_insert(r);
            }
            term.route_keyboard(&keys, modifiers);
            if plan.paste {
                term.paste_clipboard();
            }
        };
        route(&events[..split], None);
        route(&events[split..], press.as_ref().map(|(_, id)| id.as_str()));
        if exit.is_none() {
            route_dropped_files(ui, term, &response);
        }
        // omp's "open transcript" for a subagent, once the session surface shows its composer:
        // the document echoes it with the `omp.composer.focus` row, which ends the request.
        let mut focus = None;
        if let Some(agent) = focus_agent
            && exit.is_none()
            && !paged
        {
            match events::focus(snap, agent) {
                Some(events::FocusStep::Viewing) => focus = Some(FocusOutcome::Done),
                Some(events::FocusStep::Send(event)) => match term.send_tsp(&event) {
                    Ok(()) => focus = Some(FocusOutcome::Done),
                    // omp is busy with an injected command, or not up yet: ask again next frame.
                    Err(TspRefused::Held | TspRefused::NotLive) => ctx.request_repaint(),
                    Err(r) => focus = Some(FocusOutcome::Refused(r)),
                },
                None => ctx.request_repaint_after(std::time::Duration::from_millis(100)),
            }
        }
        // A right click that lands on the chat itself (not on a floating layer above it).
        let click = ui
            .input(|i| {
                i.pointer
                    .secondary_clicked()
                    .then(|| i.pointer.interact_pos())
                    .flatten()
            })
            .filter(|p| rect.contains(*p))
            .filter(|p| ctx.layer_id_at(*p).is_none_or(|l| l == ui.layer_id()));
        loc.ctx_click = click;
        loc.ctx_claim = None;

        if loc.preedit != term.preedit() {
            loc.preedit.clear();
            loc.preedit.push_str(term.preedit());
        }
        let ink = Ink::new(ui, font_size);
        let probe = ui.painter().layout_no_wrap(
            "Mg".to_owned(),
            ink.mono_px(ink.mono_size),
            egui::Color32::WHITE,
        );
        if loc.probe.as_ref().is_none_or(|p| !Arc::ptr_eq(p, &probe)) {
            loc.ansi.forget_galleys();
            loc.probe = Some(probe);
        }
        ui.painter().rect_filled(rect, 0.0, ink.p.bg);
        let column = if paged {
            page::body_width(rect)
        } else {
            transcript::column_width(rect.width())
        };
        let (cols, rows, cell_w_px, cell_h_px) = grid(&ctx, &ink, column, rect, ppp);
        term.resize(cols, rows, cell_w_px, cell_h_px);

        if snap.region("main").is_none() {
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                "Waiting for omp…",
                ink.label(13.0),
                ink.dim(),
            );
            return ChatResponse {
                response,
                open_url: None,
                refused,
                redirect: redirected,
                focus,
            };
        }

        let mut cx = Cx::new(snap, &ink, loc, now, focused, snap.can_edit);
        cx.hide_duplicates = hide_duplicates && !paged;
        cx.hidden = hidden;
        cx.agents = agents;
        cx.view_h = rect.height();
        if paged {
            page::show(&cx, ui, rect, id);
        } else {
            draw_session(&cx, ui, &ctx, rect, id, exit, &ink);
        }

        if exit.is_none() {
            layer::overlays(&cx, &ctx, rect, id);
        }

        if exit.is_none() && !paged {
            let opened = menu::open(&cx);
            menu::show(&cx, ui, id, opened);
        }

        let (out, animate) = cx.into_out();
        if let Some(blob) = out.zoom {
            loc.zoomed = Some(blob);
        }
        if let Some(text) = out.copy {
            ctx.copy_text(text);
        }
        if out.release {
            term.hold_input_until(Instant::now());
        }
        if (out.dismiss || verdict.esc) && exit.is_none() {
            // Leaving a page is a deliberate click: it reaches omp whatever else holds the input.
            term.hold_input_until(Instant::now());
            let esc = |pressed| Event::Key {
                key: egui::Key::Escape,
                physical_key: Some(egui::Key::Escape),
                pressed,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            };
            term.route_keyboard(&[esc(true), esc(false)], egui::Modifiers::NONE);
        }
        for e in out.events.iter().filter(|_| exit.is_none()) {
            if let Err(r) = term.send_tsp(e) {
                refused.get_or_insert(r);
            }
        }
        if out.paste && exit.is_none() {
            term.paste_clipboard();
        }
        if let Some(after) = animate {
            ctx.request_repaint_after(after);
        }
        ChatResponse {
            response,
            open_url: out.open_url,
            refused,
            redirect: redirected.or(out.redirect),
            focus,
        }
    }
}

/// The frame's first primary press, when it lands (where `here` allows) on a field drawn last
/// frame: its index in `events` and the field's id.
fn field_press(
    events: &[Event],
    fields: &[(String, Rect)],
    here: impl Fn(egui::Pos2) -> bool,
) -> Option<(usize, String)> {
    let (at, pos) = events.iter().enumerate().find_map(|(i, e)| match e {
        Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            ..
        } => Some((i, *pos)),
        _ => None,
    })?;
    if !here(pos) {
        return None;
    }
    fields
        .iter()
        .rev()
        .find(|(_, r)| r.contains(pos))
        .map(|(id, _)| (at, id.clone()))
}

/// Terminal grid for the pane: columns from `column` px (the conversation column, or the body of
/// a page) in the terminal font, rows from the pane height. `(cols, rows, cell_w_px, cell_h_px)`.
fn grid(ctx: &egui::Context, ink: &Ink, column: f32, rect: Rect, ppp: f32) -> (u16, u16, u16, u16) {
    let font = ink.mono_px(ink.mono_size);
    let (advance, row_h) = ctx.fonts_mut(|f| (f.glyph_width(&font, 'M'), f.row_height(&font)));
    let cell_w_px = (advance * ppp).round().max(1.0);
    let cell_h_px = (row_h * ppp).ceil().max(1.0);
    let cols = ((column * ppp) / cell_w_px).floor().clamp(2.0, 4096.0);
    let rows = ((rect.height() * ppp) / cell_h_px)
        .floor()
        .clamp(1.0, 4096.0);
    (cols as u16, rows as u16, cell_w_px as u16, cell_h_px as u16)
}

/// The session surface: the conversation, the dock floating over its bottom edge, the fade
/// between them (the layer and the menus are drawn by the caller).
fn draw_session(
    cx: &Cx,
    ui: &mut Ui,
    ctx: &egui::Context,
    rect: Rect,
    id: egui::Id,
    exit: Option<i32>,
    ink: &Ink,
) {
    // A copy of the transcript selection (Ctrl+C, the menu): built from the items themselves,
    // the ones never laid out included.
    if cx.loc(|l| std::mem::take(&mut l.tsel.want_copy))
        && let Some(text) = tsel::copy(cx, ui, transcript::column_width(rect.width()))
    {
        ctx.copy_text(text);
    }

    // Dock first: its height decides where the conversation ends.
    let cw = transcript::column_width(rect.width());
    let draw_dock = |ui: &mut Ui| match exit {
        Some(code) => dock::exited(cx, ui, code),
        None => dock::show(cx, ui),
    };
    let dock_size = transcript::measure_size(ui, cw, &draw_dock);
    let dock_h = dock_size.y;
    let dock_rect = Rect::from_min_size(
        pos2(
            rect.center().x - cw / 2.0,
            (rect.bottom() - BOTTOM_PAD - dock_h).max(rect.top()),
        ),
        vec2(cw, dock_h.min(rect.height())),
    );
    let main_bottom = if dock_h > 0.0 {
        (dock_rect.top() + OVERLAP).min(rect.bottom())
    } else {
        rect.bottom()
    };
    let main_rect = Rect::from_min_max(rect.min, pos2(rect.right(), main_bottom));
    let view = Rect::from_min_max(
        main_rect.min,
        pos2(
            main_rect.right(),
            if dock_h > 0.0 {
                dock_rect.top()
            } else {
                main_bottom
            },
        ),
    );
    cx.loc(|l| {
        l.tsel.pointer(
            ctx,
            cx.snap,
            &tsel::Area {
                chat: rect,
                view,
                layer: ui.layer_id(),
            },
        )
    });
    // The scroll area runs under the floating composer and its fade: the last line gets that
    // much room, so it ends up fully visible above them.
    let end_pad = if dock_h > 0.0 {
        OVERLAP + FADE + 8.0
    } else {
        12.0
    };
    let away = transcript::show(cx, ui, main_rect, id, end_pad);
    // The conversation also melts into the top edge.
    crate::deco::fill_vertical(
        ui.painter(),
        &[
            main_rect.left_top(),
            main_rect.right_top(),
            pos2(main_rect.right(), main_rect.top() + TOP_FADE),
            pos2(main_rect.left(), main_rect.top() + TOP_FADE),
        ],
        ink.p.bg.gamma_multiply(0.93),
        ink.p.bg.gamma_multiply(0.0),
    );

    if dock_h > 0.0 {
        // The conversation melts into the background above the composer.
        let fade = Rect::from_min_max(
            pos2(rect.left(), dock_rect.top() - FADE),
            pos2(rect.right(), rect.bottom()),
        );
        let pts = [
            fade.left_top(),
            fade.right_top(),
            fade.right_bottom(),
            fade.left_bottom(),
        ];
        let clear = ink.p.bg.gamma_multiply(0.0);
        let mut mesh = egui::Mesh::default();
        mesh.colored_vertex(pts[0], clear);
        mesh.colored_vertex(pts[1], clear);
        let solid_at = ((FADE + 10.0) / fade.height()).clamp(0.0, 1.0);
        let mid_y = fade.top() + fade.height() * solid_at;
        let c = ink.p.bg.gamma_multiply(0.96);
        mesh.colored_vertex(pos2(fade.left(), mid_y), c);
        mesh.colored_vertex(pos2(fade.right(), mid_y), c);
        mesh.colored_vertex(pts[3], c);
        mesh.colored_vertex(pts[2], c);
        mesh.add_triangle(0, 1, 3);
        mesh.add_triangle(0, 3, 2);
        mesh.add_triangle(2, 3, 5);
        mesh.add_triangle(2, 5, 4);
        ui.painter().add(egui::Shape::mesh(mesh));

        let mut dock_ui = ui.new_child(
            egui::UiBuilder::new()
                .id_salt(id.with("dock"))
                .max_rect(dock_rect)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        dock_ui.style_mut().interaction.selectable_labels = false;
        draw_dock(&mut dock_ui);
    }
    if away {
        // Above the dock and its fade, which would otherwise dim or cover the pill.
        let bottom =
            transcript::pill_bottom((dock_h > 0.0).then(|| dock_rect.top()), rect.bottom());
        transcript::jump_pill(cx, ui, rect.center().x, bottom);
    }
}

/// Files dropped on the chat paste their paths into the composer like the terminal view does.
/// The view under the pointer takes them, else the one holding keyboard focus within the window.
/// The window itself is not focused during a drop (the drag source keeps it on X11), so
/// `Response::has_focus`, which also requires window focus, would drop every file.
fn route_dropped_files(ui: &Ui, term: &mut Terminal, response: &egui::Response) {
    let (dropped, pos) = ui.input(|i| {
        let dropped = input::encode_dropped_paths(i.raw.dropped_files.iter().map(|f| f.path()));
        (dropped, i.pointer.hover_pos())
    });
    if dropped.is_empty() || term.input_held() {
        return;
    }
    let ours = match pos {
        Some(p) => response.rect.contains(p),
        None => ui.memory(|m| m.has_focus(response.id)),
    };
    if !ours {
        return;
    }
    match term.paste_bytes(&dropped) {
        Some(bytes) => term.write(&bytes),
        None => term.write(dropped.as_bytes()),
    }
}

#[cfg(all(test, unix))]
mod tests {
    //! The chat view driven through egui with synthetic input events and a headless terminal whose
    //! child replays a recorded omp session, then records what reaches its input.

    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    use deck_term::{SpawnSpec, TermOptions, Terminal};
    use egui::{Event, ImeEvent, Key, Modifiers, PointerButton, Pos2, Rect, Shape, pos2, vec2};

    use super::*;

    struct Harness {
        ctx: egui::Context,
        term: Terminal,
        dir: PathBuf,
        time: f64,
        id: egui::Id,
        /// What the view asked to open (links clicked).
        opened: Vec<String>,
        modifiers: Modifiers,
        hide_duplicates: bool,
        agents: Vec<AgentMeta>,
        width: f32,
        height: f32,
        /// Whether the window has keyboard focus (false while another app drags files in).
        window_focused: bool,
        /// Files dropped in the next frame.
        dropped: Vec<PathBuf>,
        /// The redirects the view reported, in order.
        redirects: Vec<Redirect>,
    }

    impl Harness {
        /// A terminal whose child prints the recorded session's frames, then copies its input
        /// (raw, no echo) to `typed`.
        fn new(name: &str) -> Harness {
            Harness::with_frames(name, &[])
        }

        /// [`Harness::new`], the child printing `frames` (JSON frame bodies of surface `s:1`,
        /// numbered after the recorded session's last) after the recorded session.
        fn with_frames(name: &str, frames: &[serde_json::Value]) -> Harness {
            Harness::with_frames_later(name, frames, &[])
        }

        /// [`Harness::with_frames`], and `later` frames (numbered after `frames`) that the child
        /// prints only once [`Harness::release_later`] is called.
        fn with_frames_later(
            name: &str,
            frames: &[serde_json::Value],
            later: &[serde_json::Value],
        ) -> Harness {
            let mut after = Vec::new();
            for (i, ops) in later.iter().enumerate() {
                let body = serde_json::json!({"sf": "s:1", "s": 64 + frames.len() + i, "ops": ops});
                after.extend(deck_tsp::stream::encode_message(
                    deck_tsp::stream::Verb::Frame,
                    &[],
                    &serde_json::to_vec(&body).expect("frame JSON"),
                ));
            }
            Harness::spawn(name, frames, &after, !later.is_empty())
        }

        /// [`Harness::new`], and program messages `later` (any surface, already on the wire) that
        /// the child prints only once [`Harness::release_later`] is called.
        fn with_later_wire(name: &str, later: &[u8]) -> Harness {
            Harness::spawn(name, &[], later, true)
        }

        fn spawn(name: &str, frames: &[serde_json::Value], after: &[u8], gated: bool) -> Harness {
            // The recording starts after omp's `hello`: say it again (edit-capable, as 18.15.0).
            let mut wire = hello_wire();
            wire.extend(snap::tests::fixture_wire(0..usize::MAX).concat());
            for (i, ops) in frames.iter().enumerate() {
                let body = serde_json::json!({"sf": "s:1", "s": 64 + i, "ops": ops});
                wire.extend(deck_tsp::stream::encode_message(
                    deck_tsp::stream::Verb::Frame,
                    &[],
                    &serde_json::to_vec(&body).expect("frame JSON"),
                ));
            }
            Harness::spawn_wire(name, wire, after, gated)
        }

        /// A session in the state omp 18.16.0 was recorded in for `case` of
        /// `redirect-fixtures.json` (its surfaces, each in one frame), then `frames` (ops of
        /// surface `s:1`) on top, all present when this returns.
        fn redirect_case(name: &str, case: &str, frames: &[serde_json::Value]) -> Harness {
            Harness::redirect_case_on(name, case, "s:1", frames)
        }

        /// [`Harness::redirect_case`] with `frames` addressed to surface `on` (e.g. the page).
        fn redirect_case_on(
            name: &str,
            case: &str,
            on: &str,
            frames: &[serde_json::Value],
        ) -> Harness {
            use deck_tsp::stream::{Verb, encode_message};
            let msg = |verb, body: &serde_json::Value| {
                encode_message(verb, &[], &serde_json::to_vec(body).expect("JSON"))
            };
            let fixtures: serde_json::Value =
                serde_json::from_str(include_str!("redirect-fixtures.json"))
                    .expect("redirect fixture");
            let case = &fixtures["cases"][case];
            let mut wire = hello_wire();
            let mut last = Vec::new();
            for surface in case["surfaces"].as_array().expect("surfaces") {
                let sf = surface["open"]["id"].as_str().expect("surface id");
                wire.extend(msg(Verb::Open, &surface["open"]));
                wire.extend(msg(
                    Verb::Frame,
                    &serde_json::json!({"sf": sf, "s": 1, "ops": surface["ops"]}),
                ));
                last.push((sf.to_owned(), 1 + if sf == on { frames.len() } else { 0 }));
            }
            for (i, ops) in frames.iter().enumerate() {
                wire.extend(msg(
                    Verb::Frame,
                    &serde_json::json!({"sf": on, "s": 2 + i, "ops": ops}),
                ));
            }
            let mut h = Harness::spawn_wire(name, wire, &[], false);
            let want = last;
            h.wait_for("every recorded frame arrived", |d| {
                want.iter()
                    .all(|(sf, seq)| d.surface(sf).and_then(|s| s.last_seq()) == Some(*seq as u64))
            });
            h
        }

        fn spawn_wire(name: &str, wire: Vec<u8>, after: &[u8], gated: bool) -> Harness {
            let dir =
                std::env::temp_dir().join(format!("omp-deck-chat-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&dir).expect("temp dir");
            std::fs::write(dir.join("frames"), wire).expect("frames file");
            std::fs::write(dir.join("later"), after).expect("later file");
            let script = if !gated {
                "stty raw -echo; cat frames; cat > typed"
            } else {
                // The later frames wait for `go` (see `release_later`).
                "stty raw -echo; cat frames; while [ ! -e go ]; do sleep 0.02; done; \
                 cat later; cat > typed"
            };
            let ctx = egui::Context::default();
            crate::ui_fonts::install(&ctx, crate::ui_fonts::UiFonts::none());
            ctx.run_ui(egui::RawInput::default(), |_| {})
                .textures_delta
                .clear();
            crate::ui_fonts::finalize(&ctx);
            let term = Terminal::spawn(
                SpawnSpec {
                    program: "sh".into(),
                    args: vec!["-c".into(), script.into()],
                    cwd: dir.clone(),
                    env: vec![("TERM".into(), "xterm-256color".into())],
                    tmux_client: false,
                },
                TermOptions::default(),
                ctx.clone(),
            )
            .expect("spawn sh");
            let mut h = Harness {
                ctx,
                term,
                dir,
                time: 1.0,
                id: egui::Id::NULL,
                opened: Vec::new(),
                modifiers: Modifiers::NONE,
                hide_duplicates: false,
                agents: Vec::new(),
                width: 900.0,
                height: 700.0,
                window_focused: true,
                dropped: Vec::new(),
                redirects: Vec::new(),
            };
            let until = Instant::now() + Duration::from_secs(10);
            while !(h.term.tsp().live() && h.term.tsp().revision() > 0) {
                assert!(Instant::now() < until, "the surface never arrived");
                h.term.poll();
                std::thread::sleep(Duration::from_millis(20));
            }
            h
        }

        /// One frame with `events`; the shapes it painted.
        fn frame(&mut self, events: Vec<Event>) -> egui::FullOutput {
            self.frame_focus(events, None).0
        }

        fn frame_focus(
            &mut self,
            mut events: Vec<Event>,
            agent: Option<&str>,
        ) -> (egui::FullOutput, Option<FocusOutcome>) {
            if self.modifiers != Modifiers::NONE {
                events.insert(0, Event::ModifiersChanged(self.modifiers));
            }
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(
                    Pos2::ZERO,
                    vec2(self.width, self.height),
                )),
                events,
                focused: self.window_focused,
                time: Some(self.time),
                dropped_files: std::mem::take(&mut self.dropped)
                    .into_iter()
                    .map(|p| Arc::new(Dropped(p)) as egui::DroppedFileHandle)
                    .collect(),
                ..Default::default()
            };
            self.time += 0.05;
            let term = &mut self.term;
            let opened = &mut self.opened;
            let redirects = &mut self.redirects;
            let hide_duplicates = self.hide_duplicates;
            let agents = std::mem::take(&mut self.agents);
            let mut id = egui::Id::NULL;
            let mut focus = None;
            // As in the app: clicks on the chat's own widgets do not take its keyboard focus away.
            self.ctx.options_mut(|o| {
                o.input_options.surrender_focus_on = egui::SurrenderFocusOn::Never;
            });
            let mut out = self.ctx.run_ui(raw, |ui| {
                let shown = ChatView::new(term)
                    .id_salt(7)
                    .hide_duplicates(hide_duplicates)
                    .agents(&agents)
                    .focus_agent(agent)
                    .show(ui);
                id = shown.response.id;
                focus = shown.focus;
                opened.extend(shown.open_url);
                redirects.extend(shown.redirect);
            });
            out.textures_delta.clear();
            self.agents = agents;
            self.id = id;
            (out, focus)
        }

        /// Clicks the empty transcript: the chat takes the keyboard focus.
        fn focus(&mut self) {
            let at = pos2(450.0, 60.0);
            let button = |pressed| Event::PointerButton {
                pos: at,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            self.frame(vec![Event::PointerMoved(at), button(true)]);
            self.frame(vec![button(false)]);
            self.frame(vec![]);
            assert!(self.term.tsp().live());
        }

        /// Runs `f` on the view's local state.
        fn local<R>(&self, f: impl FnOnce(&Local) -> R) -> R {
            let state = self
                .ctx
                .data(|d| d.get_temp::<Arc<Mutex<ChatState>>>(self.id.with("state")))
                .expect("chat state");
            let guard = state.lock().unwrap_or_else(PoisonError::into_inner);
            f(&guard.loc)
        }

        /// Frames until the chat stops moving (scroll follow, fades): the painted text sits still.
        fn settle(&mut self) -> egui::FullOutput {
            let mut last = galleys(&self.frame(vec![]));
            for _ in 0..120 {
                let out = self.frame(vec![]);
                let now = galleys(&out);
                if now == last {
                    return out;
                }
                last = now;
            }
            panic!("the chat never settled");
        }

        fn caret(&self) -> Rect {
            let state = self
                .ctx
                .data(|d| d.get_temp::<Arc<Mutex<ChatState>>>(self.id.with("state")))
                .expect("chat state");
            let guard = state.lock().unwrap_or_else(PoisonError::into_inner);
            guard.loc.caret.expect("the composer drew its caret")
        }

        /// Polls the terminal until `ok` holds on its document.
        fn wait_for(&mut self, what: &str, ok: impl Fn(&deck_tsp::document::Document) -> bool) {
            let until = Instant::now() + Duration::from_secs(5);
            while !self.term.tsp().with(&ok) {
                assert!(Instant::now() < until, "{what}");
                self.term.poll();
                std::thread::sleep(Duration::from_millis(10));
            }
        }

        /// What the child's input holds so far, once it holds `want`.
        fn typed(&mut self, want: &[u8]) -> Vec<u8> {
            let until = Instant::now() + Duration::from_secs(5);
            loop {
                self.term.poll();
                let got = std::fs::read(self.dir.join("typed")).unwrap_or_default();
                if got.windows(want.len().max(1)).any(|w| w == want) || Instant::now() > until {
                    return got;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }

    impl Drop for Harness {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// A file dropped from another application.
    #[derive(Debug)]
    struct Dropped(PathBuf);

    impl egui::DroppedFile for Dropped {
        fn path(&self) -> &std::path::Path {
            &self.0
        }

        fn bytes(&self) -> Result<Vec<u8>, String> {
            Err("unused".into())
        }
    }

    #[test]
    fn a_file_dropped_while_the_drag_source_holds_window_focus_reaches_the_composer() {
        // On X11 (Cinnamon + Nemo) the file manager keeps keyboard focus through the whole drag:
        // the drop lands on an unfocused window, with the pointer over the chat.
        let mut h = Harness::new("drop-unfocused");
        h.focus();
        h.window_focused = false;
        h.frame(vec![Event::WindowFocused(false)]);
        let path = PathBuf::from("/tmp/a dropped file.png");
        h.dropped = vec![path.clone()];
        h.frame(vec![Event::PointerMoved(pos2(450.0, 300.0))]);
        let want = input::encode_dropped_paths([path.as_path()]);
        let typed = h.typed(want.as_bytes());
        assert!(
            typed.windows(want.len()).any(|w| w == want.as_bytes()),
            "the dropped path never reached omp: {:?}",
            String::from_utf8_lossy(&typed)
        );
    }

    /// Text shapes `text` among the painted shapes: their positions.
    fn text_at(out: &egui::FullOutput, text: &str) -> Vec<Pos2> {
        fn walk(shape: &Shape, text: &str, hits: &mut Vec<Pos2>) {
            match shape {
                Shape::Text(t) if t.galley.text() == text => hits.push(t.pos),
                Shape::Vec(v) => v.iter().for_each(|s| walk(s, text, hits)),
                _ => {}
            }
        }
        let mut hits = Vec::new();
        for clipped in &out.shapes {
            walk(&clipped.shape, text, &mut hits);
        }
        hits
    }

    #[test]
    fn composer_duplicates_follow_the_bar_without_hiding_omp_only_facts() {
        // Model/context are real recorded ops. Facts use omp's describeSeg stable keys and
        // roles, deliberately beneath a different generated prefix (not "3.bar/extras").
        for key in [
            "git",
            "path",
            "token_in",
            "token_out",
            "token_total",
            "cache_read",
            "cache_write",
            "cost",
            "context_pct",
            "context_total",
            "plan",
            "todo",
            "collab",
            "status",
            "token_rate",
        ] {
            // Render configurations individually: all possible facts cannot fit simultaneously.
            let id = format!("other-generated-prefix/{key}");
            let ops = serde_json::json!([
                ["set", "3.bar/usage", {"text": "$0.42"}],
                ["add", id, "3.bar/extras", null, {
                    "id": id, "k": "seg", "p": {
                        "role": "omp.composer.fact", "spans": [{"t": "Configured fact"}]
                    }
                }],
                ["add", "effort", "3.bar", "3.bar/model", {
                    "id": "effort", "k": "text",
                    "p": {"role": "omp.composer.effort", "text": "High"}
                }],
                ["add", "dot", "3.bar", "3.bar/extras", {
                    "id": "dot", "k": "text", "p": {"text": "│"}
                }]
            ]);
            let mut h = Harness::with_frames(&format!("dedup-{key}"), &[ops]);
            let visible = h.settle();
            let duplicates = ["Fake One", "$0.42", "High", "│"];
            for text in duplicates.into_iter().chain(["Configured fact"]) {
                assert!(
                    !text_at(&visible, text).is_empty(),
                    "{key}: {text} missing with option off"
                );
            }
            h.hide_duplicates = true;
            let hidden = h.settle();
            for text in duplicates {
                assert!(
                    text_at(&hidden, text).is_empty(),
                    "{key}: {text} painted with option on"
                );
            }
            let keep = matches!(key, "plan" | "todo" | "collab" | "status" | "token_rate");
            assert_eq!(
                !text_at(&hidden, "Configured fact").is_empty(),
                keep,
                "{key}"
            );
            // The context label is in a combined meter galley, not an independent text node.
            assert!(galleys(&visible).iter().any(|g| g.2.contains("200K")));
            assert!(!galleys(&hidden).iter().any(|g| g.2.contains("200K")));
            // Changing pane count restores the same document, without new TSP ops.
            h.hide_duplicates = false;
            assert!(!text_at(&h.settle(), "Fake One").is_empty());
        }
    }

    #[test]
    fn duplicate_suppression_never_changes_fullscreen_pages() {
        let mut wire = git_page_wire(false);
        wire.extend(deck_tsp::stream::encode_message(
            deck_tsp::stream::Verb::Frame,
            &[],
            &serde_json::to_vec(&serde_json::json!({"sf": "s:2", "s": 2, "ops": [
                ["add", "page-cost", "main", "r", {
                    "id": "page-cost", "k": "text",
                    "p": {"role": "omp.composer.usage", "text": "Page cost stays"}
                }]
            ]}))
            .expect("page frame"),
        ));
        let mut h = Harness::with_later_wire("dedup-page", &wire);
        h.hide_duplicates = true;
        h.release_later();
        let out = show_until(&mut h, "Page cost stays");
        assert!(!text_at(&out, "Page cost stays").is_empty());
    }

    /// Nodes follow omp's describeJobTiles/describeJobTile and IRC describe functions. Keep the
    /// payload shared with the native smoke harness so layout proof exercises the same wire.
    fn visual_ops(case: &str) -> serde_json::Value {
        let cases: serde_json::Value =
            serde_json::from_str(include_str!("visual-fixtures.json")).expect("visual fixture");
        let mut ops: Vec<serde_json::Value> =
            ["1", "n", "o", "q", "s", "u", "v", "x", "z", "10", "11"]
                .into_iter()
                .map(|id| serde_json::json!(["del", id]))
                .collect();
        for n in cases[case].as_array().expect("fixture case") {
            ops.push(serde_json::json!(["add", n["id"], "main", null, n]));
        }
        serde_json::Value::Array(ops)
    }

    /// Nodes of one case of `task-cards.json` (real omp 18.16.0 captures: a background
    /// `Task · 2 agents` card and a `waiting on 2 jobs` card) added to `main`.
    fn card_ops(case: &str) -> serde_json::Value {
        let cases: serde_json::Value =
            serde_json::from_str(include_str!("task-cards.json")).expect("task cards fixture");
        let mut ops: Vec<serde_json::Value> =
            ["1", "n", "o", "q", "s", "u", "v", "x", "z", "10", "11"]
                .into_iter()
                .map(|id| serde_json::json!(["del", id]))
                .collect();
        for n in cases[case].as_array().expect("fixture case") {
            ops.push(serde_json::json!(["add", n["id"], "main", null, n]));
        }
        serde_json::Value::Array(ops)
    }

    fn boxes(out: &egui::FullOutput) -> Vec<Rect> {
        fn walk(shape: &Shape, out: &mut Vec<Rect>) {
            match shape {
                Shape::Path(p) if p.closed => out.push(Rect::from_points(&p.points)),
                Shape::Rect(r) => out.push(r.rect),
                Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        let mut found = Vec::new();
        for clipped in &out.shapes {
            walk(&clipped.shape, &mut found);
        }
        found
    }

    #[test]
    fn long_working_status_with_todos_does_not_widen_the_chat_composer() {
        use serde_json::json;

        let status = "Waiting for background job playlist sync; agent ".repeat(6);
        let working = json!({"id":"working","k":"row","p":{"role":"omp.working"},"c":[
            {"id":"spinner","k":"spinner"},
            {"id":"label","k":"shimmer","p":{"role":"omp.working.label","spans":[{"t":status}]}},
            {"id":"stop","k":"row","p":{"role":"omp.working.stop","actions":{"click":"interrupt"}},"c":[
                {"id":"stop-text","k":"text","p":{"spans":[{"t":"Stop current job"}]}}
            ]}
        ]});
        let todo = json!({"id":"todo","k":"checklist","p":{"role":"omp.hud.todo","mode":"hud","phases":[
            {"items":[{"status":"active","text":"Verify playlist order and playback after reconnecting"}]}
        ]}});
        let dock = json!({"id":"dock","k":"col","c":[
            {"id":"activity","k":"row","p":{"role":"omp.hud.activity"},"c":[
                {"id":"status","k":"col","p":{"role":"omp.hud.status"},"c":[working]},
                todo
            ]},
            {"id":"composer","k":"col","p":{"role":"omp.editor"},"c":[
                {"id":"input","k":"editor","p":{"text":"","placeholder":"Compose a reply"}}
            ]}
        ]});
        let frame = json!([["del", "dock"], ["add", "dock", "s:1", null, dock]]);
        let mut h = Harness::with_frames("working-status-width", &[frame]);
        h.width = 1488.0;
        h.wait_for("working status frame", |doc| {
            doc.surface("s:1").and_then(|s| s.last_seq()) == Some(64)
        });
        let out = h.settle();
        let galleys = galleys(&out);
        let label = galleys.iter().find(|(_, _, text)| *text == status).unwrap();
        let stop = galleys
            .iter()
            .find(|(_, _, text)| text == "Stop current job")
            .unwrap();
        let todo = galleys
            .iter()
            .find(|(_, _, text)| text.starts_with("Todo 0/1"))
            .unwrap();
        assert!(
            label.0.x + label.1.x <= stop.0.x + 1.0,
            "status overlaps Stop"
        );
        assert!(
            stop.0.x + stop.1.x < todo.0.x,
            "Stop overlaps the Todo chip"
        );

        let column = transcript::column_width(h.width);
        let left = (h.width - column) * 0.5;
        let composer = text_at(&out, "Compose a reply")[0];
        let right = boxes(&out)
            .into_iter()
            .filter(|r| (r.left() - left).abs() <= 1.0 && r.contains(composer))
            .map(|r| r.right())
            .max_by(f32::total_cmp)
            .expect("composer frame");
        assert!(
            (right - (left + column)).abs() <= 1.0,
            "composer right edge {right} should match chat column at {}",
            left + column
        );
    }

    #[test]
    fn irc_body_has_header_clearance_and_the_entire_tool_card_has_warning_outline() {
        let mut h = Harness::with_frames("irc-body-chrome", &[visual_ops("irc")]);
        h.hide_duplicates = true;
        show_until(&mut h, "IRC ← LayoutWorker");
        let out = h.settle();
        let painted = galleys(&out);
        let head = painted
            .iter()
            .find(|g| g.2 == "IRC ← LayoutWorker")
            .expect("incoming header");
        let body = painted
            .iter()
            .find(|g| g.2.starts_with("LayoutWorker:"))
            .expect("incoming body");
        assert!(
            body.0.y - (head.0.y + head.1.y) >= 12.0,
            "body starts below the tinted header with padding: {head:?} {body:?}"
        );
        let outgoing = painted
            .iter()
            .find(|g| g.2.starts_with("Please retain"))
            .expect("outgoing body");
        let body_rect = Rect::from_min_size(outgoing.0, outgoing.1);
        let edge = tools::irc_edge(&style::test_ink());
        fn full_outline(shape: &Shape, body: Rect, edge: egui::Color32) -> bool {
            match shape {
                Shape::Rect(r) => {
                    r.rect.contains_rect(body)
                        && r.rect.height() > body.height() + 25.0
                        && r.stroke.color == edge
                        && r.stroke.width >= 1.5
                }
                Shape::Vec(v) => v.iter().any(|s| full_outline(s, body, edge)),
                _ => false,
            }
        }
        assert!(
            out.shapes
                .iter()
                .any(|s| full_outline(&s.shape, body_rect, edge)),
            "warning outline must enclose the whole outgoing card, not only its header"
        );
    }

    #[test]
    fn hidden_composer_facts_keep_send_and_stop_at_the_footer_right_edge() {
        for stop in [false, true] {
            let frames = if stop {
                vec![serde_json::json!([["set", "3.bar/send", {
                    "role": "omp.composer.stop", "actions": {"click": "interrupt"}
                }]])]
            } else {
                Vec::new()
            };
            let mut h =
                Harness::with_frames(if stop { "stop-align" } else { "send-align" }, &frames);
            h.hide_duplicates = true;
            let out = h.settle();
            let (p, size, _) = galleys(&out)
                .into_iter()
                .find(|g| g.2 == if stop { "Stop" } else { "Send" })
                .expect("footer action");
            let text = Rect::from_min_size(p, size);
            let button = boxes(&out)
                .into_iter()
                .filter(|r| r.width() < 150.0 && r.height() < 50.0 && r.contains_rect(text))
                .min_by(|a, b| a.area().total_cmp(&b.area()))
                .expect("button outline");
            let pane = h.ctx.read_response(h.id).expect("chat response").rect;
            let right = pane.center().x + transcript::column_width(pane.width()) / 2.0 - 16.0;
            assert!(
                (button.right() - right).abs() <= 1.5,
                "button {button:?}, footer right {right}"
            );
        }
    }

    #[test]
    fn recorded_wait_tiles_gain_their_agents_model_and_thinking() {
        // Real omp 18.16.0 capture: `waiting on 2 jobs` tiles name the task jobs but carry
        // no model. With the agents snapshot the tiles show type badge + model chip;
        // without it the rows stay exactly as omp described them.
        let metas = || {
            vec![
                AgentMeta {
                    id: "CapOne".into(),
                    agent: Some("task".into()),
                    model: Some("fake/fake-1".into()),
                    thinking: Some("max".into()),
                },
                AgentMeta {
                    id: "CapTwo".into(),
                    agent: Some("task".into()),
                    model: Some("fake/fake-1".into()),
                    thinking: Some("xhigh".into()),
                },
            ]
        };
        let mut h = Harness::with_frames("wait-enrich", &[card_ops("wait")]);
        h.hide_duplicates = true;
        h.agents = metas();
        show_until(&mut h, "waiting on 2 jobs");
        for _ in 0..8 {
            h.frame(vec![]);
        }
        let out = h.frame(vec![]);
        let chips: Vec<_> = galleys(&out)
            .into_iter()
            .filter(|g| g.2 == "fake/fake-1")
            .collect();
        assert_eq!(chips.len(), 2, "each tile shows its model chip");
        for (name, level) in [("CapOne", "max"), ("CapTwo", "xhigh")] {
            let title = centre_of(&out, name).expect("job title");
            assert!(
                galleys(&out).iter().any(|(p, size, text)| {
                    text == level && (p.y + size.y / 2.0 - title.y).abs() < size.y
                }),
                "{name} shows its own {level} effort"
            );
        }
        let cap = centre_of(&out, "CapOne").expect("tile title");
        assert!(
            chips.iter().any(|(p, s, _)| (p.y - cap.y).abs() < s.y),
            "the chip rides the tile's own line, right-aligned"
        );
        // No agent data: the rows are omp's bare dot/title/clock.
        let mut bare = Harness::with_frames("wait-bare", &[card_ops("wait")]);
        bare.hide_duplicates = true;
        show_until(&mut bare, "waiting on 2 jobs");
        for _ in 0..8 {
            bare.frame(vec![]);
        }
        let out = bare.frame(vec![]);
        assert!(
            galleys(&out).iter().all(|g| g.2 != "fake/fake-1"),
            "without the snapshot no chip appears"
        );
    }

    #[test]
    fn wait_tiles_with_a_lead_line_keep_it_and_gain_their_identity() {
        // omp's tiles of running jobs carry a lead row (the agent's latest summary) under
        // the head. The identity still rides the head's line, and the lead stays below it.
        let mut h = Harness::with_frames("wait-lead", &[visual_ops("jobs")]);
        h.hide_duplicates = true;
        h.agents = (1..=3)
            .map(|i| AgentMeta {
                id: format!("Worker{i}"),
                agent: Some("task".into()),
                model: Some("fake/lead-model".into()),
                thinking: Some("medium".into()),
            })
            .collect();
        show_until(&mut h, "Worker1");
        for _ in 0..8 {
            h.frame(vec![]);
        }
        let out = h.frame(vec![]);
        let painted = galleys(&out);
        let title = centre_of(&out, "Worker1").expect("tile title");
        let on_title_line = |text: &str| {
            painted
                .iter()
                .any(|(p, s, t)| t == text && (p.y + s.y / 2.0 - title.y).abs() < s.y)
        };
        assert!(
            on_title_line("fake/lead-model"),
            "model chip on the head's line"
        );
        assert!(on_title_line("med"), "thinking level on the head's line");
        let lead = painted
            .iter()
            .find(|g| g.2.starts_with("Worker 1 is implementing"))
            .expect("the lead row still painted");
        assert!(lead.0.y > title.y, "the lead stays under the head");
    }

    #[test]
    fn a_one_agent_task_head_names_its_agent_model_and_thinking() {
        // The same capture cut to one agent (`Task · 1 agent`): the collapsed head names the
        // agent with its type, model and thinking instead of the bare count. The level comes
        // from the transcript's facts when the agent node carries none.
        let one = serde_json::json!([
            ["del", "cap-t.CapTwo"],
            ["set", "cap-t", {"target": "1 agent"}],
        ]);
        let mut h = Harness::with_frames("task-one", &[card_ops("task"), one]);
        h.hide_duplicates = true;
        h.agents = vec![AgentMeta {
            id: "CapOne".into(),
            agent: Some("task".into()),
            model: Some("fake/fake-1".into()),
            thinking: Some("high".into()),
        }];
        let out = show_until(&mut h, "CapOne");
        let task = centre_of(&out, "Task").expect("task head");
        for want in ["CapOne", "task", "fake/fake-1", "high"] {
            let at = centre_of(&out, want).unwrap_or_else(|| panic!("{want} painted"));
            assert!((at.y - task.y).abs() < 8.0, "{want} on the head's line");
        }
        assert!(
            centre_of(&out, "1 agent").is_none(),
            "the name replaces the count"
        );
    }

    #[test]
    fn recorded_task_card_expands_on_click_and_shows_its_agents() {
        // Real omp 18.16.0 capture: a collapsed background `Task · 2 agents` card whose
        // agents carry name/type/model. Clicking the head expands it (a `toggle` event
        // with the new state goes to omp) and the agent rows appear.
        let mut h = Harness::with_frames("task-expand", &[card_ops("task")]);
        h.hide_duplicates = true;
        let out = show_until(&mut h, "Task");
        assert!(
            centre_of(&out, "CapOne").is_none(),
            "collapsed: no agent rows"
        );
        let at = centre_of(&out, "Task").expect("task head");
        click_at(&mut h, at);
        let out = show_until(&mut h, "CapOne");
        for want in ["CapOne", "CapTwo", "fake/fake-1"] {
            assert!(
                centre_of(&out, want).is_some(),
                "expanded: {want} is painted"
            );
        }
        let typed = h.typed(b"\"collapsed\":false");
        let text = String::from_utf8_lossy(&typed);
        assert!(
            text.contains("\"ev\":\"toggle\"") && text.contains("cap-t"),
            "the toggle event reaches omp: {text:?}"
        );
    }

    #[test]
    fn recorded_task_card_stays_open_across_live_updates() {
        // The card above keeps streaming (stats ticks re-render it) while expanded: a
        // prop update that leaves `collapsed` alone must not snap it shut again.
        let ops = serde_json::json!([["set", "cap-t", {"stats": {"age": 9876}}]]);
        let mut h = Harness::with_frames_later("task-holds", &[card_ops("task")], &[ops]);
        h.hide_duplicates = true;
        let out = show_until(&mut h, "Task");
        click_at(&mut h, centre_of(&out, "Task").expect("task head"));
        show_until(&mut h, "CapOne");
        h.release_later();
        let out = show_until(&mut h, "CapOne");
        assert!(
            centre_of(&out, "CapTwo").is_some(),
            "still expanded after the live update"
        );
    }

    #[test]
    fn wait_job_tiles_stack_and_stay_inside_the_card() {
        check_job_tiles("jobs", "Worker");
        check_job_tiles("jobs-live", "Launching Worker");
    }

    fn check_job_tiles(case: &str, prefix: &str) {
        let mut h = Harness::with_frames(&format!("jobs-layout-{case}"), &[visual_ops(case)]);
        h.hide_duplicates = true;
        show_until(&mut h, &format!("{prefix}1"));
        // Real running jobs update subsecond clocks every frame, so their text never settles.
        // Let layout initialize without requiring a live status label to become static.
        for _ in 0..8 {
            h.frame(vec![]);
        }
        let out = h.frame(vec![]);
        let painted = galleys(&out);
        let names: Vec<Rect> = (1..=3)
            .map(|i| {
                let (p, size, _) = painted
                    .iter()
                    .find(|g| g.2 == format!("{prefix}{i}"))
                    .expect("every tile title painted");
                Rect::from_min_size(*p, *size)
            })
            .collect();
        for pair in names.windows(2) {
            assert!(
                pair[1].top() > pair[0].bottom(),
                "tiles must stack: {names:?}"
            );
            assert!(
                (pair[1].left() - pair[0].left()).abs() < 1.0,
                "tile left edges: {names:?}"
            );
        }
        let head = painted
            .iter()
            .find(|g| g.2 == "waiting on 3 jobs")
            .expect("wait title");
        let head = Rect::from_min_size(head.0, head.1);
        let card = boxes(&out)
            .into_iter()
            .filter(|r| {
                r.width() > 300.0
                    && r.height() > 70.0
                    && r.height() < 450.0
                    && r.contains_rect(head)
                    && r.contains_rect(names[2])
            })
            .min_by(|a, b| a.area().total_cmp(&b.area()))
            .expect("content-sized card outline");
        for (p, size, text) in painted {
            if text.starts_with(prefix) {
                assert!(
                    card.contains_rect(Rect::from_min_size(p, size)),
                    "{text} outside {card:?}"
                );
            }
        }
    }

    #[test]
    fn recorded_jobs_overlay_keeps_both_panes_inside_sheet() {
        // Real omp 18.15.0 PI_TUI_TSP_RECORD frame: two live background jobs,
        // jobs.open from the HUD, first job selected. Neither split child has flex props.
        let ops: serde_json::Value =
            serde_json::from_str(include_str!("jobs-overlay.json")).expect("recorded ops");
        for width in [1100.0, 700.0, 450.0] {
            let mut h =
                Harness::with_frames(&format!("jobs-sheet-{width}"), std::slice::from_ref(&ops));
            h.width = width;
            show_until(&mut h, "Background jobs");
            let out = h.settle();
            let header = centre_of(&out, "Background jobs").expect("sheet header");
            let sheet = boxes(&out)
                .into_iter()
                .filter(|r| r.contains(header) && r.width() > 300.0 && r.height() > 100.0)
                .min_by(|a, b| a.area().total_cmp(&b.area()))
                .expect("sheet outline");
            let detail = centre_of(&out, "Output").expect("visible detail");
            let master = centre_of(&out, "sleep 180 # Q5Worker2").expect("second running job");
            assert!(
                detail.x > master.x + 30.0,
                "detail beside list: {master:?} {detail:?}"
            );
            assert!(
                sheet.right() - detail.x > sheet.width() * 0.2,
                "detail width: {sheet:?} {detail:?}"
            );
            for shape in &out.shapes {
                // Body nodes have the sheet body's clip (or a narrower nested clip); transcript
                // shapes behind the modal belong to a different, viewport-sized clip.
                if (shape.clip_rect.top() - (sheet.top() + 52.0)).abs() < 1.0
                    && shape.clip_rect.width() <= sheet.width()
                    && shape.clip_rect.intersects(sheet)
                {
                    let painted = shape
                        .shape
                        .visual_bounding_rect()
                        .intersect(shape.clip_rect);
                    if painted.is_positive() {
                        assert!(
                            sheet.expand(1.0).contains_rect(painted),
                            "sheet paint escaped: {painted:?}"
                        );
                    }
                }
                if let Shape::Text(t) = &shape.shape
                    && [
                        "Output",
                        "No output yet",
                        "Cancel job",
                        "Close",
                        "2 running",
                    ]
                    .contains(&t.galley.text())
                {
                    assert!(
                        sheet.expand(1.0).contains_rect(
                            Rect::from_min_size(t.pos, t.galley.size()).intersect(shape.clip_rect)
                        ),
                        "detail text escaped: {:?}",
                        t.galley.text()
                    );
                }
            }
        }
    }

    #[test]
    fn page_grow_columns_wrap_at_their_real_minimum_widths() {
        use deck_tsp::stream::{Verb, encode_message};
        let open =
            serde_json::json!({"id":"s:2","mode":"screen","title":"Agents","role":"omp.session"});
        // A wrapping body whose roster/detail children grow 3:2 with minima 48ch/34ch (the shape
        // omp's agent hub page described before OmpDeck answered the hub itself).
        let page = serde_json::json!({"sf":"s:2","s":1,"ops":[
            ["add","main","s:2",null,{"id":"main","k":"col"}],
            ["add","dock","s:2",null,{"id":"dock","k":"col"}],
            ["add","layer","s:2",null,{"id":"layer","k":"col"}],
            ["add","hub-body","main",null,{"id":"hub-body","k":"row",
                "p":{"gap":"md","wrap":true,"align":"start","grow":1},"c":[
                    {"id":"hub-roster","k":"col","p":{"grow":3,"min":{"w":"48ch"}},"c":[
                        {"id":"roster-title","k":"text","p":{"text":"Roster column"}}]},
                    {"id":"hub-detail","k":"col","p":{"grow":2,"min":{"w":"34ch"},"gap":"sm",
                        "role":"omp.overlay.agentHub.detail"},"c":[
                        {"id":"detail-title","k":"text","p":{"text":"Detail column"}}]}
                ]}]
        ]});
        let mut wire = encode_message(Verb::Open, &[], &serde_json::to_vec(&open).expect("open"));
        wire.extend(encode_message(
            Verb::Frame,
            &[],
            &serde_json::to_vec(&page).expect("page"),
        ));
        for (width, stacked) in [(1100.0, false), (450.0, true)] {
            let mut h = Harness::with_later_wire(&format!("hub-{width}"), &wire);
            h.width = width;
            h.release_later();
            show_until(&mut h, "Detail column");
            let out = h.settle();
            let roster = centre_of(&out, "Roster column").expect("roster");
            let detail = centre_of(&out, "Detail column").expect("detail");
            if stacked {
                assert!(
                    detail.y > roster.y + 10.0,
                    "narrow page: {roster:?} {detail:?}"
                );
            } else {
                assert!(
                    (detail.y - roster.y).abs() < 1.0 && detail.x > roster.x + 100.0,
                    "wide page: {roster:?} {detail:?}"
                );
            }
            for (p, size, text) in galleys(&out) {
                if text.ends_with("column") {
                    assert!(p.x >= 0.0 && p.x + size.x <= width, "{text} outside page");
                }
            }
        }
    }

    fn ime(e: ImeEvent) -> Event {
        Event::Ime(e)
    }

    #[test]
    #[allow(deprecated)]
    fn ime_composition_shows_at_the_caret_and_commits_to_omp() {
        let mut h = Harness::new("ime");
        h.focus();
        let before = h.frame(vec![]);
        let caret = h.caret();
        let ime_out = before
            .platform_output
            .ime
            .expect("a focused composer tells the platform where its caret is");
        assert_eq!(ime_out.cursor_rect, caret);
        assert!(ime_out.rect.contains_rect(caret));

        // Enabled → Preedit: shown underlined at the caret, nothing sent.
        h.frame(vec![ime(ImeEvent::Enabled)]);
        let out = h.frame(vec![ime(ImeEvent::Preedit {
            text: "ni".into(),
            active_range_chars: Some(0..2),
        })]);
        assert_eq!(h.term.preedit(), "ni");
        let hits = text_at(&out, "ni");
        assert!(
            hits.iter().any(|p| (*p - caret.min).abs().max_elem() < 1.0),
            "the preedit is drawn at the caret {caret:?}: {hits:?}"
        );
        // The platform keeps following the caret while composing.
        assert!(out.platform_output.ime.is_some());

        // The candidate changes: the shown text follows.
        let out = h.frame(vec![ime(ImeEvent::Preedit {
            text: "nǐ".into(),
            active_range_chars: None,
        })]);
        assert!(!text_at(&out, "nǐ").is_empty() && text_at(&out, "ni").is_empty());

        // Commit: the text reaches omp's input, the preedit is gone.
        let out = h.frame(vec![ime(ImeEvent::Commit("你".into()))]);
        assert_eq!(h.term.preedit(), "");
        assert!(text_at(&out, "nǐ").is_empty());
        assert_eq!(h.typed("你".as_bytes()), "你".as_bytes());

        // A dismissed composition (empty preedit) leaves nothing behind and sends nothing.
        h.frame(vec![ime(ImeEvent::Preedit {
            text: "x".into(),
            active_range_chars: None,
        })]);
        let out = h.frame(vec![ime(ImeEvent::Preedit {
            text: String::new(),
            active_range_chars: None,
        })]);
        assert_eq!(h.term.preedit(), "");
        assert!(text_at(&out, "x").is_empty());
        // Plain typing still works next to it.
        h.frame(vec![
            Event::Key {
                key: Key::A,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            },
            Event::Text("a".into()),
        ]);
        assert_eq!(h.typed("你a".as_bytes()), "你a".as_bytes());
    }

    /// Painted galleys: `(pos, size, text)` of every text shape.
    fn galleys(out: &egui::FullOutput) -> Vec<(Pos2, egui::Vec2, String)> {
        fn walk(shape: &Shape, hits: &mut Vec<(Pos2, egui::Vec2, String)>) {
            match shape {
                Shape::Text(t) => hits.push((t.pos, t.galley.size(), t.galley.text().to_owned())),
                Shape::Vec(v) => v.iter().for_each(|s| walk(s, hits)),
                _ => {}
            }
        }
        let mut hits = Vec::new();
        for clipped in &out.shapes {
            walk(&clipped.shape, &mut hits);
        }
        hits
    }

    fn copied(out: &egui::FullOutput) -> Vec<String> {
        out.platform_output
            .commands
            .iter()
            .filter_map(|c| match c {
                egui::OutputCommand::CopyText(t) => Some(t.clone()),
                _ => None,
            })
            .collect()
    }

    fn pointer(at: Pos2, pressed: Option<bool>) -> Vec<Event> {
        let mut events = vec![Event::PointerMoved(at)];
        if let Some(pressed) = pressed {
            events.push(Event::PointerButton {
                pos: at,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            });
        }
        events
    }

    /// The `edit` events the child received, in order (`ESC _ tsp;e … ESC \`).
    fn edits(typed: &[u8]) -> Vec<serde_json::Value> {
        sent(typed, "edit")
    }

    /// The TSP events named `ev` the child received, in order.
    fn sent(typed: &[u8], ev: &str) -> Vec<serde_json::Value> {
        let text = String::from_utf8_lossy(typed);
        text.split("\u{1b}_tsp;e")
            .skip(1)
            .filter_map(|chunk| {
                let body = chunk.split("\u{1b}\\").next()?;
                serde_json::from_str::<serde_json::Value>(&body[body.find('{')?..]).ok()
            })
            .filter(|e| e["ev"] == ev)
            .collect()
    }

    /// What the child's input holds besides TSP events and replies.
    fn plain_input(typed: &[u8]) -> String {
        let text = String::from_utf8_lossy(typed);
        let mut out = String::new();
        let mut rest = text.as_ref();
        while let Some(at) = rest.find("\u{1b}_tsp;") {
            out.push_str(&rest[..at]);
            rest = rest[at..].split_once("\u{1b}\\").map_or("", |(_, r)| r);
        }
        out.push_str(rest);
        out
    }

    #[test]
    fn a_toast_shows_from_the_ring_once_after_omp_deleted_its_node() {
        let frames = [
            serde_json::json!([["add", "t1", "main", null, {"id": "t1", "k": "toast", "p": {"text": "Saved", "sub": "draft.md", "ttl": 30000}}]]),
            // omp deletes the toast with its next frame.
            serde_json::json!([["del", "t1"]]),
            serde_json::json!([["add", "t2", "main", null, {"id": "t2", "k": "toast", "p": {"text": "Copied", "ttl": 30000}}]]),
            serde_json::json!([["del", "t2"]]),
        ];
        let mut h = Harness::with_frames("toast", &frames);
        h.wait_for("both toasts reach the ring", |d| {
            d.toasts(Instant::now()).count() == 2
        });
        // (An area is laid out invisibly in its first frame.)
        h.frame(vec![]);
        let out = h.frame(vec![]);
        assert!(
            h.term
                .tsp()
                .with(|d| d.surfaces().iter().all(|s| s.node("t1").is_none())),
            "omp's node is gone from the tree"
        );
        let shown =
            |out: &egui::FullOutput, t: &str| galleys(out).iter().filter(|g| g.2 == t).count();
        assert_eq!(shown(&out, "Saved"), 1);
        assert_eq!(shown(&out, "draft.md"), 1);
        assert_eq!(shown(&out, "Copied"), 1);
        // The ring is read again every frame the document moves: no duplicates.
        h.frame(vec![]);
        let out = h.frame(vec![]);
        assert_eq!(shown(&out, "Saved"), 1);
        assert_eq!(
            h.local(|l| l.toasts.iter().map(|t| t.seq).collect::<Vec<_>>()),
            [1, 2]
        );
    }

    fn ctrl_c(pressed: bool) -> Event {
        Event::Key {
            key: Key::C,
            physical_key: Some(Key::C),
            pressed,
            repeat: false,
            modifiers: Modifiers {
                ctrl: true,
                command: true,
                ..Modifiers::NONE
            },
        }
    }

    fn esc(pressed: bool) -> Event {
        Event::Key {
            key: Key::Escape,
            physical_key: Some(Key::Escape),
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        }
    }

    /// What omp prints when the git overlay opens (a trimmed copy of a recorded 18.15.0 page):
    /// a second surface in `screen` mode with the toolbar, the changes and the diff.
    fn git_page_wire(close_again: bool) -> Vec<u8> {
        use deck_tsp::stream::{Verb, encode_message};
        let msg = |verb, body: serde_json::Value| {
            encode_message(verb, &[], &serde_json::to_vec(&body).expect("JSON"))
        };
        let button = |id: &str, act: &str, icon: &str, title: &str| {
            serde_json::json!({"id": id, "k": "button", "p": {
                "icon": icon, "title": title, "aria": title, "variant": "quiet",
                "role": "omp.app.ibtn", "actions": {"click": act}}})
        };
        let page = serde_json::json!({"id": "r", "k": "row", "p": {"role": "omp.app.git"}, "c": [
            {"id": "r.main", "k": "col", "p": {"role": "omp.app.git.main"}, "c": [
                {"id": "r.main/bar", "k": "row", "p": {
                    "justify": "between", "align": "center", "role": "omp.app.git.bar"}, "c": [
                    {"id": "r.main/bar/0", "k": "row", "p": {"gap": "sm"}, "c": [
                        {"id": "r.main/bar/0/0", "k": "text", "p": {"text": "notes.txt"}},
                        {"id": "r.main/bar/0/1", "k": "badge", "p": {
                            "text": "Untracked", "tone": "warning"}}]},
                    {"id": "r.main/bar/1", "k": "row", "p": {"gap": "sm"}, "c": [
                        {"id": "r.main/bar/1/views", "k": "tabs", "p": {
                            "active": "split", "role": "omp.app.seg", "variant": "segmented",
                            "items": [{"id": "file", "label": "File"}, {"id": "split", "label": "Split"}]}},
                        {"id": "r.main/bar/1/stage-file", "k": "button", "p": {
                            "role": "omp.btn", "text": "Stage file", "actions": {"click": "stage-file"}}},
                        button("r.main/bar/1/close", "close", "x", "Close (q)")]}]},
                {"id": "r.main/diff", "k": "diff", "p": {
                    "mode": "split", "path": "notes.txt", "role": "omp.app.git.diff",
                    "text": "@@ -0,0 +1,1 @@\n+hello page\n"}}]},
            {"id": "r.side", "k": "col", "p": {"role": "omp.app.git.side"}, "c": [
                {"id": "r.side/head", "k": "text", "p": {"text": "1 change on main"}}]}]});
        let mut wire = msg(
            Verb::Open,
            serde_json::json!({"id": "s:2", "mode": "screen", "title": "omp", "role": "omp.session"}),
        );
        wire.extend(msg(
            Verb::Frame,
            serde_json::json!({"sf": "s:2", "s": 1, "ops": [
                ["add", "main", "s:2", null, {"id": "main", "k": "col"}],
                ["add", "dock", "s:2", null, {"id": "dock", "k": "col"}],
                ["add", "layer", "s:2", null, {"id": "layer", "k": "col"}],
                ["add", "r", "main", null, page]]}),
        ));
        if close_again {
            wire.extend(msg(
                Verb::Close,
                serde_json::json!({"id": "s:2", "keep": false}),
            ));
            // A marker on the session surface, behind the close: when it is there, the page is gone.
            wire.extend(msg(
                Verb::Frame,
                serde_json::json!({"sf": "s:1", "s": 64, "ops": [
                    ["add", "zmark", "main", null, {"id": "zmark", "k": "spacer"}]]}),
            ));
        }
        wire
    }

    /// The centre of the first painted galley that is exactly `text`.
    fn centre_of(out: &egui::FullOutput, text: &str) -> Option<Pos2> {
        galleys(out)
            .into_iter()
            .find(|g| g.2 == text)
            .map(|g| g.0 + g.1 / 2.0)
    }

    fn click_at(h: &mut Harness, at: Pos2) {
        h.frame(pointer(at, None));
        h.frame(pointer(at, Some(true)));
        h.frame(pointer(at, Some(false)));
        h.frame(vec![]);
    }

    /// Frames until a galley `text` is painted.
    fn show_until(h: &mut Harness, text: &str) -> egui::FullOutput {
        let until = Instant::now() + Duration::from_secs(5);
        loop {
            h.term.poll();
            let out = h.frame(vec![]);
            if centre_of(&out, text).is_some() || Instant::now() > until {
                return out;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// How many Esc bytes (TSP events stripped) the child's input holds once it holds
    /// `at_least`.
    fn escapes(h: &mut Harness, at_least: usize) -> usize {
        let until = Instant::now() + Duration::from_secs(5);
        loop {
            h.term.poll();
            let typed = std::fs::read(h.dir.join("typed")).unwrap_or_default();
            let n = plain_input(&typed).matches('\u{1b}').count();
            if n >= at_least || Instant::now() > until {
                return n;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// The git segment of omp's status line opens omp's git app: a fullscreen overlay, i.e. a
    /// second `screen` surface while the inline one stays frozen. omp sends every key and click
    /// to the overlay, so the view must draw it, address its events to it, and offer a way out;
    /// before, the page was invisible and the chat looked dead until the session was killed.
    #[test]
    fn omps_fullscreen_page_is_drawn_operable_and_dismissible() {
        let mut h = Harness::with_later_wire("page", &git_page_wire(false));
        h.focus();
        h.settle();
        h.release_later();
        let out = show_until(&mut h, "Stage file");
        assert!(
            centre_of(&out, "Stage file").is_some() && centre_of(&out, "Back to chat").is_some(),
            "the page and the way out are on screen: {:?}",
            galleys(&out)
                .iter()
                .map(|g| g.2.as_str())
                .collect::<Vec<_>>()
        );
        assert!(
            galleys(&out)
                .iter()
                .all(|g| !g.2.starts_with("Streamed answer")),
            "the frozen conversation is not drawn under the page"
        );

        // A click on the page's button reaches omp as an action of the page's surface.
        let at = centre_of(&out, "Stage file").expect("checked");
        click_at(&mut h, at);
        let typed = h.typed(b"stage-file");
        let text = String::from_utf8_lossy(&typed);
        assert!(
            text.contains(r#""sf":"s:2""#) && text.contains(r#""act":"stage-file""#),
            "{text:?}"
        );

        // The keyboard still reaches omp: Esc is what omp gets.
        h.frame(vec![esc(true)]);
        h.frame(vec![esc(false)]);
        assert_eq!(escapes(&mut h, 1), 1, "Esc went to omp");

        // "Back to chat" does the same with the pointer.
        let back = centre_of(&h.frame(vec![]), "Back to chat").expect("still drawn");
        click_at(&mut h, back);
        assert_eq!(escapes(&mut h, 2), 2, "Back to chat sent omp an Esc");
    }

    /// A page the view cannot draw anything of still shows the strip, which is the way out.
    #[test]
    fn an_undrawable_page_keeps_its_way_out() {
        use deck_tsp::stream::{Verb, encode_message};
        let msg = |verb, body: serde_json::Value| {
            encode_message(verb, &[], &serde_json::to_vec(&body).expect("JSON"))
        };
        let mut wire = msg(
            Verb::Open,
            serde_json::json!({"id": "s:2", "mode": "screen", "role": "omp.session"}),
        );
        wire.extend(msg(
            Verb::Frame,
            serde_json::json!({"sf": "s:2", "s": 1, "ops": [
                ["add", "main", "s:2", null, {"id": "main", "k": "col"}],
                ["add", "x", "main", null, {"id": "x", "k": "hologram", "p": {"role": "omp.app.future"}}]]}),
        ));
        let mut h = Harness::with_later_wire("page-empty", &wire);
        h.focus();
        h.release_later();
        let out = show_until(&mut h, "Back to chat");
        let back = centre_of(&out, "Back to chat").expect("the strip is drawn");
        click_at(&mut h, back);
        assert_eq!(escapes(&mut h, 1), 1, "Back to chat sent omp an Esc");
    }

    /// omp closing the page (`x`) brings the conversation and the composer back.
    #[test]
    fn the_conversation_returns_when_omp_closes_the_page() {
        let mut h = Harness::with_later_wire("page-close", &git_page_wire(true));
        h.focus();
        h.release_later();
        h.wait_for("the page closed", |d| {
            d.surfaces().iter().any(|s| s.node("zmark").is_some())
        });
        h.frame(vec![]);
        let out = h.settle();
        assert!(centre_of(&out, "Stage file").is_none());
        assert!(
            galleys(&out)
                .iter()
                .any(|g| g.2.starts_with("Streamed answer")),
            "the conversation is drawn again"
        );
    }

    #[test]
    fn esc_ends_a_selection_and_still_interrupts_a_running_turn() {
        let frames = [serde_json::json!([["add", "zwork", "dock", null, {
            "id": "zwork", "k": "row", "p": {"role": "omp.working"}
        }]])];
        let mut h = Harness::with_frames("esc-busy", &frames);
        h.wait_for("the working row arrives", |d| {
            d.surfaces().iter().any(|s| s.node("zwork").is_some())
        });
        h.focus();
        let out = h.settle();
        let (pos, size, _) = galleys(&out)
            .into_iter()
            .find(|g| g.2.starts_with("Streamed answer"))
            .expect("the conversation shows the answer");
        let (a, b) = (
            pos + vec2(3.0, size.y / 2.0),
            pos + vec2(110.0, size.y / 2.0),
        );
        h.frame(pointer(a, None));
        h.frame(pointer(a, Some(true)));
        h.frame(pointer(b, None));
        h.frame(pointer(b, Some(false)));
        assert!(h.local(|l| l.tsel.has_selection()));
        h.frame(vec![esc(true)]);
        h.frame(vec![esc(false)]);
        assert!(
            !h.local(|l| l.tsel.has_selection()),
            "Esc ended the selection"
        );
        assert!(
            h.typed(&[0x1b]).contains(&0x1b),
            "omp was busy: its Esc (the interrupt) was sent too"
        );
    }

    #[test]
    fn ctrl_c_copies_a_selection_and_only_without_one_interrupts_omp() {
        let mut h = Harness::new("ctrlc");
        h.focus();
        let out = h.settle();
        // A line of the conversation to select.
        let (pos, size, text) = galleys(&out)
            .into_iter()
            .find(|g| g.2.starts_with("Streamed answer"))
            .expect("the conversation shows the answer");
        let (a, b) = (
            pos + vec2(3.0, size.y / 2.0),
            pos + vec2(110.0, size.y / 2.0),
        );
        h.frame(pointer(a, None));
        h.frame(pointer(a, Some(true)));
        h.frame(pointer(b, None));
        h.frame(pointer(b, Some(false)));
        assert!(
            h.local(|l| l.tsel.has_selection()),
            "dragging over {text:?} selects it"
        );

        // Ctrl+C (the real chord: the app leaves it a key event while the chat has focus) with
        // the selection copies it and does not reach omp.
        let out = h.frame(vec![ctrl_c(true)]);
        let got = copied(&out);
        assert_eq!(got.len(), 1, "{got:?}");
        assert!(
            !got[0].is_empty() && text.contains(got[0].trim()),
            "{got:?}"
        );
        std::thread::sleep(Duration::from_millis(300));
        h.term.poll();
        assert!(h.typed(&[3]).is_empty(), "no interrupt reached omp");
        // The copy kept the selection: copying again gives the same text.
        h.frame(vec![ctrl_c(false)]);
        h.frame(vec![]);
        assert!(h.local(|l| l.tsel.has_selection()));
        let again = copied(&h.frame(vec![ctrl_c(true)]));
        assert_eq!(again, got, "a second copy of the same selection");
        h.frame(vec![ctrl_c(false)]);
        // Esc in the transcript ends it (and is not omp's); then Ctrl+C is omp's again.
        h.frame(vec![esc(true)]);
        h.frame(vec![esc(false)]);
        assert!(!h.local(|l| l.tsel.has_selection()));
        let out = h.frame(vec![ctrl_c(true)]);
        assert!(copied(&out).is_empty());
        assert_eq!(h.typed(&[3]), [3], "the plain 0x03, and no Esc");
    }

    #[test]
    fn the_menu_keeps_the_selection_painted_and_its_copy_reaches_the_output() {
        let mut h = Harness::new("menucopy");
        h.focus();
        let out = h.settle();
        let (pos, size, text) = galleys(&out)
            .into_iter()
            .find(|g| g.2.starts_with("Streamed answer"))
            .expect("the conversation shows the answer");
        let (a, b) = (
            pos + vec2(3.0, size.y / 2.0),
            pos + vec2(110.0, size.y / 2.0),
        );
        h.frame(pointer(a, None));
        h.frame(pointer(a, Some(true)));
        h.frame(pointer(b, None));
        h.frame(pointer(b, Some(false)));
        let secondary = |pressed| {
            vec![Event::PointerButton {
                pos: b,
                button: PointerButton::Secondary,
                pressed,
                modifiers: Modifiers::NONE,
            }]
        };
        h.frame(secondary(true));
        h.frame(secondary(false));
        h.frame(vec![]);
        assert!(
            h.local(|l| l.menu.is_some()),
            "the right click opened the menu"
        );
        assert!(
            h.local(|l| l.tsel.has_selection()),
            "the selection stays while the menu is open"
        );
        // Clicking "Copy" copies the selection (the entry is the menu's text "Copy").
        let out = h.frame(vec![]);
        let (pos, size, _) = galleys(&out)
            .into_iter()
            .find(|g| g.2 == "Copy")
            .expect("the menu offers Copy");
        let at = pos + size / 2.0;
        h.frame(pointer(at, None));
        h.frame(pointer(at, Some(true)));
        h.frame(pointer(at, Some(false)));
        let out = h.frame(vec![]);
        let got = copied(&out);
        assert_eq!(got.len(), 1, "{got:?}");
        assert!(
            !got[0].is_empty() && text.contains(got[0].trim()),
            "{got:?}"
        );
        assert!(h.local(|l| l.menu.is_none()), "the entry closed the menu");
    }

    #[test]
    fn dragging_in_the_composer_selects_and_typing_replaces_it_with_an_edit() {
        let frames =
            [serde_json::json!([["set", "3.line/input", {"text": "hello world", "cursor": 11}]])];
        let mut h = Harness::with_frames("composer", &frames);
        h.wait_for("the composer text", |d| {
            d.surfaces().iter().any(|s| {
                s.node("3.line/input")
                    .is_some_and(|n| n.props().get("text").is_some_and(|t| t == "hello world"))
            })
        });
        h.focus();
        let out = h.settle();
        let (pos, size, _) = galleys(&out)
            .into_iter()
            .find(|g| g.2 == "hello world")
            .expect("the composer draws its text");
        let y = pos.y + size.y / 2.0;
        // Drag from the start across the first word.
        h.frame(pointer(pos2(pos.x + 1.0, y), None));
        h.frame(pointer(pos2(pos.x + 1.0, y), Some(true)));
        h.frame(pointer(pos2(pos.x + size.x * 0.4, y), None));
        h.frame(pointer(pos2(pos.x + size.x * 0.4, y), Some(false)));
        let (from, to) = h
            .local(|l| l.sel.as_ref().map(|s| s.range()))
            .expect("the drag selected text");
        assert!(from == 0 && (3..=6).contains(&to), "{from}..{to}");
        // Releasing moved omp's caret to the selection's end.
        let typed = h.typed(b"\"ev\":\"edit\"");
        let moves = edits(&typed);
        assert_eq!(moves.len(), 1, "{moves:?}");
        assert_eq!(
            (moves[0]["from"].as_u64(), moves[0]["to"].as_u64()),
            (Some(to as u64), Some(to as u64))
        );

        // Typing replaces the selected range; neither the key nor its text reach omp as input.
        let key = |pressed| Event::Key {
            key: Key::Z,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        h.frame(vec![key(true), Event::Text("z".into()), key(false)]);
        let sent = loop {
            let sent = edits(&h.typed(b"\"text\":\"z\""));
            if sent.len() >= 2 {
                break sent;
            }
            h.term.poll();
        };
        let e = &sent[1];
        assert_eq!(
            (
                e["ev"].as_str(),
                e["from"].as_u64(),
                e["to"].as_u64(),
                e["text"].as_str(),
                e["len"].as_u64()
            ),
            (Some("edit"), Some(0), Some(to as u64), Some("z"), Some(11))
        );
        assert_eq!(e["cursor"].as_u64(), Some(1));
        assert!(
            !plain_input(&h.typed(b"z")).contains('z'),
            "the text travels in the edit only"
        );
        assert!(h.local(|l| l.sel.is_none()));
    }

    // ---- the transcript's text selection ------------------------------------------------------

    /// Turn `i` as the transcript paints it (its emphasis and link dropped to plain text).
    fn turn(i: usize) -> String {
        format!("Turn {i:02} opens with alpha{i:02}, then bold{i:02} and link{i:02} closes.")
    }

    /// One frame adding `n` conversation turns: `md` items with emphasis and a link.
    fn turns_frame(n: usize) -> serde_json::Value {
        let ops: Vec<serde_json::Value> = (0..n)
            .map(|i| {
                let id = format!("t{i:02}");
                let text = format!(
                    "Turn {i:02} opens with alpha{i:02}, then **bold{i:02}** and \
                     [link{i:02}](https://example.com/{i:02}) closes."
                );
                serde_json::json!(["add", id, "main", null, {"id": id, "k": "md", "p": {"text": text}}])
            })
            .collect();
        serde_json::Value::Array(ops)
    }

    /// A chat showing `n` turns after the recorded session, following the end, focused.
    fn turns_harness(name: &str, n: usize, later: &[serde_json::Value]) -> Harness {
        let mut h = Harness::with_frames_later(name, &[turns_frame(n)], later);
        let last = format!("t{:02}", n - 1);
        h.wait_for("the turns arrive", |d| {
            d.surfaces().iter().any(|s| s.node(&last).is_some())
        });
        h.focus();
        h.settle();
        h
    }

    fn wheel(dy: f32) -> Event {
        Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0.0, dy),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: Modifiers::NONE,
        }
    }

    /// Texts of the painted lines that carry a selection highlight.
    fn highlighted(out: &egui::FullOutput, bg: egui::Color32) -> Vec<String> {
        fn walk(shape: &Shape, bg: egui::Color32, hits: &mut Vec<String>) {
            match shape {
                Shape::Text(t)
                    if t.galley
                        .rows
                        .iter()
                        .any(|r| r.row.visuals.mesh.vertices.iter().any(|v| v.color == bg)) =>
                {
                    hits.push(t.galley.text().to_owned());
                }
                Shape::Vec(v) => v.iter().for_each(|s| walk(s, bg, hits)),
                _ => {}
            }
        }
        let mut hits = Vec::new();
        for clipped in &out.shapes {
            walk(&clipped.shape, bg, &mut hits);
        }
        hits
    }

    impl Harness {
        /// Lets the child print its later frames.
        fn release_later(&mut self) {
            std::fs::write(self.dir.join("go"), b"").expect("go file");
        }

        /// Where the transcript shows (the chat minus the dock).
        fn view(&self) -> Rect {
            self.local(|l| l.tsel.view)
                .expect("the transcript was drawn")
        }

        /// The painted line starting with `what`, if it lies well inside the transcript's view
        /// (clear of the bands in which a drag scrolls it).
        fn line_in_band(&self, out: &egui::FullOutput, what: &str) -> Option<(Pos2, egui::Vec2)> {
            let view = self.view();
            galleys(out)
                .into_iter()
                .find(|g| {
                    g.2.starts_with(what)
                        && g.0.y > view.top() + 36.0
                        && g.0.y + g.1.y < view.bottom() - 36.0
                })
                .map(|g| (g.0, g.1))
        }

        /// Wheel-scrolls (the content moves `dy` per frame) until the line starting with `what`
        /// rests in the view; its position.
        fn scroll_to(&mut self, what: &str, dy: f32) -> (Pos2, egui::Vec2) {
            let over = pos2(450.0, self.view().center().y);
            for _ in 0..300 {
                let out = self.frame(vec![Event::PointerMoved(over), wheel(dy)]);
                if self.line_in_band(&out, what).is_some() {
                    let out = self.settle();
                    if let Some(at) = self.line_in_band(&out, what) {
                        return at;
                    }
                }
            }
            let out = self.frame(vec![]);
            panic!(
                "{what:?} never came to rest in view (y={}, view={:?}): {:?}",
                self.local(|l| l.tsel.scroll_y),
                self.view(),
                galleys(&out)
                    .iter()
                    .filter(|g| g.2.starts_with("Turn"))
                    .map(|g| (g.0.y, &g.2))
                    .collect::<Vec<_>>()
            );
        }
    }

    /// Drags from the start of turn `from` to the end of turn `to`, the way a reader does: the
    /// pointer rests at the transcript's bottom edge (which scrolls it) until `to` is in reach,
    /// then moves onto its end and lets go.
    fn drag_turns(h: &mut Harness, from: usize, to: usize) {
        let (pos, size) = h.scroll_to(&turn(from), 60.0);
        let press = pos + vec2(1.0, size.y / 2.0);
        h.frame(pointer(press, None));
        h.frame(pointer(press, Some(true)));
        let edge = pos2(450.0, h.view().bottom() - 3.0);
        let mut end = None;
        for _ in 0..600 {
            let out = h.frame(pointer(edge, None));
            if let Some((p, s)) = h.line_in_band(&out, &turn(to)) {
                end = Some(p + vec2(s.x + 2.0, s.y / 2.0));
                break;
            }
        }
        let end = end.expect("the view scrolled the last turn into reach");
        h.frame(pointer(end, None));
        h.frame(pointer(end, Some(false)));
    }

    /// The turns of a copy (`parts` are separated by a blank line).
    fn parts(copied: &str) -> Vec<&str> {
        copied.split("\n\n").collect()
    }

    /// Right click, then "Select all" of the menu.
    fn select_all_from_the_menu(h: &mut Harness) {
        h.settle();
        let at = pos2(450.0, h.view().bottom() - 6.0);
        let secondary = |pressed| {
            vec![Event::PointerButton {
                pos: at,
                button: PointerButton::Secondary,
                pressed,
                modifiers: Modifiers::NONE,
            }]
        };
        h.frame(pointer(at, None));
        h.frame(secondary(true));
        h.frame(secondary(false));
        let out = h.frame(vec![]);
        assert!(
            h.local(|l| l.menu.is_some()),
            "the right click opened the menu"
        );
        let (pos, size, _) = galleys(&out)
            .into_iter()
            .find(|g| g.2 == "Select all")
            .expect("the menu offers Select all");
        let to = pos + size / 2.0;
        h.frame(pointer(to, None));
        h.frame(pointer(to, Some(true)));
        h.frame(pointer(to, Some(false)));
        h.frame(vec![]);
        assert!(h.local(|l| l.tsel.has_selection()), "Select all selected");
    }

    #[test]
    fn a_drag_from_turn_3_to_turn_35_copies_every_turn_between_in_order() {
        let mut h = turns_harness("sel-drag", 40, &[]);
        // The view follows the end, so the turns near the start were never laid out.
        let out = h.settle();
        assert!(
            !galleys(&out).iter().any(|g| g.2.starts_with(&turn(10))),
            "turn 10 is far out of view"
        );
        drag_turns(&mut h, 3, 35);
        assert!(h.local(|l| l.tsel.has_selection()));

        let out = h.frame(vec![ctrl_c(true)]);
        let got = copied(&out);
        assert_eq!(got.len(), 1, "{got:?}");
        let p = parts(&got[0]);
        assert_eq!(p.len(), 33, "turns 3..=35: {:?}", got[0]);
        for (k, part) in p.iter().enumerate() {
            let want = turn(k + 3);
            if k + 3 == 35 {
                // The pointer let go at (or just before) the end of the last line.
                assert!(want.starts_with(part) && part.len() > 40, "{part:?}");
            } else {
                assert_eq!(*part, want);
            }
        }
        // Ctrl+C was the selection's: omp saw no interrupt, and the selection is still there.
        std::thread::sleep(Duration::from_millis(200));
        h.term.poll();
        assert!(h.typed(&[3]).is_empty(), "no interrupt reached omp");
        assert!(h.local(|l| l.tsel.has_selection()));
    }

    #[test]
    fn a_height_correction_above_the_reader_does_not_move_their_line() {
        // From issue #2 (@evilmash). Turn 10 sits above the view, inside the overscan: it is
        // drawn and measured. Growing it moves every line below it down by the added height; the
        // reader's line must stay where it is, in the very frame the growth is drawn (no one-frame
        // jump) and after.
        let later = vec![serde_json::json!([[
            "text",
            "t10",
            "append",
            "\n\nA much longer paragraph arrives here. ".repeat(40)
        ]])];
        let mut h = turns_harness("anchor-above", 40, &later);
        h.scroll_to(&turn(20), 60.0);
        let y_of = |out: &egui::FullOutput| {
            galleys(out)
                .into_iter()
                .find(|g| g.2.starts_with(&turn(20)))
                .map(|g| g.0.y)
        };
        let before = y_of(&h.settle()).expect("turn 20 is in view");
        h.release_later();
        h.wait_for("turn 10 grows", |d| {
            d.surfaces().iter().any(|s| {
                s.node("t10").is_some_and(|n| {
                    n.props()
                        .get("text")
                        .and_then(|t| t.as_str())
                        .is_some_and(|t| t.len() > 400)
                })
            })
        });
        let first = y_of(&h.frame(vec![])).expect("turn 20 is in view as turn 10 grows");
        assert!(
            (first - before).abs() <= 1.0,
            "the frame that drew the growth moved the reader's line: y {before} -> {first}"
        );
        let after = y_of(&h.settle()).expect("turn 20 is still in view");
        assert!(
            (after - before).abs() <= 1.0,
            "the reader's line moved: y {before} -> {after}"
        );
        assert!(!h.local(|l| l.follow), "following stays off");
    }

    #[test]
    fn a_reader_scrolled_up_stays_there_when_a_reply_streams_in() {
        // From issue #2 (@evilmash): growth below the reader.
        let later = vec![serde_json::json!([
            ["add", "n1", "main", null, {"id": "n1", "k": "md", "p": {"text": "new turn"}}]
        ])];
        let mut h = turns_harness("scroll-grow", 60, &later);
        assert!(h.local(|l| l.follow));
        h.scroll_to(&turn(40), 60.0);
        assert!(!h.local(|l| l.follow), "the reader is away from the end");
        let before = h.local(|l| l.tsel.scroll_y);
        h.release_later();
        h.wait_for("the new turn arrives", |d| {
            d.surfaces().iter().any(|s| s.node("n1").is_some())
        });
        let out = h.settle();
        let after = h.local(|l| l.tsel.scroll_y);
        assert!(
            !h.local(|l| l.follow),
            "a streaming reply must not take the view back to the end"
        );
        assert!(
            (after - before).abs() < 1.0,
            "the view jumped: {before} -> {after}"
        );
        assert!(
            h.line_in_band(&out, &turn(40)).is_some(),
            "the reader's line is still in view"
        );
    }

    #[test]
    fn wheeling_up_after_a_resize_moves_the_text_steadily() {
        // After the pane narrows, every item off screen still stands in with the height it had at
        // the old width; each is corrected when the view reaches it (wrapped paragraphs grow).
        // Each wheel step must move the text by about the step, never by a correction's height.
        let ops: Vec<serde_json::Value> = (0..60)
            .map(|i| {
                let id = format!("p{i:02}");
                let text = (0..6)
                    .map(|k| format!("P{i:02} line {k:02} {}", "lorem ipsum dolor sit amet ".repeat(8)))
                    .collect::<Vec<_>>()
                    .join("\n\n");
                serde_json::json!(["add", id, "main", null, {"id": id, "k": "md", "p": {"text": text}}])
            })
            .collect();
        let mut h = Harness::with_frames_later("wheel-up", &[serde_json::Value::Array(ops)], &[]);
        h.wait_for("the items arrive", |d| {
            d.surfaces().iter().any(|s| s.node("p59").is_some())
        });
        h.focus();
        h.settle();
        h.width *= 0.6;
        h.settle();
        let over = h.view().center();
        let lines = |out: &egui::FullOutput| -> std::collections::HashMap<String, f32> {
            galleys(out)
                .into_iter()
                .filter(|g| g.2.starts_with('P') && g.2.contains(" line "))
                .map(|g| (g.2, g.0.y))
                .collect()
        };
        let mut prev = lines(&h.frame(vec![]));
        for step in 0..120 {
            let now = lines(&h.frame(vec![Event::PointerMoved(over), wheel(60.0)]));
            let moves: Vec<f32> = now
                .iter()
                .filter_map(|(t, y)| prev.get(t).map(|p| y - p))
                .collect();
            assert!(!moves.is_empty(), "step {step}: no line stayed in view");
            // egui paints a frame at the offset before its wheel step; a redone pass starts after
            // it, so that frame shows two steps at once (every line in its place). A correction
            // shown instead would move the text by the corrected item's height.
            for dy in moves {
                assert!(
                    (-1.0..=130.0).contains(&dy),
                    "step {step}: the text moved {dy} px for one 60 px wheel step"
                );
            }
            prev = now;
        }
    }

    #[test]
    fn a_selection_survives_both_ends_scrolling_out_of_view_and_back() {
        let mut h = turns_harness("sel-scroll", 40, &[]);
        drag_turns(&mut h, 3, 35);
        let bg = h.ctx.global_style().visuals.selection.bg_fill;

        // Turn 19 is between the ends: neither is on screen, the selection still shows.
        h.scroll_to(&turn(19), 60.0);
        let out = h.settle();
        let shown = galleys(&out);
        assert!(!shown.iter().any(|g| g.2.starts_with(&turn(3))));
        assert!(!shown.iter().any(|g| g.2.starts_with(&turn(35))));
        assert!(
            h.local(|l| l.tsel.has_selection()),
            "the selection outlived its ends"
        );
        assert!(
            highlighted(&out, bg)
                .iter()
                .any(|t| t.starts_with(&turn(19))),
            "the turns between are highlighted"
        );

        // Back to the first end, then to the last: both are highlighted again.
        h.scroll_to(&turn(3), 60.0);
        let out = h.settle();
        assert!(
            highlighted(&out, bg)
                .iter()
                .any(|t| t.starts_with(&turn(3)))
        );
        h.scroll_to(&turn(35), -60.0);
        let out = h.settle();
        assert!(
            highlighted(&out, bg)
                .iter()
                .any(|t| t.starts_with(&turn(35)))
        );
        assert!(
            !highlighted(&out, bg)
                .iter()
                .any(|t| t.starts_with(&turn(36)))
        );

        let out = h.frame(vec![ctrl_c(true)]);
        let got = copied(&out);
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(parts(&got[0]).len(), 33);
        assert_eq!(parts(&got[0])[0], turn(3));
    }

    fn diff_harness(name: &str, mode: &str) -> Harness {
        let frames = [serde_json::json!([["add", "zdiff", "main", null, {
            "id": "zdiff", "k": "diff",
            "p": {"mode": mode, "text":
                "@@ -1,3 +1,3 @@\n keep one\n-old two\n+new two\n keep three\n"}
        }]])];
        let mut h = Harness::with_frames(name, &frames);
        h.wait_for("the diff arrives", |d| {
            d.surfaces().iter().any(|s| s.node("zdiff").is_some())
        });
        h.focus();
        h.settle();
        h
    }

    #[test]
    fn a_unified_diff_copies_its_plus_minus_and_space_markers() {
        let mut h = diff_harness("sel-udiff", "unified");
        select_all_from_the_menu(&mut h);
        let got = copied(&h.frame(vec![ctrl_c(true)]));
        assert_eq!(got.len(), 1, "{got:?}");
        assert!(
            got[0].ends_with("@@ -1,3 +1,3 @@\n keep one\n-old two\n+new two\n keep three"),
            "{:?}",
            got[0]
        );
    }

    #[test]
    fn a_split_diff_copies_the_side_the_selection_covers_without_markers() {
        let mut h = diff_harness("sel-sdiff", "split");
        let out = h.settle();
        let left_of = |text: &str| {
            galleys(&out)
                .into_iter()
                .filter(|g| g.2 == text)
                .min_by(|a, b| a.0.x.total_cmp(&b.0.x))
                .unwrap_or_else(|| panic!("{text:?} is painted"))
        };
        let (from, fsize, _) = left_of("keep one");
        let (to, tsize, _) = left_of("keep three");
        let press = from + vec2(1.0, fsize.y / 2.0);
        let release = to + vec2(tsize.x + 2.0, tsize.y / 2.0);
        h.frame(pointer(press, None));
        h.frame(pointer(press, Some(true)));
        h.frame(pointer(release, None));
        h.frame(pointer(release, Some(false)));
        let got = copied(&h.frame(vec![ctrl_c(true)]));
        assert_eq!(got, ["keep one\nold two\nkeep three"], "the old side only");
        // And the right side alone.
        let right_of = |text: &str| {
            galleys(&out)
                .into_iter()
                .filter(|g| g.2 == text)
                .max_by(|a, b| a.0.x.total_cmp(&b.0.x))
                .unwrap_or_else(|| panic!("{text:?} is painted"))
        };
        let (from, fsize, _) = right_of("keep one");
        let (to, tsize, _) = right_of("keep three");
        let press = from + vec2(1.0, fsize.y / 2.0);
        let release = to + vec2(tsize.x + 2.0, tsize.y / 2.0);
        h.frame(vec![ctrl_c(false)]);
        h.frame(pointer(press, None));
        h.frame(pointer(press, Some(true)));
        h.frame(pointer(release, None));
        h.frame(pointer(release, Some(false)));
        let got = copied(&h.frame(vec![ctrl_c(true)]));
        assert_eq!(got, ["keep one\nnew two\nkeep three"], "the new side only");
    }

    #[test]
    fn select_all_from_the_menu_copies_the_whole_conversation_laid_out_or_not() {
        let mut h = turns_harness("sel-all", 40, &[]);
        let out = h.settle();
        assert!(
            !galleys(&out).iter().any(|g| g.2.starts_with(&turn(5))),
            "turn 5 is far out of view"
        );
        select_all_from_the_menu(&mut h);
        let out = h.frame(vec![ctrl_c(true)]);
        let got = copied(&out);
        assert_eq!(got.len(), 1, "{got:?}");
        let mut from = 0;
        for i in 0..40 {
            let at = got[0][from..]
                .find(&turn(i))
                .unwrap_or_else(|| panic!("turn {i} is in the copy, in order"));
            from += at + turn(i).len();
        }
        assert!(got[0].ends_with(&turn(39)));
        assert!(
            !got[0].contains("Pair up live") && !got[0].contains("v18.15.0"),
            "the welcome card is not part of the conversation: {:?}",
            &got[0][..80.min(got[0].len())]
        );
        assert!(
            got[0].find(&turn(0)).is_some_and(|at| at > 0),
            "the recorded conversation comes first"
        );
        assert!(
            h.local(|l| l.tsel.has_selection()),
            "copying keeps the selection"
        );
    }

    #[test]
    fn an_endpoint_deleted_by_a_frame_clamps_to_what_followed_it() {
        let later = [serde_json::json!([["del", "t03"], ["del", "t35"]])];
        let mut h = turns_harness("sel-del", 40, &later);
        drag_turns(&mut h, 3, 35);
        h.release_later();
        h.wait_for("both ends are deleted", |d| {
            d.surfaces()
                .iter()
                .all(|s| s.node("t35").is_none() && s.node("t03").is_none())
        });
        h.frame(vec![]);
        h.frame(vec![]);
        assert!(
            h.local(|l| l.tsel.has_selection()),
            "the selection clamped, not dropped"
        );
        let out = h.frame(vec![ctrl_c(true)]);
        let got = copied(&out);
        assert_eq!(got.len(), 1, "{got:?}");
        let p = parts(&got[0]);
        assert_eq!(p.len(), 31, "turns 4..=34: {:?}", got[0]);
        assert_eq!(p[0], turn(4), "the start moved to what followed turn 3");
        assert_eq!(p[30], turn(34), "the end stops where turn 35 was");
        assert!(!got[0].contains("Turn 03") && !got[0].contains("Turn 35"));
        assert!(!got[0].contains("Turn 36"));
    }

    #[test]
    fn shift_click_extends_the_selection_to_the_clicked_text() {
        let mut h = turns_harness("sel-shift", 40, &[]);
        let out = h.settle();
        let line = |t: usize| {
            galleys(&out)
                .into_iter()
                .find(|g| g.2.starts_with(&turn(t)))
                .unwrap_or_else(|| panic!("turn {t} is in view"))
        };
        let (p37, s37, _) = line(37);
        let (p38, s38, _) = line(38);
        // Drag over the first half of turn 37.
        let a = p37 + vec2(1.0, s37.y / 2.0);
        let b = p37 + vec2(s37.x / 2.0, s37.y / 2.0);
        h.frame(pointer(a, None));
        h.frame(pointer(a, Some(true)));
        h.frame(pointer(b, None));
        h.frame(pointer(b, Some(false)));
        // Shift+click past the end of turn 38: the selection grows to it.
        let to = p38 + vec2(s38.x + 2.0, s38.y / 2.0);
        h.modifiers = Modifiers::SHIFT;
        h.frame(pointer(to, None));
        h.frame(pointer(to, Some(true)));
        h.frame(pointer(to, Some(false)));
        h.modifiers = Modifiers::NONE;
        let out = h.frame(vec![ctrl_c(true)]);
        let got = copied(&out);
        assert_eq!(got, [format!("{}\n\n{}", turn(37), turn(38))]);
    }

    #[test]
    fn a_plain_click_sets_the_anchor_for_a_later_shift_click() {
        let mut h = turns_harness("sel-caret", 40, &[]);
        let out = h.settle();
        let line = |t: usize| {
            galleys(&out)
                .into_iter()
                .find(|g| g.2.starts_with(&turn(t)))
                .unwrap_or_else(|| panic!("turn {t} is in view"))
        };
        let (p37, s37, _) = line(37);
        let (p38, s38, _) = line(38);
        let at = p37 + vec2(1.0, s37.y / 2.0);
        h.frame(pointer(at, None));
        h.frame(pointer(at, Some(true)));
        h.frame(pointer(at, Some(false)));
        assert!(
            !h.local(|l| l.tsel.has_selection()),
            "a click alone selects nothing"
        );
        let to = p38 + vec2(s38.x + 2.0, s38.y / 2.0);
        h.modifiers = Modifiers::SHIFT;
        h.frame(pointer(to, None));
        h.frame(pointer(to, Some(true)));
        h.frame(pointer(to, Some(false)));
        h.modifiers = Modifiers::NONE;
        let got = copied(&h.frame(vec![ctrl_c(true)]));
        assert_eq!(got, [format!("{}\n\n{}", turn(37), turn(38))]);
    }

    #[test]
    fn a_selection_never_paints_or_copies_the_composer_chrome() {
        let mut h = turns_harness("sel-chrome", 40, &[]);
        let out = h.settle();
        let bg = h.ctx.global_style().visuals.selection.bg_fill;
        let (p38, s38, _) = galleys(&out)
            .into_iter()
            .find(|g| g.2.starts_with(&turn(38)))
            .expect("turn 38 is in view");
        let (model, msize, _) = galleys(&out)
            .into_iter()
            .find(|g| g.2 == "Fake One")
            .expect("the composer shows the model label");
        // Drag from turn 38 down into the composer's model label.
        let a = p38 + vec2(1.0, s38.y / 2.0);
        let b = model + msize / 2.0;
        h.frame(pointer(a, None));
        h.frame(pointer(a, Some(true)));
        h.frame(pointer(b, None));
        h.frame(pointer(b, Some(false)));
        let out = h.settle();
        assert!(h.local(|l| l.tsel.has_selection()));
        assert!(
            !highlighted(&out, bg).iter().any(|t| t.contains("Fake One")),
            "the model label is not painted selected"
        );
        let got = copied(&h.frame(vec![ctrl_c(true)]));
        assert_eq!(got.len(), 1, "{got:?}");
        assert!(!got[0].contains("Fake One"), "{:?}", got[0]);
        assert!(got[0].starts_with(&turn(38)));
    }

    #[test]
    fn dragging_below_the_last_row_of_a_split_column_stays_in_that_column() {
        let mut h = diff_harness("sel-lane", "split");
        let out = h.settle();
        let at = |text: &str, right: bool| {
            let all = galleys(&out).into_iter().filter(|g| g.2 == text);
            if right {
                all.max_by(|a, b| a.0.x.total_cmp(&b.0.x))
            } else {
                all.min_by(|a, b| a.0.x.total_cmp(&b.0.x))
            }
            .unwrap_or_else(|| panic!("{text:?} is painted"))
        };
        let (from, fsize, _) = at("keep one", false);
        let (last, lsize, _) = at("keep three", false);
        let (right, _, _) = at("keep three", true);
        let press = from + vec2(1.0, fsize.y / 2.0);
        // Just below the last row, at the right pane's text column: closer to it than to the
        // left column's (short) text.
        let release = pos2(right.x - 2.0, last.y + lsize.y + 4.0);
        h.frame(pointer(press, None));
        h.frame(pointer(press, Some(true)));
        h.frame(pointer(release, None));
        h.frame(pointer(release, Some(false)));
        let got = copied(&h.frame(vec![ctrl_c(true)]));
        assert_eq!(
            got,
            ["keep one\nold two\nkeep three"],
            "the right side stays out"
        );
    }

    #[test]
    fn a_double_click_selects_a_word_and_a_triple_click_the_line() {
        let mut h = turns_harness("sel-multi", 40, &[]);
        let out = h.settle();
        let (pos, size, _) = galleys(&out)
            .into_iter()
            .find(|g| g.2.starts_with(&turn(38)))
            .expect("turn 38 is in view");
        let at = pos + vec2(6.0, size.y / 2.0);
        let press = |h: &mut Harness, pressed| {
            h.frame(pointer(at, Some(pressed)));
        };
        h.frame(pointer(at, None));
        press(&mut h, true);
        press(&mut h, false);
        press(&mut h, true);
        let got = copied(&h.frame(vec![ctrl_c(true)]));
        assert_eq!(
            got,
            ["Turn"],
            "the second press of a double click takes the word"
        );
        h.frame(vec![ctrl_c(false)]);
        press(&mut h, false);
        // A new series of presses, the third takes the line.
        for _ in 0..12 {
            h.frame(vec![]);
        }
        for pressed in [true, false, true, false, true] {
            press(&mut h, pressed);
        }
        let got = copied(&h.frame(vec![ctrl_c(true)]));
        assert_eq!(got, [turn(38)], "the third press takes the line");
    }

    #[test]
    fn clicking_a_link_or_a_fold_toggle_starts_no_selection() {
        let frames = [serde_json::json!([
            ["add", "lk", "main", null,
             {"id": "lk", "k": "md", "p": {"text": "[click me](https://example.com/click)"}}],
            ["add", "sec", "main", null,
             {"id": "sec", "k": "section", "p": {"head": "Fold me", "collapsible": true}}],
            ["add", "body", "sec", null,
             {"id": "body", "k": "md", "p": {"text": "Body of the fold"}}],
        ])];
        let mut h = Harness::with_frames("sel-click", &frames);
        h.wait_for("the nodes arrive", |d| {
            d.surfaces().iter().any(|s| s.node("body").is_some())
        });
        h.focus();
        let out = h.settle();
        let center = |out: &egui::FullOutput, what: &str| {
            let (pos, size, _) = galleys(out)
                .into_iter()
                .find(|g| g.2.starts_with(what))
                .unwrap_or_else(|| panic!("{what:?} is painted"));
            pos + size / 2.0
        };
        let click = |h: &mut Harness, at: Pos2| {
            h.frame(pointer(at, None));
            h.frame(pointer(at, Some(true)));
            h.frame(pointer(at, Some(false)));
        };

        let at = center(&out, "click me");
        click(&mut h, at);
        assert_eq!(h.opened, ["https://example.com/click"], "the link opened");
        assert!(
            !h.local(|l| l.tsel.has_selection()),
            "a link click selects nothing"
        );

        assert!(galleys(&out).iter().any(|g| g.2 == "Body of the fold"));
        let at = center(&out, "Fold me");
        click(&mut h, at);
        let out = h.settle();
        assert!(
            !galleys(&out).iter().any(|g| g.2 == "Body of the fold"),
            "the click folded the section"
        );
        assert!(
            !h.local(|l| l.tsel.has_selection()),
            "a fold click selects nothing"
        );
    }

    #[test]
    fn what_is_copied_is_the_text_that_is_painted() {
        let frames = [serde_json::json!([
            ["add", "zmd", "main", null, {"id": "zmd", "k": "md", "p": {"text":
                "Some *emphasis*, **strong**, `code span` and a [link](https://example.com/x).\n\n\
                 - first item\n- second **item**\n\n1. one\n2. two\n\n\
                 ```rust\nfn main() {\n    println!(\"hi\");\n}\n```\n"}}],
            ["add", "zcode", "main", null, {"id": "zcode", "k": "code", "p":
                {"text": "let x = 1;\nlet y = 2;", "lang": "rust"}}],
            ["add", "zansi", "main", null, {"id": "zansi", "k": "ansi", "p":
                {"text": "\u{1b}[31mred\u{1b}[0m plain\nsecond line"}}],
        ])];
        let mut h = Harness::with_frames("sel-drift", &frames);
        h.wait_for("the nodes arrive", |d| {
            d.surfaces().iter().any(|s| s.node("zansi").is_some())
        });
        h.focus();
        let out = h.settle();
        // What each renderer paints, line by line.
        let painted = [
            "Some emphasis, strong, code span and a link.",
            "first item",
            "second item",
            "one",
            "two",
            "fn main() {\n    println!(\"hi\");\n}",
            "let x = 1;",
            "let y = 2;",
            "red plain\nsecond line",
        ];
        for want in painted {
            assert!(
                galleys(&out).iter().any(|g| g.2.trim_end() == want),
                "{want:?} is painted: {:?}",
                galleys(&out).iter().map(|g| &g.2).collect::<Vec<_>>()
            );
        }
        select_all_from_the_menu(&mut h);
        let out = h.frame(vec![ctrl_c(true)]);
        let got = copied(&out);
        assert_eq!(got.len(), 1, "{got:?}");
        let mut from = 0;
        for want in painted {
            let at = got[0][from..]
                .find(want)
                .unwrap_or_else(|| panic!("{want:?} is copied in order: {:?}", got[0]));
            from += at + want.len();
        }
        assert!(
            got[0].contains("• first item\n• second item"),
            "{:?}",
            got[0]
        );
        assert!(got[0].contains("1. one\n2. two"), "{:?}", got[0]);
    }

    // ---- redirects -------------------------------------------------------------------------

    /// omp's `hello` (the recordings start after it): edit-capable, like 18.15.0 and later.
    fn hello_wire() -> Vec<u8> {
        let hello = serde_json::json!({
            "q": "hello", "v": [1], "app": "omp", "ver": "18.15.0",
            "features": ["edit", "undo", "send"],
        });
        deck_tsp::stream::encode_message(
            deck_tsp::stream::Verb::Query,
            &[],
            &serde_json::to_vec(&hello).expect("hello JSON"),
        )
    }

    fn enter(pressed: bool, modifiers: Modifiers) -> Event {
        Event::Key {
            key: Key::Enter,
            physical_key: Some(Key::Enter),
            pressed,
            repeat: false,
            modifiers,
        }
    }

    /// A plain Enter, press and release in one frame.
    fn submit() -> Vec<Event> {
        vec![enter(true, Modifiers::NONE), enter(false, Modifiers::NONE)]
    }

    /// omp's next frame: the composer holds `text` and no menu is open.
    fn composer_text(text: &str) -> serde_json::Value {
        serde_json::json!([
            ["set", "j.line/input", {"text": text, "cursor": text.chars().count()}],
            ["del", "j.^complete"]
        ])
    }

    /// Types `z` and waits for it to reach omp: everything sent before it is in the child's
    /// input by then. Returns the `edit`s and the plain input.
    fn barrier(h: &mut Harness) -> (Vec<serde_json::Value>, String) {
        h.frame(vec![
            Event::Key {
                key: Key::Z,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            },
            Event::Text("z".into()),
        ]);
        let typed = h.typed(b"z");
        (edits(&typed), plain_input(&typed))
    }

    fn ready(name: &str, case: &str, frames: &[serde_json::Value]) -> Harness {
        let mut h = Harness::redirect_case(name, case, frames);
        h.focus();
        h.settle();
        h
    }

    /// What a plain Enter does to the case's composer: the redirects it reports and what reaches omp.
    fn press_enter(h: &mut Harness) -> (Vec<serde_json::Value>, String) {
        h.redirects.clear();
        h.frame(submit());
        barrier(h)
    }

    #[test]
    fn a_typed_redirecting_command_opens_the_ompdeck_screen_and_omp_never_sees_it() {
        let cases = [
            (
                "typed-settings",
                "/settings",
                Redirect::OmpSettings { page: None },
            ),
            // Enter takes what the slash menu has selected, not what is typed.
            ("typed-set", "/set", Redirect::OmpSettings { page: None }),
            ("typed-switch", "/switch", Redirect::ModelPicker),
            ("typed-usage", "/usage", Redirect::Usage { reset: false }),
            (
                "typed-resume",
                "/resume",
                Redirect::Resume { foreign: None },
            ),
            ("typed-tree", "/tree", Redirect::Tree),
            // omp's menu of `/advisor`'s arguments is open with `configure` selected.
            (
                "typed-advisor",
                "/advisor configure",
                Redirect::OmpSettings {
                    page: Some("advisor".into()),
                },
            ),
        ];
        for (case, text, want) in cases {
            let mut h = ready(&format!("rd-{case}"), case, &[]);
            let (edits, plain) = press_enter(&mut h);
            assert_eq!(h.redirects, [want], "{case}");
            // The composer is cleared by exactly one edit (typing the barrier is no edit).
            assert_eq!(edits.len(), 1, "{case}: {edits:?}");
            assert_eq!(
                (
                    edits[0]["from"].as_u64(),
                    edits[0]["to"].as_u64(),
                    edits[0]["text"].as_str()
                ),
                (Some(0), Some(text.len() as u64), Some("")),
                "{case}"
            );
            assert!(
                !plain.contains('\r'),
                "{case}: omp got the Enter: {plain:?}"
            );
            // The release that comes in a later frame is not omp's either.
            h.frame(vec![]);
            assert!(!plain_input(&h.typed(b"z")).contains('\r'), "{case}");
        }
    }

    #[test]
    fn arguments_that_make_omp_act_directly_pass_through_and_the_rest_resolves_by_its_argument() {
        let usage = |reset| Some(Redirect::Usage { reset });
        let advisor = || {
            Some(Redirect::OmpSettings {
                page: Some("advisor".into()),
            })
        };
        let cases = [
            ("/usage show", usage(false)),
            ("/usage reset", usage(true)),
            (
                "/resume @claude",
                Some(Redirect::Resume {
                    foreign: Some(deck_core::omp::ForeignSource::Claude),
                }),
            ),
            (
                "/resume @codex",
                Some(Redirect::Resume {
                    foreign: Some(deck_core::omp::ForeignSource::Codex),
                }),
            ),
            ("/usage reset fake/x", None),
            ("/resume 01a1712d", None),
            ("/switch fake/fake-1", None),
            ("/model", None),
            ("hello /tree", None),
            ("/advisor configure", advisor()),
            ("/advisor on", None),
            ("/advisor configure now", None),
            ("/hub", Some(Redirect::AgentHub { activity: true })),
            ("/hub now", None),
            ("/agents", None),
            ("/jobs", None),
            ("/login", Some(Redirect::Login { provider: None })),
            (
                "/login anthropic",
                Some(Redirect::Login {
                    provider: Some("anthropic".into()),
                }),
            ),
            ("/logout", Some(Redirect::Logout)),
            ("/logout vllm", None),
        ];
        for (i, (text, want)) in cases.into_iter().enumerate() {
            let mut h = ready(&format!("rd-arg{i}"), "typed-usage", &[composer_text(text)]);
            let (edits, plain) = press_enter(&mut h);
            assert_eq!(
                h.redirects,
                want.clone().into_iter().collect::<Vec<_>>(),
                "{text}"
            );
            assert_eq!(plain.contains('\r'), want.is_none(), "{text}: {plain:?}");
            // Redirected: the composer is cleared by one edit. Not: omp's composer is untouched.
            assert_eq!(
                edits.len(),
                usize::from(want.is_some()),
                "{text}: {edits:?}"
            );
        }
    }

    #[test]
    fn enter_in_a_menu_of_arguments_and_shift_enter_are_omps() {
        // `/switch ` with its model menu open: Enter picks the selected model.
        let mut h = ready("rd-args-menu", "typed-switch-args", &[]);
        let (_, plain) = press_enter(&mut h);
        assert!(h.redirects.is_empty() && plain.contains('\r'), "{plain:?}");

        let mut h = ready("rd-shift", "typed-settings", &[]);
        h.modifiers = Modifiers::SHIFT;
        h.frame(vec![
            enter(true, Modifiers::SHIFT),
            enter(false, Modifiers::SHIFT),
        ]);
        h.modifiers = Modifiers::NONE;
        let (_, plain) = barrier(&mut h);
        assert!(h.redirects.is_empty() && plain.contains('\r'), "{plain:?}");
    }

    #[test]
    fn typing_is_applied_at_omps_caret_so_only_an_append_at_the_end_resolves_a_command() {
        // omp's composer holds `/setting`; the frame types `s` and submits.
        let at = |cursor: usize, anchor: Option<usize>| {
            let mut props = serde_json::json!({"text": "/setting", "cursor": cursor});
            if let Some(anchor) = anchor {
                props["anchor"] = anchor.into();
            }
            serde_json::json!([["set", "j.line/input", props], ["del", "j.^complete"]])
        };
        let key_s = |pressed| Event::Key {
            key: Key::S,
            physical_key: Some(Key::S),
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        // (caret, anchor, whether the typed `s` extends the text to `/settings`)
        let cases = [
            (8, None, true),
            (8, Some(8), true),
            (0, None, false),
            (4, None, false),
            (8, Some(3), false),
            (3, Some(8), false),
        ];
        for (i, (cursor, anchor, redirects)) in cases.into_iter().enumerate() {
            let mut h = ready(
                &format!("rd-caret{i}"),
                "typed-settings",
                &[at(cursor, anchor)],
            );
            h.frame(vec![
                key_s(true),
                Event::Text("s".into()),
                key_s(false),
                enter(true, Modifiers::NONE),
                enter(false, Modifiers::NONE),
            ]);
            let want: Vec<Redirect> = redirects
                .then_some(Redirect::OmpSettings { page: None })
                .into_iter()
                .collect();
            assert_eq!(h.redirects, want, "caret {cursor}, anchor {anchor:?}");
            let (_, plain) = barrier(&mut h);
            assert_eq!(
                plain.contains("s\r"),
                !redirects,
                "caret {cursor}, anchor {anchor:?}: omp's input {plain:?}"
            );
        }
    }

    #[test]
    fn a_command_typed_and_submitted_in_one_frame_never_reaches_omp() {
        let mut h = ready("rd-fast", "idle", &[]);
        h.frame(vec![
            Event::Text("/usage".into()),
            enter(true, Modifiers::NONE),
            enter(false, Modifiers::NONE),
        ]);
        assert_eq!(h.redirects, [Redirect::Usage { reset: false }]);
        let (edits, plain) = barrier(&mut h);
        assert!(
            edits.is_empty(),
            "omp's composer was empty: nothing to clear"
        );
        assert_eq!(plain, "z", "neither the text nor the Enter reached omp");
    }

    #[test]
    fn an_omp_screen_opened_any_other_way_is_redirected_closed_and_never_drawn() {
        let page = Redirect::OmpSettings {
            page: Some("appearance".into()),
        };
        // (case, redirect, a text omp's own screen paints and the redirect must not show)
        let cases = [
            ("alt-p", Redirect::ModelPicker, Some("Switch model")),
            ("settings-page", page, Some("omp settings")),
            (
                "usage-overlay",
                Redirect::Usage { reset: false },
                Some("Usage"),
            ),
            ("resume-picker", Redirect::Resume { foreign: None }, None),
            ("tree-picker", Redirect::Tree, Some("Session tree")),
        ];
        for (case, want, title) in cases {
            let mut h = Harness::redirect_case(&format!("rd-caught-{case}"), case, &[]);
            h.focus();
            let out = h.settle();
            assert_eq!(h.redirects, [want], "{case}");
            if let Some(title) = title {
                assert!(text_at(&out, title).is_empty(), "{case}: {title} was drawn");
            }
            assert!(
                escapes(&mut h, 1) >= 1,
                "{case}: omp was not asked to close it"
            );
            // omp still shows it a frame later: still not drawn, not redirected again.
            for _ in 0..3 {
                let out = h.frame(vec![]);
                if let Some(title) = title {
                    assert!(text_at(&out, title).is_empty(), "{case}");
                }
            }
            assert_eq!(h.redirects.len(), 1, "{case}: redirected again");
        }
    }

    #[test]
    fn omps_advisor_editor_and_its_installed_tab_land_on_ompdecks_pages() {
        let advisor = Redirect::OmpSettings {
            page: Some("advisor".into()),
        };
        // Opened by anything but the typed command (a menu click, an omp action).
        let mut h = Harness::redirect_case("rd-advisor-page", "advisor-page", &[]);
        h.focus();
        let out = h.settle();
        assert_eq!(h.redirects, [advisor]);
        assert!(
            text_at(&out, "Back to chat").is_empty(),
            "the page is not drawn"
        );
        assert!(escapes(&mut h, 1) >= 1, "omp was asked to close it");
        h.frame(vec![]);
        assert_eq!(h.redirects.len(), 1, "redirected again");

        // omp's settings sheet on its Installed tab: OmpDeck's page of that id.
        let tab = serde_json::json!([["set", "13", {"page": "plugins"}]]);
        let mut h = Harness::redirect_case_on("rd-installed", "settings-page", "s:2", &[tab]);
        h.focus();
        h.settle();
        let plugins = Redirect::OmpSettings {
            page: Some("plugins".into()),
        };
        assert_eq!(h.redirects, [plugins]);
    }

    #[test]
    fn omps_own_model_hub_and_other_overlays_stay_omps() {
        let mut h = ready("rd-hub", "alt-m", &[]);
        h.frame(vec![]);
        assert!(
            h.redirects.is_empty(),
            "the Alt+M hub is not the Alt+P picker"
        );

        let jobs: serde_json::Value =
            serde_json::from_str(include_str!("jobs-overlay.json")).expect("jobs fixture");
        let mut h = ready("rd-jobs", "idle", &[jobs]);
        let out = h.settle();
        assert!(h.redirects.is_empty(), "/jobs is omp's own overlay");
        assert!(!text_at(&out, "Background jobs").is_empty());
    }

    /// The ops that add omp 18.17.0's recorded picker `name` to the session's layer.
    fn hub_picker(name: &str) -> serde_json::Value {
        let fixtures: serde_json::Value =
            serde_json::from_str(include_str!("hub-fixtures.json")).expect("hub fixtures");
        fixtures[name].clone()
    }

    #[test]
    fn the_agents_hub_is_caught_on_either_tab_while_omps_agent_definitions_sheet_is_not() {
        // (recorded picker, redirect, a text it paints when shown)
        let cases = [
            (
                "agents-tab",
                Some(Redirect::AgentHub { activity: false }),
                "Filter agents…",
            ),
            (
                "activity-tab",
                Some(Redirect::AgentHub { activity: true }),
                "Search activity…",
            ),
            ("slash-agents", None, "Search agents…"),
        ];
        for (name, want, painted) in cases {
            let mut h =
                Harness::redirect_case(&format!("rd-hub-{name}"), "idle", &[hub_picker(name)]);
            h.focus();
            let out = h.settle();
            assert_eq!(
                h.redirects,
                want.clone().into_iter().collect::<Vec<_>>(),
                "{name}"
            );
            if want.is_some() {
                assert!(
                    text_at(&out, painted).is_empty(),
                    "{name}: the hub was drawn"
                );
                assert!(
                    escapes(&mut h, 1) >= 1,
                    "{name}: omp was not asked to close it"
                );
                h.frame(vec![]);
                assert_eq!(h.redirects.len(), 1, "{name}: redirected again");
            } else {
                assert!(
                    !text_at(&out, painted).is_empty(),
                    "{name}: omp's sheet is omp's"
                );
            }
        }
    }

    #[test]
    fn omps_login_and_logout_pickers_are_caught_before_they_are_drawn() {
        let fixtures: serde_json::Value =
            serde_json::from_str(include_str!("login-fixtures.json")).expect("login fixtures");
        for (name, want, painted) in [
            (
                "login-picker",
                Redirect::Login { provider: None },
                "Pick a provider",
            ),
            (
                "logout-picker",
                Redirect::Logout,
                "Remove stored credentials",
            ),
        ] {
            let mut h = Harness::redirect_case(
                &format!("rd-{name}"),
                "idle",
                std::slice::from_ref(&fixtures[name]),
            );
            h.focus();
            let out = h.settle();
            assert_eq!(h.redirects, [want], "{name}");
            assert!(
                text_at(&out, painted).is_empty(),
                "{name}: omp's picker was drawn"
            );
            assert!(
                escapes(&mut h, 1) >= 1,
                "{name}: omp was not asked to close it"
            );
            h.frame(vec![]);
            assert_eq!(h.redirects.len(), 1, "{name}: redirected again");
        }
    }

    #[test]
    fn the_huds_agents_segment_opens_ompdecks_dashboard_instead_of_omps_hub() {
        let fixtures: serde_json::Value =
            serde_json::from_str(include_str!("hub-fixtures.json")).expect("hub fixtures");
        let segment = &fixtures["hud-agents-segment"];
        let mut m = snap::tests::fixture_mirror(usize::MAX);
        snap::tests::feed_frame(
            &mut m,
            &serde_json::json!([["add", segment["id"], "dock", null, segment]]),
        );
        let mut s = snap::Snap::default();
        snap::tests::sync_doc(&mut s, &m);
        let node = s.get(segment["id"].as_str().expect("id")).expect("segment");
        let mut loc = ctx::Local::default();
        let ink = style::test_ink();
        let cx = ctx::Cx::new(&s, &ink, &mut loc, Instant::now(), true, true);
        cx.click(node, node.click().expect("the segment's click action"));
        let (out, _) = cx.into_out();
        assert_eq!(out.redirect, Some(Redirect::AgentHub { activity: false }));
        assert!(out.events.is_empty(), "omp never hears of the click");
    }

    #[test]
    fn the_composers_model_and_cost_facts_open_ompdecks_own() {
        let frames = [serde_json::json!([["set", "j.bar/usage", {"text": "$0.42"}]])];
        let mut h = Harness::redirect_case("rd-facts", "idle", &frames);
        h.hide_duplicates = false;
        let out = h.settle();
        for (text, want) in [
            ("$0.42", Redirect::Usage { reset: false }),
            ("Fake One", Redirect::ModelPicker),
        ] {
            h.redirects.clear();
            let at = centre_of(&out, text).unwrap_or_else(|| panic!("{text} is painted"));
            click_at(&mut h, at);
            assert_eq!(h.redirects, [want], "{text}");
        }
    }

    #[test]
    fn jobs_sheet_enriches_only_matching_task_jobs_and_their_facts() {
        let jobs: serde_json::Value = serde_json::from_str(include_str!("jobs-overlay-task.json"))
            .expect("task jobs fixture");
        for matched in [true, false] {
            let mut h = Harness::redirect_case(
                if matched {
                    "jobs-task-known"
                } else {
                    "jobs-task-unknown"
                },
                "idle",
                std::slice::from_ref(&jobs),
            );
            h.agents = vec![
                AgentMeta {
                    id: if matched { "Probe" } else { "Other" }.into(),
                    model: Some("test/task-model".into()),
                    thinking: Some("xhigh".into()),
                    ..AgentMeta::default()
                },
                // Even an exact registry-id hit must not enrich a bash job.
                AgentMeta {
                    id: "Bash".into(),
                    model: Some("test/bash-must-not-appear".into()),
                    thinking: Some("minimal".into()),
                    ..AgentMeta::default()
                },
            ];
            let out = h.settle();
            assert!(h.redirects.is_empty(), "/jobs remains omp's overlay");
            assert!(!text_at(&out, "Background jobs").is_empty());
            assert_eq!(
                text_at(&out, "test/task-model").len(),
                if matched { 2 } else { 0 }
            );
            assert_eq!(text_at(&out, "xhigh").len(), if matched { 2 } else { 0 });
            assert_eq!(!text_at(&out, "Model").is_empty(), matched);
            assert_eq!(!text_at(&out, "Thinking").is_empty(), matched);
            assert!(text_at(&out, "test/bash-must-not-appear").is_empty());
            assert!(text_at(&out, "min").is_empty());
        }
    }

    fn focus_row_ops(nested: bool) -> serde_json::Value {
        // The focus subtree recorded from omp 18.17; add the ancestor case to the
        // single-level recording using the same text/action shape omp declares.
        let mut row: serde_json::Value =
            serde_json::from_str(include_str!("focus-fixtures.json")).expect("focus fixture");
        if nested {
            row["c"].as_array_mut().expect("focus children").insert(
                2,
                serde_json::json!({
                    "id": "3.focus/crumb", "k": "text",
                    "p": {"role": "omp.composer.crumb", "text": "Parent",
                          "actions": {"click": "focus:Parent"}}
                }),
            );
        }
        serde_json::json!([["add", "3.focus", "dock", null, row]])
    }

    fn action_events(typed: &[u8]) -> Vec<serde_json::Value> {
        String::from_utf8_lossy(typed)
            .split("\u{1b}_tsp;e")
            .skip(1)
            .filter_map(|chunk| {
                let body = chunk.split("\u{1b}\\").next()?;
                serde_json::from_str::<serde_json::Value>(&body[body.find('{')?..]).ok()
            })
            .filter(|event| event["ev"] == "action")
            .collect()
    }

    #[test]
    fn focus_chip_keeps_the_composer_live_and_routes_exit_and_ancestor_clicks() {
        let mut h = ready("focus-chip", "idle", &[focus_row_ops(true)]);
        let out = h.settle();
        for label in ["Viewing", "Probe", "Parent", "main"] {
            assert!(centre_of(&out, label).is_some(), "{label} is drawn");
        }
        click_at(&mut h, centre_of(&out, "main").expect("exit"));
        let out = h.settle();
        click_at(&mut h, centre_of(&out, "Parent").expect("ancestor"));
        // A normal edit still addresses the editor, not either focus-row node.
        h.frame(vec![Event::Text("focus-chip-input".into())]);
        let typed = h.typed(b"focus-chip-input");
        assert_eq!(
            action_events(&typed),
            [
                serde_json::json!({"ev": "action", "sf": "s:1",
                                  "id": "3.focus/exit", "act": "focus:Main"}),
                serde_json::json!({"ev": "action", "sf": "s:1",
                                  "id": "3.focus/crumb", "act": "focus:Parent"}),
            ]
        );
        let to_editor = edits(&typed)
            .iter()
            .any(|event| event["text"] == "focus-chip-input" && event["id"] != "3.focus");
        assert!(
            to_editor || plain_input(&typed).contains("focus-chip-input"),
            "the focus chip leaves the composer addressable"
        );
    }

    #[test]
    fn focus_agent_completes_a_request_and_leaves_idle_frames_and_current_agent_alone() {
        for (name, rows, agent, expected) in [
            ("focus-send", vec![], Some("Agent"), Some("focus:Agent")),
            (
                "focus-viewed",
                vec![focus_row_ops(false)],
                Some("Probe"),
                None,
            ),
            ("focus-none", vec![], None, None),
        ] {
            let mut h = ready(name, "idle", &rows);
            let (_, outcome) = h.frame_focus(vec![], agent);
            assert_eq!(outcome, agent.map(|_| FocusOutcome::Done));
            // The caller clears its pending request after Done: subsequent frames
            // must not repeat the action.
            let (_, outcome) = h.frame_focus(vec![], None);
            assert_eq!(outcome, None);
            barrier(&mut h);
            let actions = action_events(&std::fs::read(h.dir.join("typed")).expect("typed"));
            let want: Vec<_> = expected
                .map(|act| {
                    serde_json::json!({"ev": "action", "sf": "s:1",
                                      "id": "j.line/input", "act": act})
                })
                .into_iter()
                .collect();
            assert_eq!(actions, want, "{name}");
        }
    }

    #[test]
    fn focus_agent_waits_while_omps_fullscreen_page_is_open() {
        let mut h = Harness::with_later_wire("focus-page", &git_page_wire(false));
        h.focus();
        h.settle();
        h.release_later();
        let out = show_until(&mut h, "Stage file");
        assert!(centre_of(&out, "Stage file").is_some(), "page arrived");
        let (_, outcome) = h.frame_focus(vec![], Some("Agent"));
        assert_eq!(outcome, None);
        // An operable page button is a transport barrier after the focus request.
        click_at(&mut h, centre_of(&out, "Stage file").expect("page button"));
        let typed = h.typed(b"stage-file");
        assert_eq!(
            action_events(&typed),
            [serde_json::json!({"ev": "action", "sf": "s:2",
                               "id": "r.main/bar/1/stage-file", "act": "stage-file"})]
        );
    }

    /// Completed HTML-form ask, captured from omp's native renderer.
    fn ask_answer_ops() -> serde_json::Value {
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("ask-answer.json")).expect("answer fixture");
        let mut ops: Vec<serde_json::Value> =
            ["1", "n", "o", "q", "s", "u", "v", "x", "z", "10", "11"]
                .into_iter()
                .map(|id| serde_json::json!(["del", id]))
                .collect();
        let node = &fixture["node"];
        ops.push(serde_json::json!(["add", node["id"], "main", null, node]));
        ops.push(serde_json::json!(["add", "after-answer", "main", null, {
            "id": "after-answer", "k": "md",
            "p": {"role": "omp.assistant", "text":
                "The selected answer is recorded. This following reply must remain visible in full."}
        }]));
        serde_json::Value::Array(ops)
    }

    /// Whether `shape` paints a galley `want`; asserts each such galley lies inside `clip`.
    fn fully_visible(shape: &Shape, clip: Rect, want: &str) -> bool {
        match shape {
            Shape::Text(t) if t.galley.text() == want => {
                let bounds = Rect::from_min_size(t.pos, t.galley.size());
                assert!(
                    clip.expand(0.5).contains_rect(bounds),
                    "{want:?} is clipped: {bounds:?} outside {clip:?}"
                );
                true
            }
            Shape::Vec(v) => {
                let mut found = false;
                for s in v {
                    found |= fully_visible(s, clip, want);
                }
                found
            }
            _ => false,
        }
    }

    #[test]
    fn a_completed_ask_answer_and_the_following_reply_are_not_clipped() {
        for width in [900.0, 360.0] {
            let mut h = Harness::with_frames(&format!("ask-answer-{width}"), &[ask_answer_ops()]);
            h.width = width;
            show_until(
                &mut h,
                "Yes — create the Firebase project and configure FCM",
            );
            let out = h.settle();
            for text in [
                "May I create the project and accept these terms on your behalf?",
                "Yes — create the Firebase project and configure FCM",
                "The selected answer is recorded. This following reply must remain visible in full.",
            ] {
                let mut painted = false;
                for s in &out.shapes {
                    painted |= fully_visible(&s.shape, s.clip_rect, text);
                }
                assert!(painted, "{text:?} was not painted at width {width}");
            }
        }
    }

    /// The dock showing case `case` of `ask-form.json`: omp 18.18.6's `ask` form, recorded.
    fn ask_form(name: &str, case: &str) -> Harness {
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("ask-form.json")).expect("ask form fixture");
        let case = &fixture["cases"][case];
        let node = &case["node"];
        // The recorded focus, none included: the session's composer had it before the ask.
        let ops = vec![
            serde_json::json!(["add", node["id"], "dock", null, node]),
            serde_json::json!(["focus", case["focus"]]),
        ];
        Harness::with_frames(name, &[serde_json::Value::Array(ops)])
    }

    /// Since omp 18.18 an ask is an HTML form: the shown tab sits in one `omp.ask.options` list
    /// as a column of sections and fields, each choice field with its own option list. The list
    /// drew every child as a row label, so the whole form was one blank row: no options at all.
    #[test]
    fn every_answer_and_the_context_of_an_ask_form_are_painted_and_a_click_picks_one() {
        let mut h = ask_form("ask-form-radio", "initial");
        let pg = "Postgres: shared across instances, needs ops";
        let out = show_until(&mut h, pg);
        let painted: Vec<String> = galleys(&out).into_iter().map(|g| g.2).collect();
        for want in [
            "Pick the storage setup for the service. Context below.",
            "ENGINE",
            "a server",
            "DATABASE_URL=sqlite://data.db",
            "• Backups nightly",
            "Database",
            "SQLite: one file, no new service, simplest operations by far for a single box deployment",
            pg,
            "MySQL (not supported)",
            "Other…",
            "Cancel",
            "Next",
        ] {
            assert!(painted.iter().any(|p| p == want), "{want:?} in {painted:?}");
        }
        // A disabled answer is not offered: only the Postgres click reaches omp.
        click_at(
            &mut h,
            centre_of(&out, "MySQL (not supported)").expect("MySQL row"),
        );
        click_at(&mut h, centre_of(&out, pg).expect("Postgres row"));
        let picked = sent(&h.typed(b"f0/o1"), "select");
        assert_eq!(
            picked,
            [
                serde_json::json!({"ev": "select", "sf": "s:1", "id": "qv.body0/0/s1/0/f0",
                "item": "qv.body0/0/s1/0/f0/o1"})
            ]
        );
    }

    /// omp toggles a checkbox on `select` only; the focused row is the list's `selected`, which
    /// for other lists turns a click into `activate` (unchecking Go did nothing).
    #[test]
    fn clicking_the_focused_checkbox_of_an_ask_form_toggles_it() {
        let mut h = ask_form("ask-form-check", "check_go");
        let out = show_until(&mut h, "Go");
        click_at(&mut h, centre_of(&out, "Go").expect("Go row"));
        let typed = h.typed(b"f1/o1");
        assert_eq!(
            sent(&typed, "select"),
            [
                serde_json::json!({"ev": "select", "sf": "s:1", "id": "qv.body1/0/s2/0/f1",
                "item": "qv.body1/0/s2/0/f1/o1"})
            ]
        );
        assert!(sent(&typed, "activate").is_empty());
    }

    /// The live field is omp's `input` (its text shows); another field is a well whose click
    /// asks omp to focus it.
    #[test]
    fn an_ask_forms_text_fields_show_their_values_and_a_click_moves_omps_focus() {
        let mut h = ask_form("ask-form-text", "name_typed");
        let out = show_until(&mut h, "svc");
        for want in ["Pool size", "4", "Anything else", "Submit"] {
            assert!(centre_of(&out, want).is_some(), "{want:?} is painted");
        }
        click_at(&mut h, centre_of(&out, "4").expect("pool size well"));
        assert_eq!(
            sent(&h.typed(b"edit:3"), "action"),
            [
                serde_json::json!({"ev": "action", "sf": "s:1", "id": "qv.body2/0/s3/1/1",
                "act": "edit:3"})
            ]
        );
    }

    /// The question tabs carry `actions.click: select`; a click on one must reach omp as a
    /// `select` of that tab, not of the whole strip (omp ignores that: tabs never switched).
    #[test]
    fn clicking_an_ask_forms_question_tab_selects_that_tab() {
        let mut h = ask_form("ask-form-tabs", "initial");
        let out = show_until(&mut h, "Review");
        click_at(&mut h, centre_of(&out, "Review").expect("Review tab"));
        assert_eq!(
            sent(&h.typed(b"review"), "select"),
            [
                serde_json::json!({"ev": "select", "sf": "s:1", "id": "qv.head/tabs",
                "item": "review"})
            ]
        );
    }

    /// A table column is as wide as its widest cell when the row fits: egui's grid kept a
    /// column as narrow as its head, so the ask form's "SQLite" broke into "SQLit / e".
    #[test]
    fn a_table_cell_wider_than_its_head_stays_on_one_line() {
        let mut h = ask_form("ask-form-table", "initial");
        show_until(&mut h, "a server");
        let out = h.settle();
        let at = |text: &str| {
            galleys(&out)
                .into_iter()
                .find(|g| g.2 == text)
                .unwrap_or_else(|| panic!("{text} is painted"))
        };
        let (head, sqlite, none) = (at("ENGINE"), at("SQLite"), at("none"));
        assert!(sqlite.1.x > head.1.x, "the cell is wider than its head");
        assert_eq!(sqlite.1.y, none.1.y, "one line, as its neighbour");
        assert!(
            none.0.x > sqlite.0.x + sqlite.1.x,
            "the next column starts after it"
        );
    }

    /// The transcript ending in case `case` of `ask-card.json`: omp 19.0.0's ask card, recorded.
    fn ask_card(name: &str, case: &str) -> Harness {
        Harness::with_frames(name, &[ask_card_ops(case, false)])
    }

    /// The ops that put case `case`'s card at the transcript's end (`replace`: in place of the
    /// card there) and give the surface its focus.
    fn ask_card_ops(case: &str, replace: bool) -> serde_json::Value {
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("ask-card.json")).expect("ask card fixture");
        let case = &fixture["cases"][case];
        let node = &case["node"];
        let mut ops = Vec::new();
        if replace {
            ops.push(serde_json::json!(["del", node["id"]]));
        }
        ops.push(serde_json::json!(["add", node["id"], "main", null, node]));
        // The recorded focus, none included: the session's composer had it before the ask.
        ops.push(serde_json::json!(["focus", case["focus"]]));
        serde_json::Value::Array(ops)
    }

    /// What the TSP `action` events the child received address, in order: `(id, act)`.
    fn actions(typed: &[u8]) -> Vec<(String, String)> {
        sent(typed, "action")
            .into_iter()
            .map(|e| {
                let s = |k: &str| e[k].as_str().unwrap_or_default().to_owned();
                (s("id"), s("act"))
            })
            .collect()
    }

    /// The card is the transcript's last item, not the composer's replacement: nothing of it was
    /// drawn before omp 19 support (an unknown column of folds and pills).
    #[test]
    fn every_question_answer_and_summary_of_an_ask_card_is_painted() {
        let mut h = ask_card("ask-card-initial", "initial");
        h.height = 1600.0;
        show_until(&mut h, "Submit");
        let out = h.settle();
        let painted: Vec<String> = galleys(&out).into_iter().map(|g| g.2).collect();
        for want in [
            "4 of 6 answered",
            "Pick the storage setup for the service. Context below.",
            // The open question: its legend and every answer.
            "Database",
            "SQLite: one file, no new service, simplest operations by far for a single box deployment",
            "Postgres: shared across instances, needs ops",
            "MySQL (not supported)",
            "Other…",
            // The folded ones: question over summary (pills, a typed answer, a placeholder).
            "Languages",
            "Rust",
            "Go",
            "Region",
            "United States",
            "Pool size",
            "4",
            "Project name",
            "my-service",
            "Notes",
            "Anything else",
            "Cancel",
            "Note",
            "Submit",
        ] {
            assert!(painted.iter().any(|p| p == want), "{want:?} in {painted:?}");
        }
        // The mark of a fold stands on its question's line, before it.
        let all = galleys(&out);
        let notes = all.iter().find(|g| g.2 == "Notes").expect("Notes");
        assert!(
            all.iter().any(|g| g.2 == "○"
                && g.0.x < notes.0.x
                && (g.0.y + g.1.y - notes.0.y - notes.1.y).abs() < 1.0),
            "the mark beside {notes:?} in {all:?}"
        );
    }

    /// A fold is one click target that opens its question, laid under its summary: the pills in
    /// it pick their answer and must not open the question as well.
    #[test]
    fn clicking_an_ask_card_fold_opens_it_and_its_pill_only_picks() {
        let mut h = ask_card("ask-card-fold", "initial");
        h.height = 1600.0;
        show_until(&mut h, "Submit");
        let out = h.settle();
        click_at(
            &mut h,
            centre_of(&out, "Pool size").expect("Pool size fold"),
        );
        let typed = h.typed(b"open:3");
        assert_eq!(
            actions(&typed),
            [("1b.body/g2/q3".to_owned(), "open:3".to_owned())]
        );
        let out = h.settle();
        click_at(&mut h, centre_of(&out, "Go").expect("Go pill"));
        let typed = h.typed(b"pick:1:1");
        assert_eq!(
            actions(&typed),
            [
                ("1b.body/g2/q3".to_owned(), "open:3".to_owned()),
                ("1b.body/g1/g1.summary/p1".to_owned(), "pick:1:1".to_owned()),
            ]
        );
    }

    /// The open question's answers are omp's option list: a click selects the row (a checkbox
    /// toggles), addressed to the list.
    #[test]
    fn clicking_an_answer_of_an_ask_cards_open_question_selects_it() {
        let mut h = ask_card("ask-card-check", "check");
        show_until(&mut h, "Submit");
        let out = h.settle();
        click_at(&mut h, centre_of(&out, "Go").expect("Go row"));
        let typed = h.typed(b"f1/o1");
        assert_eq!(
            sent(&typed, "select"),
            [
                serde_json::json!({"ev": "select", "sf": "s:1", "id": "1b.body/g1/q1/f1",
                "item": "1b.body/g1/q1/f1/o1"})
            ]
        );
        assert!(sent(&typed, "activate").is_empty());
        assert!(actions(&typed).is_empty(), "no fold opened");
    }

    /// A typed answer shows in its field; a draft in the composer dims the questions under a
    /// warning naming the key that goes back to them (omp sends it as icons, never drawn), and
    /// the card still submits.
    #[test]
    fn an_ask_cards_typed_answer_shows_and_with_a_draft_it_warns_and_still_submits() {
        let mut h = ask_card("ask-card-typed", "text_typed");
        let out = show_until(&mut h, "skip words");
        assert!(centre_of(&out, "skip words").is_some(), "the typed answer");

        let mut h = ask_card("ask-card-skip", "skip");
        show_until(&mut h, "Submit");
        let out = h.settle();
        assert!(
            centre_of(
                &out,
                "⚠ Sending your message skips these questions · Shift+Tab answers them"
            )
            .is_some(),
            "the warning in {:?}",
            galleys(&out)
        );
        click_at(&mut h, centre_of(&out, "Submit").expect("Submit"));
        assert_eq!(
            actions(&h.typed(b"submit")),
            [("1b.actions/submit".to_owned(), "submit".to_owned())]
        );
    }

    /// The view follows the transcript's end; a card taller than the view showed only its action
    /// bar, the open question scrolled off the top. omp asks for it to be revealed.
    #[test]
    fn an_ask_card_taller_than_the_view_shows_its_open_question() {
        let mut h = ask_card("ask-card-reveal", "initial");
        h.height = 520.0;
        show_until(&mut h, "Submit");
        let out = h.settle();
        let mut seen = None;
        for s in &out.shapes {
            let mut stack = vec![&s.shape];
            while let Some(shape) = stack.pop() {
                match shape {
                    Shape::Text(t) if t.galley.text() == "Database" => {
                        seen = Some((Rect::from_min_size(t.pos, t.galley.size()), s.clip_rect));
                    }
                    Shape::Vec(v) => stack.extend(v),
                    _ => {}
                }
            }
        }
        let (legend, clip) = seen.expect("the open question's legend is painted");
        assert!(
            clip.contains_rect(legend) && legend.top() >= clip.top() + TOP_FADE,
            "{legend:?} is in view, clear of the top fade ({clip:?})"
        );
        assert!(h.local(|l| l.ask_hold), "following waits for the answer");
    }

    /// omp moves its focus between the fields of one open fieldset (Pool size, then Notes): the
    /// open question stays the same node, and revealing it showed its top (the folds above the
    /// field), leaving the newly focused field below the view.
    #[test]
    fn moving_the_focus_within_an_ask_cards_fieldset_brings_the_new_field_into_view() {
        let mut h = Harness::with_frames_later(
            "ask-card-move",
            &[ask_card_ops("number", false)],
            &[ask_card_ops("textarea", true)],
        );
        h.height = 420.0;
        show_until(&mut h, "Submit");
        h.settle();
        h.release_later();
        h.wait_for("the focus moved to Notes", |d| {
            d.surface("s:1").and_then(|s| s.focus()) == Some("1e.input")
        });
        let out = h.settle();
        let view = h.view();
        let all = galleys(&out);
        // The field's label and its (empty) editor, clear of the top fade and of the dock's.
        for want in ["Notes", "Anything else"] {
            let (pos, size, _) = all
                .iter()
                .find(|g| g.2 == want)
                .unwrap_or_else(|| panic!("{want:?} is painted"));
            assert!(
                pos.y >= view.top() + TOP_FADE && pos.y + size.y <= view.bottom() - FADE,
                "{want:?} at {pos:?} {size:?} is in view ({view:?})"
            );
        }
    }

    /// omp's keys stay where its focus is; Tern moves the focus to the field a press lands in.
    /// The composer drew itself focused whatever omp's focus, and a click in it only moved its
    /// caret: what was typed next went on into the card's field.
    #[test]
    fn clicking_the_composer_takes_omps_keys_from_an_ask_cards_field() {
        let mut h = ask_card("ask-card-composer-click", "text_typed");
        show_until(&mut h, "skip words");
        let out = h.settle();
        click_at(
            &mut h,
            centre_of(&out, "“Fake title”").expect("the composer's placeholder"),
        );
        let typed = h.typed(b"\"ev\":\"edit\"");
        assert_eq!(
            sent(&typed, "focus"),
            [serde_json::json!({"ev": "focus", "sf": "s:1", "id": "3.line/input"})]
        );
        assert!(actions(&typed).is_empty(), "no card action");
        // The keys move first, then the caret.
        let text = String::from_utf8_lossy(&typed);
        let at = |ev: &str| text.find(&format!("\"ev\":\"{ev}\"")).expect(ev);
        assert!(at("focus") < at("edit"), "{text:?}");
    }

    /// A click in the field that has omp's keys only places the caret; one in a field without
    /// them (the card's, while a draft holds the keys) moves them there.
    #[test]
    fn a_click_asks_omp_for_the_focus_only_in_a_field_without_it() {
        let mut h = ask_card("ask-card-composer-keys", "skip");
        show_until(&mut h, "Submit");
        let out = h.settle();
        click_at(
            &mut h,
            centre_of(&out, "“Fake title”").expect("the composer's placeholder"),
        );
        let typed = h.typed(b"\"ev\":\"edit\"");
        assert!(
            sent(&typed, "focus").is_empty(),
            "the composer has the keys"
        );
        let out = h.settle();
        click_at(
            &mut h,
            centre_of(&out, "skip words").expect("the card's field"),
        );
        let typed = h.typed(b"\"id\":\"1d\"");
        assert_eq!(
            sent(&typed, "focus"),
            [serde_json::json!({"ev": "focus", "sf": "s:1", "id": "1d"})]
        );
    }

    /// One caret, where omp's keys go: in the card's field while it has omp's focus, none in the
    /// composer (which drew one whenever it was the composer).
    #[test]
    fn the_composer_draws_no_caret_while_an_ask_cards_field_has_omps_focus() {
        let mut h = ask_card("ask-card-caret", "text_typed");
        show_until(&mut h, "skip words");
        h.settle();
        let chat = h.id;
        h.ctx.memory_mut(|m| m.request_focus(chat));
        h.frame(vec![]);
        let out = h.frame(vec![]);
        let (pos, size, _) = galleys(&out)
            .into_iter()
            .find(|g| g.2 == "skip words")
            .expect("the card's field");
        let ime = out
            .platform_output
            .ime
            .expect("the focused field tells the platform where its caret is");
        let caret = ime.cursor_rect;
        assert!(
            caret.center().y > pos.y && caret.center().y < pos.y + size.y,
            "the caret {caret:?} is on the field's line at {pos:?} {size:?}"
        );
        assert_eq!(h.caret(), caret, "the last caret drawn is the field's");
    }

    /// The characters a galley of `text` draws (an elided galley keeps its job's text but draws
    /// fewer glyphs and an ellipsis), with its position and size.
    fn drawn(out: &egui::FullOutput, text: &str) -> Option<(String, Rect)> {
        fn walk(shape: &Shape, text: &str) -> Option<(String, Rect)> {
            match shape {
                Shape::Text(t) if t.galley.text() == text => Some((
                    t.galley
                        .rows
                        .iter()
                        .flat_map(|r| r.row.glyphs.iter().map(|g| g.chr))
                        .collect(),
                    Rect::from_min_size(t.pos, t.galley.size()),
                )),
                Shape::Vec(v) => v.iter().find_map(|s| walk(s, text)),
                _ => None,
            }
        }
        out.shapes.iter().find_map(|s| walk(&s.shape, text))
    }

    #[test]
    fn pending_compaction_sits_above_the_draft_and_cancels_without_editing_it() {
        let ops = serde_json::json!([
            ["add", "j.line/mode", "j.line", "j.line/input", {
                "id": "j.line/mode", "k": "row", "p": {
                    "role": "omp.composer.mode", "actions": {"click": "compaction.cancel"},
                    "title": "Shake to <64k tokens on send (model switch)"},
                "c": [{"id": "j.line/mode/label", "k": "text", "p": {
                    "spans": [{"t": "Shake <64k", "s": "accent strong"}], "wrap": "none"}}]
            }],
            ["set", "j.line/input", {"text": "Keep this draft", "cursor": 0}]
        ]);
        let mut h = ready("pending-compaction", "idle", &[ops]);
        let out = h.settle();
        let (_, chip) = drawn(&out, "Shake <64k").expect("pending method and budget");
        let (_, draft) = drawn(&out, "Keep this draft").expect("draft");
        assert!(chip.bottom() < draft.top() && chip.bottom() < h.caret().top());
        assert!((draft.left() - h.caret().left()).abs() < 1.0);
        click_at(&mut h, chip.center());
        let typed = h.typed(b"compaction.cancel");
        assert_eq!(acts_for(&typed, "j.line/mode"), ["compaction.cancel"]);
        assert!(edits(&typed).is_empty() && sent(&typed, "send").is_empty());
    }

    /// omp leads a draft that skips the ask with a `skips ask` chip on the composer's line. The
    /// editor beside it measured as wide as the whole line, so the two shrank in proportion and
    /// the chip lost its end (`skips a…`).
    #[test]
    fn the_composers_skips_ask_chip_is_painted_in_full() {
        let mut ops = ask_card_ops("skip", false);
        let ops_list = ops.as_array_mut().expect("ops");
        // omp 19's composer line in the `skip` state: the mode chip, then the draft.
        ops_list.push(
            serde_json::json!(["add", "3.line/mode", "3.line", "3.line/input", {
            "id": "3.line/mode", "k": "row", "p": {
                "role": "omp.composer.mode", "tone": "warning", "gap": "xs", "align": "center",
                "title": "Sending this message skips the questions above"},
            "c": [{"id": "3.line/mode/label", "k": "text", "p": {
                "spans": [{"t": "skips ask", "s": "warning"}], "wrap": "none"}}]}]),
        );
        ops_list.push(serde_json::json!(["set", "3.line/input", {
            "text": "Keep this draft", "cursor": 15}]));
        let mut h = Harness::with_frames("ask-card-skip-chip", &[ops]);
        show_until(&mut h, "skips ask");
        let out = h.settle();
        let (chars, chip) = drawn(&out, "skips ask").expect("the chip is painted");
        assert_eq!(chars, "skips ask", "the chip is drawn whole");
        // The draft keeps the rest of the line, right of the chip.
        let (_, draft) = drawn(&out, "Keep this draft").expect("the draft is painted");
        assert!(draft.left() >= chip.right(), "{draft:?} {chip:?}");
    }

    /// A short label beside a paragraph wider than the line keeps its line: the row lowers the
    /// widest child first (shrunk in proportion, omp 19's `btw` tag wrapped to `bt` / `w`).
    #[test]
    fn a_short_label_keeps_one_line_beside_a_long_paragraph() {
        let para = "this db setall change to revert the failed updates, is that something \
            that was already there before this batched report thingy and we fixing it now? "
            .repeat(3);
        let row = serde_json::json!(["add", "r", "main", null, {
            "id": "r", "k": "row", "p": {"gap": "sm", "align": "start"},
            "c": [
                {"id": "r/tag", "k": "text", "p": {"spans": [{"t": "btw", "s": "accent"}]}},
                {"id": "r/q", "k": "md", "p": {"text": para}},
                {"id": "r/tools", "k": "row", "p": {"gap": "xs", "align": "center"},
                    "c": [{"id": "r/copy", "k": "icon", "p": {"name": "copy"}},
                          {"id": "r/x", "k": "icon", "p": {"name": "x"}}]}]}]);
        let mut h = Harness::with_frames("row-short-label", &[serde_json::json!([row])]);
        show_until(&mut h, "btw");
        let out = h.settle();
        fn rows(shape: &Shape) -> Option<usize> {
            match shape {
                Shape::Text(t) if t.galley.text() == "btw" => Some(t.galley.rows.len()),
                Shape::Vec(v) => v.iter().find_map(rows),
                _ => None,
            }
        }
        let tag_rows = out.shapes.iter().find_map(|s| rows(&s.shape));
        assert_eq!(tag_rows, Some(1), "the label is drawn on one line");
    }

    /// omp 19's `/btw` note (`describe` of its BtwNoteComponent): open, or folded to one line.
    fn btw_note_ops(folded: bool) -> serde_json::Value {
        let menu = serde_json::json!([
            {"id": "btw-copy", "label": "Copy answer", "icon": "copy"},
            {"id": "btw-branch", "label": "Branch into chat", "icon": "branch"},
            {"id": "btw-history", "label": "Open in BTW history", "icon": "history"},
            "-",
            if folded {
                serde_json::json!({"id": "btw-expand", "label": "Expand"})
            } else {
                serde_json::json!({"id": "btw-fold", "label": "Fold to one line"})
            }
        ]);
        let note = if folded {
            serde_json::json!({"id": "btw-1", "k": "row", "p": {
                "role": "omp.btw.note.folded", "gap": "sm", "align": "center",
                "title": "Show this side answer",
                "actions": {"click": "btw-expand", "menu": menu, "hold": menu}},
                "c": [
                    {"id": "btw-1/chev", "k": "icon", "p": {"name": "chev-r"}},
                    {"id": "btw-1/topic", "k": "text", "p": {"role": "omp.btw.note.topic",
                        "spans": [{"t": "btw", "s": "accent"}, {"t": "  "},
                                  {"t": "Is the setAll bug older?"}],
                        "truncate": "end", "lines": 1}}]})
        } else {
            serde_json::json!({"id": "btw-1", "k": "col", "p": {
                "role": "omp.btw.note", "gap": "sm",
                "actions": {"click": "btw-focus", "menu": menu, "hold": menu}},
                "c": [
                    {"id": "btw-1/head", "k": "row", "p": {
                        "role": "omp.btw.note.head", "gap": "sm", "align": "start"},
                        "c": [
                            {"id": "btw-1/tag", "k": "text", "p": {
                                "role": "omp.btw.note.tag",
                                "spans": [{"t": "btw", "s": "accent"}]}},
                            {"id": "btw-1/q", "k": "md", "p": {
                                "role": "omp.btw.note.question",
                                "text": "Is the setAll bug older?"}},
                            {"id": "btw-1/tools", "k": "row", "p": {
                                "role": "omp.btw.note.tools", "gap": "xs"}, "c": [
                                {"id": "btw-1/copy", "k": "icon", "p": {"name": "copy",
                                    "actions": {"click": "btw-copy"}}},
                                {"id": "btw-1/fold", "k": "icon", "p": {"name": "x",
                                    "actions": {"click": "btw-fold"}}}]}]},
                    {"id": "btw-1/turn-0", "k": "col", "p": {
                        "role": "omp.btw.note.turn", "gap": "sm"}, "c": [
                        {"id": "btw-1/a", "k": "md", "p": {
                            "text": "Yes, it predates the batch logging."}}]}]})
        };
        serde_json::json!([["add", "btw-1", "main", null, note]])
    }

    /// The `action` events the child got for node `id`, as their `act`s.
    fn acts_for(typed: &[u8], id: &str) -> Vec<String> {
        sent(typed, "action")
            .into_iter()
            .filter(|e| e["id"] == id)
            .filter_map(|e| e["act"].as_str().map(str::to_owned))
            .collect()
    }

    /// The note is drawn as its own block (the `BTW` tag, the question, the answer), its
    /// right-click menu lists omp's entries and sends the picked one, and a click on the block
    /// sends its `btw-focus` (follow-ups go to it).
    #[test]
    fn a_btw_note_is_its_own_block_with_omps_menu_and_focus_click() {
        let mut h = Harness::with_frames("btw-note", &[btw_note_ops(false)]);
        // The menu's caption is set in the app style's `Section` text style.
        crate::theme::apply(
            &h.ctx,
            deck_core::config::UiStyle::ALL[0],
            deck_core::config::Density::Comfortable,
            deck_core::config::UiFont::Auto,
            true,
        );
        h.focus();
        show_until(&mut h, "BTW");
        let out = h.settle();
        for want in [
            "BTW",
            "Is the setAll bug older?",
            "Yes, it predates the batch logging.",
        ] {
            assert!(centre_of(&out, want).is_some(), "{want:?} is painted");
        }
        assert!(
            centre_of(&out, "btw").is_none(),
            "omp's inline tag row is replaced"
        );
        let q = centre_of(&out, "Is the setAll bug older?").expect("question");
        let secondary = |pressed| {
            vec![Event::PointerButton {
                pos: q,
                button: PointerButton::Secondary,
                pressed,
                modifiers: Modifiers::NONE,
            }]
        };
        h.frame(pointer(q, None));
        h.frame(secondary(true));
        h.frame(secondary(false));
        let out = h.frame(vec![]);
        for want in ["Copy answer", "Open in BTW history", "Fold to one line"] {
            assert!(centre_of(&out, want).is_some(), "the menu offers {want:?}");
        }
        click_at(
            &mut h,
            centre_of(&out, "Branch into chat").expect("menu entry"),
        );
        assert_eq!(acts_for(&h.typed(b"btw-branch"), "btw-1"), ["btw-branch"]);
        let out = h.settle();
        click_at(
            &mut h,
            centre_of(&out, "Yes, it predates the batch logging.").expect("answer"),
        );
        assert_eq!(
            acts_for(&h.typed(b"btw-focus"), "btw-1"),
            ["btw-branch", "btw-focus"]
        );
    }

    #[test]
    fn a_btw_heading_can_own_focus_without_retargeting_clicks_on_the_answer() {
        let mut ops = btw_note_ops(false);
        let note = &mut ops[0][4];
        note["p"]["actions"]
            .as_object_mut()
            .unwrap()
            .remove("click");
        note["c"][0]["p"]["actions"] = serde_json::json!({"click": "btw-focus"});
        let mut h = Harness::with_frames("btw-head", &[ops]);
        h.focus();
        show_until(&mut h, "BTW");
        let out = h.settle();
        click_at(
            &mut h,
            centre_of(&out, "Yes, it predates the batch logging.").expect("answer"),
        );
        click_at(&mut h, centre_of(&out, "BTW").expect("heading"));
        let typed = h.typed(b"btw-focus");
        assert_eq!(acts_for(&typed, "btw-1/head"), ["btw-focus"]);
        assert!(acts_for(&typed, "btw-1").is_empty());
    }

    /// A folded note is one line that opens on a click (`btw-expand`).
    #[test]
    fn a_folded_btw_note_opens_on_a_click() {
        let mut h = Harness::with_frames("btw-folded", &[btw_note_ops(true)]);
        h.focus();
        show_until(&mut h, "BTW");
        let out = h.settle();
        assert!(
            centre_of(&out, "btw").is_none(),
            "omp's own tag is not repeated"
        );
        let topic = centre_of(&out, "Is the setAll bug older?").expect("topic");
        click_at(&mut h, topic);
        assert_eq!(acts_for(&h.typed(b"btw-expand"), "btw-1"), ["btw-expand"]);
    }

    /// A BTW thread with a follow-up: the note's (`omp.btw.note.turn`, the first question in its
    /// head) or omp's history sheet's (`omp.btw.turn`, meta line, answer, and a turn's "Not
    /// resumed" text, which omp gives the role `omp.btw.note` too).
    fn btw_thread_ops(sheet: bool) -> serde_json::Value {
        if !sheet {
            let mut ops = btw_note_ops(false);
            ops.as_array_mut().expect("ops").push(serde_json::json!(
                ["add", "btw-1/turn-1", "btw-1", null, {"id": "btw-1/turn-1", "k": "col", "p": {
                    "role": "omp.btw.note.turn", "gap": "sm"}, "c": [
                    {"id": "btw-1/f", "k": "md", "p": {"role": "omp.btw.followup",
                        "text": "Does it lose writes?"}},
                    {"id": "btw-1/a2", "k": "md", "p": {"text": "No, only the log."}}]}]));
            return ops;
        }
        let turn = |i: u32, role: &str, q: &str, meta: &str, a: &str| {
            serde_json::json!({"id": format!("t{i}"), "k": "col", "p": {"role": "omp.btw.turn"},
                "c": [
                    {"id": format!("t{i}/q"), "k": "md", "p": {"role": role, "text": q}},
                    {"id": format!("t{i}/m"), "k": "text", "p": {"role": "omp.btw.meta",
                        "spans": [{"t": meta}]}},
                    {"id": format!("t{i}/a"), "k": "col", "p": {"role": "omp.btw.answer"},
                        "c": [{"id": format!("t{i}/a/md"), "k": "md", "p": {"text": a}}]}]})
        };
        let mut second = turn(
            1,
            "omp.btw.followup",
            "Does it lose writes?",
            "Follow-up · 12:01",
            "No, only the log.",
        );
        second["c"]
            .as_array_mut()
            .expect("children")
            .push(serde_json::json!(
            {"id": "t1/nr", "k": "text", "p": {"role": "omp.btw.note",
                "spans": [{"s": "muted", "t": "Not resumed in this view."}]}}));
        serde_json::json!([["add", "th", "main", null, {"id": "th", "k": "col",
            "p": {"role": "omp.btw.thread"}, "c": [
                turn(0, "omp.btw.question", "Is the setAll bug older?", "12:00",
                    "Yes, it predates the batch logging."),
                second]}]])
    }

    /// Every question of a BTW thread, in the note and in the history sheet, starts on a "Q" row,
    /// and a follow-up stands apart from the answer before it instead of running on from it.
    #[test]
    fn btw_follow_ups_are_set_apart_with_their_own_question_mark() {
        for sheet in [false, true] {
            let mut h = Harness::with_frames("btw-thread", &[btw_thread_ops(sheet)]);
            h.focus();
            show_until(&mut h, "No, only the log.");
            let out = h.settle();
            let marks = text_at(&out, "Q");
            assert_eq!(marks.len(), 2, "sheet={sheet}: a Q per question");
            let shown = galleys(&out);
            let at = |want: &str| {
                shown
                    .iter()
                    .find(|(_, _, t)| t == want)
                    .map(|(p, s, _)| (*p, *s))
                    .unwrap_or_else(|| panic!("sheet={sheet}: {want:?} is painted"))
            };
            let (answer, size) = at("Yes, it predates the batch logging.");
            let (follow_up, _) = at("Does it lose writes?");
            let gap = follow_up.y - (answer.y + size.y);
            assert!(
                gap >= 14.0,
                "sheet={sheet}: the follow-up runs on from the answer ({gap} px)"
            );
            assert!(
                marks
                    .iter()
                    .any(|m| m.x < follow_up.x && m.y >= answer.y + size.y),
                "sheet={sheet}: the follow-up has its Q mark: {marks:?}"
            );
            if sheet {
                at("Not resumed in this view.");
                assert!(
                    centre_of(&out, "BTW").is_none(),
                    "a turn's text with the note's role is not drawn as a note"
                );
            }
        }
    }

    /// A text field beside the composer (as an ask card's), added to `main`.
    fn side_field() -> serde_json::Value {
        serde_json::json!(["add", "side-field", "main", null,
            {"id": "side-field", "k": "input", "p": {"text": "", "placeholder": "Answer"}}])
    }

    /// `/settings` left in the composer is not what Enter submits while another field has omp's
    /// keys: the Enter is that field's (it answered nothing and opened Settings).
    #[test]
    fn enter_with_a_redirecting_command_in_the_composer_is_the_focused_fields() {
        let frames = [serde_json::json!([side_field(), ["focus", "side-field"]])];
        let mut h = ready("rd-elsewhere", "typed-settings", &frames);
        let (edits, plain) = press_enter(&mut h);
        assert!(h.redirects.is_empty(), "{:?}", h.redirects);
        assert!(edits.is_empty(), "the composer is left alone: {edits:?}");
        assert!(plain.contains('\r'), "omp got the Enter: {plain:?}");
    }

    /// A selection made in the composer is not what typing replaces once omp's keys moved to
    /// another field (the composer's text is unchanged, so the selection outlives the move).
    #[test]
    fn typing_after_the_keys_left_the_composer_does_not_replace_its_selection() {
        let mut h = Harness::with_frames_later(
            "sel-elsewhere",
            &[serde_json::json!([
                ["set", "3.line/input", {"text": "hello world", "cursor": 11}],
                side_field()
            ])],
            &[serde_json::json!([["focus", "side-field"]])],
        );
        h.wait_for("the composer text", |d| {
            d.surfaces().iter().any(|s| {
                s.node("3.line/input")
                    .is_some_and(|n| n.props().get("text").is_some_and(|t| t == "hello world"))
            })
        });
        h.focus();
        let out = h.settle();
        let (pos, size, _) = galleys(&out)
            .into_iter()
            .find(|g| g.2 == "hello world")
            .expect("the composer draws its text");
        let y = pos.y + size.y / 2.0;
        h.frame(pointer(pos2(pos.x + 1.0, y), None));
        h.frame(pointer(pos2(pos.x + 1.0, y), Some(true)));
        h.frame(pointer(pos2(pos.x + size.x * 0.4, y), None));
        h.frame(pointer(pos2(pos.x + size.x * 0.4, y), Some(false)));
        assert!(h.local(|l| l.sel.as_ref().is_some_and(|s| !s.is_empty())));
        h.release_later();
        h.wait_for("the keys moved to the side field", |d| {
            d.surface("s:1").and_then(|s| s.focus()) == Some("side-field")
        });
        h.frame(vec![]);
        let (edits, plain) = barrier(&mut h);
        assert!(
            !edits.iter().any(|e| e["text"] == "z"),
            "the selection was replaced: {edits:?}"
        );
        assert!(plain.contains('z'), "the typing reached omp: {plain:?}");
    }

    /// A press in the composer and typing in the same frame: the keys move before the typing,
    /// so it lands in the composer and not in the card's field that had them.
    #[test]
    fn typing_in_the_frame_of_a_press_follows_the_focus_it_moves() {
        let mut h = ask_card("ask-card-press-type", "text_typed");
        show_until(&mut h, "skip words");
        let out = h.settle();
        let at = centre_of(&out, "“Fake title”").expect("the composer's placeholder");
        h.frame(pointer(at, None));
        let mut events = pointer(at, Some(true));
        events.extend([
            Event::Key {
                key: Key::Z,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            },
            Event::Text("z".into()),
        ]);
        h.frame(events);
        h.frame(pointer(at, Some(false)));
        h.typed(b"\"ev\":\"focus\"");
        let typed = h.typed(b"z");
        assert_eq!(
            sent(&typed, "focus"),
            [serde_json::json!({"ev": "focus", "sf": "s:1", "id": "3.line/input"})]
        );
        let text = String::from_utf8_lossy(&typed);
        let focus_at = text.find("\"ev\":\"focus\"").expect("the focus event");
        assert!(
            !plain_input(text[..focus_at].as_bytes()).contains('z'),
            "the typing went ahead of the focus: {text:?}"
        );
        assert!(plain_input(text[focus_at..].as_bytes()).contains('z'));
    }

    /// The menu's Paste goes where the menu was opened: a composer without omp's keys gets them
    /// first (the clipboard reaches omp as typing does, into whatever field has the keys).
    #[test]
    fn the_menus_paste_moves_omps_keys_to_its_field_first() {
        let mut h = ask_card("ask-card-menu-paste", "text_typed");
        // The menu's caption is set in the app style's `Section` text style.
        crate::theme::apply(
            &h.ctx,
            deck_core::config::UiStyle::ALL[0],
            deck_core::config::Density::Comfortable,
            deck_core::config::UiFont::Auto,
            true,
        );
        show_until(&mut h, "skip words");
        let out = h.settle();
        let at = centre_of(&out, "“Fake title”").expect("the composer's placeholder");
        let secondary = |pressed| {
            vec![Event::PointerButton {
                pos: at,
                button: PointerButton::Secondary,
                pressed,
                modifiers: Modifiers::NONE,
            }]
        };
        h.frame(pointer(at, None));
        h.frame(secondary(true));
        h.frame(secondary(false));
        let out = h.frame(vec![]);
        let to = centre_of(&out, "Paste").expect("the menu offers Paste");
        h.frame(pointer(to, None));
        h.frame(pointer(to, Some(true)));
        h.frame(pointer(to, Some(false)));
        h.frame(vec![]);
        assert_eq!(
            sent(&h.typed(b"\"ev\":\"focus\""), "focus"),
            [serde_json::json!({"ev": "focus", "sf": "s:1", "id": "3.line/input"})]
        );
    }

    /// One frame: a press at `at`, then `then` (keys typed after it).
    fn press_then(h: &mut Harness, at: Pos2, then: Vec<Event>) {
        h.frame(pointer(at, None));
        let mut events = pointer(at, Some(true));
        events.extend(then);
        h.frame(events);
        h.frame(pointer(at, Some(false)));
    }

    fn z_typed() -> Vec<Event> {
        vec![
            Event::Key {
                key: Key::Z,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            },
            Event::Text("z".into()),
        ]
    }

    /// `/settings` in the composer: an Enter in the frame of a press that moves omp's keys is
    /// the field's the press moved them to (away from the composer: omp's; onto it: OmpDeck's
    /// Settings), not the one the snapshot still shows focused.
    #[test]
    fn enter_in_the_frame_of_a_focus_moving_press_follows_the_new_focus() {
        // Away: the composer has the keys, the press lands in the side field.
        let mut h = ready(
            "rd-press-away",
            "typed-settings",
            &[serde_json::json!([side_field()])],
        );
        let out = h.settle();
        h.redirects.clear();
        let field = centre_of(&out, "Answer").expect("the side field");
        press_then(&mut h, field, submit());
        let (edits, plain) = barrier(&mut h);
        assert!(h.redirects.is_empty(), "{:?}", h.redirects);
        assert!(
            !edits.iter().any(|e| e["id"] == "j.line/input"),
            "the composer was cleared: {edits:?}"
        );
        assert!(plain.contains('\r'), "omp got the Enter: {plain:?}");

        // Onto: the side field has the keys, the press lands in the composer.
        let frames = [serde_json::json!([side_field(), ["focus", "side-field"]])];
        let mut h = ready("rd-press-onto", "typed-settings", &frames);
        let out = h.settle();
        h.redirects.clear();
        let composer = centre_of(&out, "/settings").expect("the composer's text");
        press_then(&mut h, composer, submit());
        let (_, plain) = barrier(&mut h);
        assert_eq!(h.redirects, [Redirect::OmpSettings { page: None }]);
        assert!(!plain.contains('\r'), "omp got the Enter: {plain:?}");
    }

    /// A selection in the composer and typing in the frame of a press that moves omp's keys:
    /// the typing is the newly focused field's, never a replacement of the selection (away from
    /// the composer the keys are another field's; onto it, the press starts a new selection).
    #[test]
    fn typing_in_the_frame_of_a_focus_moving_press_leaves_the_composers_selection() {
        for (name, later) in [
            ("sel-press-away", None),
            (
                "sel-press-onto",
                Some(serde_json::json!([["focus", "side-field"]])),
            ),
        ] {
            let mut h = Harness::with_frames_later(
                name,
                &[serde_json::json!([
                    ["set", "3.line/input", {"text": "hello world", "cursor": 11}],
                    side_field()
                ])],
                &later.iter().cloned().collect::<Vec<_>>(),
            );
            h.wait_for("the composer text", |d| {
                d.surfaces().iter().any(|s| {
                    s.node("3.line/input")
                        .is_some_and(|n| n.props().get("text").is_some_and(|t| t == "hello world"))
                })
            });
            h.focus();
            let out = h.settle();
            let (pos, size, _) = galleys(&out)
                .into_iter()
                .find(|g| g.2 == "hello world")
                .expect("the composer draws its text");
            let y = pos.y + size.y / 2.0;
            h.frame(pointer(pos2(pos.x + 1.0, y), None));
            h.frame(pointer(pos2(pos.x + 1.0, y), Some(true)));
            h.frame(pointer(pos2(pos.x + size.x * 0.4, y), None));
            h.frame(pointer(pos2(pos.x + size.x * 0.4, y), Some(false)));
            assert!(h.local(|l| l.sel.as_ref().is_some_and(|s| !s.is_empty())));
            let at = if later.is_some() {
                h.release_later();
                h.wait_for("the keys moved to the side field", |d| {
                    d.surface("s:1").and_then(|s| s.focus()) == Some("side-field")
                });
                h.frame(vec![]);
                // Right of the selected word: the press keeps clear of the selection.
                pos2(pos.x + size.x * 0.9, y)
            } else {
                let out = h.settle();
                centre_of(&out, "Answer").expect("the side field")
            };
            press_then(&mut h, at, z_typed());
            let typed = h.typed(b"z");
            assert!(
                !edits(&typed).iter().any(|e| e["text"] == "z"),
                "{name}: the selection was replaced: {:?}",
                edits(&typed)
            );
            assert!(plain_input(&typed).contains('z'), "{name}: {typed:?}");
        }
    }

    // ---- native renderer canary --------------------------------------------------------------
    //
    // The documents are captured from the newest real omp (`OMPDECK_TEST_OMP`, see
    // `native_canary`) and drawn and operated through the same harness as the recordings above.
    // Without that variable each of these tests returns at once.

    /// The harness over one capture of real omp: the replay a freshly attached chat view
    /// receives (omp's own `hello` and surfaces included).
    fn canary_harness(capture: &native_canary::Capture) -> Harness {
        let mut h = Harness::spawn_wire(
            &format!("canary-{}", capture.name),
            capture.wire.clone(),
            &[],
            false,
        );
        // Tall enough for the transcript and the ask card to stand fully on screen.
        h.height = 1600.0;
        h
    }

    /// Frames until a galley containing `needle` is painted.
    fn canary_paints(h: &mut Harness, needle: &str) -> egui::FullOutput {
        let until = Instant::now() + Duration::from_secs(10);
        loop {
            h.term.poll();
            let out = h.frame(vec![]);
            if galleys(&out).iter().any(|g| g.2.contains(needle)) {
                return out;
            }
            assert!(
                Instant::now() < until,
                "{needle:?} was never painted: {:?}",
                galleys(&out).into_iter().map(|g| g.2).collect::<Vec<_>>()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Frames until the galley that is exactly `text` is painted and has stopped moving (the
    /// transcript follows its end, areas fade in), then its centre. Live documents animate
    /// (working rows, shimmer), so this never waits for the whole chat to settle.
    fn canary_steady(h: &mut Harness, text: &str) -> Pos2 {
        let until = Instant::now() + Duration::from_secs(10);
        let (mut last, mut still) = (None::<Pos2>, 0);
        loop {
            h.term.poll();
            let out = h.frame(vec![]);
            // The exact galley, else the first one that holds the text (rows may add a marker).
            let now = centre_of(&out, text).or_else(|| {
                galleys(&out)
                    .into_iter()
                    .find(|g| g.2.contains(text))
                    .map(|g| g.0 + g.1 / 2.0)
            });
            match (now, last) {
                (Some(a), Some(b)) if (a - b).length() < 0.5 => {
                    still += 1;
                    if still >= 4 {
                        return a;
                    }
                }
                _ => still = 0,
            }
            last = now;
            assert!(
                Instant::now() < until,
                "{text:?} never stood still: {:?}",
                galleys(&out).into_iter().map(|g| g.2).collect::<Vec<_>>()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// The text of a prop that is a string or a list of `{"t": ...}` spans.
    fn canary_text(prop: &serde_json::Value) -> String {
        match prop {
            serde_json::Value::String(text) => text.clone(),
            serde_json::Value::Array(spans) => {
                spans.iter().filter_map(|s| s["t"].as_str()).collect()
            }
            _ => String::new(),
        }
    }

    #[test]
    fn native_canary_real_omp_composer_takes_typing_and_its_model_chip_opens_the_picker() {
        let Some(canary) = native_canary::shared() else {
            eprintln!("skipping: OMPDECK_TEST_OMP is not set");
            return;
        };
        let capture = canary.scenario("idle");
        let (sf, nodes) = (capture.surface_id(), capture.nodes());
        let editor = nodes
            .iter()
            .find(|(_, kind, props)| kind == "editor" && props["sendable"] == true)
            .map(|(id, _, _)| id.clone())
            .expect("the composer's editor");
        let chip = nodes
            .iter()
            .find(|(id, _, _)| id.ends_with("/model/name"))
            .map(|(_, _, props)| canary_text(&props["spans"]))
            .filter(|name| !name.is_empty())
            .expect("the composer's model name");
        let mut h = canary_harness(capture);
        h.focus();
        canary_paints(&mut h, &chip);

        // What is typed reaches omp's own composer node, addressed by its real ids.
        h.frame(vec![Event::Text("canary draft".into())]);
        let typed = h.typed(b"canary draft");
        let to_editor = edits(&typed).iter().any(|e| {
            e["id"] == editor.as_str()
                && e["sf"] == sf.as_str()
                && e["text"]
                    .as_str()
                    .is_some_and(|text| text.contains("canary draft"))
        });
        assert!(
            to_editor || plain_input(&typed).contains("canary draft"),
            "the draft never reached omp: {:?}",
            String::from_utf8_lossy(&typed)
        );

        // The composer's model fact opens OmpDeck's picker instead of omp's.
        let at = canary_steady(&mut h, &chip);
        h.redirects.clear();
        click_at(&mut h, at);
        assert_eq!(h.redirects, [Redirect::ModelPicker], "clicked {chip:?}");
    }

    #[test]
    fn native_canary_real_omp_slash_menu_is_drawn_and_a_row_click_selects_it() {
        let Some(canary) = native_canary::shared() else {
            eprintln!("skipping: OMPDECK_TEST_OMP is not set");
            return;
        };
        let capture = canary.scenario("slash");
        let (sf, nodes) = (capture.surface_id(), capture.nodes());
        let (list, selected) = nodes
            .iter()
            .find(|(id, kind, _)| kind == "list" && id.contains("^complete"))
            .map(|(id, _, props)| {
                (
                    id.clone(),
                    props["selected"].as_str().unwrap_or_default().to_owned(),
                )
            })
            .expect("the autocomplete list");
        // Commands OmpDeck answers with its own screens are no plain rows.
        const OMPDECK_SCREENS: [&str; 11] = [
            "settings", "setup", "model", "switch", "usage", "resume", "tree", "login", "logout",
            "hub", "agents",
        ];
        let (item, label) = nodes
            .iter()
            .filter(|(id, kind, _)| {
                kind == "item" && id.starts_with(&format!("{list}/")) && *id != selected
            })
            .map(|(id, _, props)| (id.clone(), canary_text(&props["label"])))
            .find(|(_, label)| !label.is_empty() && !OMPDECK_SCREENS.contains(&label.as_str()))
            .expect("a plain command row");
        let mut h = canary_harness(capture);
        h.focus();
        let at = canary_steady(&mut h, &label);
        click_at(&mut h, at);
        let typed = h.typed(b"select");
        assert_eq!(
            sent(&typed, "select"),
            [serde_json::json!({"ev": "select", "sf": sf, "id": list, "item": item})],
            "clicked {label:?}"
        );
        assert!(sent(&typed, "activate").is_empty());
    }

    #[test]
    fn native_canary_real_omp_markdown_reply_and_tool_call_are_drawn() {
        let Some(canary) = native_canary::shared() else {
            eprintln!("skipping: OMPDECK_TEST_OMP is not set");
            return;
        };
        for (scenario, wants) in [
            (
                "reply",
                ["Canary heading", "first item", "second item"].as_slice(),
            ),
            ("tools", ["canary.txt", "Tools finished."].as_slice()),
        ] {
            let mut h = canary_harness(canary.scenario(scenario));
            for want in wants {
                canary_paints(&mut h, want);
            }
        }
    }

    #[test]
    fn native_canary_real_omp_ask_card_is_drawn_and_its_rows_folds_and_buttons_operate() {
        let Some(canary) = native_canary::shared() else {
            eprintln!("skipping: OMPDECK_TEST_OMP is not set");
            return;
        };
        let capture = canary.scenario("ask");
        let (sf, nodes) = (capture.surface_id(), capture.nodes());
        // A fold (a question to open), an unanswered option row, and the Submit button, all by
        // omp's own ids and action names.
        let (fold, open) = nodes
            .iter()
            .find(|(_, _, props)| props["role"] == "omp.ask.fold")
            .map(|(id, _, props)| {
                (
                    id.clone(),
                    props["actions"]["click"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned(),
                )
            })
            .expect("a folded question");
        let question = nodes
            .iter()
            .find(|(id, _, props)| {
                id.starts_with(&format!("{fold}/")) && props["role"] == "omp.ask.fold.question"
            })
            .map(|(_, _, props)| canary_text(&props["spans"]))
            .filter(|text| !text.is_empty())
            .expect("the folded question's text");
        let (option, option_label) = nodes
            .iter()
            .find(|(id, kind, props)| {
                kind == "item"
                    && props["role"] == "omp.ask.option"
                    && props["disabled"] != true
                    && props["tone"] != "accent"
                    && !id.ends_with("/other")
            })
            .map(|(id, _, props)| (id.clone(), canary_text(&props["label"])))
            .expect("an unanswered option row");
        let list = option
            .rsplit_once('/')
            .map(|(list, _)| list.to_owned())
            .expect("the option's list");
        let submit = nodes
            .iter()
            .find(|(_, kind, props)| kind == "button" && props["text"] == "Submit")
            .map(|(id, _, _)| id.clone())
            .expect("the Submit button");

        let mut h = canary_harness(capture);
        let at = canary_steady(&mut h, &option_label);
        click_at(&mut h, at);
        let typed = h.typed(b"select");
        assert_eq!(
            sent(&typed, "select"),
            [serde_json::json!({"ev": "select", "sf": sf, "id": list, "item": option})],
            "clicked {option_label:?}"
        );
        let at = canary_steady(&mut h, &question);
        click_at(&mut h, at);
        h.typed(open.as_bytes());
        let at = canary_steady(&mut h, "Submit");
        click_at(&mut h, at);
        let typed = h.typed(b"submit");
        assert_eq!(
            actions(&typed),
            [(fold, open), (submit, "submit".to_owned())]
        );
    }

    #[test]
    fn native_canary_real_omp_documents_match_the_reviewed_contract() {
        let Some(canary) = native_canary::shared() else {
            eprintln!("skipping: OMPDECK_TEST_OMP is not set");
            return;
        };
        let fatal = canary.check_contract(&native_canary::Contract::reviewed());
        assert!(
            fatal.is_empty(),
            "the native renderer meets unreviewed omp ({}):\n{}",
            canary.omp_version,
            fatal.join("\n")
        );
    }
}

// Kept last: `tests` above is Unix-only, so on Windows any item after this module trips clippy's
// `items_after_test_module`.
#[cfg(test)]
mod sweep_tests {
    use std::time::Duration;

    use super::*;

    const CACHE: Duration = Duration::from_secs(60);

    /// A view of tab `salt` drawn at `at`, with reader state and caches filled in.
    fn drawn(ctx: &egui::Context, view: &str, salt: u64, at: Instant) -> egui::Id {
        let id = egui::Id::unique(view);
        mark_seen(ctx, id, Some(salt), at);
        let mut st = ChatState::default();
        st.loc.heights.insert("n1".into(), (1, 600, 40.0));
        st.loc.acts.insert("n1".into(), (1, Arc::default()));
        st.loc.anchor = Some(("n1".into(), 12.0));
        st.loc.bylines.insert("n1".into(), "model".into());
        st.loc.diff_modes.insert("d1".into(), true);
        st.page.loc.heights.insert("p1".into(), (1, 600, 20.0));
        ctx.data_mut(|d| d.insert_temp(id.with("state"), Arc::new(Mutex::new(st))));
        id
    }

    fn state(ctx: &egui::Context, id: egui::Id) -> Option<Arc<Mutex<ChatState>>> {
        ctx.data_mut(|d| d.get_temp::<Arc<Mutex<ChatState>>>(id.with("state")))
    }

    #[test]
    fn a_view_within_the_cache_time_keeps_its_caches_and_schedules_the_sweep() {
        let ctx = egui::Context::default();
        let t0 = Instant::now();
        let id = drawn(&ctx, "a", 1, t0);
        let due = sweep(&ctx, t0 + Duration::from_secs(45), CACHE, &|_| true);
        assert_eq!(due, Some(Duration::from_secs(15)));
        let st = state(&ctx, id).expect("kept");
        assert_eq!(st.lock().unwrap().loc.heights.len(), 1);
    }

    #[test]
    fn an_open_tab_off_screen_loses_caches_but_keeps_reader_state() {
        let ctx = egui::Context::default();
        let t0 = Instant::now();
        let id = drawn(&ctx, "a", 1, t0);
        assert_eq!(sweep(&ctx, t0 + CACHE, CACHE, &|_| true), None);
        let st = state(&ctx, id).expect("an open tab keeps its state");
        let st = st.lock().unwrap();
        assert!(st.loc.heights.is_empty() && st.loc.acts.is_empty());
        assert!(st.page.loc.heights.is_empty());
        assert_eq!(st.loc.anchor, Some(("n1".to_owned(), 12.0)));
        assert_eq!(st.loc.bylines.len(), 1);
        assert_eq!(st.loc.diff_modes.get("d1"), Some(&true));
    }

    #[test]
    fn a_shorter_cache_time_applies_to_views_already_off_screen() {
        let ctx = egui::Context::default();
        let t0 = Instant::now();
        let id = drawn(&ctx, "a", 1, t0);
        let now = t0 + Duration::from_secs(20);
        assert!(sweep(&ctx, now, Duration::from_secs(900), &|_| true).is_some());
        assert_eq!(sweep(&ctx, now, Duration::from_secs(15), &|_| true), None);
        let st = state(&ctx, id).expect("kept");
        assert!(st.lock().unwrap().loc.heights.is_empty());
    }

    #[test]
    fn a_view_drawn_again_is_released_again_after_the_next_interval() {
        let ctx = egui::Context::default();
        let t0 = Instant::now();
        let id = drawn(&ctx, "a", 1, t0);
        sweep(&ctx, t0 + CACHE, CACHE, &|_| true);
        let t1 = t0 + CACHE * 2;
        mark_seen(&ctx, id, Some(1), t1);
        if let Some(st) = state(&ctx, id) {
            st.lock()
                .unwrap()
                .loc
                .heights
                .insert("n1".into(), (1, 600, 40.0));
        }
        assert_eq!(sweep(&ctx, t1, CACHE, &|_| true), Some(CACHE));
        sweep(&ctx, t1 + CACHE, CACHE, &|_| true);
        let st = state(&ctx, id).expect("kept");
        assert!(st.lock().unwrap().loc.heights.is_empty());
    }

    #[test]
    fn closed_tabs_and_superseded_views_drop_their_whole_state() {
        let ctx = egui::Context::default();
        let t0 = Instant::now();
        let closed = drawn(&ctx, "closed", 1, t0);
        let old_pane = drawn(&ctx, "pane", 2, t0);
        let single = drawn(&ctx, "single", 2, t0 + Duration::from_secs(1));
        sweep(&ctx, t0 + CACHE * 2, CACHE, &|salt| salt == 2);
        assert!(state(&ctx, closed).is_none());
        assert!(state(&ctx, old_pane).is_none());
        assert!(state(&ctx, single).is_some());
    }

    #[test]
    fn a_released_view_whose_tab_closes_later_is_dropped() {
        let ctx = egui::Context::default();
        let t0 = Instant::now();
        let id = drawn(&ctx, "a", 1, t0);
        sweep(&ctx, t0 + CACHE, CACHE, &|_| true);
        assert!(state(&ctx, id).is_some());
        sweep(&ctx, t0 + CACHE, CACHE, &|_| false);
        assert!(state(&ctx, id).is_none());
    }
}
