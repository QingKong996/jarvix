use super::subagents::*;

fn rects_overlap(a: NodeRect, b: NodeRect) -> bool {
    a.x < b.x + b.w && a.x + a.w > b.x && a.y < b.y + b.h && a.y + a.h > b.y
}

#[test]
fn graph_layout_positions_nodes_without_overlap_and_matches_anchors() {
    for count in [0, 1, 2, 3, 6] {
        let layout = graph_layout(443.0, count);
        assert_eq!(layout.children.len(), count);
        assert_eq!(layout.edges.len(), count);
        assert!(layout.main.x >= 0.0);
        assert!(layout.main.x + layout.main.w <= layout.width);
        assert!(layout.height >= 320.0);

        let main_bottom = layout.main.bottom_center();
        for (i, child) in layout.children.iter().enumerate() {
            assert!(child.x >= 0.0);
            assert!(child.x + child.w <= layout.width);
            assert!(child.y + child.h <= layout.height);
            assert!(!rects_overlap(layout.main, *child));
            for other in &layout.children[i + 1..] {
                assert!(!rects_overlap(*child, *other));
            }
            assert_eq!(layout.edges[i].from, main_bottom);
            assert_eq!(layout.edges[i].to, child.top_center());
        }
    }

    let three = graph_layout(443.0, 3);
    assert!(three.edges[0].trunk_y.is_none());
    assert!(three.edges[1].trunk_y.is_none());
    assert!(three.edges[2].trunk_y.is_some());
    assert!((three.children[2].top_center().0 - three.main.bottom_center().0).abs() < 0.01);
}
