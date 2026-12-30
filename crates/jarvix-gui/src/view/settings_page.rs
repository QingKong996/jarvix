use super::{format::*, motion, settings_providers, settings_tabs, *};
use jarvix_transport::{
    ReasoningEffort,
    models::{ModelChoice, ModelRole, ModelsSnapshot},
};
use nsh_ui::{
    IconName, SelectElement, SelectItem, SelectValue, label, scroll_area, select, switch,
    theme::{
        semantic::{
            BACKGROUND, FOREGROUND, MUTED_FOREGROUND, SIDEBAR, SIDEBAR_ACCENT,
            SIDEBAR_ACCENT_FOREGROUND, SIDEBAR_BORDER, SIDEBAR_FOREGROUND, WARNING,
        },
        theme,
    },
    tooltip,
};

#[cfg(test)]
mod tests;

pub(super) fn pane(state: Snapshot, pending_delete: PendingDelete) -> AnyElement {
    let t = theme();
    let win = desktop::current_window();
    let locale = computed(move || state.with(|st| st.locale));
    let busy = computed(move || state.with(|st| st.settings.loading));
    let active_tab = computed(move || {
        state.with(|st| match st.overlay {
            Some(Overlay::Settings { tab }) => tab,
            _ => SettingsTab::General,
        })
    });
    let switching = preview(state);
    let provider_mode = signal(settings_providers::RightPane::Overview);
    effect(move || {
        if active_tab.get() != SettingsTab::Providers
            && provider_mode.get_untracked() != settings_providers::RightPane::Overview
        {
            provider_mode.set(settings_providers::RightPane::Overview);
        }
    });

    let win_left = win.clone();
    let nav = view()
        .w(px(f32::from(SidebarWidths::default().left)))
        .flex_shrink_0()
        .h_full()
        .flex_col()
        .bg(move || t.color(SIDEBAR))
        .text_color(move || t.color(SIDEBAR_FOREGROUND))
        .child(
            view()
                .h(px(TITLE_BAR_HEIGHT))
                .pl(move || px(14.) + win_left.title_bar().left)
                .pr(px(12.))
                .flex_row()
                .items_center()
                .window_drag(true)
                .child(view().window_drag(false).child(dynamic(move || {
                    let s = locale.get().strings();
                    button()
                        .variant(ButtonVariant::Ghost)
                        .size(Size::Sm)
                        .icon(Some(IconName::ChevronLeft))
                        .on_press(move |_: &_| dispatch(Action::Overlay(None)))
                        .child(text(s.back))
                }))),
        )
        .child(dynamic(move || {
            let s = locale.get().strings();
            let current = switching
                .get()
                .map_or_else(|| active_tab.get(), |(_, tab)| tab);
            let items = [
                (SettingsTab::General, s.tab_general),
                (SettingsTab::Models, s.tab_models),
                (SettingsTab::Providers, s.tab_providers),
                (SettingsTab::Skills, s.tab_skills),
                (SettingsTab::Archived, s.archived),
            ];
            let mut col = view().flex_col().px(px(12.)).py(px(6.)).gap(px(2.));
            for (tab, title) in items {
                let selected = current == tab;
                col = col.child(motion::color_transition(
                    view()
                        .w_full()
                        .px(px(12.))
                        .py(px(8.))
                        .rounded(px(6.))
                        .border(px(1.))
                        .border_color(move || {
                            if selected {
                                t.color(SIDEBAR_BORDER)
                            } else {
                                t.color(SIDEBAR).opacity(0.0)
                            }
                        })
                        .cursor_pointer()
                        .when(selected, |v| {
                            v.bg(move || t.color(SIDEBAR_ACCENT))
                                .text_color(move || t.color(SIDEBAR_ACCENT_FOREGROUND))
                        })
                        .when(!selected, |v| {
                            v.hover(move |st| st.bg(move || t.color(SIDEBAR_ACCENT).opacity(0.55)))
                        })
                        .on_press(move || {
                            dispatch_preview(switching, tab, Action::OpenSettings(tab))
                        })
                        .child(text(title).text_size(px(15.))),
                ));
            }
            col
        }));

    let content = view()
        .flex_1()
        .min_w(px(0.))
        .h_full()
        .flex_col()
        .bg(move || t.color(BACKGROUND))
        .text_color(move || t.color(FOREGROUND))
        .child(
            view()
                .h(px(TITLE_BAR_HEIGHT))
                .w_full()
                .pr(move || px(16.) + win.title_bar().right)
                .window_drag(true),
        )
        .child(error_banner(state))
        .child(
            view()
                .flex_1()
                .min_h(px(0.))
                .w_full()
                .child(dynamic(move || {
                    let locale = locale.get();
                    if busy.get() {
                        return loading(locale);
                    }
                    let s = locale.strings();
                    match active_tab.get() {
                        SettingsTab::General => page_scroll(s.tab_general, general_tab(state)),
                        SettingsTab::Models => page_scroll(s.tab_models, models_tab(state)),
                        SettingsTab::Providers => settings_providers::render(state, provider_mode),
                        SettingsTab::Skills => {
                            page_scroll(s.tab_skills, settings_tabs::skills_tab(state))
                        }
                        SettingsTab::Archived => page_scroll(
                            s.archived,
                            settings_tabs::archived_tab(state, pending_delete),
                        ),
                    }
                })),
        );

    on_key("escape", move |_| {
        if pending_delete.get_untracked().is_some() {
            return;
        }
        if active_tab.get_untracked() == SettingsTab::Providers
            && provider_mode.get_untracked() != settings_providers::RightPane::Overview
        {
            provider_mode.set(settings_providers::RightPane::Overview);
        } else {
            dispatch(Action::Overlay(None));
        }
    });

    motion::enter_fade(
        view()
            .size_full()
            .flex_row()
            .child(nav)
            .child(
                view()
                    .w(px(1.))
                    .h_full()
                    .bg(move || t.color(SIDEBAR_BORDER)),
            )
            .child(content),
        150.0,
    )
    .into_element()
}

