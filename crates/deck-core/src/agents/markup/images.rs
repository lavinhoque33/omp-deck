//! Only extract image metadata. Never forward HTML attributes to a browser or a file reader.
use std::{borrow::Cow, ops::Range};

use pulldown_cmark::{Event, Parser, Tag};

pub struct ReplyImage<'a> {
    pub range: Range<usize>,
    pub src: Cow<'a, str>,
    pub alt: &'a str,
}

/// Exact non-overlapping byte spans. Authorization and path decoding belong to the caller.
pub fn reply_images(text: &str) -> impl Iterator<Item = ReplyImage<'_>> {
    regions(text).flat_map(move |(range, html)| {
        let start = range.start;
        let raw = &text[range];
        let (markup, markdown) = if html { (raw, "") } else { ("", raw) };
        html_images(markup, start).chain(markdown_images(markdown, start))
    })
}

/// An HTML block in CommonMark can swallow all the way to the next blank line,
/// including adjacent code fences. Split those first. Only complete HTML drawings
/// opt into image extraction; ordinary code and streaming fences stay literal.
fn regions(text: &str) -> impl Iterator<Item = (Range<usize>, bool)> + '_ {
    let mut at = 0;
    let mut fence = None;
    let mut html = false;
    std::iter::from_fn(move || {
        let mut start = at;
        while at < text.len() {
            let pos = at;
            at = super::line_end(text, pos);
            let line = &text[pos..at];
            let inside = fence.is_some();
            if super::in_fence(&mut fence, line) {
                if !inside {
                    let lang = line
                        .trim_start()
                        .trim_start_matches(['`', '~'])
                        .split_whitespace()
                        .next()
                        .unwrap_or_default();
                    html = lang.eq_ignore_ascii_case("html") || lang.eq_ignore_ascii_case("htm");
                    if start < pos {
                        return Some((start..pos, false));
                    }
                    start = at;
                } else if fence.is_none() {
                    if html {
                        return Some((start..pos, true));
                    }
                    start = at;
                }
            }
        }
        (fence.is_none() && start < at).then_some((start..at, false))
    })
}

fn markdown_images(text: &str, base: usize) -> impl Iterator<Item = ReplyImage<'_>> {
    let mut end = 0;
    let mut next_line = 0;
    let mut indented = false;
    Parser::new(text)
        .into_offset_iter()
        .flat_map(move |(event, span)| {
            let raw = &text[span.clone()];
            let start = base + span.start;
            let mut html = "";
            let mut image = None;
            if span.start >= end {
                match event {
                    Event::Start(Tag::Image { dest_url, .. }) => {
                        end = span.end;
                        if raw.len() <= 4096 && !dest_url.is_empty() {
                            let alt = raw
                                .strip_prefix("![")
                                .and_then(|s| s.split_once(']'))
                                .map_or("", |(a, _)| a);
                            image = Some(ReplyImage {
                                range: start..base + end,
                                src: dest_url.into(),
                                alt,
                            });
                        }
                    }
                    Event::Start(Tag::HtmlBlock) | Event::InlineHtml(_) => {
                        end = span.end;
                        html = raw;
                    }
                    _ => {}
                }
            }
            image.into_iter().chain(html_images(html, start))
        })
        .filter(move |image| {
            // CommonMark keeps an indented continuation of a paragraph inline,
            // but the phone treats these examples as literal code.
            let at = image.range.start - base;
            if at >= next_line {
                let line = text[next_line..at].rsplit('\n').next().unwrap_or_default();
                indented =
                    line.starts_with("    ") || line.trim_start_matches(' ').starts_with('\t');
                next_line = super::line_end(text, at);
            }
            !indented
        })
}

