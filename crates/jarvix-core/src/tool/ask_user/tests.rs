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
        assert!(error.contains("at least two"));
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
        assert!(validate(&questions, &[invalid]).is_err());
    }
}