fn page_scroll(title: &'static str, child: AnyElement) -> AnyElement {
    scroll_area()
        .size_full()
        .child(
            view()
                .w_full()
                .items_center()
                .px(px(36.))
                .pt(px(8.))
                .pb(px(36.))
                .child(motion::enter_fade(
                    view()
                        .w_full()
                        .max_w(px(760.))
                        .flex_col()
                        .gap(px(20.))
                        .child(text(title).text_size(px(22.)).font_weight(FontWeight(600)))
                        .child(child),
                    150.0,
                )),
        )
        .into_element()
}

fn settings_select() -> SelectElement {
    let control = select().size(Size::Sm).align(Align::End);
    // On Windows the text baseline sits a pixel below the centered chevron.
    #[cfg(target_os = "windows")]
    let control = control.value_style(|s| s.relative().top(px(-1.)));
    control
}

fn general_tab(state: Snapshot) -> AnyElement {
    let locale = state.get_untracked().locale;
    let s = locale.strings();
    let prediction = preview(state);
    let notifications = preview(state);
    let language: Preview<LocalePreference> = preview(state);
    let appearance: Preview<ThemePreference> = preview(state);
    let locale_items: Vec<SelectItem> = LocalePreference::ALL
        .into_iter()
        .map(|pref| SelectItem::new(pref.as_str(), locale.locale_preference_label(pref)))
        .collect();
    let theme_items: Vec<SelectItem> = ThemePreference::ALL
        .into_iter()
        .map(|pref| SelectItem::new(pref.as_str(), locale.theme_preference_label(pref)))
        .collect();

    view()
        .flex_col()
        .w_full()
        .gap(px(8.))
        .child(
            card_surface(view())
                .w_full()
                .px(px(16.))
                .py(px(14.))
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(16.))
                .child(label().child(text(s.language)))
                .child(
                    settings_select()
                        .items(locale_items)
                        .value(move || {
                            SelectValue::Controlled(Some(SharedString::from(
                                language
                                    .get()
                                    .map(|(_, pref)| pref)
                                    .unwrap_or_else(|| state.with(|st| st.locale_preference))
                                    .as_str(),
                            )))
                        })
                        .on_change(move |value: &Option<SharedString>| {
                            if let Some(raw) = value
                                && let Some(pref) = LocalePreference::parse(raw.as_str())
                            {
                                dispatch_preview(language, pref, Action::SetLocale(pref));
                            }
                        }),
                ),
        )
        .child(
            card_surface(view())
                .w_full()
                .px(px(16.))
                .py(px(14.))
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(16.))
                .child(label().child(text(s.appearance)))
                .child(
                    settings_select()
                        .items(theme_items)
                        .value(move || {
                            SelectValue::Controlled(Some(SharedString::from(
                                appearance
                                    .get()
                                    .map(|(_, pref)| pref)
                                    .unwrap_or_else(|| state.with(|st| st.theme_preference))
                                    .as_str(),
                            )))
                        })
                        .on_change(move |value: &Option<SharedString>| {
                            if let Some(raw) = value
                                && let Some(pref) = ThemePreference::parse(raw.as_str())
                            {
                                dispatch_preview(appearance, pref, Action::SetTheme(pref));
                            }
                        }),
                ),
        )
        .child(
            card_surface(view())
                .w_full()
                .px(px(16.))
                .py(px(14.))
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(16.))
                .child(label().child(text(s.prompt_prediction)))
                .child(
                    switch()
                        .checked(move || {
                            prediction
                                .get()
                                .map(|(_, value)| value)
                                .unwrap_or_else(|| state.with(|st| st.settings.prompt_prediction))
                        })
                        .size(Size::Sm)
                        .accessibility_label(SharedString::from(s.prompt_prediction))
                        .on_change(move |enabled: &bool| {
                            dispatch_preview(
                                prediction,
                                *enabled,
                                Action::GlobalSettings(SettingsAction::SetPromptPrediction(
                                    *enabled,
                                )),
                            );
                        }),
                ),
        )
        .child(
            card_surface(view())
                .w_full()
                .px(px(16.))
                .py(px(14.))
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(16.))
                .child(label().child(text(s.desktop_notifications)))
                .child(
                    switch()
                        .checked(move || {
                            notifications
                                .get()
                                .map(|(_, value)| value)
                                .unwrap_or_else(|| state.with(|st| st.desktop_notifications))
                        })
                        .size(Size::Sm)
                        .accessibility_label(SharedString::from(s.desktop_notifications))
                        .on_change(move |enabled: &bool| {
                            let enabled = *enabled;
                            dispatch_preview(
                                notifications,
                                enabled,
                                Action::SetDesktopNotifications(enabled),
                            );
                            if enabled {
                                drop(spawn(async move {
                                    if notification_permission().await
                                        == NotificationPermission::Default
                                    {
                                        let _ = request_notification_permission().await;
                                    }
                                }));
                            }
                        }),
                ),
        )
        .into_element()
}

