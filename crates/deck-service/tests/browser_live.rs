//! The live view of the agent's browser with a real omp (scripted model): the agent opens a page,
//! the user sees it, types and clicks in it, answers its question, picks from its list, and the
//! agent closes it. It holds omp to the internals the control extension uses for that.
//!
//! Skipped without omp. The page is opened in Chromium; also in omp's WebKit when
//! `PI_BROWSER_WEBKIT_PATH` names its host.

mod support;

use std::path::Path;
use std::time::Duration;

use deck_core::config::SessionView;
use deck_core::ctl::browser::{
    BrowserAct, BrowserButton, BrowserFrame, BrowserGo, BrowserMod, BrowserStep, MouseAction,
};
use deck_service::gateway::client::Link;
use deck_service::gateway::protocol::{
    BrowserView, Done, LaunchSpec, Mutation, SessionRole, Topic, TopicValue,
};
use serde_json::json;
use support::device::{OMP_CONFIG, Sandbox, run, wait_for};
use support::fake_model::{self as fm, FakeModel, Gate, Reply};

const STEP: Duration = Duration::from_secs(60);
/// Named once it is painted: Chromium drops input that comes earlier.
const PAGE: &str = r#"<!doctype html><title>Loading</title>
<script>requestAnimationFrame(() => requestAnimationFrame(() => document.title = 'Form'))</script>
<style>*{position:absolute;margin:0}</style>
<input id=name style="left:20px;top:20px;width:200px;height:30px">
<button style="left:20px;top:80px;width:200px;height:30px"
  onclick="document.title='Sent '+confirm('Send '+document.getElementById('name').value+'?')">
  Send</button>
<select style="left:20px;top:140px;width:200px;height:30px" onchange="document.title='Picked '+this.value">
  <option>Red<optgroup label=Cold><option disabled>Green<option>Blue</optgroup></select>"#;

fn click(x: f32, y: f32) -> BrowserAct {
    let step = |action, button| BrowserStep::Mouse {
        action,
        x,
        y,
        button,
        clicks: Some(1),
        mods: Vec::new(),
    };
    BrowserAct::Input {
        steps: vec![
            step(MouseAction::Move, None),
            step(MouseAction::Down, Some(BrowserButton::Left)),
            step(MouseAction::Up, Some(BrowserButton::Left)),
        ],
    }
}

fn key(key: &str, code: &str, vk: u32, text: Option<&str>, mods: &[BrowserMod]) -> BrowserStep {
    BrowserStep::Key {
        key: key.into(),
        code: Some(code.into()),
        vk: Some(vk),
        text: text.map(Into::into),
        mods: mods.into(),
    }
}

