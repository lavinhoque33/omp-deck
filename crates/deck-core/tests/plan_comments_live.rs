//! Comments on omp's plan review, sent the way the chat view sends them, against a real omp
//! (`OMPDECK_TEST_OMP=<omp>`, sandboxed; skipped without it).
#![cfg(unix)]

mod support;

use std::sync::{Arc, Mutex};

use deck_tsp::wire::{Comment, Event};
use serde_json::{Value, json};
use support::fake_model::{self as fm, Reply};
use support::{Live, TURN, nodes, wait_for};

const PLAN: &str = "# Ship it 🚀\n\nIntro with 🦉 and **bold words** here.\n\n\
                    ## First step\n\n- Read the *old* code\n- Write the new code\n\n\
                    ## Second step\n\nRun the tests.\n";

fn node(live: &Live, role: &str) -> Option<(String, Value)> {
    nodes(&live.peek())
        .into_iter()
        .find(|(_, _, p)| p["role"] == role)
        .map(|(id, _, p)| (id, p))
}

/// The main half of the review's split button: "Approve", or "Refine" once there is feedback.
fn main_button(live: &Live) -> Option<(String, String)> {
    nodes(&live.peek())
        .into_iter()
        .find(|(_, k, p)| k == "button" && p["variant"] == "primary")
        .and_then(|(id, _, p)| Some((id, p["text"].as_str()?.to_owned())))
}

#[test]
fn comments_on_a_plan_reach_the_model_when_it_is_refined() {
    let asked = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen = asked.clone();
    let Some(live) = Live::start(
        "plan",
        move |request| {
            if !fm::has_tools(request) {
                return Reply::text("Side request");
            }
            let user = fm::last_user_text(request).to_owned();
            let results = fm::after_last_user(request)
                .iter()
                .filter(|m| fm::role(m) == "tool")
                .count();
            seen.lock().expect("requests").push(user);
            if results == 0 {
                Reply::tool_call(
                    "write",
                    &json!({"path": "local://demo-plan.md", "content": PLAN}),
                )
            } else {
                Reply::text("Plan written.")
            }
        },
        |_| {},
        |_| None,
    ) else {
        return;
    };
    live.send("/plan");
    wait_for("plan mode", TURN, || {
        live.peek().to_string().contains("\"Plan\"").then_some(())
    });
    live.send("make a plan");
    wait_for("the plan", TURN, || {
        (live.peek().to_string().contains("Plan written.") && live.main_idle()).then_some(())
    });
    live.send("/plan-review");
    let (doc, props) = wait_for("the review", TURN, || node(&live, "omp.plan.doc"));
    let (sf, _) = live.composer().expect("the session surface");
    assert_eq!(props["comment"], true);
    assert_eq!(main_button(&live).expect("approve").1, "Approve");

    // The owl takes two UTF-16 units, so a byte or char offset would point elsewhere.
    let text = props["text"].as_str().expect("plan text").to_owned();
    let quote = "bold words** here";
    let at = text.find(quote).expect("quote");
    let at = text[..at].encode_utf16().count() as u32;
    let comment = |data| Event::Comment {
        sf: sf.clone(),
        id: doc.clone(),
        data,
    };
    live.events(&[comment(Comment::Quote {
        quote: quote.into(),
        at,
        note: "Which words?".into(),
    })]);
    let first = wait_for("the comment", TURN, || {
        let (_, p) = node(&live, "omp.plan.doc")?;
        p["comments"].as_array()?.first().cloned()
    });
    assert_eq!(first["quote"], quote);
    assert_eq!(first["at"], at);
    assert_eq!(first["note"], "Which words?");
    wait_for("Refine", TURN, || {
        (main_button(&live)?.1 == "Refine").then_some(())
    });

    let id = first["id"].as_str().expect("comment id").to_owned();
    live.events(&[comment(Comment::Note {
        comment: id.clone(),
        note: "Name the words.".into(),
    })]);
    wait_for("the edited note", TURN, || {
        let (_, p) = node(&live, "omp.plan.doc")?;
        (p["comments"][0]["note"] == "Name the words.").then_some(())
    });

    live.events(&[Event::Uncomment {
        sf: sf.clone(),
        id: doc.clone(),
        comment: id,
    }]);
    wait_for("no comment", TURN, || {
        let (_, p) = node(&live, "omp.plan.doc")?;
        p["comments"].as_array()?.is_empty().then_some(())
    });
    wait_for("Approve", TURN, || {
        (main_button(&live)?.1 == "Approve").then_some(())
    });

    live.events(&[comment(Comment::Quote {
        quote: "Run the tests.".into(),
        at: text[..text.find("Run the tests.").expect("tail")]
            .encode_utf16()
            .count() as u32,
        note: "Only the focused ones.".into(),
    })]);
    let refine = wait_for("Refine again", TURN, || {
        main_button(&live).filter(|(_, text)| text == "Refine")
    });
    asked.lock().expect("requests").clear();
    let action = |id: String, act: &str| Event::Action {
        sf: sf.clone(),
        id,
        act: act.into(),
        value: None,
        mods: None,
    };
    live.events(&[action(refine.0, "refine")]);
    wait_for("the refinement request", TURN, || {
        asked
            .lock()
            .expect("requests")
            .iter()
            .any(|text| text.contains("Run the tests.") && text.contains("Only the focused ones."))
            .then_some(())
    });

    // Each approval option is a choice of a `menu` node, sent as an action with the choice's id.
    wait_for("the refined plan", TURN, || {
        (node(&live, "omp.plan.doc").is_none() && live.main_idle()).then_some(())
    });
    live.send("/plan-review");
    let (menu, props) = wait_for("the second review", TURN, || {
        nodes(&live.peek())
            .into_iter()
            .find(|(_, k, p)| k == "menu" && p["title"] == "Approve options")
            .map(|(id, _, p)| (id, p))
    });
    assert!(
        props["items"]
            .as_array()
            .is_some_and(|items| items.iter().any(|item| item["id"] == "keep")),
        "{props}"
    );
    live.events(&[action(menu, "keep")]);
    wait_for("plan mode to end", TURN, || {
        let doc = live.peek().to_string();
        (!doc.contains("omp.plan.doc") && !doc.contains("\"Plan\"")).then_some(())
    });
}
