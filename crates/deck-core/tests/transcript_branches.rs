//! Branch-aware transcript replay and live leaf anchors.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use deck_core::agents::{
    LeafAnchor, TranscriptItem, TranscriptReader, TranscriptUpdate, TranscriptWatcher,
};
use deck_core::tree::SessionTree;
use serde_json::json;

const BRANCH: &[u8] = include_bytes!("fixtures/transcript/branch.jsonl");

fn file(bytes: &[u8]) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.jsonl");
    fs::write(&path, bytes).unwrap();
    (dir, path)
}

fn append(path: &Path, text: &str) {
    writeln!(
        OpenOptions::new().append(true).open(path).unwrap(),
        "{text}"
    )
    .unwrap();
}

fn prompt(id: &str, parent: Option<&str>) -> String {
    format!(
        r#"{{"type":"message","id":{},"parentId":{},"message":{{"role":"user","content":{}}}}}"#,
        json!(id),
        json!(parent),
        json!(id)
    )
}

fn anchor(leaf: Option<&str>, tail: Option<&str>) -> LeafAnchor {
    LeafAnchor {
        leaf: leaf.map(str::to_owned),
        tail: tail.map(str::to_owned),
    }
}

fn texts(items: &[TranscriptItem]) -> Vec<&str> {
    items
        .iter()
        .map(|item| match item {
            TranscriptItem::User { text, .. } | TranscriptItem::Assistant { text, .. } => {
                text.as_str()
            }
            _ => panic!("unexpected item: {item:?}"),
        })
        .collect()
}

fn check(reader: &mut TranscriptReader, reset: bool, expected: &[&str]) {
    let update = reader.refresh().unwrap();
    assert_eq!(update.reset, reset, "{update:?}");
    assert_eq!(texts(&update.items), expected);
}

#[test]
fn linear_file_is_unchanged() {
    let (_dir, path) = file(b"");
    append(&path, &prompt("one", None));
    append(&path, &prompt("two", Some("one")));
    append(&path, &prompt("three", Some("two")));
    let mut reader = TranscriptReader::new(path);
    check(&mut reader, false, &["one", "two", "three"]);
}

#[test]
fn branched_file_agrees_with_tree_and_updates_by_path() {
    let (_dir, path) = file(BRANCH);
    let tree = SessionTree::load(&path).unwrap();
    let leaf = tree.file_leaf.unwrap();
    assert_eq!(tree.nodes[leaf].id, "active");
    let mut path_ids = vec![tree.nodes[leaf].id.as_str()];
    let mut parent = tree.parent_index(leaf);
    while let Some(i) = parent {
        path_ids.push(&tree.nodes[i].id);
        parent = tree.parent_index(i);
    }
    path_ids.reverse();

    let mut reader = TranscriptReader::new(path.clone());
    check(&mut reader, false, &path_ids);
    append(&path, &prompt("next", Some("active")));
    check(&mut reader, false, &["next"]);
    append(
        &path,
        r#"{"type":"model_usage","id":"background","parentId":"old","activeLeafId":"next"}"#,
    );
    assert_eq!(reader.refresh().unwrap(), TranscriptUpdate::default());
    append(&path, &prompt("other", Some("root")));
    check(&mut reader, true, &["root", "other"]);
}

#[test]
fn missing_leaf_falls_back_on_load_and_is_ignored_in_appends() {
    let (_dir, path) = file(BRANCH);
    append(
        &path,
        r#"{"type":"model_usage","id":"invalid","parentId":"child","activeLeafId":"not-in-file"}"#,
    );
    let tree = SessionTree::load(&path).unwrap();
    assert_eq!(tree.nodes[tree.file_leaf.unwrap()].id, "active");
    let mut reader = TranscriptReader::new(path.clone());
    check(&mut reader, false, &["root", "active"]);
    append(
        &path,
        r#"{"type":"model_usage","id":"invalid-again","parentId":"child","activeLeafId":"not-in-file"}"#,
    );
    check(&mut reader, false, &[]);
    append(
        &path,
        r#"{"type":"model_usage","id":"clear","parentId":"active","activeLeafId":null}"#,
    );
    assert!(SessionTree::load(&path).unwrap().file_leaf.is_none());
    check(&mut reader, true, &[]);
    check(&mut TranscriptReader::new(path), false, &[]);
}

#[test]
fn unpinned_anchor_reads_to_eof_and_applies_again_after_the_leaf_moves() {
    let (_dir, path) = file(BRANCH);
    let mut reader = TranscriptReader::new(path.clone());
    check(&mut reader, false, &["root", "active"]);
    append(&path, &prompt("not-yet-read", Some("active")));
    let jump = anchor(Some("root"), None);
    reader.anchor(jump.clone());
    check(&mut reader, true, &["root"]);
    append(&path, &prompt("continue", Some("root")));
    check(&mut reader, false, &["continue"]);
    append(&path, &prompt("other-branch", Some("old")));
    check(&mut reader, true, &["root", "abandoned", "other-branch"]);
    reader.anchor(jump.clone());
    check(&mut reader, true, &["root"]);
    reader.anchor(jump);
    check(&mut reader, false, &[]);
    reader.anchor(anchor(None, None));
    check(&mut reader, true, &[]);
}

