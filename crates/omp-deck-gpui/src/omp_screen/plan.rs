//! omp's plan review: comments on passages of the plan, its outline and its approval options.
//!
//! omp owns the comments. It is told a passage by the plan's own Markdown (`quote`) and its place in
//! UTF-16 units (`at`), and it keeps comments in place when the plan is edited. Selecting happens in
//! the drawn text, so [`Markdown::source_of`] leads back to the source. A passage that isn't where it
//! was, or stands in the plan more than once, is refused; what the user wrote stays in the form.
use super::*;
use crate::{
    composer::Composer,
    live::rich_markdown::{Controls, Markdown, link_clicks},
};
use deck_tsp::wire::{Comment, Event};
use serde_json::Value;
use std::{
    cell::RefCell,
    ops::Range,
    rc::Rc,
    time::{Duration, Instant},
};

/// The longest passage one comment can be about.
const MAX_QUOTE: usize = 8 * 1024;
/// How long omp may take to show a saved comment before the form asks to try again.
const CONFIRM: Duration = Duration::from_secs(8);
const REVIEW: &str = "omp.overlay.planReview";
const UNSAVED: &str = "Save or cancel your comment first.";

#[derive(Default)]
pub(super) struct Plan {
    view: Rc<RefCell<View>>,
    draft: Option<Draft>,
    /// The `menu` node whose choices are listed.
    menu: Option<NodeFence>,
    scroll: ScrollHandle,
    /// The comment form closed by itself, so omp's screen takes the keyboard back.
    pub(super) refocus: bool,
}

/// What was drawn last, and what is selected in it (bytes of the shown text).
#[derive(Default)]
struct View {
    drawn: Option<Rc<Drawn>>,
    hits: Vec<Hit>,
    area: Bounds<Pixels>,
    selection: Option<(usize, usize)>,
    /// A press that may become a selection, and whether it moved far enough to be one.
    drag: Option<(Point<Pixels>, bool)>,
    /// The last `jump.n` acted on, and the shown offset still to be scrolled to.
    jump: Option<u64>,
    target: Option<usize>,
}

struct Drawn {
    fence: NodeFence,
    source: String,
    doc: Markdown,
}

struct Hit {
    start: usize,
    layout: TextLayout,
    bounds: Bounds<Pixels>,
}

struct Draft {
    fence: NodeFence,
    on: On,
    editor: Entity<Composer>,
    error: Option<&'static str>,
    sent: Option<Sent>,
}

#[derive(Clone, Debug, PartialEq)]
enum On {
    Passage {
        quote: String,
        at: usize,
    },
    /// A comment of omp's: what it says there, and where it stands.
    Comment {
        id: String,
        note: String,
        quote: String,
        at: usize,
    },
}

/// What omp was told last, until it shows it.
struct Sent {
    when: Instant,
    /// The form waits for it. Once it gave up, omp may still show it.
    waiting: bool,
    note: String,
    on: On,
    /// The plan and omp's comments at that moment: its own new comment is none of them.
    source: String,
    known: Vec<String>,
}

impl Sent {
    fn is(&self, c: &Noted<'_>, source: &str) -> bool {
        c.note == self.note
            && match &self.on {
                // The same passage may stand in the plan twice. omp moves its comments only when
                // it changes the plan.
                On::Passage { quote, at } => {
                    c.quote == quote
                        && (c.at == *at || source != self.source)
                        && !self.known.iter().any(|id| id == c.id)
                }
                On::Comment { id, .. } => c.id == id,
            }
    }
}

/// What omp's comments mean for the open form.
#[derive(Debug, PartialEq)]
enum Settled {
    /// Nothing is left to write.
    Done,
    /// The comment it changes stands elsewhere: the plan was edited around it.
    Moved { quote: String, at: usize },
    /// The form goes on about something else.
    On(On, Option<&'static str>),
}

struct Noted<'a> {
    id: &'a str,
    quote: &'a str,
    at: usize,
    note: &'a str,
}

fn comments(n: &SNode) -> impl Iterator<Item = Noted<'_>> {
    n.arr("comments").iter().filter_map(|c| {
        let text = |key| c.get(key).and_then(Value::as_str);
        Some(Noted {
            id: text("id")?,
            quote: text("quote")?,
            at: c.get("at").and_then(Value::as_u64).unwrap_or(0) as usize,
            note: text("note").unwrap_or_default(),
        })
    })
}

fn utf16(text: &str) -> usize {
    text.encode_utf16().count()
}

/// The byte `units` UTF-16 units into `text`.
fn byte_at(text: &str, units: usize) -> Option<usize> {
    let mut seen = 0;
    text.char_indices()
        .map(|(i, c)| (i, c.len_utf16()))
        .chain([(text.len(), 0)])
        .find_map(|(i, len)| {
            let here = (seen == units).then_some(i);
            seen += len;
            here
        })
}

/// Where a comment stands: at its offset (UTF-16 units), else at the only place that reads the
/// same. `None` when that is gone, or could be any of several.
fn anchored(source: &str, quote: &str, at: usize) -> Option<Range<usize>> {
    let start = match byte_at(source, at).filter(|&at| source[at..].starts_with(quote)) {
        Some(at) => at,
        None => {
            let first = source.find(quote)?;
            let next = first + quote.chars().next()?.len_utf8();
            (!source[next..].contains(quote)).then_some(first)?
        }
    };
    (!quote.is_empty()).then(|| start..start + quote.len())
}

/// Says of a passage without a place why it has none.
fn adrift(source: &str, quote: &str) -> String {
    if !quote.is_empty() && source.contains(quote) {
        format!("In the plan more than once now: “{quote}”")
    } else {
        format!("No longer in the plan: “{quote}”")
    }
}

/// The shown offset of the `index`th heading.
fn heading_at(drawn: &Drawn, index: usize) -> Option<usize> {
    use pulldown_cmark::{Event, Parser, Tag};
    let range = Parser::new(&drawn.source)
        .into_offset_iter()
        .filter_map(|(e, range)| matches!(e, Event::Start(Tag::Heading { .. })).then_some(range))
        .nth(index)?;
    let shown = drawn.doc.shown_at(&drawn.source, range)?;
    Some(shown.start)
}