fn models_tab(state: Snapshot) -> AnyElement {
    let models = computed(move || {
        state.with(|st| {
            Some((
                st.locale,
                Shared(st.settings.models.clone()?),
                st.settings.syncing,
            ))
        })
    });
    dynamic(move || {
        let t = theme();
        let (locale, Shared(snapshot), syncing) = models.get()?;
        let str_tbl = locale.strings();
        let items = model_select_items(&snapshot);

        let main_role = &snapshot.roles.main;
        let main_choice = snapshot.models.iter().find(|m| m.spec == main_role.spec);
        let utility_role = &snapshot.roles.utility;
        let utility_choice = snapshot.models.iter().find(|m| m.spec == utility_role.spec);

        let top_bar = view()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        text(str_tbl.default_models)
                            .text_size(px(13.))
                            .text_color(move || t.color(MUTED_FOREGROUND)),
                    )
                    .when(snapshot.catalog_stale, |v| {
                        v.child(
                            text(str_tbl.stale)
                                .text_size(px(12.))
                                .text_color(move || t.color(WARNING)),
                        )
                    }),
            )
            .child(
                button()
                    .variant(ButtonVariant::Ghost)
                    .size(Size::Xs)
                    .loading(syncing)
                    .on_press(move |_: &_| {
                        dispatch(Action::GlobalSettings(SettingsAction::RefreshCatalog))
                    })
                    .child(text(str_tbl.refresh_catalog)),
            );

        let main_row = role_row(
            str_tbl.main_agent,
            ModelRole::Main,
            main_role,
            main_choice,
            &items,
            false,
            locale,
        );
        let utility_row = role_row(
            str_tbl.utility_role,
            ModelRole::Utility,
            utility_role,
            utility_choice,
            &items,
            !utility_role.inherited,
            locale,
        );

        let subagent_models: Vec<&ModelChoice> =
            snapshot.models.iter().filter(|m| m.subagent).collect();
        let providers_btn = button()
            .variant(ButtonVariant::Ghost)
            .size(Size::Xs)
            .on_press(move |_: &_| dispatch(Action::OpenSettings(SettingsTab::Providers)))
            .child(text(str_tbl.manage));

        let subagent_row = card_surface(if subagent_models.is_empty() {
            view()
                .w_full()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(16.))
                .px(px(16.))
                .py(px(14.))
                .child(
                    view()
                        .flex_col()
                        .gap(px(3.))
                        .flex_1()
                        .min_w(px(0.))
                        .child(label().child(text(str_tbl.subagent)))
                        .child(
                            text(str_tbl.follows_main)
                                .text_size(px(13.))
                                .text_color(move || t.color(MUTED_FOREGROUND)),
                        ),
                )
                .child(providers_btn)
        } else {
            let mut subagent_chips = view().flex_row().flex_wrap().items_center().gap(px(6.));
            for choice in subagent_models {
                let provider = choice.provider_id.clone();
                let model = choice.model_id.clone();
                let display = clean_model_name(choice);
                let spec_tip = format!("{}::{}", choice.provider_id, choice.model_id);
                subagent_chips = subagent_chips.child(
                    view()
                        .tooltip(tooltip().delay(Some(150.0)).child(text(spec_tip)))
                        .child(
                            button()
                                .variant(ButtonVariant::Secondary)
                                .size(Size::Xs)
                                .icon_end(Some(IconName::X))
                                .on_press(move |_: &_| {
                                    dispatch(Action::GlobalSettings(
                                        SettingsAction::AllowSubagent {
                                            provider: provider.clone(),
                                            model: model.clone(),
                                            allowed: false,
                                        },
                                    ))
                                })
                                .child(text(display)),
                        ),
                );
            }
            view()
                .w_full()
                .flex_col()
                .gap(px(10.))
                .px(px(16.))
                .py(px(14.))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .child(label().child(text(str_tbl.subagent)))
                        .child(providers_btn),
                )
                .child(subagent_chips)
        });

        let group = view()
            .flex_col()
            .w_full()
            .gap(px(8.))
            .child(main_row)
            .child(utility_row)
            .child(subagent_row);

        Some(view().flex_col().gap(px(10.)).child(top_bar).child(group))
    })
    .into_element()
}

