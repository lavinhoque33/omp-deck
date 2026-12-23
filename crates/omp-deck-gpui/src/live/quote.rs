//! The selection of a conversation as part of the next message ([`desktop::Quote`]).
use super::{
    diff::reaches,
    interaction::{Form, Piece},
    text, *,
};
use desktop::{DiffKind, DiffLine, Quote, Quoted};
use std::{collections::BTreeSet, ops::Range, path::Path};

/// The bar's name for the last selection: the node and revision it was made in, its ends, and the
/// place it is from.
pub(super) type Named = (String, u64, interaction::Ends, Option<SharedString>);

impl Conversation {
    /// What is selected, files below `cwd` named relative to it.
    pub(crate) fn quote(&self, cwd: &Path) -> Option<Quoted> {
        let mut quote = Quote::new(cwd);
        self.selected_pieces(|n, _, piece| match piece {
            Piece::Split(columns, ranges) => {
                let picked: BTreeSet<usize> = columns
                    .iter()
                    .zip(ranges)
                    .filter_map(|(column, range)| Some(column.picked(range?)))
                    .flatten()
                    .collect();
                self.quote_diff(&mut quote, n, |line| picked.contains(&line.start));
            }
            Piece::Text {
                text,
                range,
                form: Form::Prose,
            } => quote.prose(self.document_of(n), &text[range]),
            Piece::Text { text, range, form } => {
                let picked = &text[range.clone()];
                match n.kind.as_str() {
                    "diff" => self.quote_diff(&mut quote, n, |line| reaches(&range, line)),
                    "code" => {
                        let number = line_numbers(n).filter(|_| form == Form::Lines);
                        let first = self
                            .clamp_of(n)
                            .map_or(0, |clamp| text::window(n.text(), Some(clamp)).1)
                            + breaks(&text[..range.start]);
                        quote.code(n.str("path"), n.str("lang"), picked, |i| {
                            number.as_ref()?(first + i)
                        });
                    }
                    // A document shown as its source.
                    "md" if self.document_of(n).is_some() => {
                        quote.code(self.document_of(n), Some("markdown"), picked, |_| None);
                    }
                    "shell" => quote.code(None, Some("sh"), picked, |_| None),
                    "json" => quote.code(None, Some("json"), picked, |_| None),
                    "ansi" | "rows" | "pre" | "table" => {
                        quote.code(None, None, picked, |_| None);
                    }
                    _ => quote.prose(None, picked),
                }
            }
        });
        quote.finish()
    }

    /// The file and lines all of the selection is from, for its label. Asked on every frame, so
    /// it is worked out once per selection, and only within one block.
    pub(crate) fn selected_place(&self, cwd: &Path) -> Option<SharedString> {
        let n = self.selected_node()?;
        let ends = self.selection.as_ref()?.bounds(&self.snap)?;
        let mut named = self.selected_name.borrow_mut();
        if let Some((node, revision, of, place)) = &*named
            && *node == n.id
            && *revision == n.gen_
            && *of == ends
        {
            return place.clone();
        }
        let place = self
            .quote(cwd)
            .and_then(|quoted| quoted.place)
            .map(SharedString::from);
        *named = Some((n.id.clone(), n.gen_, ends, place.clone()));
        place
    }

    /// The Markdown file whose text `n` is.
    fn document_of<'a>(&'a self, n: &'a SNode) -> Option<&'a str> {
        let tool = self.tool_of(n)?;
        matches!(tool.str("name"), Some("read" | "write"))
            .then(|| n.str("path").or_else(|| tool.str("target")))
            .flatten()
            .filter(|path| !path.is_empty())
    }

    /// The lines of diff `n` that `picked` accepts by where they are in its unified text.
    fn quote_diff(&self, quote: &mut Quote, n: &SNode, picked: impl Fn(&Range<usize>) -> bool) {
        let (shown, rows) = self.shown_diff(n, true);
        // The first hunk of a structured diff is drawn without its header.
        let start = n.arr("hunks").first().and_then(|hunk| {
            let side = |key| hunk.get(key)?.as_u64();
            Some(format!(
                "@@ -{} +{} @@",
                side("oldStart")?,
                side("newStart")?
            ))
        });
        let mut at = 0;
        let lines = shown.text.split('\n').zip(rows).map(|(line, row)| {
            let whole = at..at + line.len();
            at = whole.end + 1;
            DiffLine {
                kind: row.kind,
                old: row.old_number,
                new: row.number.filter(|_| row.kind != DiffKind::Del),
                text: &line[usize::from(row.marked())..],
                selected: picked(&whole),
            }
        });
        let header = start.as_deref().map(|text| DiffLine {
            kind: DiffKind::Hunk,
            old: None,
            new: None,
            text,
            selected: false,
        });
        quote.diff(
            n.str("path").filter(|path| !path.is_empty()),
            &Default::default(),
            header.into_iter().chain(lines),
        );
    }
}

/// Which line of the file each line of code block `n` is, by omp's own numbering; `None` for text
/// that is not from known lines.
fn line_numbers(n: &SNode) -> Option<impl Fn(usize) -> Option<u32>> {
    let nums = n.arr("nums");
    let listed = !nums.is_empty() && nums.len() == n.text().lines().count();
    let start = n.num("start").map(|start| start as u32);
    (listed || start.is_some() || n.flag("numbers")).then_some(move |line: usize| {
        if listed {
            nums.get(line)?.as_u64()?.try_into().ok()
        } else {
            start.unwrap_or(1).checked_add(line.try_into().ok()?)
        }
    })
}

