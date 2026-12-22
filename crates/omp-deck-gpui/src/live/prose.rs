//! Markdown is an attribute of the TSP body, not of text that happens to contain markup.
use super::{Conversation, SNode, text};
use serde_json::Value;
use std::borrow::Cow;

pub(crate) const RAW_VIEW: usize = usize::MAX;

pub(super) struct Prose<'a> {
    pub source: Cow<'a, str>,
    pub markdown: bool,
    pub switchable: bool,
    pub literal_prefix: usize,
}

impl Prose<'_> {
    /// `schemes`: the node's `links` (see [`super::rich_markdown::link_target`]).
    pub fn project(&self, schemes: &[Value]) -> super::rich_markdown::Markdown {
        super::rich_markdown::Markdown::with_literal_prefix(
            &self.source,
            self.literal_prefix,
            schemes,
        )
    }
}

pub(super) fn body_text(n: &SNode) -> Cow<'_, str> {
    if matches!(n.kind.as_str(), "md" | "code") {
        return Cow::Borrowed(n.text());
    }
    if matches!(n.kind.as_str(), "ansi" | "rows") {
        return text::ansi_source(n);
    }
    match n.arr("spans") {
        [] => Cow::Borrowed(n.text()),
        [span] => Cow::Borrowed(span.get("t").and_then(Value::as_str).unwrap_or(n.text())),
        spans => Cow::Owned(
            spans
                .iter()
                .filter_map(|span| span.get("t")?.as_str())
                .collect(),
        ),
    }
}

pub(crate) use desktop::markdown_document as markdown_path;

fn selected(path: &str) -> bool {
    path.rsplit(':')
        .next()
        .filter(|part| *part != path)
        .is_some_and(|part| {
            part.eq_ignore_ascii_case("raw")
                || part.starts_with(|c: char| c.is_ascii_digit() || c == '-')
        })
}

pub(crate) fn segmented_read(details: Option<&Value>) -> bool {
    details.is_some_and(|d| {
        d.pointer("/meta/truncation").is_some_and(|v| !v.is_null())
            || d.get("truncation").is_some_and(|v| !v.is_null())
            || d.get("truncated").and_then(Value::as_bool) == Some(true)
            || d.get("summary").is_some()
            || d.get("displayReadTargets").is_some()
            || d.get("displayTarget")
                .and_then(Value::as_str)
                .is_some_and(selected)
            || d.pointer("/meta/source/value")
                .and_then(Value::as_str)
                .is_some_and(selected)
            || d.get("raw").and_then(Value::as_bool) == Some(true)
            || d.get("method").and_then(Value::as_str) == Some("raw")
            || d.pointer("/displayContent/startLine")
                .and_then(Value::as_u64)
                .is_some_and(|n| n > 1)
            || d.pointer("/displayContent/lineNumbers").is_some()
    })
}

fn partial_read(n: &SNode, terminal: Option<&Value>) -> bool {
    let args = terminal
        .and_then(|term| term.get("args"))
        .or_else(|| n.get("args"))
        .or_else(|| n.get("arguments"));
    let path = args
        .and_then(|args| {
            args.get("file_path")
                .or_else(|| args.get("path"))
                .or_else(|| args.get("url"))
        })
        .and_then(Value::as_str)
        .or_else(|| n.str("target"));
    desktop::partial_tool_data(&n.props)
        || args
            .and_then(Value::as_object)
            .is_some_and(desktop::partial_tool_data)
        || path.is_some_and(selected)
        || n.str("href").is_some_and(selected)
        || args.is_some_and(|args| {
            let raw = args.get("raw");
            raw.and_then(Value::as_bool) == Some(true)
                || raw
                    .and_then(Value::as_str)
                    .is_some_and(|s| s.trim().eq_ignore_ascii_case("true"))
                || [
                    "offset",
                    "limit",
                    "range",
                    "lines",
                    "view_range",
                    "viewRange",
                    "line_range",
                    "lineRange",
                    "start_line",
                    "startLine",
                    "end_line",
                    "endLine",
                    "from",
                    "to",
                ]
                .iter()
                .any(|key| args.get(*key).is_some_and(|v| !v.is_null()))
        })
        || segmented_read(terminal)
        || terminal
            .and_then(|v| v.get("warnings"))
            .and_then(Value::as_array)
            .is_some_and(|warnings| {
                warnings
                    .iter()
                    .any(|warning| warning.get("color").and_then(Value::as_str) == Some("warning"))
            })
}

