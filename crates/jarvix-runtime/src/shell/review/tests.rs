use super::*;
use jarvix_core::{
    AssistantContent, AssistantMessage, Message, ModelError, ModelEvent, ModelRequest, ModelStream,
    ReasoningEffort, TextContent, ToolCallContent,
};

#[test]
fn only_complete_read_only_queries_skip_review() {
    for shell in [
        "bash",
        "sh",
        "dash",
        "zsh",
        "fish",
        "ksh",
        "ash",
        "ksh93",
        "mksh",
        "yash",
        "/bin/bash",
        r"C:\Program Files\Git\bin\bash.exe",
    ] {
        for command in ["pwd", "ls -lah .", " whoami ", "uname"] {
            assert!(safe_command(shell, command), "{shell}: {command:?}");
        }
        assert!(!safe_command(shell, "Get-Location"));
    }
    for shell in [
        "PowerShell",
        "Windows PowerShell 5.1",
        "pwsh",
        "PowerShell 7",
        "powershell 7.7.1",
        "PowerShell Core 6.2",
        "powershell.exe",
        "PwSh.EXE",
        "pwsh-preview",
        "/usr/bin/pwsh",
        r"C:\Program Files\PowerShell\7\pwsh.exe",
    ] {
        for command in ["pwd", "GET-location", "Get-ChildItem .", "Get-Date"] {
            assert!(safe_command(shell, command), "{shell}: {command:?}");
        }
        assert!(!safe_command(shell, "uname"));
    }
    for shell in [
        "unknown",
        "my-pwsh",
        "powershell.exe.bat",
        "pwsh -Command",
        "bashrc",
    ] {
        assert!(!safe_command(shell, "pwd"), "{shell}");
    }
    for shell in ["bash", "zsh", "fish", "PowerShell 7", "powershell.exe"] {
        for command in [
            "",
            "pwd\n",
            "pwd\rwhoami",
            "pwd && echo ok",
            "ls > result",
            "ls 2>&1",
            "echo hello",
            "printf '%s' ok",
            "Write-Host ok",
            "Write-Output ok",
            "touch file",
            "mkdir newdir",
            "Set-Content data.txt value",
            "New-Item -ItemType File test.txt",
            "Remove-Item file",
            "Start-Process app",
            "Invoke-Expression pwd",
            "& 'app.exe'",
            "./app",
            "source setup.sh",
            "bash --version",
            "pwsh.exe --version",
            "rg --version",
            "git --version",
            "git.exe status",
            "git diff --stat",
            "git push",
            "node -e '1'",
            "python script.py",
            "make",
            "npm test",
            "cargo test",
            "echo $(pwd)",
            "echo (pwd)",
            "echo $env:PATH",
            "echo 'incomplete",
            "echo \"$(pwd)\"",
            "echo 'ok'; pwd",
            "echo \"\u{60}whoami\u{60}\"",
            "echo *",
            "echo {a,b}",
            "echo \u{60}pwd\u{60}",
            "echo x\\",
            "echo hi\0",
            "echo hi # comment",
            "ls ..",
            "ls --help",
            "cat .env",
            "Get-Location -Stack",
            "Get-ChildItem -Recurse",
            "cargo build",
        ] {
            assert!(!safe_command(shell, command), "{shell}: {command:?}");
        }
    }
}

