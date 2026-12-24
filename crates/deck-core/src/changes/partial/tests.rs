use std::fs;
use std::path::Path;

use super::*;
use crate::changes::tests::{commit_all, find, git, init, listed, write};

/// The picks of the diff of `path` on `side` for which `on(removed, line)` holds, and the
/// fingerprint of that diff.
fn pick(
    dir: &Path,
    path: &str,
    side: DiffSide,
    on: impl Fn(bool, &str) -> bool,
) -> (ChangedFile, String, Picked) {
    let file = find(&listed(dir), path).clone();
    let diff = crate::changes::diff(dir, &file, side).expect("diff");
    let mut picked = Picked::default();
    let (mut old, mut new) = (0, 0);
    let mut inside = false;
    for line in diff.text.split_inclusive('\n') {
        let line = line.trim_end_matches('\n');
        if let Some((a, _, c, _)) = hunk_numbers(line) {
            (old, new, inside) = (a, c, true);
        } else if inside {
            match line.as_bytes().first() {
                Some(b'-') => {
                    if on(true, &line[1..]) {
                        picked.remove(old);
                    }
                    old += 1;
                }
                Some(b'+') => {
                    if on(false, &line[1..]) {
                        picked.add(new);
                    }
                    new += 1;
                }
                Some(b' ') => (old, new) = (old + 1, new + 1),
                _ => {}
            }
        }
    }
    (file, diff.fingerprint(), picked)
}

fn moved(
    dir: &Path,
    path: &str,
    side: DiffSide,
    on: impl Fn(bool, &str) -> bool,
) -> Result<(), ChangesError> {
    let (file, seen, picked) = pick(dir, path, side, on);
    move_lines(dir, &file, side, &seen, &picked)
}

fn staged(dir: &Path, path: &str) -> String {
    git(dir, &["show", &format!(":{path}")])
}

#[test]
fn one_hunk_is_staged_and_everything_else_stays_where_it_was() {
    let dir = init();
    let d = dir.path();
    let lines = |f: &dyn Fn(u32) -> String| (1..=30).map(f).collect::<String>();
    write(d, "a.txt", &lines(&|n| format!("{n}\n")));
    write(d, "other.txt", "x\n");
    commit_all(d);
    write(d, "other.txt", "staged\n");
    git(d, &["add", "other.txt"]);
    write(d, "other.txt", "staged and more\n");
    let edited = lines(&|n| match n {
        3 => "three\n".into(),
        25 => "25\nextra\n".into(),
        _ => format!("{n}\n"),
    });
    write(d, "a.txt", &edited);

    moved(d, "a.txt", DiffSide::Unstaged, |_, l| l == "extra").expect("stage");
    let index = staged(d, "a.txt");
    assert_eq!(
        index,
        lines(&|n| match n {
            25 => "25\nextra\n".into(),
            _ => format!("{n}\n"),
        })
    );
    assert_eq!(fs::read_to_string(d.join("a.txt")).expect("read"), edited);
    assert_eq!(staged(d, "other.txt"), "staged\n");
    assert_eq!(
        fs::read_to_string(d.join("other.txt")).expect("read"),
        "staged and more\n"
    );

    // And back out again.
    moved(d, "a.txt", DiffSide::Staged, |_, _| true).expect("unstage");
    assert_eq!(staged(d, "a.txt"), lines(&|n| format!("{n}\n")));
    assert_eq!(fs::read_to_string(d.join("a.txt")).expect("read"), edited);
}

#[test]
fn a_picked_pair_of_a_block_keeps_its_place() {
    let dir = init();
    let d = dir.path();
    write(d, "a.txt", "top\na\nb\nc\nend\n");
    commit_all(d);
    write(d, "a.txt", "top\nA\nB\nC\nend\n");
    moved(d, "a.txt", DiffSide::Unstaged, |_, l| {
        l.eq_ignore_ascii_case("b")
    })
    .expect("stage");
    assert_eq!(staged(d, "a.txt"), "top\na\nB\nc\nend\n");
    moved(d, "a.txt", DiffSide::Unstaged, |removed, l| {
        !removed && l == "A"
    })
    .expect("stage");
    assert_eq!(staged(d, "a.txt"), "top\na\nA\nB\nc\nend\n");
    moved(d, "a.txt", DiffSide::Staged, |_, l| {
        l.eq_ignore_ascii_case("b")
    })
    .expect("unstage");
    assert_eq!(staged(d, "a.txt"), "top\na\nA\nb\nc\nend\n");
}