#[test]
fn pinned_anchor_folds_newer_lines_and_waits_for_a_future_tail() {
    let (_dir, path) = file(BRANCH);
    let mut reader = TranscriptReader::new(path.clone());
    check(&mut reader, false, &["root", "active"]);
    reader.anchor(anchor(Some("root"), Some("child")));
    check(&mut reader, false, &[]);

    reader.anchor(anchor(Some("root"), Some("future")));
    check(&mut reader, false, &[]);
    append(&path, &prompt("between", Some("active")));
    check(&mut reader, false, &["between"]);
    append(&path, &prompt("future", Some("between")));
    check(&mut reader, true, &["root"]);
    append(&path, &prompt("continue", Some("root")));
    check(&mut reader, false, &["continue"]);
}

#[test]
fn old_tail_anchor_folds_past_an_unresolved_leaf_effect() {
    let (_dir, path) = file(BRANCH);
    let mut reader = TranscriptReader::new(path.clone());
    check(&mut reader, false, &["root", "active"]);
    append(&path, &prompt("next", Some("active")));
    append(
        &path,
        r#"{"type":"model_usage","id":"background","parentId":"old","activeLeafId":"not-in-file"}"#,
    );
    check(&mut reader, false, &["next"]);

    reader.anchor(anchor(Some("root"), None));
    check(&mut reader, true, &["root"]);
    reader.anchor(anchor(Some("old"), Some("usage")));
    check(&mut reader, false, &["active", "next"]);
}

#[test]
fn invalid_and_old_file_anchors_are_dropped() {
    let (dir, path) = file(BRANCH);
    let mut reader = TranscriptReader::new(path.clone());
    check(&mut reader, false, &["root", "active"]);
    reader.anchor(anchor(Some("missing"), None));
    check(&mut reader, false, &[]);

    reader.anchor(anchor(Some("replacement"), Some("tail")));
    check(&mut reader, false, &[]);
    let new = dir.path().join("new.jsonl");
    fs::write(
        &new,
        format!(
            "{}\n{}\n",
            prompt("replacement", None),
            prompt("tail", Some("replacement"))
        ),
    )
    .unwrap();
    fs::rename(new, &path).unwrap();
    check(&mut reader, true, &["replacement", "tail"]);

    reader.anchor(anchor(Some("replacement"), None));
    fs::write(&path, format!("{}\n", prompt("shrunk", None))).unwrap();
    check(&mut reader, true, &["shrunk"]);
}