fn body_role(n: &SNode) -> bool {
    matches!(
        n.role(),
        "omp.task.assignment"
            | "omp.task.output"
            | "omp.task.context"
            | "omp.memory.reflect"
            | "omp.memory.learn"
    ) || n.role_under("omp.irc")
        || n.role_under("omp.agentMessage")
}

/// Only completed replies use this tool-output envelope. The status line is literal, as are
/// attention/errors and a reply that the gateway explicitly says was clipped.
pub(crate) fn session_reply(name: &str, source: &str) -> Option<usize> {
    let (head, reply) = source.split_once("\n\n")?;
    if reply.trim().is_empty()
        || reply.lines().next_back().is_some_and(|line| {
            line.starts_with("[… ")
                && line.contains(" more characters; full text in ")
                && line.ends_with(']')
        })
    {
        return None;
    }
    let success = match name {
        "ompdeck_wait_session" => {
            head.contains(" finished (completed) in ")
                || head.contains(" is Idle in ")
                || head.contains(" exited (code ")
        }
        "ompdeck_watch_session" => head
            .lines()
            .next()
            .and_then(|line| line.rsplit_once(" | status: "))
            .is_some_and(|(_, status)| matches!(status, "completed" | "idle" | "exited")),
        _ => false,
    };
    success.then_some(head.len() + 2)
}

pub(crate) fn delivery_prefix(kind: &str, source: &str) -> Option<usize> {
    let (title, body) = source.split_once("\n\n")?;
    let offset = title.len() + 2;
    match kind {
        "ompdeck-message" => Some(offset),
        "ompdeck-wait" if title.starts_with("Report from ") => Some(offset),
        "ompdeck-wait" if title.starts_with("Background wait: ") => {
            session_reply("ompdeck_wait_session", body).map(|prefix| offset + prefix)
        }
        "ompdeck-watch" => {
            session_reply("ompdeck_watch_session", body).map(|prefix| offset + prefix)
        }
        _ => None,
    }
}

fn summary(n: &SNode) -> bool {
    matches!(
        n.role(),
        "omp.compaction" | "omp.handoff" | "omp.branch" | "omp.skill.prompt"
    )
}

fn safe_text(n: &SNode) -> bool {
    !n.role_under("omp.error")
        && !n.role_under("omp.tool.error")
        && !matches!(n.tone(), Some("error" | "danger"))
        && !n.flag("truncated")
        && n.get("truncate").is_none()
        && n.num("lines").is_none()
}

