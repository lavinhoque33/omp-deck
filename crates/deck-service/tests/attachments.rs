use std::sync::Arc;

use deck_service::attachments::{
    AttachError, AttachmentStore, EVICT_AFTER, MAX_FILE, MAX_OWNER, Revocations, quota_bytes,
    sanitize_name,
};

const QUOTA: u64 = 100;

fn age(path: &std::path::Path, by: std::time::Duration) {
    let t = std::time::SystemTime::now() - by;
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(t)
        .unwrap();
}

#[test]
fn stores_once_per_content_and_name_below_the_owner() {
    let dir = tempfile::tempdir().unwrap();
    let store = AttachmentStore::at(dir.path().to_path_buf());
    let a = store.store("dev-1", "shot.png", b"png bytes").unwrap();
    let b = store.store("dev-1", "shot.png", b"png bytes").unwrap();
    assert_eq!(a, b);
    assert!(a.starts_with(dir.path().join("dev-1")));
    assert!(
        a.file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .ends_with("-shot.png")
    );
    assert_eq!(std::fs::read(&a).unwrap(), b"png bytes");
    assert_eq!(store.usage("dev-1").unwrap(), 9);
    store.remove_owner("dev-1").unwrap();
    assert!(!a.exists());
    store.remove_owner("dev-1").unwrap();
}

#[test]
fn a_revoked_owner_never_gets_its_directory_back() {
    let dir = tempfile::tempdir().unwrap();
    let store = AttachmentStore::at(dir.path().to_path_buf());
    let gates = Arc::new(Revocations::default());
    let w = gates.writer("dev-1").unwrap();
    store.store_for(&w, "a.png", b"1", MAX_OWNER).unwrap();
    drop(w);
    // A store in flight when the owner is revoked: marked, the directory removed, then the
    // write lands — it fails and leaves nothing behind.
    let in_flight = gates.writer("dev-1").unwrap();
    let cleanup = gates.revoke("dev-1");
    store.remove_owner("dev-1").unwrap();
    assert!(matches!(
        store.store_for(&in_flight, "b.png", b"2", MAX_OWNER),
        Err(AttachError::Revoked)
    ));
    assert!(!dir.path().join("dev-1").exists());
    // No new store starts while the revocation is carried out.
    assert!(matches!(gates.writer("dev-1"), Err(AttachError::Revoked)));
    drop(cleanup);
    assert!(
        matches!(gates.writer("dev-1"), Err(AttachError::Revoked)),
        "its writer still runs"
    );
    drop(in_flight);
    assert_eq!(gates.tracked(), 0, "nothing outlives the work in flight");
}

#[test]
fn revocation_marks_last_only_as_long_as_the_work_in_flight() {
    let dir = tempfile::tempdir().unwrap();
    let store = AttachmentStore::at(dir.path().to_path_buf());
    let gates = Arc::new(Revocations::default());
    // Many pair/revoke cycles without writers leave nothing behind.
    for n in 0..100 {
        let id = format!("dev-{n}");
        let cleanup = gates.revoke(&id);
        store.remove_owner(&id).unwrap();
        drop(cleanup);
    }
    assert_eq!(gates.tracked(), 0);
    // A fresh admission with a revoked id uploads again once the revocation is done.
    let w = gates.writer("dev-7").unwrap();
    assert!(store.store_for(&w, "c.png", b"3", MAX_OWNER).is_ok());
    drop(w);
    assert_eq!(gates.tracked(), 0);
    // Two writers and a removal: the mark lasts until the last of them.
    let (a, b) = (
        gates.writer("dev-x").unwrap(),
        gates.writer("dev-x").unwrap(),
    );
    let cleanup = gates.revoke("dev-x");
    drop(a);
    drop(cleanup);
    assert_eq!(gates.tracked(), 1);
    assert!(matches!(
        store.store_for(&b, "d.png", b"4", MAX_OWNER),
        Err(AttachError::Revoked)
    ));
    drop(b);
    assert_eq!(gates.tracked(), 0);
    assert!(gates.writer("dev-x").is_ok());
}

#[test]
fn refuses_bad_owners_and_oversized_files() {
    let dir = tempfile::tempdir().unwrap();
    let store = AttachmentStore::at(dir.path().to_path_buf());
    assert!(matches!(
        store.store("../x", "a", b"1"),
        Err(AttachError::BadOwner)
    ));
    assert!(matches!(
        store.store("", "a", b"1"),
        Err(AttachError::BadOwner)
    ));
    let big = vec![0u8; usize::try_from(MAX_FILE).unwrap() + 1];
    assert!(matches!(
        store.store("dev", "big", &big),
        Err(AttachError::TooLarge)
    ));
}

