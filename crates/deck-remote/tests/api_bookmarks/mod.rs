//! Bookmarks (omp session pins) against `tests/vectors/api-bookmarks.json`, which the PWA tests
//! read too: the desired-state `set_bookmark` request and the `bookmarked` flags on the
//! `sessions`, `inventory` and `live` feeds, all behind [`FEATURE_BOOKMARKS`]. `bookmarked: false`
//! is omitted, so every earlier vector file encodes unchanged.

use super::*;

pub(super) const PATH: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/vectors/api-bookmarks.json"
);
const FEATURES: [&str; 2] = [FEATURE_S4, FEATURE_BOOKMARKS];
const AT: u64 = 1_761_000_000_000;

pub(super) fn requests() -> [(&'static str, Request); 2] {
    let request = |id, bookmarked| Request {
        id,
        seq: Some(id),
        op: Op::SetBookmark {
            session: SESSION.into(),
            bookmarked,
        },
    };
    [
        ("bookmark a session", request(601, true)),
        ("remove a bookmark", request(602, false)),
    ]
}

fn message<T>(kind: &str, case: &str, value: &T) -> Value
where
    T: serde::Serialize + serde::de::DeserializeOwned + PartialEq + std::fmt::Debug,
{
    let text = json_text(value);
    let decoded: T = serde_json::from_str(&text).unwrap();
    assert_eq!(&decoded, value, "{case}");
    assert_eq!(json_text(&decoded), text, "{case}");
    json!({"type": kind, "case": case, "json": text})
}

fn summary(id: &str, title: &str, modified_unix_ms: u64, bookmarked: bool) -> SessionSummary {
    SessionSummary {
        id: id.into(),
        title: Some(title.into()),
        first_prompt: None,
        modified_unix_ms,
        stub: false,
        bookmarked,
    }
}

fn inventory(id: &str, bookmarked: bool) -> InventoryView {
    InventoryView {
        id: id.into(),
        project: PROJECT.into(),
        display: "~/src/app".into(),
        title: Some("Fix the parser".into()),
        first_prompt: None,
        stub: false,
        created_unix_ms: Some(AT - 60_000),
        modified_unix_ms: AT,
        jsonl_bytes: 4096,
        artifact_bytes: 0,
        artifact_files: 0,
        subagents: 0,
        parent: None,
        cwd_exists: true,
        running: false,
        stats: None,
        bookmarked,
    }
}

fn events() -> Vec<(&'static str, Event)> {
    vec![
        (
            "sessions with the bookmarked one first",
            Event::Feed {
                feed: Feed::Sessions {
                    project: PROJECT.into(),
                    limit: 2,
                },
                value: FeedValue::Sessions {
                    project: PROJECT.into(),
                    total: 5,
                    sessions: vec![
                        summary(SESSION, "Fix the parser", AT - 86_400_000, true),
                        summary("01HZX3J6V0Q9", "Newest", AT, false),
                    ],
                    truncated: false,
                },
            },
        ),
        (
            "inventory with a bookmarked session",
            Event::Feed {
                feed: Feed::Inventory {
                    project: None,
                    limit: 2,
                },
                value: FeedValue::Inventory {
                    project: None,
                    total: 2,
                    entries: vec![inventory(SESSION, true), inventory("01HZX3J6V0Q9", false)],
                    truncated: false,
                },
            },
        ),
        (
            "live with a bookmarked session",
            Event::Feed {
                feed: Feed::Live {},
                value: FeedValue::Live {
                    sessions: vec![LiveSession {
                        live: live(),
                        kind: LiveKind::Session,
                        label: "Fix the parser".into(),
                        title: Some("Fix the parser".into()),
                        session: Some(SESSION.into()),
                        project: Some(PROJECT.into()),
                        display: "~/src/app".into(),
                        activity: Activity::Idle,
                        status: Status::Idle {},
                        exit_code: None,
                        busy: false,
                        model: None,
                        pending_switch: None,
                        live_control: true,
                        desktop_controlled: false,
                        views: 0,
                        requests: vec![],
                        pending_ui: vec![],
                        progress: None,
                        bookmarked: true,
                    }],
                    truncated: false,
                },
            },
        ),
    ]
}

#[test]
fn bookmarks_vectors_match() {
    let mut welcome = welcomes().pop().unwrap().1;
    welcome.features = FEATURES.map(str::to_owned).into();
    let mut messages = vec![message("welcome", "welcome with bookmarks", &welcome)];
    messages.extend(requests().map(|(case, request)| {
        let vector = message("request", case, &request);
        assert_eq!(
            Request::parse(vector["json"].as_str().unwrap().as_bytes()).unwrap(),
            request
        );
        vector
    }));
    messages.extend(
        events()
            .iter()
            .map(|(case, event)| message("event", case, event)),
    );
    let text = serde_json::to_string_pretty(&json!({
        "description": "Bookmarks (omp session pins), behind the `bookmarks` feature: set_bookmark (explicit desired state, never a toggle) and the `bookmarked` flags on sessions, inventory and live entries (omitted when false; a sessions page holds the bookmarked sessions first). Earlier vectors remain unchanged. Generated by tests/api_bookmarks/mod.rs.",
        "protocol": PROTOCOL,
        "features": FEATURES,
        "messages": messages,
    }))
    .unwrap()
        + "\n";
    if std::env::var_os("OMPDECK_WRITE_VECTORS").is_some() {
        std::fs::write(PATH, &text).unwrap();
    }
    assert_eq!(
        std::fs::read_to_string(PATH).expect("api-bookmarks.json (OMPDECK_WRITE_VECTORS=1)"),
        text
    );
}

#[test]
fn setting_a_bookmark_needs_control_and_a_sequence() {
    for (_, mut request) in requests() {
        let permissions = |control| Permissions {
            control,
            manage: false,
        };
        assert_eq!(request.op.allowed(permissions(false)), Err(Class::Control));
        assert_eq!(request.op.allowed(permissions(true)), Ok(()));
        assert!(request.check_seq().is_ok());
        request.seq = None;
        assert!(request.check_seq().is_err());
    }
}
