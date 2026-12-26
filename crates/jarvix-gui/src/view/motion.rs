use nsh_core::{
    element::{ImageSrc, LayoutTransition, Spring},
    prelude::*,
};
use nsh_ui::theme::{
    semantic::{DESTRUCTIVE, MUTED_FOREGROUND},
    theme,
};
use std::time::Duration;

const CHEVRON_RIGHT_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m9 18 6-6-6-6"/></svg>"#;
const CHEVRON_DOWN_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m6 9 6 6 6-6"/></svg>"#;

pub(super) fn rotating_chevron_down(open: Memo<bool>) -> AnyElement {
    let t = theme();
    transform_transition(
        svg(|| ImageSrc::svg_markup(CHEVRON_DOWN_SVG))
            .w(px(14.))
            .h(px(14.))
            .flex_shrink_0()
            .accessibility_elements_hidden(true)
            .text_color(move || t.color(MUTED_FOREGROUND))
            .rotate(move || if open.get() { deg(180.0) } else { deg(0.0) }),
        200.0,
    )
    .into_element()
}

pub(super) fn rotating_chevron(open: Memo<bool>, error: bool) -> AnyElement {
    let t = theme();
    transform_transition(
        svg(|| ImageSrc::svg_markup(CHEVRON_RIGHT_SVG))
            .w(px(14.))
            .h(px(14.))
            .flex_shrink_0()
            .accessibility_elements_hidden(true)
            .text_color(move || {
                if error {
                    t.color(DESTRUCTIVE).opacity(0.8)
                } else {
                    t.color(MUTED_FOREGROUND)
                }
            })
            .rotate(move || if open.get() { deg(90.0) } else { deg(0.0) }),
        160.0,
    )
    .into_element()
}

pub(super) fn ms(base_ms: f32) -> f32 {
    if reduce_motion() { 0.0 } else { base_ms }
}

pub(super) fn spring(response_ms: f32) -> LayoutTransition {
    LayoutTransition::spring(Spring::new(response_ms))
}

pub(super) fn animate_region(region: ElementRef, response_ms: f32) {
    if !reduce_motion() {
        region.animate_layout(spring(response_ms));
    }
}

pub(super) fn color_transition<E: Styled>(el: E) -> E {
    el.transition_colors()
        .duration(|| ms(140.0))
        .ease_bezier(0.2, 0.8, 0.2, 1.0)
}

pub(super) fn all_transition<E: Styled>(el: E, base_ms: f32) -> E {
    el.transition_all()
        .duration(move || ms(base_ms))
        .ease_bezier(0.2, 0.8, 0.2, 1.0)
}

pub(super) fn transform_transition<E: Styled>(el: E, base_ms: f32) -> E {
    el.transition_transform()
        .duration(move || ms(base_ms))
        .ease_bezier(0.2, 0.8, 0.2, 1.0)
}

pub(super) fn enter_fade<E: Element>(el: E, duration_ms: f32) -> E {
    if reduce_motion() {
        return el;
    }
    let m = motion();
    let _ = m.play(
        MotionSpec::new(
            KeyframeTiming::new(duration_ms).easing(Easing::Bezier(0.2, 0.8, 0.2, 1.0)),
        )
        .values(MotionChannel::Opacity, [0.0, 1.0]),
    );
    el.bind_motion(&m)
}

pub(super) fn enter_slide_up<E: Element>(el: E, duration_ms: f32) -> E {
    if reduce_motion() {
        return el;
    }
    let m = motion();
    let _ = m.play(
        MotionSpec::new(
            KeyframeTiming::new(duration_ms).easing(Easing::Bezier(0.2, 0.8, 0.2, 1.0)),
        )
        .values(MotionChannel::Opacity, [0.0, 1.0])
        .values(MotionChannel::TranslateY, [6.0, 0.0]),
    );
    el.bind_motion(&m)
}

pub(super) fn enter_slide_right<E: Element>(el: E, duration_ms: f32) -> E {
    if reduce_motion() {
        return el;
    }
    let m = motion();
    let _ = m.play(
        MotionSpec::new(
            KeyframeTiming::new(duration_ms).easing(Easing::Bezier(0.2, 0.8, 0.2, 1.0)),
        )
        .values(MotionChannel::Opacity, [0.0, 1.0])
        .values(MotionChannel::TranslateX, [14.0, 0.0]),
    );
    el.bind_motion(&m)
}

pub(super) fn pulse_running() -> Memo<bool> {
    computed(|| !reduce_motion() && !nsh_ui::foundation::motion::loops_paused())
}

pub(super) fn breathing_pulse() -> KeyframeAnimation {
    KeyframeAnimation::new(Keyframes::Pulse)
        .duration(1800.0)
        .easing([0.4, 0.0, 0.6, 1.0])
}

pub(super) fn disclosure_panel(
    open: Memo<bool>,
    content: impl Fn() -> AnyElement + 'static,
) -> AnyElement {
    let initial = untracked(|| open.get());
    let mounted = signal(initial);
    let shown = stored(initial);
    let generation = stored(0u64);
    let region = element_ref();

    effect(move || {
        let is_open = open.get();
        untracked(|| {
            if shown.replace(is_open) == is_open {
                return;
            }
            let current = generation.get().wrapping_add(1);
            generation.replace(current);
            let animated = !reduce_motion();
            let layout_motion = spring(180.0);
            if animated {
                region.animate_layout(layout_motion);
            }
            if is_open || !animated {
                mounted.set(is_open);
                return;
            }
            let run = layout_motion.run_ms();
            let wait_ms = if run.is_finite() {
                run.clamp(0.0, 2000.0) as u64
            } else {
                220
            };
            set_timeout(Duration::from_millis(wait_ms), move || {
                if generation.get() == current {
                    mounted.set(false);
                }
            });
        });
    });

    let panel = view()
        .element_ref(&region)
        .w_full()
        .overflow_hidden()
        .accessibility_elements_hidden(move || !open.get())
        .style_with(move |s| {
            if open.get() {
                s.opacity(1.0)
            } else {
                s.h(px(0.0))
                    .opacity(0.0)
                    .pointer_events(PointerEvents::None)
            }
        })
        .child(when(move || mounted.get(), content));

    all_transition(panel, 160.0).into_element()
}
