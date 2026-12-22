//! A real omp (`OMPDECK_TEST_OMP`, else skipped) under OmpDeck's session settings overlay: turning
//! "Honor configured subagent effort" on reaches a running session, whose next subagent then
//! thinks at its own level although the parent's is lower (`task.capEffortAtParent`, omp ≥ 19.8.7).

mod support;

use std::time::Duration;

use deck_core::omp::overlay;
use serde_json::json;
use support::fake_model::{self as fm, Reply};
use support::{Live, TURN, wait_for};

#[test]
fn a_running_session_lets_its_next_subagent_think_harder_than_the_parent() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join(overlay::FILE_NAME);
    let honor_effort = |on| {
        overlay::write(
            &file,
            false,
            on,
            &Default::default(),
            Default::default(),
            false,
        )
        .unwrap();
    };
    honor_effort(false);
    let Some(live) = Live::launch(
        "effort",
        |r| {
            if fm::is_subagent(r) || !fm::has_tools(r) {
                return Reply::text("done");
            }
            if fm::after_last_user(r).iter().any(|m| fm::role(m) == "tool") {
                return Reply::text("finished");
            }
            Reply::tool_call(
                "task",
                &json!({
                    "name": "Solo",
                    "agent": "solo",
                    "task": "Reply done.",
                    "solutionSpace": "one fix: reply, nothing to research",
                }),
            )
        },
        |live| {
            let models = live.model.models_yml()
                + "        reasoning: true\n        thinking:\n          mode: effort\n          \
                   efforts: [low, medium, high, xhigh]\n";
            std::fs::write(live.agent.join("models.yml"), models).unwrap();
            let config = live.agent.join("config.yml");
            let text = std::fs::read_to_string(&config).unwrap();
            std::fs::write(&config, text + "defaultThinkingLevel: medium\n").unwrap();
            std::fs::create_dir_all(live.agent.join("agents")).unwrap();
            std::fs::write(
                live.agent.join("agents/solo.md"),
                "---\nname: solo\ndescription: Effort fixture\nmodel: fake/fake-1:xhigh\n\
                 blocking: true\n---\nReply done.\n",
            )
            .unwrap();
        },
        |_| None,
        None,
        false,
        vec![(
            overlay::CONFIG_FILES_ENV.into(),
            overlay::config_files(&file)
                .unwrap()
                .to_string_lossy()
                .into_owned(),
        )],
    ) else {
        eprintln!("skipped: OMPDECK_TEST_OMP is not set");
        return;
    };

    honor_effort(true);
    // omp polls its settings files every 500 ms.
    std::thread::sleep(Duration::from_secs(2));
    live.send("start the subagent");
    let child = wait_for("the subagent's request", TURN, || {
        live.model.find(0, fm::is_subagent)
    });
    let parent = live
        .model
        .find(0, |r| fm::has_tools(r) && !fm::is_subagent(r))
        .expect("the parent's request");
    assert_eq!(parent["reasoning_effort"], "medium");
    assert_eq!(child["reasoning_effort"], "xhigh");
}
