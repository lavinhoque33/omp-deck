use super::{
    explorer::{self, Action, Finder, Indexed, Mode, Needle, Place, Scope, Topic},
    *,
};
use desktop::fleet::Call;
use std::{
    borrow::Cow,
    time::{Duration, SystemTime},
};

const TITLE: usize = 0;
const INTENT: usize = 1;
const TARGET: usize = 2;

/// A card names its call, except one that shows several reads together: it says when the first
/// of them returned.
pub(super) fn card_of<'a>(snap: &'a Snap, call: &Call) -> Option<&'a SNode> {
    /// A turn's calls are not written in the order they returned.
    const SLACK: Duration = Duration::from_secs(1);
    let cards = || {
        (0..snap.node_count() as u32)
            .rev()
            .filter_map(|ord| snap.get(snap.id_at(ord)?))
            .filter(|n| is_tool(n))
    };
    if let Some(card) = cards().find(|n| n.str("key") == Some(&call.id)) {
        return Some(card);
    }
    let by = call.end.map(|end| {
        let ms = end.duration_since(SystemTime::UNIX_EPOCH);
        (ms.unwrap_or_default() + SLACK).as_millis() as f64
    });
    cards()
        .filter(|n| n.str("name") == Some(&call.tool) && n.str("key").is_none())
        .find(|n| n.num("at").is_some_and(|at| by.is_none_or(|by| at <= by)))
}

struct Source {
    topic: Option<Topic>,
    tree: Vec<SourceNode>,
}

struct SourceNode {
    block: usize,
    node: SNode,
    shell: Option<Arc<snap::Props>>,
    argument: Option<bool>,
    has_assignment: bool,
    prose: Option<(bool, usize)>,
}

fn clip_node(n: &SNode) -> bool {
    n.hidden()
        || n.role() == "omp.run.foot"
        || n.role() == "omp.turn.usage"
        || n.role_under("omp.welcome")
        || n.role_under("omp.user.tools")
        || matches!(
            n.kind.as_str(),
            "spacer" | "button" | "icon" | "elapsed" | "badge" | "toast"
        )
}

pub(super) fn is_tool(n: &SNode) -> bool {
    matches!(n.kind.as_str(), "tool" | "agent")
}

fn body(n: &SNode) -> bool {
    !n.text().is_empty()
        || !n.arr("spans").is_empty()
        || !n.arr("lines").is_empty()
        || matches!(n.kind.as_str(), "diff" | "json" | "item" | "table")
}

pub(super) fn tool_title(n: &SNode) -> String {
    n.get("title")
        .map(desktop::prop_value)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| super::cards::title_case(n.str("name").unwrap_or_default()))
}

/// What one step was about, in a few words.
pub(super) fn step_name(n: &SNode) -> String {
    tool_intent(n).map_or_else(
        || match tool_target(n, false) {
            Some((_, target)) => format!("{} · {target}", tool_title(n)),
            None => tool_title(n),
        },
        Cow::into_owned,
    )
}

pub(super) fn tool_intent(n: &SNode) -> Option<Cow<'_, str>> {
    let intent = n.str("intent")?.trim();
    (!intent.is_empty()
        && n.str("title") != Some(intent)
        && !matches!(n.arr("title"), [span] if span.get("t").and_then(serde_json::Value::as_str) == Some(intent))
        && n.get("target").map(desktop::prop_value).as_deref() != Some(intent))
        .then(|| text::clean(intent))
}

pub(super) fn tool_target(n: &SNode, has_command_body: bool) -> Option<(&str, String)> {
    let mut kind = n.str("targetKind").unwrap_or("text");
    let plain = n
        .get("target")
        .map(desktop::prop_value)
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            if has_command_body {
                return None;
            }
            kind = "command";
            Some(n.str("command")?.lines().next()?.trim().to_owned())
        })?;
    if kind == "path" {
        return Some((kind, plain));
    }
    let mut line = String::new();
    if matches!(kind, "pattern" | "query") {
        line.push('"');
    }
    for (index, word) in plain.split_whitespace().enumerate() {
        if index != 0 {
            line.push(' ');
        }
        line.push_str(word);
    }
    if matches!(kind, "pattern" | "query") {
        line.push('"');
    }
    Some((kind, line))
}

fn search_text<'a>(
    n: &'a SNode,
    prose: Option<(bool, usize)>,
    shell: Option<&'a snap::Props>,
    piece: usize,
) -> Cow<'a, str> {
    if let Some((markdown, prefix)) = prose {
        let source = super::prose::body_text(n);
        if markdown {
            return Cow::Owned(
                rich_markdown::Markdown::with_literal_prefix(&source, prefix, &[]).text,
            );
        }
        return source;
    }
    node_text(n, shell, piece)
}

