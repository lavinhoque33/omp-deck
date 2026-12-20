//! Agent reader coordinates are card ordinals. Keep only indices into the gateway snapshot,
//! including for parallel calls whose results arrive out of order.
use super::{Entry, Item, agent::parsed, document::Document};
use serde_json::Value;
use std::{collections::HashMap, fmt::Write, sync::Arc};

#[derive(Default)]
pub(super) struct Cards {
    pub source: Arc<Vec<Item>>,
    rows: Vec<(usize, Option<usize>)>,
}

impl Cards {
    pub fn new(source: Arc<Vec<Item>>) -> Self {
        let mut rows: Vec<(usize, Option<usize>)> = Vec::with_capacity(source.len());
        let mut pending = HashMap::new();
        for (index, item) in source.iter().enumerate() {
            match item {
                Item::ToolCall { call_id, name, .. } if !call_id.is_empty() => {
                    pending.insert(call_id, (name, rows.len()));
                }
                Item::ToolResult { call_id, name, .. } => {
                    if let Some(&(tool, call)) = pending.get(call_id)
                        && (name.is_empty() || tool == name)
                    {
                        pending.remove(call_id);
                        rows[call].1 = Some(index);
                        continue;
                    }
                }
                Item::User { .. } | Item::Exit { .. } => pending.clear(),
                _ => {}
            }
            rows.push((index, None));
        }
        Self { source, rows }
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn get(&self, row: usize) -> Option<&Item> {
        Some(&self.source[self.rows.get(row)?.0])
    }

    pub fn iter(&self) -> impl Iterator<Item = &Item> {
        self.rows.iter().map(|&(i, _)| &self.source[i])
    }

    pub fn common(&self, other: &Self) -> usize {
        self.rows
            .iter()
            .zip(&other.rows)
            .take_while(|(a, b)| {
                self.source[a.0] == other.source[b.0]
                    && a.1.map(|i| &self.source[i]) == b.1.map(|i| &other.source[i])
            })
            .count()
    }

    pub fn entry(&self, row: usize) -> Option<Entry<'_>> {
        let mut entry = Entry::new(self.get(row)?);
        if let Some(index) = self.rows[row].1 {
            entry.result = Some(&self.source[index]);
        }
        Some(entry)
    }
}

impl<'a> Entry<'a> {
    pub(super) fn arguments(&self) -> Option<&'a serde_json::Map<String, Value>> {
        let Item::ToolCall {
            args_value: Some(Value::Object(args)),
            ..
        } = self.item
        else {
            return None;
        };
        (!args.is_empty() && self.written_markdown().is_none()).then_some(args)
    }

    pub(super) fn command(&self) -> Option<&'a str> {
        let args = self.arguments()?;
        args.get("command").or_else(|| args.get("code"))?.as_str()
    }

    pub(super) fn result_text(&self) -> Option<&'a str> {
        match self.result {
            Some(Item::ToolResult { text, .. }) => Some(text),
            _ => None,
        }
    }

    pub(super) fn card_document(&self, raw: bool) -> Document {
        let mut doc = if raw {
            Document::literal(
                self.body,
                if matches!(self.item, Item::ToolCall { .. }) {
                    "json"
                } else {
                    ""
                },
            )
        } else if let Some(args) = self.arguments() {
            arguments(args)
        } else {
            parsed(self)
        };
        if let Some(result) = self.result {
            let output = Entry::new(result);
            let body = if !raw && output.preview().is_some() {
                parsed(&output)
            } else {
                Document::literal(output.body, "Output")
            };
            doc.0.extend(body.0);
        }
        doc
    }
}

// Only the command/code block is copied as executable text. Keep options and nested
// values separate; never route untrusted arguments through the Markdown renderer.
fn arguments(args: &serde_json::Map<String, Value>) -> Document {
    let primary = ["command", "code", "patch", "content"]
        .into_iter()
        .find_map(|key| {
            args.get(key)?
                .as_str()
                .filter(|text| !text.is_empty())
                .map(|text| (key, text))
        });
    let mut options = String::new();
    for (key, value) in args {
        if primary.is_some_and(|(name, _)| name == key) {
            continue;
        }
        if !options.is_empty() {
            options.push('\n');
        }
        options.push_str(key);
        options.push_str(": ");
        match value {
            Value::String(s) if !s.is_empty() => options.push_str(s),
            other => {
                let _ = write!(options, "{other}");
            }
        }
    }
    let mut doc = Document::literal(&options, "Arguments");
    if let Some((key, text)) = primary {
        let language = match key {
            "command" => "bash",
            "patch" => "diff",
            "code" => "Code",
            _ => "Content",
        };
        doc.0.extend(Document::literal(text, language).0);
    }
    doc
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn call(id: &str) -> Item {
        let args = json!({"command":"printf 'hello'\\n\npwd", "timeout": 20});
        Item::ToolCall {
            call_id: id.into(),
            name: "bash".into(),
            summary: "Run checks".into(),
            intent: None,
            args: args.to_string(),
            args_value: Some(args),
        }
    }

    fn result(id: &str, text: &str) -> Item {
        Item::ToolResult {
            call_id: id.into(),
            name: "bash".into(),
            text: text.into(),
            is_error: false,
            truncated: false,
            details: None,
            images: vec![],
        }
    }

    #[test]
    fn parallel_calls_keep_their_own_outputs_and_late_results_invalidate_the_card() {
        let mut items = vec![call("one"), call("two"), result("two", "second")];
        let before = Cards::new(Arc::new(items.clone()));
        items.push(result("one", "first"));
        let after = Cards::new(Arc::new(items));
        assert_eq!(after.len(), 2);
        assert_eq!(before.common(&after), 0);
        assert_eq!(after.entry(0).unwrap().result_text(), Some("first"));
        assert_eq!(after.entry(1).unwrap().result_text(), Some("second"));
    }

    #[test]
    fn orphan_and_duplicate_results_are_not_lost_or_matched_by_proximity() {
        let cards = Cards::new(Arc::new(vec![
            result("x", "orphan"),
            call("x"),
            result("x", "ok"),
            result("x", "duplicate"),
            call(""),
            result("", "missing id"),
        ]));
        assert_eq!(cards.len(), 5);
        assert_eq!(cards.entry(0).unwrap().body, "orphan");
        assert_eq!(cards.entry(1).unwrap().result_text(), Some("ok"));
        assert_eq!(cards.entry(2).unwrap().body, "duplicate");
        assert_eq!(cards.entry(4).unwrap().body, "missing id");
    }

    #[test]
    fn copied_command_has_no_json_or_options_and_raw_keeps_the_output() {
        let cards = Cards::new(Arc::new(vec![call("cmd"), result("cmd", "**literal**")]));
        let entry = cards.entry(0).unwrap();
        let formatted = entry.card_document(false);
        assert_eq!(formatted.0[0].text_at(0), Some("timeout: 20"));
        assert_eq!(formatted.0[1].text_at(0), Some("printf 'hello'\\n\npwd"));
        assert_eq!(formatted.0[2].text_at(0), Some("**literal**"));
        let raw = entry.card_document(true);
        assert_eq!(raw.0[0].text_at(0), Some(entry.body));
        assert_eq!(raw.0[1].text_at(0), Some("**literal**"));
    }
}
