use super::{format::*, motion, settings_model_form, *};
use jarvix_transport::{
    ProviderProtocol,
    models::{ProviderDraft, ProviderListItem},
};
use nsh_ui::{
    IconName, input, scroll_area, switch,
    theme::{
        semantic::{
            ACCENT, ACCENT_FOREGROUND, BORDER, INFO, MUTED_FOREGROUND, RADIUS_MD, SIDEBAR_BORDER,
            SUCCESS,
        },
        theme,
    },
};

#[derive(Clone, PartialEq, Eq)]
pub(super) enum RightPane {
    Overview,
    ProviderForm {
        creating: bool,
        draft: ProviderDraft,
    },
    ModelForm(ModelFormDraft),
}

pub(super) fn render(state: Snapshot, mode: Signal<RightPane>) -> AnyElement {
    let t = theme();
    let provider_filter = signal(String::new());
    let model_filter = signal(String::new());
    let form_error = signal(None::<String>);

    view()
        .flex_row()
        .size_full()
        .child(left_list(state, provider_filter, mode, form_error))
        .child(
            view()
                .w(px(1.))
                .h_full()
                .bg(move || t.color(SIDEBAR_BORDER)),
        )
        .child(view().flex_1().min_w(px(0.)).h_full().child(right_pane(
            state,
            model_filter,
            mode,
            form_error,
        )))
        .into_element()
}

fn left_list(
    state: Snapshot,
    filter: Signal<String>,
    mode: Signal<RightPane>,
    form_error: Signal<Option<String>>,
) -> AnyElement {
    let initial_strings = state.get_untracked().strings();
    view()
        .w(px(260.))
        .flex_shrink_0()
        .h_full()
        .flex_col()
        .px(px(16.))
        .pt(px(8.))
        .pb(px(16.))
        .gap(px(10.))
        .child(
            text(initial_strings.tab_providers)
                .text_size(px(22.))
                .font_weight(FontWeight(600))
                .pb(px(4.)),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .child(
                    view().flex_1().min_w(px(0.)).child(
                        input()
                            .size(Size::Xs)
                            .placeholder(initial_strings.filter)
                            .value(move || Some(SharedString::from(filter.get())))
                            .on_change(move |v: &String| filter.set(v.clone())),
                    ),
                )
                .child(
                    button()
                        .variant(ButtonVariant::Ghost)
                        .size(Size::Xs)
                        .icon(Some(IconName::Plus))
                        .on_press(move |_: &_| {
                            form_error.set(None);
                            mode.set(RightPane::ProviderForm {
                                creating: true,
                                draft: ProviderDraft {
                                    id: String::new(),
                                    name: String::new(),
                                    protocol: ProviderProtocol::Auto,
                                    base_url: String::new(),
                                    api_key: String::new(),
                                    api_key_env: String::new(),
                                },
                            });
                        })
                        .child(dynamic(move || text(state.get().strings().new_item))),
                ),
        )
        .child(scroll_area().flex_1().min_h(px(0.)).child(dynamic(move || {
            let t = theme();
            let st = state.get();
            let str_tbl = st.strings();
            let snapshot = st.settings.models.as_ref()?;
            let selected_id = st.settings.provider.as_deref();
            let needle = filter.get().trim().to_ascii_lowercase();

            let matches = |p: &ProviderListItem| {
                needle.is_empty()
                    || p.id.to_ascii_lowercase().contains(&needle)
                    || p.name.to_ascii_lowercase().contains(&needle)
            };

            let configured: Vec<&ProviderListItem> = snapshot
                .providers
                .iter()
                .filter(|p| (p.configured || p.has_credentials) && matches(p))
                .collect();
            let available: Vec<&ProviderListItem> = snapshot
                .providers
                .iter()
                .filter(|p| !p.configured && !p.has_credentials && matches(p))
                .collect();

            let mut list = view().flex_col().gap(px(3.)).pr(px(4.));
            if !configured.is_empty() {
                list = list.child(
                    text(str_tbl.configured)
                        .px(px(8.))
                        .text_size(px(12.))
                        .text_color(move || t.color(MUTED_FOREGROUND)),
                );
                for p in configured {
                    list = list.child(provider_row(
                        p,
                        selected_id == Some(p.id.as_str()),
                        mode,
                        form_error,
                    ));
                }
            }
            if !available.is_empty() {
                list = list.child(
                    text(str_tbl.available)
                        .px(px(8.))
                        .pt(px(8.))
                        .text_size(px(12.))
                        .text_color(move || t.color(MUTED_FOREGROUND)),
                );
                for p in available {
                    list = list.child(provider_row(
                        p,
                        selected_id == Some(p.id.as_str()),
                        mode,
                        form_error,
                    ));
                }
            }
            Some(list)
        })))
        .into_element()
}

