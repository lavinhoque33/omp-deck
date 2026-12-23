//! Folds an agent's finished steps into one line. Hidden rows keep their list ordinals, so
//! selection, cached heights and search work the same with a run open or closed.
use super::{SNode, Snap, blank, cards, find_source::is_tool};
use crate::{Deck, chrome::*};
use desktop::prop_value;
use gpui::{prelude::*, *};
use std::{collections::BTreeMap, ops::Range};

/// What one transcript row is to the work around it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Part {
    Step(Step),
    /// Nothing to read by itself: a marker, a notice, a turn's totals.
    Carried,
    Break {
        /// Complete, so the work before it is over.
        settled: bool,
        /// When the row was made, in Unix ms.
        at: Option<f64>,
        /// The agent's own words, whose start ends the work before them.
        reply: bool,
    },
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Step {
    /// Counts as a step; a thought only travels with the tools around it.
    pub tool: bool,
    pub live: bool,
    /// Has a picture, which stays in sight when the run is folded.
    pub picture: bool,
    pub failed: bool,
    pub at: Option<f64>,
    pub took: Option<f64>,
    /// Lines added and removed; `None` when an edit does not say.
    pub edits: Option<(u32, u32)>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Summary {
    pub done: bool,
    pub tools: usize,
    pub failed: usize,
    pub edits: Option<(u32, u32)>,
    pub ms: Option<f64>,
    /// The run's first tool row, which names a run of one.
    pub first: usize,
}

#[derive(Clone, Debug, PartialEq)]
struct Run {
    range: Range<usize>,
    /// Drawn with a line above it. One step in progress, or one step nobody folds, needs none.
    line: bool,
    sum: Summary,
}

/// Why a run is not in its default state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kept {
    /// The reader's own choices.
    Open,
    Closed,
    /// Finished while the reader was in it: open until later work folds with the reader away.
    Held,
}

#[derive(Default)]
pub(crate) struct WorkRuns {
    parts: Vec<Part>,
    runs: Vec<Run>,
    kept: BTreeMap<usize, Kept>,
    fold: bool,
}

/// How a row is drawn: `(line above it, whether its own body shows)`.
pub(crate) struct Shown<'a> {
    pub line: Option<(&'a Summary, bool)>,
    pub body: bool,
}

impl WorkRuns {
    pub fn folds(&self) -> bool {
        self.fold
    }

    /// Records what `row` is; whether that changes the runs.
    pub fn set(&mut self, row: usize, part: Part) -> bool {
        match self.parts.get_mut(row) {
            Some(old) if *old == part => false,
            Some(old) => {
                *old = part;
                true
            }
            None => {
                debug_assert_eq!(row, self.parts.len());
                self.parts.push(part);
                true
            }
        }
    }

    pub fn truncate(&mut self, rows: usize) -> bool {
        let shorter = rows < self.parts.len();
        self.parts.truncate(rows);
        shorter
    }

