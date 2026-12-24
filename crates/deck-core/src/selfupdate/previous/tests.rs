use std::collections::BTreeMap;

use super::super::tests::make_tar_gz;
use super::*;

/// A user install in a temp folder whose gateway is a script answering the check, and its store.
struct Fixture {
    root: tempfile::TempDir,
    bin: PathBuf,
    store: Store,
}

fn gateway(version: &str, problems: &str) -> String {
    format!(
        "#!/bin/sh\necho '{{\"version\":\"{version}\",\"problems\":[{problems}],\"later\":1}}'\n"
    )
}

impl Fixture {
    fn new(version: &str) -> Fixture {
        let root = tempfile::tempdir().expect("tempdir");
        let bin = root.path().join("bin");
        fs::create_dir(&bin).expect("bin");
        for (name, body) in release(version) {
            fs::write(bin.join(name), body).expect("write");
            make_executable(&bin.join(name)).expect("mode");
        }
        let kind = InstallKind::UserDir { dir: bin.clone() };
        let store = Store::under(&root.path().join("previous"), &kind).expect("store");
        Fixture { root, bin, store }
    }

    fn update(&self, version: &str) -> Result<Applied, UpdateError> {
        let tarball = self.root.path().join(format!("{version}.tar.gz"));
        let files = release(version);
        let entries: Vec<(&str, &[u8])> = files.iter().map(|(n, b)| (*n, b.as_bytes())).collect();
        make_tar_gz(&tarball, &entries);
        self.store.install(&tarball, version, &[])
    }

    /// Every file of the install folder.
    fn installed(&self) -> BTreeMap<String, String> {
        fs::read_dir(&self.bin)
            .expect("bin")
            .map(|e| {
                let e = e.expect("entry");
                (
                    e.file_name().to_string_lossy().into_owned(),
                    fs::read_to_string(e.path()).unwrap_or_else(|_| "<folder>".to_owned()),
                )
            })
            .collect()
    }

    fn kept(&self) -> Option<String> {
        self.store.kept().map(|k| k.version)
    }

    /// The folder of the kept release.
    fn copy(&self) -> PathBuf {
        let kept = self.store.kept().expect("a kept release");
        self.store.dir.join(kept.dir)
    }

    /// The copies in the store.
    fn copies(&self) -> usize {
        let entries = fs::read_dir(&self.store.dir)
            .into_iter()
            .flatten()
            .flatten();
        entries
            .filter(|e| e.file_name().to_string_lossy().starts_with(RELEASE))
            .count()
    }

    fn go_back(&self) -> Result<Applied, UpdateError> {
        let kept = self.store.kept().expect("a kept release");
        self.store.restore(&kept, &[], &|_, _| {})
    }
}