impl View {
    /// The projection of `n`. A changed text takes the selection with it; a comment does not.
    fn drawn(&mut self, s: &Snap, n: &SNode) -> Rc<Drawn> {
        let kept = self
            .drawn
            .take()
            .filter(|d| d.fence.same_node(s, n) && d.source == n.text());
        let jump = n.obj("jump");
        let seen = jump.and_then(|j| j.get("n")?.as_u64());
        let first = kept.is_none() && self.jump.is_none();
        let drawn = kept.unwrap_or_else(|| {
            self.selection = None;
            self.drag = None;
            Rc::new(Drawn {
                fence: NodeFence::new(s, n),
                source: n.text().to_owned(),
                doc: Markdown::mapped(n.text()),
            })
        });
        if seen != self.jump {
            self.jump = seen;
            // A plan that opens with a jump was already shown there.
            if !first {
                self.target = jump
                    .and_then(|j| j.get("heading")?.as_u64())
                    .and_then(|i| heading_at(&drawn, usize::try_from(i).ok()?));
            }
        }
        self.drawn = Some(drawn.clone());
        drawn
    }

    fn index(&self, at: Point<Pixels>) -> Option<usize> {
        let away = |p: Pixels, from: Pixels, to: Pixels| (from - p).max(p - to).max(px(0.));
        let hit = self.hits.iter().min_by(|a, b| {
            let key = |h: &Hit| {
                (
                    away(at.y, h.bounds.top(), h.bounds.bottom()),
                    away(at.x, h.bounds.left(), h.bounds.right()),
                )
            };
            key(a)
                .partial_cmp(&key(b))
                .unwrap_or(std::cmp::Ordering::Equal)
        })?;
        Some(hit.start + hit.layout.index_for_position(at).unwrap_or_else(|i| i))
    }

    fn press(&mut self, at: Point<Pixels>) {
        self.selection = self.index(at).map(|i| (i, i));
        self.drag = self.selection.map(|_| (at, false));
    }

    /// Whether the selection moved.
    fn follow(&mut self, at: Point<Pixels>, viewport: Bounds<Pixels>) -> bool {
        let Some((from, moved)) = &mut self.drag else {
            return false;
        };
        if !*moved && (at.x - from.x).abs() < px(3.) && (at.y - from.y).abs() < px(3.) {
            return false;
        }
        *moved = true;
        let y = at.y.max(viewport.top()).min(viewport.bottom());
        let head = self.index(point(at.x, y));
        match (&mut self.selection, head) {
            (Some((_, end)), Some(head)) if *end != head => {
                *end = head;
                true
            }
            _ => false,
        }
    }

    fn selected(&self) -> Option<Range<usize>> {
        let (a, b) = self.selection?;
        (a != b).then(|| a.min(b)..a.max(b))
    }

    /// Where the painted line of `offset` starts being below the text, relative to the document.
    fn spot(&self, offset: usize) -> Option<(Point<Pixels>, Pixels)> {
        let hit = self
            .hits
            .iter()
            .rev()
            .find(|h| h.start <= offset && offset <= h.start + h.layout.len())?;
        let at = hit.layout.position_for_index(offset - hit.start)?;
        Some((at - self.area.origin, hit.layout.line_height()))
    }
}

impl Plan {
    pub(super) fn sync(&mut self, s: &Snap) {
        let gone = |fence: &NodeFence| {
            fence
                .get(s)
                .or_else(|| s.get(fence.id()))
                .is_none_or(|n| n.hidden() || !fence.same_node(s, n))
        };
        if self.menu.as_ref().is_some_and(gone) {
            self.menu = None;
        }
        {
            let mut view = self.view.borrow_mut();
            if view.drawn.as_ref().is_some_and(|d| gone(&d.fence)) {
                *view = View::default();
                self.scroll = ScrollHandle::new();
            }
        }
        let Some(draft) = &self.draft else { return };
        if gone(&draft.fence) {
            self.draft = None;
            self.refocus = true;
        }
    }
}

/// Follows what omp shows of a form about `on` that holds `text`. A form that was sent closes once
/// omp shows that very comment; words written since then become a change of it. When the comment it
/// changes is gone, the words stay and are about the passage.
fn settled(n: &SNode, on: &On, sent: Option<&Sent>, text: &str) -> Option<Settled> {
    let of = |c: &Noted<'_>| On::Comment {
        id: c.id.to_owned(),
        note: c.note.to_owned(),
        quote: c.quote.to_owned(),
        at: c.at,
    };
    if let Some(sent) = sent
        && let Some(c) = comments(n).find(|c| sent.is(c, n.text()))
    {
        return Some(if c.note == text {
            Settled::Done
        } else {
            Settled::On(of(&c), None)
        });
    }
    let On::Comment {
        id,
        note,
        quote,
        at,
    } = on
    else {
        return None;
    };
    match comments(n).find(|c| c.id == id) {
        Some(c) if c.at != *at || c.quote != quote => Some(Settled::Moved {
            quote: c.quote.to_owned(),
            at: c.at,
        }),
        Some(_) => None,
        None if text.is_empty() || text == note => Some(Settled::Done),
        None => Some(Settled::On(
            On::Passage {
                quote: quote.clone(),
                at: *at,
            },
            Some("this comment was removed in the meantime. Save it to add it again."),
        )),
    }
}

/// How far `y` is into the edge of the page that scrolls it during a drag, positive towards
/// its start.
fn past_edge(y: Pixels, page: Bounds<Pixels>) -> Pixels {
    if page.size.height <= px(48.) {
        return px(0.);
    }
    (page.top() + px(18.) - y).max(px(0.)) - (y - (page.bottom() - px(18.))).max(px(0.))
}

impl Deck {
    /// The comment form holds words that are in no comment yet.
    fn unsaved_comment(&self, cx: &App) -> bool {
        self.live.hosted.plan.draft.as_ref().is_some_and(|draft| {
            let text = draft.editor.read(cx).value().trim();
            draft.waiting()
                || !text.is_empty()
                    && !matches!(&draft.on, On::Comment { note, .. } if note == text)
        })
    }

    /// Stops what would act on the plan without the comment being written.
    pub(super) fn plan_waits(&mut self, cx: &App) -> bool {
        let waits = self.unsaved_comment(cx);
        if waits {
            self.desktop.note(UNSAVED);
        }
        waits
    }

    /// As [`Self::plan_waits`], for an action of `n` that ends or replaces the plan on screen.
    pub(super) fn plan_waits_for(&mut self, id: &str, cx: &App) -> bool {
        let doc = self.remote_doc();
        let mut at = doc.get(id);
        while let Some(n) = at {
            if matches!(n.role(), "omp.plan.dock" | REVIEW) {
                return self.plan_waits(cx);
            }
            at = doc.parent_of(&n.id);
        }
        false
    }

    pub(super) fn plan_comment_focused(&self, w: &Window, cx: &App) -> bool {
        (self.live.hosted.plan.draft.as_ref()).is_some_and(|d| d.editor.read(cx).focused(w))
    }

