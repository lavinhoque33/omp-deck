//! Shared harness of the live gateway tests; each test binary uses part of it.
#![allow(dead_code)]

pub mod device;
pub mod fake_model;
pub mod strays;

/// Make a selected real binary visible to fixture admission and gateway Omp::detect.
pub fn test_omp_override() -> Option<tempfile::TempDir> {
    let binary = std::env::var_os("OMPDECK_TEST_OMP")?;
    let binary = std::fs::canonicalize(binary).expect("OMPDECK_TEST_OMP must name a real binary");
    assert!(binary.is_file(), "OMPDECK_TEST_OMP must name a file");
    let dir = tempfile::tempdir().expect("omp override directory");
    let target = dir
        .path()
        .join(if cfg!(windows) { "omp.exe" } else { "omp" });
    #[cfg(unix)]
    std::os::unix::fs::symlink(&binary, &target).expect("link selected omp");
    #[cfg(windows)]
    std::fs::copy(&binary, &target).expect("copy selected omp");
    let mut paths = vec![dir.path().to_path_buf()];
    paths.extend(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    ));
    // SAFETY: each fixture's sole test calls this before creating any threads.
    unsafe {
        std::env::set_var("PATH", std::env::join_paths(paths).expect("override PATH"));
    }
    Some(dir)
}

/// Rebuild before Sandbox replaces HOME (rustup needs the project toolchain).
/// Sandbox publishes the adjacent binary to the host client.
pub fn build_host() {
    let status = std::process::Command::new(env!("CARGO"))
        .args(["build", "-p", "deck-host", "--bin", "omp-deck-host"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .status()
        .expect("run cargo build");
    assert!(status.success(), "cargo build -p deck-host");
    let exe = format!("omp-deck-host{}", std::env::consts::EXE_SUFFIX);
    assert!(
        std::path::Path::new(device::GATEWAY)
            .with_file_name(exe)
            .is_file()
    );
}

/// The gateway fixtures configure HOME/XDG in their own process before starting workers.
pub fn isolated_device_test(name: &str) -> bool {
    const CASE: &str = "OMP_DECK_DEVICE_TEST_CASE";
    if std::env::var(CASE).as_deref() == Ok(name) {
        return true;
    }
    let status = std::process::Command::new(std::env::current_exe().expect("test binary"))
        .args(["--exact", name, "--nocapture"])
        .env(CASE, name)
        .status()
        .expect("run isolated case");
    assert!(status.success(), "{name} failed: {status}");
    false
}