    /// The runs from row `from` on that are not in their default state, by first row.
    pub fn kept(&self, from: usize) -> impl Iterator<Item = (usize, Kept)> + '_ {
        self.kept.range(from..).map(|(row, kept)| (*row, *kept))
    }

    /// Finds the runs again. Rows before `stable` are still the rows they were; `carry` has the
    /// kept states of rows that moved. `held` says whether the reader is busy inside a run.
    pub fn rebuild(
        &mut self,
        fold: bool,
        stable: usize,
        carry: impl IntoIterator<Item = (usize, Kept)>,
        list: &ListState,
        held: impl Fn(&Range<usize>) -> bool,
    ) {
        let was: Vec<_> = self
            .runs
            .iter()
            .take_while(|run| run.range.start < stable)
            .map(|run| (run.range.clone(), run.line, self.closed(run), run.sum.done))
            .collect();
        self.fold = fold;
        self.runs = runs(&self.parts, fold);
        self.kept.retain(|row, _| *row < stable);
        self.kept.extend(carry);
        self.kept.retain(|row, _| {
            self.runs
                .binary_search_by_key(row, |r| r.range.start)
                .is_ok()
        });

        let top = list.logical_scroll_top().item_ix;
        let in_view = |range: &Range<usize>| {
            !list.is_following_tail()
                && range.end > top
                && list
                    .bounds_for_item(range.start)
                    .is_none_or(|b| b.top() < list.viewport_bounds().bottom())
        };
        let busy = |range: &Range<usize>| in_view(range) || held(range);
        let mut released = None;
        for (range, _, _, _) in was.iter().filter(|(_, _, _, done)| !done) {
            let Some(run) = self
                .runs
                .binary_search_by_key(&range.start, |r| r.range.start)
                .ok()
                .map(|at| &self.runs[at])
                .filter(|run| run.sum.done)
            else {
                continue;
            };
            if busy(&run.range) {
                self.kept.entry(range.start).or_insert(Kept::Held);
            } else {
                released = Some(range.start);
            }
        }
        if let Some(before) = released {
            let runs = &self.runs;
            self.kept.retain(|row, kept| {
                *kept != Kept::Held
                    || *row >= before
                    || runs
                        .binary_search_by_key(row, |r| r.range.start)
                        .is_ok_and(|at| busy(&runs[at].range))
            });
        }

        // Only rows drawn differently change height. The row after a run counts: whether it
        // opens the turn (and says who is speaking) depends on the line above it.
        let mut was = was.into_iter().peekable();
        let mut now = self
            .runs
            .iter()
            .take_while(|run| run.range.start < stable)
            .peekable();
        let dirty = |range: Range<usize>| {
            let range = range.start..range.end.min(stable);
            if !range.is_empty() {
                list.remeasure_items(range);
            }
        };
        loop {
            let (a, b) = match (was.peek(), now.peek()) {
                (None, None) => break,
                (Some(a), Some(b)) if a.0.start == b.range.start => (was.next(), now.next()),
                (Some(a), Some(b)) if a.0.start < b.range.start => (was.next(), None),
                (Some(_), None) => (was.next(), None),
                _ => (None, now.next()),
            };
            match (a, b) {
                (Some((range, line, closed, _)), Some(run)) => {
                    let end = range.end.max(run.range.end);
                    if (line, closed) != (run.line, self.closed(run)) {
                        dirty(range.start..end + 1);
                    } else if closed {
                        dirty(range.end.min(run.range.end)..end + 1);
                    }
                }
                (Some((range, line, _, _)), None) if line => dirty(range.start..range.end + 1),
                (None, Some(run)) if run.line => dirty(run.range.start..run.range.end + 1),
                _ => {}
            }
        }
    }

    fn closed(&self, run: &Run) -> bool {
        run.line
            && match self.kept.get(&run.range.start) {
                Some(kept) => *kept == Kept::Closed,
                None => self.fold && run.sum.done,
            }
    }

    fn at(&self, row: usize) -> Option<&Run> {
        let at = self.runs.partition_point(|r| r.range.end <= row);
        self.runs
            .get(at)
            .filter(|run| run.line && run.range.contains(&row))
    }

    pub fn shown(&self, row: usize) -> Shown<'_> {
        let Some(run) = self.at(row) else {
            return Shown {
                line: None,
                body: true,
            };
        };
        let closed = self.closed(run);
        Shown {
            line: (run.range.start == row).then_some((&run.sum, closed)),
            body: !closed || matches!(&self.parts[row], Part::Step(step) if step.picture),
        }
    }

    /// Whether `row` belongs to a run that has a line.
    pub fn lined(&self, row: usize) -> bool {
        self.at(row).is_some()
    }

    pub fn toggle(&mut self, start: usize, list: &ListState) -> bool {
        let Some(run) = self.at(start).filter(|run| run.range.start == start) else {
            return false;
        };
        let range = run.range.clone();
        if self.closed(run) {
            self.kept.insert(start, Kept::Open);
        } else {
            self.kept.insert(start, Kept::Closed);
            if range.contains(&list.logical_scroll_top().item_ix) {
                list.scroll_to(ListOffset {
                    item_ix: start,
                    offset_in_item: px(0.),
                });
            }
        }
        list.remeasure_items(range);
        true
    }

    /// Brings `row` into sight if a closed run hides it.
    pub fn open(&mut self, row: usize, list: &ListState) {
        if let Some(run) = self.at(row)
            && self.closed(run)
        {
            let range = run.range.clone();
            self.kept.insert(range.start, Kept::Open);
            list.remeasure_items(range);
        }
    }

    /// Back to the default state everywhere; the caller measures the whole list again.
    pub fn forget(&mut self) {
        self.kept.clear();
    }
}

