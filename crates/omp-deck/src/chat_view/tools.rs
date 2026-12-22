//! Interprets metadata for TSP tool and agent cards.

use serde_json::Value;

use super::ctx::AgentMeta;
use super::snap::{Props, SNode, Snap};
use super::text;

/// IRC is a view of `write`/`wait`, not necessarily a tool named `irc`. Match the
/// upstream verb in the structured title, never message body text or a generic write target.
pub fn irc_tool(role: &str, name: Option<&str>, title: Option<&Value>) -> bool {
    if role == "omp.tool.irc" || name == Some("irc") {
        return true;
    }
    if !matches!(role, "omp.tool.write" | "omp.tool.wait")
        && !matches!(name, Some("write" | "wait"))
    {
        return false;
    }
    let first = match title {
        Some(Value::String(s)) => Some(s.as_str()),
        Some(Value::Array(a)) => a.iter().find_map(|s| s.get("t").and_then(Value::as_str)),
        _ => None,
    };
    first.is_some_and(|s| {
        s == "IRC"
            || s.strip_prefix("IRC")
                .is_some_and(|rest| rest.starts_with(char::is_whitespace))
    })
}

pub fn markdown_document(path: &str) -> bool {
    path.rsplit_once('.').is_some_and(|(_, ext)| {
        ext.eq_ignore_ascii_case("md")
            || ext.eq_ignore_ascii_case("markdown")
            || ext.eq_ignore_ascii_case("mdown")
            || ext.eq_ignore_ascii_case("mkd")
            || ext.eq_ignore_ascii_case("mkdn")
    })
}

pub fn read_document(path: &str) -> bool {
    markdown_document(path)
        || path
            .strip_prefix("skill://")
            .is_some_and(|name| !name.contains(':'))
}

pub fn prose_tool(name: &str) -> bool {
    matches!(
        name,
        "fetch"
            | "web_fetch"
            | "github"
            | "github_read"
            | "skill"
            | "memory"
            | "memory_search"
            | "summarize"
            | "summary"
    )
}

pub fn partial_tool_data(data: &Props) -> bool {
    ["raw", "truncated", "partial", "hasMore"]
        .iter()
        .any(|k| data.get(*k).and_then(Value::as_bool) == Some(true))
        || [
            "offset",
            "limit",
            "range",
            "startLine",
            "endLine",
            "lineStart",
            "lineEnd",
            "start_line",
            "end_line",
        ]
        .iter()
        .any(|k| data.get(*k).is_some_and(|v| !v.is_null()))
        || ["mode", "format", "output"].iter().any(|k| {
            data.get(*k)
                .and_then(Value::as_str)
                .is_some_and(|s| matches!(s, "raw" | "json" | "jsonl" | "plain" | "text" | "ansi"))
        })
}

/// Legacy result text sometimes carries a truncation/range footer or a literal representation
/// rather than metadata. Do not feed these into the Markdown parser.
pub fn opaque_tool_body(source: &str) -> bool {
    let source = source.trim();
    if source.is_empty() || source.contains('\x1b') {
        return true;
    }
    let first = source.lines().next().unwrap_or_default();
    let literal = [
        "diff --git ",
        "--- a/",
        "+++ b/",
        "@@ ",
        "<output>",
        "[ERROR]",
        "[WARN]",
        "[INFO]",
        "[DEBUG]",
        "[TRACE]",
        "ERROR:",
        "WARN:",
        "INFO:",
        "Error:",
        "Traceback (most recent call last):",
    ]
    .iter()
    .any(|prefix| first.starts_with(prefix));
    let annotation = |line: &str| {
        let line = line.trim();
        line.starts_with("[Showing lines ")
            || line.starts_with("[Output truncated")
            || line.starts_with("[output truncated")
            || line.starts_with("[Truncated")
            || line.starts_with("… output truncated")
            || line.starts_with("… content truncated")
    };
    let json = source.starts_with(['{', '[', '"'])
        && (serde_json::from_str::<serde::de::IgnoredAny>(source).is_ok()
            || (first.starts_with('{') && first.contains("\":"))
            || (first.starts_with('[') && first.contains("{\"")));
    literal
        || json
        || annotation(first)
        || source.lines().rev().take(3).any(annotation)
        || first.split_once('|').is_some_and(|(n, _)| {
            !n.trim().is_empty() && n.trim().bytes().all(|b| b.is_ascii_digit())
        })
}

