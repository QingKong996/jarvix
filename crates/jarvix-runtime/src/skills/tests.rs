use std::{fs, path::Path};

use jarvix_core::{Core, Message, ModelAdapter, ModelRequest, ModelStream};
use serde_json::json;
use tempfile::tempdir;

use super::{SkillInvocation, SkillsDirs, SkillsTracker};
use crate::apply_patch::APPLY_PATCH_TOOL;

struct NoopAdapter;

impl ModelAdapter for NoopAdapter {
    fn stream(&self, _request: ModelRequest) -> ModelStream<'_> {
        Box::pin(futures_util::stream::pending())
    }
}

fn write_skill(root: &Path, dir_name: &str, content: &str) {
    let dir = root.join(dir_name);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("SKILL.md"), content).unwrap();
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
fn discovers_skills_with_precedence_content_dedup_and_single_merged_injection() {
    let agents_home = tempdir().unwrap();
    let jarvix_home = tempdir().unwrap();
    let repo = tempdir().unwrap();
    fs::create_dir(repo.path().join(".git")).unwrap();

    write_skill(
        &agents_home.path().join("skills"),
        "shared",
        "---\nname: shared\ndescription: from agents\n---\nbody a\n",
    );
    write_skill(
        &jarvix_home.path().join("skills"),
        "shared",
        "---\nname: shared\ndescription: from jarvix\n---\nbody j\n",
    );
    write_skill(
        &agents_home.path().join("skills"),
        "dup-a",
        "---\nname: dup-a\ndescription: identical body\n---\nsame\r\n",
    );
    write_skill(
        &jarvix_home.path().join("skills"),
        "dup-b",
        "---\nname: dup-b\ndescription: identical body\n---\nsame\n",
    );
    write_skill(
        &repo.path().join(".agents").join("skills"),
        "proj",
        "---\nname: proj\ndescription: >\n  multi line\n  project skill\n---\nbody p\n",
    );
    write_skill(
        &repo.path().join("child").join(".jarvix").join("skills"),
        "lazy",
        "---\nname: lazy\ndescription: child lazy skill\n---\nbody c\n",
    );

    let core = Core::new(NoopAdapter);
    let mut tracker = SkillsTracker::new(
        repo.path().to_path_buf(),
        SkillsDirs {
            agents_home: Some(agents_home.path().to_path_buf()),
            jarvix_home: Some(jarvix_home.path().to_path_buf()),
        },
    );
    tracker.sync_changes(&core);

    let texts = system_texts(&core);
    assert_eq!(texts.len(), 1);
    let prompt = &texts[0];
    assert!(prompt.contains("name=\"shared\""));
    assert!(prompt.contains("from jarvix"));
    assert!(!prompt.contains("from agents"));
    assert!(prompt.contains("name=\"proj\""));
    assert!(prompt.contains("multi line project skill"));
    assert!(!prompt.contains("name=\"lazy\""));

    let dup_a = prompt.contains("name=\"dup-a\"");
    let dup_b = prompt.contains("name=\"dup-b\"");
    assert!(
        dup_a ^ dup_b,
        "identical skill content must deduplicate: {prompt}"
    );

    let sub_core = Core::new(NoopAdapter);
    let mut sub_tracker = SkillsTracker::new(repo.path().join("child"), SkillsDirs::default());
    sub_tracker.sync_changes(&sub_core);
    let sub_texts = system_texts(&sub_core);
    assert_eq!(sub_texts.len(), 1);
    assert!(sub_texts[0].contains("name=\"lazy\""));
    assert!(
        !sub_texts[0].contains("name=\"proj\""),
        "must not climb above cwd to parent .git skills: {}",
        sub_texts[0]
    );
}

