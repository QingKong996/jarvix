use super::*;

#[test]
fn branches_connect_to_their_own_parent_at_all_widths() {
    // Stored IDs can put a child before its parent in display order.
    let parents = [Some(3), Some(0), None, None, Some(1), Some(0), Some(2)];
    for width in [300., 420., 648., 1080.] {
        let (layout, branches) = by_parent(width, &parents);
        let mut seen = vec![0; parents.len()];
        for branch in &branches {
            for &index in &branch.children {
                seen[index] += 1;
                let child = layout.children[index];
                let parent = parents[index].map_or(layout.main, |i| layout.children[i]);
                assert!(child.x >= 0. && child.x + child.w <= width);
                assert_eq!(child.w, CHILD_WIDTH);
                assert!(child.y > parent.y + parent.h);
                assert!(child.y + child.h <= layout.height);
                assert_eq!(branch.anchor.1, parent.y + parent.h);
                assert!((parent.x..parent.x + parent.w).contains(&branch.anchor.0));
                let edge = layout.edges[index];
                assert_eq!(edge.from.0, branch.anchor.0);
                assert!(edge.from.1 >= branch.anchor.1);
                if width < 648. {
                    assert_eq!(edge.to, child.left_center());
                    assert!(edge.from.0 < child.x);
                } else {
                    assert_eq!(edge.to, child.top_center());
                }
                for other in &layout.children[..index] {
                    assert!(
                        child.x + child.w <= other.x
                            || other.x + other.w <= child.x
                            || child.y + child.h <= other.y
                            || other.y + other.h <= child.y
                    );
                }
            }
        }
        assert_eq!(seen, vec![1; parents.len()]);
    }
}

#[test]
fn cyclic_saved_parent_data_still_displays_every_card() {
    let (layout, branches) = by_parent(420., &[Some(1), Some(0), None]);
    assert_eq!(layout.children.len(), 3);
    assert_eq!(branches[0].children, [0, 1, 2]);
}