fn provider_row(
    item: &ProviderListItem,
    selected: bool,
    mode: Signal<RightPane>,
    form_error: Signal<Option<String>>,
) -> AnyElement {
    let t = theme();
    let pid = item.id.clone();
    let has_credentials = item.has_credentials;
    let configured = item.configured;
    let display = if item.name.trim().is_empty() {
        item.id.clone()
    } else {
        item.name.clone()
    };

    let dot = view()
        .w(px(6.))
        .h(px(6.))
        .rounded(px(3.))
        .flex_shrink_0()
        .bg(move || {
            if has_credentials {
                t.color(SUCCESS)
            } else if configured {
                t.color(INFO)
            } else {
                t.color(MUTED_FOREGROUND).opacity(0.45)
            }
        });

    motion::color_transition(
        view()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(6.))
            .px(px(8.))
            .py(px(6.))
            .rounded(move || t.length(RADIUS_MD))
            .border(px(1.))
            .border_color(move || {
                if selected {
                    t.color(BORDER)
                } else {
                    t.color(BORDER).opacity(0.0)
                }
            })
            .cursor_pointer()
            .when(selected, |v| {
                v.bg(move || t.color(ACCENT))
                    .text_color(move || t.color(ACCENT_FOREGROUND))
            })
            .when(!selected, |v| {
                v.hover(move |s| s.bg(move || t.color(ACCENT).opacity(0.55)))
            })
            .on_press(move || {
                form_error.set(None);
                mode.set(RightPane::Overview);
                dispatch(Action::GlobalSettings(SettingsAction::ProviderModels(
                    pid.clone(),
                )));
            })
            .child(
                view()
                    .flex_col()
                    .gap(px(1.))
                    .flex_1()
                    .min_w(px(0.))
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap(px(6.))
                            .child(dot)
                            .child(
                                text(truncate_line(&display, 20))
                                    .text_size(px(14.))
                                    .truncate()
                                    .flex_1()
                                    .min_w(px(0.)),
                            ),
                    )
                    .child(
                        text(format!("{} · {}", item.id, item.protocol.as_str()))
                            .pl(px(12.))
                            .font_family(MONO_FONT)
                            .text_size(px(12.))
                            .text_color(move || t.color(MUTED_FOREGROUND))
                            .truncate(),
                    ),
            )
            .child(
                text(item.model_count.to_string())
                    .font_family(MONO_FONT)
                    .text_size(px(12.))
                    .text_color(move || t.color(MUTED_FOREGROUND)),
            ),
    )
    .into_element()
}

fn right_pane(
    state: Snapshot,
    model_filter: Signal<String>,
    mode: Signal<RightPane>,
    form_error: Signal<Option<String>>,
) -> AnyElement {
    dynamic(move || match mode.get() {
        RightPane::Overview => overview_pane(state, model_filter, mode, form_error),
        RightPane::ProviderForm { creating, draft } => {
            settings_provider_form::render(state, creating, draft, mode, form_error)
        }
        RightPane::ModelForm(draft) => settings_model_form::render(state, draft, mode, form_error),
    })
    .into_element()
}