#[test]
fn a_missing_line_break_at_the_end_never_joins_two_lines() {
    let dir = init();
    let d = dir.path();
    let cases: [(&str, &str, &[&str], &str); 5] = [
        ("a", "a\nb\n", &["+b"], "a\nb\n"),
        ("a\nb", "a", &["+a"], "a\na\nb"),
        ("a\nb", "a", &["-b"], "a\n"),
        ("a\n", "a", &["+a"], "a\na"),
        ("x\na", "x\nb\nc", &["+c"], "x\na\nc"),
    ];
    for (i, (old, new, picks, want)) in cases.into_iter().enumerate() {
        let name = format!("{i}.txt");
        write(d, &name, old);
        commit_all(d);
        write(d, &name, new);
        moved(d, &name, DiffSide::Unstaged, |removed, l| {
            picks.contains(&format!("{}{l}", if removed { '-' } else { '+' }).as_str())
        })
        .unwrap_or_else(|e| panic!("{i}: {e}"));
        assert_eq!(staged(d, &name), want, "{i}");
        commit_all(d);
    }
}

#[test]
fn an_outdated_diff_moves_nothing() {
    let dir = init();
    let d = dir.path();
    write(d, "a.txt", "1\n2\n3\n");
    commit_all(d);
    write(d, "a.txt", "1\ntwo\n3\n");
    let (file, seen, picked) = pick(d, "a.txt", DiffSide::Unstaged, |_, _| true);
    write(d, "a.txt", "1\nzwei\n3\n");
    let stale = |r| assert!(matches!(r, Err(ChangesError::Stale)), "{r:?}");
    stale(move_lines(d, &file, DiffSide::Unstaged, &seen, &picked));
    assert_eq!(staged(d, "a.txt"), "1\n2\n3\n");
    // The index moved under a diff of what is staged.
    git(d, &["add", "a.txt"]);
    let (file, seen, picked) = pick(d, "a.txt", DiffSide::Staged, |_, _| true);
    write(d, "a.txt", "1\ndrei\n3\n");
    git(d, &["add", "a.txt"]);
    stale(move_lines(d, &file, DiffSide::Staged, &seen, &picked));
    assert_eq!(staged(d, "a.txt"), "1\ndrei\n3\n");
    // An untracked file, and picks of nothing.
    write(d, "new.txt", "1\n");
    let (file, seen, picked) = pick(d, "new.txt", DiffSide::Untracked, |_, _| true);
    write(d, "new.txt", "2\n");
    stale(move_lines(d, &file, DiffSide::Untracked, &seen, &picked));
    assert!(find(&listed(d), "new.txt").untracked);
    let (file, seen, _) = pick(d, "new.txt", DiffSide::Untracked, |_, _| false);
    assert!(move_lines(d, &file, DiffSide::Untracked, &seen, &Picked::default()).is_err());
}

#[test]
fn files_that_are_new_or_gone_can_be_moved_in_part() {
    let dir = init();
    let d = dir.path();
    write(d, "gone.txt", "1\n2\n3\n");
    write(
        d,
        "old name.txt",
        "a rename needs enough shared content\nline 2\nline 3\nline 4\n",
    );
    commit_all(d);

    write(d, "new.txt", "1\n2\n3");
    moved(d, "new.txt", DiffSide::Untracked, |_, l| l != "2").expect("stage part of a new file");
    assert_eq!(staged(d, "new.txt"), "1\n3");
    moved(d, "new.txt", DiffSide::Staged, |_, l| l == "1").expect("unstage a line of it");
    assert_eq!(staged(d, "new.txt"), "3");
    moved(d, "new.txt", DiffSide::Staged, |_, _| true).expect("unstage the rest");
    assert!(find(&listed(d), "new.txt").untracked);

    fs::remove_file(d.join("gone.txt")).expect("rm");
    moved(d, "gone.txt", DiffSide::Unstaged, |_, l| l == "2").expect("stage part of a deletion");
    assert_eq!(staged(d, "gone.txt"), "1\n3\n");
    moved(d, "gone.txt", DiffSide::Unstaged, |_, _| true).expect("stage the rest");
    assert_eq!(
        find(&listed(d), "gone.txt").staged,
        Some(crate::changes::Change::Deleted)
    );
    moved(d, "gone.txt", DiffSide::Staged, |_, l| l == "3").expect("bring one line back");
    assert_eq!(staged(d, "gone.txt"), "3\n");

    git(d, &["mv", "old name.txt", "new name.txt"]);
    write(
        d,
        "new name.txt",
        "a rename needs enough shared content\nLINE 2\nline 3\nLINE 4\n",
    );
    git(d, &["add", "new name.txt"]);
    moved(d, "new name.txt", DiffSide::Staged, |_, l| {
        l.eq_ignore_ascii_case("line 2")
    })
    .expect("unstage a line of a renamed file");
    assert_eq!(
        staged(d, "new name.txt"),
        "a rename needs enough shared content\nline 2\nline 3\nLINE 4\n"
    );
}