#[test]
fn the_user_works_in_the_page_the_agent_opened() {
    if !support::isolated_device_test("the_user_works_in_the_page_the_agent_opened") {
        return;
    }
    let _override = support::test_omp_override();
    let installed = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).any(|d| {
        d.join(format!("omp{}", std::env::consts::EXE_SUFFIX))
            .is_file()
    });
    if !installed {
        eprintln!("skipped: omp is not installed");
        return;
    }
    let mut engines = vec!["chromium"];
    if std::env::var_os("PI_BROWSER_WEBKIT_PATH").is_some() {
        engines.push("webkit");
    }
    support::build_host();
    let config = format!("{OMP_CONFIG}modelRoles:\n  default: {}\n", fm::MODEL);
    let sb = Sandbox::new("bl", &config);
    sb.report_failures();
    let html = sb.proj().join("form.html");
    std::fs::write(&html, PAGE).unwrap();
    let url = deck_url(&html);
    // Per engine: open the page, wait for the user, close it.
    let opened: Vec<Gate> = engines.iter().map(|_| Gate::default()).collect();
    let model = {
        let (opened, engines) = (opened.clone(), engines.clone());
        FakeModel::start(move |request| {
            if !fm::has_tools(request) {
                return Reply::text("Title");
            }
            let done = fm::after_last_user(request)
                .iter()
                .filter(|m| fm::role(m) == "tool")
                .count();
            let Some(engine) = engines.get(done / 2) else {
                return Reply::text("Done.");
            };
            let code = if done % 2 == 0 {
                format!(
                    "const tab = await browser.open({{ name: '{engine}', app: '{engine}', url: {url:?} }}); print(await tab.title());"
                )
            } else {
                // The question the user answered does not stand in the agent's way.
                format!(
                    "await browser.tab('{engine}').value('#name'); await browser.close({{ all: true }}); print('closed');"
                )
            };
            let call = Reply::tool_call("eval", &json!({"language": "js", "code": code}));
            if done % 2 == 0 {
                call
            } else {
                call.hold_at_start(&opened[done / 2])
            }
        })
    };
    std::fs::write(sb.agent().join("models.yml"), model.models_yml()).unwrap();
    let client = sb.client();
    wait_for("the gateway link", STEP, || {
        matches!(client.link(), Link::Up(_)).then_some(())
    });
    let done = run(
        &client,
        Mutation::Launch(LaunchSpec {
            agent_child: false,
            mux_name: Some("browser".into()),
            cwd: sb.proj(),
            session_path: None,
            label: "Browser".into(),
            argv: vec!["omp".into(), "--yolo".into(), "OPEN THE FORM".into()],
            role: SessionRole::Session,
            copy_of: None,
            view: SessionView::Chat,
        }),
    );
    let Ok(Done::Session(target, _)) = done else {
        panic!("{done:?}")
    };
    let session = target.key;
    let pages = || {
        let list = client.state().controllers.get()?;
        let info = list.iter().find(|c| c.target.key == session)?;
        Some(info.browser_pages.clone())
    };
    for (engine, close) in engines.iter().zip(&opened) {
        let page = wait_for(&format!("the page in {engine}"), STEP, || {
            // omp says why when it has no such browser here.
            if close.arrivals() > 0 && pages()?.is_empty() {
                let request = model.since(0).pop()?;
                let said = fm::text(fm::after_last_user(&request).last()?);
                assert!(said.contains("Opened tab"), "no page in {engine}: {said}");
            }
            pages()?.into_iter().find(|p| p.name == *engine)
        });
        assert!(page.live, "{page:?}");
        let topic = Topic::Browser {
            session: session.clone(),
            page: page.name.clone(),
        };
        client.subscribe(topic.clone());
        let view = || match client.state().topic(&topic)? {
            TopicValue::Browser(view) => Some(view),
            other => panic!("{other:?}"),
        };
        let shown = |what: &str, ok: &dyn Fn(&BrowserFrame) -> bool| {
            wait_for(&format!("{what} in {engine}"), STEP, || match view()? {
                BrowserView::Shown(frame) if ok(&frame) => Some(frame),
                _ => None,
            })
        };
        let act = |act| {
            client
                .browser(session.clone(), page.name.clone(), page.id, act)
                .wait(STEP)
                .expect("an answer")
                .unwrap_or_else(|e| panic!("{engine}: {e}"))
        };
        let first = shown("a picture", &|f| f.picture.is_some() && f.title == "Form");
        assert_eq!(first.id, page.id);
        assert!(first.width > 0. && first.height > 0., "{first:?}");

        act(click(100., 35.));
        act(BrowserAct::Input {
            steps: vec![
                key("H", "KeyH", 72, Some("H"), &[BrowserMod::Shift]),
                key("i", "KeyI", 73, Some("i"), &[]),
                BrowserStep::Text { text: " é".into() },
            ],
        });
        act(BrowserAct::Input {
            steps: vec![key("a", "KeyA", 65, None, &[BrowserMod::Ctrl])],
        });
        let copied = act(BrowserAct::Copy { cut: false });
        assert_eq!(copied.as_deref(), Some("Hi é"), "{engine}");

        // Its question keeps it from drawing until it is answered.
        act(click(100., 95.));
        let asked = shown("the question", &|f| f.dialog.is_some());
        let dialog = asked.dialog.unwrap();
        assert_eq!(
            (dialog.kind.as_str(), dialog.message.as_str()),
            ("confirm", "Send Hi é?")
        );
        act(BrowserAct::Answer {
            accept: true,
            text: None,
        });
        shown("the answer", &|f| {
            f.dialog.is_none() && f.title == "Sent true"
        });
        // WebKit draws an open list in the picture.
        if *engine == "chromium" {
            act(click(100., 155.));
            let list = shown("the list", &|f| f.list.is_some()).list.unwrap();
            assert_eq!((list.x, list.y, list.width), (20., 140., 200.));
            let lines: Vec<_> = (list.options.iter())
                .map(|o| (o.n, &*o.text, &*o.group, o.disabled, o.selected))
                .collect();
            assert_eq!(
                lines,
                [
                    (0, "Red", "", false, true),
                    (1, "Green", "Cold", true, false),
                    (2, "Blue", "Cold", false, false),
                ]
            );
            act(BrowserAct::Choose { n: 2 });
            shown("the pick", &|f| {
                f.list.is_none() && f.title == "Picked Blue"
            });
        }
        act(BrowserAct::Go {
            go: BrowserGo::Reload,
        });
        shown("the page again", &|f| f.title == "Form" && !f.loading);
        act(click(100., 95.));
        shown("the question again", &|f| f.dialog.is_some());
        act(BrowserAct::Answer {
            accept: false,
            text: None,
        });
        shown("the refusal", &|f| {
            f.dialog.is_none() && f.title == "Sent false"
        });

        close.open();
        wait_for(&format!("{engine} to close"), STEP, || {
            (view()? == BrowserView::Closed && !pages()?.iter().any(|p| p.name == *engine))
                .then_some(())
        });
        client.unsubscribe(&topic);
    }
}

fn deck_url(path: &Path) -> String {
    let path = path.to_string_lossy().replace('\\', "/");
    format!(
        "file://{}{path}",
        if path.starts_with('/') { "" } else { "/" }
    )
}
