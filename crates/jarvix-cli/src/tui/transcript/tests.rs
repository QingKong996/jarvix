#[test]
fn hit_targets_include_the_last_cell_and_skip_partial_wide_graphemes() {
    use super::*;

    let mut row = TranscriptRow {
        line: Line::from("a文b"),
        text: None,
        selectable_spans: None,
    };
    assert!(row.hit_targets(4).is_empty());
    row.text = Some(TextPosition {
        block: BlockId {
            exchange: 0,
            slot: BlockSlot::Prompt,
        },
        byte: 0,
    });
    let targets = row.hit_targets(3);
    assert_eq!(targets.len(), 2);
    assert_eq!(targets[1].columns, 1..3);
    assert_eq!(targets[1].bytes, 1..4);
    assert_eq!(row.hit_targets(2).len(), 1);
    row.line = Line::default();
    assert!(row.hit_targets(4).is_empty());
}
