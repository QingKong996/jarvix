use std::collections::{BTreeMap, HashMap, HashSet};

use super::CheckpointKind;

pub(super) const CHECKPOINTS_REF_PREFIX: &str = "refs/checkpoints/";
pub(super) const DONE_REF_PREFIX: &str = "refs/checkpoint-done/";

pub(crate) const DEFAULT_MAX_CHECKPOINTS: usize = 100;
pub(crate) const MIN_BUDGET_BYTES: u64 = 64 * 1024 * 1024;
pub(crate) const BUDGET_MULTIPLIER: u64 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RetentionLimits {
    pub(crate) max_checkpoints: usize,
    pub(crate) max_bytes: u64,
}

impl RetentionLimits {
    pub(crate) fn from_baseline_bytes(baseline_bytes: u64) -> Self {
        let budget = baseline_bytes
            .saturating_mul(BUDGET_MULTIPLIER)
            .max(MIN_BUDGET_BYTES);
        Self {
            max_checkpoints: DEFAULT_MAX_CHECKPOINTS,
            max_bytes: baseline_bytes.saturating_add(budget),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RefEntry {
    pub(crate) ref_name: String,
    pub(crate) session_id: String,
    pub(crate) turn_seq: u64,
    pub(crate) kind: CheckpointKind,
    pub(crate) ordinal: u64,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct PrunePlan {
    pub(crate) delete_checkpoint_refs: Vec<String>,
    pub(crate) delete_done_refs: Vec<String>,
}

pub(crate) fn format_checkpoint_ref(
    session_id: &str,
    turn_seq: u64,
    kind: CheckpointKind,
    ordinal: u64,
) -> String {
    format!(
        "{CHECKPOINTS_REF_PREFIX}{session_id}/t{turn_seq}/{}-{ordinal:08}",
        kind.as_str()
    )
}

pub(crate) fn format_done_ref(session_id: &str, turn_seq: u64) -> String {
    format!("{DONE_REF_PREFIX}{session_id}/t{turn_seq}")
}

pub(crate) fn parse_checkpoint_ref(ref_name: &str) -> Option<RefEntry> {
    let rest = ref_name.strip_prefix(CHECKPOINTS_REF_PREFIX)?;
    let mut segments = rest.split('/');
    let session_id = segments.next()?;
    let turn_part = segments.next()?;
    let leaf = segments.next()?;
    if session_id.is_empty() || segments.next().is_some() {
        return None;
    }
    let turn_seq = turn_part.strip_prefix('t')?.parse::<u64>().ok()?;
    if turn_seq == 0 {
        return None;
    }
    let (kind_raw, ord_raw) = leaf.split_once('-')?;
    let kind = CheckpointKind::parse(kind_raw)?;
    let ordinal = ord_raw.parse::<u64>().ok()?;
    if ordinal == 0 {
        return None;
    }
    Some(RefEntry {
        ref_name: ref_name.to_owned(),
        session_id: session_id.to_owned(),
        turn_seq,
        kind,
        ordinal,
    })
}

pub(crate) fn parse_done_ref(ref_name: &str) -> Option<(String, u64)> {
    let rest = ref_name.strip_prefix(DONE_REF_PREFIX)?;
    let (session_id, tail) = rest.split_once('/')?;
    if session_id.is_empty() || tail.contains('/') {
        return None;
    }
    let turn_seq = tail.strip_prefix('t')?.parse::<u64>().ok()?;
    if turn_seq == 0 {
        return None;
    }
    Some((session_id.to_owned(), turn_seq))
}

pub(crate) fn pick_binary_ruler_victim(
    items: &[(u64, usize)],
    protected: Option<usize>,
) -> Option<usize> {
    if items.len() < 2 {
        return None;
    }
    let latest = items.iter().map(|&(ord, _)| ord).max()?;
    let k_max = (items.len() - 2).min(62) as u32;
    let mut best: Option<(u128, u128, u64, usize)> = None;
    for &(ord, id) in items {
        if ord >= latest || Some(id) == protected {
            continue;
        }
        let dist = u128::from(latest - ord);
        let level = ord.trailing_zeros().min(k_max);
        let period = 1u128 << level;
        let replace = match best {
            None => true,
            Some((best_dist, best_period, best_ord, _)) => {
                let lhs = dist.saturating_mul(best_period);
                let rhs = best_dist.saturating_mul(period);
                lhs > rhs || (lhs == rhs && ord < best_ord)
            }
        };
        if replace {
            best = Some((dist, period, ord, id));
        }
    }
    best.map(|(_, _, _, id)| id)
}

pub(crate) fn select_refs_to_prune(
    entries: &[RefEntry],
    completed_turns: &HashSet<(String, u64)>,
    active_turn: Option<(&str, u64)>,
    current_bytes: u64,
    limits: RetentionLimits,
) -> PrunePlan {
    let count_overflow = entries.len().saturating_sub(limits.max_checkpoints);
    let size_overflow = current_bytes > limits.max_bytes;
    if count_overflow == 0 && !size_overflow {
        return PrunePlan::default();
    }

    type OrdinalItems = Vec<(u64, usize)>;

    let mut turn_anchor_ord: HashMap<(&str, u64), u64> = HashMap::new();
    let mut completed_steps: BTreeMap<(u64, &str, u64), OrdinalItems> = BTreeMap::new();
    let mut incomplete_steps: BTreeMap<(bool, u64, &str, u64), OrdinalItems> = BTreeMap::new();
    let mut turn_entries: OrdinalItems = Vec::new();
    let mut active_turn_anchor: Option<usize> = None;

    for entry in entries {
        if entry.kind == CheckpointKind::Turn {
            turn_anchor_ord
                .entry((entry.session_id.as_str(), entry.turn_seq))
                .or_insert(entry.ordinal);
        }
    }

    for (idx, entry) in entries.iter().enumerate() {
        let key = (entry.session_id.as_str(), entry.turn_seq);
        let is_active = active_turn == Some(key);
        match entry.kind {
            CheckpointKind::Step => {
                let anchor_ord = turn_anchor_ord.get(&key).copied().unwrap_or(u64::MAX);
                if completed_turns.contains(&(entry.session_id.clone(), entry.turn_seq)) {
                    completed_steps
                        .entry((anchor_ord, key.0, key.1))
                        .or_default()
                        .push((entry.ordinal, idx));
                } else {
                    incomplete_steps
                        .entry((is_active, anchor_ord, key.0, key.1))
                        .or_default()
                        .push((entry.ordinal, idx));
                }
            }
            CheckpointKind::Turn | CheckpointKind::Backup => {
                if entry.kind == CheckpointKind::Turn && is_active {
                    active_turn_anchor = Some(idx);
                }
                turn_entries.push((entry.ordinal, idx));
            }
        }
    }

    let mut eviction_order: Vec<usize> = Vec::new();

    let mut completed_tail_steps: Vec<usize> = Vec::new();
    for mut steps in completed_steps.into_values() {
        drain_binary_ruler(&mut steps, None, &mut eviction_order);
        if let Some(&(_, idx)) = steps.first() {
            completed_tail_steps.push(idx);
        }
    }
    eviction_order.extend(completed_tail_steps);

    for mut steps in incomplete_steps.into_values() {
        drain_binary_ruler(&mut steps, None, &mut eviction_order);
    }

    drain_binary_ruler(&mut turn_entries, active_turn_anchor, &mut eviction_order);

    let size_target = if size_overflow && !eviction_order.is_empty() {
        eviction_order.len().div_ceil(4)
    } else {
        0
    };
    let target = count_overflow.max(size_target).min(eviction_order.len());

    let mut deleted = vec![false; entries.len()];
    let mut delete_checkpoint_refs = Vec::with_capacity(target);
    for &idx in eviction_order.iter().take(target) {
        deleted[idx] = true;
        delete_checkpoint_refs.push(entries[idx].ref_name.clone());
    }

    let mut kept_turns: HashSet<(&str, u64)> = HashSet::new();
    for (idx, entry) in entries.iter().enumerate() {
        if !deleted[idx] {
            kept_turns.insert((entry.session_id.as_str(), entry.turn_seq));
        }
    }

    let mut delete_done_refs: Vec<String> = completed_turns
        .iter()
        .filter(|(session_id, turn_seq)| {
            let key = (session_id.as_str(), *turn_seq);
            active_turn != Some(key) && !kept_turns.contains(&key)
        })
        .map(|(session_id, turn_seq)| format_done_ref(session_id, *turn_seq))
        .collect();
    delete_done_refs.sort();

    PrunePlan {
        delete_checkpoint_refs,
        delete_done_refs,
    }
}

fn drain_binary_ruler(
    items: &mut Vec<(u64, usize)>,
    protected: Option<usize>,
    out: &mut Vec<usize>,
) {
    while let Some(victim) = pick_binary_ruler_victim(items, protected) {
        out.push(victim);
        items.retain(|&(_, id)| id != victim);
    }
}
