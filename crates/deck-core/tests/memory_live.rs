//! Real omp, sandboxed as in `cross_instance_live`. No network model or production store.
mod support;

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use deck_core::agents::AgentsScanner;
use deck_core::config::{MemoryConfig, MemoryPolicy, MemoryProfile};
use deck_core::ctl::{CtlCommand, LiveStatus};
use deck_core::omp::overlay;
use support::fake_model::{self as fm, Gate, Reply};
use support::{Live, TURN, wait_for};

#[test]
fn a_busy_child_blocks_parking_and_a_parked_child_resumes_its_history() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join(overlay::FILE_NAME);
    let memory = MemoryConfig {
        profile: MemoryProfile::Custom,
        custom: MemoryPolicy {
            agent_idle_secs: 1,
            max_idle_agents: 0,
            ..Default::default()
        },
        ..Default::default()
    };
    overlay::write(&file, false, true, &Default::default(), memory, false).unwrap();
    // The marker a trimming profile writes, with a quiet time short enough for a test.
    let layer = std::fs::read_to_string(&file).unwrap();
    assert!(layer.contains(overlay::RUNTIME_TRIM));
    let short: String = layer
        .lines()
        .map(|line| match line.starts_with(overlay::RUNTIME_TRIM) {
            true => format!("{}2\n", overlay::RUNTIME_TRIM),
            false => format!("{line}\n"),
        })
        .collect();
    std::fs::write(&file, short).unwrap();
    let log = dir.path().join("ctl.log");
    let gate = Gate::default();
    let hold = gate.clone();
    let Some(live) = Live::start_with_env(
        "mem",
        move |r| {
            if fm::last_user_text(r).contains("continue-after-park") {
                return Reply::text("continued-on-original-branch");
            }
            if fm::is_subagent(r) {
                return Reply::text(fm::TASK_RESULT).hold_at_start(&hold);
            }
            fm::task_script(r, Duration::ZERO).unwrap_or_else(|| Reply::text("OK"))
        },
        vec![
            (
                overlay::CONFIG_FILES_ENV.into(),
                file.to_string_lossy().into_owned(),
            ),
            ("OMPDECK_CTL_LOG".into(), log.to_string_lossy().into_owned()),
        ],
    ) else {
        return;
    };
    live.send(fm::TASK_MARK);
    let child = wait_for("active child at model gate", TURN, || {
        let snapshot = live.client().latest()?;
        snapshot
            .agents
            .iter()
            .find(|a| a.live && a.status == LiveStatus::Running && gate.arrivals() > 0)
            .cloned()
    });
    let root = live.session_file();
    let refusal = live.ctl(
        CtlCommand::ParkIdle {
            root: root.clone(),
            expires_at: (SystemTime::now().duration_since(UNIX_EPOCH).unwrap() + TURN).as_millis()
                as u64,
        },
        TURN,
    );
    assert_eq!(refusal.code.as_deref(), Some("park_refused"));
    gate.open();
    wait_for("child parked after its reply", TURN, || {
        live.client()
            .latest()?
            .agents
            .iter()
            .any(|a| a.id == child.id && !a.live && a.status == LiveStatus::Parked)
            .then_some(())
    });
    // Once the session has been quiet for the profile's time it is trimmed once, and not again
    // while nothing happens.
    let trims = || {
        std::fs::read_to_string(&log)
            .unwrap_or_default()
            .matches("runtime trimmed")
            .count()
    };
    wait_for("idle runtime trim", TURN, || (trims() == 1).then_some(()));
    std::thread::sleep(Duration::from_millis(3500));
    assert_eq!(trims(), 1, "one trim per quiet period");
    let scan = || AgentsScanner::new(root.clone()).scan(true);
    let before = scan();
    let row = before.agents.iter().find(|r| r.id == child.id).unwrap();
    assert!(row.tokens > 0 && row.requests > 0);
    let count = live.model.count();
    let reply = live.ctl(
        CtlCommand::Chat {
            root: root.clone(),
            id: child.id.clone(),
            text: "continue-after-park".into(),
        },
        TURN,
    );
    assert!(reply.ok, "{:?}", reply.error);
    let continued = wait_for("revived model request", TURN, || {
        live.model.find(count, |r| {
            // omp's auto-thinking judge also sees the new text, but not the conversation.
            fm::last_user_text(r).contains("continue-after-park")
                && fm::messages(r).iter().any(|m| fm::role(m) == "assistant")
        })
    });
    assert!(
        fm::messages(&continued)
            .iter()
            .any(|m| fm::role(m) == "assistant" && fm::text(m).contains(fm::TASK_RESULT))
    );
    wait_for("new reply on the same transcript", TURN, || {
        std::fs::read_to_string(&row.path)
            .ok()?
            .contains("continued-on-original-branch")
            .then_some(())
    });
    let after = scan();
    let resumed = after.agents.iter().find(|r| r.id == child.id).unwrap();
    assert_eq!(resumed.path, row.path);
    assert_eq!(resumed.requests, row.requests + 1);
    assert!(resumed.tokens > row.tokens && resumed.cost >= row.cost);
    // The revived turn is work again: the trimmed runtime still ran it, and is trimmed after it.
    wait_for("trim after the revived turn", TURN, || {
        (trims() > 1).then_some(())
    });
    // A running session follows a profile that stops trimming (Use omp settings: no marker).
    overlay::write(
        &file,
        false,
        true,
        &Default::default(),
        MemoryConfig::default(),
        false,
    )
    .unwrap();
    std::thread::sleep(Duration::from_millis(3000));
    let trimmed = trims();
    live.send("after-profile-change");
    wait_for("turn without a trimming profile", TURN, || {
        live.model.find(count, |r| {
            fm::last_user_text(r).contains("after-profile-change")
        })
    });
    wait_for("that turn ended", TURN, || live.main_idle().then_some(()));
    std::thread::sleep(Duration::from_millis(4000));
    assert_eq!(trims(), trimmed, "no marker, no trim");
}
