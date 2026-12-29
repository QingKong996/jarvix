use std::{
    collections::HashSet,
    ffi::OsStr,
    fs,
    path::Path,
    process::{Command, Stdio},
};

use proptest::prelude::*;
use tempfile::tempdir;

mod roots;

use super::{
    CheckpointError, CheckpointKind, CheckpointManager, DiffSummary,
    gc::{
        DEFAULT_MAX_CHECKPOINTS, MIN_BUDGET_BYTES, RefEntry, RetentionLimits,
        format_checkpoint_ref, format_done_ref, parse_checkpoint_ref, parse_done_ref,
        pick_binary_ruler_victim, select_refs_to_prune,
    },
    git::{
        BASELINE_BYTES_FILE, calibrate_baseline_bytes, dir_size_bytes, fnv1a_64_hex,
        is_dangerous_root, read_or_init_baseline_bytes, remove_workspace_file,
        resolve_checkpoints_dir, workspace_hash,
    },
};

impl CheckpointManager {
    fn checkpoint(&self, hash: &str, seq: u64) -> jarvix_session::SessionCheckpoint {
        jarvix_session::SessionCheckpoint {
            id: "fixture".into(),
            project_id: self.project_id.clone(),
            roots: self.roots.clone(),
            kind: CheckpointKind::Turn,
            turn_seq: seq,
            history_len: 0,
            tree_hash: Some(hash.into()),
            label: String::new(),
            prompt: None,
            created_at: String::new(),
        }
    }