/// Skip whole tags (including quoted `>`); do not pick up examples in attributes,
/// comments, raw-text elements or preformatted code. Stop on ambiguous input.
fn html_images(mut html: &str, mut offset: usize) -> impl Iterator<Item = ReplyImage<'_>> {
    std::iter::from_fn(move || {
        while let Some(start) = html.find('<') {
            let tag = &html[start..];
            let mut quote = None;
            let close = tag.char_indices().find_map(|(i, ch)| {
                if let Some(q) = quote {
                    if ch == q {
                        quote = None;
                    }
                } else if matches!(ch, '\'' | '"') {
                    quote = Some(ch);
                } else if ch == '>' {
                    return Some(i + 1);
                }
                None
            })?;
            let name = tag[1..close - 1]
                .split([' ', '\t', '\r', '\n', '/'])
                .next()?;
            if name.eq_ignore_ascii_case("!doctype") {
                html = &tag[close..];
                offset += start + close;
                continue;
            }
            if name.eq_ignore_ascii_case("style") {
                let rest = &tag[close..];
                let end = rest
                    .as_bytes()
                    .windows(8)
                    .position(|w| w.eq_ignore_ascii_case(b"</style>"))?
                    + 8;
                html = &rest[end..];
                offset += start + close + end;
                continue;
            }
            if name.starts_with(['!', '?'])
                || ["script", "pre", "code", "textarea", "template"]
                    .iter()
                    .any(|s| name.eq_ignore_ascii_case(s))
            {
                return None;
            }
            let begin = offset + start;
            offset = begin + close;
            html = &tag[close..];
            if close > 4096 || !name.eq_ignore_ascii_case("img") {
                continue;
            }
            if let Some((src, alt)) = attributes(&tag[4..close - 1]) {
                let src = if src.contains("&amp;") {
                    Cow::Owned(src.replace("&amp;", "&"))
                } else {
                    Cow::Borrowed(src)
                };
                return Some(ReplyImage {
                    range: begin..offset,
                    src,
                    alt,
                });
            }
        }
        None
    })
}

fn attributes(mut s: &str) -> Option<(&str, &str)> {
    let mut src = None;
    let mut alt = None;
    loop {
        s = s.trim_start();
        if s.is_empty() || s == "/" {
            return Some((src?, alt.unwrap_or_default()));
        }
        let key_end = s.find(|c: char| c.is_whitespace() || c == '=')?;
        let key = &s[..key_end];
        s = s[key_end..].trim_start().strip_prefix('=')?.trim_start();
        let value;
        if let Some(q @ ('\'' | '"')) = s.chars().next() {
            (value, s) = s[1..].split_once(q)?;
            if !s.is_empty() && !s.starts_with(char::is_whitespace) && s != "/" {
                return None;
            }
        } else {
            (value, s) = s.split_at(s.find(char::is_whitespace).unwrap_or(s.len()));
        }
        if key.eq_ignore_ascii_case("src") && src.is_none() && !value.is_empty() {
            src = Some(value);
        } else if key.eq_ignore_ascii_case("alt") && alt.is_none() {
            alt = Some(value);
        } else if ![
            "width",
            "height",
            "title",
            "class",
            "style",
            "loading",
            "decoding",
            "aria-label",
            "id",
        ]
        .iter()
        .any(|k| key.eq_ignore_ascii_case(k))
        {
            return None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_image_spans_exclude_code_and_preserve_prose() {
        let text = "α `![example](bad.png)` <IMG SRC = 'a.png' alt=one loading=lazy> plus ![two](<b c.jpg>)\n\n<figure><img\n src='d.webp' title='>'/><img src=e.png></figure>\n```rust\n<img src='bad.png'>\n```";
        let images = reply_images(text)
            .map(|i| (&text[i.range], i.src.into_owned(), i.alt))
            .collect::<Vec<_>>();
        assert_eq!(
            images,
            [
                (
                    "<IMG SRC = 'a.png' alt=one loading=lazy>",
                    "a.png".into(),
                    "one"
                ),
                ("![two](<b c.jpg>)", "b c.jpg".into(), "two"),
                ("<img\n src='d.webp' title='>'/>", "d.webp".into(), ""),
                ("<img src=e.png>", "e.png".into(), ""),
            ]
        );
    }
}