/// Whether `s` counts what a renderer left out: "3 more files", "+2 more", "4 earlier". omp's
/// folded tool bodies end with such a line where unfolding shows the rest.
pub fn counts_left_out(s: &str) -> bool {
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if !b[i].is_ascii_digit() || (i > 0 && b[i - 1].is_ascii_alphanumeric()) {
            i += 1;
            continue;
        }
        let end = i + b[i..].iter().take_while(|c| c.is_ascii_digit()).count();
        // `end` follows ASCII digits, so it is a char boundary.
        let rest = &s[end..];
        let word = |w: &str| {
            rest.strip_prefix(w)
                .is_some_and(|after| after.chars().next().is_none_or(|c| !c.is_alphanumeric()))
        };
        if word(" more") || word(" earlier") {
            return true;
        }
        i = end;
    }
    false
}

/// omp's `thinkingXxx` theme token (or a plain level) to the level name (`xhigh`).
/// Empty for `off`/`inherit` (nothing to show) and unknown tokens.
pub fn thinking_level(raw: &str) -> &str {
    let level = raw.trim().trim_start_matches("thinking");
    let level = level.strip_prefix("Level").unwrap_or(level);
    [
        "minimal",
        "low",
        "medium",
        "high",
        "xhigh",
        "max",
        "persistent",
        "auto",
    ]
    .into_iter()
    .find(|name| level.eq_ignore_ascii_case(name))
    .unwrap_or("")
}

/// The [`AgentMeta`] a job tile names: a task job's title is its agent id (omp's
/// `tileTitle`), with nesting dots rendered as breadcrumbs (`Anna.Bob` → `Anna>Bob`).
/// Prefers an exact id hit, else the dotted breadcrumb form; `None` without a title.
pub fn tile_agent<'a>(agents: &'a [AgentMeta], tile: &SNode, snap: &Snap) -> Option<&'a AgentMeta> {
    let title = snap
        .kids(tile)
        .find(|c| c.role() == "omp.job.tile.head")
        .and_then(|h| snap.kids(h).find(|c| c.role() == "omp.job.tile.title"))
        .map(text::node_plain)
        .filter(|t| !t.trim().is_empty())?;
    named_agent(agents, &title)
}

