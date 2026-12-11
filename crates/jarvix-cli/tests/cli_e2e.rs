use std::{fs, process::Command};

use serde_json::json;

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

#[test]
fn resume_loads_workspace_and_prefix_sessions_and_reports_missing_errors() {
    let bin = env!("CARGO_BIN_EXE_jarvix");
    let home = tempfile::tempdir().unwrap();
    let ws_current = tempfile::tempdir().unwrap();
    let ws_other = tempfile::tempdir().unwrap();

    let empty = Command::new(bin)
        .current_dir(ws_current.path())
        .env("JARVIX_HOME", home.path())
        .arg("resume")
        .output()
        .expect("failed to execute jarvix resume");
    assert!(!empty.status.success());
    assert!(empty.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&empty.stderr);
    assert!(
        stderr.contains("no sessions found for this workspace"),
        "unexpected stderr: {stderr:?}",
    );

    let sessions_dir = home.path().join("sessions");
    fs::create_dir_all(&sessions_dir).unwrap();
    let other_id = "beef1234-1111-4222-8333-000000000001";
    let other_header = json!({
        "version": 1,
        "id": other_id,
        "cwd": ws_other.path().display().to_string(),
        "model": "deepseek::deepseek-flash",
        "created_at": "2026-12-11T00:00:00Z",
    });
    let user_msg = json!({
        "role": "user",
        "content": [{"type": "text", "text": "hello"}],
    });
    fs::write(
        sessions_dir.join(format!("{other_id}.jsonl")),
        format!("{other_header}\n{user_msg}\n"),
    )
    .unwrap();

    let wrong_ws = Command::new(bin)
        .current_dir(ws_current.path())
        .env("JARVIX_HOME", home.path())
        .arg("resume")
        .output()
        .expect("failed to execute jarvix resume in empty workspace");
    assert!(!wrong_ws.status.success());
    let stderr = String::from_utf8_lossy(&wrong_ws.stderr);
    assert!(
        stderr.contains("no sessions found for this workspace"),
        "unexpected stderr: {stderr:?}",
    );

    let by_other_prefix = Command::new(bin)
        .current_dir(ws_current.path())
        .env("JARVIX_HOME", home.path())
        .args(["resume", "beef1234"])
        .output()
        .expect("failed to execute jarvix resume beef1234");
    assert!(!by_other_prefix.status.success());
    let stderr = String::from_utf8_lossy(&by_other_prefix.stderr);
    assert!(
        stderr.contains("interactive chat requires a terminal"),
        "expected loaded session to reach TUI check, got: {stderr:?}",
    );

    let current_id = "cafe5678-1111-4222-8333-000000000002";
    let current_header = json!({
        "version": 1,
        "id": current_id,
        "cwd": ws_current.path().display().to_string(),
        "model": "deepseek::deepseek-flash",
        "created_at": "2026-12-11T00:00:01Z",
    });
    fs::write(
        sessions_dir.join(format!("{current_id}.jsonl")),
        format!("{current_header}\n{user_msg}\n"),
    )
    .unwrap();

    for args in [vec!["resume"], vec!["resume", "cafe5678"]] {
        let output = Command::new(bin)
            .current_dir(ws_current.path())
            .env("JARVIX_HOME", home.path())
            .args(&args)
            .output()
            .expect("failed to execute jarvix resume");
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("interactive chat requires a terminal"),
            "expected {args:?} to load session and reach TUI check, got: {stderr:?}",
        );
    }

    let missing = Command::new(bin)
        .current_dir(ws_current.path())
        .env("JARVIX_HOME", home.path())
        .args(["resume", "missing-id"])
        .output()
        .expect("failed to execute jarvix resume missing-id");
    assert!(!missing.status.success());
    assert!(missing.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&missing.stderr);
    assert!(
        stderr.contains("session not found: missing-id"),
        "unexpected stderr: {stderr:?}",
    );
}
