use nsh_core::{element::ImageSrc, prelude::*};

const PANEL_LEFT_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect width="18" height="18" x="3" y="3" rx="2"/><path d="M9 3v18"/></svg>"#;
const PANEL_RIGHT_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect width="18" height="18" x="3" y="3" rx="2"/><path d="M15 3v18"/></svg>"#;
const SUBAGENTS_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect x="16" y="16" width="6" height="6" rx="1"/><rect x="2" y="16" width="6" height="6" rx="1"/><rect x="9" y="2" width="6" height="6" rx="1"/><path d="M5 16v-3a1 1 0 0 1 1-1h12a1 1 0 0 1 1 1v3"/><path d="M12 12V8"/></svg>"#;
const ARROW_UP_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m5 12 7-7 7 7"/><path d="M12 19V5"/></svg>"#;

fn icon(markup: &'static str, side: f32) -> Svg {
    svg(move || ImageSrc::svg_markup(markup))
        .w(px(side))
        .h(px(side))
        .flex_shrink_0()
        .accessibility_elements_hidden(true)
}

pub(super) fn panel_left_icon(side: f32) -> Svg {
    icon(PANEL_LEFT_SVG, side)
}

pub(super) fn panel_right_icon(side: f32) -> Svg {
    icon(PANEL_RIGHT_SVG, side)
}

pub(super) fn subagents_icon(side: f32) -> Svg {
    icon(SUBAGENTS_SVG, side)
}

pub(super) fn arrow_up_icon(side: f32) -> Svg {
    icon(ARROW_UP_SVG, side)
}
