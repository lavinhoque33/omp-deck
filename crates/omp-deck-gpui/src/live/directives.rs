//! Block grammar shared by omp's terminal renderer and the native chat views.
use std::{borrow::Cow, ops::Range};

use pulldown_cmark::{Event, Parser, Tag, TagEnd};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Note,
    Tip,
    Important,
    Warning,
    Caution,
    Insight,
    Details,
    Tabs,
    Tab,
    Columns,
    Column,
    Steps,
    Stats,
    Tree,
    Cards,
    Card,
    Step,
    Stat,
    Branch,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Part<'a> {
    Markdown(Cow<'a, str>),
    Block {
        kind: Kind,
        title: Cow<'a, str>,
        children: Vec<Part<'a>>,
    },
}

// Bound both parsing recursion and the hierarchy downstream consumers iterate. The tail
// of a deeply nested block remains Markdown rather than having its content discarded.
const MAX_DEPTH: usize = 32;

#[derive(Clone, Copy)]
enum ListKind {
    Steps,
    Stats,
    Tree,
}

impl Kind {
    fn named(name: &str) -> Option<Self> {
        [
            ("note", Self::Note),
            ("info", Self::Note),
            ("tip", Self::Tip),
            ("hint", Self::Tip),
            ("important", Self::Important),
            ("warning", Self::Warning),
            ("warn", Self::Warning),
            ("caution", Self::Caution),
            ("danger", Self::Caution),
            ("error", Self::Caution),
            ("insight", Self::Insight),
            ("details", Self::Details),
            ("fold", Self::Details),
            ("tabs", Self::Tabs),
            ("tab", Self::Tab),
            ("columns", Self::Columns),
            ("column", Self::Column),
            ("steps", Self::Steps),
            ("timeline", Self::Steps),
            ("stats", Self::Stats),
            ("metrics", Self::Stats),
            ("tree", Self::Tree),
            ("cards", Self::Cards),
            ("grid", Self::Cards),
            ("card", Self::Card),
        ]
        .into_iter()
        .find_map(|(word, kind)| word.eq_ignore_ascii_case(name).then_some(kind))
    }

    fn callout(self) -> bool {
        matches!(
            self,
            Self::Note
                | Self::Tip
                | Self::Important
                | Self::Warning
                | Self::Caution
                | Self::Insight
        )
    }

    fn member(self) -> Option<Self> {
        match self {
            Self::Tabs => Some(Self::Tab),
            Self::Columns => Some(Self::Column),
            Self::Cards => Some(Self::Card),
            _ => None,
        }
    }

    fn group(self) -> Option<Self> {
        match self {
            Self::Tab => Some(Self::Tabs),
            Self::Column => Some(Self::Columns),
            Self::Card => Some(Self::Cards),
            _ => None,
        }
    }

    fn list_item(self) -> Option<ListKind> {
        match self {
            Self::Steps => Some(ListKind::Steps),
            Self::Stats => Some(ListKind::Stats),
            Self::Tree => Some(ListKind::Tree),
            _ => None,
        }
    }
}

/// Ordinary Markdown takes the existing rendering path without allocating a part list.
pub(crate) fn parse(source: &str) -> Option<Vec<Part<'_>>> {
    split(source, None, 0)
}

fn block<'a>(kind: Kind, title: impl Into<Cow<'a, str>>, children: Vec<Part<'a>>) -> Part<'a> {
    Part::Block {
        kind,
        title: title.into(),
        children,
    }
}

fn markdown<'a>(parts: &mut Vec<Part<'a>>, source: impl Into<Cow<'a, str>>) {
    let source = source.into();
    if !source.is_empty() {
        parts.push(Part::Markdown(source));
    }
}

fn owned(part: Part<'_>) -> Part<'static> {
    match part {
        Part::Markdown(source) => Part::Markdown(Cow::Owned(source.into_owned())),
        Part::Block {
            kind,
            title,
            children,
        } => block(
            kind,
            title.into_owned(),
            children.into_iter().map(owned).collect(),
        ),
    }
}

fn body(source: &str, parent: Option<Kind>, depth: usize) -> Vec<Part<'_>> {
    split(source, parent, depth).unwrap_or_else(|| {
        let mut parts = Vec::new();
        markdown(&mut parts, source);
        parts
    })
}