#[test]
fn oversized_ancestor_keeps_its_parent_link_and_late_metadata() {
    let (_dir, path) = file(b"");
    append(&path, &prompt("root", None));
    let mut out = OpenOptions::new().append(true).open(&path).unwrap();
    out.write_all(br#"{"type":"message","message":{"role":"assistant","content":""#)
        .unwrap();
    let mb = vec![b'x'; 1 << 20];
    for _ in 0..57 {
        out.write_all(&mb).unwrap();
    }
    writeln!(out, r#""}},"id":"oversized","parentId":"root"}}"#).unwrap();
    drop(out);
    append(&path, &prompt("child", Some("oversized")));
    check(&mut TranscriptReader::new(path), false, &["root", "child"]);
}

#[test]
fn watcher_publishes_the_reset_epoch_with_the_new_snapshot() {
    let (_dir, path) = file(BRANCH);
    let (tx, rx) = mpsc::channel();
    let watcher = TranscriptWatcher::spawn(path, move || {
        let _ = tx.send(());
    });
    rx.recv_timeout(Duration::from_secs(3)).unwrap();
    let (epoch, old) = watcher.latest_with_epoch();
    assert_eq!(epoch, 0);
    assert_eq!(texts(&old), ["root", "active"]);
    let revision = watcher.revision();

    watcher.anchor(anchor(Some("root"), None));
    rx.recv_timeout(Duration::from_secs(3)).unwrap();
    let (epoch, new) = watcher.latest_with_epoch();
    assert_eq!(watcher.epoch(), 1);
    assert_eq!(epoch, 1);
    assert_eq!(watcher.revision(), revision + 1);
    assert_eq!(texts(&new), ["root"]);
    assert_eq!(
        texts(&old),
        ["root", "active"],
        "older snapshots stay immutable"
    );
}

#[test]
fn watcher_applies_its_initial_anchor_before_publishing() {
    let (_dir, path) = file(BRANCH);
    let (tx, rx) = mpsc::channel();
    let watcher = TranscriptWatcher::spawn_anchored(
        path,
        Some(anchor(Some("old"), Some("usage"))),
        move || {
            let _ = tx.send(());
        },
    );
    rx.recv_timeout(Duration::from_secs(3)).unwrap();
    let (epoch, items) = watcher.latest_with_epoch();
    assert_eq!(epoch, 0);
    assert_eq!(watcher.revision(), 1);
    assert_eq!(texts(&items), ["root", "abandoned"]);
}

#[test]
fn watcher_publishes_an_initial_empty_leaf_as_loaded() {
    let (_dir, path) = file(BRANCH);
    let (tx, rx) = mpsc::channel();
    let watcher =
        TranscriptWatcher::spawn_anchored(path, Some(anchor(None, Some("usage"))), move || {
            let _ = tx.send(());
        });
    rx.recv_timeout(Duration::from_secs(3)).unwrap();
    let (epoch, items) = watcher.latest_with_epoch();
    assert_eq!(epoch, 0);
    assert_eq!(watcher.revision(), 1);
    assert!(items.is_empty());
}

/// `count` prompts `p0..`, each the child of the one before.
fn chain(count: usize) -> (tempfile::TempDir, PathBuf) {
    let (dir, path) = file(b"");
    for i in 0..count {
        let parent = i.checked_sub(1).map(|n| format!("p{n}"));
        append(&path, &prompt(&format!("p{i}"), parent.as_deref()));
    }
    (dir, path)
}

fn names(range: std::ops::Range<usize>) -> Vec<String> {
    range.map(|i| format!("p{i}")).collect()
}

#[test]
fn a_window_reads_the_newest_items_and_grows_backwards_on_demand() {
    let (_dir, path) = chain(60);
    let mut reader = TranscriptReader::new(path.clone());
    reader.set_window(20);
    let update = reader.refresh().unwrap();
    assert!(!update.reset && update.earlier.is_empty());
    assert_eq!(texts(&update.items), names(40..60));
    assert!(!reader.at_start());

    append(&path, &prompt("p60", Some("p59")));
    let update = reader.refresh().unwrap();
    assert!(!update.reset && update.earlier.is_empty());
    assert_eq!(texts(&update.items), ["p60"]);

    reader.set_window(45);
    let update = reader.refresh().unwrap();
    assert!(!update.reset && update.items.is_empty());
    assert_eq!(texts(&update.earlier), names(16..40));
    assert!(!reader.at_start());

    reader.set_window(usize::MAX);
    let update = reader.refresh().unwrap();
    assert!(!update.reset && update.items.is_empty());
    assert_eq!(texts(&update.earlier), names(0..16));
    assert!(reader.at_start());
    assert_eq!(reader.refresh().unwrap(), TranscriptUpdate::default());
}

#[test]
fn a_branch_jump_resets_a_window_to_the_new_path() {
    let (_dir, path) = chain(60);
    let mut reader = TranscriptReader::new(path.clone());
    reader.set_window(20);
    assert_eq!(texts(&reader.refresh().unwrap().items), names(40..60));
    append(&path, &prompt("side", Some("p3")));
    check(&mut reader, true, &["p0", "p1", "p2", "p3", "side"]);
    assert!(reader.at_start());
    // Back onto the long branch: its newest items only.
    append(&path, &prompt("more", Some("p59")));
    let update = reader.refresh().unwrap();
    assert!(update.reset);
    assert_eq!(update.items.len(), 20);
    assert_eq!(texts(&update.items)[19], "more");
    assert!(!reader.at_start());
}

#[test]
fn a_watched_window_is_numbered_from_zero_once_it_reaches_the_start() {
    let (_dir, path) = chain(60);
    let (tx, rx) = mpsc::channel();
    let watcher = TranscriptWatcher::spawn_window(path, None, 20, move || {
        let _ = tx.send(());
    });
    rx.recv_timeout(Duration::from_secs(3)).unwrap();
    let window = watcher.window();
    assert_eq!(texts(&window.items), names(40..60));
    assert_eq!(window.epoch, 0);
    assert!(window.first > 0, "items before the window exist");

    // More is wanted: the items in front arrive at lower positions.
    watcher.set_window(40);
    rx.recv_timeout(Duration::from_secs(3)).unwrap();
    let grown = watcher.window();
    assert_eq!(texts(&grown.items), names(20..60));
    assert_eq!((grown.epoch, grown.first), (0, window.first - 20));

    // Everything: exact positions, in a new epoch.
    watcher.set_window(usize::MAX);
    rx.recv_timeout(Duration::from_secs(3)).unwrap();
    let all = watcher.window();
    assert_eq!(texts(&all.items), names(0..60));
    assert_eq!((all.epoch, all.first), (1, 0));
}
