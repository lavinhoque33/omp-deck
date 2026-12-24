//! Bare-link recognition for Markdown paragraphs.

/// Byte ranges of the bare `http(s)://` URLs and session links of `s` (trailing punctuation and
/// unbalanced closing brackets excluded).
pub fn url_ranges(s: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(off) = s[from..].find("://") {
        let colon = from + off;
        let Some(name) = ["https", "http", deck_core::links::SCHEME]
            .into_iter()
            .find(|name| s[from..colon].ends_with(name))
        else {
            from = colon + 3;
            continue;
        };
        let (start, scheme) = (colon - name.len(), name.len() + 3);
        let rest = &s[start..];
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
        let link = &s[start..end];
        if end > start + scheme
            && (!deck_core::links::is_link(link) || deck_core::links::session_of(link).is_some())
        {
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

    #[test]
    fn session_links_are_links_and_other_addresses_of_ours_are_not() {
        let good = "omp-deck://session/0199f0aa-1111-7222-8333-444455556666";
        let source = format!("see {good}, or omp-deck://run/rm-rf-0000 and omp-deck://session/x.");
        let links: Vec<_> = url_ranges(&source)
            .into_iter()
            .map(|(a, b)| &source[a..b])
            .collect();
        assert_eq!(links, [good]);
    }
}