fn parse_cow(source: Cow<'_, str>, depth: usize) -> Vec<Part<'_>> {
    match source {
        Cow::Borrowed(source) => body(source, None, depth),
        Cow::Owned(source) => {
            if let Some(parts) = split(&source, None, depth) {
                parts.into_iter().map(owned).collect()
            } else {
                let mut parts = Vec::new();
                markdown(&mut parts, source);
                parts
            }
        }
    }
}

fn possible(source: &str) -> bool {
    source.contains(":::")
        || source.contains("[!")
        || source.match_indices('<').any(|(at, _)| {
            source
                .as_bytes()
                .get(at..at + 8)
                .is_some_and(|word| word.eq_ignore_ascii_case(b"<details"))
        })
}

fn trim_indent(line: &str) -> Option<&str> {
    let lead = line.trim_start_matches(' ');
    (line.len() - lead.len() <= 3).then_some(lead)
}

/// A line with its terminator stripped, and the next line's byte offset.
fn line(source: &str, start: usize) -> (&str, usize) {
    let rest = &source[start..];
    let (text, next) = rest
        .find('\n')
        .map_or((rest, source.len()), |end| (&rest[..end], start + end + 1));
    (text.strip_suffix('\r').unwrap_or(text), next)
}

fn name_end(source: &str) -> Option<usize> {
    source
        .as_bytes()
        .first()
        .filter(|c| c.is_ascii_alphabetic())?;
    Some(
        source
            .bytes()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == b'-')
            .count(),
    )
}

#[derive(Clone, Copy)]
enum Colon<'a> {
    Close(usize),
    Open {
        width: usize,
        kind: Option<Kind>,
        title: &'a str,
    },
}

fn colon(line: &str) -> Option<Colon<'_>> {
    let lead = trim_indent(line)?;
    let width = lead.bytes().take_while(|&c| c == b':').count();
    if width < 3 {
        return None;
    }
    let rest = lead[width..].trim_start_matches([' ', '\t']);
    if rest.is_empty() {
        return Some(Colon::Close(width));
    }
    let end = name_end(rest)?;
    let title = &rest[end..];
    if !title.is_empty() && !title.starts_with([' ', '\t', '[']) {
        return None;
    }
    let title = title.trim();
    let title = title
        .strip_prefix('[')
        .and_then(|t| t.strip_suffix(']'))
        .map_or(title, str::trim);
    Some(Colon::Open {
        width,
        kind: Kind::named(&rest[..end]),
        title,
    })
}

fn fence(line: &str) -> Option<(u8, usize, &str)> {
    let lead = trim_indent(line)?;
    let marker = *lead.as_bytes().first()?;
    if !matches!(marker, b'`' | b'~') {
        return None;
    }
    let width = lead.bytes().take_while(|&c| c == marker).count();
    (width >= 3).then(|| (marker, width, &lead[width..]))
}

/// Also scan simple fences ourselves: a preceding HTML block can make them opaque
/// to CommonMark even though a directive body starts a fresh Markdown container.
fn fence_end(source: &str, text: &str, mut next: usize) -> Option<usize> {
    let (marker, width, info) = fence(text)?;
    if marker == b'`' && info.contains('`') {
        return None;
    }
    while next < source.len() {
        let (text, after) = line(source, next);
        next = after;
        if fence(text).is_some_and(|(end, n, rest)| {
            end == marker && n >= width && rest.trim_matches([' ', '\t']).is_empty()
        }) {
            break;
        }
    }
    Some(next)
}

struct Syntax {
    code: Vec<Range<usize>>,
    quotes: Vec<Range<usize>>,
    items: Vec<Range<usize>>,
}