fn node_text<'a>(n: &'a SNode, shell: Option<&'a snap::Props>, piece: usize) -> Cow<'a, str> {
    if matches!(n.kind.as_str(), "editor" | "input") {
        return Cow::Borrowed("");
    }
    if n.kind == "tool" {
        return if piece == INTENT {
            tool_intent(n).unwrap_or_default()
        } else {
            Cow::Owned(tool_title(n))
        };
    }
    if n.kind == "shell" {
        return Cow::Borrowed(
            shell
                .and_then(|props| props.get("command"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .trim_end(),
        );
    }
    if n.kind == "agent" {
        return if piece == INTENT {
            n.get("task")
                .map(desktop::prop_value)
                .map_or(Cow::Borrowed(""), Cow::Owned)
        } else {
            text::clean(n.str("name").unwrap_or_default())
        };
    }
    text::full_text(n)
}

fn index(sources: Vec<Source>, rows: &[usize], needle: Option<&Needle>) -> Vec<Indexed> {
    sources
        .into_iter()
        .zip(rows)
        .map(|(source, &row)| {
            let mut out = Indexed::default();
            if let Some(topic) = source.topic {
                // The user card's first descendant can be the separator in its
                // timestamp toolbar. Use the same visible text as search.
                let block = source
                    .tree
                    .iter()
                    .find(|part| !is_tool(&part.node) && body(&part.node))
                    .map_or(0, |part| part.block);
                out.topic(Place::at(row, block, TITLE), topic);
            }
            for SourceNode {
                block,
                node,
                shell,
                argument,
                has_assignment,
                prose,
            } in source.tree
            {
                let at = Place::at(row, block, TITLE);
                if is_tool(&node) {
                    out.topic(at, Topic::Tool);
                }
                if needle.is_some() {
                    out.search(
                        at,
                        &search_text(&node, prose, shell.as_deref(), TITLE),
                        needle,
                    );
                    if is_tool(&node) && !has_assignment {
                        out.search(
                            Place {
                                piece: INTENT,
                                ..at
                            },
                            &node_text(&node, None, INTENT),
                            needle,
                        );
                    }
                    if let Some(has_command_body) = argument
                        && let Some((_, argument)) = tool_target(&node, has_command_body)
                    {
                        out.search(
                            Place {
                                piece: TARGET,
                                ..at
                            },
                            &argument,
                            needle,
                        );
                    }
                }
            }
            out
        })
        .collect()
}

fn scroll_list(live: &Conversation) -> Option<ListState> {
    live.state.clone()
}

impl Conversation {
    fn topic_at(&self, root: &SNode) -> Option<Topic> {
        if root.role() == "omp.user" {
            Some(Topic::Prompt)
        } else if root.role() == "omp.assistant"
            && (body(root)
                || self
                    .snap
                    .find(root, &|n| {
                        body(n) && self.prose(n).is_some_and(|prose| prose.markdown)
                    })
                    .is_some())
        {
            Some(Topic::Response)
        } else {
            None
        }
    }

    fn source(&self, row: usize) -> Source {
        let Some(root) = self.rows.get(row).and_then(|(id, _)| self.snap.get(id)) else {
            return Source {
                topic: None,
                tree: Vec::new(),
            };
        };
        let mut tree = Vec::new();
        let mut stack = vec![(root, None)];
        while let Some((node, tool)) = stack.pop() {
            if clip_node(node) {
                continue;
            }
            let tool = if node.kind == "tool" {
                Some(&node.props)
            } else {
                tool
            };
            if is_tool(node) || body(node) || node.kind == "shell" {
                let argument = (node.kind == "tool" && self.progress_of(node).is_none())
                    .then(|| self.has_command_body(node));
                tree.push(SourceNode {
                    block: (node.ord - root.ord) as usize,
                    node: node.clone(),
                    shell: if node.kind == "shell" {
                        tool.cloned()
                    } else {
                        None
                    },
                    argument,
                    has_assignment: node.kind == "agent" && has_assignment(&self.snap, node),
                    prose: self
                        .prose(node)
                        .map(|prose| (prose.markdown, prose.literal_prefix)),
                });
            }
            for child in node
                .children
                .iter()
                .rev()
                .filter_map(|id| self.snap.get(id))
            {
                stack.push((child, tool));
            }
        }
        Source {
            topic: self.topic_at(root),
            tree,
        }
    }

    fn get_place(&self, at: Place) -> Option<&SNode> {
        let root = self.snap.get(&self.rows.get(at.row)?.0)?;
        self.snap.get(
            self.snap
                .id_at(root.ord.checked_add(u32::try_from(at.block).ok()?)?)?,
        )
    }

    fn snippet(&self, at: Place, topic: Option<Topic>) -> String {
        let Some(node) = self.get_place(at) else {
            return String::new();
        };
        if topic == Some(Topic::Tool) {
            let title = node_text(node, None, TITLE);
            let target = node
                .str("intent")
                .or_else(|| node.str("target"))
                .or_else(|| node.str("command"));
            return match target.filter(|s| !s.trim().is_empty()) {
                Some(s) => format!(
                    "{} · {}",
                    explorer::excerpt(&title, at),
                    explorer::excerpt(s, at)
                ),
                None => explorer::excerpt(&title, at),
            };
        }
        let mut parent = self.snap.parent_of(&node.id);
        let mut shell = None;
        if node.kind == "shell" {
            while let Some(p) = parent {
                if p.kind == "tool" {
                    shell = Some(&*p.props);
                    break;
                }
                parent = self.snap.parent_of(&p.id);
            }
        }
        if at.piece == TARGET && node.kind == "tool" {
            tool_target(node, self.has_command_body(node))
                .map_or_else(String::new, |(_, text)| explorer::excerpt(&text, at))
        } else {
            let prose = self.prose(node).map(|p| (p.markdown, p.literal_prefix));
            explorer::excerpt(&search_text(node, prose, shell, at.piece), at)
        }
    }

    pub(super) fn explorer_view(&self, uid: u64, cx: &Context<Deck>) -> Div {
        let scope = Scope::Live(uid);
        let mut finder = self.finder.borrow_mut();
        if let Some(plan) = finder.plan(self.rows.len()) {
            let source = plan.rows.iter().map(|at| self.source(*at)).collect();
            finder.spawn(plan, scope, source, index, cx);
        }
        finder.render(
            scope,
            self.rows.len(),
            true,
            |at, topic| self.snippet(at, topic),
            cx,
        )
    }

    /// Scrolls to the tool card `id` and unfolds what hides it; false when it is gone.
    pub(crate) fn show_tool(&mut self, id: &str) -> bool {
        let card = self.snap.get(id);
        self.show(card.and_then(|n| self.place_of(n, TITLE)))
    }

    /// The same for the card of a call as the session file knows it.
    pub(crate) fn show_call(&mut self, call: &Call) -> bool {
        let card = card_of(&self.snap, call);
        self.show(card.and_then(|n| self.place_of(n, TITLE)))
    }

    fn show(&mut self, at: Option<Place>) -> bool {
        if let Some(at) = at {
            self.jump(at);
        }
        at.is_some()
    }

    fn jump(&mut self, at: Place) {
        let Some(list) = scroll_list(self) else {
            return;
        };
        let Some(n) = self.get_place(at) else {
            return;
        };
        if let Some(prose) = self.prose(n)
            && prose.markdown
        {
            let choices = self.markdown_choices(&n.id);
            let raw = prose.switchable && choices.get(super::prose::RAW_VIEW) == Some(1);
            if raw {
                choices.set(super::prose::RAW_VIEW, 0);
            }
            if prose.project(&[]).reveal(&choices, at.start) || raw {
                self.remeasure(&n.id);
            }
        }
        let json = self.compact_json(n).then(|| n.id.clone());
        let mut thought = None;
        let mut node = Some(n);
        let mut unfold = Vec::new();
        let mut recap = None;
        let mut nested = Vec::new();
        while let Some(n) = node {
            if n.role() == "omp.recap" && self.folded_recaps.contains(&n.id) {
                recap = Some(n.id.clone());
            }
            if collapsible(n) && self.collapsed(n) {
                unfold.push(n.id.clone());
            }
            if is_tool(n) {
                nested.push(
                    self.nested_run_start(n)
                        .map_or_else(|| n.id.clone(), |s| s.to_owned()),
                );
            }
            node = self.snap.parent_of(&n.id);
            if let Some(parent) = node
                && parent.role() == "omp.thinking.live"
                && !self.is_head(parent, n)
            {
                thought = Some(parent.id.clone());
            }
        }
        for id in [thought, json].into_iter().flatten() {
            if self.expanded_blocks.insert(id.clone()) {
                self.remeasure(&id);
            }
        }
        if let Some(id) = recap {
            self.folded_recaps.remove(&id);
            self.remeasure(&id);
        }
        for id in unfold {
            // Search is a reading action. Never send a TSP toggle or change history.
            self.fold(&id, false);
        }
        for id in nested {
            if self.nested_tools.remove(&id) {
                self.remeasure(&id);
            }
        }
        self.work.open(at.row, &list);
        self.finder.get_mut().jump(&list, at);
    }

    fn go_to_answer(&mut self, list: &ListState, up: bool) {
        let prompt = |row: usize| {
            self.rows
                .get(row)
                .and_then(|(id, _)| self.snap.get(id))
                .is_some_and(|n| n.role() == "omp.user")
        };
        let stops = self.work.answers(prompt);
        self.finder.get_mut().answer(list, &stops, up);
    }

    pub(super) fn place_of(&self, node: &SNode, piece: usize) -> Option<Place> {
        let index = self
            .rows
            .partition_point(|(id, _)| self.snap.get(id).is_some_and(|root| root.ord <= node.ord))
            .checked_sub(1)?;
        let root = self.snap.get(&self.rows[index].0)?;
        let mut n = node;
        while n.id != root.id {
            n = self.snap.parent_of(&n.id)?;
        }
        Some(Place::at(index, (node.ord - root.ord) as usize, piece))
    }

    pub(super) fn match_text(
        &self,
        n: &SNode,
        piece: usize,
        text: String,
        line: Div,
        deck: &Entity<Deck>,
    ) -> Div {
        self.match_text_styled(n, piece, text, line, Vec::new(), deck)
    }

    pub(super) fn match_text_styled(
        &self,
        n: &SNode,
        piece: usize,
        text: String,
        line: Div,
        mut spans: text::Highlights,
        deck: &Entity<Deck>,
    ) -> Div {
        let finder = self.finder.borrow();
        let part = finder.painting().then(|| self.place_of(n, piece)).flatten();
        if let Some(at) = part {
            spans = combine_highlights(spans, finder.highlights(at, text.len(), None)).collect();
        }
        if spans.is_empty() && part.is_none() {
            return line.child(text);
        }
        let styled = StyledText::new(text).with_highlights(spans);
        let layout = styled.layout().clone();
        let line = line.child(styled);
        if let Some(at) = part {
            self.match_position(line, &finder, at, layout, deck)
        } else {
            line
        }
    }

    pub(super) fn match_position(
        &self,
        line: Div,
        finder: &Finder,
        at: Place,
        layout: TextLayout,
        deck: &Entity<Deck>,
    ) -> Div {
        let Some(pending) = finder.pending(at) else {
            return line;
        };
        // Only the active pane can open its explorer. The deferred handler also rechecks uid and ticket.
        let target = deck.downgrade();
        explorer::reveal_layout(line, None, Some(pending), layout, target)
    }

    pub(super) fn nested_run_start<'a>(&'a self, node: &'a SNode) -> Option<&'a str> {
        let parent = self.snap.parent_of(&node.id)?;
        let mut previous = None;
        for child in self.snap.kids(parent) {
            if child.id == node.id {
                return previous.or(Some(child.id.as_str()));
            }
            if is_tool(child) && !child.hidden() {
                previous.get_or_insert(child.id.as_str());
            } else {
                previous = None;
            }
        }
        None
    }
}

impl Deck {
    pub(crate) fn explorer_scope(&self) -> Option<Scope> {
        if self.desktop.detail_open() {
            return self.fleet.detail.as_ref()?.explorer_tab().map(Scope::Agent);
        }
        if self.desktop.dashboard().is_some()
            || self.picker.is_some()
            || self.live.zoom.is_some()
            || self.live.page.is_some()
            || self.live.snap.ask_pending()
            || self.questions.open
            || self.desktop.action_prompt().is_some()
            || self.desktop.confirmation().is_some()
        {
            return None;
        }
        let tab = self.active.and_then(|i| self.tabs.get(i))?;
        if tab.terminal
            || !self.live.ready()
            || self.desktop.active() != Some(tab.uid)
            || self
                .desktop
                .split()
                .is_some_and(|split| split.focused_uid() != Some(tab.uid))
        {
            return None;
        }
        Some(Scope::Live(tab.uid))
    }

    fn explorer_finder(&self, scope: Scope) -> Option<std::cell::Ref<'_, Finder>> {
        match scope {
            Scope::Live(_) => Some(self.live.finder.borrow()),
            Scope::Agent(tab) => self
                .fleet
                .detail
                .as_ref()?
                .explorer_finder(tab)
                .map(std::cell::RefCell::borrow),
        }
    }

    pub(crate) fn explorer_finder_mut(&mut self, scope: Scope) -> Option<&mut Finder> {
        match scope {
            Scope::Live(_) => Some(self.live.finder.get_mut()),
            Scope::Agent(tab) => self.fleet.detail.as_mut()?.explorer_finder_mut(tab),
        }
    }

    pub(crate) fn explorer_field_focused(&self, window: &Window, cx: &App) -> bool {
        self.explorer_scope()
            .and_then(|scope| self.explorer_finder(scope))
            .is_some_and(|finder| finder.field_focused(window, cx))
    }

    pub(crate) fn explorer_key(
        &mut self,
        key: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(scope) = self.explorer_scope() else {
            return false;
        };
        let Some(finder) = self.explorer_finder(scope) else {
            return false;
        };
        let m = key.modifiers;
        let action = match key.key.as_str() {
            "f" if (m.control || m.platform) && !m.alt && !m.shift => Action::Open(Mode::Find),
            "escape" if finder.is_open() => Action::Close,
            "enter" if !m.control && !m.alt && !m.platform && finder.field_focused(window, cx) => {
                Action::Step(m.shift)
            }
            "f3" if !m.control && !m.alt && !m.platform && finder.finding() => {
                Action::Step(m.shift)
            }
            up @ ("up" | "down")
                if m.control && m.shift && !m.alt && !m.platform && !m.function =>
            {
                Action::Answer(up == "up")
            }
            _ => return false,
        };
        let ui = finder.ui();
        drop(finder);
        self.explorer_action(scope, ui, action, window, cx);
        true
    }

    pub(crate) fn step_answer(&mut self, up: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(scope) = self.explorer_scope()
            && let Some(ui) = self.explorer_finder(scope).map(|f| f.ui())
        {
            self.explorer_action(scope, ui, Action::Answer(up), window, cx);
        }
    }

    pub(crate) fn explorer_action(
        &mut self,
        scope: Scope,
        ui: u64,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.explorer_scope() != Some(scope)
            || self.explorer_finder(scope).is_none_or(|f| f.ui() != ui)
        {
            return;
        }
        match scope {
            Scope::Live(_) => {
                let Some(list) = scroll_list(&self.live) else {
                    return;
                };
                if let Action::Answer(up) = action {
                    self.live.go_to_answer(&list, up);
                } else if let Some(at) = self
                    .live
                    .finder
                    .get_mut()
                    .action(scope, action, &list, window, cx)
                {
                    self.live.jump(at);
                }
            }
            Scope::Agent(tab) => {
                if let Some(detail) = self.fleet.detail.as_mut() {
                    detail.explorer_action(tab, action, window, cx);
                }
            }
        }
        if matches!(action, Action::Open(Mode::Find)) {
            self.request_focus = false;
        }
        cx.notify();
    }

    pub(crate) fn explorer_refine(
        &mut self,
        scope: Scope,
        stamp: u64,
        row: usize,
        point: Point<Pixels>,
    ) -> bool {
        if self.explorer_scope() != Some(scope) {
            return false;
        }
        match scope {
            Scope::Live(_) => scroll_list(&self.live)
                .is_some_and(|list| self.live.finder.get_mut().refine(stamp, row, point, &list)),
            Scope::Agent(tab) => self
                .fleet
                .detail
                .as_mut()
                .is_some_and(|detail| detail.explorer_refine(tab, stamp, row, point)),
        }
    }

    pub(crate) fn explorer_accept(
        &mut self,
        scope: Scope,
        stamp: u64,
        rows: Vec<usize>,
        indexed: Vec<Indexed>,
    ) -> bool {
        // Accept valid work even if a different modal is covering the reader, but never move it then.
        let visible = self.explorer_scope() == Some(scope);
        match scope {
            Scope::Live(uid) => {
                if self.desktop.active() != Some(uid) {
                    return false;
                }
                if !self.live.finder.get_mut().accept(stamp, rows, indexed) {
                    return false;
                }
                if visible
                    && let Some(list) = &self.live.state
                    && let Some(at) = self.live.finder.get_mut().automatic(list)
                {
                    self.live.jump(at);
                }
                true
            }
            Scope::Agent(tab) => {
                self.fleet.detail.as_mut().is_some_and(|detail| {
                    detail.explorer_accept(tab, stamp, rows, indexed, visible)
                })
            }
        }
    }
}
