use super::*;
#[test]
fn parses_prompt_and_resume_cli_arguments() {
    let interactive = Args::try_parse_from(["jarvix"]).unwrap();
    assert!(interactive.command.is_none());
    assert!(interactive.prompt.is_none());
    assert!(interactive.model.is_none());
    for prompt in [interactive.prompt, Some("  ".into())] {
        assert!(matches!(
            crate::prompt_session(prompt),
            (crate::SessionStart::New, None)
        ));
    }

    let single = Args::try_parse_from(["jarvix", "--model", "m", "hello"]).unwrap();
    assert!(single.command.is_none());
    assert_eq!(single.model.as_deref(), Some("m"));
    assert_eq!(single.prompt.as_deref(), Some("hello"));
    assert!(
        matches!(crate::prompt_session(single.prompt), (crate::SessionStart::OneShot, Some(text)) if text == "hello")
    );

    let resume_latest = Args::try_parse_from(["jarvix", "resume"]).unwrap();
    assert!(matches!(
        resume_latest.command,
        Some(Command::Resume { session_id: None })
    ));

    let resume_id = Args::try_parse_from(["jarvix", "--model", "m", "resume", "abc123"]).unwrap();
    assert_eq!(resume_id.model.as_deref(), Some("m"));
    assert!(matches!(
        resume_id.command,
        Some(Command::Resume {
            session_id: Some(ref id),
        }) if id == "abc123"
    ));

    let resume_after =
        Args::try_parse_from(["jarvix", "resume", "abc123", "--model", "m2"]).unwrap();
    assert_eq!(resume_after.model.as_deref(), Some("m2"));
    assert!(matches!(
        resume_after.command,
        Some(Command::Resume {
            session_id: Some(ref id),
        }) if id == "abc123"
    ));

    let literal = Args::try_parse_from(["jarvix", "--", "resume"]).unwrap();
    assert!(literal.command.is_none());
    assert_eq!(literal.prompt.as_deref(), Some("resume"));

    assert_eq!(crate::rounded_retry_secs(Duration::from_millis(499)), 1);
    assert_eq!(crate::rounded_retry_secs(Duration::from_millis(1_499)), 1);
    assert_eq!(crate::rounded_retry_secs(Duration::from_millis(1_500)), 2);
    assert_eq!(crate::rounded_retry_secs(Duration::from_millis(2_500)), 3);
}
