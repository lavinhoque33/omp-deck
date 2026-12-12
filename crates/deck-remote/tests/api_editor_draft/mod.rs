use super::*;

pub(super) fn vectors() -> Value {
    serde_json::from_str(include_str!("../vectors/api-editor-draft.json")).unwrap()
}

pub(super) fn requests() -> [(&'static str, Request); 1] {
    [(
        "read the idle editor",
        Request {
            id: 701,
            seq: None,
            op: Op::EditorDraft { live: live() },
        },
    )]
}

#[test]
fn copying_a_private_draft_needs_control_and_never_enters_the_journal() {
    let [(_, mut req)] = requests();
    let fixture = vectors();
    let messages = &fixture["messages"];
    assert_eq!(fixture["features"], json!([FEATURE_EDITOR_DRAFT]));
    assert_eq!(json_text(&req), messages[0]["json"]);
    assert_eq!(req.op.allowed(Permissions::default()), Err(Class::Control));
    assert!(req.check_seq().is_ok());
    req.seq = Some(1);
    assert!(req.check_seq().is_err());
    let response = Reply {
        id: req.id,
        result: ReplyResult::Ok(Resp::EditorDraft {
            text: "Review this\n  and that".into(),
            images: 1,
        }),
    };
    assert_eq!(json_text(&response), messages[1]["json"]);
}
