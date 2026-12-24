//! The Files panel: a search of the project's files by text or name, and one file to read. It is
//! in the place beside the conversation, and nothing in it changes a file.

use std::{collections::HashSet, ops::Range, path::PathBuf};

use desktop::{
    files::{FilesQuery, FilesView, Results},
    source::{self, Find},
};
use gpui::{prelude::*, *};

use crate::{
    Deck,
    chrome::{ink as rgb, *},
    inventory::tip,
    search::{Changed, Search},
};

mod page;

use page::Page;

const ROW: Pixels = px(23.);

/// A row of the results; the numbers are indices into them.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Row {
    File(usize),
    Hit(usize),
    Name(usize),
}

#[derive(Default)]
pub(super) struct FilesPane {
    query: Option<Entity<Search>>,
    focus: Option<FocusHandle>,
    /// The folder and the request for the field this was drawn for.
    dir: PathBuf,
    seek: u64,
    rows: Vec<Row>,
    /// The results and the folding `rows` is of.
    rows_of: Option<u64>,
    folded: HashSet<usize>,
    /// Index into `rows` of the row Enter opens.
    cursor: Option<usize>,
    list: UniformListScrollHandle,
    page: Page,
}

impl FilesPane {
    fn typing(&self, w: &Window, cx: &App) -> bool {
        self.query.as_ref().is_some_and(|q| q.read(cx).focused(w))
    }

    /// Forgets what was drawn, but not which requests for the field were met.
    pub(super) fn reset(&mut self) {
        *self = Self {
            seek: self.seek,
            ..Self::default()
        };
    }

    /// Ends whatever the mouse was doing; true when that changes what is drawn.
    pub(super) fn end_drag(&mut self) -> bool {
        self.page.end_drag()
    }

    pub(super) fn clear_selection(&mut self) -> bool {
        self.page.clear_selection()
    }

    fn sync_rows(&mut self, view: &FilesView) {
        if self.rows_of == Some(view.results_turn) {
            return;
        }
        if self.rows_of.is_some() {
            self.folded.clear();
        }
        self.rows_of = Some(view.results_turn);
        self.build_rows(&view.results);
        self.cursor = self.rows.iter().position(openable);
        self.list.scroll_to_item(0, ScrollStrategy::Top);
    }

    fn build_rows(&mut self, results: &Results) {
        self.rows.clear();
        match results {
            Results::Text(found) => {
                let mut last = None;
                for (i, hit) in found.hits.iter().enumerate() {
                    if last != Some(hit.file) {
                        last = Some(hit.file);
                        self.rows.push(Row::File(hit.file));
                    }
                    if !self.folded.contains(&hit.file) {
                        self.rows.push(Row::Hit(i));
                    }
                }
            }
            Results::Names(found) => self.rows.extend((0..found.names.len()).map(Row::Name)),
            Results::Idle | Results::Failed(_) => {}
        }
    }

    fn step(&mut self, down: bool) {
        let from = self.cursor;
        let next = if down {
            let start = from.map_or(0, |i| i + 1);
            (start..self.rows.len()).find(|&i| openable(&self.rows[i]))
        } else {
            (0..from.unwrap_or(0))
                .rev()
                .find(|&i| openable(&self.rows[i]))
        };
        if let Some(next) = next {
            self.cursor = Some(next);
            self.list
                .scroll_to_item_strict(next, ScrollStrategy::Nearest);
        }
    }
}

fn openable(row: &Row) -> bool {
    !matches!(row, Row::File(_))
}

/// `text` with `hits` standing out.
fn marked(text: String, hits: impl Iterator<Item = Range<usize>>) -> StyledText {
    StyledText::new(text).with_highlights(
        hits.map(|range| {
            (
                range,
                HighlightStyle {
                    color: Some(rgb(INK).into()),
                    background_color: Some(rgb(GOLD).alpha(0.28).into()),
                    font_weight: Some(FontWeight::SEMIBOLD),
                    ..Default::default()
                },
            )
        })
        .collect::<Vec<_>>(),
    )
}