fn role_row(
    title: &'static str,
    role: ModelRole,
    selection: &jarvix_transport::models::RoleSelection,
    choice: Option<&ModelChoice>,
    items: &[SelectItem],
    show_reset: bool,
    locale: Locale,
) -> AnyElement {
    let t = theme();
    let str_tbl = locale.strings();
    let supports_reasoning = choice.map_or(selection.effort.is_some(), supports_reasoning);
    let meta = choice
        .map(|c| model_meta(c, locale))
        .filter(|m| !m.is_empty());

    let left = view()
        .flex_col()
        .gap(px(3.))
        .flex_1()
        .min_w(px(160.))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .child(label().child(text(title)))
                .when(selection.inherited, |v| {
                    v.child(
                        text(str_tbl.inherited)
                            .text_size(px(12.))
                            .text_color(move || t.color(MUTED_FOREGROUND)),
                    )
                }),
        )
        .when_some(meta, |v, m| {
            v.child(
                text(m)
                    .font_family(MONO_FONT)
                    .text_size(px(12.))
                    .text_color(move || t.color(MUTED_FOREGROUND))
                    .truncate(),
            )
        });

    let mut controls = view()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .min_w(px(0.))
        .flex_shrink(1.0)
        .child(
            settings_select()
                .min_w(px(0.))
                .max_w(px(260.))
                .flex_shrink(1.0)
                .searchable(true)
                .placeholder(str_tbl.select_model)
                .items(items.to_vec())
                .value(SelectValue::Controlled(Some(SharedString::from(
                    selection.spec.clone(),
                ))))
                .on_change({
                    let effort = selection.effort;
                    move |value: &Option<SharedString>| {
                        if let Some(spec) = value {
                            dispatch(Action::GlobalSettings(SettingsAction::SwitchRole(
                                role,
                                spec.to_string(),
                                effort,
                            )));
                        }
                    }
                }),
        );

    if supports_reasoning {
        let efforts = effort_options(choice, locale);
        controls = controls.child(
            settings_select()
                .items(efforts)
                .value(SelectValue::Controlled(Some(effort_value(
                    selection.effort,
                ))))
                .on_change(move |value: &Option<SharedString>| {
                    let effort = value.as_deref().and_then(parse_effort_value);
                    dispatch(Action::GlobalSettings(SettingsAction::Effort(role, effort)));
                }),
        );
    }

    if show_reset {
        controls = controls.child(
            button()
                .variant(ButtonVariant::Ghost)
                .size(Size::Xs)
                .on_press(move |_: &_| {
                    dispatch(Action::GlobalSettings(SettingsAction::ResetRole(role)))
                })
                .child(text(str_tbl.reset)),
        );
    }

    card_surface(view())
        .w_full()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(16.))
        .px(px(16.))
        .py(px(14.))
        .child(left)
        .child(controls)
        .into_element()
}

fn model_select_items(snapshot: &ModelsSnapshot) -> Vec<SelectItem> {
    snapshot
        .models
        .iter()
        .zip(model_option_names(&snapshot.models))
        .map(|(m, name)| SelectItem::new(m.spec.clone(), name).group(m.provider_name.clone()))
        .collect()
}

fn effort_options(choice: Option<&ModelChoice>, locale: Locale) -> Vec<SelectItem> {
    effort_choices(choice)
        .map(|effort| SelectItem::new(effort_value(effort), locale.effort_label(effort)))
        .collect()
}

fn effort_value(effort: Option<ReasoningEffort>) -> SharedString {
    SharedString::from(effort.map_or("default", ReasoningEffort::as_str))
}

fn parse_effort_value(raw: &str) -> Option<ReasoningEffort> {
    if raw == "default" {
        None
    } else {
        ReasoningEffort::parse(raw)
    }
}