    fn restore_tree(
        &mut self,
        hash: &str,
        session: &str,
        seq: u64,
        now: i64,
    ) -> Result<(Option<String>, DiffSummary), CheckpointError> {
        let cp = self.checkpoint(hash, seq);
        let mut backup = None;
        let plan = self.restore(&cp, session, seq, now, |snapshot| {
            backup = Some(snapshot.tree_hash);
            Ok(())
        })?;
        Ok((backup, plan.diff))
    }
}
fn git_in(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn entry(session_id: &str, turn_seq: u64, kind: CheckpointKind, ordinal: u64) -> RefEntry {
    RefEntry {
        ref_name: format_checkpoint_ref(session_id, turn_seq, kind, ordinal),
        session_id: session_id.to_owned(),
        turn_seq,
        kind,
        ordinal,
    }
}

#[test]
fn tree_ids_require_a_full_hex_digest_and_broken_sequence_files_are_preserved() {
    for length in [40, 64] {
        assert!(super::valid_tree_hash(&"B".repeat(length)));
        assert!(!super::valid_tree_hash(&"g".repeat(length)));
    }
    assert!(!super::valid_tree_hash("abc"));
    let dir = tempdir().unwrap();
    let marker = dir.path().join("jarvix-turn-seq");
    fs::write(&marker, [0xff]).unwrap();
    assert!(super::git::next_global_turn_ordinal(dir.path()).is_err());
    assert_eq!(fs::read(marker).unwrap(), [0xff]);
}

#[test]
fn retention_limits_uses_baseline_plus_budget_without_fixed_upper_cap() {
    assert_eq!(MIN_BUDGET_BYTES, 67_108_864);
    let tiny = RetentionLimits::from_baseline_bytes(20 * 1024);
    assert_eq!(tiny.max_checkpoints, DEFAULT_MAX_CHECKPOINTS);
    assert_eq!(tiny.max_bytes, 20 * 1024 + 67_108_864);

    let medium = RetentionLimits::from_baseline_bytes(100 * 1024 * 1024);
    assert_eq!(medium.max_bytes, 300 * 1024 * 1024);

    let huge = RetentionLimits::from_baseline_bytes(2 * 1024 * 1024 * 1024);
    assert_eq!(huge.max_bytes, 6 * 1024 * 1024 * 1024);
}

#[test]
fn ref_formatting_and_parsing_roundtrip_and_reject_invalid_names() {
    let turn_ref = format_checkpoint_ref("sess-a", 3, CheckpointKind::Turn, 12);
    let parsed = parse_checkpoint_ref(&turn_ref).unwrap();
    assert_eq!(parsed.session_id, "sess-a");
    assert_eq!(parsed.turn_seq, 3);
    assert_eq!(parsed.kind, CheckpointKind::Turn);
    assert_eq!(parsed.ordinal, 12);

    let step_ref = format_checkpoint_ref("sess-a", 3, CheckpointKind::Step, 2);
    assert_eq!(
        parse_checkpoint_ref(&step_ref).unwrap().kind,
        CheckpointKind::Step
    );

    let backup_ref = format_checkpoint_ref("sess-a", 4, CheckpointKind::Backup, 13);
    assert_eq!(
        parse_checkpoint_ref(&backup_ref).unwrap().kind,
        CheckpointKind::Backup
    );

    let done_ref = format_done_ref("sess-a", 3);
    assert_eq!(parse_done_ref(&done_ref), Some(("sess-a".into(), 3)));

    for bad_cp in [
        "refs/heads/main",
        "refs/checkpoints//t1/turn-00000001",
        "refs/checkpoints/s/t0/turn-00000001",
        "refs/checkpoints/s/t1/turn-00000000",
        "refs/checkpoints/s/t1/unknown-00000001",
        "refs/checkpoints/s/t1/turn-00000001/extra",
        "refs/checkpoints/s/x1/turn-00000001",
    ] {
        assert!(
            parse_checkpoint_ref(bad_cp).is_none(),
            "expected None for {bad_cp}"
        );
    }

    for bad_done in [
        "refs/checkpoints/s/t1",
        "refs/checkpoint-done//t1",
        "refs/checkpoint-done/s/t0",
        "refs/checkpoint-done/s/t1/extra",
        "refs/checkpoint-done/s/x1",
    ] {
        assert!(
            parse_done_ref(bad_done).is_none(),
            "expected None for {bad_done}"
        );
    }
}

#[test]
fn binary_ruler_rolling_stream_converges_and_evicts_s0_cleanly() {
    assert_eq!(pick_binary_ruler_victim(&[], None), None);
    assert_eq!(pick_binary_ruler_victim(&[(1, 0)], None), None);
    assert_eq!(pick_binary_ruler_victim(&[(1, 0), (2, 1)], None), Some(0));
    assert_eq!(pick_binary_ruler_victim(&[(1, 0), (2, 1)], Some(0)), None);
    // Unsorted tie-break must still pick oldest (992); len=7 exercises k_max = len - 2 = 5 (vs len / 2 = 3).
    assert_eq!(
        pick_binary_ruler_victim(
            &[
                (1008, 5),
                (1007, 4),
                (1006, 3),
                (1004, 2),
                (1000, 1),
                (992, 0),
            ],
            None
        ),
        Some(0)
    );
    assert_eq!(
        pick_binary_ruler_victim(
            &[
                (16, 0),
                (24, 1),
                (28, 2),
                (30, 3),
                (31, 4),
                (32, 5),
                (33, 6),
            ],
            None
        ),
        Some(4)
    );

    let mut kept: Vec<(u64, usize)> = Vec::new();
    let cap = 5usize;
    for seq in 1..=1008u64 {
        kept.push((seq, seq as usize));
        if kept.len() > cap {
            let victim = pick_binary_ruler_victim(&kept, None).unwrap();
            kept.retain(|&(_, id)| id != victim);
        }
        if seq == 1000 || seq == 1008 {
            let dists: Vec<u64> = kept.iter().map(|&(ord, _)| seq - ord).rev().collect();
            assert_eq!(dists, vec![0, 1, 2, 4, 8], "at seq={seq}");
        }
        if seq == 1007 {
            let dists: Vec<u64> = kept.iter().map(|&(ord, _)| seq - ord).rev().collect();
            assert_eq!(dists, vec![0, 1, 3, 7, 15]);
        }
    }
    assert!(!kept.iter().any(|&(ord, _)| ord == 1));
}

#[test]
fn gc_does_nothing_under_limits_and_evicts_in_three_tier_binary_ruler_order() {
    let entries = vec![
        entry("s-old", 1, CheckpointKind::Turn, 1),
        entry("s-old", 1, CheckpointKind::Step, 1),
        entry("s-old", 1, CheckpointKind::Step, 2),
        entry("s-old", 1, CheckpointKind::Step, 3),
        entry("s-old", 1, CheckpointKind::Step, 4),
        entry("s-mid", 1, CheckpointKind::Turn, 2),
        entry("s-mid", 1, CheckpointKind::Step, 1),
        entry("s-mid", 1, CheckpointKind::Step, 2),
        entry("s-mid", 1, CheckpointKind::Step, 3),
        entry("s-act", 1, CheckpointKind::Turn, 3),
        entry("s-act", 1, CheckpointKind::Step, 1),
        entry("s-act", 1, CheckpointKind::Step, 2),
        entry("s-act", 1, CheckpointKind::Step, 3),
    ];
    let completed = HashSet::from([("s-old".to_owned(), 1u64)]);

    let under = select_refs_to_prune(
        &entries,
        &completed,
        Some(("s-act", 1)),
        500,
        RetentionLimits {
            max_checkpoints: 13,
            max_bytes: 500,
        },
    );
    assert!(under.delete_checkpoint_refs.is_empty());
    assert!(under.delete_done_refs.is_empty());

    // Overflow by 3: Tier 1a drains s-old's 3 non-latest steps via Binary Ruler (step 1, step 3, step 2).
    let plan3 = select_refs_to_prune(
        &entries,
        &completed,
        Some(("s-act", 1)),
        100,
        RetentionLimits {
            max_checkpoints: 10,
            max_bytes: 1_000,
        },
    );
    assert_eq!(
        plan3.delete_checkpoint_refs,
        vec![
            format_checkpoint_ref("s-old", 1, CheckpointKind::Step, 1),
            format_checkpoint_ref("s-old", 1, CheckpointKind::Step, 2),
            format_checkpoint_ref("s-old", 1, CheckpointKind::Step, 3),
        ]
    );
    assert!(plan3.delete_done_refs.is_empty());

    // Overflow by 4: Tier 1b clears s-old's last remaining step (step 4).
    let plan4 = select_refs_to_prune(
        &entries,
        &completed,
        Some(("s-act", 1)),
        100,
        RetentionLimits {
            max_checkpoints: 9,
            max_bytes: 1_000,
        },
    );
    assert_eq!(
        plan4.delete_checkpoint_refs[3],
        format_checkpoint_ref("s-old", 1, CheckpointKind::Step, 4)
    );

    // Overflow to cap=1: clears completed steps, thins incomplete turns (keeping newest step of each),
    // thins historical turns (keeping active turn anchor), and removes orphaned done ref for s-old.
    let plan_max = select_refs_to_prune(
        &entries,
        &completed,
        Some(("s-act", 1)),
        100,
        RetentionLimits {
            max_checkpoints: 1,
            max_bytes: 1_000,
        },
    );
    let deleted: HashSet<&str> = plan_max
        .delete_checkpoint_refs
        .iter()
        .map(String::as_str)
        .collect();
    assert!(!deleted.contains(format_checkpoint_ref("s-mid", 1, CheckpointKind::Step, 3).as_str()));
    assert!(!deleted.contains(format_checkpoint_ref("s-act", 1, CheckpointKind::Step, 3).as_str()));
    assert!(!deleted.contains(format_checkpoint_ref("s-act", 1, CheckpointKind::Turn, 3).as_str()));
    assert!(deleted.contains(format_checkpoint_ref("s-mid", 1, CheckpointKind::Step, 1).as_str()));
    assert!(deleted.contains(format_checkpoint_ref("s-act", 1, CheckpointKind::Step, 1).as_str()));
    assert!(deleted.contains(format_checkpoint_ref("s-old", 1, CheckpointKind::Turn, 1).as_str()));
    assert_eq!(plan_max.delete_done_refs, vec![format_done_ref("s-old", 1)]);

    // Inactive unfinished turn steps are evicted before active unfinished turn steps.
    let mid_pos = plan_max
        .delete_checkpoint_refs
        .iter()
        .position(|r| r == &format_checkpoint_ref("s-mid", 1, CheckpointKind::Step, 1))
        .unwrap();
    let act_pos = plan_max
        .delete_checkpoint_refs
        .iter()
        .position(|r| r == &format_checkpoint_ref("s-act", 1, CheckpointKind::Step, 1))
        .unwrap();
    assert!(mid_pos < act_pos);

    // Size overflow with count under cap drops ~25% batch of evictable refs.
    let size_plan = select_refs_to_prune(
        &entries,
        &completed,
        Some(("s-act", 1)),
        2_000,
        RetentionLimits {
            max_checkpoints: 100,
            max_bytes: 1_000,
        },
    );
    assert_eq!(size_plan.delete_checkpoint_refs.len(), 3);
}

#[test]
fn completed_turns_order_chronologically_across_sessions_by_turn_anchor_ordinal() {
    let entries = vec![
        entry("z-earlier", 1, CheckpointKind::Turn, 1),
        entry("z-earlier", 1, CheckpointKind::Step, 1),
        entry("z-earlier", 1, CheckpointKind::Step, 2),
        entry("a-later", 1, CheckpointKind::Turn, 2),
        entry("a-later", 1, CheckpointKind::Step, 1),
        entry("a-later", 1, CheckpointKind::Step, 2),
    ];
    let completed = HashSet::from([("z-earlier".to_owned(), 1), ("a-later".to_owned(), 1)]);
    let plan = select_refs_to_prune(
        &entries,
        &completed,
        None,
        100,
        RetentionLimits {
            max_checkpoints: 5,
            max_bytes: 1_000,
        },
    );
    assert_eq!(
        plan.delete_checkpoint_refs,
        vec![format_checkpoint_ref(
            "z-earlier",
            1,
            CheckpointKind::Step,
            1
        )]
    );
}

proptest! {
    #[test]
    fn gc_invariants_protect_anchors_and_never_delete_under_limits(
        specs in prop::collection::vec((0u8..3, 1u64..=3, 0u8..3), 1..25),
        max_checkpoints in 1usize..30,
        over_bytes in any::<bool>(),
    ) {
        let mut global_ord = 0u64;
        let mut step_ords = std::collections::HashMap::<(String, u64), u64>::new();
        let mut entries = Vec::new();
        let mut seen_turn = HashSet::new();

        for (sid_idx, turn_seq, kind_code) in specs {
            let sid = format!("s{sid_idx}");
            let kind = match kind_code {
                0 => CheckpointKind::Turn,
                1 => CheckpointKind::Step,
                _ => CheckpointKind::Backup,
            };
            if kind == CheckpointKind::Turn && !seen_turn.insert((sid.clone(), turn_seq)) {
                continue;
            }
            let ord = if kind == CheckpointKind::Step {
                let slot = step_ords.entry((sid.clone(), turn_seq)).or_insert(0);
                *slot += 1;
                *slot
            } else {
                global_ord += 1;
                global_ord
            };
            entries.push(entry(&sid, turn_seq, kind, ord));
        }
        prop_assume!(!entries.is_empty());

        let completed: HashSet<(String, u64)> = HashSet::from([("s0".to_owned(), 1)]);
        let active = Some(("s2", 1u64));
        let max_bytes = 1_000u64;
        let current_bytes = if over_bytes { 2_000 } else { 500 };

        let plan = select_refs_to_prune(
            &entries,
            &completed,
            active,
            current_bytes,
            RetentionLimits {
                max_checkpoints,
                max_bytes,
            },
        );

        let all_names: HashSet<&str> = entries.iter().map(|e| e.ref_name.as_str()).collect();
        let deleted: HashSet<&str> = plan.delete_checkpoint_refs.iter().map(String::as_str).collect();
        for name in &deleted {
            prop_assert!(all_names.contains(name));
        }

        if entries.len() <= max_checkpoints && !over_bytes {
            prop_assert!(plan.delete_checkpoint_refs.is_empty());
        }

        // Active turn anchor is never evicted.
        for e in &entries {
            if e.kind == CheckpointKind::Turn && e.session_id == "s2" && e.turn_seq == 1 {
                prop_assert!(!deleted.contains(e.ref_name.as_str()));
            }
        }

        // Newest step of every unfinished turn is never evicted.
        let mut max_unfinished_step = std::collections::HashMap::<(String, u64), u64>::new();
        for e in &entries {
            if e.kind == CheckpointKind::Step && !completed.contains(&(e.session_id.clone(), e.turn_seq)) {
                max_unfinished_step
                    .entry((e.session_id.clone(), e.turn_seq))
                    .and_modify(|m| *m = (*m).max(e.ordinal))
                    .or_insert(e.ordinal);
            }
        }
        for e in &entries {
            if e.kind == CheckpointKind::Step
                && max_unfinished_step.get(&(e.session_id.clone(), e.turn_seq)) == Some(&e.ordinal)
            {
                prop_assert!(!deleted.contains(e.ref_name.as_str()));
            }
        }

        // Newest Turn/Backup overall is never evicted.
        if let Some(max_tb) = entries
            .iter()
            .filter(|e| matches!(e.kind, CheckpointKind::Turn | CheckpointKind::Backup))
            .map(|e| e.ordinal)
            .max()
        {
            for e in &entries {
                if matches!(e.kind, CheckpointKind::Turn | CheckpointKind::Backup) && e.ordinal == max_tb {
                    prop_assert!(!deleted.contains(e.ref_name.as_str()));
                }
            }
        }
    }
}

#[test]
fn shadow_git_captures_dedups_diffs_restores_and_preserves_project_git_and_ignored_files() {
    let ws = tempdir().unwrap();
    let cp_root = tempdir().unwrap();
    git_in(ws.path(), &["init", "--quiet"]);
    git_in(ws.path(), &["config", "user.email", "dev@example.com"]);
    git_in(ws.path(), &["config", "user.name", "Dev"]);

    fs::write(ws.path().join(".gitignore"), ".env\n").unwrap();
    fs::write(ws.path().join(".env"), "SECRET=keep-me\n").unwrap();
    fs::write(ws.path().join("app.txt"), "v1\n").unwrap();
    fs::write(ws.path().join("keep.txt"), "unchanged\n").unwrap();
    fs::write(ws.path().join("remove_later.txt"), "will be deleted\n").unwrap();
    git_in(
        ws.path(),
        &[
            "add",
            ".gitignore",
            "app.txt",
            "keep.txt",
            "remove_later.txt",
        ],
    );
    git_in(ws.path(), &["commit", "-m", "initial", "--quiet"]);
    let head_before = git_in(ws.path(), &["rev-parse", "HEAD"]);

    // Stage an unrelated change in the project's own git index to prove shadow git never touches it.
    fs::write(ws.path().join("staged.txt"), "staged-v1\n").unwrap();
    git_in(ws.path(), &["add", "staged.txt"]);
    let staged_before = git_in(ws.path(), &["diff", "--cached", "--name-only"]);
    assert_eq!(staged_before, "staged.txt");

    let mut mgr =
        CheckpointManager::with_roots(ws.path().to_path_buf(), cp_root.path().to_path_buf());
    let turn_tree = mgr.capture_turn("sess-1", 1, 1_700_000_000_000).unwrap();
    assert!(mgr.tree_exists(&turn_tree));

    // Read-only step (no disk changes) deduplicates to None.
    assert_eq!(
        mgr.capture_step_if_changed("sess-1", 1, 1_700_000_001_000),
        None
    );

    // Mutate workspace: modify app.txt, delete remove_later.txt, add nested/new.txt, change .env.
    fs::write(ws.path().join("app.txt"), "v2\n").unwrap();
    fs::remove_file(ws.path().join("remove_later.txt")).unwrap();
    fs::create_dir_all(ws.path().join("nested").join("deep")).unwrap();
    fs::write(
        ws.path().join("nested").join("deep").join("new.txt"),
        "added\n",
    )
    .unwrap();
    fs::write(ws.path().join(".env"), "SECRET=user-updated\n").unwrap();

    let step_tree = mgr
        .capture_step_if_changed("sess-1", 1, 1_700_000_002_000)
        .unwrap();
    assert_ne!(step_tree, turn_tree);

    let diff = mgr.diff_between(&turn_tree, &step_tree).unwrap();
    assert_eq!(
        diff,
        DiffSummary {
            added: 1,
            modified: 1,
            deleted: 1,
        }
    );
    assert_eq!(diff.format_compact(), "3 files (+1 ~1 -1)");
    assert_eq!(DiffSummary::default().format_compact(), "no file changes");
    assert_eq!(
        DiffSummary {
            added: 1,
            modified: 0,
            deleted: 0,
        }
        .format_compact(),
        "1 file (+1)"
    );

    // Restore back to Turn 1: creates a backup, removes added file + empty parent dirs,
    // restores modified & deleted files, preserves .env and project's own .git HEAD & index.
    let (backup_tree, restored_diff) = mgr
        .restore_tree(&turn_tree, "sess-1", 1, 1_700_000_003_000)
        .unwrap();
    let backup_tree = backup_tree.expect("expected backup snapshot before overwrite");
    assert_eq!(restored_diff, diff);
    assert_eq!(
        fs::read_to_string(ws.path().join("app.txt")).unwrap(),
        "v1\n"
    );
    assert_eq!(
        fs::read_to_string(ws.path().join("remove_later.txt")).unwrap(),
        "will be deleted\n"
    );
    assert!(!ws.path().join("nested").exists());
    assert_eq!(
        fs::read_to_string(ws.path().join(".env")).unwrap(),
        "SECRET=user-updated\n"
    );
    assert_eq!(git_in(ws.path(), &["rev-parse", "HEAD"]), head_before);
    assert_eq!(
        git_in(ws.path(), &["diff", "--cached", "--name-only"]),
        "staged.txt"
    );

    // Restoring to same tree is a no-op with no backup created.
    let (no_backup, empty_diff) = mgr
        .restore_tree(&turn_tree, "sess-1", 1, 1_700_000_004_000)
        .unwrap();
    assert!(no_backup.is_none());
    assert!(empty_diff.is_empty());

    // Restoring to backup cleanly undoes the rewind.
    let (undo_backup, _) = mgr
        .restore_tree(&backup_tree, "sess-1", 2, 1_700_000_005_000)
        .unwrap();
    assert!(undo_backup.is_some());
    assert_eq!(
        fs::read_to_string(ws.path().join("app.txt")).unwrap(),
        "v2\n"
    );
    assert!(!ws.path().join("remove_later.txt").exists());
    assert_eq!(
        fs::read_to_string(ws.path().join("nested").join("deep").join("new.txt")).unwrap(),
        "added\n"
    );

    assert!(matches!(
        mgr.restore_tree(
            "0000000000000000000000000000000000000000",
            "sess-1",
            3,
            1_700_000_006_000
        ),
        Err(CheckpointError::SnapshotMissing)
    ));

    // Verify SHADOW_EXCLUDES (target/) is written during init and excludes build artifacts.
    fs::create_dir_all(ws.path().join("target")).unwrap();
    fs::write(ws.path().join("target").join("artifact.bin"), "ignored").unwrap();
    assert_eq!(
        mgr.capture_step_if_changed("sess-1", 1, 1_700_000_007_000),
        None
    );

    // Verify set_last_tree_hash seeds dedup on a fresh manager and clear_active_step_turn disables active capture.
    let mut resumed_mgr =
        CheckpointManager::with_roots(ws.path().to_path_buf(), cp_root.path().to_path_buf());
    let cur = resumed_mgr.capture_current_tree().unwrap();
    resumed_mgr.set_last_tree_hash(Some(cur));
    assert_eq!(
        resumed_mgr.capture_step_if_changed("sess-1", 1, 1_700_000_008_000),
        None
    );
    resumed_mgr
        .capture_turn("sess-1", 9, 1_700_000_009_000)
        .unwrap();
    fs::write(ws.path().join("app.txt"), "v3\n").unwrap();
    assert!(
        resumed_mgr
            .capture_active_step_if_changed(1_700_000_010_000)
            .is_some()
    );
    resumed_mgr.clear_active_step_turn();
    fs::write(ws.path().join("app.txt"), "v4\n").unwrap();
    assert_eq!(
        resumed_mgr.capture_active_step_if_changed(1_700_000_011_000),
        None
    );
}

#[test]
fn prune_stale_with_limits_deletes_excess_refs_and_calibrates_baseline_when_floor_exceeds_limit() {
    let ws = tempdir().unwrap();
    let cp_root = tempdir().unwrap();
    fs::write(ws.path().join("file.txt"), "0").unwrap();

    let mut mgr =
        CheckpointManager::with_roots(ws.path().to_path_buf(), cp_root.path().to_path_buf());
    for turn in 1..=5u64 {
        fs::write(ws.path().join("file.txt"), format!("turn-{turn}")).unwrap();
        mgr.capture_turn("s1", turn, 1_700_000_000_000 + turn as i64 * 1_000)
            .unwrap();
        fs::write(ws.path().join("file.txt"), format!("turn-{turn}-step")).unwrap();
        mgr.capture_step_if_changed("s1", turn, 1_700_000_000_500 + turn as i64 * 1_000)
            .unwrap();
        mgr.mark_turn_completed("s1", turn, 1_700_000_000_900 + turn as i64 * 1_000);
    }

    // Exercise 2 steps in same turn, turn change on same session, and session change on same turn_seq.
    fs::write(ws.path().join("file.txt"), "turn-5-step-2").unwrap();
    mgr.capture_step_if_changed("s1", 5, 1_700_000_005_600)
        .unwrap();
    fs::write(ws.path().join("file.txt"), "turn-6-step-1").unwrap();
    mgr.capture_step_if_changed("s1", 6, 1_700_000_006_100)
        .unwrap();
    fs::write(ws.path().join("file.txt"), "s2-turn-6-step-1").unwrap();
    mgr.capture_step_if_changed("s2", 6, 1_700_000_006_200)
        .unwrap();

    let shadow_dir = cp_root
        .path()
        .join(format!("{}.git", workspace_hash(ws.path())));
    let all_step_refs = git_in(
        &shadow_dir,
        &["for-each-ref", "--format=%(refname)", "refs/checkpoints/"],
    );
    assert!(all_step_refs.contains("refs/checkpoints/s1/t5/step-00000001"));
    assert!(all_step_refs.contains("refs/checkpoints/s1/t5/step-00000002"));
    assert!(all_step_refs.contains("refs/checkpoints/s1/t6/step-00000001"));
    assert!(all_step_refs.contains("refs/checkpoints/s2/t6/step-00000001"));

    let removed = mgr
        .prune_stale_with_limits(
            None,
            RetentionLimits {
                max_checkpoints: 3,
                max_bytes: u64::MAX,
            },
        )
        .unwrap();
    assert_eq!(removed, 10);

    // Equal current_bytes == max_bytes must NOT trigger baseline calibration.
    fs::write(shadow_dir.join(BASELINE_BYTES_FILE), "1").unwrap();
    let exact_bytes = dir_size_bytes(&shadow_dir);
    assert_eq!(
        mgr.prune_stale_with_limits(
            None,
            RetentionLimits {
                max_checkpoints: 100,
                max_bytes: exact_bytes,
            },
        )
        .unwrap(),
        0
    );
    assert_eq!(
        fs::read_to_string(shadow_dir.join(BASELINE_BYTES_FILE))
            .unwrap()
            .trim(),
        "1"
    );

    // Force size overflow with max_bytes=1 until only protected anchor remains, triggering baseline calibration.
    let _ = mgr
        .prune_stale_with_limits(
            None,
            RetentionLimits {
                max_checkpoints: 100,
                max_bytes: 1,
            },
        )
        .unwrap();
    let calibrated: u64 = fs::read_to_string(shadow_dir.join(BASELINE_BYTES_FILE))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(
        calibrated > 1,
        "expected baseline to calibrate upward from 1, got {calibrated}"
    );

    // Populate > DEFAULT_MAX_CHECKPOINTS refs quickly and verify prune_stale uses default cap.
    let seed_commit = git_in(
        &shadow_dir,
        &[
            "for-each-ref",
            "--count=1",
            "--format=%(objectname)",
            "refs/checkpoints/",
        ],
    );
    let mut batch = String::new();
    for ord in 10..=112u64 {
        batch.push_str(&format!(
            "update refs/checkpoints/s-bulk/t{ord}/turn-{ord:08} {seed_commit}\n"
        ));
    }
    let mut updater = Command::new("git")
        .current_dir(&shadow_dir)
        .args(["update-ref", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    use std::io::Write as _;
    updater
        .stdin
        .take()
        .unwrap()
        .write_all(batch.as_bytes())
        .unwrap();
    assert!(updater.wait().unwrap().success());
    let default_removed = mgr.prune_stale(None).unwrap();
    assert!(
        default_removed >= 3,
        "expected default prune_stale to trim >100 refs, got {default_removed}"
    );
}

#[test]
fn dangerous_root_detection_blocks_home_and_root_and_workspace_hash_is_stable() {
    let home = tempdir().unwrap();
    let project = home.path().join("repo");
    fs::create_dir_all(&project).unwrap();

    assert!(is_dangerous_root(home.path(), Some(home.path())));
    assert!(!is_dangerous_root(&project, Some(home.path())));
    let fs_root = project.ancestors().last().unwrap();
    assert!(is_dangerous_root(fs_root, Some(home.path())));
    assert!(matches!(
        CheckpointManager::for_workspace(fs_root).capture_current_tree(),
        Err(CheckpointError::Unavailable)
    ));

    assert_eq!(
        resolve_checkpoints_dir(Some(OsStr::new("")), Some(home.path())),
        Some(home.path().join(".jarvix").join("checkpoints"))
    );
    assert_eq!(
        resolve_checkpoints_dir(Some(OsStr::new("custom-home")), Some(home.path())),
        Some(Path::new("custom-home").join("checkpoints"))
    );
    assert_eq!(resolve_checkpoints_dir(None, None), None);

    assert_eq!(fnv1a_64_hex("abc"), "e71fa2190541574b");
    let h1 = workspace_hash(&project);
    let h2 = workspace_hash(&project);
    assert_eq!(h1.len(), 16);
    assert_eq!(h1, h2);
    assert_ne!(h1, workspace_hash(home.path()));

    // Verify traversal protection and baseline read/init/calibration boundaries.
    let outside = home.path().join("outside.txt");
    fs::write(&outside, "keep").unwrap();
    remove_workspace_file(&project, "../outside.txt").unwrap();
    assert!(outside.is_file());

    let bl_dir = tempdir().unwrap();
    fs::write(bl_dir.path().join("blob.bin"), vec![0u8; 2048]).unwrap();
    let initial = read_or_init_baseline_bytes(bl_dir.path());
    assert!(initial >= 2048);
    let marker = bl_dir.path().join(BASELINE_BYTES_FILE);
    fs::write(&marker, "0").unwrap();
    assert!(read_or_init_baseline_bytes(bl_dir.path()) >= 2048);
    fs::write(&marker, "5000\n").unwrap();
    assert_eq!(read_or_init_baseline_bytes(bl_dir.path()), 5000);
    calibrate_baseline_bytes(bl_dir.path(), 5000);
    assert_eq!(fs::read_to_string(&marker).unwrap(), "5000\n");
    calibrate_baseline_bytes(bl_dir.path(), 9000);
    assert_eq!(fs::read_to_string(&marker).unwrap(), "9000");
}

#[test]
fn for_workspace_scopes_to_cwd_directly_and_delete_session_refs_cleans_only_target() {
    let repo = tempdir().unwrap();
    let sub = repo.path().join("sub");
    fs::create_dir_all(&sub).unwrap();
    fs::create_dir(repo.path().join(".git")).unwrap();
    fs::write(sub.join("a.txt"), "v1\n").unwrap();

    // for_workspace uses sub directly without climbing to parent .git.
    let scoped = CheckpointManager::for_workspace(&sub);
    let scoped_dir = scoped.shadow_dir.as_deref().unwrap();
    assert!(
        scoped_dir
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name == format!("{}.git", workspace_hash(&sub))),
        "expected shadow dir hashed from cwd sub, got {}",
        scoped_dir.display()
    );
    assert_ne!(workspace_hash(&sub), workspace_hash(repo.path()));

    let cp_root = tempdir().unwrap();
    let mut mgr = CheckpointManager::with_roots(sub.clone(), cp_root.path().to_path_buf());
    assert_eq!(mgr.delete_session_refs("s1").unwrap(), 0);

    assert!(mgr.capture_turn("s1", 1, 1_700_000_001_000).is_some());
    fs::write(sub.join("a.txt"), "v2\n").unwrap();
    assert!(
        mgr.capture_step_if_changed("s1", 1, 1_700_000_002_000)
            .is_some()
    );
    mgr.mark_turn_completed("s1", 1, 1_700_000_003_000);

    assert!(mgr.capture_turn("s10", 1, 1_700_000_004_000).is_some());
    mgr.mark_turn_completed("s10", 1, 1_700_000_005_000);

    assert_eq!(mgr.delete_session_refs("missing").unwrap(), 0);
    let deleted = mgr.delete_session_refs("s1").unwrap();
    assert_eq!(deleted, 3);
    assert_eq!(mgr.delete_session_refs("s1").unwrap(), 0);

    let shadow_dir = mgr.shadow_dir.as_deref().unwrap().to_path_buf();
    let remaining = mgr.list_checkpoint_refs(&shadow_dir).unwrap();
    assert_eq!(remaining.entries.len(), 1);
    assert_eq!(remaining.entries[0].session_id, "s10");
    let remaining_done = remaining.completed_turns;
    assert!(remaining_done.contains(&("s10".to_owned(), 1)));
    assert!(!remaining_done.contains(&("s1".to_owned(), 1)));

    let fs_root = sub.ancestors().last().unwrap();
    assert_eq!(
        CheckpointManager::for_workspace(fs_root)
            .delete_session_refs("s1")
            .unwrap(),
        0
    );
}
