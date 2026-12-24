use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::Style,
    text::{Line, Span},
    widgets::{Block, BorderType, Padding, Paragraph},
};

use crate::tui::{
    composer,
    state::{Activity, BtwCloseConfirm, BtwPanel, CompletionMenu},
    theme,
};

const MIN_SPLIT_WIDTH: u16 = 72;
const MIN_THREE_PANE_WIDTH: u16 = 110;
const MIN_BORDERED_WIDTH: u16 = 6;
const MIN_BORDERED_HEIGHT: u16 = 3;

pub(super) fn allows_subagents_sidebar(total_width: u16, btw_open: bool) -> bool {
    !btw_open || total_width >= MIN_THREE_PANE_WIDTH
}

pub(super) fn split_width(avail_width: u16, btw_open: bool) -> u16 {
    if !btw_open || avail_width < MIN_SPLIT_WIDTH {
        return 0;
    }
    if avail_width >= 100 {
        (avail_width.saturating_mul(45) / 100).clamp(36, 68)
    } else {
        avail_width.saturating_sub(1) / 2
    }
}

pub(super) fn render(
    frame: &mut Frame,
    area: Rect,
    btw: &mut BtwPanel,
    gap_height: u16,
    completion: Option<&CompletionMenu>,
) {
    if area.width < 8 || area.height < 4 {
        btw.clear_areas();
        return;
    }
    btw.reset_hit_boxes();
    btw.area = area;

    let [header_row, sep_row, body] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(1),
    ])
    .areas(area);

    render_header(frame, header_row, btw);
    frame.render_widget(
        Line::styled(
            "─".repeat(usize::from(sep_row.width)),
            Style::new().fg(theme::RULE),
        ),
        sep_row,
    );

    if let Some(confirm) = btw.confirm_close {
        let confirm_height =
            if body.height > MIN_BORDERED_HEIGHT && body.width >= MIN_BORDERED_WIDTH {
                MIN_BORDERED_HEIGHT
            } else {
                1
            };
        let effective_gap = if body.height > confirm_height + gap_height {
            gap_height
        } else {
            0
        };
        let [transcript_area, _, confirm_area] = Layout::vertical([
            Constraint::Min(1),
            Constraint::Length(effective_gap),
            Constraint::Length(confirm_height),
        ])
        .areas(body);
        btw.transcript.render(
            frame,
            transcript_area,
            &btw.exchanges,
            btw.submit_error.as_deref(),
        );
        render_close_confirm(frame, confirm_area, confirm, btw);
        return;
    }

    let max_composer_height = body.height.saturating_sub(gap_height + 1).max(1);
    let composer_height = composer::height(&btw.input, body.width, max_composer_height);
    let effective_gap = if body.height > composer_height + gap_height {
        gap_height
    } else {
        0
    };
    let [transcript_area, _, composer_area] = Layout::vertical([
        Constraint::Min(1),
        Constraint::Length(effective_gap),
        Constraint::Length(composer_height),
    ])
    .areas(body);

    btw.transcript.render(
        frame,
        transcript_area,
        &btw.exchanges,
        btw.submit_error.as_deref(),
    );
    btw.input.set_cursor_style(if btw.focused {
        theme::editor_cursor()
    } else {
        Style::default()
    });
    composer::render(
        frame,
        composer_area,
        &btw.input,
        !btw.focused || btw.is_running(),
        &btw.model_label,
        btw.model_options.reasoning_effort,
        None,
    );
    if let Some(menu) = completion {
        super::render_completion_popup(frame, body, composer_area, menu, false);
    }
}

fn render_header(frame: &mut Frame, area: Rect, btw: &mut BtwPanel) {
    let close_label = "[×]";
    let close_width = Span::raw(close_label).width() as u16;
    let title_style = if btw.focused {
        theme::brand()
    } else {
        theme::muted()
    };
    let close_style = if btw.focused {
        theme::muted()
    } else {
        theme::dim()
    };

    let mut left_spans = vec![Span::styled("btw", title_style)];
    if let Some(activity) = btw.activity() {
        let label = match activity {
            Activity::Waiting => " · Waiting…".to_owned(),
            Activity::Thinking => " · Thinking…".to_owned(),
            Activity::Streaming => " · Generating…".to_owned(),
            Activity::Retrying {
                attempt,
                max_attempts,
                delay_secs,
            } => format!(" · Retrying ({attempt}/{max_attempts}) in {delay_secs}s…"),
            Activity::RunningTool | Activity::Compacting => " · Working…".to_owned(),
        };
        left_spans.push(Span::styled(label, theme::muted()));
    }

    if area.width > close_width + 4 {
        let [left, right] =
            Layout::horizontal([Constraint::Min(1), Constraint::Length(close_width)]).areas(area);
        frame.render_widget(Line::from(left_spans), left);
        frame.render_widget(Line::styled(close_label, close_style), right);
        btw.close_button_area = right;
    } else {
        frame.render_widget(Line::from(left_spans), area);
    }
}

fn render_close_confirm(
    frame: &mut Frame,
    area: Rect,
    confirm: BtwCloseConfirm,
    btw: &mut BtwPanel,
) {
    if area.is_empty() {
        return;
    }
    let bordered = area.height >= MIN_BORDERED_HEIGHT && area.width >= MIN_BORDERED_WIDTH;
    let inner = if bordered {
        let block = Block::bordered()
            .border_type(BorderType::Rounded)
            .padding(Padding::horizontal(1))
            .border_style(theme::composer_border(false));
        let inner = block.inner(area);
        frame.render_widget(block, area);
        inner
    } else {
        area
    };
    if inner.is_empty() {
        return;
    }

    let prompt = "Close btw?  ";
    let cancel = "[Cancel]";
    let gap = "  ";
    let confirm_text = "[Confirm]";
    let prompt_w = Span::raw(prompt).width() as u16;
    let cancel_w = Span::raw(cancel).width() as u16;
    let gap_w = Span::raw(gap).width() as u16;
    let confirm_w = Span::raw(confirm_text).width() as u16;

    let cancel_style = if confirm.confirm_focused {
        theme::dim()
    } else {
        theme::brand()
    };
    let confirm_style = theme::danger(confirm.confirm_focused);

    let mut spans = Vec::new();
    let mut x = inner.x;
    if prompt_w + cancel_w + gap_w + confirm_w <= inner.width {
        spans.push(Span::styled(prompt, theme::user_line()));
        x = x.saturating_add(prompt_w);
    }
    if x + cancel_w <= inner.right() {
        btw.cancel_button_area = Rect::new(x, inner.y, cancel_w, 1);
    }
    spans.push(Span::styled(cancel, cancel_style));
    x = x.saturating_add(cancel_w);
    spans.push(Span::raw(gap));
    x = x.saturating_add(gap_w);
    if x + confirm_w <= inner.right() {
        btw.confirm_button_area = Rect::new(x, inner.y, confirm_w, 1);
    }
    spans.push(Span::styled(confirm_text, confirm_style));

    frame.render_widget(Paragraph::new(Line::from(spans)), inner);
}
