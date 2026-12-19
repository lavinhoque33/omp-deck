//! Plain text and clipboard text from TSP nodes and formatted spans.

use serde_json::Value;

use super::snap::SNode;

/// Private-use codepoints (Nerd Font icons in omp's spans): never drawn.
pub fn is_pua(c: char) -> bool {
    matches!(c, '\u{E000}'..='\u{F8FF}' | '\u{F0000}'..='\u{FFFFD}' | '\u{100000}'..='\u{10FFFD}')
}

/// `s` without private-use characters (borrowed when it has none).
pub fn clean(s: &str) -> std::borrow::Cow<'_, str> {
    if s.chars().any(is_pua) {
        s.chars().filter(|c| !is_pua(*c)).collect::<String>().into()
    } else {
        s.into()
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
        if !tokens
            .split_whitespace()
            .any(|x| x == "icon" || x == "hide")
        {
            s.push_str(&clean(t));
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
        assert!(is_pua('\u{F0001}'));
        assert!(!is_pua('é'));
        let spans = [
            json!({"t": "\u{f015}", "s": "icon"}),
            json!({"t": " home \u{e0a0}", "s": "strong"}),
        ];
        assert_eq!(spans_plain(&spans), " home ");
    }
}