fn release(version: &str) -> [(&'static str, String); 3] {
    [
        ("omp-deck-host", format!("host {version}")),
        (GATEWAY, gateway(version, "")),
        (GUI, format!("window {version}")),
    ]
}

fn all(version: &str) -> BTreeMap<String, String> {
    release(version).map(|(n, b)| (n.to_owned(), b)).into()
}

#[test]
fn an_update_keeps_the_release_it_replaces_and_going_back_installs_it_again() {
    use std::os::unix::fs::PermissionsExt;

    let f = Fixture::new("1.0.0");
    assert_eq!(f.kept(), None);
    f.update("1.1.0").expect("update");
    assert_eq!(f.installed(), all("1.1.0"));
    assert_eq!(f.kept().as_deref(), Some("1.0.0"));

    let kept = f.store.kept().expect("kept");
    f.store.verify(&kept).expect("intact");
    assert_eq!(f.store.check(&kept, &[]).expect("check").problems, [""; 0]);
    let applied = f.go_back().expect("go back");
    assert_eq!(applied.executable, f.bin.join(GUI));
    assert_eq!(f.installed(), all("1.0.0"), "and no temp files are left");
    for name in UNIX_BINARIES {
        let mode = fs::metadata(f.bin.join(name)).expect("meta").permissions();
        assert_eq!(mode.mode() & 0o777, 0o755, "{name}");
    }
    assert_eq!(f.kept(), None, "nothing older is left to go back to");
}

#[test]
fn only_the_release_replaced_last_is_kept() {
    let f = Fixture::new("1.0.0");
    f.update("1.1.0").expect("update");
    f.update("1.2.0").expect("update");
    assert_eq!(f.kept().as_deref(), Some("1.1.0"));
    assert_eq!(f.copies(), 1);
    // Installing the same release again (a repair) is not a release to go back from.
    f.update("1.2.0").expect("repair");
    assert_eq!(f.kept().as_deref(), Some("1.1.0"));
    f.go_back().expect("go back");
    assert_eq!(f.installed(), all("1.1.0"));
}

#[test]
fn a_release_that_cannot_answer_the_check_is_not_kept_and_the_update_goes_on() {
    let f = Fixture::new("1.0.0");
    f.update("1.1.0").expect("update");
    fs::write(f.bin.join(GATEWAY), "#!/bin/sh\necho unknown >&2\nexit 2\n").expect("write");
    f.update("1.2.0").expect("the update itself works");
    assert_eq!(f.installed(), all("1.2.0"));
    assert_eq!(
        f.kept().as_deref(),
        Some("1.0.0"),
        "the older kept release stays"
    );

    let f = Fixture::new("1.0.0");
    fs::write(f.bin.join(GATEWAY), "#!/bin/sh\nexit 2\n").expect("write");
    f.update("1.1.0").expect("the update itself works");
    assert_eq!(f.kept(), None);
    assert!(!f.store.dir.exists(), "nothing is left behind");
}

#[test]
fn a_failed_update_does_not_replace_the_kept_release() {
    let f = Fixture::new("1.0.0");
    f.update("1.1.0").expect("update");
    let broken = f.root.path().join("broken.tar.gz");
    make_tar_gz(&broken, &[("omp-deck-host", b"host 1.2.0")]);
    f.store
        .install(&broken, "1.2.0", &[])
        .expect_err("incomplete");
    assert_eq!(f.installed(), all("1.1.0"));
    assert_eq!(f.kept().as_deref(), Some("1.0.0"));
    f.go_back().expect("still works");
    assert_eq!(f.installed(), all("1.0.0"));
    assert_eq!(f.copies(), 0);
}

#[test]
fn an_installer_that_stops_halfway_leaves_the_way_back() {
    let f = Fixture::new("1.0.0");
    f.update("1.1.0").expect("update");
    // The installer copies 1.1.0 and is then refused by the busy gateway.
    let keep = |next: &str| f.store.keep(next, &[]).expect("keep");
    assert_eq!(keep("1.2.0").as_deref(), Some("1.1.0"));
    f.store.settle("1.1.0").expect("1.1.0 starts again");
    assert_eq!(f.kept().as_deref(), Some("1.0.0"));

    // Run again, it breaks off with some files replaced; that mix is not a release.
    for name in ["omp-deck-host", GATEWAY] {
        let (_, body) = release("1.2.0")
            .into_iter()
            .find(|(n, _)| *n == name)
            .expect("file");
        fs::write(f.bin.join(name), body).expect("write");
    }
    assert_eq!(keep("1.2.0"), None);
    assert_eq!(keep("1.3.0").as_deref(), Some("1.1.0"));
    for (name, body) in release("1.3.0") {
        fs::write(f.bin.join(name), body).expect("write");
    }
    f.store.settle("1.3.0").expect("1.3.0 starts");
    assert_eq!(f.kept().as_deref(), Some("1.1.0"));
    assert_eq!(f.copies(), 1);
    f.go_back().expect("go back");
    assert_eq!(f.installed(), all("1.1.0"));
}

#[test]
fn a_copy_that_cannot_be_published_does_not_cost_the_one_before() {
    use std::os::unix::fs::PermissionsExt;

    let f = Fixture::new("1.0.0");
    f.update("1.1.0").expect("update");
    // There is no place for the new entry.
    fs::create_dir(f.store.dir.join(PENDING)).expect("folder");
    f.update("1.2.0").expect("the update itself works");
    assert_eq!(f.kept().as_deref(), Some("1.0.0"));
    fs::remove_dir(f.store.dir.join(PENDING)).expect("remove");

    // The copy is damaged by the time the update is done.
    f.store.keep("1.3.0", &[]).expect("keep");
    let pending = f.store.read(PENDING).expect("pending").dir;
    fs::remove_file(f.store.dir.join(&pending).join(GUI)).expect("remove");
    f.store.settle("1.3.0").expect_err("incomplete");
    assert_eq!(f.kept().as_deref(), Some("1.0.0"));

    // The store cannot be written.
    f.store.keep("1.3.0", &[]).expect("keep");
    let mode = |mode| {
        fs::set_permissions(&f.store.dir, fs::Permissions::from_mode(mode)).expect("mode");
    };
    mode(0o500);
    // Root writes anyway.
    if fs::write(f.store.dir.join("probe"), "").is_err() {
        f.store.settle("1.3.0").expect_err("read-only");
        assert_eq!(f.kept().as_deref(), Some("1.0.0"));
    }
    mode(0o700);
    f.go_back().expect("go back");
    assert_eq!(f.installed(), all("1.0.0"));
}

/// An installed package asks for the user's own command when it cannot be replaced. It may never
/// be run.
#[test]
fn an_update_that_waits_for_the_users_command_is_not_done() {
    let f = Fixture::new("1.0.0");
    f.update("1.1.0").expect("update");
    f.store.keep("1.2.0", &[]).expect("keep");
    // Every start of the release that is still there.
    f.store.settle("1.1.0").expect("start");
    f.store.settle("1.1.0").expect("start");
    assert_eq!(f.kept().as_deref(), Some("1.0.0"));
    f.store.settle("1.2.0").expect("the command was run");
    assert_eq!(f.kept().as_deref(), Some("1.1.0"));
}

#[test]
fn a_damaged_copy_is_never_installed() {
    let f = Fixture::new("1.0.0");
    f.update("1.1.0").expect("update");
    fs::write(f.copy().join(GUI), "something else").expect("write");
    let kept = f.store.kept().expect("kept");
    assert!(matches!(
        f.store.verify(&kept),
        Err(UpdateError::Checksum(_))
    ));
    assert!(matches!(f.go_back(), Err(UpdateError::Checksum(_))));
    assert_eq!(f.installed(), all("1.1.0"), "nothing was replaced");

    fs::remove_file(f.copy().join(GUI)).expect("remove");
    f.go_back().expect_err("a missing file");
    assert_eq!(f.installed(), all("1.1.0"));
}

#[test]
fn a_failure_halfway_puts_every_file_back() {
    let f = Fixture::new("1.0.0");
    f.update("1.1.0").expect("update");
    // The window cannot be replaced: a folder is in its place.
    fs::remove_file(f.bin.join(GUI)).expect("remove");
    fs::create_dir(f.bin.join(GUI)).expect("folder");
    f.go_back().expect_err("a folder cannot be replaced");
    let mut expected = all("1.1.0");
    expected.insert(GUI.to_owned(), "<folder>".to_owned());
    assert_eq!(f.installed(), expected);
    assert_eq!(
        f.kept().as_deref(),
        Some("1.0.0"),
        "and it can be tried again"
    );
}

#[test]
fn the_kept_release_says_what_it_cannot_read() {
    let f = Fixture::new("1.0.0");
    let args = f.root.path().join("args");
    let script = format!(
        "#!/bin/sh\necho \"$@\" > {}\n{}",
        args.display(),
        gateway("1.0.0", "\"It cannot read your settings.\"").trim_start_matches("#!/bin/sh\n")
    );
    fs::write(f.bin.join(GATEWAY), script).expect("write");
    f.update("1.1.0").expect("update");
    let kept = f.store.kept().expect("kept");
    let check = f
        .store
        .check(&kept, &["--ns".into(), "mine".into()])
        .expect("check");
    assert_eq!(check.problems, ["It cannot read your settings."]);
    assert_eq!(
        fs::read_to_string(&args).expect("args"),
        "check --json --ns mine\n"
    );
    // Another release answering in its place is not the kept one.
    fs::write(f.copy().join(GATEWAY), gateway("0.9.0", "")).expect("write");
    f.store.check(&kept, &[]).expect_err("another release");
}

#[test]
fn an_installer_keeps_what_it_is_about_to_replace() {
    let f = Fixture::new("1.0.0");
    assert_eq!(
        f.store.keep("1.1.0", &[]).expect("keep").as_deref(),
        Some("1.0.0")
    );
    assert_eq!(f.kept(), None, "nothing was replaced yet");
    f.store.settle("1.1.0").expect("1.1.0 starts");
    assert_eq!(f.kept().as_deref(), Some("1.0.0"));
    assert_eq!(
        f.store.keep("1.0.0", &[]).expect("keep"),
        None,
        "the same release again"
    );
    assert_eq!(f.kept().as_deref(), Some("1.0.0"));
    f.store.clear().expect("clear");
    assert_eq!(f.kept(), None);
    f.store.clear().expect("clearing twice is fine");
}

#[test]
fn an_appimage_is_kept_whole() {
    let root = tempfile::tempdir().expect("tempdir");
    let file = root.path().join("Omp Deck.AppImage");
    let image = |version: &str| {
        format!(
            "#!/bin/sh\n[ \"$1\" = --gateway ] || exit 1\n{}",
            &gateway(version, "")[10..]
        )
    };
    fs::write(&file, image("1.0.0")).expect("write");
    let kind = InstallKind::AppImage { file: file.clone() };
    let store = Store::under(&root.path().join("previous"), &kind).expect("store");
    let next = root.path().join("next");
    fs::write(&next, image("1.1.0")).expect("write");
    store.install(&next, "1.1.0", &[]).expect("update");
    assert_eq!(fs::read_to_string(&file).expect("read"), image("1.1.0"));
    let kept = store.kept().expect("kept");
    let applied = store.restore(&kept, &[], &|_, _| {}).expect("go back");
    assert_eq!(applied.executable, file);
    assert_eq!(fs::read_to_string(&file).expect("read"), image("1.0.0"));
}

#[test]
fn installations_do_not_share_a_kept_release_and_builds_that_never_update_have_none() {
    let base = Path::new("/nowhere/previous");
    let dir = |d: &str| {
        Store::under(base, &InstallKind::UserDir { dir: d.into() })
            .expect("store")
            .dir
    };
    assert_ne!(dir("/a/bin"), dir("/b/bin"));
    assert_eq!(dir("/a/bin"), dir("/a/bin"));
    assert!(Store::under(base, &InstallKind::Dev).is_none());
}
