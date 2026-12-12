use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use deck_core::orchestration::{Risk, child_changes, risks};

struct Repo {
    temp: tempfile::TempDir,
    primary: PathBuf,
}

impl Repo {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let primary = temp.path().join("primary repo");
        fs::create_dir(&primary).unwrap();
        git(&primary, &["init", "-b", "main", "--template="]);
        for (key, value) in [
            ("user.name", "Orchestration fixture"),
            ("user.email", "fixture@example.test"),
            ("core.autocrlf", "false"),
            ("commit.gpgsign", "false"),
        ] {
            git(&primary, &["config", "--local", key, value]);
        }
        fs::write(primary.join("shared.txt"), content(None)).unwrap();
        fs::write(
            primary.join("legacy.txt"),
            "Original file to rename or delete\n",
        )
        .unwrap();
        git(&primary, &["add", "."]);
        git(&primary, &["commit", "-m", "initial"]);
        Self { temp, primary }
    }

    fn child(&self, branch: &str) -> PathBuf {
        let child = self.temp.path().join(branch);
        git(
            &self.primary,
            &["worktree", "add", "-b", branch, child.to_str().unwrap()],
        );
        child
    }
}

fn raw(cwd: &Path, args: &[&str]) -> Output {
    Command::new("git")
        .current_dir(cwd)
        .env("LC_ALL", "C")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .args(args)
        .output()
        .unwrap()
}

fn git(cwd: &Path, args: &[&str]) -> String {
    let output = raw(cwd, args);
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .unwrap()
        .trim_end()
        .to_owned()
}

fn content(edit: Option<(usize, &str)>) -> String {
    (0..24)
        .map(|line| match edit {
            Some((at, text)) if at == line => format!("{text}\n"),
            _ => format!("original line {line}\n"),
        })
        .collect()
}

fn edit(root: &Path, line: usize, text: &str) {
    fs::write(root.join("shared.txt"), content(Some((line, text)))).unwrap();
}

fn commit_edit(root: &Path, line: usize, text: &str) {
    edit(root, line, text);
    git(root, &["commit", "-am", text]);
}

fn scan(paths: &[&Path]) -> std::collections::HashMap<PathBuf, Risk> {
    let checkouts: Vec<_> = paths
        .iter()
        .map(|&path| (path.to_path_buf(), None))
        .collect();
    risks(&checkouts)
}

#[test]
fn branch_only_overlap_is_distinct_from_a_conflict_against_current_base_or_sibling() {
    let repo = Repo::new();
    let a = repo.child("child-a");
    let b = repo.child("child-b");
    commit_edit(&a, 1, "child edits line one");
    commit_edit(&b, 18, "child edits line eighteen");
    let result = scan(&[&a, &b]);
    for path in [&a, &b] {
        let risk = &result[path];
        assert_eq!(risk.overlap, ["shared.txt"]);
        assert!(risk.conflicts.is_empty(), "different lines: {risk:?}");
        assert_eq!(risk.warning, None);
    }

    git(&repo.primary, &["branch", "alternate-base"]);
    commit_edit(&repo.primary, 1, "main edits line one differently");
    let result = scan(&[&a, &b]);
    assert_eq!(result[&a].conflicts, ["shared.txt"]);
    assert!(result[&b].conflicts.is_empty(), "{:?}", result[&b]);
    let on_alternate = risks(&[(a.clone(), Some("alternate-base".into()))]);
    assert_eq!(on_alternate[&a], Risk::default());
}

#[test]
fn staged_and_unstaged_snapshots_distinguish_hunks_and_retain_read_only_index() {
    let repo = Repo::new();
    let staged = repo.child("staged-child");
    let working = repo.child("working-child");
    edit(&staged, 1, "staged line one");
    git(&staged, &["add", "shared.txt"]);
    let index = git(
        &staged,
        &["rev-parse", "--path-format=absolute", "--git-path", "index"],
    );
    let saved_index = fs::read(&index).unwrap();
    let refs = git(&repo.primary, &["show-ref"]);
    let objects = git(&repo.primary, &["count-objects", "-v"]);
    edit(&working, 18, "working line eighteen");
    let result = scan(&[&staged, &working]);
    for risk in result.values() {
        assert_eq!(risk.overlap, ["shared.txt"]);
        assert!(risk.conflicts.is_empty(), "different dirty lines: {risk:?}");
        assert_eq!(risk.warning, None);
    }

    edit(&working, 1, "working line one differently");
    let result = scan(&[&staged, &working]);
    for risk in result.values() {
        assert_eq!(risk.conflicts, ["shared.txt"], "{risk:?}");
        assert_eq!(risk.warning, None);
    }
    assert_eq!(fs::read(index).unwrap(), saved_index);
    assert_eq!(git(&repo.primary, &["show-ref"]), refs);
    assert_eq!(git(&repo.primary, &["count-objects", "-v"]), objects);
    assert_eq!(
        fs::read_to_string(working.join("shared.txt")).unwrap(),
        content(Some((1, "working line one differently")))
    );
}