    /// Closes the innermost thing the plan review has open here. False when omp gets the Escape.
    pub(super) fn close_plan_part(&mut self, w: &mut Window, cx: &mut App) -> bool {
        let plan = &mut self.live.hosted.plan;
        if plan.draft.take().is_some() {
            if let Some(focus) = &self.live.remote_focus {
                focus.focus(w, cx);
            }
            return true;
        }
        let mut view = plan.view.borrow_mut();
        view.drag = None;
        let selected = view.selected().is_some();
        view.selection = None;
        plan.menu.take().is_some() || selected
    }

    pub(super) fn copy_plan_selection(&self, cx: &mut App) -> bool {
        let view = self.live.hosted.plan.view.borrow();
        let Some((drawn, range)) = view.drawn.as_ref().zip(view.selected()) else {
            return false;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(drawn.doc.text[range].to_owned()));
        true
    }

    /// The live `doc` node behind `fence`, when it takes comments now.
    fn commentable(&self, uid: u64, fence: &NodeFence) -> Option<&SNode> {
        let doc = self.remote_doc();
        doc.get(fence.id()).filter(|n| {
            self.hosted_input(uid)
                && fence.same_node(doc, n)
                && n.flag("comment")
                && !n.flag("disabled")
                && !self.live.hosted.hides_branch(doc, n)
        })
    }

    fn open_comment(
        &mut self,
        uid: u64,
        fence: &NodeFence,
        on: On,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.commentable(uid, fence).is_none() || self.plan_waits(cx) {
            return;
        }
        let text = match &on {
            On::Passage { .. } => "",
            On::Comment { note, .. } => note,
        };
        let editor =
            cx.new(|cx| Composer::field(text, cx).with_hint("What should change in this passage?"));
        editor.update(cx, |editor, cx| editor.focus(w, cx));
        self.live.hosted.plan.view.borrow_mut().selection = None;
        self.live.hosted.plan.draft = Some(Draft {
            fence: fence.clone(),
            on,
            editor,
            error: None,
            sent: None,
        });
        cx.notify();
    }

    fn comment_on_selection(
        &mut self,
        uid: u64,
        fence: &NodeFence,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let picked = {
            let view = self.live.hosted.plan.view.borrow();
            view.drawn.as_ref().zip(view.selected()).map(|(d, range)| {
                let range = d.doc.source_of(&d.source, range)?;
                let text = &d.source[range.clone()];
                let quote = text.trim();
                let start = range.start + text.len() - text.trim_start().len();
                (!quote.is_empty()).then(|| On::Passage {
                    quote: quote.to_owned(),
                    at: utf16(&d.source[..start]),
                })
            })
        };
        match picked {
            None => {}
            Some(None) => self.desktop.note(
                "This passage has no single place in the plan. Select a little more of it, or use Edit.",
            ),
            Some(Some(On::Passage { quote, .. })) if quote.len() > MAX_QUOTE => self
                .desktop
                .note("That is too much for one comment. Select a shorter passage."),
            Some(Some(on)) => {
                let doc = self.remote_doc();
                let same = doc.get(fence.id()).is_some_and(|n| {
                    (self.live.hosted.plan.draft.as_ref()).is_some_and(|d| d.fence.same_node(doc, n))
                });
                match &mut self.live.hosted.plan.draft {
                    // What is written already is about this passage now.
                    Some(draft) if same && draft.movable() => {
                        draft.on = on;
                        draft.error = None;
                        draft.sent = None;
                        draft.editor.update(cx, |editor, cx| editor.focus(w, cx));
                        self.live.hosted.plan.view.borrow_mut().selection = None;
                    }
                    _ => self.open_comment(uid, fence, on, w, cx),
                }
            }
        }
        cx.notify();
    }

