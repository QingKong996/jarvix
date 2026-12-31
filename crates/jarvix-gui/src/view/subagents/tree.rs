use super::*;
use std::collections::BTreeMap;

pub(super) struct Branch {
    pub anchor: (f32, f32),
    pub children: Vec<usize>,
}

pub(super) fn layout(width: f32, parents: &BTreeMap<String, String>) -> (GraphLayout, Vec<Branch>) {
    let indices: BTreeMap<_, _> = parents
        .keys()
        .enumerate()
        .map(|(index, id)| (id, index))
        .collect();
    let parents: Vec<_> = parents
        .values()
        .map(|parent| indices.get(parent).copied())
        .collect();
    by_parent(width, &parents)
}

fn flat(width: f32, count: usize) -> (GraphLayout, Vec<Branch>) {
    let layout = graph_layout(width, count);
    let branches = if count == 0 {
        Vec::new()
    } else {
        vec![Branch {
            anchor: layout.anchor,
            children: (0..count).collect(),
        }]
    };
    (layout, branches)
}

fn by_parent(width: f32, parents: &[Option<usize>]) -> (GraphLayout, Vec<Branch>) {
    let root = parents.len();
    if parents.iter().all(Option::is_none) {
        return flat(width, root);
    }
    let mut children = vec![Vec::new(); root + 1];
    for (child, parent) in parents.iter().enumerate() {
        children[parent.unwrap_or(root)].push(child);
    }
    let mut order = Vec::with_capacity(root + 1);
    let mut stack = vec![(root, 0)];
    while let Some((node, depth)) = stack.pop() {
        order.push((node, depth));
        stack.extend(children[node].iter().rev().map(|&child| (child, depth + 1)));
    }
    if order.len() != root + 1 {
        return flat(width, root);
    }

    let mut leaves = vec![1usize; root + 1];
    for &(node, _) in order.iter().rev() {
        if !children[node].is_empty() {
            leaves[node] = children[node].iter().map(|&child| leaves[child]).sum();
        }
    }
    let stacked = leaves[root] as f32 * COLUMN_STEP > width;
    let levels = order.iter().map(|&(_, depth)| depth).max().unwrap_or(1) as f32;
    let indent = ((width - CHILD_WIDTH - 24.) / levels).min(36.);
    let left = (width - CHILD_WIDTH - levels * indent) * 0.5;
    let mut starts = vec![0.; root + 1];
    starts[root] = (width - leaves[root] as f32 * COLUMN_STEP) * 0.5;
    let mut rects = vec![
        NodeRect {
            x: 0.,
            y: 0.,
            w: CHILD_WIDTH,
            h: CHILD_HEIGHT
        };
        root + 1
    ];
    rects[root].w = MAIN_WIDTH;
    rects[root].h = MAIN_HEIGHT;
    let mut height = MIN_CANVAS_HEIGHT;
    for (row, &(node, depth)) in order.iter().enumerate() {
        let rect = &mut rects[node];
        if stacked {
            rect.x = left + depth as f32 * indent;
            rect.y = MAIN_Y + row as f32 * (CHILD_HEIGHT + 20.);
        } else {
            let mut next = starts[node];
            for &child in &children[node] {
                starts[child] = next;
                next += leaves[child] as f32 * COLUMN_STEP;
            }
            rect.x = starts[node] + (leaves[node] as f32 * COLUMN_STEP - rect.w) * 0.5;
            rect.y = MAIN_Y + depth as f32 * (CHILD_HEIGHT + 56.);
        }
        height = height.max(rect.y + rect.h + 36.);
    }

    let anchor = |rect: NodeRect| {
        if stacked {
            (rect.x + indent * 0.4, rect.y + rect.h)
        } else {
            rect.bottom_center()
        }
    };
    let edges = parents
        .iter()
        .enumerate()
        .map(|(index, parent)| {
            let from = anchor(rects[parent.unwrap_or(root)]);
            let child = rects[index];
            if stacked {
                EdgeGeometry::side(from.0, child.left_center())
            } else {
                EdgeGeometry::down((from.0, from.1 + STEM_GAP), child.top_center())
            }
        })
        .collect();
    let branches = children
        .into_iter()
        .enumerate()
        .filter(|(_, children)| !children.is_empty())
        .map(|(node, children)| Branch {
            anchor: anchor(rects[node]),
            children,
        })
        .collect();
    let main = rects.pop().expect("tree has a main agent");
    (
        GraphLayout {
            width,
            height,
            main,
            anchor: anchor(main),
            children: rects,
            edges,
        },
        branches,
    )
}

#[cfg(test)]
mod tests;