#[test]
fn rename_delete_and_untracked_file_directory_collisions_are_not_hidden() {
    let repo = Repo::new();
    let moved = repo.child("renamed-child");
    let deleted = repo.child("deleted-child");
    git(&moved, &["mv", "legacy.txt", "renamed.txt"]);
    fs::remove_file(deleted.join("legacy.txt")).unwrap();
    fs::write(moved.join("generated"), "untracked file").unwrap();
    fs::create_dir(deleted.join("generated")).unwrap();
    fs::write(deleted.join("generated/sub.txt"), "untracked descendant").unwrap();
    fs::write(moved.join("incoming.txt"), "untracked in the child").unwrap();
    fs::write(repo.primary.join("incoming.txt"), "newly tracked in main").unwrap();
    git(&repo.primary, &["add", "incoming.txt"]);
    git(&repo.primary, &["commit", "-m", "introduce incoming path"]);

    let result = scan(&[&moved, &deleted]);
    for risk in result.values() {
        assert_eq!(
            risk.overlap,
            ["generated", "generated/sub.txt", "legacy.txt"]
        );
        assert!(
            risk.conflicts.iter().any(|path| path == "renamed.txt"),
            "{risk:?}"
        );
        assert!(
            risk.warning
                .as_deref()
                .unwrap_or_default()
                .contains("Untracked paths"),
            "{risk:?}"
        );
    }
    assert!(
        result[&moved]
            .conflicts
            .iter()
            .any(|path| path == "incoming.txt")
    );
    assert!(
        !result[&deleted]
            .conflicts
            .iter()
            .any(|path| path == "incoming.txt")
    );
}

#[test]
fn clean_and_disjoint_worktrees_do_not_inherit_other_repositories_collisions() {
    let repo = Repo::new();
    let other = Repo::new();
    let a = repo.child("child-a");
    let b = repo.child("child-b");
    let clean = repo.child("clean-child");
    let outside = other.child("outside-child");
    commit_edit(&a, 1, "one repository");
    commit_edit(&outside, 1, "a different repository");
    fs::write(
        b.join("legacy.txt"),
        "different file in the same repository",
    )
    .unwrap();
    let result = scan(&[&a, &b, &clean, &outside]);
    for risk in result.values() {
        assert_eq!(*risk, Risk::default());
    }
}

#[test]
fn unresolved_operations_and_unavailable_bases_have_explicit_warnings() {
    let repo = Repo::new();
    let child = repo.child("child");
    let ambiguous = repo.child("other-child");
    commit_edit(&repo.primary, 3, "base version");
    commit_edit(&child, 3, "child version");
    assert!(
        !raw(&child, &["merge", "--no-commit", "main"])
            .status
            .success()
    );

    let result = risks(&[
        (child.clone(), Some("main".into())),
        (ambiguous.clone(), Some("missing-base".into())),
    ]);
    assert_eq!(result[&child].conflicts, ["shared.txt"]);
    assert!(
        result[&child]
            .warning
            .as_deref()
            .unwrap_or_default()
            .contains("in progress")
    );
    assert!(
        result[&ambiguous]
            .warning
            .as_deref()
            .unwrap_or_default()
            .contains("Cannot resolve the current base")
    );
    assert!(scan(&[&repo.primary])[&repo.primary].warning.is_some());
}

#[test]
fn shared_checkout_diffs_are_dirty_only_and_not_attributed_to_the_child() {
    let repo = Repo::new();
    commit_edit(
        &repo.primary,
        1,
        "an existing commit, unrelated to the child",
    );
    fs::write(repo.primary.join("legacy.txt"), "shared staged edit\n").unwrap();
    git(&repo.primary, &["add", "legacy.txt"]);
    edit(&repo.primary, 18, "shared unstaged change");
    fs::write(repo.primary.join("private.txt"), "SHARED_UNTRACKED_SECRET").unwrap();

    let report = child_changes(&repo.primary, None).unwrap();
    for expected in [
        "Shared checkout:",
        "not attributed to the child",
        "+shared staged edit",
        "+shared unstaged change",
        "Untracked (paths only) (1)",
        "private.txt",
    ] {
        assert!(report.contains(expected), "missing {expected:?}: {report}");
    }
    // Compare the committed section, not nearby context in an unrelated hunk.
    assert!(!report.contains("Committed patch"));
    assert!(!report.contains("+an existing commit"));
    assert!(!report.contains("SHARED_UNTRACKED_SECRET"));
}