/// `path` as its name and the folders above it.
fn parts(path: &str) -> (&str, &str) {
    match path.rsplit_once('/') {
        Some((folders, name)) => (name, folders),
        None => (path, ""),
    }
}

fn message(glyph: &'static str, title: &'static str, text: impl Into<SharedString>) -> Div {
    column()
        .flex_1()
        .items_center()
        .justify_center()
        .gap_2()
        .p_4()
        .child(icon(glyph).text_size(px(28.)).text_color(rgb(MUTED)))
        .child(heading(title))
        .child(
            label(text)
                .max_w(px(420.))
                .whitespace_normal()
                .text_center(),
        )
}

impl Deck {
    pub(super) fn close_files(&mut self, cx: &mut Context<Self>) {
        if self.desktop.files().is_some() {
            self.desktop.run_command_id("view.files");
        }
        self.side.close();
        self.files.reset();
        self.request_focus = true;
        cx.notify();
    }

    /// Whether keys without an app command belong to the panel.
    pub(super) fn files_have_keys(&self, w: &Window, cx: &App) -> bool {
        self.desktop.files().is_some()
            && (self.side.expanded
                || (self.files.focus.as_ref()).is_some_and(|f| f.contains_focused(w, cx)))
    }

    /// The shortcut that opened the panel: back to its field, or away from it.
    pub(super) fn press_files(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.files.typing(w, cx) {
            self.close_files(cx);
        } else if let Some(query) = &self.files.query {
            query.update(cx, |q, cx| q.focus_and_select(w, cx));
            cx.notify();
        }
    }

    fn focus_file(&self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(focus) = &self.files.focus {
            focus.focus(w, cx);
        }
    }

