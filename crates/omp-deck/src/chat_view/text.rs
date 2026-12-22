//! Plain text and clipboard text from TSP nodes and formatted spans.

use serde_json::Value;

use super::snap::SNode;

/// Private-use codepoints (Nerd Font icons in omp's spans): never drawn.
pub fn is_pua(c: char) -> bool {
    matches!(c, '\u{E000}'..='\u{F8FF}' | '\u{F0000}'..='\u{FFFFD}' | '\u{100000}'..='\u{10FFFD}')
}

/// The icon omp writes for a protected secret (`chip.secret`). Unlike its other icons it is
/// content: without it "deploy with ⟨lock⟩ #1" reads as a bare "#1".
const SECRET_CHIP: char = '\u{f023}';

/// `s` without private-use characters, a secret's chip as 🔒 (borrowed when it has none).
pub fn clean(s: &str) -> std::borrow::Cow<'_, str> {
    if s.chars().any(is_pua) {
        let shown = |c| match c {
            SECRET_CHIP => Some('🔒'),
            c => (!is_pua(c)).then_some(c),
        };
        s.chars().filter_map(shown).collect::<String>().into()
    } else {
        s.into()
    }
}

/// What a span with the style `tokens` shows; `None` hides it. Of omp's `icon` spans only a
/// secret's chip says something. omp drops the spaces beside an icon, for the terminal to add.
pub fn span_text<'a>(t: &'a str, tokens: &str) -> Option<std::borrow::Cow<'a, str>> {
    let mut tokens = tokens.split_whitespace();
    match tokens.find(|x| matches!(*x, "icon" | "hide")) {
        None => Some(clean(t)),
        Some("icon") if t.contains(SECRET_CHIP) => Some(" 🔒 ".into()),
        _ => None,
    }
}

/// The text of `spans` without styling (for tooltips, copy, measuring).
pub fn spans_plain(spans: &[Value]) -> String {
    let mut s = String::new();
    for span in spans {
        let (t, tokens) = match span {
            Value::String(t) => (t.as_str(), ""),
            Value::Object(o) => (
                o.get("t").and_then(Value::as_str).unwrap_or_default(),
                o.get("s").and_then(Value::as_str).unwrap_or_default(),
            ),
            _ => continue,
        };
        if let Some(text) = span_text(t, tokens) {
            s.push_str(&text);
        }
    }
    s
}

/// A prop that is either plain text or a span array, as plain text (`None` when absent or empty).
pub fn prop(n: &SNode, key: &str) -> Option<String> {
    let t = prop_value(n.get(key)?);
    (!t.is_empty()).then_some(t)
}

/// `v` (a string or a span array) as plain text.
pub fn prop_value(v: &Value) -> String {
    match v {
        Value::String(s) => clean(s).into_owned(),
        Value::Array(a) => spans_plain(a),
        _ => String::new(),
    }
}

/// Plain text of a node: `spans` flattened, else `text`.
pub fn node_plain(n: &SNode) -> String {
    let spans = n.arr("spans");
    if spans.is_empty() {
        clean(n.text()).into_owned()
    } else {
        spans_plain(spans)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn private_use_glyphs_are_dropped_everywhere() {
        assert_eq!(clean("a\u{f121}b\u{e0b0}c"), "abc");
        assert_eq!(clean("plain"), "plain");
        assert_eq!(
            clean("deploy with \u{f023} #1 now"),
            "deploy with 🔒 #1 now"
        );
        assert!(is_pua('\u{F0001}'));
        assert!(!is_pua('é'));
        let spans = [
            json!({"t": "\u{f015}", "s": "icon"}),
            json!({"t": " home \u{e0a0}", "s": "strong"}),
        ];
        assert_eq!(spans_plain(&spans), " home ");
        let queued = [
            json!({"t": "deploy with"}),
            json!({"t": "\u{f023}", "s": "warning strong icon"}),
            json!({"t": "#1 now"}),
        ];
        assert_eq!(spans_plain(&queued), "deploy with 🔒 #1 now");
    }
}