#[test]
fn line_ends_and_odd_names_are_kept() {
    let dir = init();
    let d = dir.path();
    let mut names = vec!["with space.txt", "ünïcode.txt", ":(top)x.txt"];
    if cfg!(unix) {
        names.extend(["quote\"back\\slash.txt", "tab\there.txt", "b/a b/c.txt"]);
    } else {
        names.retain(|n| !n.starts_with(':'));
    }
    for name in &names {
        write(d, name, "one\r\ntwo  \r\n\tthree\r\nfour\r\n");
    }
    commit_all(d);
    for name in &names {
        write(d, name, "ONE\r\ntwo  \r\n\tthree  \r\nfour\r\n");
        moved(d, name, DiffSide::Unstaged, |_, l| l.contains("three"))
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(
            staged(d, name),
            "one\r\ntwo  \r\n\tthree  \r\nfour\r\n",
            "{name}"
        );
    }
}

#[test]
fn a_file_git_converts_is_only_staged_whole() {
    let dir = init();
    let d = dir.path();
    write(d, ".gitattributes", "*.txt text eol=crlf\n");
    commit_all(d);
    write(d, "new.txt", "1\r\n2\r\n");
    let refused = moved(d, "new.txt", DiffSide::Untracked, |_, l| l.starts_with('1'));
    assert!(
        matches!(refused, Err(ChangesError::ByFileOnly(_))),
        "{refused:?}"
    );
    assert!(find(&listed(d), "new.txt").untracked);
    // Once git knows it, its diff has the stored lines.
    git(d, &["add", "new.txt"]);
    write(d, "new.txt", "1\r\n2\r\n3\r\n4\r\n");
    moved(d, "new.txt", DiffSide::Unstaged, |_, l| l == "3").expect("stage");
    assert_eq!(staged(d, "new.txt"), "1\n2\n3\n");
}

#[cfg(unix)]
#[test]
fn links_are_not_split() {
    let dir = init();
    let d = dir.path();
    std::os::unix::fs::symlink("a", d.join("link")).expect("symlink");
    commit_all(d);
    fs::remove_file(d.join("link")).expect("rm");
    std::os::unix::fs::symlink("b", d.join("link")).expect("symlink");
    let refused = moved(d, "link", DiffSide::Unstaged, |removed, _| removed);
    assert!(
        matches!(refused, Err(ChangesError::ByFileOnly(_))),
        "{refused:?}"
    );
    assert_eq!(staged(d, "link"), "a");
}