#[test]
fn each_query_and_pipeline_filter_must_match_its_shell_and_position() {
    for shell in [
        "bash",
        "sh",
        "/bin/zsh",
        r"C:\Program Files\Git\bin\bash.exe",
    ] {
        for command in [
            "pwd; ls",
            "pwd | cat",
            "ls | wc -l",
            "ls -l | wc -l; pwd",
            "ls | head -n 1",
            "pwd && ls -lah '.' | head -n 5 | wc -l || whoami",
            "pwd\nuname -srm",
            "which git&&ls -a|tail -n 10",
        ] {
            assert!(safe_command(shell, command), "{shell}: {command:?}");
        }
    }
    for shell in [
        "powershell.exe",
        "Windows PowerShell 5.1",
        "PowerShell 7",
        "pwsh",
    ] {
        for command in [
            "pwd; ls",
            "$PWD.Path; Get-Date",
            "Get-ChildItem | Measure-Object",
            "gci | Select-Object -First 1 Name",
            "gci -File | select -Property Name | Measure-Object",
            "gci | Select-Object -Property FullName",
            "gci -File | select -Last 1 Length",
            "Get-Date -Format 'yyyy-MM-dd HH:mm:ss'; $PSVersionTable.PSVersion",
            "Get-Location\r\nGet-ChildItem .",
        ] {
            assert!(safe_command(shell, command), "{shell}: {command:?}");
        }
        for command in [
            "gci | Select-Object -Property LastWriteTime",
            "gci -File | select -Last 1 LastWriteTime",
        ] {
            assert!(!safe_command(shell, command), "{shell}: {command:?}");
        }
    }
    let chain = "Test-Path . && gci -Name | Measure-Object || Get-Location";
    for shell in ["pwsh.exe", "PowerShell 7.4", "pwsh-preview"] {
        assert!(safe_command(shell, chain), "{shell}");
    }
    for shell in [
        "powershell.exe",
        "Windows PowerShell 5.1",
        "PowerShell Core 6.2",
    ] {
        assert!(!safe_command(shell, chain), "{shell}");
    }
    assert!(!safe_command("fish", "pwd; ls"));
}

#[test]
fn unrecognized_syntax_or_one_unlisted_stage_requires_review_of_the_whole_script() {
    for shell in ["bash", "pwsh"] {
        assert!(!safe_command(shell, &format!("{}pwd", "pwd;".repeat(2048))));
        for command in [
            "; pwd",
            "| pwd",
            "pwd;",
            "pwd; git status; ls",
            "git --version || pwd",
            "pwd && git diff",
            "pwd\nls\ngit push",
            "pwd | git",
            "pwd | ls",
            "pwd & ls",
            "pwd &",
            "pwd &&",
            "pwd ||",
            "pwd;;ls",
            "pwd |& ls",
            "pwd # comment\nls",
            "pwd; ls > file",
            "ls < input; pwd",
            "pwd && ls $(pwd)",
            "pwd ; (ls)",
            "pwd\0; ls",
            "pwd\u{a0}; ls",
            "pwd \\ \nls",
            "pwd | wc -l; git push",
            "pwd | Measure-Object; git push",
        ] {
            assert!(!safe_command(shell, command), "{shell}: {command:?}");
        }
    }
    for command in [
        "cat",
        "pwd; wc -l",
        "ls | head -n 1 .env",
        "ls | wc -l > count",
        "ls | cat .env",
        "ls | head -n 1 && touch output",
        "ls | wc -l || tail",
        "ls | head -n 2 | sh",
        "ls | Measure-Object",
        "pwd; VAR=1 ls",
        "ls '.'; ls \"$(pwd)\"",
        "ls <(pwd)",
        "pwd \\\n; ls",
    ] {
        assert!(!safe_command("bash", command), "{command:?}");
    }
    for command in [
        "Measure-Object",
        "gci; Select-Object Name",
        "Get-ChildItem | Get-ChildItem",
        "gci | Select-Object -First 2 -Property @{n='X';e={pwd}}",
        "gci | Measure-Object | Out-File log",
        "gci | wc -l",
        "gci | select -First 1; Set-Content a b",
        "Get-Date -Format 'x; pwd'",
        "Get-Date -Format \"$(pwd)\"; Get-Location",
        "#requires -Modules SomeModule\npwd",
        "$PWD.Path; & 'app.exe'",
        "$PSVersionTable.PSVersion.ToString(); pwd",
        "Get-Location `\n; ls",
    ] {
        assert!(!safe_command("pwsh", command), "{command:?}");
    }
}

