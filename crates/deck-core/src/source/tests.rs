use super::*;
use crate::changes::tests::{commit_all, git, init, write};

fn go() -> AtomicBool {
    AtomicBool::new(false)
}

fn find(text: &str) -> Find {
    Find {
        text: text.into(),
        ..Find::default()
    }
}

/// `path:line:column:matched|matched` of every hit.
fn lines(found: &Found) -> Vec<String> {
    found
        .hits
        .iter()
        .map(|h| {
            let spans: Vec<&str> = h.spans.iter().map(|s| &h.text[s.clone()]).collect();
            format!(
                "{}:{}:{}:{}",
                found.paths[h.file],
                h.line,
                h.column,
                spans.join("|")
            )
        })
        .collect()
}

#[test]
fn a_repository_is_searched_without_what_it_ignores() {
    let dir = init();
    let d = dir.path();
    write(d, ".gitignore", "build/\n*.log\n");
    write(d, "src/a.rs", "fn Needle() {}\r\n\r\n\tneedle(needle)\r\n");
    write(d, "ünï code.txt", "é needle\n");
    commit_all(d);
    write(d, "new.txt", "needles");
    write(d, "build/out.txt", "needle\n");
    write(d, "x.log", "needle\n");
    fs::write(d.join("bin"), b"\0needle\n").expect("write");
    #[cfg(unix)]
    std::os::unix::fs::symlink("src/a.rs", d.join("link.rs")).expect("symlink");

    let all = search(d, &find("needle"), &go()).expect("search");
    assert_eq!(
        lines(&all),
        [
            "new.txt:1:0:needle",
            "src/a.rs:1:3:Needle",
            "src/a.rs:3:1:needle|needle",
            "ünï code.txt:1:3:needle",
        ]
    );
    assert_eq!(all.hits[2].text, "needle(needle)");
    assert!(!all.more);
    let with = |f: Find| lines(&search(d, &f, &go()).expect("search"));
    assert_eq!(
        with(Find {
            case: true,
            ..find("Needle")
        }),
        ["src/a.rs:1:3:Needle"]
    );
    assert_eq!(
        with(Find {
            word: true,
            ..find("needle")
        })
        .len(),
        3
    );
    // Special characters mean themselves unless asked otherwise.
    assert!(with(find("n.edle")).is_empty());
    let regex = |text: &str| Find {
        regex: true,
        ..find(text)
    };
    assert_eq!(with(regex(r"\)$")), ["src/a.rs:3:14:)"]);
    assert_eq!(with(regex(r"needle\)\s+")), ["src/a.rs:3:8:needle)"]);
    assert!(with(regex("x*")).iter().all(|l| l.ends_with(":x")));
    assert!(search(d, &regex("(a"), &go()).is_err());
    // A folder of it shows its own files by their names from there.
    assert_eq!(list(&d.join("src"), &go()).paths, ["a.rs"]);
}

#[test]
fn a_plain_folder_is_walked_without_hidden_and_generated_parts() {
    let dir = tempfile::tempdir().expect("tempdir");
    let d = dir.path();
    // git finds no repository above the temp folder either.
    for name in ["b/c.txt", "a.txt", ".hidden/x", "node_modules/y", ".env"] {
        write(d, name, "needle\n");
    }
    assert_eq!(list(d, &go()).paths, [".env", "a.txt", "b/c.txt"]);
    assert_eq!(
        lines(&search(d, &find("needle"), &go()).expect("search")).len(),
        3
    );
    assert!(list(d, &AtomicBool::new(true)).paths.is_empty());
}

#[test]
fn long_lines_and_many_matches_are_cut_where_they_still_say_something() {
    let dir = tempfile::tempdir().expect("tempdir");
    let d = dir.path();
    let long = format!("{}needle{}", "é".repeat(900), "x needle".repeat(400));
    write(d, "long.txt", &long);
    write(d, "many.txt", &"needle\n".repeat(MAX_FILE_HITS + 5));
    let found = search(d, &find("needle"), &go()).expect("search");
    let hit = &found.hits[0];
    assert_eq!((hit.line, hit.column), (1, 1800));
    assert!(hit.text.chars().count() <= SNIPPET + 2, "{}", hit.text);
    assert_eq!(&hit.text[hit.spans[0].clone()], "needle");
    assert!(hit.spans.iter().all(|s| hit.text.is_char_boundary(s.end)));
    assert_eq!(found.hits.len(), 1 + MAX_FILE_HITS);
    assert!(found.more);
}