/// Any picks, staged and unstaged again, leave exactly the lines they say.
#[test]
fn random_picks_move_what_they_say() {
    let dir = init();
    let d = dir.path();
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut random = |below: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % below
    };
    for round in 0..16 {
        let name = format!("{round}.txt");
        let text = |tag: &str, lines: &[u64], end: bool| {
            let mut t: String = lines.iter().map(|n| format!("{tag}{n}\n")).collect();
            if !end {
                t.pop();
            }
            t
        };
        let old: Vec<u64> = (0..5 + random(20)).collect();
        write(d, &name, &text("", &old, random(3) > 0));
        commit_all(d);
        let mut new = String::new();
        for n in &old {
            match random(5) {
                0 => {}
                1 => new.push_str(&format!("new{n}\n")),
                2 => new.push_str(&format!("{n}\nplus{n}\n")),
                _ => new.push_str(&format!("{n}\n")),
            }
        }
        if random(3) == 0 {
            new.pop();
        }
        write(d, &name, &new);
        let Some(_) = listed(d).files.iter().find(|f| f.path == name) else {
            continue;
        };
        let salt = random(1 << 30);
        let on = |removed: bool, l: &str| {
            let sum: u64 = l.bytes().map(u64::from).sum();
            (sum * 31 + salt + u64::from(removed)).is_multiple_of(2)
        };
        let before = staged(d, &name);
        let (file, seen, picked) = pick(d, &name, DiffSide::Unstaged, on);
        if picked.is_empty() {
            continue;
        }
        move_lines(d, &file, DiffSide::Unstaged, &seen, &picked)
            .unwrap_or_else(|e| panic!("{round}: {e}"));
        let sorted = |t: &str| {
            let mut l: Vec<String> = t.lines().map(str::to_owned).collect();
            l.sort();
            l
        };
        let index = staged(d, &name);
        // What it had, less the picked removals, plus the picked additions.
        let mut want: Vec<String> = Vec::new();
        for (i, l) in before.lines().enumerate() {
            if !has(&picked.removed, i as u32 + 1) {
                want.push(l.to_owned());
            }
        }
        for (i, l) in new.lines().enumerate() {
            if has(&picked.added, i as u32 + 1) {
                want.push(l.to_owned());
            }
        }
        want.sort();
        assert_eq!(sorted(&index), want, "{round}");
        // The rest completes it, and taking it all back gives the commit's file.
        if listed(d)
            .files
            .iter()
            .any(|f| f.path == name && f.unstaged.is_some())
        {
            moved(d, &name, DiffSide::Unstaged, |_, _| true).expect("the rest");
        }
        assert_eq!(staged(d, &name), new, "{round}");
        moved(d, &name, DiffSide::Staged, |_, _| true).expect("back");
        assert_eq!(staged(d, &name), before, "{round}");
        git(d, &["checkout", "-q", "--", &name]);
    }
}

#[test]
fn a_commit_takes_what_was_staged_when_the_user_looked() {
    let dir = init();
    let d = dir.path();
    git(d, &["config", "user.name", "T"]);
    git(d, &["config", "user.email", "t@example.com"]);
    git(d, &["config", "commit.gpgsign", "false"]);
    write(d, "a.txt", "a\n");
    write(d, "b.txt", "b\n");
    commit_all(d);
    write(d, "a.txt", "a2\n");
    git(d, &["add", "a.txt"]);
    write(d, "a.txt", "a3\n");
    write(d, "b.txt", "b2\n");
    let seen = listed(d).index;

    assert!(commit(d, " \n", &seen).is_err());
    // Work on disk is not part of it; something else staged is.
    write(d, "b.txt", "b3\n");
    assert_eq!(listed(d).index, seen);
    git(d, &["add", "b.txt"]);
    assert!(matches!(
        commit(d, "x", &seen),
        Err(ChangesError::StagedChanged)
    ));
    git(d, &["restore", "--staged", "b.txt"]);
    assert_eq!(listed(d).index, seen);

    let id = commit(d, "# Subject\n\nBody\n", &seen).expect("commit");
    assert_eq!(git(d, &["rev-parse", "--short", "HEAD"]).trim(), id);
    assert_eq!(
        git(d, &["log", "-1", "--format=%B"]).trim(),
        "# Subject\n\nBody"
    );
    assert_eq!(git(d, &["show", "HEAD:a.txt"]), "a2\n");
    assert_eq!(git(d, &["show", "HEAD:b.txt"]), "b\n");
    assert_eq!(fs::read_to_string(d.join("a.txt")).expect("read"), "a3\n");
    assert_eq!(fs::read_to_string(d.join("b.txt")).expect("read"), "b3\n");
    // Another commit below it is another place to commit to.
    assert_ne!(listed(d).index, seen);
}

#[cfg(unix)]
#[test]
fn a_hook_that_refuses_says_why_and_keeps_the_index() {
    use std::os::unix::fs::PermissionsExt;
    let dir = init();
    let d = dir.path();
    write(d, "a.txt", "a\n");
    git(d, &["add", "a.txt"]);
    let hook = d.join(".git/hooks/pre-commit");
    fs::create_dir_all(hook.parent().expect("parent")).expect("mkdir");
    fs::write(&hook, "#!/bin/sh\necho 'lint: no' >&2\nexit 1\n").expect("write");
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).expect("chmod");
    let refused = commit(d, "x", &listed(d).index).expect_err("refused");
    assert!(refused.to_string().contains("lint: no"), "{refused}");
    assert_eq!(staged(d, "a.txt"), "a\n");
}