fn runs(parts: &[Part], fold: bool) -> Vec<Run> {
    let mut out = Vec::new();
    let mut i = 0;
    // When the row before the run was made: work without its own clock started then.
    let mut since = None;
    while i < parts.len() {
        let start = i;
        let mut end = i;
        let mut sum = Summary {
            done: false,
            tools: 0,
            failed: 0,
            edits: Some((0, 0)),
            ms: None,
            first: i,
        };
        let mut live = false;
        let mut took = 0.;
        let (mut from, mut until) = (None, None::<f64>);
        while let Some(part) = parts.get(i) {
            match part {
                Part::Step(step) => {
                    if step.tool {
                        if sum.tools == 0 {
                            sum.first = i;
                        }
                        sum.tools += 1;
                    }
                    sum.failed += usize::from(step.failed);
                    sum.edits = sum
                        .edits
                        .zip(step.edits)
                        .map(|((a, r), (x, y))| (a.saturating_add(x), r.saturating_add(y)));
                    live |= step.live;
                    took += step.took.unwrap_or(0.);
                    if let Some(at) = step.at {
                        from = from.or(Some(at));
                        let over = at + step.took.unwrap_or(0.);
                        until = Some(until.map_or(over, |u| u.max(over)));
                    }
                    end = i + 1;
                }
                Part::Carried if end > start => {}
                _ => break,
            }
            i += 1;
        }
        if let Some(Part::Break { settled, at, reply }) = parts.get(i) {
            if *reply && let Some(at) = at {
                until = Some(until.map_or(*at, |u| u.max(*at)));
            }
            sum.done = !live && (*settled || i + 1 < parts.len());
        }
        sum.ms = from
            .or(since)
            .zip(until)
            .map(|(from, until)| until - from)
            .or(Some(took))
            .filter(|ms| *ms > 0.);
        if sum.tools > 0 {
            out.push(Run {
                range: start..end,
                line: sum.tools >= 2 || (fold && sum.done),
                sum,
            });
        }
        if i == start || matches!(parts.get(i), Some(Part::Break { .. })) {
            if let Some(Part::Break { at, .. }) = parts.get(i) {
                since = *at;
            }
            i += 1;
        }
    }
    out
}

/// Lines added and removed as a tool's facts say them: `+8 −1`.
fn words(text: &str) -> (u32, u32) {
    let number = |w: &str| {
        w.bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| w.parse::<u32>().ok())
            .flatten()
    };
    text.split(' ').fold((0, 0), |(added, removed), word| {
        if let Some(n) = word.strip_prefix('+').and_then(number) {
            (added + n, removed)
        } else if let Some(n) = word
            .strip_prefix('\u{2212}')
            .or_else(|| word.strip_prefix('-'))
            .and_then(number)
        {
            (added, removed + n)
        } else {
            (added, removed)
        }
    })
}

