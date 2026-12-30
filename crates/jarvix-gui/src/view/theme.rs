use crate::state::ThemePreference;
use nsh_core::{platform::Appearance, prelude::*};
use nsh_ui::theme::{
    ScopeTokens, ThemeAppearance,
    semantic::{BORDER, CARD},
    theme,
};
use std::sync::LazyLock;

pub(super) const UI_FONT: &str = "Inter, SF Pro Text, Segoe UI Variable Text, Segoe UI, PingFang SC, Microsoft YaHei UI, Noto Sans SC, sans-serif";
pub(super) const MONO_FONT: &str = "Hack, JetBrains Mono, Cascadia Mono, SF Mono, Menlo, Consolas, PingFang SC, Microsoft YaHei UI, Noto Sans SC, monospace";
pub(super) const CHAT_FONT_SIZE: f32 = 14.;
pub(super) const CHAT_LINE_HEIGHT: f32 = 22.;

pub(super) fn nsh_appearance(pref: ThemePreference) -> Appearance {
    match pref {
        ThemePreference::System => Appearance::System,
        ThemePreference::Light => Appearance::Light,
        ThemePreference::Dark => Appearance::Dark,
    }
}

pub(super) fn theme_appearance(pref: ThemePreference) -> Option<ThemeAppearance> {
    match pref {
        ThemePreference::System => None,
        ThemePreference::Light => Some(ThemeAppearance::Light),
        ThemePreference::Dark => Some(ThemeAppearance::Dark),
    }
}

fn is_dark_mode() -> bool {
    match use_context::<Memo<ThemePreference>>().map(|m| m.get()) {
        Some(ThemePreference::Light) => false,
        Some(ThemePreference::Dark) => true,
        Some(ThemePreference::System) | None => dark(),
    }
}

pub(super) fn resolve_color(color: AdaptiveColor) -> Hsla {
    if is_dark_mode() {
        color.dark
    } else {
        color.light
    }
}

pub(super) fn card_surface(el: View) -> View {
    let t = theme();
    el.rounded(px(8.))
        .border(px(1.))
        .border_color(move || t.color(BORDER))
        .bg(move || t.color(CARD))
}

pub(super) static GITHUB_THEME: LazyLock<ScopeTokens> = LazyLock::new(|| {
    ScopeTokens::new()
        .set_light_dark("background", "#ffffff", "#1c1c1f")
        .set_light_dark("foreground", "#1f2328", "#e6e6e8")
        .set_light_dark("sidebar", "#f6f8fa", "#161618")
        .set_light_dark("sidebar-foreground", "#1f2328", "#e6e6e8")
        .set_light_dark("card", "#ffffff", "#222226")
        .set_light_dark("card-foreground", "#1f2328", "#e6e6e8")
        .set_light_dark("popover", "#ffffff", "#26262b")
        .set_light_dark("popover-foreground", "#1f2328", "#e6e6e8")
        .set_light_dark("secondary", "#f6f8fa", "#242428")
        .set_light_dark("secondary-foreground", "#1f2328", "#e6e6e8")
        .set_light_dark("muted", "#eff1f3", "#242428")
        .set_light_dark("muted-foreground", "#656d76", "#8b8b92")
        .set_light_dark("accent", "#eaeef2", "#36363e")
        .set_light_dark("accent-foreground", "#1f2328", "#e6e6e8")
        .set_light_dark("sidebar-accent", "#eaeef2", "#242428")
        .set_light_dark("sidebar-accent-foreground", "#1f2328", "#e6e6e8")
        .set_light_dark("border", "#d0d7de", "#323238")
        .set_light_dark("sidebar-border", "#d0d7de", "#28282e")
        .set_light_dark("input", "#d0d7de", "#323238")
        .set_light_dark("primary", "#1f2328", "#e6e6e8")
        .set_light_dark("primary-foreground", "#ffffff", "#161618")
        .set_light_dark("sidebar-primary", "#1f2328", "#e6e6e8")
        .set_light_dark("sidebar-primary-foreground", "#ffffff", "#161618")
        .set_light_dark("ring", "#656d76", "#8b8b92")
        .set_light_dark("sidebar-ring", "#656d76", "#8b8b92")
        .set_light_dark("info", "#57606a", "#8b8b92")
        .set_light_dark("success", "#1a7f37", "#3fb950")
        .set_light_dark("warning", "#9a6700", "#d29922")
        .set_light_dark("destructive", "#cf222e", "#f85149")
        .set_light_dark("tabs-line-indicator", "#1f2328", "#e6e6e8")
        .set("button-outline-shadow", "0")
        .set("card-shadow", "0")
        .set("checkbox-shadow", "0")
        .set("command-shadow", "0")
        .set("dialog-shadow", "0")
        .set("input-shadow", "0")
        .set("popover-shadow", "0")
        .set("radio-group-item-shadow", "0")
        .set("selection-bar-shadow", "0")
        .set("sheet-shadow", "0")
        .set("slider-thumb-shadow", "0")
        .set("switch-shadow", "0")
        .set("tabs-trigger-selected-shadow", "0")
        .set("toast-shadow", "0")
        .set("toggle-outline-shadow", "0")
        .set("radius", "8px")
        .set("font-weight-medium", "400")
        .set("icon-size-xs", "14px")
        .set("icon-size-sm", "16px")
        .set("icon-size-md", "16px")
        .set("icon-size-lg", "16px")
        .set("button-round-radius", "9999px")
});
