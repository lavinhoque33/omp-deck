use super::*;

const FILE: &str = "\
use std::fs;

fn first() -> u32 {
    let a = 1;
    a
}

fn second() -> u32 {
    let total = compute();
    total + 1
}

fn third() -> u32 {
    let a = 1;
    a
}
";

fn loc(path: &str, start: u32, end: u32, text: &str) -> Loc {
    let lines: Vec<&str> = text.lines().collect();
    let range = &lines[start as usize - 1..end as usize];
    Loc {
        path: path.to_owned(),
        span: Span {
            side: Side::New,
            start,
            end,
            quote: range
                .iter()
                .take(super::super::MAX_QUOTE_LINES)
                .map(|s| (*s).to_owned())
                .collect(),
            more: range.len() > super::super::MAX_QUOTE_LINES,
        },
        about: About::Uncommitted,
        place: Place::Exact,
    }
}

/// Where a comment on lines `start..=end` of `before` is once the file reads `after`.
fn after(before: &str, (start, end): (u32, u32), after: &str) -> (u32, u32, Place) {
    let loc = loc("f", start, end, before);
    let old: Vec<&str> = before.lines().collect();
    let around = surroundings(&loc.span, &old);
    let new: Vec<&str> = after.lines().collect();
    locate(&loc.span, &around, &new)
}

#[test]
fn a_comment_moves_with_its_lines() {
    use Place::{Edited, Exact, Gone};
    let same = after(FILE, (9, 9), FILE);
    assert_eq!(same, (9, 9, Exact));

    let shifted = format!("// a\n// b\n{FILE}");
    assert_eq!(after(FILE, (9, 10), &shifted), (11, 12, Exact));

    // Text that stands twice: the surroundings decide, not the distance.
    let cut = FILE.replacen(
        "fn first() -> u32 {\n    let a = 1;\n    a\n}\n\nfn second() -> u32 {\n    let total = compute();\n    total + 1\n}\n\n",
        "",
        1,
    );
    assert_eq!(
        after(FILE, (14, 14), &cut),
        (4, 4, Exact),
        "third's `let a`"
    );

    // New lines between the comment's lines and the ones around them.
    let grown = FILE.replace(
        "    let total = compute();\n",
        "    // slow\n    let total = compute();\n    log(total);\n",
    );
    assert_eq!(after(FILE, (9, 9), &grown), (10, 10, Exact));

    // Reindented only.
    let indented = FILE.replace("    let total", "        let total");
    assert_eq!(after(FILE, (9, 9), &indented), (9, 9, Exact));

    let edited = FILE.replace("let total = compute();", "let total = cached()?;");
    assert_eq!(after(FILE, (9, 9), &edited), (9, 9, Edited));
    let longer = FILE.replace(
        "    let total = compute();\n",
        "    let part = compute();\n    let total = part * 2;\n",
    );
    assert_eq!(after(FILE, (9, 9), &longer), (9, 10, Edited));

    let deleted = FILE.replace("    let total = compute();\n", "");
    assert_eq!(after(FILE, (9, 9), &deleted), (9, 9, Gone));

    // The block went elsewhere: it is followed there.
    let moved = format!("{deleted}\nfn late() {{\n    let total = compute();\n}}\n");
    assert_eq!(after(FILE, (9, 9), &moved), (18, 18, Exact));

    // A lone brace says nothing by itself; the lines around it do.
    let brace = FILE.replace("    total + 1\n}\n", "    total + 1 }\n");
    assert_eq!(after(FILE, (11, 11), &brace).2, Edited);
    assert_eq!(after(FILE, (11, 11), &shifted), (13, 13, Exact));

    assert_eq!(after(FILE, (9, 9), "").2, Gone);
    assert_eq!(
        after(FILE, (16, 16), "nothing\nalike\n"),
        (2, 2, Edited),
        "never outside the file"
    );
}

#[test]
fn deleting_duplicated_text_does_not_send_the_comment_to_its_twin() {
    let gone = FILE.replacen(
        "fn first() -> u32 {\n    let a = 1;\n",
        "fn first() -> u32 {\n",
        1,
    );
    let (line, _, place) = after(FILE, (4, 4), &gone);
    assert_eq!((line, place), (4, Place::Gone));
}