#[test]
fn merges_multiple_toggle_changes_into_one_system_prompt_and_persists_state() {
    let jarvix_home = tempdir().unwrap();
    let repo = tempdir().unwrap();
    fs::create_dir(repo.path().join(".git")).unwrap();

    let skills_root = repo.path().join(".jarvix").join("skills");
    write_skill(
        &jarvix_home.path().join("skills"),
        "alpha",
        "---\nname: alpha\ndescription: alpha skill\n---\na\n",
    );
    write_skill(
        &skills_root,
        "beta",
        "---\nname: beta\ndescription: beta skill\n---\nb\n",
    );
    write_skill(
        &skills_root,
        "gamma",
        "---\nname: gamma\ndescription: gamma skill\n---\nc\n",
    );

    let dirs = SkillsDirs {
        agents_home: None,
        jarvix_home: Some(jarvix_home.path().to_path_buf()),
    };
    let core = Core::new(NoopAdapter);
    let mut tracker = SkillsTracker::new(repo.path().to_path_buf(), dirs.clone());
    tracker.sync_changes(&core);
    assert_eq!(system_texts(&core).len(), 1);

    let mut entries = tracker.list_entries();
    assert_eq!(entries.len(), 3);
    for entry in &mut entries {
        if entry.name == "alpha" || entry.name == "beta" {
            entry.enabled = false;
        }
    }
    tracker.apply_entries(&core, &entries);

    let texts = system_texts(&core);
    assert_eq!(texts.len(), 2);
    assert!(texts[1].contains("name=\"alpha\""));
    assert!(texts[1].contains("name=\"beta\""));
    assert_eq!(texts[1].matches("status=\"disabled\"").count(), 2);
    assert!(!texts[1].contains("name=\"gamma\""));

    for entry in &mut entries {
        if entry.name == "alpha" {
            entry.enabled = true;
        } else if entry.name == "gamma" {
            entry.enabled = false;
        }
    }
    tracker.apply_entries(&core, &entries);

    let texts = system_texts(&core);
    assert_eq!(texts.len(), 3);
    assert!(texts[2].contains("name=\"alpha\""));
    assert!(texts[2].contains("status=\"enabled\""));
    assert!(texts[2].contains("name=\"gamma\""));
    assert!(texts[2].contains("status=\"disabled\""));

    let resumed_core = Core::new(NoopAdapter).with_history(core.history());
    let mut resumed_tracker =
        SkillsTracker::from_history(repo.path().to_path_buf(), dirs, &resumed_core.history());
    let resumed_entries = resumed_tracker.list_entries();
    assert!(
        resumed_entries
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
        !resumed_entries
            .iter()
            .find(|entry| entry.name == "gamma")
            .unwrap()
            .enabled
    );
    resumed_tracker.sync_changes(&resumed_core);
    assert_eq!(system_texts(&resumed_core).len(), 3);
}

#[test]
fn lazy_loads_child_skills_and_merges_disk_updates_and_removals() {
    let repo = tempdir().unwrap();
    fs::create_dir(repo.path().join(".git")).unwrap();

    let sub = repo.path().join("sub");
    write_skill(
        &sub.join(".agents").join("skills"),
        "s1",
        "---\nname: s1\ndescription: first sub skill\n---\n1\n",
    );
    write_skill(
        &sub.join(".jarvix").join("skills"),
        "s2",
        "---\nname: s2\ndescription: second sub skill\n---\n2\n",
    );

    let core = Core::new(NoopAdapter);
    let mut tracker = SkillsTracker::new(repo.path().to_path_buf(), SkillsDirs::default());
    tracker.sync_changes(&core);
    assert!(system_texts(&core).is_empty());
    assert!(tracker.synced_entries().unwrap().is_empty());

    let patch = "*** Begin Patch\n*** Add File: sub/file.rs\n+fn main() {}\n*** End Patch";
    tracker.observe_tool_call(&core, APPLY_PATCH_TOOL, &json!({ "input": patch }));
    let initial = tracker.synced_entries().unwrap();
    assert_eq!(initial.len(), 2);
    let texts = system_texts(&core);
    assert_eq!(texts.len(), 1);
    assert!(texts[0].contains("name=\"s1\""));
    assert!(texts[0].contains("name=\"s2\""));

    let restored =
        SkillsTracker::from_history(repo.path().into(), SkillsDirs::default(), &core.history());
    assert_eq!(restored.list_entries().len(), 2);
    assert_eq!(restored.roots(), [crate::project::clean_path(repo.path())]);

    write_skill(
        &sub.join(".agents").join("skills"),
        "s1",
        "---\nname: s1\ndescription: updated sub skill\n---\n1b\n",
    );
    fs::remove_dir_all(sub.join(".jarvix").join("skills").join("s2")).unwrap();

    tracker.sync_changes(&core);
    let texts = system_texts(&core);
    assert_eq!(texts.len(), 2);
    assert!(texts[1].contains("name=\"s1\""));
    assert!(texts[1].contains("status=\"updated\""));
    assert!(texts[1].contains("updated sub skill"));
    assert!(texts[1].contains("name=\"s2\""));
    assert!(texts[1].contains("status=\"removed\""));
    let updated = tracker.synced_entries().unwrap();
    assert_eq!(updated.len(), 1);
    assert_eq!(updated[0].description, "updated sub skill");
    assert_eq!(initial[0].description, "first sub skill");

    tracker.set_roots(vec![sub]);
    assert!(tracker.synced_entries().is_none());
}