impl Syntax {
    fn new(source: &str, list_items: bool) -> Self {
        let mut syntax = Self {
            code: Vec::new(),
            quotes: Vec::new(),
            items: Vec::new(),
        };
        let mut depth = 0;
        for (event, range) in Parser::new(source).into_offset_iter() {
            match event {
                Event::Start(Tag::CodeBlock(_)) | Event::Code(_) => syntax.code.push(range),
                Event::Start(Tag::BlockQuote(_)) if depth == 0 => syntax.quotes.push(range),
                Event::Start(Tag::Item) if list_items && depth == 1 => syntax.items.push(range),
                _ => {}
            }
            match event {
                Event::Start(_) => depth += 1,
                Event::End(_) => depth -= 1,
                _ => {}
            }
        }
        syntax
    }

    fn code_at(&self, at: usize, container: usize) -> bool {
        let i = self.code.partition_point(|range| range.end <= at);
        self.code
            .get(i)
            .is_some_and(|range| range.start >= container && range.contains(&at))
    }

    fn quote_end(&self, at: usize) -> Option<usize> {
        let i = self
            .quotes
            .binary_search_by_key(&at, |range| range.start)
            .ok()?;
        Some(self.quotes[i].end)
    }

    fn item_at(&self, source: &str, line_start: usize, lead: usize) -> bool {
        let i = self.items.partition_point(|range| range.end <= lead);
        self.items.get(i).is_some_and(|range| {
            range.start < line_start && lead - line_start >= item_indent(source, range).1
        })
    }
}

struct Extent {
    body_end: usize,
    end: usize,
}

fn colon_extent(source: &str, start: usize, width: usize, syntax: &Syntax) -> Extent {
    let mut nested = Vec::new();
    let mut at = start;
    while at < source.len() {
        let (text, next) = line(source, at);
        let lead = at + text.len() - text.trim_start_matches(' ').len();
        if syntax.code_at(lead, start) {
            at = next;
            continue;
        }
        if let Some(end) = fence_end(source, text, next) {
            at = end;
            continue;
        }
        match colon(text) {
            // Include unknown names in the delimiter stack, even though they stay Markdown.
            Some(Colon::Open { width, .. }) => nested.push(width),
            Some(Colon::Close(close)) => {
                if let Some(i) = nested.iter().rposition(|&n| n == close) {
                    nested.truncate(i);
                } else if close == width {
                    return Extent {
                        body_end: at,
                        end: next,
                    };
                } else if let Some(i) = nested.iter().rposition(|&n| n < close) {
                    nested.truncate(i);
                } else if close > width {
                    return Extent {
                        body_end: at,
                        end: next,
                    };
                }
            }
            None => {}
        }
        at = next;
    }
    Extent {
        body_end: source.len(),
        end: source.len(),
    }
}

fn alert(lead: &str) -> Option<(Kind, &str)> {
    let rest = lead
        .strip_prefix('>')?
        .trim_start_matches([' ', '\t'])
        .strip_prefix("[!")?;
    let end = name_end(rest)?;
    let title = rest[end..].strip_prefix(']')?.trim();
    let kind = Kind::named(&rest[..end])?;
    kind.callout().then_some((kind, title))
}

fn quote_body(mut source: &str) -> Cow<'_, str> {
    let mut output = String::new();
    while !source.is_empty() {
        let (text, next) = line(source, 0);
        if text.trim_matches([' ', '\t']).is_empty() {
            break;
        }
        if let Some(lead) = trim_indent(text)
            && let Some(quoted) = lead.strip_prefix('>')
        {
            // Strip one padding column; keep the remaining width of a split tab.
            if let Some(rest) = quoted.strip_prefix('\t') {
                let column = text.len() - lead.len() + 1;
                output.push_str(&"   "[..tab_width(column, b'\t') - 1]);
                output.push_str(rest);
            } else {
                output.push_str(quoted.strip_prefix(' ').unwrap_or(quoted));
            }
            output.push_str(&source[text.len()..next]);
        } else if output.is_empty() {
            return Cow::Borrowed(source);
        } else {
            output.push_str(&source[..next]);
        }
        source = &source[next..];
    }
    Cow::Owned(output)
}

fn html_tag(text: &str, name: &str) -> Option<usize> {
    if !text.get(..name.len())?.eq_ignore_ascii_case(name) {
        return None;
    }
    let rest = &text[name.len()..];
    if !rest.starts_with('>') && !rest.as_bytes().first().is_some_and(u8::is_ascii_whitespace) {
        return None;
    }
    Some(name.len() + rest.find('>')? + 1)
}