#[tokio::test]
async fn utility_decides_each_unlisted_command_and_interactive_input() {
    let reviewer = Arc::new(Reviewer {
        requests: Mutex::default(),
        replies: vec![
            r#"{"allow":true}"#,
            r#"{"allow":false}"#,
            r#"{"allow":true}"#,
        ],
    });
    let policy = ShellPolicy::new(
        reviewer.clone(),
        Some(("review".into(), ModelOptions::default())),
    );
    let root = Path::new("project");
    let sessions = SessionManager::new(vec![root.into()], Some(policy));
    sessions.authorize("git status", root, None).await.unwrap();
    let denial = sessions
        .authorize("git push", root, None)
        .await
        .unwrap_err();
    assert!(denial.output.contains("Shell review denied"));

    let mut history = InputHistory::default();
    history.record("pwd\ngi");
    sessions
        .authorize("bash", root, Some((&history, "t diff\n")))
        .await
        .unwrap();
    assert_eq!(reviewer.requests.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn only_complete_queries_skip_review_and_fallback_preserves_the_entire_action() {
    let at_limit = format!("pwd{}", " ".repeat(8192 - 3));
    let over_limit = format!("{at_limit} ");
    let queries = [
        ("bash", "ls -la . | head -n 5 | wc -l"),
        ("sh", at_limit.as_str()),
        ("fish", "pwd"),
        ("powershell.exe", "Get-ChildItem . | Measure-Object"),
        ("pwsh", "$PWD.Path; Get-Date"),
    ];
    let unlisted = [
        ("bash", "\tpwd; git status; ls  "),
        ("sh", over_limit.as_str()),
        ("fish", "pwd; ls"),
        ("powershell.exe", "Get-Location\r\ngit status\r\nGet-Date"),
        ("pwsh", "Get-Item '示例.txt'"),
        ("unknown", "pwd"),
    ];
    let reviewer = Arc::new(Reviewer {
        requests: Mutex::default(),
        replies: vec![r#"{"allow":false}"#; unlisted.len()],
    });
    let policy = ShellPolicy::new(
        reviewer.clone(),
        Some(("review".into(), ModelOptions::default())),
    );
    let roots = vec![PathBuf::from("project"), PathBuf::from("other")];
    let cwd = roots[0].join("src");
    let mut sessions = SessionManager::new(roots.clone(), Some(policy));
    for (program, script) in queries {
        sessions.spec.program = program.into();
        sessions.authorize(script, &cwd, None).await.unwrap();
    }
    assert!(reviewer.requests.lock().unwrap().is_empty());

    for (program, script) in unlisted {
        sessions.spec.program = program.into();
        let error = sessions.authorize(script, &cwd, None).await.unwrap_err();
        assert!(error.output.contains("Shell review denied"));
    }
    let requests = reviewer.requests.lock().unwrap();
    assert_eq!(requests.len(), unlisted.len());
    for (request, (program, script)) in requests.iter().zip(unlisted) {
        let [Message::User(user)] = request.messages.as_slice() else {
            panic!("expected a single action");
        };
        let action: Value = serde_json::from_str(&user.text_body()).unwrap();
        assert_eq!(
            action,
            json!({
                "shell": program,
                "command": script,
                "workspaces": roots,
                "working_dir": cwd,
            })
        );
    }
}

#[test]
fn powershell_queries_accept_only_known_properties_paths_and_flags() {
    for command in [
        "$PSVersionTable",
        "$PSVersionTable.PSVersion",
        "$psversiontable.psversion.major",
        "$IsWindows",
        "$Host.Version",
        "Get-Date -Format 'yyyy-MM-dd HH:mm:ss'",
        "Get-Date -Format yyyy-MM-dd",
        "gcm -ListImported -Name Get-Location",
        "gal ls",
        "$PWD.Path",
        "gl",
        r"gi .\",
        "Resolve-Path -LiteralPath '.'",
        "Test-Path -Path . -PathType Container",
        "gci -Force -File -Name",
        "gci -File -LiteralPath . -Name",
        r#"DIR -LiteralPath ".\" -Directory -Hidden"#,
        "ls -Path $PWD -Force",
    ] {
        assert!(safe_command("pwsh.exe", command), "{command}");
    }
    for command in [
        "$PSVersionTable.PSVersion.GetType()",
        "$PSVersionTable.PSVersion.ToString()",
        "$PWD.Path = 'elsewhere'",
        "Get-ChildItem -OutFile out",
        "Get-Item -LiteralPath . -Stream data",
        "Get-Date -Format $(pwd)",
        "Get-Command custom-module",
        "gci -LiteralPath .. -Force",
        "Get-ChildItem . .",
        "Get-Date -Format -",
        "dir -Path Env:",
        "Get-Item $env:PATH",
        "gci . | Select-Object -Property @{Name='x';Expression={pwd}}",
        "gci | Select-Object Name | Out-File list.txt",
        "gci | Format-Table > log",
        "gci || whoami",
        "pwsh -Command pwd",
        "pwsh.exe --version; pwd",
        "where.exe /R .. pwsh",
    ] {
        assert!(!safe_command("PowerShell 7", command), "{command}");
    }
}

#[test]
fn unix_probes_allow_only_literal_arguments_and_known_options() {
    for command in [
        "ls -la -t -- ./",
        "ls --almost-all --color=never",
        "ls -lhS '.'",
        "id -un",
        "uname -srm",
        "date -u +%Y-%m-%dT%H:%M:%SZ",
        "getconf _NPROCESSORS_ONLN",
        "type -P bash",
        "which git",
        "which -a python3",
    ] {
        assert!(safe_command("/bin/bash", command), "{command}");
    }
    for command in [
        "ls -la | head -n 1 .env",
        "ls --recursive",
        "ls -la | tail -f",
        "command foo",
        "which $(pwd)",
        "date -s 2020-01-01",
        "hostname other",
        "rg --version -c foo",
        "printf -v x '%s' value",
        "printf '%s' \"$HOME\"",
    ] {
        assert!(!safe_command("bash", command), "{command}");
    }
}

#[test]
fn long_input_history_keeps_a_utf8_suffix_and_marks_omitted_input() {
    let mut history = InputHistory::default();
    history.record(&"你".repeat(MAX_STDIN_HISTORY_BYTES));
    assert!(history.previous_stdin_truncated);
    history.record("ok\n");
    assert!(history.previous_stdin.ends_with("你ok\n"));
    assert!(history.previous_stdin.len() <= MAX_STDIN_HISTORY_BYTES);
}

struct Reviewer {
    requests: Mutex<Vec<ModelRequest>>,
    replies: Vec<&'static str>,
}

impl ModelAdapter for Reviewer {
    fn stream(&self, request: ModelRequest) -> ModelStream<'_> {
        let mut requests = self.requests.lock().unwrap();
        let reply = self.replies[requests.len()];
        requests.push(request);
        let message = AssistantMessage {
            content: vec![AssistantContent::Text(TextContent { text: reply.into() })],
        };
        Box::pin(futures_util::stream::iter([Ok(ModelEvent::Completed(
            message,
        ))]))
    }
}

#[tokio::test(start_paused = true)]
async fn unresponsive_reviewer_denies_after_thirty_seconds() {
    struct Unresponsive;

    impl ModelAdapter for Unresponsive {
        fn stream(&self, _: ModelRequest) -> ModelStream<'_> {
            Box::pin(futures_util::stream::pending())
        }
    }

    let root = Path::new("project");
    let policy = ShellPolicy::new(
        Arc::new(Unresponsive),
        Some(("review".into(), ModelOptions::default())),
    );
    let sessions = SessionManager::new(vec![root.into()], Some(policy));
    let start = Instant::now();
    let error = sessions
        .authorize("git status", root, None)
        .await
        .unwrap_err();
    assert_eq!(start.elapsed(), Duration::from_secs(30));
    assert!(error.is_error);
    assert!(error.output.contains("Shell review timed out"));
}

#[tokio::test]
async fn service_errors_empty_replies_and_tool_calls_deny_commands_and_input() {
    struct Response(Result<AssistantMessage, ModelError>);

    impl ModelAdapter for Response {
        fn stream(&self, _: ModelRequest) -> ModelStream<'_> {
            let result = self.0.clone().map(ModelEvent::Completed);
            Box::pin(futures_util::stream::iter([result]))
        }
    }

    let root = Path::new("project");
    let history = InputHistory::default();
    for response in [
        Err(ModelError::permanent("service unavailable")),
        Ok(AssistantMessage { content: vec![] }),
        Ok(AssistantMessage {
            content: vec![
                AssistantContent::Text(TextContent {
                    text: r#"{"allow":true}"#.into(),
                }),
                AssistantContent::ToolCall(ToolCallContent {
                    call_id: "unexpected".into(),
                    name: "unexpected".into(),
                    arguments: json!({}),
                }),
            ],
        }),
    ] {
        let policy = ShellPolicy::new(
            Arc::new(Response(response)),
            Some(("review".into(), ModelOptions::default())),
        );
        let sessions = SessionManager::new(vec![root.into()], Some(policy));
        for stdin in [None, Some((&history, "answer\n"))] {
            let error = sessions
                .authorize("git status", root, stdin)
                .await
                .unwrap_err();
            assert!(error.is_error);
            assert!(error.output.contains("Shell review failed"), "{error:?}");
        }
    }
}