#[test]
fn a_line_with_millions_of_matches_costs_what_is_shown_of_it() {
    let dir = tempfile::tempdir().expect("tempdir");
    let d = dir.path();
    let mut data = "é ab".repeat((6 << 20) / 5);
    data.push_str("\r\nlast ab\n");
    write(d, "dense.txt", &data);
    let hits = |f: Find| search(d, &f, &go()).expect("search").hits;
    let two = hits(find("ab"));
    let at: Vec<_> = two.iter().map(|h| (h.line, h.column)).collect();
    assert_eq!(at, [(1, 3), (2, 5)]);
    assert!((50..=SNIPPET).contains(&two[0].spans.len()));
    assert!(
        (two[0].spans.iter()).all(|s| &two[0].text[s.clone()] == "ab"),
        "{:?}",
        two[0]
    );
    // An expression that matches nothing at nearly every place.
    let odd = hits(Find {
        regex: true,
        ..find("(last)*")
    });
    assert_eq!(odd.len(), 1);
    assert_eq!((odd[0].line, odd[0].column), (2, 0));
    // Called off: not even the first line.
    let pattern = pattern(&find("ab")).expect("pattern");
    let none = file_hits(data.as_bytes(), &pattern, &AtomicBool::new(true));
    assert!(none.lines.is_empty());
}

#[test]
fn a_file_that_was_rewritten_is_told_whatever_its_times_say() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("f");
    let then = SystemTime::now() - Duration::from_secs(1000);
    let put = |path: &Path, text: &str| {
        // Past the clock tick of the write before.
        std::thread::sleep(Duration::from_millis(30));
        fs::write(path, text).expect("write");
        let file = fs::File::options().write(true).open(path).expect("open");
        file.set_modified(then).expect("times");
    };
    let later = SystemTime::now() + Duration::from_secs(60);
    put(&path, "one\n");
    let first = stamp_at(&path, later);
    assert!(first.is_some());
    assert_eq!(first, stamp_at(&path, later));
    // The same length and the same time.
    put(&path, "two\n");
    let second = stamp_at(&path, later);
    assert_ne!(first, second);
    // Another file in its place.
    let other = dir.path().join("other");
    put(&other, "six\n");
    fs::rename(&other, &path).expect("rename");
    assert_ne!(second, stamp_at(&path, later));
    // Just written: a second write could leave the same stamp, so there is none.
    put(&path, "now\n");
    assert_eq!(read(&path).expect("read").stamp, None);
    #[cfg(unix)]
    {
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&path, &link).expect("symlink");
        assert_eq!(stamp_at(&link, later), None);
    }
    // The text is the same, whichever file it is from: the page does not start over.
    let stamped = Text::new("now\n".into(), false, stamp_at(&path, later));
    assert_eq!(stamped, read(&path).expect("read"));
}