/// What a top-level row of omp's transcript is.
pub(super) fn part_of(snap: &Snap, n: &SNode) -> Part {
    let settled = Part::Break {
        settled: true,
        at: None,
        reply: false,
    };
    let role = n.role();
    if is_tool(n) || role == "omp.reads" {
        // Questions and embedded views are for the reader, not steps on the way to an answer.
        if n.str("name") == Some("ask")
            || snap
                .find(n, &|c: &SNode| {
                    c.role_under("omp.ask") || c.role_under("omp.embed") || c.role() == "omp.embeds"
                })
                .is_some()
        {
            return settled;
        }
        let mut step = Step {
            tool: true,
            failed: n.str("status") == Some("error"),
            at: n.num("at"),
            took: n.num("took"),
            edits: Some((0, 0)),
            ..Default::default()
        };
        visit(snap, n, &mut step);
        return Part::Step(step);
    }
    if role == "omp.assistant" {
        let mut step = Step {
            at: n.num("at"),
            edits: Some((0, 0)),
            ..Default::default()
        };
        let (mut thought, mut words, mut streams) = (false, false, false);
        for c in snap.kids(n).filter(|c| !blank(snap, c)) {
            if c.role_under("omp.thinking") {
                thought = true;
                step.live |= c.role() == "omp.thinking.live";
                if let Some(took) = c.num("took") {
                    step.took = Some(step.took.unwrap_or(0.) + took);
                }
            } else if !(c.role_under("omp.turn")
                || c.role_under("omp.marker")
                || c.role_under("omp.assistant.request"))
            {
                words = true;
                streams |=
                    c.flag("stream") || snap.find(c, &|m: &SNode| m.flag("stream")).is_some();
            }
        }
        return if words {
            Part::Break {
                settled: !streams && !n.flag("interrupted"),
                at: step.at,
                reply: true,
            }
        } else if thought {
            Part::Step(step)
        } else {
            Part::Carried
        };
    }
    if matches!(
        role,
        "omp.notice.info"
            | "omp.notice.ttsr"
            | "omp.notice.todo"
            | "omp.fleet.receipt"
            | "omp.fleet.sent"
            | "omp.status-block"
            | "omp.diagnostics.late"
    ) || n.role_under("omp.marker")
        || n.role_under("omp.irc")
    {
        Part::Carried
    } else {
        settled
    }
}

/// Adds what a tool and the tools and agents inside it did.
fn visit(snap: &Snap, n: &SNode, step: &mut Step) {
    if n.kind == "image" && n.str("blob").is_some() {
        step.picture = true;
    } else if is_tool(n) {
        step.live |= matches!(n.str("status"), Some("running" | "pending"));
        for meta in n.arr("meta") {
            let (added, removed) = words(&prop_value(meta));
            step.edits = step.edits.map(|(a, r)| (a + added, r + removed));
        }
    }
    for c in snap.kids(n) {
        visit(snap, c, step);
    }
}

fn line_base(
    id: impl Into<ElementId>,
    closed: bool,
    deck: WeakEntity<Deck>,
    action: impl Fn(&mut Deck, &mut Context<Deck>) + 'static,
) -> Stateful<Div> {
    button(id)
        .w_full()
        .min_w_0()
        .py_1()
        .px_2()
        .gap_2()
        .border_color(ink(LINE))
        .bg(ink(PANEL))
        .child(icon(if closed { "\u{e06f}" } else { "\u{e06d}" }).flex_none())
        .on_navigate(move |_, _, cx| {
            cx.stop_propagation();
            let _ = deck.update(cx, |d, cx| action(d, cx));
        })
}

/// The line above a run of tools inside one reply or agent.
pub(super) fn nested_line(
    id: impl Into<ElementId>,
    count: usize,
    closed: bool,
    deck: WeakEntity<Deck>,
    action: impl Fn(&mut Deck, &mut Context<Deck>) + 'static,
) -> Stateful<Div> {
    line_base(id, closed, deck, action).child(
        label(format!("{count} steps"))
            .truncate()
            .text_color(ink(INK)),
    )
}

