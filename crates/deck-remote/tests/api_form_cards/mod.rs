use super::*;

pub(super) const PATH: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/vectors/api-form-cards.json"
);
const FEATURES: [&str; 3] = [FEATURE_S4, FEATURE_FORM, FEATURE_FORM_CARDS];

pub(super) fn requests() -> Vec<(&'static str, Request)> {
    let answer = |id, request: &str, value| Request {
        id,
        seq: Some(id),
        op: Op::AnswerUi {
            live: live(),
            request: request.into(),
            value,
        },
    };
    vec![
        (
            "answer yes, no, and skip in deck order",
            answer(
                401,
                "u-21",
                UiAnswer::Form {
                    fields: vec![],
                    cards: vec![Some(true), Some(false), None],
                },
            ),
        ),
        ("decline a form", answer(402, "u-22", UiAnswer::Decline {})),
    ]
}

fn live_event() -> Event {
    let card = |name: &str, question: &str, blocks, yes: &str, no: &str| UiFormCardView {
        name: name.into(),
        question: question.into(),
        blocks,
        yes: yes.into(),
        no: no.into(),
    };
    let cards = vec![
        card(
            "index",
            "Index the project?",
            vec![UiFormBlock::Text {
                spans: vec![UiSpan {
                    text: "Include documentation in the index.".into(),
                    style: Some(SpanStyle::Em),
                }],
                heading: false,
            }],
            "Index",
            "Ignore",
        ),
        card(
            "preview",
            "Keep the preview?",
            vec![UiFormBlock::Pre {
                text: "graph LR\nA --> B".into(),
            }],
            "Keep",
            "Remove",
        ),
        card(
            "upload",
            "Upload the result?",
            vec![],
            "Upload",
            "Keep local",
        ),
    ];
    form::live_event(vec![
        UiRequestView {
            title: "Release options".into(),
            form: Some(UiFormView {
                sections: vec![],
                fields: vec![],
                cards,
            }),
            ..s4::ui("u-21", UiKind::Form)
        },
        UiRequestView {
            title: "Provide contact details?".into(),
            form: Some(UiFormView {
                sections: vec![],
                fields: vec![UiFormFieldView::Text {
                    name: "email".into(),
                    question: "Email address".into(),
                    label: vec![],
                    input_type: "email".into(),
                    multiline: false,
                    value: String::new(),
                    placeholder: String::new(),
                    required: true,
                    min: None,
                    max: None,
                    pattern: None,
                    min_length: None,
                    max_length: None,
                    rows: 1,
                }],
                cards: vec![],
            }),
            declinable: true,
            ..s4::ui("u-22", UiKind::Form)
        },
    ])
}

const REJECTED: [(&str, u64, &str, &str); 4] = [
    (
        "string verdict",
        411,
        "bad_request",
        r#"{"type":"form","fields":[],"cards":[true,"no",null]}"#,
    ),
    (
        "null card list",
        412,
        "bad_request",
        r#"{"type":"form","fields":[],"cards":null}"#,
    ),
    (
        "card answer without fields",
        413,
        "bad_request",
        r#"{"type":"form","cards":[false]}"#,
    ),
    (
        "unknown decline tag",
        414,
        "unsupported",
        r#"{"type":"declined"}"#,
    ),
];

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

fn build() -> Value {
    let mut welcome = welcomes().pop().unwrap().1;
    welcome.features = FEATURES.map(str::to_owned).into();
    let messages = [
        message("welcome", "welcome with form_cards", &welcome),
        message("event", "live deck and declinable form", &live_event()),
    ]
    .into_iter()
    .chain(requests().into_iter().map(|(case, value)| {
        let vector = message("request", case, &value);
        let text = vector["json"].as_str().unwrap();
        assert_eq!(Request::parse(text.as_bytes()).unwrap(), value, "{case}");
        value.check_seq().unwrap();
        value.op.check().unwrap();
        vector
    }))
    .collect::<Vec<_>>();
    let rejected = REJECTED.map(|(case, id, error, answer)| {
        let text = format!(r#"{{"id":{id},"seq":{id},"op":{{"op":"answer_ui","live":{{"key":"k","generation":1}},"request":"u-21","value":{answer}}}}}"#);
        let got = Request::parse(text.as_bytes()).unwrap_err();
        assert_eq!(request_error_name(&got), error, "{case}");
        assert_eq!(request_error_id(&got), Some(id), "{case}");
        json!({"case": case, "id": id, "json": text, "error": error})
    });
    json!({
        "description": "Additive yes/no form cards and refusal of declinable forms. Earlier vectors remain unchanged. Generated by tests/api_form_cards/mod.rs.",
        "protocol": PROTOCOL,
        "features": FEATURES,
        "messages": messages,
        "rejected_requests": rejected,
    })
}

#[test]
fn form_cards_vectors_match() {
    let text = serde_json::to_string_pretty(&build()).unwrap() + "\n";
    if std::env::var_os("OMPDECK_WRITE_VECTORS").is_some() {
        std::fs::write(PATH, &text).unwrap();
    }
    assert_eq!(
        std::fs::read_to_string(PATH).expect("api-form-cards.json (OMPDECK_WRITE_VECTORS=1)"),
        text
    );
}