    /// The panel's own keys. The others go on to the field that has the focus.
    pub(super) fn files_key(&mut self, k: &Keystroke, w: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.desktop.files() else {
            return;
        };
        let typing = self.files.typing(w, cx);
        let composing =
            |field: &Option<Entity<Search>>| field.as_ref().is_some_and(|f| f.read(cx).composing());
        if composing(&self.files.query) || self.files.page.composing(cx) {
            return;
        }
        let reading = view.reading;
        let m = k.modifiers;
        let primary = m.control || m.platform;
        let bare = !primary && !m.alt;
        let plain = bare && !m.shift;
        match k.key.as_str() {
            "enter" if typing && plain => self.open_from_field(w, cx),
            "down" | "up" if plain && (typing || !reading) => {
                if reading {
                    self.desktop.files_reading(false);
                } else {
                    self.files.step(k.key == "down");
                }
            }
            "enter" if plain && !reading => self.open_cursor(w, cx),
            "escape" if !typing && reading && self.files.page.escape(w, cx) => {
                self.focus_file(w, cx);
            }
            "escape" if !typing && reading && !self.files.rows.is_empty() => {
                self.desktop.files_reading(false);
            }
            "escape" => self.close_files(cx),
            _ if reading && !typing && self.page_key(k, w, cx) => {}
            "f" if primary && !m.alt && !m.shift && !reading => {
                if let Some(query) = &self.files.query {
                    query.update(cx, |q, cx| q.focus_and_select(w, cx));
                }
            }
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// Enter in the field: a place like `src/app.rs:12` goes there, anything else opens the
    /// chosen result.
    fn open_from_field(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let (Some(view), Some(query)) = (self.desktop.files(), &self.files.query) else {
            return;
        };
        let text = query.read(cx).value().trim().to_owned();
        // `:12` is a line of the file on screen.
        let line = text.strip_prefix(':').and_then(|n| n.parse::<u32>().ok());
        if let (Some(line), Some(file)) = (line, &view.file) {
            let path = file.path.clone();
            self.desktop.show_file(path, Some(line));
            self.focus_file(w, cx);
        } else if self.desktop.files_go(&text) {
            self.focus_file(w, cx);
        } else {
            self.open_cursor(w, cx);
        }
    }

    fn open_cursor(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(&row) = self.files.cursor.and_then(|i| self.files.rows.get(i)) {
            self.open_row(row);
            self.focus_file(w, cx);
        }
    }

    fn open_row(&mut self, row: Row) {
        let Some(view) = self.desktop.files() else {
            return;
        };
        let (path, line, find) = match (row, &view.results) {
            (Row::Hit(i), Results::Text(found)) => {
                let hit = &found.hits[i];
                (
                    found.paths[hit.file].clone(),
                    Some(hit.line),
                    Some(view.query.find.clone()),
                )
            }
            (Row::Name(i), Results::Names(found)) => (
                found.names[i].path.clone(),
                source::place(&view.query.find.text).1,
                None,
            ),
            _ => return,
        };
        self.desktop.files_show(&path, line);
        if let Some(find) = find {
            self.files.page.look_for(find);
        }
    }

    /// Asks for what the field and the switches say now.
    fn ask_files(&mut self, change: impl FnOnce(&mut FilesQuery), cx: &mut Context<Self>) {
        let (Some(view), Some(query)) = (self.desktop.files(), &self.files.query) else {
            return;
        };
        let mut next = view.query.clone();
        next.find.text = query.read(cx).value().to_owned();
        change(&mut next);
        self.desktop.files_query(next);
        cx.notify();
    }

    /// A switch beside the field: the typing goes on in the field.
    fn switch_files(
        &mut self,
        change: impl FnOnce(&mut FilesQuery),
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ask_files(change, cx);
        if let Some(query) = &self.files.query {
            query.update(cx, |q, cx| q.focus(w, cx));
        }
    }

    /// Takes the newest folder, results and file over into the panel's own parts.
    fn sync_files(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.desktop.files() else {
            return;
        };
        let ui = &mut self.files;
        let field = ui.query.get_or_insert_with(|| {
            let field = cx.new(|cx| Search::new("Search this project, or type a path:line", cx));
            cx.subscribe(&field, |d, _, _: &Changed, cx| d.ask_files(|_| {}, cx))
                .detach();
            field
        });
        if ui.dir != view.dir {
            ui.dir = view.dir.clone();
            field.update(cx, |f, cx| f.populate(&view.query.find.text, cx));
        }
        if ui.seek != view.seek {
            ui.seek = view.seek;
            field.update(cx, |f, cx| f.focus_and_select(w, cx));
            self.request_focus = false;
        }
        ui.sync_rows(view);
        self.sync_file(cx);
    }

    fn files_header(&self, view: &FilesView, cx: &Context<Self>) -> Div {
        let expanded = self.side.expanded;
        let pinned = view.pinned;
        let folder = view.dir.file_name().map_or_else(
            || view.dir.display().to_string(),
            |n| n.to_string_lossy().into(),
        );
        row()
            .gap_2()
            .child(icon("\u{e0cb}").text_color(rgb(BLUE)))
            .child(heading("Files"))
            .child(
                info_badge(folder)
                    .max_w(px(220.))
                    .truncate()
                    .id("files-folder")
                    .tooltip(tip(&view.dir.display().to_string())),
            )
            .child(div().flex_1())
            .child(
                choice("files-pin", pinned)
                    .px(px(6.))
                    .py(px(3.))
                    .child(icon(if pinned { "\u{e2b6}" } else { "\u{e259}" }))
                    .tooltip(tip(if pinned {
                        "Follow the active tab's folder again"
                    } else {
                        "Stay with this folder and file when you switch tabs"
                    }))
                    .on_click(cx.listener(move |d, _, _, cx| {
                        d.desktop.files_pin(!pinned);
                        cx.notify();
                    })),
            )
            .child(
                raised_button("files-expand")
                    .px(px(6.))
                    .py(px(3.))
                    .child(if expanded { "Dock" } else { "Expand" })
                    .on_click(cx.listener(move |d, _, w, cx| {
                        d.side.expanded = !expanded;
                        d.focus_file(w, cx);
                        cx.notify();
                    })),
            )
            .child(
                icon_button("files-close", "\u{e1b2}")
                    .size(px(26.))
                    .tooltip(tip("Close (Escape)"))
                    .on_click(cx.listener(|d, _, _, cx| d.close_files(cx))),
            )
    }

    fn files_bar(&self, view: &FilesView, cx: &Context<Self>) -> Div {
        let find = &view.query.find;
        let names = view.query.names;
        let switch = |id: &'static str,
                      face: &'static str,
                      hint: &'static str,
                      on: bool,
                      flip: fn(&mut Find)| {
            choice(id, on)
                .flex_none()
                .px(px(6.))
                .py(px(3.))
                .font_family("JetBrains Mono")
                .child(face)
                .tooltip(tip(hint))
                .on_click(cx.listener(move |d, _, w, cx| {
                    d.switch_files(|query| flip(&mut query.find), w, cx);
                }))
        };
        let mode = |id: &'static str, title: &'static str, by_name: bool| {
            choice(id, names == by_name)
                .flex_none()
                .px_2()
                .py(px(3.))
                .child(title)
                .on_click(cx.listener(move |d, _, w, cx| {
                    d.switch_files(|query| query.names = by_name, w, cx);
                }))
        };
        row()
            .gap_1()
            .flex_wrap()
            .child(
                div()
                    .flex_1()
                    .min_w(px(190.))
                    .children(self.files.query.clone()),
            )
            .child(mode("files-by-text", "Text", false))
            .child(mode("files-by-name", "Names", true))
            .when(!names, |r| {
                r.child(switch(
                    "files-case",
                    "Aa",
                    "Match upper and lower case",
                    find.case,
                    |f| f.case ^= true,
                ))
                .child(switch(
                    "files-word",
                    "\\b",
                    "Match whole words",
                    find.word,
                    |f| f.word ^= true,
                ))
                .child(switch(
                    "files-regex",
                    ".*",
                    "Use a regular expression",
                    find.regex,
                    |f| f.regex ^= true,
                ))
            })
    }

    /// What the results are, in words.
    fn files_status(view: &FilesView) -> Option<String> {
        let plural = |n: usize, one: &str, many: &str| match n {
            1 => format!("1 {one}"),
            n => format!("{n} {many}"),
        };
        Some(match &view.results {
            Results::Text(found) => {
                let mut text = format!(
                    "{} in {}",
                    plural(found.hits.len(), "line", "lines"),
                    plural(found.paths.len(), "file", "files")
                );
                if found.more {
                    text.push_str(" · there are more: narrow the search");
                }
                if found.skipped > 0 {
                    text.push_str(&format!(
                        " · {} too large to search",
                        plural(found.skipped, "file", "files")
                    ));
                }
                text
            }
            Results::Names(found) => {
                let mut text = plural(found.total, "file", "files");
                if found.names.len() < found.total {
                    text.push_str(&format!(" · the first {} are listed", found.names.len()));
                }
                if found.more {
                    text.push_str(" · the folder has more than are listed here");
                }
                text
            }
            Results::Idle | Results::Failed(_) => return None,
        })
    }

    fn files_results(&self, view: &FilesView, cx: &Context<Self>) -> Div {
        let status = row()
            .flex_shrink_0()
            .h(px(24.))
            .gap_2()
            .px_2()
            .when(view.searching, |r| r.child(busy_ring()))
            .children(Self::files_status(view).map(|text| label(text).min_w_0().truncate()))
            .child(div().flex_1())
            .when(view.file.is_some(), |r| {
                r.child(
                    raised_button("files-forward")
                        .map(compact)
                        .child("Back to the file")
                        .on_click(cx.listener(|d, _, _, cx| {
                            d.desktop.files_reading(true);
                            cx.notify();
                        })),
                )
            });
        let body = if self.files.rows.is_empty() {
            match &view.results {
                Results::Failed(why) => message(
                    "\u{e151}",
                    "This expression cannot be searched for",
                    why.clone(),
                ),
                _ if view.searching => message("\u{e151}", "Searching…", ""),
                Results::Idle => message(
                    "\u{e0cb}",
                    "Read and search this project",
                    "Type a text to find it in the project's files. Files git ignores are left \
                     out. Enter a path like src/main.rs:12 to go there.",
                ),
                _ => message("\u{e151}", "Nothing found", ""),
            }
            .into_any_element()
        } else {
            crate::scrollbar::uniform(
                "files-results-scroll",
                &self.files.list,
                uniform_list(
                    "files-results",
                    self.files.rows.len(),
                    cx.processor(|d, range: Range<usize>, _, cx| {
                        range.map(|i| d.result_row(i, cx)).collect::<Vec<_>>()
                    }),
                )
                .track_scroll(&self.files.list)
                .w_full()
                .flex_1()
                .min_h_0()
                .px_1()
                .py_1(),
            )
            .into_any_element()
        };
        panel()
            .rounded_lg()
            .shadow_sm()
            .flex_1()
            .child(status)
            .child(body)
    }

    fn result_row(&self, i: usize, cx: &mut Context<Self>) -> AnyElement {
        let (Some(view), Some(&row_at)) = (self.desktop.files(), self.files.rows.get(i)) else {
            return div().h(ROW).into_any_element();
        };
        let chosen = self.files.cursor == Some(i);
        let base = row()
            .id(("files-row", i))
            .h(ROW)
            .w_full()
            .min_w_0()
            .gap_2()
            .px_2()
            .rounded_md()
            .cursor_pointer()
            .hover(|s| s.bg(hover_wash()));
        let named = |path: &str, base: Stateful<Div>| {
            let (name, folders) = parts(path);
            base.child(div().flex_none().child(name.to_owned())).child(
                label(folders.to_owned())
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .font_family("JetBrains Mono"),
            )
        };
        match (row_at, &view.results) {
            (Row::File(file), Results::Text(found)) => {
                let folded = self.files.folded.contains(&file);
                let hits = found.hits.iter().filter(|h| h.file == file).count();
                named(
                    &found.paths[file],
                    base.child(icon(if folded { "\u{e06f}" } else { "\u{e06d}" }).flex_none()),
                )
                .font_weight(FontWeight::SEMIBOLD)
                .child(info_badge(hits.to_string()).flex_none())
                .on_click(cx.listener(move |d, _, _, cx| {
                    if !d.files.folded.remove(&file) {
                        d.files.folded.insert(file);
                    }
                    if let Some(view) = d.desktop.files() {
                        d.files.build_rows(&view.results);
                    }
                    d.files.cursor = d.files.rows.iter().position(|r| *r == Row::File(file));
                    cx.notify();
                }))
                .into_any_element()
            }
            (Row::Hit(at), Results::Text(found)) => {
                let hit = &found.hits[at];
                base.pl(px(20.))
                    .font_family("JetBrains Mono")
                    .text_size(px(12.))
                    .child(
                        div()
                            .flex_none()
                            .min_w(px(34.))
                            .text_right()
                            .text_color(rgb(MUTED))
                            .child(hit.line.to_string()),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .child(marked(shown_tabs(&hit.text), hit.spans.iter().cloned())),
                    )
                    .when(chosen, chosen_row)
                    .on_click(cx.listener(move |d, _, w, cx| {
                        d.files.cursor = Some(i);
                        d.open_cursor(w, cx);
                        cx.notify();
                    }))
                    .into_any_element()
            }
            (Row::Name(at), Results::Names(found)) => {
                let name = &found.names[at];
                let spans = byte_spans(&name.path, &name.hits);
                base.child(icon("\u{e0c0}").flex_none().text_color(rgb(MUTED)))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .child(marked(name.path.clone(), spans.into_iter())),
                    )
                    .when(chosen, chosen_row)
                    .on_click(cx.listener(move |d, _, w, cx| {
                        d.files.cursor = Some(i);
                        d.open_cursor(w, cx);
                        cx.notify();
                    }))
                    .into_any_element()
            }
            _ => base.into_any_element(),
        }
    }

    pub(super) fn files_panel(
        &mut self,
        width: Pixels,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        self.sync_files(w, cx);
        let focus = (self.files.focus)
            .get_or_insert_with(|| cx.focus_handle())
            .clone();
        let Some(view) = self.desktop.files() else {
            return div();
        };
        let body = match &view.file {
            Some(file) if view.reading => self.file_page(view, file, cx),
            _ => self.files_results(view, cx),
        };
        let shell = panel()
            .when(!self.desktop.preferences().separated_panels, |p| {
                p.rounded_none()
            })
            .track_focus(&focus)
            .size_full()
            .gap_2()
            .p_2()
            .shadow_lg()
            .child(
                panel()
                    .rounded_lg()
                    .shadow_sm()
                    .flex_shrink_0()
                    .px(px(6.))
                    .py(px(5.))
                    .gap(px(6.))
                    .child(self.files_header(view, cx))
                    .child(self.files_bar(view, cx)),
            )
            .child(body);
        self.page_drag_area(self.side.frame(width, cx), cx)
            .child(shell)
            .children(self.side.grip(width, cx))
    }
}

/// Tabs take no room in a list row; one byte stays one byte, so spans keep their places.
fn shown_tabs(text: &str) -> String {
    text.replace('\t', " ")
}

/// Neighbouring characters (by number) of `text` as byte ranges.
fn byte_spans(text: &str, hits: &[usize]) -> Vec<Range<usize>> {
    let mut spans: Vec<Range<usize>> = Vec::new();
    let mut hits = hits.iter().peekable();
    for (n, (at, c)) in text.char_indices().enumerate() {
        if hits.next_if(|&&hit| hit == n).is_none() {
            continue;
        }
        let end = at + c.len_utf8();
        match spans.last_mut() {
            Some(last) if last.end == at => last.end = end,
            _ => spans.push(at..end),
        }
    }
    spans
}

#[cfg(test)]
mod tests {
    use super::{FilesPane, Results, Row, byte_spans};
    use desktop::source::{Found, Hit};

    #[test]
    fn the_cursor_skips_file_rows_and_folding_hides_hits() {
        let hit = |file, line| Hit {
            file,
            line,
            column: 0,
            text: "x".into(),
            spans: vec![],
        };
        let results = Results::Text(Found {
            paths: vec!["a".into(), "b".into()],
            hits: vec![hit(0, 1), hit(0, 2), hit(1, 5)],
            ..Found::default()
        });
        let mut pane = FilesPane::default();
        pane.build_rows(&results);
        assert!(pane.rows.len() == 5 && pane.rows[3] == Row::File(1));
        pane.cursor = Some(2);
        pane.step(true);
        assert_eq!(pane.cursor, Some(4));
        pane.step(true);
        assert_eq!(pane.cursor, Some(4));
        pane.step(false);
        assert_eq!(pane.cursor, Some(2));
        pane.folded.insert(0);
        pane.build_rows(&results);
        assert!(pane.rows == [Row::File(0), Row::File(1), Row::Hit(2)]);
    }

    #[test]
    fn matched_characters_become_byte_ranges() {
        assert_eq!(byte_spans("éab/c", &[0, 1, 4]), [0..3, 5..6]);
    }
}