/// The line above a run. `name` names a run of one step.
pub(crate) fn line(
    id: impl Into<ElementId>,
    sum: &Summary,
    name: String,
    closed: bool,
    deck: WeakEntity<Deck>,
    action: impl Fn(&mut Deck, &mut Context<Deck>) + 'static,
) -> Stateful<Div> {
    let steps = if sum.tools == 1 {
        name
    } else {
        format!("{} steps", sum.tools)
    };
    let fact = |text: String, tone: u32| label(text).flex_none().text_color(ink(tone));
    let worked = sum
        .done
        .then(|| sum.ms.map(|ms| format!("Worked for {}", cards::fmt_ms(ms))))
        .flatten();
    let lead = worked.is_none();
    line_base(id, closed, deck, action)
        .children(worked.map(|text| fact(text, INK)))
        .child(
            label(steps)
                .min_w_0()
                .truncate()
                .text_color(ink(if lead { INK } else { MUTED })),
        )
        .children(
            sum.edits
                .filter(|(added, removed)| added + removed > 0)
                .map(|(added, removed)| {
                    row()
                        .flex_none()
                        .gap_1()
                        .child(fact(format!("+{added}"), TEAL))
                        .child(fact(format!("\u{2212}{removed}"), super::DANGER))
                }),
        )
        .when(sum.failed > 0, |line| {
            line.child(fact(format!("{} failed", sum.failed), super::DANGER))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    const START: f64 = 1_000_000.;

    fn tool(at: f64, took: f64) -> Part {
        Part::Step(Step {
            tool: true,
            at: Some(START + at),
            took: Some(took),
            edits: Some((0, 0)),
            ..Default::default()
        })
    }

    fn running(at: f64) -> Part {
        Part::Step(Step {
            tool: true,
            live: true,
            at: Some(START + at),
            edits: Some((0, 0)),
            ..Default::default()
        })
    }

    fn thought(at: f64) -> Part {
        Part::Step(Step {
            at: Some(START + at),
            edits: Some((0, 0)),
            ..Default::default()
        })
    }

    fn user() -> Part {
        Part::Break {
            settled: true,
            at: None,
            reply: false,
        }
    }

    fn answer(at: f64, settled: bool) -> Part {
        Part::Break {
            settled,
            at: Some(START + at),
            reply: true,
        }
    }

    /// A list that shows its end, as a conversation opens.
    fn list(rows: usize) -> ListState {
        let list = ListState::new(rows, ListAlignment::Bottom, px(100.));
        list.set_follow_mode(FollowMode::Tail);
        list
    }

    struct Reader {
        work: WorkRuns,
        list: ListState,
    }

    impl Reader {
        fn new(parts: &[Part]) -> Self {
            let mut reader = Self {
                work: WorkRuns::default(),
                list: list(0),
            };
            reader.show(parts, |_| false);
            reader
        }

        fn show(&mut self, parts: &[Part], held: impl Fn(&Range<usize>) -> bool) {
            let stable = self.work.parts.len().min(parts.len());
            self.list
                .splice(stable..self.list.item_count(), parts.len() - stable);
            self.work.truncate(parts.len());
            for (i, part) in parts.iter().enumerate() {
                self.work.set(i, part.clone());
            }
            self.work.rebuild(true, stable, [], &self.list, held);
        }

        /// The rows whose bodies show.
        fn bodies(&self) -> Vec<usize> {
            (0..self.work.parts.len())
                .filter(|i| self.work.shown(*i).body)
                .collect()
        }

        fn line(&self, row: usize) -> Option<&Summary> {
            self.work.shown(row).line.map(|(sum, _)| sum)
        }
    }

    #[test]
    fn work_folds_once_the_answer_after_it_is_complete() {
        let mut parts = vec![
            user(),
            thought(0.),
            tool(400., 600.),
            tool(1_000., 2_000.),
            answer(4_000., false),
        ];
        let mut reader = Reader::new(&parts[..4]);
        assert_eq!(reader.bodies(), [0, 1, 2, 3]);
        assert!(!reader.line(1).unwrap().done);

        reader.show(&parts, |_| false);
        assert_eq!(reader.bodies(), [0, 1, 2, 3, 4], "the answer still streams");

        parts[4] = answer(4_000., true);
        reader.show(&parts, |_| false);
        assert_eq!(reader.bodies(), [0, 4]);
        let sum = reader.line(1).unwrap();
        assert_eq!((sum.tools, sum.done, sum.ms), (2, true, Some(4_000.)));
    }

    #[test]
    fn interrupted_work_stays_open_until_the_next_prompt() {
        let mut parts = vec![user(), tool(0., 10.), tool(20., 5_000.), Part::Carried];
        let mut reader = Reader::new(&parts);
        assert_eq!(reader.bodies(), [0, 1, 2, 3]);
        parts.push(user());
        reader.show(&parts, |_| false);
        // A trailing footer is not part of the work.
        assert_eq!(reader.bodies(), [0, 3, 4]);
        assert_eq!(reader.line(1).unwrap().ms, Some(5_020.));

        // An interrupted answer does not end the work either.
        let mut cut = vec![user(), tool(0., 10.), answer(500., false)];
        let mut reader = Reader::new(&cut);
        assert_eq!(reader.bodies(), [0, 1, 2]);
        cut.push(user());
        reader.show(&cut, |_| false);
        assert_eq!(reader.bodies(), [0, 2, 3]);
    }

    #[test]
    fn a_background_agent_keeps_its_run_open_until_it_ends() {
        let mut parts = vec![user(), running(0.), tool(5., 5.), answer(50., true), user()];
        let mut reader = Reader::new(&parts);
        assert_eq!(reader.bodies(), [0, 1, 2, 3, 4]);
        parts[1] = tool(0., 9_000.);
        reader.show(&parts, |_| false);
        assert_eq!(reader.bodies(), [0, 3, 4]);
    }

    #[test]
    fn one_step_gets_a_line_only_when_folded_and_a_lone_thought_never_does() {
        let one = Reader::new(&[user(), tool(0., 900.), answer(1_000., true)]);
        assert_eq!(one.line(1).unwrap().tools, 1);
        let active = Reader::new(&[user(), tool(0., 900.)]);
        assert!(active.line(1).is_none());
        let thinks = Reader::new(&[user(), thought(0.), answer(1_000., true)]);
        assert_eq!(thinks.bodies(), [0, 1, 2]);

        let mut plain = Reader::new(&[user(), tool(0., 900.), answer(1_000., true)]);
        plain
            .work
            .rebuild(false, 3, [], &plain.list, |_: &Range<usize>| false);
        assert!(plain.line(1).is_none());
        assert_eq!(plain.bodies(), [0, 1, 2]);
    }

    #[test]
    fn pictures_stay_in_sight_and_totals_say_what_changed() {
        let step = |edits, failed, picture| {
            Part::Step(Step {
                tool: true,
                edits,
                failed,
                picture,
                ..Default::default()
            })
        };
        let reader = Reader::new(&[
            step(Some((3, 1)), false, false),
            step(Some((2, 0)), true, true),
            answer(0., true),
        ]);
        assert_eq!(reader.bodies(), [1, 2]);
        let sum = reader.line(0).unwrap();
        assert_eq!((sum.edits, sum.failed, sum.ms), (Some((5, 1)), 1, None));

        // One edit that does not say how much it changed leaves the total unsaid.
        let reader = Reader::new(&[
            step(Some((3, 1)), false, false),
            step(None, false, false),
            answer(0., true),
        ]);
        assert_eq!(reader.line(0).unwrap().edits, None);
    }

    #[test]
    fn the_readers_choice_outlives_later_work() {
        let mut parts = vec![
            user(),
            tool(0., 1.),
            tool(1., 1.),
            answer(3., true),
            user(),
            tool(10., 1.),
        ];
        let mut reader = Reader::new(&parts);
        let list = reader.list.clone();
        assert!(reader.work.toggle(1, &list));
        assert_eq!(reader.bodies(), [0, 1, 2, 3, 4, 5]);
        parts.push(answer(12., true));
        reader.show(&parts, |_| false);
        assert_eq!(reader.bodies(), [0, 1, 2, 3, 4, 6]);
        assert!(reader.work.toggle(1, &list));
        assert_eq!(reader.bodies(), [0, 3, 4, 6]);
        // Search and jumps open what hides their target.
        reader.work.open(5, &list);
        assert_eq!(reader.bodies(), [0, 3, 4, 5, 6]);
    }

    #[test]
    fn work_does_not_fold_under_the_reader() {
        let mut parts = vec![user(), tool(0., 1.), tool(1., 1.)];
        let mut reader = Reader::new(&parts);
        parts.push(answer(3., true));
        reader.show(&parts, |run| run.contains(&2));
        assert_eq!(reader.bodies(), [0, 1, 2, 3]);

        // It folds with later work, once the reader is out of it.
        parts.extend([user(), tool(10., 1.)]);
        reader.show(&parts, |_| false);
        assert_eq!(reader.bodies(), [0, 1, 2, 3, 4, 5]);
        parts.push(answer(12., true));
        reader.show(&parts, |_| false);
        assert_eq!(reader.bodies(), [0, 3, 4, 6]);
    }

    #[test]
    fn a_reader_who_scrolled_into_the_work_keeps_it_open() {
        let mut parts = vec![user(), tool(0., 1.), tool(1., 1.)];
        let mut reader = Reader::new(&parts);
        reader.list.scroll_to(ListOffset {
            item_ix: 2,
            offset_in_item: px(0.),
        });
        parts.push(answer(3., true));
        reader.show(&parts, |_| false);
        assert_eq!(reader.bodies(), [0, 1, 2, 3]);
        // Work above what is on screen folds without moving it.
        let mut parts = vec![user(), tool(0., 1.), tool(1., 1.), answer(3., false)];
        let mut reader = Reader::new(&parts);
        reader.list.scroll_to(ListOffset {
            item_ix: 3,
            offset_in_item: px(0.),
        });
        parts[3] = answer(3., true);
        reader.show(&parts, |_| false);
        assert_eq!(reader.bodies(), [0, 3]);
        assert_eq!(reader.list.logical_scroll_top().item_ix, 3);
    }

    #[test]
    fn change_words_read_both_minus_signs_and_ignore_other_facts() {
        assert_eq!(words("+184 \u{2212}41 · 11m24s · $0.58"), (184, 41));
        assert_eq!(words("+3 -1"), (3, 1));
        assert_eq!(words("4 lines -v +x"), (0, 0));
    }

    fn part(node: serde_json::Value) -> Part {
        let id = node["id"].clone();
        let live = cards::tests::conversation(serde_json::json!([["add", id, "main", null, node]]));
        let main = live.snap.region("main").unwrap();
        part_of(&live.snap, live.snap.kids(main).next().unwrap())
    }

    #[test]
    fn rows_of_omps_transcript_are_read_as_work_or_as_words() {
        use serde_json::json;
        let edit = part(json!({"id":"e","k":"tool","p":{
            "name":"task","status":"done","at":5.0,"took":3.0,"meta":["+4 \u{2212}2"]},
            "c":[{"id":"e/a","k":"agent","p":{"status":"running"},
                "c":[{"id":"e/a/t","k":"tool","p":{"status":"done","meta":["+1 \u{2212}0"]}}]}]}));
        let Part::Step(step) = edit else {
            panic!("{edit:?}")
        };
        assert!(step.tool && step.live && !step.picture);
        assert_eq!(step.edits, Some((5, 2)));

        let thinks = part(
            json!({"id":"a","k":"col","p":{"role":"omp.assistant","at":1.0},"c":[
            {"id":"a/k","k":"section","p":{"role":"omp.thinking","took":40.0},
             "c":[{"id":"a/k/b","k":"md","p":{"text":"hm"}}]},
            {"id":"a/u","k":"row","p":{"role":"omp.turn.usage"},
             "c":[{"id":"a/u/t","k":"text","p":{"text":"1s"}}]}]}),
        );
        assert!(matches!(thinks, Part::Step(step) if !step.tool && step.took == Some(40.)));

        let reply = |extra: serde_json::Value| {
            let mut p = json!({"role":"omp.assistant","at":1.0});
            p.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            part(json!({"id":"a","k":"col","p":p,"c":[
                {"id":"a/t","k":"md","p":{"text":"Done.","stream":extra.get("s").is_some()}}]}))
        };
        let settled = |part: &Part| {
            matches!(
                part,
                Part::Break {
                    settled: true,
                    reply: true,
                    ..
                }
            )
        };
        assert!(settled(&reply(json!({}))));
        assert!(!settled(&reply(json!({"s":1}))));
        assert!(!settled(&reply(json!({"interrupted":true}))));

        // A question stays on screen, whatever tool asks it.
        assert!(matches!(
            part(json!({"id":"q","k":"tool","p":{"name":"ask","status":"done"}})),
            Part::Break { settled: true, .. }
        ));
        assert!(matches!(
            part(json!({"id":"n","k":"card","p":{"role":"omp.notice.error"},
                "c":[{"id":"n/t","k":"text","p":{"text":"boom"}}]})),
            Part::Break { .. }
        ));
    }
}