#[test]
fn a_file_is_read_by_line_whatever_its_endings() {
    let dir = tempfile::tempdir().expect("tempdir");
    let d = dir.path();
    let read_of = |bytes: &[u8]| {
        let path = d.join("f");
        fs::write(&path, bytes).expect("write");
        read(&path)
    };
    let text = read_of(b"\xEF\xBB\xBFa\r\n\nb").expect("read");
    assert_eq!(text.lines().collect::<Vec<_>>(), ["a", "", "b"]);
    assert_eq!(read_of(b"a\nb\n").expect("read").len(), 2);
    let matches = |text: &str| {
        read_of("a\r\né A".as_bytes())
            .expect("read")
            .matches(&find(text))
    };
    assert_eq!(matches("a"), [(0, 0..1), (1, 3..4)]);
    assert!(matches("a\n").is_empty() && matches("").is_empty());
    // An expression that goes on to the next line is shown to the end of its own.
    let over = |text: &str| {
        let find = Find {
            regex: true,
            ..find(text)
        };
        read_of("ab \r\n\n b\n".as_bytes())
            .expect("read")
            .matches(&find)
    };
    assert_eq!(over(r"b\s+"), [(0, 1..3), (2, 1..2)]);
    assert_eq!(over("^.|b$"), [(0, 0..1), (2, 0..1), (2, 1..2)]);
    let empty = read_of(b"").expect("read");
    assert!(empty.is_empty() && empty.line(0) == Some(""));
    let odd = read_of(b"caf\xe9\n").expect("read");
    assert!(odd.lossy && odd.line(0) == Some("caf\u{fffd}"));
    assert!(matches!(read_of(b"a\0b"), Err(ReadError::Binary)));
    assert!(matches!(read(d), Err(ReadError::Folder)));
    assert!(matches!(read(&d.join("none")), Err(ReadError::Io(_))));
    let big = fs::File::create(d.join("big")).expect("create");
    big.set_len(MAX_BYTES + 1).expect("grow");
    assert!(matches!(read(&d.join("big")), Err(ReadError::Large(_))));
}

#[cfg(unix)]
#[test]
fn a_pipe_is_not_waited_for() {
    let dir = tempfile::tempdir().expect("tempdir");
    let pipe = dir.path().join("pipe");
    let made = std::process::Command::new("mkfifo").arg(&pipe).status();
    assert!(made.is_ok_and(|s| s.success()));
    assert!(matches!(read(&pipe), Err(ReadError::Special)));
}

#[test]
fn marks_say_what_a_line_is_since_the_last_commit() {
    let dir = init();
    let d = dir.path();
    // Characters git's path patterns and revisions give a meaning; Windows allows no colon.
    let name = if cfg!(windows) {
        "a b [x].txt"
    } else {
        "a:b [x].txt"
    };
    write(d, name, "1\n2\n3\n4\n5\n6\n");
    commit_all(d);
    let path = d.join(name);
    assert_eq!(marks(&path), Marks::default());
    write(d, name, "1\ntwo\n3\nnew\n4\n6\n");
    git(d, &["add", "."]);
    write(d, name, "1\ntwo\n3\nnew\n4\n6\nlast\n");
    let m = marks(&path);
    let of: Vec<Option<Mark>> = (0..=8).map(|line| m.of(line)).collect();
    use Mark::{Added, Changed, Removed};
    assert_eq!(
        of,
        [
            None,
            None,
            Some(Changed),
            None,
            Some(Added),
            Some(Removed),
            None,
            Some(Added),
            None
        ]
    );
    assert_eq!(m.starts, [2, 4, 5, 7]);
    write(d, "sub/new.txt", "x\n");
    assert!(marks(&d.join("sub/new.txt")).untracked);
    write(d, name, "3\n4\n5\n6\n");
    assert_eq!(marks(&path).of(0), Some(Removed));
}

#[test]
fn places_are_read_the_way_tools_write_them() {
    for (text, path, line) in [
        ("src/a.rs", "src/a.rs", None),
        ("src/a.rs:12", "src/a.rs", Some(12)),
        (" src/a.rs:12:5 ", "src/a.rs", Some(12)),
        ("src/a.rs:12-20", "src/a.rs", Some(12)),
        ("src/a.rs#L7-L9", "src/a.rs", Some(7)),
        ("src/a.rs:", "src/a.rs", None),
        ("a.rs:0", "a.rs:0", None),
        ("a.rs:12th", "a.rs:12th", None),
        (r"C:\x\a.rs:3", r"C:\x\a.rs", Some(3)),
        (r"C:1", r"C:1", None),
    ] {
        assert_eq!(place(text), (path, line), "{text}");
    }
    let dir = tempfile::tempdir().expect("tempdir");
    let d = dir.path();
    write(d, "a.txt", "");
    assert_eq!(named(d, "a.txt:4"), Some((d.join("a.txt"), Some(4))));
    assert_eq!(named(d, "b.txt:4"), None);
    assert_eq!(named(d, "  "), None);
    #[cfg(unix)]
    {
        write(d, "a.txt:4", "");
        assert_eq!(named(d, "a.txt:4"), Some((d.join("a.txt:4"), None)));
    }
}