#[test]
fn a_long_range_keeps_its_length_and_finds_its_end() {
    let body: Vec<String> = (0..30).map(|i| format!("    step({i});")).collect();
    let file = format!("fn run() {{\n{}\n    done()\n}}\n", body.join("\n"));
    // Lines 2..=31, of which twelve are quoted.
    assert_eq!(
        after(&file, (2, 31), &format!("// x\n{file}")),
        (3, 32, Place::Exact)
    );
    let grown = file.replace("    step(20);\n", "    step(20);\n    extra();\n");
    assert_eq!(after(&file, (2, 31), &grown), (2, 32, Place::Exact));
}

fn saved(id: u64, loc: Loc, around: Around) -> Saved {
    Saved {
        id,
        loc: Some(loc),
        around,
        body: "b".into(),
        created_unix_ms: 0,
    }
}

#[test]
fn files_are_looked_up_on_disk_once_per_change() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(root.join("f.rs"), FILE).unwrap();
    let (l, around) = settle(root, loc("f.rs", 9, 9, FILE));
    assert_eq!((l.span.start, l.place), (9, Place::Exact));
    assert_eq!(around.before, ["}", "", "fn second() -> u32 {"]);
    let comments = [
        saved(1, l.clone(), around),
        // The old side and commits stay where they are.
        saved(
            2,
            Loc {
                span: Span {
                    side: Side::Old,
                    ..l.span.clone()
                },
                ..l.clone()
            },
            Around::default(),
        ),
        saved(
            3,
            Loc {
                about: About::Commit {
                    id: "c".into(),
                    short: "c".into(),
                    subject: "s".into(),
                },
                ..l.clone()
            },
            Around::default(),
        ),
    ];
    let (moved, stamps) = follow(root, &comments, &Stamps::new());
    assert!(moved.is_empty(), "{moved:?}");

    std::fs::write(root.join("f.rs"), format!("// new\n{FILE}")).unwrap();
    let (moved, stamps) = follow(root, &comments, &stamps);
    assert_eq!(
        moved
            .iter()
            .map(|m| (m.id, m.loc.span.start, m.loc.place))
            .collect::<Vec<_>>(),
        [(1, 10, Place::Exact)]
    );
    // Unchanged since: not even the outdated comment is looked up again.
    let (again, stamps) = follow(root, &comments, &stamps);
    assert!(again.is_empty(), "{again:?}");

    std::fs::remove_file(root.join("f.rs")).unwrap();
    let (moved, stamps) = follow(root, &comments, &stamps);
    assert_eq!(moved[0].loc.place, Place::Gone);
    let gone = [saved(1, moved[0].loc.clone(), moved[0].around.clone())];
    std::fs::write(root.join("f.rs"), FILE).unwrap();
    let (moved, _) = follow(root, &gone, &stamps);
    assert_eq!(
        (moved[0].loc.span.start, moved[0].loc.place),
        (9, Place::Exact)
    );
}

#[test]
fn a_comment_made_on_the_staged_version_settles_on_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(root.join("f.rs"), format!("// one\n// two\n{FILE}")).unwrap();
    // Two `let a = 1;`: the nearest one is meant.
    let (l, _) = settle(root, loc("f.rs", 4, 4, FILE));
    assert_eq!((l.span.start, l.place), (6, Place::Exact));
    let staged = FILE.replace("compute()", "staged_only()");
    let (l, _) = settle(root, loc("f.rs", 9, 9, &staged));
    assert_eq!((l.span.start, l.place), (9, Place::Edited));
}

