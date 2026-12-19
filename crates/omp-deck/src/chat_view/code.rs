//! Unified-diff line classification and hunk headers.

/// What a line of a unified diff is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Add,
    Del,
    Ctx,
    /// `@@ -a,b +c,d @@ …`
    Hunk,
    /// File headers, `index …`.
    Meta,
    /// `\ No newline at end of file`: a note on the line before it.
    NoEol,
}

/// Classifies one line of unified diff text; `in_hunk` tells whether the line can be hunk content
/// (inside a hunk `--- x` is a deleted line, outside it is a file header).
pub fn classify(line: &str, in_hunk: bool) -> Kind {
    const META: [&str; 13] = [
        "diff ",
        "index ",
        "new file",
        "deleted file",
        "old mode",
        "new mode",
        "similarity index",
        "dissimilarity index",
        "rename from",
        "rename to",
        "copy from",
        "copy to",
        "Binary files",
    ];
    if line.starts_with("@@") {
        return Kind::Hunk;
    }
    if line.starts_with('\\') {
        return Kind::NoEol;
    }
    if META.iter().any(|m| line.starts_with(m)) {
        return Kind::Meta;
    }
    if !in_hunk && (line.starts_with("--- ") || line.starts_with("+++ ")) {
        return Kind::Meta;
    }
    match line.as_bytes().first() {
        Some(b'+') => Kind::Add,
        Some(b'-') => Kind::Del,
        Some(b' ') | None => Kind::Ctx,
        Some(_) => Kind::Meta,
    }
}

/// `@@ -a[,b] +c[,d] @@` → (a, b, c, d); a missing length is 1.
pub fn parse_hunk(line: &str) -> Option<(u32, u32, u32, u32)> {
    let rest = line.strip_prefix("@@ -")?;
    let (old, rest) = rest.split_once(" +")?;
    let new = rest.split_once(" @@").map_or(rest, |(n, _)| n);
    let pair = |s: &str| -> Option<(u32, u32)> {
        match s.split_once(',') {
            Some((a, b)) => Some((a.parse().ok()?, b.parse().ok()?)),
            None => Some((s.parse().ok()?, 1)),
        }
    };
    let (os, ol) = pair(old)?;
    let (ns, nl) = pair(new)?;
    Some((os, ol, ns, nl))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_lines_are_classified() {
        assert_eq!(classify("@@ -1,2 +1,3 @@ fn x", false), Kind::Hunk);
        assert_eq!(classify("diff --git a/x b/x", true), Kind::Meta);
        assert_eq!(classify("index 12ab..34cd 100644", false), Kind::Meta);
        assert_eq!(classify("--- a/x", false), Kind::Meta);
        assert_eq!(classify("+++ b/x", false), Kind::Meta);
        assert_eq!(classify("\\ No newline at end of file", true), Kind::NoEol);
        assert_eq!(classify("+added", true), Kind::Add);
        assert_eq!(classify("-removed", true), Kind::Del);
        assert_eq!(classify(" context", true), Kind::Ctx);
        assert_eq!(classify("", true), Kind::Ctx);
        // Inside a hunk a line that looks like a header is content.
        assert_eq!(classify("--- a rule", true), Kind::Del);
        assert_eq!(classify("+++ b", true), Kind::Add);
    }

    #[test]
    fn hunk_headers_parse() {
        assert_eq!(parse_hunk("@@ -10,3 +12,4 @@ fn x"), Some((10, 3, 12, 4)));
        assert_eq!(parse_hunk("@@ -1 +1 @@"), Some((1, 1, 1, 1)));
        assert_eq!(parse_hunk("@@ nonsense @@"), None);
    }
}
