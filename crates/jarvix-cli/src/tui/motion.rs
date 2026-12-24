use std::time::Duration;

use ratatui::{Frame, layout::Rect};
use tachyonfx::{CellFilter, Effect, EffectRenderer, Interpolation, fx};

use super::theme;

const TRANSCRIPT_ENTER_MS: u32 = 240;
const ACTIVITY_PULSE_MS: u32 = 900;

pub(super) fn title_spinner(elapsed: Duration) -> &'static str {
    const FRAMES: [&str; 8] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧"];
    FRAMES[(elapsed.as_millis() / 100 % FRAMES.len() as u128) as usize]
}

#[derive(Default)]
pub(super) struct Motion {
    rendered_landing: bool,
    transcript_enter: Option<Effect>,
    activity_pulse: Option<Effect>,
}

impl Motion {
    pub(super) fn is_running(&self) -> bool {
        self.transcript_enter.is_some() || self.activity_pulse.is_some()
    }

    pub(super) fn start_activity(&mut self) {
        self.activity_pulse = Some(
            fx::repeating(fx::ping_pong(fx::fade_to_fg(
                theme::INK_DIM,
                (ACTIVITY_PULSE_MS, Interpolation::SineInOut),
            )))
            .with_filter(CellFilter::NonEmpty),
        );
    }

    pub(super) fn stop_activity(&mut self) {
        self.activity_pulse = None;
    }

    pub(super) fn record_landing(&mut self) {
        self.rendered_landing = true;
    }

    pub(super) fn process_transcript_enter(&mut self, frame: &mut Frame, area: Rect, dt: Duration) {
        if std::mem::take(&mut self.rendered_landing) {
            self.transcript_enter = Some(
                fx::fade_from_fg(theme::RULE, (TRANSCRIPT_ENTER_MS, Interpolation::CubicOut))
                    .with_filter(CellFilter::NonEmpty),
            );
        }
        process_effect(&mut self.transcript_enter, frame, area, dt);
    }

    pub(super) fn process_activity(&mut self, frame: &mut Frame, area: Rect, dt: Duration) {
        process_effect(&mut self.activity_pulse, frame, area, dt);
    }
}

fn process_effect(slot: &mut Option<Effect>, frame: &mut Frame, area: Rect, dt: Duration) {
    let Some(effect) = slot.as_mut() else {
        return;
    };
    if area.is_empty() {
        *slot = None;
        return;
    }
    frame.render_effect(effect, area, dt);
    if effect.done() {
        *slot = None;
    }
}
