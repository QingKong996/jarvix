#[test]
fn wrapping_keeps_line_offsets_and_clips_styles_at_utf8_boundaries() {
    use super::*;

    let plain = "ab \n中 cd ";
    let strong = Style::default().fg(ratatui::style::Color::Green);
    let styles = [
        (0..4, Style::default()),
        (4..7, strong),
        (7..plain.len(), Style::default()),
    ];
    let lines: Vec<_> = wrapped_spans(plain, &styles, 40).collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0], (0, vec![Span::raw("ab")]));
    assert_eq!(
        lines[1],
        (4, vec![Span::styled("中", strong), Span::raw(" cd")])
    );
    assert_eq!(
        slice_styled_spans(plain, 4..7, &styles),
        [Span::styled("中", strong)]
    );
    let trailing = "last  ";
    let style = [(0..trailing.len(), strong)];
    assert_eq!(
        wrapped_spans(trailing, &style, 10).next().unwrap().1,
        [Span::styled("last", strong)]
    );
}