fn overview_pane(
    state: Snapshot,
    model_filter: Signal<String>,
    mode: Signal<RightPane>,
    form_error: Signal<Option<String>>,
) -> AnyElement {
    let t = theme();
    let st = state.get();
    let locale = st.locale;
    let str_tbl = locale.strings();
    let Some(snapshot) = st.settings.models.as_ref() else {
        return view().into_element();
    };
    let Some(provider_id) = st.settings.provider.as_deref() else {
        return view()
            .p(px(28.))
            .child(
                text(str_tbl.select_provider)
                    .text_size(px(14.))
                    .text_color(move || t.color(MUTED_FOREGROUND)),
            )
            .into_element();
    };
    let provider = snapshot.providers.iter().find(|p| p.id == provider_id);
    let provider_id_owned = provider_id.to_owned();
    let display_name = provider
        .map(|p| {
            if p.name.trim().is_empty() {
                p.id.clone()
            } else {
                p.name.clone()
            }
        })
        .unwrap_or_else(|| provider_id_owned.clone());

    let edit_draft = provider
        .map(|p| ProviderDraft {
            id: p.id.clone(),
            name: p.name.clone(),
            protocol: p.protocol,
            base_url: p.base_url.clone().unwrap_or_default(),
            api_key: p.api_key.clone().unwrap_or_default(),
            api_key_env: p.api_key_env.clone().unwrap_or_default(),
        })
        .unwrap_or_else(|| ProviderDraft {
            id: provider_id_owned.clone(),
            name: String::new(),
            protocol: ProviderProtocol::Auto,
            base_url: String::new(),
            api_key: String::new(),
            api_key_env: String::new(),
        });

    let sync_provider = provider_id_owned.clone();
    let add_model_provider = provider_id_owned.clone();

    let actions = view()
        .flex_row()
        .items_center()
        .gap(px(6.))
        .child(
            button()
                .variant(ButtonVariant::Ghost)
                .size(Size::Xs)
                .on_press(move |_: &_| {
                    form_error.set(None);
                    mode.set(RightPane::ProviderForm {
                        creating: false,
                        draft: edit_draft.clone(),
                    });
                })
                .child(text(str_tbl.edit)),
        )
        .child(
            button()
                .variant(ButtonVariant::Ghost)
                .size(Size::Xs)
                .loading(st.settings.syncing)
                .on_press(move |_: &_| {
                    dispatch(Action::GlobalSettings(SettingsAction::SyncProvider(
                        sync_provider.clone(),
                    )))
                })
                .child(text(str_tbl.sync_models)),
        )
        .child(
            button()
                .variant(ButtonVariant::Default)
                .size(Size::Xs)
                .icon(Some(IconName::Plus))
                .on_press(move |_: &_| {
                    form_error.set(None);
                    mode.set(RightPane::ModelForm(ModelFormDraft::new(
                        add_model_provider.clone(),
                    )));
                })
                .child(text(str_tbl.model)),
        );

    let mut top = view().flex_col().gap(px(4.)).child(
        view()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(
                text(display_name)
                    .text_size(px(20.))
                    .font_weight(FontWeight(600))
                    .truncate()
                    .flex_1()
                    .min_w(px(0.)),
            )
            .child(actions),
    );
    if let Some(p) = provider
        && let Some(url) = p.base_url.as_deref().filter(|u| !u.trim().is_empty())
    {
        top = top.child(
            text(url.to_owned())
                .font_family(MONO_FONT)
                .text_size(px(12.))
                .text_color(move || t.color(MUTED_FOREGROUND))
                .truncate(),
        );
    }

    let needle = model_filter.get().trim().to_ascii_lowercase();
    let filtered: Vec<_> = st
        .settings
        .choices
        .iter()
        .filter(|m| {
            needle.is_empty()
                || m.model_id.to_ascii_lowercase().contains(&needle)
                || m.display_name.to_ascii_lowercase().contains(&needle)
        })
        .collect();

    let rows_el = if filtered.is_empty() {
        text(str_tbl.no_models)
            .text_size(px(14.))
            .text_color(move || t.color(MUTED_FOREGROUND))
            .into_element()
    } else {
        let mut group = view().flex_col().w_full().gap(px(8.));
        for choice in filtered {
            let meta = model_meta(choice, locale);
            let toggle_provider = choice.provider_id.clone();
            let toggle_model = choice.model_id.clone();
            let choice_for_edit = choice.clone();

            let mut info = view().flex_col().gap(px(2.)).flex_1().min_w(px(0.)).child(
                text(choice.model_id.clone())
                    .font_family(MONO_FONT)
                    .text_size(px(14.))
                    .truncate(),
            );
            if !meta.is_empty() {
                info = info.child(
                    text(meta)
                        .font_family(MONO_FONT)
                        .text_size(px(12.))
                        .text_color(move || t.color(MUTED_FOREGROUND))
                        .truncate(),
                );
            }

            group = group.child(
                card_surface(view())
                    .w_full()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .px(px(14.))
                    .py(px(10.))
                    .child(info)
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                switch()
                                    .size(Size::Xs)
                                    .checked(choice.subagent)
                                    .on_change(move |allowed: &bool| {
                                        dispatch(Action::GlobalSettings(
                                            SettingsAction::AllowSubagent {
                                                provider: toggle_provider.clone(),
                                                model: toggle_model.clone(),
                                                allowed: *allowed,
                                            },
                                        ))
                                    })
                                    .child(text(str_tbl.subagent)),
                            )
                            .child(
                                button()
                                    .variant(ButtonVariant::Ghost)
                                    .size(Size::Xs)
                                    .on_press(move |_: &_| {
                                        form_error.set(None);
                                        mode.set(RightPane::ModelForm(
                                            ModelFormDraft::from_choice(&choice_for_edit),
                                        ));
                                    })
                                    .child(text(str_tbl.edit)),
                            ),
                    ),
            );
        }
        group.into_element()
    };

    view()
        .flex_col()
        .h_full()
        .px(px(28.))
        .pt(px(8.))
        .pb(px(20.))
        .gap(px(14.))
        .child(top)
        .child(
            input()
                .size(Size::Sm)
                .placeholder(str_tbl.filter_models)
                .value(move || Some(SharedString::from(model_filter.get())))
                .on_change(move |v: &String| model_filter.set(v.clone())),
        )
        .child(
            scroll_area()
                .flex_1()
                .min_h(px(0.))
                .child(view().px(px(2.)).pt(px(1.)).pb(px(6.)).child(rows_el)),
        )
        .into_element()
}