#[test]
fn manual_invocations_and_picker_follow_edits_without_model_updates() {
    let repo = tempdir().unwrap();
    let root = repo.path().join(".agents/skills");
    let core = Core::new(NoopAdapter);
    let mut tracker = SkillsTracker::new(repo.path().into(), SkillsDirs::default());
    let write_deploy = |verb: &str, hint: &str| {
        write_skill(
            &root,
            "deploy",
            &format!(
                "\u{feff}---\r\nname: deploy\r\ndescription: deploy\r\ndisable-model-invocation: true\r\nargument-hint: {hint}\r\n---\r\n{verb} $ARGUMENTS\r\n"
            ),
        );
    };
    write_deploy("Push", "host");
    tracker.prepare_prompt(&core, "$deploy prod").unwrap();
    assert!(system_texts(&core)[0].contains("Push prod"));
    write_deploy("Ship", "host");
    tracker.prepare_prompt(&core, "$deploy prod").unwrap();
    assert!(system_texts(&core)[1].contains("Ship prod"));

    write_deploy("Ship", "site");
    tracker.sync_changes(&core);
    let entries = tracker.synced_entries().unwrap();
    assert_eq!(entries[0].argument_hint.as_deref(), Some("site"));
    write_skill(
        &root,
        "build",
        "---\nname: build\ndescription: build\n---\nBuild",
    );
    let refreshed = tracker.refresh_entries();
    assert_eq!(refreshed.len(), 2);
    assert_eq!(system_texts(&core).len(), 2);
    tracker.sync_changes(&core);
    assert!(std::sync::Arc::ptr_eq(
        &refreshed,
        &tracker.synced_entries().unwrap()
    ));
    assert_eq!(system_texts(&core).len(), 3);
}

#[test]
#[cfg(unix)]
fn discovery_ignores_linked_skill_and_policy_files_outside_their_roots() {
    use std::os::unix::fs::symlink;
    let repo = tempdir().unwrap();
    let outside = tempdir().unwrap();
    let root = repo.path().join(".agents/skills");
    write_skill(
        outside.path(),
        "hidden",
        "---\nname: hidden\ndescription: external\n---\nhidden",
    );
    fs::create_dir_all(root.join("hidden")).unwrap();
    symlink(
        outside.path().join("hidden/SKILL.md"),
        root.join("hidden/SKILL.md"),
    )
    .unwrap();
    write_skill(
        &root,
        "local",
        "---\nname: local\ndescription: local\n---\nlocal",
    );
    fs::create_dir_all(root.join("local/agents")).unwrap();
    let policy = outside.path().join("policy.yaml");
    fs::write(&policy, "policy:\n  allow_implicit_invocation: false\n").unwrap();
    symlink(policy, root.join("local/agents/openai.yaml")).unwrap();
    let entries = SkillsTracker::new(repo.path().into(), SkillsDirs::default()).list_entries();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].name, "local");
    assert_eq!(entries[0].invocation, SkillInvocation::AutoAndManual);
}

