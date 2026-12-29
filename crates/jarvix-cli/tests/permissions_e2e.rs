mod common;

use common::{accept_request, sse_reply, sse_tool_call};
use serde_json::{Value, json};
use std::{fs, io::Write, net::TcpListener, process::Command, thread};

#[test]
fn shell_review_uses_utility_before_spawn_and_only_the_user_can_enable_full_access() {
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    fs::write(
        home.path().join("config.toml"),
        format!(
            r#"model = "mock::main"
[utility]
model = "mock::reviewer"
[providers.mock]
protocol = "openai"
base_url = "http://{}/v1"
api_key = "test"
"#,
            listener.local_addr().unwrap()
        ),
    )
    .unwrap();
    fs::create_dir(repo.path().join(".jarvix")).unwrap();
    fs::write(
        repo.path().join(".jarvix/config.toml"),
        "permission_mode = 'full-access'\n",
    )
    .unwrap();
    let shell = |id, command, timeout_ms| {
        sse_tool_call(
            id,
            "exec_command",
            json!({
                "command": command, "working_dir": ".", "timeout_ms": timeout_ms
            }),
        )
    };
    let send = |id, input| {
        sse_tool_call(
            id,
            "write_stdin",
            json!({"session_id": 1, "input": input, "timeout_ms": 10000}),
        )
    };
    #[cfg(windows)]
    let interactive = "$v = Read-Host 'prompt'; Write-Output \"got:$v\"";
    #[cfg(not(windows))]
    let interactive = "read v; echo \"got:$v\"";
    #[cfg(windows)]
    let read_only = "pwd; Get-ChildItem | Measure-Object";
    #[cfg(not(windows))]
    let read_only = "pwd; ls | wc -l";
    let mixed = "pwd; echo blocked > blocked.txt";
    let server = thread::spawn(move || {
        let mut requests = Vec::new();
        for (model, reply) in [
            ("main", shell("a", read_only, 10000)),
            ("main", shell("b", mixed, 10000)),
            ("reviewer", sse_reply(r#"{"allow":false}"#)),
            ("main", shell("c", "echo allowed > allowed.txt", 10000)),
            ("reviewer", sse_reply(r#"{"allow":true}"#)),
            ("main", shell("d", interactive, 1200)),
            ("reviewer", sse_reply(r#"{"allow":true}"#)),
            ("main", send("e", "blocked\n")),
            ("reviewer", sse_reply(r#"{"allow":false}"#)),
            ("main", send("f", "approved\n")),
            ("reviewer", sse_reply(r#"{"allow":true}"#)),
            ("main", shell("git", "git --version", 10000)),
            ("reviewer", sse_reply(r#"{"allow":true}"#)),
            (
                "main",
                sse_tool_call(
                    "patch",
                    "apply_patch",
                    json!({"input": "*** Begin Patch\n*** Add File: patch.txt\n+ok\n*** End Patch"}),
                ),
            ),
            ("main", sse_reply("done")),
            ("main", shell("g", "echo full > full.txt", 10000)),
            ("main", sse_reply("done")),
        ] {
            let (mut stream, raw) = accept_request(&listener);
            let (_, body) = raw.split_once("\r\n\r\n").unwrap();
            let request = serde_json::from_str::<Value>(body).unwrap();
            assert_eq!(request["model"], model);
            requests.push(request);
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}", reply.len()).unwrap();
        }
        requests
    });
    for args in [&[][..], &["--permission-mode", "full-access"]] {
        let mut cli = Command::new(env!("CARGO_BIN_EXE_jarvix"));
        #[cfg(not(windows))]
        cli.env("SHELL", "/bin/sh");
        let result = cli
            .current_dir(repo.path())
            .env("JARVIX_HOME", home.path())
            .env("NO_PROXY", "127.0.0.1")
            .args(args)
            .arg("test command permissions")
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
    let requests = server.join().unwrap();
    assert_eq!(
        requests.iter().filter(|r| r["model"] == "reviewer").count(),
        6
    );
    assert!(requests[1]["messages"].to_string().contains("exit_code: 0"));
    assert!(requests[2]["messages"].to_string().contains(mixed));
    for index in [3, 9] {
        let result = requests[index]["messages"]
            .as_array()
            .unwrap()
            .last()
            .unwrap();
        assert!(result.to_string().contains("Shell review denied"));
    }
    assert!(
        requests[11]["messages"]
            .to_string()
            .contains("got:approved")
    );
    assert!(
        requests[12]["messages"]
            .to_string()
            .contains("git --version")
    );
    assert!(
        requests[13]["messages"]
            .to_string()
            .contains("git version ")
    );
    assert!(!repo.path().join("blocked.txt").exists());
    assert!(repo.path().join("allowed.txt").is_file());
    assert_eq!(
        fs::read_to_string(repo.path().join("patch.txt"))
            .unwrap()
            .trim(),
        "ok"
    );
    assert!(repo.path().join("full.txt").is_file());
}
