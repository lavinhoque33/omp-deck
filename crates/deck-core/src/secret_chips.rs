//! Protected secrets in omp's user messages.
//!
//! omp ≥ 19.5 lets the user protect a pasted secret for the session. The stored message keeps only
//! a chip in its `richText`; the plain text in `content` has nothing in its place ("use  please").
//! The readers put a label there, as omp's own transcript does. A secret saved under a name is
//! already readable in the plain text (`@s:<name>`), and no value is ever stored.

use serde::{Deserialize, Deserializer};
use serde_json::Value;
use serde_json::value::RawValue;

/// omp's chip icon.
const LOCK: &str = "🔒";

/// The secrets a message's plain text leaves out, read from its `richText`.
#[derive(Debug, Default)]
pub(crate) struct SecretChips {
    /// The plain text the `richText` stands for, as omp stores it in `content`.
    plain: String,
    /// The labels missing from it, by byte offset.
    labels: Vec<(usize, String)>,
}

impl<'de> Deserialize<'de> for SecretChips {
    /// Any other shape reads as "none": a message never gets lost over its chips.
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let raw = <&RawValue>::deserialize(d)?;
        Ok(SecretChips::of(raw.get()).unwrap_or_default())
    }
}

impl SecretChips {
    fn of(json: &str) -> Option<SecretChips> {
        // Most messages hold no secret: nothing to parse.
        memchr::memmem::find(json.as_bytes(), b"\"secret\"")?;
        let mut chips = SecretChips::default();
        chips.read(&serde_json::from_str(json).ok()?)?;
        Some(chips)
    }

    /// omp's `richTextToPlainCopy`, noting where a protected secret stood. `None` for a chip this
    /// version does not know: its text cannot be told.
    fn read(&mut self, part: &Value) -> Option<()> {
        let part = match part {
            Value::String(s) => {
                self.plain.push_str(s);
                return Some(());
            }
            Value::Array(parts) => return parts.iter().try_for_each(|p| self.read(p)),
            Value::Object(part) => part,
            _ => return None,
        };
        let text = |key: &str| part.get(key).and_then(Value::as_str);
        match text("type")? {
            "md" => self.plain.push_str(text("data")?),
            "paste" => self.read(part.get("content")?)?,
            "image" | "video" | "audio" => {}
            "skill" => {
                self.plain.push_str("/skill:");
                self.plain.push_str(text("name")?);
            }
            "model" => {
                if let Some(selector) = text("selector") {
                    self.plain.push('^');
                    self.plain.push_str(selector);
                }
            }
            "mention" => self.plain.push_str(text("url")?),
            "secret" => {
                let id = text("id").filter(|id| !id.is_empty());
                let ephemeral = part.get("ephemeral") == Some(&Value::Bool(true));
                match id {
                    Some(id) if !ephemeral => {
                        self.plain.push_str("@s:");
                        self.plain.push_str(id);
                    }
                    _ => {
                        let label = if ephemeral {
                            let n = part.get("n").and_then(Value::as_u64).unwrap_or(1);
                            format!("{LOCK} #{n}")
                        } else {
                            LOCK.to_owned()
                        };
                        self.labels.push((self.plain.len(), label));
                    }
                }
            }
            _ => return None,
        }
        Some(())
    }

    /// `text` (the message's plain text or its beginning, possibly between other parts) with a
    /// label where each protected secret stood; unchanged when it is not that text.
    pub(crate) fn label(&self, text: String) -> String {
        if self.labels.is_empty() {
            return text;
        }
        let base = if self.plain.starts_with(&text) {
            0
        } else if let Some(at) = text.find(&self.plain) {
            at
        } else {
            return text;
        };
        let mut out = String::with_capacity(text.len() + self.labels.len() * 8);
        let mut done = 0;
        for (at, label) in &self.labels {
            let at = base + at;
            let Some(before) = text.get(done..at) else {
                break;
            };
            out.push_str(before);
            out.push_str(label);
            done = at;
        }
        out.push_str(&text[done..]);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chips(rich: &str) -> SecretChips {
        serde_json::from_str(rich).expect("tolerant")
    }

    #[test]
    fn a_protected_secret_is_labelled_where_it_stood() {
        let rich = r#"["use ",{"type":"secret","id":"e-znb","n":1,"ephemeral":true}," and ",
            {"type":"secret","id":"prod"},{"type":"image","n":1}," or ",
            {"type":"paste","n":1,"content":["key: ",{"type":"secret","id":"e-x","n":2,"ephemeral":true}]}]"#;
        let c = chips(rich);
        assert_eq!(
            c.label("use  and @s:prod or key: ".into()),
            "use 🔒 #1 and @s:prod or key: 🔒 #2"
        );
        // Only the beginning was read; a label behind it stays out.
        assert_eq!(c.label("use  and @s".into()), "use 🔒 #1 and @s");
        // Between other parts of the message.
        assert_eq!(
            c.label("[image]\nuse  and @s:prod or key: ".into()),
            "[image]\nuse 🔒 #1 and @s:prod or key: 🔒 #2"
        );
        // A message that is nothing but a secret.
        assert_eq!(
            chips(r#"{"type":"secret","id":"e","n":3,"ephemeral":true}"#).label(String::new()),
            "🔒 #3"
        );
    }

    #[test]
    fn text_the_chips_do_not_explain_is_left_alone() {
        let c = chips(r#"["use ",{"type":"secret","id":"e","n":1,"ephemeral":true}]"#);
        assert_eq!(c.label("something else".into()), "something else");
        for rich in [
            "null",
            "7",
            r#"["use ",{"type":"secret","id":"e","ephemeral":true},{"type":"hologram"}]"#,
        ] {
            assert_eq!(chips(rich).label("use ".into()), "use ", "{rich}");
        }
    }
}
