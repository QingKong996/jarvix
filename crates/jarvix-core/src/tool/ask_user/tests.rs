use super::*;

#[test]
fn schema_and_validation_require_questions_and_preset_choices() {
    let tool = AskUser::default();
    let schema = tool.definition().parameters;
    let list = &schema["properties"]["questions"];
    assert_eq!(list["minItems"], 1);
    assert_eq!(list["items"]["properties"]["options"]["minItems"], 2);
    assert!(!tool.supports_parallel(&json!({})));
    assert!(
        questions(json!({"questions": []}))
            .unwrap_err()
            .contains("at least one")
    );
    for options in [json!([]), json!([{"label":"One"}])] {
        let error = questions(json!({"questions":[{"question":"Which?", "options": options}]}))
            .unwrap_err();
        assert!(error.starts_with("Question 1 requires at least two"));
    }
    for labels in [["", "Two"], ["One", "One"], ["One", "Other"]] {
        assert!(questions(json!({"questions":[{"question":"Which?", "options": labels.map(|label| json!({"label":label}))}]})).is_err());
    }
}

#[test]
fn answers_require_known_distinct_choices_and_respect_selection_mode() {
    let mut questions = questions(json!({"questions": [{
        "question": "Which?", "options": [{"label":"A"},{"label":"B"}]
    }]}))
    .unwrap();
    let answer = |labels: &[&str], custom: Option<&str>| Answer {
        selected: labels.iter().map(|s| s.to_string()).collect(),
        custom: custom.map(str::to_owned),
    };
    assert!(!questions[0].multi_select);
    assert!(validate(&questions, &[answer(&["A"], None)]).is_ok());
    assert!(validate(&questions, &[answer(&[], Some("custom"))]).is_ok());
    assert!(validate(&questions, &[answer(&["A", "B"], None)]).is_err());
    assert!(validate(&questions, &[answer(&["A"], Some("extra"))]).is_err());
    questions[0].multi_select = true;
    assert!(validate(&questions, &[answer(&["A", "B"], Some("extra"))]).is_ok());
    assert!(validate(&questions, &[]).is_err());
    for invalid in [
        answer(&[], None),
        answer(&["A", "A"], None),
        answer(&["C"], None),
        answer(&[], Some("   ")),
    ] {
        assert!(
            validate(&questions, &[invalid])
                .unwrap_err()
                .ends_with("question 1")
        );
    }
}

#[tokio::test]
async fn a_prompt_accepts_one_matching_reply_and_is_cleared_on_drop_or_cancellation() {
    let tool = AskUser::default();
    let (broadcast, mut events) = tokio::sync::broadcast::channel(8);
    let context = ToolContext::new(
        TurnId(9),
        "call".into(),
        Default::default(),
        crate::EventSender {
            broadcast,
            observer: None,
        },
    );
    let ask = || {
        Box::pin(tool.ask(
            json!({"questions": [{
                "question": "Which?", "options": [{"label":"A"},{"label":"B"}]
            }]}),
            &context,
        ))
    };
    let mut first = ask();
    assert!(futures_util::poll!(&mut first).is_pending());
    let prompt = tool.pending().unwrap();
    assert_eq!(prompt.request_id, 1);
    assert_eq!(
        events.try_recv().unwrap().kind,
        TurnEventKind::AskUserChanged(Some(prompt.clone()))
    );
    assert!(tool.respond(2, None).is_err());
    assert!(tool.respond(1, Some(vec![])).is_err());
    assert_eq!(tool.pending(), Some(prompt));
    tool.respond(1, None).unwrap();
    assert!(tool.pending().is_none());
    assert!(tool.respond(1, None).is_err());
    assert!(first.await.unwrap().cancelled);
    assert_eq!(
        events.try_recv().unwrap().kind,
        TurnEventKind::AskUserChanged(None)
    );

    let mut second = ask();
    assert!(futures_util::poll!(&mut second).is_pending());
    assert_eq!(tool.pending().unwrap().request_id, 2);
    drop(second);
    assert!(tool.pending().is_none());
    let mut third = ask();
    assert!(futures_util::poll!(&mut third).is_pending());
    context.cancellation().cancel();
    assert!(tool.pending().is_none());
    assert!(tool.respond(3, None).is_err());
}