#[cfg(unix)]
fn script(path: &Path, body: &str) {
    use std::os::unix::fs::PermissionsExt;
    fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    fs::write(path, format!("#!/bin/sh\n{body}\n")).expect("write");
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("chmod");
}

/// A repository `commit` can commit to, with `a.txt` changed and staged, and `b.txt` changed.
fn to_commit() -> tempfile::TempDir {
    let dir = init();
    let d = dir.path();
    git(d, &["config", "user.name", "T"]);
    git(d, &["config", "user.email", "t@example.com"]);
    git(d, &["config", "commit.gpgsign", "false"]);
    write(d, "a.txt", "a\n");
    write(d, "b.txt", "b\n");
    commit_all(d);
    write(d, "a.txt", "a2\n");
    git(d, &["add", "a.txt"]);
    write(d, "b.txt", "b2\n");
    dir
}

#[test]
fn what_is_staged_after_the_check_is_not_committed_and_stays_staged() {
    let dir = to_commit();
    let d = dir.path();
    let checked = Staged::take(d, &listed(d).index).expect("as seen");
    write(d, "a.txt", "a3\n");
    git(d, &["add", "a.txt", "b.txt"]);
    checked.commit("x").expect("commit");
    assert_eq!(git(d, &["show", "HEAD:a.txt"]), "a2\n");
    assert_eq!(git(d, &["show", "HEAD:b.txt"]), "b\n");
    assert_eq!(
        (&*staged(d, "a.txt"), &*staged(d, "b.txt")),
        ("a3\n", "b2\n")
    );
}

#[test]
fn a_place_that_changed_after_the_check_is_not_committed_to() {
    let moves: [&[&str]; 4] = [
        &["commit", "-q", "-m", "theirs", "--only", "b.txt"],
        &["checkout", "-q", "-b", "other"],
        &["checkout", "-q", "--detach"],
        &["merge", "-q", "--no-commit", "side"],
    ];
    for how in moves {
        let dir = to_commit();
        let d = dir.path();
        // A commit beside this one, for the merge.
        git(d, &["stash", "-q"]);
        git(d, &["checkout", "-q", "-b", "side"]);
        write(d, "c.txt", "c\n");
        commit_all(d);
        git(d, &["checkout", "-q", "main"]);
        write(d, "d.txt", "d\n");
        commit_all(d);
        git(d, &["stash", "pop", "-q", "--index"]);
        if how[0] == "merge" {
            // Git wants an index like the commit for that.
            git(d, &["reset", "-q", "--hard"]);
        }
        let checked = Staged::take(d, &listed(d).index).expect("as seen");
        git(d, how);
        let head = git(d, &["rev-parse", "HEAD"]);
        let refused = checked.commit("x");
        assert!(
            matches!(refused, Err(ChangesError::StagedChanged)),
            "{how:?}: {refused:?}"
        );
        assert_eq!(git(d, &["rev-parse", "HEAD"]), head, "{how:?}");
    }
}

#[test]
fn the_first_commit_of_a_repository_works() {
    let dir = init();
    let d = dir.path();
    git(d, &["config", "user.name", "T"]);
    git(d, &["config", "user.email", "t@example.com"]);
    write(d, "a.txt", "a\n");
    git(d, &["add", "a.txt"]);
    commit(d, "first", &listed(d).index).expect("commit");
    assert_eq!(git(d, &["show", "HEAD:a.txt"]), "a\n");
    assert!(listed(d).files.is_empty());
}

#[cfg(unix)]
#[test]
fn hooks_and_signing_run_and_what_a_hook_stages_reaches_the_index() {
    let dir = to_commit();
    let d = dir.path();
    // A formatter that stages its result, and somebody else staging at the same time.
    script(
        &d.join(".git/hooks/pre-commit"),
        "echo formatted > a.txt; git add a.txt\n\
         unset GIT_INDEX_FILE; git add b.txt",
    );
    let gpg = dir.path().join(".git/gpg");
    script(
        &gpg,
        "cat > /dev/null; echo '[GNUPG:] SIG_CREATED ' >&2\n\
         printf -- '-----BEGIN PGP SIGNATURE-----\\n\\nx\\n-----END PGP SIGNATURE-----\\n'",
    );
    git(d, &["config", "commit.gpgsign", "true"]);
    git(d, &["config", "gpg.program", gpg.to_str().expect("utf-8")]);
    commit(d, "x", &listed(d).index).expect("commit");
    assert!(git(d, &["cat-file", "commit", "HEAD"]).contains("BEGIN PGP SIGNATURE"));
    assert_eq!(git(d, &["show", "HEAD:a.txt"]), "formatted\n");
    assert_eq!(git(d, &["show", "HEAD:b.txt"]), "b\n");
    assert_eq!(staged(d, "a.txt"), "formatted\n");
    assert_eq!(staged(d, "b.txt"), "b2\n");
}