fn summary(text: &str) -> Option<(&str, usize)> {
    let lead = text.trim_start_matches([' ', '\t']);
    let start = html_tag(lead, "<summary")?;
    let contents = &lead[start..];
    let close = contents
        .as_bytes()
        .windows(10)
        .position(|w| w.eq_ignore_ascii_case(b"</summary>"))?;
    Some((
        contents[..close].trim(),
        text.len() - lead.len() + start + close + 10,
    ))
}

fn html_body(source: &str, start: usize) -> (&str, usize) {
    let (text, next) = line(source, start);
    if let Some((title, len)) = summary(text) {
        return (title, start + len);
    }
    if text.trim().is_empty()
        && let Some((title, len)) = summary(line(source, next).0)
    {
        return (title, next + len);
    }
    ("", start)
}

fn html_extent(source: &str, start: usize) -> (usize, usize) {
    let rest = &source[start..];
    let syntax = Syntax::new(rest, false);
    let mut depth = 1;
    let mut at = 0;
    while at < rest.len() {
        let (text, next) = line(rest, at);
        // The first fragment is the rest of the opener or summary line, not a fence.
        if at != 0
            && let Some(end) = fence_end(rest, text, next)
        {
            at = end;
            continue;
        }
        let mut until = 0;
        let mut inline = None;
        for (pos, _) in text.match_indices('<') {
            if pos < until || syntax.code_at(at + pos, 0) {
                continue;
            }
            // A nested raw HTML block may swallow a line's Markdown. Its
            // backticked tags still can't open or close the enclosing fold.
            if text[..pos].contains('`')
                && inline
                    .get_or_insert_with(|| Syntax::new(text, false))
                    .code_at(pos, 0)
            {
                continue;
            }
            if let Some(len) = html_tag(&text[pos..], "<details") {
                depth += 1;
                until = pos + len;
            } else if let Some(len) = html_tag(&text[pos..], "</details") {
                depth -= 1;
                if depth == 0 {
                    return (start + at + pos, start + next);
                }
                until = pos + len;
            }
        }
        at = next;
    }
    (source.len(), source.len())
}

fn split(source: &str, parent: Option<Kind>, depth: usize) -> Option<Vec<Part<'_>>> {
    if depth >= MAX_DEPTH {
        return None;
    }
    let items = parent.and_then(Kind::list_item);
    let mut parts = Vec::new();
    let mut plain = 0;
    if possible(source) {
        let syntax = Syntax::new(source, items.is_some());
        let mut at = 0;
        while at < source.len() {
            let (text, next) = line(source, at);
            let Some(lead) = trim_indent(text) else {
                at = next;
                continue;
            };
            let head = at + text.len() - lead.len();
            if syntax.code_at(head, 0) || syntax.item_at(source, at, head) {
                at = next;
                continue;
            }
            if let Some(end) = fence_end(source, text, next) {
                at = end;
                continue;
            }
            let entry = if let Some(Colon::Open {
                width,
                kind: Some(kind),
                title,
            }) = colon(text)
            {
                Some(colon_block(
                    source,
                    &syntax,
                    parent,
                    depth,
                    next,
                    (width, kind, title),
                ))
            } else if let Some((kind, title)) = alert(lead)
                && let Some(end) = syntax.quote_end(head).or_else(|| syntax.quote_end(at))
            {
                let children = parse_cow(quote_body(&source[next.min(end)..end]), depth + 1);
                Some((block(kind, title, children), end))
            } else if let Some(len) = html_tag(lead, "<details") {
                let (title, begin) = html_body(source, head + len);
                let (body_end, end) = html_extent(source, begin);
                Some((
                    block(
                        Kind::Details,
                        title,
                        body(&source[begin..body_end], None, depth + 1),
                    ),
                    end,
                ))
            } else {
                None
            };
            if let Some((part, end)) = entry {
                push_plain(&mut parts, source, plain..at, items, depth);
                parts.push(part);
                plain = end;
                at = end;
            } else {
                at = next;
            }
        }
    }
    if parts.is_empty() {
        if let Some(item) = items {
            return list_parts(source, item, depth);
        }
        return None;
    }
    push_plain(&mut parts, source, plain..source.len(), items, depth);
    Some(parts)
}

