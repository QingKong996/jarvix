use super::{Block, Session};
use jarvix_transport::ForkPoint;
use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

#[cfg(test)]
mod tests;

impl Session {
    pub(crate) fn set_fork_points(&mut self, points: &[ForkPoint]) {
        self.fork_indices = Arc::new(assistant_fork_indices(&self.main.transcript.0, points));
    }
}

fn is_turn_boundary(block: &Block) -> bool {
    match block {
        Block::User(_) => true,
        Block::Notice(body) => {
            matches!(body.as_str(), "· Goal started" | "· Continuing goal")
                || body.starts_with("· Message from ")
                || body.starts_with("· Subagent ")
                || (body.starts_with("· ") && body.ends_with(" updates from subagents"))
        }
        _ => false,
    }
}

struct TurnCandidate<'a> {
    block_idx: usize,
    reply: &'a [Arc<Block>],
    aborted: bool,
}

impl TurnCandidate<'_> {
    fn words(&self) -> impl Iterator<Item = &str> {
        self.reply
            .iter()
            .filter_map(|block| match block.as_ref() {
                Block::Markdown(body) => Some(body.as_str()),
                _ => None,
            })
            .flat_map(str::split_whitespace)
    }
}

fn match_candidates_reverse(
    candidates: &[TurnCandidate<'_>],
    points: &[(usize, &str)],
    skip_aborted: bool,
) -> BTreeMap<usize, usize> {
    let mut matched = BTreeMap::new();
    let mut remaining = candidates
        .iter()
        .rev()
        .filter(|c| !skip_aborted || !c.aborted);
    for &(msg_idx, preview) in points.iter().rev() {
        if let Some(candidate) = remaining.find(|c| c.words().eq(preview.split(' '))) {
            matched.insert(candidate.block_idx, msg_idx);
        } else if skip_aborted {
            break;
        } else {
            return match_partial(candidates, points);
        }
    }
    matched
}

fn match_partial(
    candidates: &[TurnCandidate<'_>],
    points: &[(usize, &str)],
) -> BTreeMap<usize, usize> {
    let mut positions: HashMap<String, Vec<usize>> = HashMap::new();
    for candidate in candidates {
        positions
            .entry(candidate.words().collect::<Vec<_>>().join(" "))
            .or_default()
            .push(candidate.block_idx);
    }
    let mut cursor = usize::MAX;
    let mut matched = BTreeMap::new();
    for &(msg_idx, preview) in points.iter().rev() {
        let Some(indices) = positions.get(preview) else {
            continue;
        };
        let count = indices.partition_point(|&index| index < cursor);
        if count > 0 {
            cursor = indices[count - 1];
            matched.insert(cursor, msg_idx);
        }
    }
    matched
}

fn assistant_fork_indices(
    blocks: &[Arc<Block>],
    fork_points: &[ForkPoint],
) -> BTreeMap<usize, usize> {
    let points: Vec<(usize, &str)> = fork_points
        .iter()
        .filter_map(|point| Some((point.message_index?, point.preview.as_str())))
        .collect();
    if points.is_empty() {
        return BTreeMap::new();
    }

    let mut candidates = Vec::new();
    let mut turn_start = 0usize;
    while turn_start < blocks.len() {
        let mut turn_end = turn_start + 1;
        while turn_end < blocks.len() && !is_turn_boundary(blocks[turn_end].as_ref()) {
            turn_end += 1;
        }
        let slice = &blocks[turn_start..turn_end];
        let after_tool = slice
            .iter()
            .rposition(|b| matches!(b.as_ref(), Block::Tool(_)))
            .map_or(0, |pos| pos + 1);
        let reply = &slice[after_tool..];
        if let Some(offset) = reply
            .iter()
            .rposition(|b| matches!(b.as_ref(), Block::Markdown(body) if !body.trim().is_empty()))
        {
            let rel_md = after_tool + offset;
            let aborted = slice[rel_md + 1..].iter().any(|b| {
                matches!(b.as_ref(), Block::Error(_))
                    || matches!(b.as_ref(), Block::Notice(s) if s == "Interrupted")
            });
            candidates.push(TurnCandidate {
                block_idx: turn_start + rel_md,
                reply,
                aborted,
            });
        }
        turn_start = turn_end;
    }

    if candidates.len() != points.len() {
        let matched = match_candidates_reverse(&candidates, &points, true);
        if matched.len() == points.len() {
            return matched;
        }
    }
    match_candidates_reverse(&candidates, &points, false)
}