    fn save_comment(&mut self, uid: u64, cx: &mut Context<Self>) {
        let Some(draft) = &self.live.hosted.plan.draft else {
            return;
        };
        if draft.waiting() {
            return;
        }
        let note = draft.editor.read(cx).value().trim().to_owned();
        let (fence, on) = (draft.fence.clone(), draft.on.clone());
        let ready = self.commentable(uid, &fence).map(|n| {
            let (data, on) = message(n, on, &note)?;
            let sent = Sent {
                when: Instant::now(),
                waiting: true,
                note,
                on,
                source: n.text().to_owned(),
                known: comments(n).map(|c| c.id.to_owned()).collect(),
            };
            Ok((data, sent))
        });
        let sent = match ready {
            None => Err("omp's plan review can't take a comment right now. Try again in a moment."),
            Some(Err(why)) => Err(why),
            Some(Ok((data, sent))) => {
                let event = Event::Comment {
                    sf: self.remote_doc().sf.clone(),
                    id: fence.id().to_owned(),
                    data,
                };
                if self.desktop.chat_event(uid, event) {
                    Ok(sent)
                } else {
                    Err("the session's input is busy. Try again in a moment.")
                }
            }
        };
        let Some(draft) = &mut self.live.hosted.plan.draft else {
            return;
        };
        match sent {
            // One sent before may still arrive.
            Err(why) => draft.error = Some(why),
            Ok(sent) => {
                let when = sent.when;
                draft.error = None;
                draft.sent = Some(sent);
                cx.spawn(async move |deck, cx| {
                    cx.background_executor().timer(CONFIRM).await;
                    let _ = deck.update(cx, |d, cx| {
                        let draft = d.live.hosted.plan.draft.as_mut();
                        if let Some(draft) = draft
                            && let Some(sent) = draft.sent.as_mut().filter(|s| s.when == when)
                        {
                            sent.waiting = false;
                            draft.error = Some(
                                "omp has not shown this comment yet. It may still appear: save it again only if it does not.",
                            );
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
        }
        cx.notify();
    }

    fn remove_comment(&mut self, uid: u64, fence: &NodeFence, id: &str, note: &str) {
        let same = (self.commentable(uid, fence))
            .is_some_and(|n| comments(n).any(|c| c.id == id && c.note == note));
        if !same {
            return;
        }
        let event = Event::Uncomment {
            sf: self.remote_doc().sf.clone(),
            id: fence.id().to_owned(),
            comment: id.to_owned(),
        };
        if !self.desktop.chat_event(uid, event) {
            self.desktop
                .note("The session's input is busy. The comment is still there.");
        }
    }

    /// Brings the open form up to what omp shows, see [`settled`].
    pub(super) fn settle_comment(&mut self, cx: &App) {
        let plan = &mut self.live.hosted.plan;
        let Some(draft) = &mut plan.draft else {
            return;
        };
        let doc = self.live.page.as_ref().unwrap_or(&self.live.snap);
        let Some(n) = doc.get(draft.fence.id()) else {
            return;
        };
        let text = draft.editor.read(cx).value().trim();
        match settled(n, &draft.on, draft.sent.as_ref(), text) {
            None => {}
            Some(Settled::Done) => {
                plan.draft = None;
                plan.refocus = true;
            }
            Some(Settled::Moved { quote, at }) => {
                if let On::Comment {
                    quote: q, at: a, ..
                } = &mut draft.on
                {
                    (*q, *a) = (quote, at);
                }
            }
            Some(Settled::On(on, why)) => {
                draft.on = on;
                draft.sent = None;
                draft.error = why;
            }
        }
    }
}

/// The message that saves `note`, and what it is about by now.
fn message(n: &SNode, on: On, note: &str) -> Result<(Comment, On), &'static str> {
    if note.is_empty() {
        return Err("write what should change first.");
    }
    let note = note.to_owned();
    match on {
        On::Passage { quote, at } => {
            let place = anchored(n.text(), &quote, at)
                .map(|place| utf16(&n.text()[..place.start]))
                .and_then(|at| Some((at, u32::try_from(at).ok()?)));
            let (at, sent) = place.ok_or(
                "the plan changed and this passage has no single place in it. Select where it belongs now and press “Move comment here”.",
            )?;
            let data = Comment::Quote {
                quote: quote.clone(),
                at: sent,
                note,
            };
            Ok((data, On::Passage { quote, at }))
        }
        On::Comment {
            ref id,
            note: ref before,
            ..
        } => {
            if !comments(n).any(|c| c.id == id && c.note == before) {
                return Err(
                    "this comment was changed in the meantime. Copy your text and cancel to see it.",
                );
            }
            let data = Comment::Note {
                comment: id.clone(),
                note,
            };
            Ok((data, on))
        }
    }
}

impl Draft {
    fn waiting(&self) -> bool {
        self.sent.as_ref().is_some_and(|sent| sent.waiting)
    }

    /// It is about a passage, which another one can take the place of.
    fn movable(&self) -> bool {
        !self.waiting() && matches!(self.on, On::Passage { .. })
    }
}

fn act(id: impl Into<ElementId>, glyph: &'static str, text: &'static str) -> Stateful<Div> {
    raised_button(id)
        .map(compact)
        .child(icon(glyph).text_size(px(12.5)))
        .child(text)
}

fn tint() -> HighlightStyle {
    HighlightStyle {
        background_color: Some(rgb(GOLD).alpha(0.2).into()),
        ..Default::default()
    }
}

fn within(range: &Range<usize>, part: &Range<usize>) -> Option<Range<usize>> {
    let (start, end) = (range.start.max(part.start), range.end.min(part.end));
    (start < end).then(|| start - part.start..end - part.start)
}

impl Surface<'_> {
    fn on_plan<E: 'static>(
        &self,
        cx: &Context<Deck>,
        fence: &NodeFence,
        run: impl Fn(&mut Deck, u64, &NodeFence, &E, &mut Window, &mut Context<Deck>) + 'static,
    ) -> impl Fn(&E, &mut Window, &mut App) + 'static {
        let (owner, uid, fence) = (cx.weak_entity(), self.uid, fence.clone());
        move |e, w, cx| {
            let _ = owner.update(cx, |d, cx| {
                if d.hosted_input(uid) {
                    run(d, uid, &fence, e, w, cx);
                }
            });
        }
    }

    /// The plan as it reads, with the comments under the lines they are about.
    pub(super) fn commented(
        &self,
        s: &Snap,
        n: &SNode,
        controls: Controls<'_>,
        cx: &Context<Deck>,
    ) -> Div {
        let plan = &self.live.hosted.plan;
        let state = plan.view.clone();
        let mut view = state.borrow_mut();
        let drawn = view.drawn(s, n);
        let (doc, source) = (&drawn.doc, &drawn.source);
        let fence = &drawn.fence;
        let selection = view.selected();
        let bar = (selection.clone())
            .filter(|_| view.drag.is_none() && plan.draft.as_ref().is_none_or(Draft::movable))
            .and_then(|range| {
                let head = view.selection.map_or(range.end, |(_, head)| head);
                view.spot(head)
            })
            .map(|spot| self.comment_bar(spot, &view, fence, cx));
        view.hits.clear();
        drop(view);

        let draft = plan.draft.as_ref().filter(|d| d.fence.same_node(s, n));
        let mut tints = Vec::new();
        let mut cards = Vec::new();
        let mut lost = Vec::new();
        let mut put = |place: Option<Range<usize>>, card: AnyElement| match place
            .and_then(|r| doc.shown_at(source, r))
        {
            Some(shown) if !shown.is_empty() => {
                let last = doc.text.floor_char_boundary(shown.end - 1);
                tints.push(shown);
                cards.push((last, card));
            }
            _ => lost.push(card),
        };
        for (i, c) in comments(n).enumerate() {
            let place = anchored(source, c.quote, c.at);
            let form = draft.filter(|d| matches!(&d.on, On::Comment { id, .. } if id == c.id));
            let lost = place.is_none().then(|| adrift(source, c.quote));
            let card = match form {
                Some(draft) => self.comment_form(draft, lost, fence, cx),
                None => self.comment_card(i, &c, lost, fence, cx),
            };
            put(place, card.into_any_element());
        }
        if let Some((draft, On::Passage { quote, at })) = draft.map(|d| (d, &d.on)) {
            let place = anchored(source, quote, *at);
            let lost = place.is_none().then(|| adrift(source, quote));
            let form = self.comment_form(draft, lost, fence, cx);
            put(place, form.into_any_element());
        }
        tints.sort_by_key(|r| r.start);

        let text = doc.render(controls.cards(cards), |line, text, spans, links, range| {
            let mut marks = (tints.iter().filter_map(|r| within(r, &range)))
                .map(|r| (r, tint()))
                .peekable();
            let spans = if marks.peek().is_some() {
                combine_highlights(spans, marks).collect()
            } else {
                spans
            };
            let spans = match selection.as_ref().and_then(|r| within(r, &range)) {
                Some(picked) => crate::chrome::selected_spans(spans, picked),
                None => spans,
            };
            let styled = StyledText::new(text).with_highlights(spans);
            let layout = styled.layout().clone();
            let (hits, painted) = (state.clone(), layout.clone());
            let line = line.relative().cursor_text().child(styled).child(
                canvas(
                    move |_, _, _| {
                        hits.borrow_mut().hits.push(Hit {
                            start: range.start,
                            bounds: painted.bounds(),
                            layout: painted,
                        });
                    },
                    |_, (), _, _| {},
                )
                .absolute()
                .inset_0(),
            );
            if links.is_empty() {
                (line, layout)
            } else {
                (link_clicks(line, layout.clone(), links), layout)
            }
        });
        column()
            .gap_2()
            .children(lost)
            .child(
                div()
                    .relative()
                    .child(text)
                    .child(self.plan_pointer(fence))
                    .children(bar),
            )
            .on_mouse_down(
                MouseButton::Left,
                self.on_plan(cx, fence, |d, _, fence, e: &MouseDownEvent, w, cx| {
                    let doc = d.remote_doc();
                    if doc.get(fence.id()).is_none_or(|n| !fence.same_node(doc, n)) {
                        return;
                    }
                    if let Some(focus) = &d.live.remote_focus {
                        focus.focus(w, cx);
                    }
                    d.live.hosted.plan.view.borrow_mut().press(e.position);
                    cx.notify();
                }),
            )
    }

    /// Follows a drag over the whole window, scrolls at the edges and does what a jump asks for.
    fn plan_pointer(&self, fence: &NodeFence) -> impl IntoElement + use<> {
        let state = self.live.hosted.plan.view.clone();
        let scroll = self.live.hosted.plan.scroll.clone();
        let (seen, handle) = (state.clone(), scroll.clone());
        let fence = fence.clone();
        let shift = |scroll: &ScrollHandle, by: Pixels, w: &mut Window| {
            let scroll = scroll.clone();
            w.on_next_frame(move |w, _| {
                let at = scroll.offset();
                let y = (at.y + by).max(-scroll.max_offset().y).min(px(0.));
                if y != at.y {
                    scroll.set_offset(point(at.x, y));
                    w.refresh();
                }
            });
        };
        canvas(
            move |bounds, w, _| {
                let mut view = seen.borrow_mut();
                view.area = bounds;
                let Some(at) = view.target.take() else { return };
                if let Some((spot, _)) = view.spot(at) {
                    let y = spot.y + bounds.top();
                    shift(&handle, handle.bounds().top() + px(10.) - y, w);
                }
            },
            move |_, (), w, _| {
                let viewport = scroll.bounds();
                {
                    let mut view = state.borrow_mut();
                    if view.drag.is_none()
                        || view
                            .drawn
                            .as_ref()
                            .is_none_or(|d| d.fence.id() != fence.id())
                    {
                        return;
                    }
                    // The text may have moved under a pointer that stands still.
                    let at = w.mouse_position();
                    if view.follow(at, viewport) {
                        w.request_animation_frame();
                    }
                    let moved = view.drag.is_some_and(|(_, moved)| moved);
                    let by = past_edge(at.y, viewport);
                    if moved && by != px(0.) {
                        shift(&scroll, (by * 0.45).max(px(-48.)).min(px(48.)), w);
                    }
                }
                let page = w.current_view();
                let moving = state.clone();
                w.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    let mut view = moving.borrow_mut();
                    let released = e.pressed_button != Some(MouseButton::Left);
                    // At the edge the page scrolls by itself, once it is drawn again.
                    if released && view.drag.take().is_some()
                        || !released
                            && (view.follow(e.position, viewport)
                                || view.drag.is_some()
                                    && past_edge(e.position.y, viewport) != px(0.))
                    {
                        cx.notify(page);
                    }
                });
                w.on_mouse_event(move |e: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture
                        && e.button == MouseButton::Left
                        && state.borrow_mut().drag.take().is_some()
                    {
                        cx.notify(page);
                    }
                });
            },
        )
        .absolute()
        .inset_0()
    }

    /// Comment and Copy, beside the end of the selection.
    fn comment_bar(
        &self,
        (at, line): (Point<Pixels>, Pixels),
        view: &View,
        fence: &NodeFence,
        cx: &Context<Deck>,
    ) -> Stateful<Div> {
        let moving = self.live.hosted.plan.draft.is_some();
        let size = (if moving { 252. } else { 176. }, 36.);
        let viewport = self.live.hosted.plan.scroll.bounds();
        let bottom = viewport.bottom() - view.area.top();
        let below = at.y + line + px(4.);
        let above = below + px(size.1) > bottom && at.y > px(size.1 + 4.);
        let top = if above { at.y - px(size.1 + 4.) } else { below };
        let left = (at.x - px(size.0 * 0.5))
            .min(view.area.size.width - px(size.0))
            .max(px(0.));
        row()
            .id("plan-selection")
            .absolute()
            .left(left)
            .top(top)
            .occlude()
            .gap_1()
            .p_1()
            .rounded_lg()
            .border_1()
            .border_color(rgb(HOVER_LINE))
            .bg(rgb(PANEL))
            .shadow_lg()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                act(
                    "plan-comment",
                    "\u{e40c}",
                    if moving {
                        "Move comment here"
                    } else {
                        "Comment"
                    },
                )
                .tooltip(crate::inventory::tip(if moving {
                    "Make the comment you are writing about this passage"
                } else {
                    "Say what should change here. omp gets it when you refine the plan"
                }))
                .on_click(self.on_plan(
                    cx,
                    fence,
                    |d, uid, fence, _: &ClickEvent, w, cx| {
                        d.comment_on_selection(uid, fence, w, cx);
                    },
                )),
            )
            .child(
                act("plan-copy", "\u{e09e}", "Copy")
                    .tooltip(crate::inventory::tip("Copy the selected text · Ctrl+C"))
                    .on_click(self.on_plan(cx, fence, |d, _, _, _: &ClickEvent, _, cx| {
                        d.copy_plan_selection(cx);
                        d.live.hosted.plan.view.borrow_mut().selection = None;
                        cx.notify();
                    })),
            )
    }

    fn comment_frame(&self, id: impl Into<ElementId>, edge: Rgba) -> Stateful<Div> {
        column()
            .id(id)
            .w_full()
            .min_w_0()
            .gap_1()
            .px_2()
            .py(px(6.))
            .rounded_md()
            .border_1()
            .border_color(edge)
            .bg(rgb(PANEL))
            // The plan behind it neither selects nor opens for editing.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
    }

    fn comment_card(
        &self,
        i: usize,
        c: &Noted<'_>,
        lost: Option<String>,
        fence: &NodeFence,
        cx: &Context<Deck>,
    ) -> Stateful<Div> {
        let one = On::Comment {
            id: c.id.to_owned(),
            note: c.note.to_owned(),
            quote: c.quote.to_owned(),
            at: c.at,
        };
        let (id, note) = (c.id.to_owned(), c.note.to_owned());
        let tool = |id: &'static str, glyph, tip: &'static str| {
            action::focusable(crate::chrome::icon_button((id, i), glyph))
                .size(px(24.))
                .aria_label(tip)
                .tooltip(crate::inventory::tip(tip))
        };
        self.comment_frame(("plan-comment-card", i), rgb(GOLD).alpha(0.5))
            .children(lost.map(|why| label(why).text_color(rgb(MUTED)).line_clamp(2)))
            .child(
                row()
                    .items_start()
                    .gap_2()
                    .child(
                        icon("\u{e40c}")
                            .flex_none()
                            .text_size(px(14.))
                            .text_color(rgb(GOLD)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .whitespace_normal()
                            .child(c.note.to_owned()),
                    )
                    .child(
                        tool(
                            "plan-comment-edit",
                            desktop::chat_glyph("edit"),
                            "Edit comment",
                        )
                        .on_click(self.on_plan(
                            cx,
                            fence,
                            move |d, uid, fence, _: &ClickEvent, w, cx| {
                                d.open_comment(uid, fence, one.clone(), w, cx);
                            },
                        )),
                    )
                    .child(
                        tool("plan-comment-remove", "\u{e18e}", "Remove comment").on_click(
                            self.on_plan(cx, fence, move |d, uid, fence, _: &ClickEvent, _, cx| {
                                d.remove_comment(uid, fence, &id, &note);
                                cx.notify();
                            }),
                        ),
                    ),
            )
    }

    fn comment_form(
        &self,
        draft: &Draft,
        lost: Option<String>,
        fence: &NodeFence,
        cx: &Context<Deck>,
    ) -> Stateful<Div> {
        let saving = draft.waiting();
        // The words may be needed elsewhere.
        let copy = lost.is_some() || draft.error.is_some();
        self.comment_frame("plan-comment-form", rgb(BLUE))
            .children(lost.map(|why| label(why).text_color(rgb(GOLD)).line_clamp(2)))
            .child(
                div()
                    .capture_action(self.on_plan(
                        cx,
                        fence,
                        |d, uid, _, action: &crate::composer::Edit, _, cx| {
                            if matches!(action, crate::composer::Edit::FollowUp) {
                                cx.stop_propagation();
                                d.save_comment(uid, cx);
                            }
                        },
                    ))
                    .child(draft.editor.clone()),
            )
            .children(draft.error.map(|why| {
                label(format!("Not saved: {why}"))
                    .whitespace_normal()
                    .text_color(rgb(crate::live::DANGER))
            }))
            .child(
                row()
                    .flex_wrap()
                    .gap_1()
                    .child(
                        crate::chrome::accent_button("plan-comment-save")
                            .map(compact)
                            .when(saving, |b| b.opacity(0.56).cursor_not_allowed())
                            .child(if saving { "Saving…" } else { "Save comment" })
                            .on_click(self.on_plan(
                                cx,
                                fence,
                                |d, uid, _, _: &ClickEvent, _, cx| d.save_comment(uid, cx),
                            )),
                    )
                    .child(
                        neutral_button("plan-comment-cancel")
                            .map(compact)
                            .child("Cancel")
                            .on_click(self.on_plan(cx, fence, |d, _, _, _: &ClickEvent, w, cx| {
                                d.close_plan_part(w, cx);
                                cx.notify();
                            })),
                    )
                    .when(copy, |buttons| {
                        buttons.child(
                            neutral_button("plan-comment-copy-text")
                                .map(compact)
                                .child("Copy text")
                                .on_click(self.on_plan(
                                    cx,
                                    fence,
                                    |d, _, _, _: &ClickEvent, _, cx| {
                                        if let Some(draft) = &d.live.hosted.plan.draft {
                                            let text = draft.editor.read(cx).value().to_owned();
                                            cx.write_to_clipboard(ClipboardItem::new_string(text));
                                        }
                                    },
                                )),
                        )
                    })
                    .child(label("Ctrl+Enter saves · Esc cancels")),
            )
    }

    /// omp's plan review: outline and plan scroll on their own, the decision stays in view.
    pub(super) fn plan_review(&self, s: &Snap, n: &SNode, cx: &Context<Deck>) -> Option<Div> {
        if n.role() != REVIEW {
            return None;
        }
        let part = |role: &str| s.find(n, &|c| c.role() == role && !c.hidden());
        let (body, dock) = (part("omp.plan.body")?, part("omp.plan.dock")?);
        Some(
            column()
                .min_h_0()
                .child(
                    div()
                        .flex()
                        .min_h_0()
                        .children(part("omp.plan.toc").map(|toc| {
                            div()
                                .flex()
                                .flex_col()
                                .flex_none()
                                .w(rems(13.5))
                                .min_h_0()
                                .border_r_1()
                                .border_color(rgb(LINE))
                                .p_3()
                                .child(self.omp_node(s, toc, cx))
                        }))
                        .child(
                            div().flex().flex_col().flex_1().min_w_0().min_h_0().child(
                                column()
                                    .id("omp-plan-body")
                                    .min_h_0()
                                    .min_w_0()
                                    .p_3()
                                    .map(crate::scrollbar::vertical)
                                    .track_scroll(&self.live.hosted.plan.scroll)
                                    .child(self.omp_node(s, body, cx)),
                            ),
                        ),
                )
                .child(
                    column()
                        .flex_none()
                        .gap_2()
                        .p_3()
                        .border_t_1()
                        .border_color(rgb(LINE))
                        .child(row().items_end().flex_wrap().gap_2().children(
                            s.kids(dock).filter(|c| !c.hidden()).map(|c| {
                                if c.kind == "spacer" {
                                    div().flex_1()
                                } else {
                                    self.omp_node(s, c, cx)
                                }
                            }),
                        ))
                        .children(
                            part("omp.overlay.hints").map(|hints| self.omp_node(s, hints, cx)),
                        ),
                ),
        )
    }

    /// A button with choices of its own. omp takes a choice as an action of the node.
    pub(super) fn menu(&self, s: &Snap, n: &SNode, cx: &Context<Deck>) -> Div {
        let fence = NodeFence::new(s, n);
        let enabled = !n.flag("disabled");
        let open = enabled
            && (self.live.hosted.plan.menu.as_ref()).is_some_and(|fence| fence.same_node(s, n));
        let id = ("omp-menu", n.ord as usize);
        let text = desktop::prop(n, "text").filter(|t| !t.is_empty());
        let caret = n.flag("caret") || text.is_none();
        let name = n.str("title").or(text.as_deref()).unwrap_or("More choices");
        let button = if n.str("trigger") == Some("primary") {
            crate::chrome::accent_button(id)
        } else {
            raised_button(id)
        }
        .flex_none()
        .aria_expanded(open)
        .aria_label(data::clean(name).into_owned())
        .tooltip(crate::inventory::tip(&data::clean(name)))
        .children(
            n.str("icon")
                .filter(|icon| *icon != "chev" || !caret)
                .map(glyph),
        )
        .children(text.clone())
        .children(caret.then(|| glyph(if open { "chevron-down" } else { "chevron-up" })));
        let button = if enabled {
            action::focusable(button).on_click(self.on_plan(
                cx,
                &fence,
                |d, _, fence, e: &ClickEvent, w, cx| {
                    let doc = d.remote_doc();
                    let Some(n) = fence.get(doc) else { return };
                    let same = |f: &NodeFence| f.same_node(doc, n);
                    let open = d.live.hosted.plan.menu.as_ref().is_some_and(same);
                    d.live.hosted.plan.menu = (!open).then(|| fence.clone());
                    d.return_to_omp(e, w, cx);
                    cx.stop_propagation();
                    cx.notify();
                },
            ))
        } else {
            button.opacity(0.5).cursor_not_allowed()
        };
        let mut body = column().min_w_0().gap_1();
        if open {
            let mut list = column()
                .w(rems(21.))
                .max_w_full()
                .p_1()
                .gap(px(2.))
                .rounded_lg()
                .border_1()
                .border_color(rgb(CONTROL_LINE))
                .bg(rgb(PANEL))
                .shadow_lg();
            for (i, item) in n.arr("items").iter().enumerate() {
                list = list.child(self.menu_item(s, &fence, i, item, cx));
            }
            body = body.child(list);
        }
        body.child(row().child(button))
    }

    fn menu_item(
        &self,
        s: &Snap,
        fence: &NodeFence,
        i: usize,
        item: &Value,
        cx: &Context<Deck>,
    ) -> AnyElement {
        let text = |key: &str| item.get(key).map(desktop::prop_value);
        let Some(id) = item.get("id").and_then(Value::as_str) else {
            let title = item.as_str().map(str::to_owned).or_else(|| text("header"));
            return match title.filter(|title| title != "-") {
                Some(title) => label(title).px_2().pt_1().into_any_element(),
                None => div().h(px(1.)).my_1().bg(rgb(LINE)).into_any_element(),
            };
        };
        let on = item.get("checked") == Some(&Value::Bool(true));
        let choice = item.get("checked").is_some() || item.get("radio").is_some();
        let enabled = !matches!(item.get("disabled"), Some(v) if *v != Value::Bool(false));
        let danger = item.get("danger") == Some(&Value::Bool(true));
        let row = div()
            .id(("omp-menu-item", i))
            .flex()
            .items_start()
            .gap_2()
            .px_2()
            .py_1()
            .rounded_md()
            .border_1()
            .border_color(transparent_black())
            .when(on, crate::chrome::chosen_row)
            .children(choice.then(|| {
                glyph("check")
                    .text_color(rgb(BLUE))
                    .when(!on, |g| g.opacity(0.))
            }))
            .children(item.get("icon").and_then(Value::as_str).map(glyph))
            .child(
                column()
                    .min_w_0()
                    .flex_1()
                    .child(
                        div()
                            .when(danger, |d| d.text_color(rgb(crate::live::DANGER)))
                            .child(text("label").unwrap_or_else(|| id.to_owned())),
                    )
                    .children(text("detail").map(|detail| label(detail).whitespace_normal())),
            );
        if !enabled {
            return row.opacity(0.5).cursor_not_allowed().into_any_element();
        }
        let event = chat_events::action(&s.sf, fence.id(), id);
        action::focusable(row.cursor_pointer().hover(lift))
            .on_click(
                self.on_plan(cx, fence, move |d, uid, fence, e: &ClickEvent, w, cx| {
                    let doc = d.remote_doc();
                    if (fence.get(doc)).is_none_or(|n| d.live.hosted.hides_branch(doc, n))
                        || d.plan_waits_for(fence.id(), cx)
                    {
                        return;
                    }
                    d.live.hosted.plan.menu = None;
                    d.desktop.chat_event(uid, event.clone());
                    d.return_to_omp(e, w, cx);
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{
        On, Plan, Sent, Settled, View, adrift, anchored, byte_at, comments, heading_at, message,
        settled, utf16,
    };
    use crate::omp_screen::{fixture_frame, hosted_fixture};
    use deck_tsp::wire::Comment;
    use serde_json::json;
    use std::prelude::v1::test;

    const PLAN: &str = "Intro 🦉 猫.\n\n## First\n\n- Do **this** now\n\n## Second\n\nDo it.\n";

    #[test]
    fn offsets_count_utf16_units_and_a_moved_or_doubled_passage_is_refused() {
        let quote = "Do **this** now";
        let byte = PLAN.find(quote).unwrap();
        let at = utf16(&PLAN[..byte]);
        // The owl is four bytes, one char and two units; the cat three bytes and one unit.
        assert_eq!(byte - at, 4);
        assert_eq!(byte_at(PLAN, at), Some(byte));
        assert_eq!(byte_at(PLAN, 7), None, "inside the owl");
        assert_eq!(anchored(PLAN, quote, at), Some(byte..byte + quote.len()));

        // Text put in front: found at its new place. Written twice: nobody knows which was meant.
        let moved = format!("New 🦉 line.\n\n{PLAN}");
        let now = byte + "New 🦉 line.\n\n".len();
        assert_eq!(anchored(&moved, quote, at), Some(now..now + quote.len()));
        let doubled = format!("New line.\n\n{PLAN}\n{quote}\n");
        assert_eq!(anchored(&doubled, quote, at), None);
        assert_eq!(
            adrift(&doubled, quote),
            "In the plan more than once now: “Do **this** now”"
        );
        assert_eq!(anchored("Something else.", quote, at), None);
        assert_eq!(adrift(PLAN, "gone"), "No longer in the plan: “gone”");
        assert_eq!(anchored(PLAN, "", 3), None);
    }

    const TWICE: &str = "- Run it.\n- Check.\n- Run it.\n";

    fn passage(at: usize) -> On {
        On::Passage {
            quote: "Run it.".into(),
            at,
        }
    }

    fn comment(id: &str, at: usize, note: &str) -> serde_json::Value {
        json!({"id":id,"quote":"Run it.","at":at,"note":note})
    }

    /// What omp's comments mean for a form about `on` that holds `text`.
    fn settle(
        plan: &str,
        shown: serde_json::Value,
        on: &On,
        sent: Option<&Sent>,
        text: &str,
    ) -> Option<Settled> {
        let (_, snap) = hosted_fixture(json!([
            ["add","doc","main",null,{"id":"doc","k":"doc","p":{
                "comment":true,"text":plan,"comments":shown}}]
        ]));
        settled(snap.get("doc").unwrap(), on, sent, text)
    }

    fn sent(on: On, note: &str, known: &[&str]) -> Sent {
        Sent {
            when: std::time::Instant::now(),
            waiting: true,
            note: note.into(),
            on,
            source: TWICE.into(),
            known: known.iter().map(|id| (*id).to_owned()).collect(),
        }
    }

    #[test]
    fn only_the_new_comment_at_its_own_passage_closes_the_form() {
        let (on, mine) = (passage(21), sent(passage(21), "Why?", &["c1", "c2"]));
        let settle = |plan, shown| settle(plan, shown, &on, Some(&mine), "Why?");
        // The same words were there already, on both passages.
        let old = [comment("c1", 2, "Why?"), comment("c2", 21, "Why?")];
        assert_eq!(settle(TWICE, json!(old)), None);
        // A new one about the other passage is somebody else's.
        let other = json!([old[0], old[1], comment("c3", 2, "Why?")]);
        assert_eq!(settle(TWICE, other), None);
        let new = json!([old[0], old[1], comment("c3", 21, "Why?")]);
        assert_eq!(settle(TWICE, new), Some(Settled::Done));
        // omp moved it along with the plan.
        let edited = format!("Now:\n{TWICE}");
        let moved = json!([comment("c3", 26, "Why?")]);
        assert_eq!(settle(&edited, moved), Some(Settled::Done));
    }

    #[test]
    fn what_is_written_while_a_comment_is_saved_becomes_a_change_of_it() {
        let mut first = sent(passage(21), "Why?", &[]);
        // omp may be late: the form has given up, and its text has gone on.
        for waiting in [true, false] {
            first.waiting = waiting;
            let shown = json!([comment("c1", 21, "Why?")]);
            let Some(Settled::On(on, None)) = settle(
                TWICE,
                shown.clone(),
                &passage(21),
                Some(&first),
                "Why twice?",
            ) else {
                panic!("it was not found");
            };
            assert_eq!(
                on,
                On::Comment {
                    id: "c1".into(),
                    note: "Why?".into(),
                    quote: "Run it.".into(),
                    at: 21
                }
            );
            // Saving again changes that comment and adds none.
            let (_, snap) = hosted_fixture(json!([
                ["add","doc","main",null,{"id":"doc","k":"doc","p":{
                    "comment":true,"text":TWICE,"comments":shown}}]
            ]));
            let doc = snap.get("doc").unwrap();
            let (data, on) = message(doc, on, "Why twice?").unwrap();
            assert!(matches!(data, Comment::Note { comment, .. } if comment == "c1"));
            let second = sent(on.clone(), "Why twice?", &["c1"]);
            let shown = json!([comment("c1", 21, "Why twice?")]);
            assert_eq!(
                settle(TWICE, shown, &on, Some(&second), "Why twice?"),
                Some(Settled::Done)
            );
        }
    }

    #[test]
    fn a_comment_removed_while_it_is_changed_leaves_the_words_with_its_passage() {
        let on = On::Comment {
            id: "c1".into(),
            note: "Why?".into(),
            quote: "Run it.".into(),
            at: 21,
        };
        let (gone, here) = (json!([]), json!([comment("c1", 21, "Why?")]));
        let settle = |shown, sent, text| settle(TWICE, shown, &on, sent, text);
        assert_eq!(settle(here, None, "Why twice?"), None);
        // Nothing was changed yet, so nothing is kept.
        assert_eq!(settle(gone.clone(), None, "Why?"), Some(Settled::Done));
        let mine = sent(on.clone(), "Why twice?", &["c1"]);
        for sent in [None, Some(&mine)] {
            assert!(matches!(
                settle(gone.clone(), sent, "Why twice?"),
                Some(Settled::On(on, Some(_))) if on == passage(21)
            ));
        }
        // It can be saved again where it stood, or nowhere while that is unclear.
        let doc = |plan: &str| {
            hosted_fixture(json!([
                ["add","doc","main",null,{"id":"doc","k":"doc","p":{"comment":true,"text":plan}}]
            ]))
            .1
        };
        let snap = doc(TWICE);
        let (data, _) = message(snap.get("doc").unwrap(), passage(21), "Why twice?").unwrap();
        assert!(matches!(data, Comment::Quote { at: 21, .. }));
        let snap = doc(&format!("Now:\n{TWICE}"));
        assert!(message(snap.get("doc").unwrap(), passage(21), "Why twice?").is_err());
    }

    #[test]
    fn a_new_plan_drops_the_selection_and_only_a_later_jump_scrolls() {
        let (mut mirror, mut snap) = hosted_fixture(json!([
            ["add","doc","main",null,{"id":"doc","k":"doc","p":{
                "comment":true,"text":PLAN,"jump":{"heading":1,"n":4},
                "comments":[{"id":"c1","quote":"Do it.","at":3,"note":"How?"}]}}]
        ]));
        let mut view = View::default();
        let drawn = view.drawn(&snap, snap.get("doc").unwrap());
        assert!(view.target.is_none(), "it opened there");
        let second = drawn.doc.text.find("Second").unwrap();
        assert_eq!(heading_at(&drawn, 1), Some(second));

        view.selection = Some((9, 2));
        fixture_frame(
            &mut mirror,
            &mut snap,
            2,
            json!([["set","doc",{"comments":[],"jump":{"heading":0,"n":5}}]]),
        );
        let same = view.drawn(&snap, snap.get("doc").unwrap());
        assert_eq!(view.selected(), Some(2..9));
        assert_eq!(view.target.take(), same.doc.text.find("First"));

        fixture_frame(
            &mut mirror,
            &mut snap,
            3,
            json!([["set","doc",{"text":"Another plan."}]]),
        );
        view.drawn(&snap, snap.get("doc").unwrap());
        assert_eq!((view.selected(), view.target), (None, None));
    }

    #[test]
    fn everything_open_on_a_plan_goes_with_it() {
        let (mut mirror, mut snap) = hosted_fixture(json!([
            ["add","doc","main",null,{"id":"doc","k":"doc","p":{"comment":true,"text":PLAN,
                "comments":[{"id":"c1","quote":"Do it.","at":3,"note":"How?"},{"note":"no id"}]}}]
        ]));
        let n = snap.get("doc").unwrap();
        assert_eq!(comments(n).map(|c| c.note).collect::<Vec<_>>(), ["How?"]);
        let mut plan = Plan {
            menu: Some(super::NodeFence::new(&snap, n)),
            ..Default::default()
        };
        plan.view.borrow_mut().drawn(&snap, n);
        plan.sync(&snap);
        assert!(plan.menu.is_some() && plan.view.borrow().drawn.is_some());
        fixture_frame(&mut mirror, &mut snap, 2, json!([["del", "doc"]]));
        plan.sync(&snap);
        assert!(plan.menu.is_none() && plan.view.borrow().drawn.is_none());
    }
}