/// A whole file goes in or out by the lines that were looked at, also when it is new or gone.
#[test]
fn a_whole_file_that_changed_after_the_check_is_left_alone() {
    let dir = init();
    let d = dir.path();
    write(d, "gone.txt", "1\n");
    commit_all(d);
    let everything = |path: &str, side: DiffSide, back: bool| {
        let file = find(&listed(d), path).clone();
        let raw = raw_diff(d, &file, side).expect("diff");
        let (_, _, picked) = pick(d, path, side, |_, _| true);
        build(&parse(&raw).expect("parse"), &picked, back, path).expect("patch")
    };
    write(d, "new.txt", "1\n");
    git(d, &["add", "new.txt"]);
    let unstage_new = everything("new.txt", DiffSide::Staged, true);
    write(d, "new.txt", "2\n");
    git(d, &["add", "new.txt"]);
    apply(d, &unstage_new).expect_err("another version is staged");
    assert_eq!(staged(d, "new.txt"), "2\n");

    fs::remove_file(d.join("gone.txt")).expect("rm");
    let stage_gone = everything("gone.txt", DiffSide::Unstaged, false);
    write(d, "gone.txt", "2\n");
    git(d, &["add", "gone.txt"]);
    apply(d, &stage_gone).expect_err("another version is staged");
    assert_eq!(staged(d, "gone.txt"), "2\n");
}

/// Bytes that are no UTF-8 all look alike in the panel.
#[test]
fn a_change_that_looks_the_same_is_still_another_one() {
    let dir = init();
    let d = dir.path();
    fs::write(d.join("a.txt"), "old\n").expect("write");
    commit_all(d);
    fs::write(d.join("new.txt"), b"n\xe9w\n").expect("write");
    fs::write(d.join("a.txt"), b"n\xe9w\n").expect("write");
    for (path, side) in [
        ("a.txt", DiffSide::Unstaged),
        ("new.txt", DiffSide::Untracked),
    ] {
        fs::write(d.join(path), b"n\xe9w\n").expect("write");
        let (file, seen, picked) = pick(d, path, side, |_, _| true);
        fs::write(d.join(path), b"n\xe8w\n").expect("write");
        let refused = move_lines(d, &file, side, &seen, &picked);
        assert!(
            matches!(refused, Err(ChangesError::Stale)),
            "{path}: {refused:?}"
        );
        fs::write(d.join(path), b"n\xe9w\n").expect("write");
        move_lines(d, &file, side, &seen, &picked).expect(path);
    }
    let blob = git::run_bytes(
        git::command(d, &["show", ":a.txt"], true),
        READ_TIMEOUT,
        1 << 16,
    )
    .expect("git");
    assert_eq!(blob.stdout, b"n\xe9w\n");
}

#[cfg(unix)]
#[test]
fn a_new_file_replaced_by_a_link_is_not_read_through_it() {
    let dir = init();
    let d = dir.path();
    let elsewhere = tempfile::tempdir().expect("tempdir");
    write(elsewhere.path(), "private.txt", "1\n");
    write(d, "new.txt", "1\n");
    let (file, seen, picked) = pick(d, "new.txt", DiffSide::Untracked, |_, _| true);
    fs::remove_file(d.join("new.txt")).expect("rm");
    std::os::unix::fs::symlink(elsewhere.path().join("private.txt"), d.join("new.txt"))
        .expect("symlink");
    let refused = move_lines(d, &file, DiffSide::Untracked, &seen, &picked);
    assert!(
        matches!(refused, Err(ChangesError::ByFileOnly(_))),
        "{refused:?}"
    );
    assert!(git(d, &["ls-files", "new.txt"]).is_empty());
}