fn colon_block<'a>(
    source: &'a str,
    syntax: &Syntax,
    parent: Option<Kind>,
    depth: usize,
    start: usize,
    (width, kind, title): (usize, Kind, &'a str),
) -> (Part<'a>, usize) {
    let extent = colon_extent(source, start, width, syntax);
    let implicit = kind
        .group()
        .filter(|_| parent.and_then(Kind::member) != Some(kind));
    let child_depth = depth + 1 + usize::from(implicit.is_some());
    let first = block(
        kind,
        title,
        body(&source[start..extent.body_end], Some(kind), child_depth),
    );
    let Some(group) = implicit else {
        return (first, extent.end);
    };
    let mut members = vec![first];
    let mut extent = extent;
    while extent.end < source.len() {
        let mut at = extent.end;
        let (title, width, begin) = loop {
            let (text, next) = line(source, at);
            if let Some(Colon::Open {
                kind: Some(sibling),
                title,
                width,
            }) = colon(text)
                && sibling == kind
                && !syntax.code_at(at, 0)
            {
                break (title, width, next);
            }
            if !text.trim().is_empty() || next == source.len() {
                return (block(group, "", members), extent.end);
            }
            at = next;
        };
        extent = colon_extent(source, begin, width, syntax);
        members.push(block(
            kind,
            title,
            body(&source[begin..extent.body_end], Some(kind), child_depth),
        ));
    }
    (block(group, "", members), extent.end)
}

fn push_plain<'a>(
    parts: &mut Vec<Part<'a>>,
    source: &'a str,
    range: Range<usize>,
    items: Option<ListKind>,
    depth: usize,
) {
    let text = &source[range];
    if let Some(item) = items
        && let Some(parsed) = list_parts(text, item, depth)
    {
        parts.extend(parsed);
    } else {
        markdown(parts, text);
    }
}

// CommonMark offsets let a rich list contain normal Markdown continuations, including
// ordered or nested lists, code, lazy lines and loose paragraphs. Only the outer
// list marker and its continuation indent are removed.
fn list_parts(source: &str, kind: ListKind, depth: usize) -> Option<Vec<Part<'_>>> {
    if depth >= MAX_DEPTH {
        return None;
    }
    let mut result = Vec::new();
    let mut nesting = 0;
    let mut plain = 0;
    let mut list = None;
    for (event, range) in Parser::new(source).into_offset_iter() {
        match event {
            Event::Start(Tag::List(_)) if nesting == 0 => {
                markdown(&mut result, &source[plain..range.start]);
                list = Some(range.end);
                nesting += 1;
            }
            Event::Start(Tag::Item) if nesting == 1 && list.is_some() => {
                result.push(list_item(kind, item_body(source, &range), depth + 1));
                nesting += 1;
            }
            Event::End(TagEnd::List(_)) if nesting == 1 => {
                plain = list.take().expect("a direct list has a start offset");
                nesting -= 1;
            }
            Event::Start(_) => nesting += 1,
            Event::End(_) => nesting -= 1,
            _ => {}
        }
    }
    if result.is_empty() {
        return None;
    }
    markdown(&mut result, &source[plain..]);
    Some(result)
}

fn tab_width(column: usize, marker: u8) -> usize {
    if marker == b'\t' { 4 - column % 4 } else { 1 }
}

fn indentation(text: &str, mut column: usize, limit: usize) -> (usize, usize) {
    let mut bytes = 0;
    for b in text.bytes().take_while(|&b| matches!(b, b' ' | b'\t')) {
        if column >= limit {
            break;
        }
        column += tab_width(column, b);
        bytes += 1;
    }
    (bytes, column)
}

