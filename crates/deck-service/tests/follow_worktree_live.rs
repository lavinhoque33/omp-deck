//! Real omp, a scripted model, and a CLI-only gateway connection in a private HOME.

mod support;

use std::path::PathBuf;
use std::process::Command as ProcessCommand;
use std::sync::Arc;

use deck_core::config::SessionView;
use deck_service::controller::{Command, Delivery};
use deck_service::gateway::client::{GatewayClient, GatewayOptions, Link};
use deck_service::gateway::protocol::{
    Answer, Done, LaunchSpec, Mutation, Query, Role, SessionRole, Topic, TopicValue,
};
use deck_service::settings::Edit;
use serde_json::{Value, json};
use support::device::{GATEWAY, OMP_CONFIG, STEP, Sandbox, run, wait_for};
use support::fake_model::{self as fm, FakeModel, Reply};

const MARK: &str = "FOLLOW-WORKTREE-MARK";
const TOOL: &str = "ompdeck_follow_worktree";

#[test]
fn follow_worktree_persists_details_and_respects_the_live_toggle() {
    let Some(_omp_override) = support::test_omp_override() else {
        eprintln!("skipped: set OMPDECK_TEST_OMP to a binary that loads OmpDeck's extension");
        return;
    };
    let config = format!("{OMP_CONFIG}modelRoles:\n  default: {}\n", fm::MODEL);
    let sb = Sandbox::new("fw", &config);
    sb.report_failures();
    let primary = sb.proj();
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["commit", "-qm", "fixture", "--allow-empty"],
        &["worktree", "add", "-qb", "topic", "../linked"],
    ] {
        let output = ProcessCommand::new("git")
            .current_dir(&primary)
            .env("GIT_CONFIG_GLOBAL", sb.root.join("no-global-config"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args([
                "-c",
                "user.name=Deck Test",
                "-c",
                "user.email=test@example.invalid",
            ])
            .args(args)
            .output()
            .expect("run sandbox git");
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let linked = deck_core::platform::strip_verbatim(
        primary.with_file_name("linked").canonicalize().unwrap(),
    );
    let args = json!({"path": linked});
    let model = FakeModel::start(move |req| {
        if !fm::has_tools(req)
            || !fm::last_user_text(req).contains(MARK)
            || fm::after_last_user(req)
                .iter()
                .any(|m| fm::role(m) == "tool")
        {
            return Reply::text("Done.");
        }
        if fm::tool_names(req).contains(&TOOL) {
            Reply::tool_call(TOOL, &args)
        } else {
            Reply::text("Follow worktree tool unavailable.")
        }
    });
    std::fs::write(sb.agent().join("models.yml"), model.models_yml()).unwrap();

    let mut opts = GatewayOptions::new(sb.profile.clone(), Role::Cli, Arc::new(|| {}));
    opts.autostart = true;
    opts.gateway_exe = Some(PathBuf::from(GATEWAY));
    let cli = GatewayClient::start(opts);
    wait_for("CLI gateway link", STEP, || {
        matches!(cli.link(), Link::Up(_)).then_some(())
    });
    let set_tool = |enabled| {
        let Answer::Topic(value) = cli
            .query(Query::Topic(Topic::Settings))
            .wait(STEP)
            .unwrap()
            .unwrap()
        else {
            panic!("expected settings response");
        };
        let TopicValue::Settings(settings) = *value else {
            panic!("expected settings topic");
        };
        let mut edited = (*settings.config).clone();
        edited.agent_tools.follow_worktree = enabled;
        let Done::Settings(settings) = run(
            &cli,
            Mutation::Settings(Edit::between(settings.config, &edited)),
        )
        .unwrap() else {
            panic!("expected committed settings");
        };
        assert_eq!(settings.config.agent_tools.follow_worktree, enabled);
    };
    set_tool(true);
    let Done::Session(target, _) = run(
        &cli,
        Mutation::Launch(LaunchSpec {
            agent_child: false,
            mux_name: Some("omp-tools-follow".into()),
            cwd: primary,
            session_path: None,
            label: "Follow worktree live".into(),
            argv: vec!["omp".into(), format!("{MARK} Follow the worktree")],
            role: SessionRole::Session,
            copy_of: None,
            view: SessionView::Chat,
        }),
    )
    .unwrap() else {
        panic!("expected launched session");
    };
    let request = wait_for("scripted agent turn", STEP, || {
        model.find(0, |req| {
            fm::has_tools(req) && fm::last_user_text(req).contains(MARK)
        })
    });
    let tools = fm::tool_names(&request);
    assert!(tools.contains(&TOOL), "expected {TOOL} among {tools:?}");
    let (target, session) = wait_for("persisted idle session", STEP, || {
        let Answer::Topic(value) = cli
            .query(Query::Topic(Topic::Controllers))
            .wait(STEP)?
            .ok()?
        else {
            return None;
        };
        let TopicValue::Controllers(controllers) = *value else {
            return None;
        };
        let info = controllers
            .into_iter()
            .find(|info| info.target.key == target.key)?;
        if info.live_control && !info.busy && !info.activity.is_busy() {
            Some((
                info.target,
                info.session_path.filter(|path| path.is_file())?,
            ))
        } else {
            None
        }
    });
    let result_at = |index| {
        wait_for("saved follow_worktree result", STEP, || {
            std::fs::read_to_string(&session)
                .ok()?
                .lines()
                .filter_map(|line| serde_json::from_str::<Value>(line).ok())
                .filter(|entry| {
                    entry["message"]["role"] == "toolResult" && entry["message"]["toolName"] == TOOL
                })
                .map(|mut entry| entry["message"].take())
                .nth(index)
        })
    };
    let followed = result_at(0);
    assert_eq!(followed["isError"], false);
    assert_eq!(followed["details"]["follow"], json!(linked));

    set_tool(false);
    let done = run(
        &cli,
        Mutation::Submit {
            target,
            command: Command::Prompt {
                text: format!("{MARK} Try to follow the worktree again"),
            },
        },
    )
    .unwrap();
    assert!(matches!(done, Done::Submitted(record) if record.delivery == Delivery::Delivered));
    let refused = result_at(1);
    assert_eq!(refused["isError"], true);
    assert_eq!(
        refused["content"][0]["text"],
        "Following a worktree is turned off in OmpDeck's settings"
    );
    assert!(refused["details"].get("follow").is_none());
}
