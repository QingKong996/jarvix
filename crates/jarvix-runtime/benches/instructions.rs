use std::fs;
use std::sync::{Arc, Mutex};

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use jarvix_adapter::GenaiAdapter;
use jarvix_core::{Core, Message, TurnEventKind};
use jarvix_runtime::{
    RuntimeState, Session,
    agents::{AgentsDirs, AgentsTracker},
    checkpoint::CheckpointManager,
    config::ConfigPaths,
    models::ModelManager,
    session_store::SessionStore,
    skills::{SkillsDirs, SkillsTracker},
};
use tempfile::tempdir;

fn instructions(c: &mut Criterion) {
    let root = tempdir().unwrap();
    let cwd = root.path().join("workspace");
    let agents_home = root.path().join("agents");
    let jarvix_home = root.path().join("jarvix");
    fs::create_dir(&cwd).unwrap();
    fs::write(cwd.join("AGENTS.md"), include_str!("../../../AGENTS.md")).unwrap();
    for (home, name) in [
        (&agents_home, "alpha"),
        (&jarvix_home, "beta"),
        (&jarvix_home, "deploy"),
        (&jarvix_home, "policy"),
    ] {
        let dir = home.join("skills").join(name);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: {name} skill\n---\nRun {name} on $ARGUMENTS"),
        )
        .unwrap();
    }

    let agents = AgentsTracker::new(
        cwd.clone(),
        AgentsDirs {
            agents_home: Some(agents_home.clone()),
            jarvix_home: Some(jarvix_home.clone()),
        },
    );
    let skills = SkillsTracker::new(
        cwd.clone(),
        SkillsDirs {
            agents_home: Some(agents_home),
            jarvix_home: Some(jarvix_home),
        },
    );
    let mut state = RuntimeState::new(
        SessionStore::new(root.path().join("sessions"), root.path().join("archive")),
        cwd.clone(),
        Arc::new(Session::in_memory()),
        agents,
        skills.clone(),
        ModelManager::load(&cwd, ConfigPaths::default()),
        Arc::new(Mutex::new(CheckpointManager::with_roots(
            cwd,
            root.path().join("checkpoints"),
        ))),
    );
    let adapter = Arc::new(GenaiAdapter::new().unwrap());
    let setup = || Core::new(Arc::clone(&adapter));
    let core = setup();
    state.prepare_steer(&core, "Start").unwrap();
    assert_eq!(skills.list_entries().len(), 4);
    let mut group = c.benchmark_group("instructions");
    group.bench_function("list_skills", |b| b.iter(|| skills.list_entries()));
    for (name, prompt) in [
        ("plain_prompt", "Continue."),
        ("invoke_skill", "$deploy staging"),
    ] {
        let probe = setup();
        state.prepare_steer(&probe, prompt).unwrap();
        let history = probe.history();
        if name == "invoke_skill" {
            assert!(
                matches!(history.as_slice(), [Message::System(s)] if s.text.contains("Run deploy on staging"))
            );
        } else {
            assert!(history.is_empty());
        }
        group.bench_function(name, |b| {
            b.iter_batched_ref(
                setup,
                |core| state.prepare_steer(core, prompt).unwrap(),
                BatchSize::PerIteration,
            );
        });
    }
    let event = TurnEventKind::ToolCallFinished {
        call_id: "read".into(),
        summary: "Read Cargo.toml".into(),
        is_error: false,
    };
    let probe = setup();
    state.observe_turn_event(&probe, &event);
    assert!(probe.history().is_empty());
    group.bench_function("tool_finished", |b| {
        b.iter(|| state.observe_turn_event(&probe, &event));
    });
    group.finish();
}

criterion_group!(benches, instructions);
criterion_main!(benches);