/// First content byte, content indent, and spaces remaining after a split tab.
fn item_indent(source: &str, range: &Range<usize>) -> (usize, usize, usize) {
    let text = line(source, range.start).0;
    let (leading, _) = indentation(text, 0, 4);
    let text = &text[leading..];
    let col = source[..range.start]
        .rsplit_once('\n')
        .map_or(range.start, |(_, prefix)| prefix.len());
    let marker = text.bytes().take_while(u8::is_ascii_digit).count() + 1;
    let column = col + leading + marker;
    let after = text.get(marker..).unwrap_or_default();
    let (spacing, padded) = indentation(after, column, column + 5);
    let (spacing, indent, rest) = if after.trim().is_empty() {
        (spacing, column + 1, 0)
    } else if padded - column > 4 {
        (1, column + 1, tab_width(column, after.as_bytes()[0]) - 1)
    } else {
        (spacing, padded, 0)
    };
    (range.start + leading + marker + spacing, indent, rest)
}

fn item_body<'a>(source: &'a str, range: &Range<usize>) -> Cow<'a, str> {
    let (start, indent, pad) = item_indent(source, range);
    let raw = &source[start.min(range.end)..range.end];
    let first_len = raw.find('\n').map_or(raw.len(), |end| end + 1);
    let mut output = (pad > 0).then(|| {
        let mut out = String::with_capacity(raw.len() + pad);
        out.push_str(&"   "[..pad]);
        out.push_str(&raw[..first_len]);
        out
    });
    let mut offset = first_len;
    for text in raw[first_len..].split_inclusive('\n') {
        let (bytes, columns) = indentation(text, 0, indent);
        if bytes > 0 {
            let out = output.get_or_insert_with(|| String::from(&raw[..offset]));
            out.push_str(&"   "[..columns.saturating_sub(indent)]);
            out.push_str(&text[bytes..]);
        } else if let Some(out) = &mut output {
            out.push_str(text);
        }
        offset += text.len();
    }
    output.map_or(Cow::Borrowed(raw), Cow::Owned)
}

fn step_marker(source: &str) -> (&'static str, usize) {
    for (marker, status) in [
        ("✓", "✓"),
        ("✔", "✓"),
        ("[x]", "✓"),
        ("[X]", "✓"),
        ("✗", "✗"),
        ("✘", "✗"),
        ("[!]", "✗"),
        ("○", "○"),
        ("[ ]", "○"),
    ] {
        if let Some(rest) = source.strip_prefix(marker)
            && rest.starts_with(char::is_whitespace)
        {
            let rest = rest.trim_start_matches([' ', '\t']);
            return (status, source.len() - rest.len());
        }
    }
    ("○", 0)
}

