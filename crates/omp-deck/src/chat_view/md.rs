//! Bare-link recognition for Markdown paragraphs.

/// Byte ranges of the bare `http(s)://` URLs of `s` (trailing punctuation and unbalanced closing
/// brackets excluded).
pub fn url_ranges(s: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(off) = s[from..].find("http") {
        let start = from + off;
        let rest = &s[start..];
        let scheme = if rest.starts_with("https://") {
            8
        } else if rest.starts_with("http://") {
            7
        } else {
            from = start + 4;
            continue;
        };
        let boundary = s[..start]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_alphanumeric());
        if !boundary {
            from = start + scheme;
            continue;
        }
        let mut end = start
            + rest
                .find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '`'))
                .unwrap_or(rest.len());
        while let Some(c) = s[start..end].chars().next_back() {
            let u = &s[start..end];
            let trim = match c {
                '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '*' => true,
                ')' => u.matches(')').count() > u.matches('(').count(),
                ']' => u.matches(']').count() > u.matches('[').count(),
                '}' => u.matches('}').count() > u.matches('{').count(),
                _ => false,
            };
            if !trim {
                break;
            }
            end -= c.len_utf8();
        }
        if end > start + scheme {
            out.push((start, end));
        }
        from = end.max(start + scheme);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bare_urls_keep_balanced_punctuation_and_use_byte_offsets() {
        let source = "✓ (https://a.b/c_(d)), foohttp://bad.test https://ok.test/end.";
        let links: Vec<_> = url_ranges(source)
            .into_iter()
            .map(|(a, b)| &source[a..b])
            .collect();
        assert_eq!(links, ["https://a.b/c_(d)", "https://ok.test/end"]);
    }
}
