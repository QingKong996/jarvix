use std::fs;

use jarvix_core::{Core, Message, ModelAdapter, ModelRequest, ModelStream};
use serde_json::json;
use tempfile::tempdir;

use super::{AgentsDirs, AgentsTracker};
use crate::{apply_patch::APPLY_PATCH_TOOL, shell::EXEC_COMMAND_TOOL};

struct NoopAdapter;

impl ModelAdapter for NoopAdapter {
    fn stream(&self, _request: ModelRequest) -> ModelStream<'_> {
        Box::pin(futures_util::stream::pending())
    }
}

fn system_texts(core: &Core) -> Vec<String> {
    core.history()
        .into_iter()
        .filter_map(|message| match message {
            Message::System(system) => Some(system.text),
            _ => None,
        })
        .collect()
}

#[test]
fn loads_agents_in_precedence_order_and_deduplicates_paths() {
    let agents_home = tempdir().unwrap();
    let jarvix_home = tempdir().unwrap();
    let repo = tempdir().unwrap();

    fs::write(agents_home.path().join("AGENTS.md"), "global agents rule").unwrap();
    fs::write(jarvix_home.path().join("AGENTS.md"), "jarvix global rule").unwrap();
    fs::create_dir(repo.path().join(".git")).unwrap();
    fs::write(repo.path().join("AGENTS.md"), "repo root rule").unwrap();

    let crates_dir = repo.path().join("crates");
    let app_dir = crates_dir.join("app");
    let child_dir = app_dir.join("child");
    fs::create_dir_all(&child_dir).unwrap();
    fs::write(crates_dir.join("AGENTS.md"), "crates scope rule").unwrap();
    fs::write(app_dir.join("AGENTS.md"), "app scope rule").unwrap();
    fs::write(child_dir.join("AGENTS.md"), "child ignored at startup").unwrap();

    let core = Core::new(NoopAdapter);
    let mut tracker = AgentsTracker::new(
        app_dir,
        AgentsDirs {
            agents_home: Some(agents_home.path().to_path_buf()),
            jarvix_home: Some(jarvix_home.path().to_path_buf()),
        },
    );
    tracker.sync_changes(&core);

    let texts = system_texts(&core);
    assert_eq!(texts.len(), 3);
    assert!(texts[0].contains("global agents rule"));
    assert!(texts[1].contains("jarvix global rule"));
    assert!(texts[2].contains("app scope rule"));
    assert!(texts.iter().all(|text| !text.contains("repo root rule")));
    assert!(texts.iter().all(|text| !text.contains("crates scope rule")));
    assert!(
        texts
            .iter()
            .all(|text| !text.contains("child ignored at startup"))
    );

    let dedup_core = Core::new(NoopAdapter);
    let mut dedup_tracker = AgentsTracker::new(
        jarvix_home.path().to_path_buf(),
        AgentsDirs {
            agents_home: None,
            jarvix_home: Some(jarvix_home.path().to_path_buf()),
        },
    );
    dedup_tracker.sync_changes(&dedup_core);
    assert_eq!(system_texts(&dedup_core).len(), 1);
}

#[test]
fn lazy_loads_child_subdirectory_agents_on_tool_calls_without_duplicating() {
    let outer = tempdir().unwrap();
    let repo = outer.path().join("repo");
    let crates_dir = repo.join("crates");
    let sub_dir = crates_dir.join("sub");
    let outside_dir = outer.path().join("outside");
    fs::create_dir_all(&sub_dir).unwrap();
    fs::create_dir_all(&outside_dir).unwrap();
    fs::create_dir(repo.join(".git")).unwrap();

    fs::write(repo.join("AGENTS.md"), "root rule").unwrap();
    fs::write(crates_dir.join("AGENTS.md"), "crates rule").unwrap();
    fs::write(sub_dir.join("AGENTS.md"), "sub rule").unwrap();
    fs::write(outside_dir.join("AGENTS.md"), "outside rule").unwrap();

    let core = Core::new(NoopAdapter);
    let mut tracker = AgentsTracker::new(repo, AgentsDirs::default());
    tracker.sync_changes(&core);
    assert_eq!(system_texts(&core).len(), 1);

    let patch = "*** Begin Patch\n*** Add File: crates/sub/new_file.rs\n+fn f() {}\n*** End Patch";
    tracker.observe_tool_call(&core, APPLY_PATCH_TOOL, &json!({ "input": patch }));
    let texts = system_texts(&core);
    assert_eq!(texts.len(), 3);
    assert!(texts[1].contains("crates rule"));
    assert!(texts[2].contains("sub rule"));

    tracker.observe_tool_call(
        &core,
        EXEC_COMMAND_TOOL,
        &json!({ "command": "ls", "working_dir": "crates/sub" }),
    );
    assert_eq!(system_texts(&core).len(), 3);

    tracker.observe_tool_call(
        &core,
        EXEC_COMMAND_TOOL,
        &json!({ "command": "ls", "working_dir": "../outside" }),
    );
    assert_eq!(system_texts(&core).len(), 3);
}