#[test]
fn the_device_quota_is_configured_in_gib_within_range() {
    assert_eq!(quota_bytes(5), 5 * 1024 * 1024 * 1024);
    assert_eq!(quota_bytes(1), 1024 * 1024 * 1024);
    assert_eq!(quota_bytes(100), 100 * 1024 * 1024 * 1024);
    assert_eq!(quota_bytes(0), quota_bytes(1));
    assert_eq!(quota_bytes(5000), quota_bytes(100));
    assert!(
        quota_bytes(5) > MAX_OWNER,
        "a mobile device may exceed the local quota"
    );
}

#[test]
fn a_quota_bounds_the_owner_and_a_raised_one_admits_more() {
    let dir = tempfile::tempdir().unwrap();
    let store = AttachmentStore::at(dir.path().to_path_buf());
    store.store_within("d-1", "a", &[1; 60], QUOTA).unwrap();
    store.store_within("d-1", "b", &[2; 40], QUOTA).unwrap();
    let err = store.store_within("d-1", "c", &[3; 30], QUOTA).unwrap_err();
    assert!(
        matches!(
            err,
            AttachError::OverQuota {
                quota: 100,
                available: 0,
                needed: 30
            }
        ),
        "{err:?}"
    );
    let msg = err.to_string();
    assert!(msg.contains("0.00 MiB remaining"), "{msg}");
    assert_eq!(
        store.usage("d-1").unwrap(),
        100,
        "a refusal deletes nothing"
    );
    // Raising the limit makes the same store fit; another device has its own quota.
    store.store_within("d-1", "c", &[3; 30], 2 * QUOTA).unwrap();
    store.store_within("d-2", "a", &[1; 100], QUOTA).unwrap();
    assert_eq!(store.usage("d-1").unwrap(), 130);
    // A lowered quota deletes nothing; it only limits what comes next.
    assert!(store.store_within("d-1", "d", &[4], QUOTA).is_err());
    assert_eq!(store.usage("d-1").unwrap(), 130);
    // The same file again is no new data.
    store.store_within("d-1", "c", &[3; 30], QUOTA).unwrap();
}

#[test]
fn over_quota_evicts_only_old_files_and_reports_the_true_room() {
    let dir = tempfile::tempdir().unwrap();
    let store = AttachmentStore::at(dir.path().to_path_buf());
    let old = store.store_within("d-1", "old", &[1; 60], QUOTA).unwrap();
    store.store_within("d-1", "new", &[2; 30], QUOTA).unwrap();
    age(&old, EVICT_AFTER + std::time::Duration::from_secs(60));
    // 10 free + 60 evictable: 80 does not fit, and nothing is evicted for it.
    let err = store
        .store_within("d-1", "big", &[3; 80], QUOTA)
        .unwrap_err();
    assert!(
        matches!(
            err,
            AttachError::OverQuota {
                available: 70,
                needed: 80,
                ..
            }
        ),
        "{err:?}"
    );
    assert!(old.exists());
    // 50 fits once the old one goes.
    store.store_within("d-1", "ok", &[4; 50], QUOTA).unwrap();
    assert!(!old.exists());
    assert_eq!(store.usage("d-1").unwrap(), 80);
}