#[test]
fn distinguishes_manual_only_auto_only_and_openai_policy_skills() {
    let jarvix_home = tempdir().unwrap();
    let repo = tempdir().unwrap();
    fs::create_dir(repo.path().join(".git")).unwrap();

    let skills_root = repo.path().join(".jarvix").join("skills");
    write_skill(
        &skills_root,
        "both",
        "---\nname: both\ndescription: auto and manual\n---\nRun both for $ARGUMENTS\n",
    );
    write_skill(
        &skills_root,
        "manual",
        "---\nname: manual\ndescription: manual only\ndisable-model-invocation: true\nargument-hint: \"<env>\"\n---\nDeploy $ARGUMENTS safely\n",
    );
    write_skill(
        &skills_root,
        "auto-only",
        "---\nname: auto-only\ndescription: background rule\nuser-invocable: false\n---\nBackground guidance\n",
    );
    write_skill(
        &skills_root,
        "openai-manual",
        "---\nname: openai-manual\ndescription: codex policy manual\n---\nCodex body\n",
    );
    let openai_dir = skills_root.join("openai-manual").join("agents");
    fs::create_dir_all(&openai_dir).unwrap();
    fs::write(
        openai_dir.join("openai.yaml"),
        "policy:\n  allow_implicit_invocation: false\n",
    )
    .unwrap();

    let dirs = SkillsDirs {
        agents_home: None,
        jarvix_home: Some(jarvix_home.path().to_path_buf()),
    };
    let core = Core::new(NoopAdapter);
    let mut tracker = SkillsTracker::new(repo.path().to_path_buf(), dirs);

    let entries = tracker.list_entries();
    assert_eq!(
        entries
            .iter()
            .find(|e| e.name == "both")
            .unwrap()
            .invocation,
        SkillInvocation::AutoAndManual
    );
    let manual = entries.iter().find(|e| e.name == "manual").unwrap();
    assert_eq!(manual.invocation, SkillInvocation::ManualOnly);
    assert_eq!(manual.argument_hint.as_deref(), Some("<env>"));
    assert_eq!(
        entries
            .iter()
            .find(|e| e.name == "auto-only")
            .unwrap()
            .invocation,
        SkillInvocation::AutoOnly
    );
    assert_eq!(
        entries
            .iter()
            .find(|e| e.name == "openai-manual")
            .unwrap()
            .invocation,
        SkillInvocation::ManualOnly
    );

    tracker.sync_changes(&core);
    let texts = system_texts(&core);
    assert_eq!(texts.len(), 1);
    assert!(texts[0].contains("name=\"both\""));
    assert!(texts[0].contains("name=\"auto-only\""));
    assert!(!texts[0].contains("name=\"manual\""));
    assert!(!texts[0].contains("name=\"openai-manual\""));

    tracker
        .inject_prompt_invocations(&core, "$manual prod")
        .unwrap();
    let texts = system_texts(&core);
    assert_eq!(texts.len(), 2);
    assert!(texts[1].contains("<skills_invoked>"));
    assert!(texts[1].contains("<skill_invoked name=\"manual\""));
    assert!(texts[1].contains("Deploy prod safely"));

    tracker
        .inject_prompt_invocations(
            &core,
            "请用$both和$openai-manual还有$both，保留$HOME和$auto-only和\\$manual",
        )
        .unwrap();
    let texts = system_texts(&core);
    assert_eq!(texts.len(), 3);
    assert_eq!(texts[2].matches("<skill_invoked name=\"both\"").count(), 1);
    assert_eq!(
        texts[2]
            .matches("<skill_invoked name=\"openai-manual\"")
            .count(),
        1
    );
    assert!(!texts[2].contains("name=\"auto-only\""));
    assert!(!texts[2].contains("name=\"manual\""));

    tracker
        .inject_prompt_invocations(&core, "echo $HOME && $auto-only")
        .unwrap();
    assert_eq!(system_texts(&core).len(), 3);

    let mut updated = tracker.list_entries();
    for entry in &mut updated {
        if entry.name == "manual" {
            entry.enabled = false;
        }
    }
    tracker.apply_entries(&core, &updated);
    assert_eq!(
        system_texts(&core).len(),
        3,
        "toggling a manual-only skill should not emit <skills_update>"
    );
    tracker
        .inject_prompt_invocations(&core, "$manual prod")
        .unwrap();
    assert_eq!(
        system_texts(&core).len(),
        3,
        "disabled manual skill must not inject on $mention"
    );

    write_skill(
        &skills_root,
        "both",
        "---\nname: both\ndescription: auto and manual\ndisable-model-invocation: true\n---\nRun both for $ARGUMENTS\n",
    );
    tracker.sync_changes(&core);
    let texts = system_texts(&core);
    assert_eq!(texts.len(), 4);
    assert!(texts[3].contains("name=\"both\""));
    assert!(texts[3].contains("status=\"disabled\""));
}