fn breaks(text: &str) -> usize {
    text.bytes().filter(|b| *b == b'\n').count()
}

#[cfg(test)]
mod tests {
    use super::super::interaction::tests::{reader, select};
    use serde_json::json;
    use std::{path::Path, prelude::v1::test};

    /// What is quoted with `picked` selected in node `id`.
    fn quoted(live: &mut super::Conversation, id: &str, piece: usize, picked: &str) -> String {
        select(live, id, piece, picked);
        live.quote(Path::new("/work")).unwrap().text
    }

    #[test]
    fn code_keeps_the_line_numbers_omp_gave_it() {
        let tool = |props: serde_json::Value| {
            reader(json!([
                ["add","t","main",null,{"id":"t","k":"tool","p":{"name":"read","status":"done"},
                    "c":[{"id":"c","k":"code","p":props}]}]
            ]))
        };
        let text = "a\nb\nc\nd";
        for (props, want) in [
            (
                json!({"path":"/work/x.rs","text":text,"numbers":true,"start":7}),
                "`x.rs:8-9`",
            ),
            // Written files are numbered from their first line.
            (
                json!({"path":"x.rs","text":text,"numbers":true}),
                "`x.rs:2-3`",
            ),
            // A search result: the numbers jump.
            (
                json!({"path":"x.rs","text":text,"numbers":true,"nums":[1,5,9,10]}),
                "`x.rs:5, 9`",
            ),
            // A list that does not fit the text is not believed.
            (
                json!({"path":"x.rs","text":text,"start":3,"nums":[1,5]}),
                "`x.rs:4-5`",
            ),
            // Text of a file at no known place in it.
            (json!({"path":"x.rs","text":text}), "`x.rs`"),
        ] {
            let mut live = tool(props);
            let quoted = quoted(&mut live, "c", 0, "b\nc");
            assert_eq!(quoted.lines().next(), Some(want));
            assert!(quoted.contains("b\n") && !quoted.contains('d'), "{quoted}");
        }
    }

    #[test]
    fn a_folded_preview_counts_from_the_lines_it_leaves_out() {
        let mut live = reader(json!([
            ["add","t","main",null,{"id":"t","k":"tool","p":{
                "name":"eval","collapsible":true,"collapsed":true,"preview":{"tail":2}
            },"c":[{"id":"c","k":"code","p":{"path":"x.py","numbers":true,"start":10,"text":"a\nb\nc\nd"}}]}]
        ]));
        assert_eq!(quoted(&mut live, "c", 0, "d"), "`x.py:13`\n```py\nd\n```\n");
    }

    #[test]
    fn diffs_are_quoted_as_whole_lines_in_either_layout() {
        for mode in ["unified", "split"] {
            let diff = |columns: bool| {
                let mut live = reader(json!([
                    ["add","t","main",null,{"id":"t","k":"tool","p":{"name":"edit","status":"done"},"c":[
                        {"id":"d","k":"diff","p":{"path":"/work/x.rs","mode":mode,"hunks":[
                            {"oldStart":4,"newStart":4,"lines":[" same","-before","+after"," end"]}
                        ]}}
                    ]}]
                ]));
                quoted(
                    &mut live,
                    "d",
                    usize::from(columns && mode == "split"),
                    "after",
                )
            };
            assert_eq!(
                diff(true),
                "`x.rs:5`\n```diff\n@@ -5,0 +5,1 @@\n+after\n```\n",
                "{mode}"
            );
        }
    }

    #[test]
    fn messages_and_documents_are_quoted_and_output_is_fenced() {
        let mut live = reader(json!([
            ["add","a","main",null,{"id":"a","k":"col","p":{"role":"omp.assistant"},"c":[
                {"id":"m","k":"md","p":{"text":"Some **bold** words"}}
            ]}],
            ["add","b","main",null,{"id":"b","k":"tool","p":{"name":"bash","status":"done"},"c":[
                {"id":"o","k":"ansi","p":{"text":"ok 1\nok 2"}}
            ]}],
            ["add","r","main",null,{"id":"r","k":"tool","p":{"name":"read","status":"done","target":"/work/README.md"},"c":[
                {"id":"doc","k":"md","p":{"text":"# Title"}}
            ]}]
        ]));
        assert_eq!(quoted(&mut live, "m", 0, "bold words"), "> bold words\n");
        assert_eq!(quoted(&mut live, "o", 0, "ok 2"), "```\nok 2\n```\n");
        assert_eq!(
            quoted(&mut live, "doc", 0, "Title"),
            "`README.md`\n> Title\n"
        );
    }

    #[test]
    fn the_place_follows_the_selection() {
        let mut live = reader(json!([
            ["add","t","main",null,{"id":"t","k":"tool","p":{"name":"read","status":"done"},"c":[
                {"id":"c","k":"code","p":{"path":"x.rs","numbers":true,"text":"a\nb"}},
                {"id":"o","k":"ansi","p":{"text":"out"}}
            ]}]
        ]));
        let cwd = Path::new("/work");
        for (id, picked, want) in [
            ("c", "a", Some("x.rs:1")),
            ("c", "b", Some("x.rs:2")),
            ("o", "out", None),
        ] {
            select(&mut live, id, 0, picked);
            assert_eq!(live.selected_place(cwd).as_deref(), want);
        }
    }
}