#[test]
fn injects_change_prompts_on_edit_and_delete_and_restores_baseline_from_history() {
    let repo = tempdir().unwrap();
    fs::create_dir(repo.path().join(".git")).unwrap();
    let agents_file = repo.path().join("AGENTS.md");
    fs::write(&agents_file, "rule v1").unwrap();

    let core = Core::new(NoopAdapter);
    let mut tracker = AgentsTracker::new(repo.path().to_path_buf(), AgentsDirs::default());
    tracker.sync_changes(&core);
    assert_eq!(system_texts(&core).len(), 1);

    tracker.sync_changes(&core);
    assert_eq!(system_texts(&core).len(), 1);

    fs::write(&agents_file, "rule v2").unwrap();
    tracker.sync_changes(&core);
    let texts = system_texts(&core);
    assert_eq!(texts.len(), 2);
    assert!(texts[0].contains("rule v1"));
    assert!(texts[1].contains("status=\"updated\""));
    assert!(texts[1].contains("rule v2"));

    fs::remove_file(&agents_file).unwrap();
    tracker.sync_changes(&core);
    let texts = system_texts(&core);
    assert_eq!(texts.len(), 3);
    assert!(texts[2].contains("status=\"removed\""));

    fs::write(&agents_file, "rule v3").unwrap();
    tracker.sync_changes(&core);
    let texts = system_texts(&core);
    assert_eq!(texts.len(), 4);
    assert!(!texts[3].contains("status=\"updated\""));
    assert!(texts[3].contains("rule v3"));

    let resumed_core = Core::new(NoopAdapter).with_history(core.history());
    let mut resumed_tracker = AgentsTracker::from_history(
        repo.path().to_path_buf(),
        AgentsDirs::default(),
        &resumed_core.history(),
    );
    resumed_tracker.sync_changes(&resumed_core);
    assert_eq!(system_texts(&resumed_core).len(), 4);

    fs::write(&agents_file, "rule v4").unwrap();
    resumed_tracker.sync_changes(&resumed_core);
    let resumed_texts = system_texts(&resumed_core);
    assert_eq!(resumed_texts.len(), 5);
    assert!(resumed_texts[4].contains("status=\"updated\""));
    assert!(resumed_texts[4].contains("rule v4"));
}

#[test]
fn deduplicates_identical_agents_content_across_global_project_and_lazy_subdirs() {
    let agents_home = tempdir().unwrap();
    let jarvix_home = tempdir().unwrap();
    let repo = tempdir().unwrap();
    let sub_dir = repo.path().join("sub");
    fs::create_dir(repo.path().join(".git")).unwrap();
    fs::create_dir(&sub_dir).unwrap();

    let agents_global = agents_home.path().join("AGENTS.md");
    let jarvix_global = jarvix_home.path().join("AGENTS.md");
    let repo_agents = repo.path().join("AGENTS.md");
    let sub_agents = sub_dir.join("AGENTS.md");

    fs::write(&agents_global, "shared rule\r\n").unwrap();
    fs::write(&jarvix_global, "  shared rule\n").unwrap();
    fs::write(&repo_agents, "shared rule").unwrap();
    fs::write(&sub_agents, "shared rule\r\n").unwrap();

    let core = Core::new(NoopAdapter);
    let mut tracker = AgentsTracker::new(
        repo.path().to_path_buf(),
        AgentsDirs {
            agents_home: Some(agents_home.path().to_path_buf()),
            jarvix_home: Some(jarvix_home.path().to_path_buf()),
        },
    );
    tracker.sync_changes(&core);
    let texts = system_texts(&core);
    assert_eq!(texts.len(), 1);
    assert!(texts[0].contains("shared rule"));

    let patch = "*** Begin Patch\n*** Add File: sub/a.rs\n+fn a() {}\n*** End Patch";
    tracker.observe_tool_call(&core, APPLY_PATCH_TOOL, &json!({ "input": patch }));
    assert_eq!(system_texts(&core).len(), 1);

    fs::write(&sub_agents, "unique sub rule").unwrap();
    tracker.observe_tool_call(&core, APPLY_PATCH_TOOL, &json!({ "input": patch }));
    let texts = system_texts(&core);
    assert_eq!(texts.len(), 2);
    assert!(texts[1].contains("unique sub rule"));

    fs::remove_file(&agents_global).unwrap();
    tracker.sync_changes(&core);
    let texts = system_texts(&core);
    assert_eq!(texts.len(), 4);
    assert!(texts[2].contains(&super::encode_path(&super::clean_path(&agents_global))));
    assert!(texts[2].contains("status=\"removed\""));
    assert!(texts[3].contains(&super::encode_path(&super::clean_path(&jarvix_global))));
    assert!(texts[3].contains("shared rule"));
}