#[test]
fn the_store_keeps_bodies_and_ids_and_refuses_what_it_cannot_save() {
    let root = Path::new("/repo");
    let mut s = Store::default();
    let add = |body: &str| Change::Add {
        loc: None,
        around: Around::default(),
        body: body.into(),
    };
    assert!(s.apply(root, add("  \n"), 5).is_err());
    assert!(s.apply(root, add(&"x".repeat(MAX_BODY + 1)), 5).is_err());
    assert!(s.of(root).is_empty());
    // In the same millisecond, and again after the list was emptied.
    s.apply(root, add(" a "), 5).unwrap();
    s.apply(root, add("b"), 5).unwrap();
    let ids: Vec<u64> = s.of(root).iter().map(|c| c.id).collect();
    assert_eq!(ids.len(), 2);
    assert_ne!(ids[0], ids[1]);
    assert_eq!(s.of(root)[0].body, "a");

    let body = |id, body: &str| Change::Body {
        id,
        body: body.into(),
    };
    assert_eq!(s.apply(root, body(ids[0], " c "), 6), Ok(true));
    assert!(s.apply(root, body(ids[0], " "), 6).is_err());
    assert!(s.apply(root, body(99, "x"), 6).is_err());

    // Following never writes the text, nor brings a deleted comment back.
    let l = loc("f", 1, 1, FILE);
    let moved = |id| {
        Change::Moved(vec![Moved {
            id,
            loc: l.clone(),
            around: Around::default(),
        }])
    };
    assert_eq!(s.apply(root, moved(ids[0]), 7), Ok(true));
    assert_eq!(s.apply(root, moved(ids[0]), 7), Ok(false));
    assert_eq!(s.of(root)[0].body, "c");
    assert_eq!(s.apply(root, Change::Remove(ids.clone()), 8), Ok(true));
    assert_eq!(s.apply(root, moved(ids[0]), 9), Ok(false));
    assert!(s.of(root).is_empty());

    for i in 0..MAX_COMMENTS {
        s.apply(root, add("x"), 100 + i as u64).unwrap();
    }
    assert!(s.apply(root, add("one more"), 1000).is_err());
}

#[test]
fn a_saved_store_reads_back_without_forgotten_folders() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = Store::default();
    let add = || Change::Add {
        loc: Some(loc("f", 1, 2, FILE)),
        around: Around::default(),
        body: "b".into(),
    };
    s.apply(dir.path(), add(), 1).unwrap();
    s.apply(Path::new("/gone/long/ago"), add(), 1).unwrap();
    s.apply(Path::new("/gone/just/now"), add(), KEEP_GONE_MS)
        .unwrap();
    let bytes = serde_json::to_vec(&s).unwrap();
    let back = Store::read(&bytes, KEEP_GONE_MS + 2).unwrap();
    assert_eq!(back.of(dir.path()), s.of(dir.path()));
    assert_eq!(back.of(Path::new("/gone/just/now")).len(), 1);
    assert!(back.of(Path::new("/gone/long/ago")).is_empty());

    assert!(Store::read(b"{", 0).is_err());
    let newer = String::from_utf8(bytes)
        .unwrap()
        .replace("\"version\":1", "\"version\":2");
    assert!(Store::read(newer.as_bytes(), 0).is_err());
}

mod marking {
    use super::super::marks::{Among, FileMark, Marking, Standing};
    use super::*;
    use deck_core::changes::{ChangeIds, DiffSide};

    const STAGED: DiffSide = DiffSide::Staged;
    const UNSTAGED: DiffSide = DiffSide::Unstaged;

    fn ids(path: &str, sides: &[(DiffSide, &str)]) -> ChangeIds {
        let sides = sides.iter().map(|(s, id)| (*s, (*id).to_owned())).collect();
        ChangeIds::from([(path.to_owned(), sides)])
    }

    fn mark(side: DiffSide, ids: ChangeIds, reviewed: bool) -> Change {
        let path = ids.keys().next().unwrap().clone();
        Change::Mark(Marking {
            among: Among::Uncommitted,
            files: vec![(path, side)],
            ids,
            reviewed,
        })
    }

    fn standing(s: &Store, now: &ChangeIds) -> Vec<(DiffSide, Standing)> {
        let marks = s.standing(Path::new("/r"), &Among::Uncommitted, now);
        let side = |m: FileMark| (m.side, m.standing);
        marks.into_iter().map(side).collect()
    }

