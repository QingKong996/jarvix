#[test]
fn measuring_caches_only_the_tail_until_earlier_blocks_are_visible() {
    use super::super::{BlockContent, BlockId, BlockSlot};
    use super::*;

    let mut layout = TranscriptLayout::default();
    let mut cache = MarkdownCache::default();
    let mut blocks: Vec<_> = (0..3)
        .map(|i| TranscriptBlock {
            id: BlockId {
                exchange: i,
                slot: BlockSlot::Notice,
            },
            content: BlockContent::Notice("row"),
            indent: 0,
        })
        .collect();
    assert_eq!(layout.measure(&blocks, 60, &mut cache), 5);
    assert!(layout.blocks[0].rendered.is_none());
    assert!(layout.blocks[1].rendered.is_none());
    assert!(layout.blocks[2].rendered.is_some());
    let mut visible = vec![];
    layout.visible_lines(&blocks, 0..1, 60, &mut cache, &mut visible);
    assert!(layout.blocks[0].rendered.is_some());
    assert!(layout.blocks[2].rendered.is_none());
    blocks[0].content = BlockContent::Notice("changed");
    layout.measure(&blocks, 60, &mut cache);
    assert!(layout.blocks[0].rendered.is_some());
}