impl Conversation {
    pub(super) fn prose<'a>(&'a self, n: &'a SNode) -> Option<Prose<'a>> {
        if !matches!(n.kind.as_str(), "text" | "md" | "code" | "ansi") {
            return None;
        }
        let md = n.kind == "md";
        let parent = self.snap.parent_of(&n.id);
        let tool = self.tool_of(n);
        let name = tool.and_then(|t| t.str("name"));
        let terminal = tool.and_then(|t| t.get("term"));
        let switchable = |source, markdown| Prose {
            source,
            markdown,
            switchable: markdown,
            literal_prefix: 0,
        };
        if n.kind == "ansi"
            && let Some(name @ ("ompdeck_wait_session" | "ompdeck_watch_session")) = name
            && parent.is_some_and(|p| p.kind == "tool" && p.str("status") == Some("done"))
            && safe_text(n)
        {
            let source = text::ansi_source(n);
            let literal_prefix = session_reply(name, &source)?;
            return Some(Prose {
                source,
                markdown: true,
                switchable: true,
                literal_prefix,
            });
        }
        if md
            && parent.is_some_and(|p| p.role() == "omp.custom")
            && let Some(kind @ ("ompdeck-message" | "ompdeck-wait" | "ompdeck-watch")) = parent?
                .arr("head")
                .first()
                .and_then(|part| part.get("t"))
                .and_then(Value::as_str)
        {
            let prefix = delivery_prefix(kind, n.text());
            return Some(Prose {
                source: Cow::Borrowed(n.text()),
                markdown: prefix.is_some(),
                switchable: prefix.is_some(),
                literal_prefix: prefix.unwrap_or(0),
            });
        }
        // Older presenters send an unstyled text or code leaf instead of an md node.
        let plain_body = matches!(n.kind.as_str(), "text" | "code")
            && parent.is_some_and(|p| p.kind == "tool")
            && matches!(
                n.role(),
                "" | "omp.tool.output" | "omp.tool.body" | "omp.tool.result"
            )
            && n.arr("spans").is_empty()
            && n.str("lang")
                .is_none_or(|lang| matches!(lang, "md" | "markdown"))
            && !n.flag("stream");
        let file_body = plain_body
            && n.str("path")
                .or_else(|| tool?.str("target"))
                .is_some_and(|path| match name {
                    Some("read") => desktop::read_document(path),
                    Some("write") => markdown_path(path),
                    _ => false,
                });
        // Older presenters sent plain tool bodies without a document node. URL
        // previews have their own content-type and truncation checks below.
        let prose_body = plain_body
            && name.is_some_and(desktop::prose_tool)
            && tool.is_some_and(|t| t.str("status") == Some("done") && t.str("href").is_none())
            && !matches!(
                terminal
                    .and_then(|v| v.pointer("/args/op"))
                    .and_then(Value::as_str),
                Some("pr_diff" | "mr_diff" | "run_watch")
            );
        if (md && name == Some("read") || file_body || prose_body)
            && terminal.and_then(|t| t.get("look")).and_then(Value::as_str) != Some("read-url")
        {
            let tool = tool?;
            let cut = partial_read(tool, terminal)
                || tool.str("status").is_some_and(|status| status != "done")
                || desktop::partial_tool_data(&n.props)
                || n.flag("stream")
                || n.num("start").is_some_and(|start| start != 1.)
                || !n.arr("nums").is_empty()
                || desktop::opaque_tool_body(n.text())
                || tool.arr("meta").iter().any(|part| {
                    part.as_str().is_some_and(|text| {
                        text.starts_with("summary: ") && text.contains(" elided span")
                    })
                })
                || self.snap.kids(tool).any(|part| {
                    part.role() == "omp.tool.notice"
                        || (part.role() == "omp.run.foot"
                            && (part.flag("truncated")
                                || part
                                    .get("term")
                                    .and_then(|term| term.get("truncation"))
                                    .is_some()))
                });
            let complete = !cut && safe_text(n);
            return (md || complete).then(|| switchable(Cow::Borrowed(n.text()), complete));
        }
        let in_summary = parent.is_some_and(summary);
        if md {
            let switch = in_summary
                || n.role_under("omp.memory")
                || matches!(
                    name,
                    Some("fetch" | "github" | "gitlab" | "memory_reflect" | "memory_recall")
                );
            let forge_literal = matches!(name, Some("github" | "gitlab"))
                && tool.is_some_and(|tool| {
                    let title = tool
                        .str("title")
                        .or_else(|| tool.arr("title").first()?.get("t")?.as_str());
                    title.is_some_and(|title| {
                        title.ends_with(" Diff") || title.ends_with(" Run Watch")
                    }) || terminal
                        .and_then(|term| term.pointer("/args/op"))
                        .and_then(Value::as_str)
                        .is_some_and(|op| matches!(op, "pr_diff" | "mr_diff" | "run_watch"))
                });
            let markdown = safe_text(n) && !forge_literal;
            return Some(Prose {
                source: Cow::Borrowed(n.text()),
                markdown,
                switchable: switch && markdown,
                literal_prefix: 0,
            });
        }
        if n.kind != "text" || !safe_text(n) {
            return None;
        }
        if body_role(n) || in_summary && n.role().is_empty() && !self.is_head(parent?, n) {
            return Some(Prose {
                source: body_text(n),
                markdown: true,
                switchable: in_summary || n.role_under("omp.memory"),
                literal_prefix: 0,
            });
        }
        let parent = parent?;
        let direct_prose = n.role().is_empty()
            && ((parent.role_under("omp.irc") || parent.role_under("omp.agentMessage"))
                && matches!(parent.kind.as_str(), "card" | "section")
                && !self.is_head(parent, n)
                || matches!(
                    parent.role(),
                    "omp.user" | "omp.user.synthetic" | "omp.recap" | "omp.fleet.sent"
                )
                || parent.role_under("omp.thinking") && !self.is_head(parent, n)
                || !n.text().is_empty()
                    && matches!(parent.role(), "omp.notice.info" | "omp.notice.success"));
        let outgoing = matches!(name, Some("write" | "irc"))
            && matches!(n.role(), "" | "omp.tool.proc.preview" | "omp.tool.message")
            && parent.kind == "tool"
            && !matches!(parent.str("status"), Some("failed" | "error"))
            && (desktop::irc_tool(parent.role(), name, parent.get("title"))
                || parent
                    .str("target")
                    .is_some_and(|path| path.starts_with("agent://")));
        if direct_prose || outgoing {
            return Some(Prose {
                source: body_text(n),
                markdown: true,
                switchable: false,
                literal_prefix: 0,
            });
        }
        // A URL preview is only a complete document when the presenter confirms that no lines
        // or bytes were omitted. The adjacent stats and warnings are never prose.
        if n.role().is_empty()
            && matches!(name, Some("read" | "fetch"))
            && parent.kind == "tool"
            && !partial_read(parent, terminal)
            && !self
                .snap
                .kids(parent)
                .any(|c| c.role() == "omp.tool.notice")
        {
            let complete = if let Some(term) = terminal {
                term.get("look").and_then(Value::as_str) == Some("read-url")
                    && term.get("phase").and_then(Value::as_str) == Some("result")
                    && term.get("truncated").and_then(Value::as_bool) == Some(false)
                    && term
                        .get("lineCount")
                        .and_then(Value::as_u64)
                        .is_some_and(|lines| lines <= 12)
                    && term
                        .get("contentType")
                        .and_then(Value::as_str)
                        .is_some_and(prose_content_type)
            } else {
                parent
                    .str("href")
                    .is_some_and(super::rich_markdown::web_link)
                    && self
                        .snap
                        .kids(parent)
                        .find(|c| c.role() == "omp.tool.stats")
                        .is_some_and(|stats| {
                            // Native frames can omit terminal-only metadata. The URL presenter's
                            // stats sibling still identifies the content type, strategy and clipping.
                            let source = body_text(stats);
                            let mut fields = source.split(" · ");
                            fields.next().is_some_and(prose_content_type)
                                && fields
                                    .next()
                                    .is_some_and(|method| !matches!(method, "raw" | "none"))
                                && fields.next().is_some_and(|count| {
                                    count.ends_with(" lines") || count.ends_with(" line")
                                })
                                && !fields.any(|field| {
                                    field.starts_with("… ") && field.contains(" more line")
                                })
                        })
            };
            if complete {
                return Some(switchable(body_text(n), true));
            }
        }
        None
    }

    pub(super) fn prose_uses_raw(&self, n: &SNode, prose: &Prose<'_>) -> bool {
        !prose.markdown
            || prose.switchable && self.markdown_choices(&n.id).get(RAW_VIEW) == Some(1)
            || Self::prose_omitted(&prose.source, self.clamp_of(n)) != 0
    }

    pub(super) fn prose_omitted(source: &str, clamp: Option<text::Clamp>) -> usize {
        clamp.map_or(0, |clamp| text::window(source, Some(clamp)).2)
    }
}

pub(crate) fn prose_content_type(content_type: &str) -> bool {
    matches!(
        content_type.split(';').next().unwrap_or_default().trim(),
        "text/markdown" | "text/x-markdown" | "text/html" | "application/xhtml+xml"
    )
}