    #[test]
    fn a_mark_counts_only_for_the_change_that_was_reviewed() {
        use Standing::{Changed, Reviewed};
        let root = Path::new("/r");
        let mut s = Store::default();
        let one = ids("f", &[(UNSTAGED, "1")]);
        let two = ids("f", &[(UNSTAGED, "2")]);
        assert_eq!(standing(&s, &one), []);
        assert_eq!(
            s.apply(root, mark(UNSTAGED, one.clone(), true), 1),
            Ok(true)
        );
        assert_eq!(standing(&s, &one), [(UNSTAGED, Reviewed)]);
        assert_eq!(standing(&s, &two), [(UNSTAGED, Changed)]);
        // Staged whole: the same change on the other side.
        let staged = ids("f", &[(STAGED, "1")]);
        assert_eq!(standing(&s, &staged), [(STAGED, Reviewed)]);
        // More on top of it is new, not "changed".
        let more = ids("f", &[(STAGED, "1"), (UNSTAGED, "2")]);
        assert_eq!(standing(&s, &more), [(STAGED, Reviewed)]);
        // The same file in a branch's changes was never looked at.
        assert!(s.standing(root, &Among::Branch, &one).is_empty());

        // Reviewed again: the mark of the old change goes.
        s.apply(root, mark(UNSTAGED, two.clone(), true), 2).unwrap();
        assert_eq!(standing(&s, &two), [(UNSTAGED, Reviewed)]);
        assert_eq!(standing(&s, &one), [(UNSTAGED, Changed)]);
        assert_eq!(
            s.apply(root, mark(UNSTAGED, two.clone(), true), 3),
            Ok(false)
        );
        // Taking one side's mark back leaves the other's.
        s.apply(root, mark(STAGED, more.clone(), true), 4).unwrap();
        assert_eq!(
            standing(&s, &more),
            [(STAGED, Reviewed), (UNSTAGED, Reviewed)]
        );
        s.apply(root, mark(UNSTAGED, more.clone(), false), 5)
            .unwrap();
        assert_eq!(standing(&s, &more), [(STAGED, Reviewed)]);
    }

    #[test]
    fn marks_and_comments_do_not_take_each_other_along() {
        let root = Path::new("/r");
        let mut s = Store::default();
        let now = ids("f", &[(UNSTAGED, "1")]);
        // Taking back what was never marked makes no place for the repository.
        assert_eq!(
            s.apply(root, mark(UNSTAGED, now.clone(), false), 1),
            Ok(false)
        );
        assert!(s.roots.is_empty());
        s.apply(root, mark(UNSTAGED, now.clone(), true), 1).unwrap();
        let comment = Change::Add {
            loc: None,
            around: Around::default(),
            body: "b".into(),
        };
        s.apply(root, comment, 2).unwrap();
        let id = s.of(root)[0].id;
        s.apply(root, Change::Remove(vec![id]), 3).unwrap();
        assert_eq!(standing(&s, &now), [(UNSTAGED, Standing::Reviewed)]);
        let bytes = serde_json::to_vec(&s).unwrap();
        let mut back = Store::read(&bytes, 4).unwrap();
        assert_eq!(standing(&back, &now), [(UNSTAGED, Standing::Reviewed)]);
        back.apply(root, mark(UNSTAGED, now, false), 5).unwrap();
        assert!(back.roots.is_empty());

        let before_marks = br#"{"version":1,"roots":[{"path":"/r","touched_unix_ms":1,
            "next_id":2,"comments":[{"id":1,"loc":null,"body":"b","created_unix_ms":1}]}]}"#;
        assert_eq!(Store::read(before_marks, 2).unwrap().of(root).len(), 1);
    }

    #[test]
    fn marks_alone_make_room_for_another_repository() {
        let mut s = Store::default();
        let now = ids("f", &[(UNSTAGED, "1")]);
        for i in 0..MAX_ROOTS as u64 {
            let root = PathBuf::from(format!("/r{i}"));
            s.apply(&root, mark(UNSTAGED, now.clone(), true), 10 + i)
                .unwrap();
        }
        s.apply(Path::new("/new"), mark(UNSTAGED, now.clone(), true), 999)
            .unwrap();
        assert_eq!(s.roots.len(), MAX_ROOTS);
        assert!(
            s.standing(Path::new("/r0"), &Among::Uncommitted, &now)
                .is_empty()
        );
        assert!(
            !s.standing(Path::new("/r1"), &Among::Uncommitted, &now)
                .is_empty()
        );
    }
}