#[test]
fn mobile_files_list_only_device_files_with_clean_names() {
    let dir = tempfile::tempdir().unwrap();
    let store = AttachmentStore::at(dir.path().to_path_buf());
    store.store("gpui-composer", "paste.png", b"local").unwrap();
    store.store("dev-1", "other.png", b"x").unwrap();
    let a = store.store("d-a1", "shot one.png", b"12345").unwrap();
    store.store("d-b2", "doc.pdf", b"123").unwrap();
    std::fs::write(dir.path().join("d-stray"), b"file, not a directory").unwrap();
    let list = store.mobile_files().unwrap();
    let got: Vec<(&str, &str, u64)> = list
        .iter()
        .map(|f| (f.owner.as_str(), f.name.as_str(), f.bytes))
        .collect();
    assert_eq!(got, [("d-a1", "shot_one.png", 5), ("d-b2", "doc.pdf", 3)]);
    assert!(a.exists());
    assert!(
        AttachmentStore::at(dir.path().join("none"))
            .mobile_files()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn deleting_is_selective_and_leaves_local_owners_alone() {
    let dir = tempfile::tempdir().unwrap();
    let store = AttachmentStore::at(dir.path().to_path_buf());
    let keep = store.store("d-a1", "keep", b"1").unwrap();
    let gone = store.store("d-a1", "gone", b"22").unwrap();
    let other = store.store("d-b2", "gone", b"22").unwrap();
    let local = store.store("gpui-composer", "paste", b"333").unwrap();
    let list = store.mobile_files().unwrap();
    let pick: Vec<_> = list
        .iter()
        .filter(|f| f.owner == "d-a1" && f.name == "gone")
        .cloned()
        .collect();
    assert_eq!(pick.len(), 1);
    store.delete_mobile(&pick).unwrap();
    assert!(!gone.exists());
    assert!(keep.exists() && other.exists() && local.exists());
    // Deleting again, a file that is gone, is fine.
    store.delete_mobile(&pick).unwrap();
    assert_eq!(store.mobile_files().unwrap().len(), 2);
    store.delete_mobile(&[]).unwrap();
}

#[test]
fn a_file_stored_again_or_replaced_since_listing_is_not_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let store = AttachmentStore::at(dir.path().to_path_buf());
    let again = store.store("d-a1", "again", b"abc").unwrap();
    let swapped = store.store("d-a1", "swapped", b"abc").unwrap();
    let list = store.mobile_files().unwrap();
    // Uploaded again (dedup touches it): the user's listing is stale.
    age(&again, std::time::Duration::from_secs(3600));
    // Replaced by another file of the same name and size.
    std::fs::remove_file(&swapped).unwrap();
    std::fs::write(&swapped, b"xyz").unwrap();
    age(&swapped, std::time::Duration::from_secs(7200));
    store.delete_mobile(&list).unwrap();
    assert!(again.exists(), "its time changed");
    assert!(swapped.exists(), "another file now");
}

#[cfg(unix)]
#[test]
fn links_are_never_followed_or_deleted_through() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let store = AttachmentStore::at(dir.path().to_path_buf());
    let target = outside.path().join("precious");
    std::fs::write(&target, b"data").unwrap();
    // A linked owner directory is not listed and not stored into.
    std::fs::create_dir(outside.path().join("d-link")).unwrap();
    std::fs::write(outside.path().join("d-link").join("f"), b"data").unwrap();
    symlink(outside.path().join("d-link"), dir.path().join("d-link")).unwrap();
    assert!(store.mobile_files().unwrap().is_empty());
    assert!(store.store("d-link", "x", b"1").is_err());
    // A linked file in a real owner directory is not listed.
    let real = store.store("d-a1", "real", b"1").unwrap();
    symlink(
        &target,
        real.parent().unwrap().join("0000000000000000-link"),
    )
    .unwrap();
    let list = store.mobile_files().unwrap();
    assert_eq!(list.len(), 1);
    // A listed file turned into a link by the time of deletion: the link's target survives.
    std::fs::remove_file(&real).unwrap();
    symlink(&target, &real).unwrap();
    store.delete_mobile(&list).unwrap();
    assert_eq!(std::fs::read(&target).unwrap(), b"data");
    assert!(
        std::fs::symlink_metadata(&real).is_ok(),
        "the link is left too"
    );
}

#[test]
fn only_mobile_files_can_be_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let store = AttachmentStore::at(dir.path().to_path_buf());
    let mobile = store.store("d-a1", "m", b"1").unwrap();
    let local = store.store("gpui-composer", "paste", b"2").unwrap();
    let mut forged = store.mobile_files().unwrap().remove(0);
    forged.owner = "gpui-composer".into();
    assert!(matches!(
        store.delete_mobile(&[forged]),
        Err(AttachError::BadOwner)
    ));
    let mut up = store.mobile_files().unwrap().remove(0);
    up.owner = "d-../x".into();
    assert!(matches!(
        store.delete_mobile(&[up]),
        Err(AttachError::BadOwner)
    ));
    assert!(mobile.exists() && local.exists());
}

#[test]
fn names_are_reduced_to_a_safe_leaf() {
    assert_eq!(sanitize_name("../../etc/passwd"), "passwd");
    assert_eq!(sanitize_name("C:\\x\\my shot.png"), "my_shot.png");
    assert_eq!(sanitize_name(".hidden"), "hidden");
    assert_eq!(sanitize_name(""), "file");
    assert_eq!(sanitize_name("a".repeat(200).as_str()).len(), 80);
}
