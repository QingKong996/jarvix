use ratatui::style::{Color, Modifier, Style};

pub(super) const RULE: Color = Color::Rgb(56, 56, 62);
pub(super) const BORDER: Color = Color::Rgb(74, 74, 82);
pub(super) const BORDER_MUTED: Color = Color::Rgb(52, 52, 58);

pub(super) const RAIL_USER: Color = Color::Rgb(152, 152, 160);
pub(super) const RAIL_THINKING: Color = Color::Rgb(74, 74, 82);
pub(super) const RAIL_ERROR: Color = Color::Rgb(212, 212, 218);

pub(super) const INK_STRONG: Color = Color::Rgb(236, 236, 240);
pub(super) const INK: Color = Color::Rgb(204, 204, 210);
pub(super) const INK_MUTED: Color = Color::Rgb(136, 136, 144);
pub(super) const INK_DIM: Color = Color::Rgb(92, 92, 100);

pub(super) const WORDMARK: [Color; 5] = [
    Color::Rgb(186, 186, 194),
    Color::Rgb(166, 166, 174),
    Color::Rgb(146, 146, 154),
    Color::Rgb(126, 126, 134),
    Color::Rgb(106, 106, 114),
];

pub(super) fn wordmark_line(row: usize) -> Style {
    let color = WORDMARK[row.min(WORDMARK.len() - 1)];
    Style::new().fg(color)
}

pub(super) fn brand() -> Style {
    Style::new().fg(INK_STRONG).add_modifier(Modifier::BOLD)
}

pub(super) fn body() -> Style {
    Style::new().fg(INK)
}

pub(super) fn muted() -> Style {
    Style::new().fg(INK_MUTED)
}

pub(super) fn dim() -> Style {
    Style::new().fg(INK_DIM)
}

pub(super) fn notice() -> Style {
    Style::new().fg(INK_STRONG).add_modifier(Modifier::BOLD)
}

pub(super) fn user_line() -> Style {
    Style::new().fg(INK_STRONG)
}

pub(super) fn user_rail() -> Style {
    Style::new().fg(RAIL_USER)
}

pub(super) fn thinking_rail() -> Style {
    Style::new().fg(RAIL_THINKING)
}

pub(super) fn error_rail() -> Style {
    Style::new().fg(RAIL_ERROR)
}

pub(super) fn error_title() -> Style {
    Style::new().fg(INK_STRONG).add_modifier(Modifier::BOLD)
}

pub(super) fn composer_border(busy: bool) -> Style {
    Style::new().fg(if busy { BORDER_MUTED } else { BORDER })
}

pub(super) fn composer_prompt(busy: bool) -> Style {
    Style::new().fg(if busy { INK_DIM } else { INK_STRONG })
}

pub(super) fn editor_cursor() -> Style {
    Style::new().fg(INK_STRONG).add_modifier(Modifier::REVERSED)
}

pub(super) fn editor_selection() -> Style {
    Style::new().fg(INK_MUTED).add_modifier(Modifier::REVERSED)
}

pub(super) fn scrollbar_track() -> Style {
    Style::new().fg(RULE)
}

pub(super) fn scrollbar_thumb() -> Style {
    Style::new().fg(INK_MUTED)
}

pub(super) fn card_border(is_error: bool) -> Style {
    Style::new().fg(if is_error { RAIL_ERROR } else { BORDER })
}

pub(super) fn card_divider() -> Style {
    Style::new().fg(RULE)
}

pub(super) fn card_badge(is_error: bool) -> Style {
    let style = Style::new().fg(INK_STRONG);
    if is_error {
        style.add_modifier(Modifier::BOLD)
    } else {
        style
    }
}

pub(super) fn card_status(running: bool, is_error: bool) -> Style {
    if is_error {
        error_title()
    } else if running {
        muted()
    } else {
        dim()
    }
}
