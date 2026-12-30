use super::ask_user::AskDraft;
use jarvix_transport::ask_user::Answer;

#[test]
fn single_select_custom_and_preset_stay_mutually_exclusive() {
    let mut draft = AskDraft::new(vec![false]);
    assert!(!draft.can_submit());

    draft.set_custom(0, "   ".into());
    assert!(!draft.can_submit());

    draft.set_custom(0, "  custom reply  ".into());
    assert!(draft.can_submit());
    assert_eq!(
        draft.build_answers(),
        vec![Answer {
            selected: vec![],
            custom: Some("custom reply".into()),
        }]
    );

    draft.toggle_single(0, "Option A");
    assert!(draft.can_submit());
    assert_eq!(draft.customs[0], "");
    assert_eq!(
        draft.build_answers(),
        vec![Answer {
            selected: vec!["Option A".into()],
            custom: None,
        }]
    );

    draft.set_custom(0, "override with other".into());
    assert!(draft.selected[0].is_empty());
    assert!(draft.can_submit());
    assert_eq!(
        draft.build_answers(),
        vec![Answer {
            selected: vec![],
            custom: Some("override with other".into()),
        }]
    );
}

#[test]
fn multi_select_allows_combining_options_and_custom_text() {
    let mut draft = AskDraft::new(vec![true, false]);
    draft.toggle_multi(0, "A");
    draft.set_custom(0, "extra".into());
    assert!(!draft.can_submit());

    draft.set_custom(1, "only other".into());
    assert!(draft.can_submit());
    assert_eq!(
        draft.build_answers(),
        vec![
            Answer {
                selected: vec!["A".into()],
                custom: Some("extra".into()),
            },
            Answer {
                selected: vec![],
                custom: Some("only other".into()),
            },
        ]
    );
}

#[test]
fn changing_and_clearing_answers_preserves_other_selections() {
    let mut draft = AskDraft::new(vec![false, true]);
    draft.toggle_single(0, "A");
    draft.toggle_single(0, "B");
    assert_eq!(draft.selected[0], ["B"]);
    draft.set_multi(1, "one", true);
    draft.set_multi(1, "two", true);
    draft.set_multi(1, "one", true);
    assert_eq!(draft.selected[1], ["one", "two"]);
    draft.toggle_multi(1, "one");
    assert_eq!(draft.selected[1], ["two"]);
    draft.toggle_multi(1, "three");
    assert_eq!(draft.selected[1], ["two", "three"]);
    assert!(draft.can_submit());
    draft.toggle_single(0, "B");
    assert!(draft.selected[0].is_empty());
    assert!(!draft.can_submit());
}