#[test]
fn child_report_shows_commit_and_both_dirty_sides_without_untracked_or_binary_contents() {
    let repo = Repo::new();
    let child = repo.child("inspect-child");
    commit_edit(&child, 1, "committed child change");
    commit_edit(&repo.primary, 18, "base-only change");
    let first = "staged version of legacy file\n";
    let second = "unstaged version of legacy file\n";
    fs::write(child.join("legacy.txt"), first).unwrap();
    fs::write(child.join("staged.bin"), b"\0RAW_BINARY_BODY").unwrap();
    git(&child, &["add", "legacy.txt", "staged.bin"]);
    fs::write(child.join("legacy.txt"), second).unwrap();
    fs::write(child.join("private.txt"), "UNTRACKED_PRIVATE_CONTENT").unwrap();
    let refs = git(&repo.primary, &["show-ref"]);
    let index = git(
        &child,
        &["rev-parse", "--path-format=absolute", "--git-path", "index"],
    );
    let saved_index = fs::read(&index).unwrap();
    let objects = git(&repo.primary, &["count-objects", "-v"]);

    let output = child_changes(&child, Some("main")).unwrap();
    for text in [
        "Committed since the merge base (1)",
        "+committed child change",
        "Staged (2)",
        "+staged version",
        "Unstaged (1)",
        "+unstaged version",
        "Untracked (paths only) (1)",
        "private.txt",
        "Binary files",
    ] {
        assert!(output.contains(text), "missing {text:?}: {output}");
    }
    for text in [
        "base-only change",
        "UNTRACKED_PRIVATE_CONTENT",
        "RAW_BINARY_BODY",
    ] {
        assert!(!output.contains(text), "unexpected {text:?}: {output}");
    }
    assert_eq!(git(&repo.primary, &["show-ref"]), refs);
    assert_eq!(git(&repo.primary, &["count-objects", "-v"]), objects);
    assert_eq!(fs::read(index).unwrap(), saved_index);
    assert_eq!(
        fs::read_to_string(child.join("legacy.txt")).unwrap(),
        second
    );
}

#[test]
fn a_large_committed_patch_cannot_displace_dirty_sections() {
    let repo = Repo::new();
    let child = repo.child("large-change");
    fs::write(child.join("large.txt"), "a changed line\n".repeat(5000)).unwrap();
    git(&child, &["add", "large.txt"]);
    git(&child, &["commit", "-m", "large text addition"]);
    edit(&child, 5, "dirty change after large commit");

    let report = child_changes(&child, None).unwrap();
    assert!(report.contains("Patch truncated"), "{} bytes", report.len());
    assert!(report.contains("+dirty change after large commit"));
    assert!(report.len() < 32 * 1024);
}

#[test]
fn risk_reports_note_both_shortened_and_omitted_paths() {
    let repo = Repo::new();
    let a = repo.child("many-a");
    let b = repo.child("many-b");
    for index in 0..20 {
        let path = format!("{index:02}-{}.txt", "long".repeat(34));
        for root in [&a, &b] {
            fs::write(root.join(&path), "untracked").unwrap();
        }
    }
    let result = scan(&[&a, &b]);
    for risk in result.values() {
        assert!(risk.overlap.len() < 20);
        assert!(risk.conflicts.len() < 20);
        assert!(
            risk.overlap
                .iter()
                .chain(&risk.conflicts)
                .all(|path| path.len() <= 128)
        );
        let warning = risk.warning.as_deref().unwrap();
        assert!(
            warning.contains("shortened") && warning.contains("omitted"),
            "{warning}"
        );
    }
}

#[test]
fn a_configured_filter_only_warns_for_paths_that_use_it() {
    let repo = Repo::new();
    let child = repo.child("filter-scope");
    fs::write(child.join(".gitattributes"), "legacy.txt filter=fixture\n").unwrap();
    git(&child, &["config", "filter.fixture.process", "exit 1"]);
    git(&child, &["config", "filter.fixture.required", "true"]);
    edit(&child, 2, "ordinary edit");
    assert_eq!(scan(&[&child])[&child], Risk::default());
    fs::write(child.join("legacy.txt"), "filtered edit\n").unwrap();
    let result = scan(&[&child]);
    let warning = result[&child].warning.as_deref().unwrap();
    assert!(
        warning.contains("External Git filters were skipped"),
        "{warning}"
    );
}

#[test]
fn inspecting_a_checkout_does_not_invoke_its_external_clean_filter() {
    let repo = Repo::new();
    let child = repo.child("filter-child");
    fs::write(child.join(".gitattributes"), "shared.txt filter=fixture\n").unwrap();
    git(&child, &["add", ".gitattributes"]);
    git(&child, &["commit", "-m", "attribute fixture"]);
    git(&child, &["config", "filter.fixture.clean", "exit 1"]);
    git(&child, &["config", "filter.fixture.required", "true"]);
    edit(&child, 5, "dirty filter change");

    let report = child_changes(&child, None).unwrap();
    assert!(
        report.contains("External Git filters were skipped"),
        "{report}"
    );
    assert!(report.contains("+dirty filter change"), "{report}");
}