pub(crate) fn named_agent<'a>(agents: &'a [AgentMeta], title: &str) -> Option<&'a AgentMeta> {
    agents.iter().find(|a| a.id == title).or_else(|| {
        agents.iter().find(|a| {
            a.id.chars()
                .map(|c| if c == '.' { '>' } else { c })
                .eq(title.chars())
        })
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn markdown_eligibility_does_not_reclassify_literal_results() {
        assert!(markdown_document("notes/Release.Markdown"));
        assert!(markdown_document("notes/Release.mkdn"));
        assert!(read_document("skill://release"));
        assert!(!read_document("skill://release:8-12"));
        assert!(prose_tool("memory_search"));
        assert!(!prose_tool("bash"));

        let markdown = "# Report\n\nRead the **full** notes.";
        assert!(!opaque_tool_body(markdown));
        assert!(opaque_tool_body(&format!("{markdown}\n[Output truncated]")));
        assert!(opaque_tool_body(r##"{"report":"# Report"}"##));
        assert!(opaque_tool_body("12 | # Report"));
        assert!(!partial_tool_data(
            json!({"offset": null}).as_object().unwrap()
        ));
        assert!(partial_tool_data(json!({"offset": 0}).as_object().unwrap()));
        assert!(partial_tool_data(
            json!({"mode": "raw"}).as_object().unwrap()
        ));
    }

    #[test]
    fn thinking_tokens_reduce_to_level_names() {
        for (raw, want) in [
            ("thinkingXhigh", "xhigh"),
            ("thinkingMax", "max"),
            ("thinkingPersistent", "persistent"),
            ("thinkingLevelMax", "max"),
            ("max", "max"),
            ("thinkingHigh", "high"),
            ("thinkingMedium", "medium"),
            ("thinkingLow", "low"),
            ("thinkingMinimal", "minimal"),
            ("thinkingLevelHigh", "high"),
            ("high", "high"),
            ("xhigh", "xhigh"),
            ("auto", "auto"),
            ("off", ""),
            ("inherit", ""),
            ("", ""),
            ("thinkingBogus", ""),
        ] {
            assert_eq!(thinking_level(raw), want, "{raw:?}");
        }
    }

    #[test]
    fn job_tiles_resolve_to_their_agent() {
        use super::super::snap::tests::{fixture_mirror, sync_doc};
        use crate::chat_view::snap::tests::feed_frame;
        let mut m = fixture_mirror(usize::MAX);
        let tile = |id: &str, title: &str| {
            json!({
                "id": id, "k": "col", "p": {"role": "omp.job.tile"},
                "c": [{
                    "id": format!("{id}/head"), "k": "row",
                    "p": {"role": "omp.job.tile.head"},
                    "c": [{
                        "id": format!("{id}/title"), "k": "text",
                        "p": {"role": "omp.job.tile.title", "spans": [{"t": title}]},
                    }],
                }],
            })
        };
        feed_frame(
            &mut m,
            &json!([
                [
                    "add",
                    "tile-plain",
                    "main",
                    null,
                    tile("tile-plain", "CapOne")
                ],
                [
                    "add",
                    "tile-nested",
                    "main",
                    null,
                    tile("tile-nested", "Anna>Bob")
                ],
                ["add", "tile-none", "main", null, tile("tile-none", "cron")],
            ]),
        );
        let mut snap = Snap::default();
        sync_doc(&mut snap, &m);
        let agents = vec![
            AgentMeta {
                id: "CapOne".into(),
                agent: Some("task".into()),
                model: Some("fake/fake-1".into()),
                thinking: None,
            },
            AgentMeta {
                id: "Anna.Bob".into(),
                agent: Some("task".into()),
                model: Some("fake/fake-1".into()),
                thinking: None,
            },
        ];
        let hit = |id: &str| {
            tile_agent(&agents, snap.get(id).expect("tile"), &snap).map(|a| a.id.as_str())
        };
        assert_eq!(hit("tile-plain"), Some("CapOne"));
        assert_eq!(hit("tile-nested"), Some("Anna.Bob"));
        assert_eq!(hit("tile-none"), None);
        assert_eq!(
            tile_agent(&[], snap.get("tile-plain").expect("tile"), &snap),
            None
        );
    }

    #[test]
    fn irc_views_match_structured_verbs_not_arbitrary_tool_text() {
        for title in [
            json!("IRC"),
            json!([{"t":"IRC","s":"toolTitle strong"}, {"t":" Peer"}]),
            json!([{"t":"IRC ← Peer","s":"toolTitle strong"}]),
        ] {
            assert!(irc_tool("omp.tool.write", Some("write"), Some(&title)));
            assert!(irc_tool("omp.tool.wait", Some("wait"), Some(&title)));
            assert!(!irc_tool("omp.tool.bash", Some("bash"), Some(&title)));
        }
        assert!(irc_tool("omp.tool.irc", None, None));
        for title in [
            json!("Write"),
            json!("IRCopy"),
            json!("echo IRC"),
            json!("Wait"),
        ] {
            assert!(!irc_tool("omp.tool.write", Some("write"), Some(&title)));
        }
        assert!(!irc_tool("omp.tool.write", Some("write"), None));
    }
}
