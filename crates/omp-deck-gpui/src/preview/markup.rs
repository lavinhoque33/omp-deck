//! This only finds the edges of a candidate; the worker still validates and renders it.
use super::{Format, MAX_SOURCE};

pub(crate) const MAX_IMAGE_TAG: usize = 4 * 1024 * 1024;

pub(crate) enum Raw {
    Drawing(Format),
    Image,
}

struct Tag<'a> {
    name: &'a str,
    end: usize,
    close: bool,
    empty: bool,
}

fn tag(s: &str) -> Option<Tag<'_>> {
    let mut bytes = s.as_bytes().iter().copied().enumerate();
    if bytes.next()?.1 != b'<' {
        return None;
    }
    let (mut from, mut first) = bytes.next()?;
    let close = first == b'/';
    if close {
        (from, first) = bytes.next()?;
    }
    if !first.is_ascii_alphabetic() {
        return None;
    }
    let (mut i, mut b) =
        bytes.find(|&(_, b)| !b.is_ascii_alphanumeric() && !matches!(b, b'-' | b':'))?;
    let name = &s[from..i];
    if !matches!(b, b'/' | b'>') && !b.is_ascii_whitespace() {
        return None;
    }
    let mut quote = None;
    loop {
        match (quote, b) {
            (Some(active), b) if b == active => quote = None,
            (None, b'\'' | b'"') => quote = Some(b),
            (None, b'<') => return None,
            (None, b'>') => {
                return Some(Tag {
                    name,
                    end: i + 1,
                    close,
                    empty: s.as_bytes()[i - 1] == b'/',
                });
            }
            _ => {}
        }
        (i, b) = bytes.next()?;
    }
}

fn named(name: &str, set: &str) -> bool {
    set.split_ascii_whitespace()
        .any(|x| name.eq_ignore_ascii_case(x))
}

fn void(name: &str) -> bool {
    named(
        name,
        "br hr img meta base link input source track wbr area col embed param",
    )
}

fn raw_text(name: &str) -> bool {
    named(
        name,
        "style script textarea title xmp iframe noembed noframes",
    )
}

fn opaque(s: &str) -> Option<Option<usize>> {
    for (prefix, close) in [
        ("<!--", "-->"),
        ("<![CDATA[", "]]>"),
        ("<?", "?>"),
        ("<!", ">"),
    ] {
        if let Some(rest) = s.strip_prefix(prefix) {
            return Some(rest.find(close).map(|i| prefix.len() + i + close.len()));
        }
    }
    None
}

fn looks_like_tag(s: &str) -> bool {
    s.as_bytes()
        .get(1)
        .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'/')
}

fn end_tag(s: &str, top: &Tag<'_>) -> Option<usize> {
    if (top.empty && !raw_text(top.name)) || void(top.name) {
        return Some(top.end);
    }
    let mut at = top.end;
    let mut depth = 1usize;
    let mut raw = raw_text(top.name).then_some(top.name);
    while let Some(next) = s[at..].find('<') {
        at += next;
        let rest = &s[at..];
        if raw.is_none()
            && let Some(len) = opaque(rest)
        {
            at += len?;
            continue;
        }
        // Raw text only ends at its matching closing tag. Do not repeatedly
        // try to parse bogus opening tags from CSS or script strings.
        if raw.is_some() && !rest.starts_with("</") {
            at += 1;
            continue;
        }
        let Some(next) = tag(rest) else {
            if looks_like_tag(rest) {
                return None;
            }
            at += 1;
            continue;
        };
        at += next.end;
        if let Some(name) = raw {
            if !next.close || !next.name.eq_ignore_ascii_case(name) {
                // A would-be tag can straddle the actual closing raw-text tag.
                at -= next.end - 1;
                continue;
            }
            raw = None;
        } else if !next.close && !next.empty && raw_text(next.name) {
            raw = Some(next.name);
        }
        if next.name.eq_ignore_ascii_case(top.name) {
            if next.close {
                depth -= 1;
                if depth == 0 {
                    return Some(at);
                }
            } else if !next.empty {
                depth += 1;
            }
        }
    }
    None
}

fn prefix(s: &str, limit: usize) -> &str {
    let end = s.floor_char_boundary(s.len().min(limit));
    &s[..end]
}

pub(crate) fn at(s: &str) -> Option<(usize, Raw)> {
    let raw_img = s
        .get(..4)
        .is_some_and(|start| start.eq_ignore_ascii_case("<img"))
        && s.as_bytes()
            .get(4)
            .is_some_and(|b| b.is_ascii_whitespace() || matches!(b, b'/' | b'>'));
    if raw_img {
        return tag(prefix(s, MAX_IMAGE_TAG)).map(|t| (t.end, Raw::Image));
    }
    let s = prefix(s, MAX_SOURCE);
    let mut rest = s;
    if let Some(xml) = rest.strip_prefix("<?xml ") {
        rest = xml[xml.find("?>")? + 2..].trim_start();
    } else if rest
        .get(..9)
        .is_some_and(|s| s.eq_ignore_ascii_case("<!doctype"))
    {
        rest = rest[rest.find('>')? + 1..].trim_start();
    }
    // CSS on its own has no drawing. Include leading style blocks with the HTML they style.
    let mut styled = false;
    let (top, end) = loop {
        let top = tag(rest)?;
        if top.close {
            return None;
        }
        if !top.name.eq_ignore_ascii_case("style") {
            break (top.name, end_tag(rest, &top)?);
        }
        styled = true;
        rest = rest[end_tag(rest, &top)?..].trim_start();
    };
    let format = if top == "svg" && !styled {
        Format::Svg
    } else if named(
        top,
        "a abbr address article aside b blockquote br button caption cite code dd del div dl dt em figcaption figure footer h1 h2 h3 h4 h5 h6 head header hr html i img kbd label li main mark nav ol p pre s samp section small span strong summary table tbody td th thead tfoot tr u ul var svg",
    ) {
        Format::Html
    } else {
        return None;
    };
    Some((s.len() - rest.len() + end, Raw::Drawing(format)))
}

/// Locate tags in already-bounded HTML without mistaking comments, quoted attributes,
/// SVG, or literal code samples for HTML image elements.
pub(super) fn images(html: &str) -> impl Iterator<Item = std::ops::Range<usize>> {
    let mut at = 0;
    std::iter::from_fn(move || {
        loop {
            at += html[at..].find('<')?;
            let start = at;
            let rest = &html[start..];
            if let Some(len) = opaque(rest) {
                at += len?;
                continue;
            }
            let Some(t) = tag(rest) else {
                if looks_like_tag(rest) {
                    return None;
                }
                at += 1;
                continue;
            };
            at += t.end;
            if t.close {
                continue;
            }
            if raw_text(t.name) || named(t.name, "pre code svg") {
                at = start + end_tag(rest, &t)?;
            } else if t.name.eq_ignore_ascii_case("img") {
                return Some(start..at);
            }
        }
    })
}