#[test]
fn snapshot_preserves_unchanged_skills_but_reconsiders_duplicate_edits() {
    let root = tempdir().unwrap();
    let skills = root.path().join(".jarvix/skills");
    let body = "---\nname: zeta\ndescription: first\n---\nsame\n";
    write_skill(&skills, "zeta", body);
    let mut tracker = SkillsTracker::new(root.path().into(), SkillsDirs::default());
    tracker.refresh_entries();
    let snapshot = tracker.snapshot_messages();
    assert_eq!(snapshot.len(), 1);
    assert!(snapshot[0].text.contains("name=\"zeta\""));
    assert!(tracker.synced_entries().is_none());
    write_skill(&skills, "alpha", &body.replace("zeta", "alpha"));
    assert_eq!(tracker.list_entries()[0].name, "zeta");
    for name in ["alpha", "zeta"] {
        write_skill(
            &skills,
            name,
            &body.replace("first", "edited").replace("zeta", name),
        );
    }
    let entries = tracker.list_entries();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].name, "alpha");
    let core = Core::new(NoopAdapter);
    tracker.disabled.insert("alpha".into());
    tracker.inject_prompt_invocations(&core, "$alpha").unwrap();
    assert!(core.history().is_empty());
}

#[test]
fn disabled_skills_stay_out_of_snapshots_and_only_a_sole_leading_mention_strips_its_name() {
    let root = tempdir().unwrap();
    let skills = root.path().join(".jarvix/skills");
    for name in ["first", "second", "disabled"] {
        write_skill(
            &skills,
            name,
            &format!("---\nname: {name}\ndescription: {name} skill\n---\n{name}: $ARGUMENTS\n"),
        );
    }
    let mut tracker = SkillsTracker::new(root.path().into(), SkillsDirs::default());
    tracker.disabled.insert("disabled".into());
    let snapshot = tracker.snapshot_messages();
    assert_eq!(snapshot.len(), 1);
    assert!(snapshot[0].text.contains("name=\"first\""));
    assert!(!snapshot[0].text.contains("name=\"disabled\""));

    let core = Core::new(NoopAdapter);
    for (prompt, args) in [
        ("$first run", "run"),
        ("run $first now", "run $first now"),
        ("$first and $second", "$first and $second"),
    ] {
        tracker.inject_prompt_invocations(&core, prompt).unwrap();
        let messages = system_texts(&core);
        let invocation = messages.last().unwrap();
        assert!(
            invocation.contains(&format!("first: {args}")),
            "{invocation}"
        );
        if prompt.contains("$second") {
            assert!(invocation.contains(&format!("second: {args}")));
        }
    }
}
