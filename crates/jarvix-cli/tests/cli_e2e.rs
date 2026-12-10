use std::process::Command;

#[test]
fn non_tty_interactive_and_blank_prompt_exit_nonzero_with_guidance() {
    let bin = env!("CARGO_BIN_EXE_jarvix");

    for args in [vec![], vec!["   "]] {
        let output = Command::new(bin)
            .args(&args)
            .output()
            .expect("failed to execute jarvix binary");
        assert!(
            !output.status.success(),
            "expected non-TTY interactive invocation {args:?} to fail",
        );
        assert!(
            output.stdout.is_empty(),
            "expected empty stdout, got: {:?}",
            String::from_utf8_lossy(&output.stdout),
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("interactive chat requires a terminal"),
            "unexpected stderr for {args:?}: {stderr:?}",
        );
    }
}

#[test]
fn missing_api_key_reports_clean_error_and_nonzero_exit() {
    let bin = env!("CARGO_BIN_EXE_jarvix");
    let output = Command::new(bin)
        .env_remove("OPENAI_API_KEY")
        .args(["--model", "openai::gpt-4o-mini", "hello"])
        .output()
        .expect("failed to execute jarvix binary");

    assert!(!output.status.success());
    assert!(
        output.stdout.is_empty(),
        "expected empty stdout on provider config error, got: {:?}",
        String::from_utf8_lossy(&output.stdout),
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("could not resolve model provider configuration"),
        "expected sanitized provider error on stderr, got: {stderr:?}",
    );
}
