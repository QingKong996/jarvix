use std::{fs, path::Path, sync::Arc, time::Duration};

use genai::{ServiceTarget, resolver::AuthData};
use jarvix_adapter::GenaiAdapter;
use jarvix_core::{Core, TurnEventKind};
use ratatui::{Terminal, backend::TestBackend};
use serde_json::json;
use termina::event::KeyCode;

use super::{buffer_rows, spawn_sse_server, sse_text, sse_tool_call};
use crate::tui::{
    state::{Chat, KeyAction},
    view,
};
use jarvix_runtime::{
    agents::{AgentsDirs, AgentsTracker},
    apply_patch::APPLY_PATCH_TOOL,
    config::ConfigPaths,
    models::ModelManager,
    session_store::SessionStore,
    skills::{SkillsDirs, SkillsTracker},
    workspace_tools,
};

fn write_skill(root: &Path, name: &str, description: &str) {
    write_skill_raw(
        root,
        name,
        &format!("---\nname: {name}\ndescription: {description}\n---\nBody for {name}\n"),
    );
}

fn write_skill_raw(root: &Path, name: &str, content: &str) {
    let dir = root.join(name);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("SKILL.md"), content).unwrap();
}

#[tokio::test]
async fn e2e_tui_skills_discovery_lazy_load_and_batched_toggle_injection() {
    let agents_home = tempfile::tempdir().unwrap();
    let jarvix_home = tempfile::tempdir().unwrap();
    let store_dir = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let sub_dir = repo.path().join("sub");
    fs::create_dir(repo.path().join(".git")).unwrap();
    fs::create_dir(&sub_dir).unwrap();

    write_skill(&agents_home.path().join("skills"), "alpha", "Alpha skill");
    write_skill(&jarvix_home.path().join("skills"), "beta", "Beta skill");
    write_skill_raw(
        &jarvix_home.path().join("skills"),
        "deploy",
        "---\nname: deploy\ndescription: Deploy target\ndisable-model-invocation: true\nargument-hint: \"<env>\"\n---\nDeploy to $ARGUMENTS now\n",
    );
    write_skill_raw(
        &jarvix_home.path().join("skills"),
        "policy",
        "---\nname: policy\ndescription: Auto-only policy\nuser-invocable: false\n---\nPolicy body\n",
    );
    write_skill(
        &sub_dir.join(".jarvix").join("skills"),
        "sub-skill",
        "Subdir lazy skill",
    );
    fs::write(sub_dir.join("note.txt"), "before\n").unwrap();

    let patch =
        "*** Begin Patch\n*** Update File: sub/note.txt\n@@\n-before\n+after\n*** End Patch";
    let (endpoint, server) = spawn_sse_server(vec![
        sse_tool_call(
            None,
            "call_sub",
            APPLY_PATCH_TOOL,
            &json!({ "input": patch }),
        ),
        sse_text(None, "Patched sub"),
        sse_text(None, "Deployed prod"),
    ]);

    let client = genai::Client::builder()
        .with_auth_resolver_fn(|_| Ok(Some(AuthData::from_single("test-key"))))
        .with_service_target_resolver_fn(move |mut target: ServiceTarget| {
            target.endpoint = endpoint.clone();
            Ok(target)
        })
        .build()
        .unwrap();
    let skills_dirs = SkillsDirs {
        agents_home: Some(agents_home.path().to_path_buf()),
        jarvix_home: Some(jarvix_home.path().to_path_buf()),
    };
    let store = SessionStore::new(
        store_dir.path().to_path_buf(),
        store_dir.path().join("archive"),
    );
    let session = Arc::new(store.create(
        &store.registry().resolve(repo.path()).unwrap().project.id,
        "deepseek::deepseek-chat",
    ));
    let environment = workspace_tools(repo.path());
    let core = Core::new(GenaiAdapter::from(client))
        .with_system(environment.system_prompt)
        .with_tools(environment.tools)
        .with_session(Arc::clone(&session));

    let checkpoints_dir = tempfile::tempdir().unwrap();
    let runtime = jarvix_runtime::RuntimeState::new(
        store.clone(),
        repo.path().to_path_buf(),
        session,
        AgentsTracker::new(repo.path().to_path_buf(), AgentsDirs::default()),
        SkillsTracker::new(repo.path().to_path_buf(), skills_dirs.clone()),
        ModelManager::load(repo.path(), ConfigPaths::default()),
        std::sync::Arc::new(std::sync::Mutex::new(
            jarvix_runtime::checkpoint::CheckpointManager::with_roots(
                repo.path().to_path_buf(),
                checkpoints_dir.path().to_path_buf(),
            ),
        )),
    );
    let mut chat = Chat::new("deepseek::deepseek-chat".into());
    let core = Arc::new(core);
    let mut runtime = crate::tui::Controller::from_workspace(&core, runtime);
    let mut events = runtime.client.subscribe();
    runtime.sync_chat_skills(&mut chat);
    let mut terminal = Terminal::new(TestBackend::new(96, 20)).unwrap();

    chat.view.paste("edit sub note");
    let enter = KeyCode::Enter.into();

    chat.on_key(enter, &runtime.client);
    loop {
        let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .unwrap()
            .unwrap();
        let jarvix_transport::Event::Turn(event) = event else {
            continue;
        };
        let kind = event.kind.clone();
        chat.handle_turn_event(event);

        if matches!(
            kind,
            TurnEventKind::ToolCallStarted { .. } | TurnEventKind::ToolCallFinished { .. }
        ) {
            let entries = runtime.client.synced_skills().unwrap();
            assert!(entries.iter().any(|entry| entry.name == "sub-skill"));
        }
        if matches!(kind, TurnEventKind::Exited(_)) {
            break;
        }
    }
    runtime.sync_chat_skills(&mut chat);

    chat.view.paste("/sk");
    assert!(matches!(
        chat.handle_key(KeyCode::Enter.into(), &core),
        KeyAction::OpenSkills
    ));
    runtime.open_skills(&mut chat);
    terminal
        .draw(|frame| view::render(frame, &mut chat, Duration::ZERO))
        .unwrap();
    let skills_screen = buffer_rows(terminal.backend().buffer()).join("\n");
    assert!(
        skills_screen.contains("[x] alpha") && skills_screen.contains("[auto+manual]"),
        "screen:\n{skills_screen}"
    );
    assert!(
        skills_screen.contains("[x] beta"),
        "screen:\n{skills_screen}"
    );
    assert!(
        skills_screen.contains("[x] deploy") && skills_screen.contains("[manual]"),
        "screen:\n{skills_screen}"
    );
    assert!(
        skills_screen.contains("[x] policy") && skills_screen.contains("[auto]"),
        "screen:\n{skills_screen}"
    );
    assert!(
        skills_screen.contains("[x] sub-skill"),
        "screen:\n{skills_screen}"
    );

    chat.handle_key(KeyCode::Char(' ').into(), &core);
    chat.handle_key(KeyCode::Down.into(), &core);
    chat.handle_key(KeyCode::Enter.into(), &core);
    let KeyAction::ApplySkills(entries) = chat.handle_key(KeyCode::Escape.into(), &core) else {
        panic!("expected ApplySkills on Escape");
    };
    runtime.apply_skills(&mut chat, &entries);

    chat.handle_key(KeyCode::Char('$').into(), &core);
    terminal
        .draw(|frame| view::render(frame, &mut chat, Duration::ZERO))
        .unwrap();
    let popup_screen = buffer_rows(terminal.backend().buffer()).join("\n");
    assert!(
        popup_screen.contains("$deploy") && popup_screen.contains("[manual]"),
        "popup:\n{popup_screen}"
    );
    assert!(
        popup_screen.contains("$sub-skill") && popup_screen.contains("[auto+manual]"),
        "popup:\n{popup_screen}"
    );
    assert!(
        !popup_screen.contains("$policy"),
        "auto-only skill must stay hidden from dollar popup:\n{popup_screen}"
    );
    assert!(
        !popup_screen.contains("$alpha") && !popup_screen.contains("$beta"),
        "disabled skills must stay hidden from dollar popup:\n{popup_screen}"
    );
    chat.handle_key(KeyCode::Backspace.into(), &core);

    chat.view.paste("run $de");
    chat.on_key(enter, &runtime.client);
    chat.view.paste("with $sub");
    chat.handle_key(KeyCode::Char(' ').into(), &core);
    chat.view.paste("prod");
    let (submit_prompt, submit_prefill) = chat.pending_submit(enter).unwrap();
    assert_eq!(submit_prompt, "run $deploy with $sub-skill prod");
    assert_eq!(
        submit_prefill.as_deref(),
        Some("run $deploy with $sub-skill prod")
    );

    chat.on_key(enter, &runtime.client);
    loop {
        let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .unwrap()
            .unwrap();
        let jarvix_transport::Event::Turn(event) = event else {
            continue;
        };
        let kind = event.kind.clone();
        chat.handle_turn_event(event);

        if matches!(kind, TurnEventKind::Exited(_)) {
            break;
        }
    }

    let requests = server.join().unwrap().unwrap();
    assert_eq!(requests.len(), 3);

    let step1_updates: Vec<&str> = requests[0]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|msg| msg["role"] == "system")
        .filter_map(|msg| msg["content"].as_str())
        .filter(|text| text.contains("<skills_update>"))
        .collect();
    assert_eq!(step1_updates.len(), 1);
    assert!(step1_updates[0].contains("name=\"alpha\""));
    assert!(step1_updates[0].contains("name=\"beta\""));
    assert!(step1_updates[0].contains("name=\"policy\""));
    assert!(!step1_updates[0].contains("name=\"deploy\""));
    assert!(!step1_updates[0].contains("name=\"sub-skill\""));

    let step2_updates: Vec<&str> = requests[1]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|msg| msg["role"] == "system")
        .filter_map(|msg| msg["content"].as_str())
        .filter(|text| text.contains("<skills_update>"))
        .collect();
    assert_eq!(step2_updates.len(), 2);
    assert!(step2_updates[1].contains("name=\"sub-skill\""));

    let step3_messages = requests[2]["messages"].as_array().unwrap();
    let step3_updates: Vec<&str> = step3_messages
        .iter()
        .filter(|msg| msg["role"] == "system")
        .filter_map(|msg| msg["content"].as_str())
        .filter(|text| text.contains("<skills_update>"))
        .collect();
    assert_eq!(step3_updates.len(), 3);
    assert!(step3_updates[2].contains("name=\"alpha\""));
    assert!(step3_updates[2].contains("name=\"beta\""));
    assert_eq!(step3_updates[2].matches("status=\"disabled\"").count(), 2);

    let invoked_messages: Vec<&str> = step3_messages
        .iter()
        .filter(|msg| msg["role"] == "system")
        .filter_map(|msg| msg["content"].as_str())
        .filter(|text| text.contains("<skills_invoked>"))
        .collect();
    assert_eq!(invoked_messages.len(), 1);
    assert!(invoked_messages[0].contains("<skill_invoked name=\"deploy\""));
    assert!(invoked_messages[0].contains("Deploy to run $deploy with $sub-skill prod now"));
    assert!(invoked_messages[0].contains("<skill_invoked name=\"sub-skill\""));
    assert!(invoked_messages[0].contains("Body for sub-skill"));
    assert_eq!(step3_messages.last().unwrap()["role"], "user");
    assert_eq!(
        step3_messages.last().unwrap()["content"],
        "run $deploy with $sub-skill prod"
    );

    let saved_history = store.open(&runtime.client.session_id()).unwrap().messages();
    let resumed_tracker =
        SkillsTracker::from_history(repo.path().to_path_buf(), skills_dirs, &saved_history);
    let resumed_entries = resumed_tracker.list_entries();
    assert!(
        !resumed_entries
            .iter()
            .find(|entry| entry.name == "alpha")
            .unwrap()
            .enabled
    );
    assert!(
        !resumed_entries
            .iter()
            .find(|entry| entry.name == "beta")
            .unwrap()
            .enabled
    );
    assert!(
        resumed_entries
            .iter()
            .find(|entry| entry.name == "sub-skill")
            .unwrap()
            .enabled
    );
}