fn list_item(kind: ListKind, mut source: Cow<'_, str>, depth: usize) -> Part<'_> {
    match kind {
        ListKind::Steps => {
            let (status, prefix) = step_marker(&source);
            match &mut source {
                Cow::Borrowed(text) => *text = &text[prefix..],
                Cow::Owned(text) => drop(text.drain(..prefix)),
            }
            block(Kind::Step, status, parse_cow(source, depth))
        }
        ListKind::Stats => {
            let mut children = Vec::new();
            markdown(&mut children, source);
            block(Kind::Stat, "", children)
        }
        ListKind::Tree => match source {
            Cow::Borrowed(source) => branch(source, depth),
            Cow::Owned(source) => owned(branch(&source, depth)),
        },
    }
}

fn branch(source: &str, depth: usize) -> Part<'_> {
    let mut nesting = 0;
    let title = Parser::new(source)
        .into_offset_iter()
        .find_map(|(event, range)| {
            match event {
                Event::Start(Tag::Paragraph) if nesting == 0 => return Some(range),
                Event::Start(_) => nesting += 1,
                Event::End(_) => nesting -= 1,
                _ => {}
            }
            None
        })
        .unwrap_or(0..0);
    let mut children = body(&source[..title.start], Some(Kind::Tree), depth);
    children.extend(body(&source[title.end..], Some(Kind::Tree), depth));
    block(Kind::Branch, source[title].trim(), children)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fmt::Write as _;

    fn outline(parts: &[Part<'_>]) -> String {
        fn visit(output: &mut String, parts: &[Part<'_>], depth: usize) {
            for part in parts {
                match part {
                    Part::Markdown(source) if !source.trim().is_empty() => {
                        writeln!(output, "{depth}: {}", source.trim()).unwrap();
                    }
                    Part::Markdown(_) => {}
                    Part::Block {
                        kind,
                        title,
                        children,
                    } => {
                        writeln!(output, "{depth}: {kind:?} {title}").unwrap();
                        visit(output, children, depth + 1);
                    }
                }
            }
        }
        let mut result = String::new();
        visit(&mut result, parts, 0);
        result
    }

    #[test]
    fn aliases_and_alerts_share_callout_kinds_but_not_generic_quotes() {
        for (name, expected) in [
            ("INFO", Kind::Note),
            ("hint", Kind::Tip),
            ("important", Kind::Important),
            ("warn", Kind::Warning),
            ("danger", Kind::Caution),
            ("error", Kind::Caution),
            ("insight", Kind::Insight),
        ] {
            let source = format!("::: {name}[**Title**]\r\nRead this.\r\n:::");
            let alert = format!("> [!{name}] **Title**\r\n> Read this.\r\n");
            for source in [&source, &alert] {
                let parts = parse(source).unwrap();
                assert!(matches!(&parts[0], Part::Block { kind, title, .. }
                    if *kind == expected && title.as_ref() == "**Title**"));
                assert!(outline(&parts).contains("1: Read this."));
            }
        }
        assert!(parse("> [!fold] Ordinary quote\n> More text").is_none());
        assert!(parse("> A quotation\n> [!NOTE] Quoted syntax").is_none());
    }

    #[test]
    fn an_alert_dequotes_nested_rich_blocks_without_capturing_later_paragraphs() {
        let source = "> [!NOTE]\n> Intro.\n>\n> :::hint Nested\n> Body.\n> :::\n\nOutside.";
        assert_eq!(
            outline(&parse(source).unwrap()),
            "0: Note \n1: Intro.\n1: Tip Nested\n2: Body.\n0: Outside.\n",
        );
    }

    #[test]
    fn explicit_group_closer_matches_the_outer_width_before_a_shorter_inner_width() {
        let source = "::::tabs\nIntro\n:::tab[A]\nalpha\n:::\n:::tab B\nbeta\n::::\nafter";
        assert_eq!(
            outline(&parse(source).unwrap()),
            "0: Tabs \n1: Intro\n1: Tab A\n2: alpha\n1: Tab B\n2: beta\n0: after\n",
        );
    }

    #[test]
    fn implicit_members_group_by_kind_and_keep_a_streaming_last_member() {
        let source = "::: card[Option A]\nSee **details**.\n:::\n\n\
                      :::card Option B\nFast.\n:::\n\n\
                      Separate.\n:::column Left\nLeft body.\n:::\n\
                      :::column\nPartial";
        assert_eq!(
            outline(&parse(source).unwrap()),
            "0: Cards \n1: Card Option A\n2: See **details**.\n1: Card Option B\n2: Fast.\n\
             0: Separate.\n0: Columns \n1: Column Left\n2: Left body.\n1: Column \n2: Partial\n",
        );
        assert_eq!(
            outline(&parse("::: GRID\n:::card Choice\nLive text").unwrap()),
            "0: Cards \n1: Card Choice\n2: Live text\n",
        );
    }

    #[test]
    fn unknown_and_literal_markers_are_not_rich_blocks_or_premature_closers() {
        let literal = ":::unrecognized\n: : :\n:::\n\n\
                       ```md\n:::note\n```\n\n\
                       Write `code\n:::warning\n:::` here.";
        assert!(parse(literal).is_none());
        let source = ":::note\n:::unknown\nordinary\n:::\n\n\
                      ~~~md\n:::\n~~~\n\n    :::\n\n\
                      Write `code\n:::\n` here.\n\nStill in note.\n:::\nAfter";
        let parts = parse(source).unwrap();
        let Part::Block {
            kind: Kind::Note,
            children,
            ..
        } = &parts[0]
        else {
            panic!("expected a note");
        };
        assert_eq!(
            outline(children),
            "0: :::unknown\nordinary\n:::\n\n~~~md\n:::\n~~~\n\n    :::\n\n\
             Write `code\n:::\n` here.\n\nStill in note.\n"
        );
        assert_eq!(parts[1], Part::Markdown(Cow::Borrowed("After")));
    }

    #[test]
    fn html_details_can_nest_with_markdown_and_hide_code_closers() {
        let source = "<DETAILS open>\n<summary class=\"plain\">**Outer**</summary>\n\n\
                      Literal `</details>`.\n\n```html\n</details>\n```\n\n\
                      <details><summary>Nested</summary>\n\n:::fold Deeper\nHidden.\n:::\n\n\
                      </details>\n</DETAILS>\nAfter";
        assert_eq!(
            outline(&parse(source).unwrap()),
            "0: Details **Outer**\n1: Literal `</details>`.\n\n```html\n</details>\n```\n\
             1: Details Nested\n2: Details Deeper\n3: Hidden.\n0: After\n",
        );
        assert_eq!(
            outline(&parse("<details><summary>Still receiving</summary>\nDraft").unwrap()),
            "0: Details Still receiving\n1: Draft\n"
        );
        let compact =
            "<details>\n<details>\nLiteral `</details>`.\n</details>\nStill inside.\n</details>";
        assert_eq!(
            outline(&parse(compact).unwrap()),
            "0: Details \n1: Details \n2: Literal `</details>`.\n1: Still inside.\n",
        );
    }

    #[test]
    fn steps_use_direct_items_and_preserve_nested_lists_and_prose() {
        let source = ":::timeline\nBefore.\n\n7. [x] **Fixed**\n   - Regression coverage\n\
                      8. [!] Still broken\n\nExplanation.\n\n- ○ Waiting\n- Untouched\n:::";
        assert_eq!(
            outline(&parse(source).unwrap()),
            "0: Steps \n1: Before.\n1: Step ✓\n2: **Fixed**\n- Regression coverage\n\
             1: Step ✗\n2: Still broken\n1: Explanation.\n1: Step ○\n2: Waiting\n\
             1: Step ○\n2: Untouched\n",
        );
    }

    #[test]
    fn stats_keep_the_entire_value_label_and_continuation() {
        let source = ":::metrics\n- 40 ms → **2 ms** · p50 latency\n  under load\n  - Cached\n\
                      - 20 · passing\n\nBecause this was a warm run.\n\n\
                      - 16 · cold start\n:::";
        assert_eq!(
            outline(&parse(source).unwrap()),
            "0: Stats \n1: Stat \n2: 40 ms → **2 ms** · p50 latency\nunder load\n- Cached\n\
             1: Stat \n2: 20 · passing\n1: Because this was a warm run.\n\
             1: Stat \n2: 16 · cold start\n",
        );
    }

    #[test]
    fn tree_keeps_inline_labels_nested_branches_and_explanatory_blocks() {
        let source = ":::tree\n- `src/`\n\n  Code lives here.\n\n  - main.rs\n  - parse/\n    - block.rs\n\
                      - Cargo.toml\n\nBuild artifacts are separate.\n\n- target/\n:::";
        assert_eq!(
            outline(&parse(source).unwrap()),
            "0: Tree \n1: Branch `src/`\n2: Code lives here.\n\
             2: Branch main.rs\n2: Branch parse/\n3: Branch block.rs\n1: Branch Cargo.toml\n\
             1: Build artifacts are separate.\n1: Branch target/\n",
        );
    }

    #[test]
    fn deeper_than_the_rich_limit_preserves_the_streamed_remainder_as_markdown() {
        let source = format!("{}Deep text.", ":::note\n".repeat(MAX_DEPTH + 3));
        let parts = parse(&source).unwrap();
        let mut cursor = &parts[..];
        for _ in 0..MAX_DEPTH {
            let [
                Part::Block {
                    kind: Kind::Note,
                    children,
                    ..
                },
            ] = cursor
            else {
                panic!("expected a nested note");
            };
            cursor = children;
        }
        assert_eq!(
            cursor,
            &[Part::Markdown(Cow::Borrowed(
                ":::note\n:::note\n:::note\nDeep text."
            ))]
        );
    }
}