#[tokio::test]
async fn review_requires_an_explicit_boolean_and_shares_live_model_settings() {
    let reviewer = Arc::new(Reviewer {
        requests: Mutex::default(),
        replies: vec![
            r#"{"allow":true}"#,
            r#"{"allow":false}"#,
            "allow",
            "[true]",
            r#"{"allow":false,"allow":true}"#,
            r#"{"allow":"true"}"#,
            r#"{"allow":true,"reason":"ok"}"#,
        ],
    });
    let options = ModelOptions {
        reasoning_effort: Some(ReasoningEffort::Low),
        ..Default::default()
    };
    let policy = ShellPolicy::new(reviewer.clone(), Some(("fast".into(), options)));
    let root = Path::new("project");
    let sessions = SessionManager::new(vec![root.into()], Some(policy.clone()));
    sessions.authorize("cargo test", root, None).await.unwrap();
    policy.update(Some(("other".into(), ModelOptions::default())));
    let mut history = InputHistory::default();
    history.record("echo ");
    for _ in 1..reviewer.replies.len() {
        let denied = sessions
            .authorize("bash", root, Some((&history, "pwd")))
            .await
            .unwrap_err();
        assert!(denied.is_error);
    }
    policy.update(None);
    sessions.authorize("cargo build", root, None).await.unwrap();

    let requests = reviewer.requests.lock().unwrap();
    assert_eq!(requests.len(), reviewer.replies.len());
    assert_eq!(requests[0].model, "fast");
    assert_eq!(
        requests[0].options.reasoning_effort,
        Some(ReasoningEffort::Low)
    );
    assert!(requests[0].options.response_format.is_some());
    let second = &requests[1];
    assert_eq!(second.model, "other");
    assert!(second.tools.is_empty());
    let [Message::User(user)] = second.messages.as_slice() else {
        panic!("expected a private review request");
    };
    let action: Value = serde_json::from_str(&user.text_body()).unwrap();
    assert_eq!(action["command"], "bash");
    assert_eq!(action["previous_stdin"], "echo ");
    assert_eq!(action["previous_stdin_truncated"], false);
    assert_eq!(action["stdin"], "pwd");
}

#[test]
fn stdin_history_marks_a_single_oversized_input_and_preserves_exact_capacity() {
    let mut history = InputHistory::default();
    let full = "x".repeat(32 * 1024);
    history.record(&full);
    assert_eq!(history.previous_stdin, full);
    assert!(!history.previous_stdin_truncated);
    history.record("y");
    assert_eq!(history.previous_stdin, format!("{}y", &full[1..]));
    assert!(history.previous_stdin_truncated);

    let mut history = InputHistory::default();
    history.record(&format!("字{full}"));
    assert_eq!(history.previous_stdin, full);
    assert!(history.previous_stdin_truncated);
}
