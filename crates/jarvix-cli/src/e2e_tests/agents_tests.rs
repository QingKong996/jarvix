use std::{future::pending, time::Duration};

use genai::{
    ServiceTarget,
    resolver::{AuthData, Endpoint},
};
use jarvix_adapter::GenaiAdapter;
use jarvix_core::{Core, TurnExitReason, TurnRequest};
use ratatui::{Terminal, backend::TestBackend};
use serde_json::json;

use super::{SharedBuffer, buffer_rows, spawn_sse_server, sse_text, sse_tool_call};
use crate::{
    agents::{AgentsDirs, AgentsTracker},
    apply_patch::{APPLY_PATCH_TOOL, ApplyPatchTool},
    run_prompt_with_io,
    session::SessionStore,
    shell::ShellRuntime,
    skills::{SkillsDirs, SkillsTracker},
    tui::{state::Chat, view},
};

#[tokio::test]
async fn e2e_agents_loads_hierarchy_lazy_injects_on_patch_and_updates_on_resume() {
    let agents_home = tempfile::tempdir().unwrap();
    let jarvix_home = tempfile::tempdir().unwrap();
    let store_dir = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let sub_dir = repo.path().join("sub");
    let dup_dir = repo.path().join("dup");
    std::fs::create_dir(repo.path().join(".git")).unwrap();
    std::fs::create_dir(&sub_dir).unwrap();
    std::fs::create_dir(&dup_dir).unwrap();

    std::fs::write(agents_home.path().join("AGENTS.md"), "GLOBAL_AGENTS_RULE").unwrap();
    std::fs::write(jarvix_home.path().join("AGENTS.md"), "JARVIX_GLOBAL_RULE").unwrap();
    std::fs::write(repo.path().join("AGENTS.md"), "REPO_ROOT_V1").unwrap();
    std::fs::write(sub_dir.join("AGENTS.md"), "SUB_LAZY_RULE").unwrap();
    std::fs::write(dup_dir.join("AGENTS.md"), "REPO_ROOT_V1\r\n").unwrap();
    let target = sub_dir.join("note.txt");
    std::fs::write(&target, "before\n").unwrap();
    std::fs::write(dup_dir.join("other.txt"), "x\n").unwrap();

    let patch = concat!(
        "*** Begin Patch\n",
        "*** Update File: sub/note.txt\n@@\n-before\n+after\n",
        "*** Update File: dup/other.txt\n@@\n-x\n+y\n",
        "*** End Patch",
    );
    let (endpoint, server) = spawn_sse_server(vec![
        sse_tool_call(
            None,
            "call_sub",
            APPLY_PATCH_TOOL,
            &json!({ "input": patch }),
        ),
        sse_text(None, "Patched sub/note.txt"),
        sse_text(None, "Noted updated rule"),
    ]);

    let build_repo_core = |ep: Endpoint| {
        let client = genai::Client::builder()
            .with_auth_resolver_fn(|_| Ok(Some(AuthData::from_single("test-key"))))
            .with_service_target_resolver_fn(move |mut target: ServiceTarget| {
                target.endpoint = ep.clone();
                Ok(target)
            })
            .build()
            .unwrap();
        let shell = ShellRuntime::new();
        Core::new(GenaiAdapter::from(client))
            .with_system(shell.system_prompt())
            .with_tools(shell.tools())
            .with_tool(ApplyPatchTool::new(repo.path().to_path_buf()))
    };

    let dirs = AgentsDirs {
        agents_home: Some(agents_home.path().to_path_buf()),
        jarvix_home: Some(jarvix_home.path().to_path_buf()),
    };
    let store = SessionStore::new(store_dir.path().to_path_buf());
    let mut session = store.create(repo.path(), "deepseek::deepseek-chat");
    let core = build_repo_core(endpoint.clone());
    let mut agents = AgentsTracker::new(repo.path().to_path_buf(), dirs.clone());
    let mut skills = SkillsTracker::new(repo.path().to_path_buf(), SkillsDirs::default());

    let reason = run_prompt_with_io(
        &core,
        TurnRequest {
            model: "deepseek::deepseek-chat".into(),
            prompt: "edit sub note".into(),
        },
        &mut agents,
        &mut skills,
        SharedBuffer::default(),
        SharedBuffer::default(),
        false,
        pending(),
    )
    .await
    .unwrap();
    assert_eq!(reason, TurnExitReason::Completed);
    session.sync(&core.history()).unwrap();

    std::fs::write(repo.path().join("AGENTS.md"), "REPO_ROOT_V2").unwrap();

    let (_, restored_history) = store.open(session.id()).unwrap();
    let resumed_core = build_repo_core(endpoint).with_history(restored_history.clone());
    let mut resumed_agents =
        AgentsTracker::from_history(repo.path().to_path_buf(), dirs, &restored_history);
    let mut resumed_skills = SkillsTracker::from_history(
        repo.path().to_path_buf(),
        SkillsDirs::default(),
        &restored_history,
    );
    let reason = run_prompt_with_io(
        &resumed_core,
        TurnRequest {
            model: "deepseek::deepseek-chat".into(),
            prompt: "check updated rule".into(),
        },
        &mut resumed_agents,
        &mut resumed_skills,
        SharedBuffer::default(),
        SharedBuffer::default(),
        false,
        pending(),
    )
    .await
    .unwrap();
    assert_eq!(reason, TurnExitReason::Completed);

    let mut chat = Chat::from_history("deepseek::deepseek-chat".into(), &resumed_core.history());
    let mut terminal = Terminal::new(TestBackend::new(80, 20)).unwrap();
    terminal
        .draw(|frame| view::render(frame, &mut chat, Duration::ZERO))
        .unwrap();
    let screen = buffer_rows(terminal.backend().buffer()).join("\n");
    assert!(!screen.contains("GLOBAL_AGENTS_RULE"));
    assert!(!screen.contains("REPO_ROOT_V2"));
    assert!(screen.contains("edit sub note"));

    let requests = server.join().unwrap().unwrap();
    assert_eq!(requests.len(), 3);

    let step1_sys: Vec<&str> = requests[0]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|msg| msg["role"] == "system")
        .filter_map(|msg| msg["content"].as_str())
        .collect();
    let pos_agents = step1_sys
        .iter()
        .position(|s| s.contains("GLOBAL_AGENTS_RULE"))
        .unwrap();
    let pos_jarvix = step1_sys
        .iter()
        .position(|s| s.contains("JARVIX_GLOBAL_RULE"))
        .unwrap();
    let pos_repo = step1_sys
        .iter()
        .position(|s| s.contains("REPO_ROOT_V1"))
        .unwrap();
    assert!(pos_agents < pos_jarvix && pos_jarvix < pos_repo);
    assert!(step1_sys.iter().all(|s| !s.contains("SUB_LAZY_RULE")));

    let step2_msgs = requests[1]["messages"].as_array().unwrap();
    assert!(
        step2_msgs.iter().any(|msg| msg["role"] == "system"
            && msg["content"]
                .as_str()
                .is_some_and(|s| s.contains("SUB_LAZY_RULE"))),
        "expected lazy-loaded sub AGENTS.md in step 2: {step2_msgs:?}",
    );
    assert_eq!(
        step2_msgs
            .iter()
            .filter(|msg| msg["role"] == "system"
                && msg["content"]
                    .as_str()
                    .is_some_and(|s| s.contains("REPO_ROOT_V1")))
            .count(),
        1,
        "duplicate dup/AGENTS.md should not be injected twice: {step2_msgs:?}",
    );

    let step3_sys: Vec<&str> = requests[2]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|msg| msg["role"] == "system")
        .filter_map(|msg| msg["content"].as_str())
        .collect();
    assert_eq!(
        step3_sys
            .iter()
            .filter(|s| s.contains("GLOBAL_AGENTS_RULE"))
            .count(),
        1,
    );
    assert_eq!(
        step3_sys
            .iter()
            .filter(|s| s.contains("SUB_LAZY_RULE"))
            .count(),
        1,
    );
    assert!(
        step3_sys
            .iter()
            .any(|s| s.contains("status=\"updated\"") && s.contains("REPO_ROOT_V2")),
        "expected updated repo AGENTS.md prompt in resumed turn: {step3_sys:?}",
    );
}
