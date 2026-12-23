//! A real omp (`OMPDECK_TEST_OMP`, else skipped): a model's own compaction point and context window
//! are saved through a headless omp, a running session follows both without a restart, and
//! `models.yml` keeps everything else it holds.

mod support;

use std::time::Duration;

use deck_core::ctl::CtlCommand;
use deck_core::omp::{LimitSaved, ModelLimits};
use support::Live;
use support::fake_model::Reply;

fn saved(result: Result<LimitSaved, deck_core::omp::OmpError>) -> ModelLimits {
    match result.expect("saved") {
        LimitSaved::Saved { limits, .. } => limits,
        LimitSaved::Confirm(warning) => panic!("asked: {warning}"),
    }
}

#[test]
fn a_running_session_follows_saved_limits_and_models_yml_keeps_its_comments() {
    let Some(live) = Live::start(
        "limits",
        |_| Reply::text("fine"),
        |live| {
            let file = live.agent.join("models.yml");
            let text = std::fs::read_to_string(&file).unwrap();
            std::fs::write(&file, format!("# my providers\n{text}")).unwrap();
        },
        |_| None,
    ) else {
        eprintln!("skipped: OMPDECK_TEST_OMP is not set");
        return;
    };
    let file = live.agent.join("models.yml");
    let before = std::fs::read_to_string(&file).unwrap();
    let backups = live.root.join("backups");
    live.send("hello");
    let limits = |what: &str, want: (u64, Option<u64>)| {
        let mut seen = None;
        let end = std::time::Instant::now() + Duration::from_secs(20);
        while seen != Some(want) {
            assert!(
                std::time::Instant::now() < end,
                "{what}: {want:?}, session has {seen:?}"
            );
            std::thread::sleep(Duration::from_millis(100));
            seen = live.client().latest().and_then(|s| {
                let c = s.context.as_ref()?;
                Some((c.context_window, c.threshold_tokens))
            });
        }
    };
    limits("the window of models.yml", (200_000, Some(170_000)));

    // The exact trigger the picker sends for a typed `120k`.
    let l = saved(
        live.omp
            .set_model_compaction("fake", "fake-1", "f120000", false),
    );
    assert_eq!((l.tokens, l.own.as_deref()), (Some(120_000), Some("f120k")));
    let refresh = || {
        let reply = live.ctl(CtlCommand::RefreshLimits, Duration::from_secs(30));
        assert!(reply.ok, "{reply:?}");
    };
    refresh();
    limits("the compaction point", (200_000, Some(120_000)));
    let l = saved(live.omp.set_model_compaction("fake", "fake-1", "", false));
    assert_eq!(l.own, None);
    refresh();
    limits("omp's own point again", (200_000, l.tokens));

    let l = saved(
        live.omp
            .set_model_window("fake", "fake-1", Some(100_000), &backups),
    );
    assert_eq!((l.window, l.own_window), (Some(100_000), Some(100_000)));
    refresh();
    limits("the new window", (100_000, l.tokens));
    let edited = std::fs::read_to_string(&file).unwrap();
    assert!(edited.starts_with(&before), "{edited}");
    let l = saved(live.omp.set_model_window("fake", "fake-1", None, &backups));
    refresh();
    limits("the window from before", (200_000, l.tokens));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), before);
    assert_eq!(std::fs::read_dir(&backups).unwrap().count(), 2);

    // The session itself records nothing about any of it.
    let changes = |e: &serde_json::Value| e["type"] == "model_change";
    assert!(live.entries().iter().filter(|e| changes(e)).count() <= 1);
}
