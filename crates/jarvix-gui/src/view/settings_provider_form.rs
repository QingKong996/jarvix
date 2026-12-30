use super::{settings_providers::RightPane, *};
use jarvix_transport::{ProviderProtocol, models::ProviderDraft};
use nsh_ui::{
    AlertVariant, InputGroupAlign, SelectItem, SelectValue, alert, alert_title, input, input_group,
    input_group_addon, input_group_password_toggle, label, scroll_area, select,
};

pub(super) fn render(
    state: Snapshot,
    creating: bool,
    initial: ProviderDraft,
    mode: Signal<RightPane>,
    form_error: Signal<Option<String>>,
) -> AnyElement {
    let s = state.get_untracked().strings();
    let id_sig = signal(initial.id);
    let name_sig = signal(initial.name);
    let protocol_sig = signal(initial.protocol);
    let base_url_sig = signal(initial.base_url);
    let api_key_sig = signal(initial.api_key);
    let api_key_env_sig = signal(initial.api_key_env);
    let saving = signal(false);

    let protocols: Vec<SelectItem> = ProviderProtocol::ALL
        .into_iter()
        .map(|p| SelectItem::new(p.as_str(), p.as_str()))
        .collect();

    scroll_area()
        .size_full()
        .child(
            view()
                .w_full()
                .items_center()
                .px(px(28.))
                .pt(px(8.))
                .pb(px(24.))
                .child(
                    view()
                        .w_full()
                        .max_w(px(620.))
                        .flex_col()
                        .gap(px(12.))
                        .child(
                            text(if creating {
                                s.new_provider
                            } else {
                                s.edit_provider
                            })
                            .text_size(px(20.))
                            .font_weight(FontWeight(600)),
                        )
                        .child(dynamic(move || {
                            form_error.get().map(|err| {
                                alert()
                                    .variant(AlertVariant::Destructive)
                                    .child(alert_title().child(text(err)))
                            })
                        }))
                        .child(labeled_input(
                            s.provider_id,
                            "openai",
                            id_sig,
                            !creating,
                            saving,
                        ))
                        .child(labeled_input(s.name, "OpenAI", name_sig, false, saving))
                        .child(
                            view()
                                .flex_col()
                                .gap(px(5.))
                                .child(label().child(text(s.protocol)))
                                .child(
                                    select()
                                        .size(Size::Sm)
                                        .disabled(move || saving.get())
                                        .items(protocols)
                                        .value(move || {
                                            SelectValue::Controlled(Some(SharedString::from(
                                                protocol_sig.get().as_str(),
                                            )))
                                        })
                                        .on_change(move |value: &Option<SharedString>| {
                                            if let Some(raw) = value
                                                && let Some(p) = ProviderProtocol::ALL
                                                    .into_iter()
                                                    .find(|item| item.as_str() == raw.as_str())
                                            {
                                                protocol_sig.set(p);
                                            }
                                        }),
                                ),
                        )
                        .child(labeled_input(
                            s.base_url,
                            "https://api.example.com/v1",
                            base_url_sig,
                            false,
                            saving,
                        ))
                        .child(
                            view()
                                .flex_col()
                                .gap(px(5.))
                                .child(label().child(text(s.api_key)))
                                .child(
                                    input_group()
                                        .size(Size::Sm)
                                        .child(
                                            input()
                                                .masked(true)
                                                .disabled(move || saving.get())
                                                .placeholder("sk-...")
                                                .value(move || {
                                                    Some(SharedString::from(api_key_sig.get()))
                                                })
                                                .on_change(move |v: &String| {
                                                    api_key_sig.set(v.clone())
                                                }),
                                        )
                                        .child(
                                            input_group_addon()
                                                .align(InputGroupAlign::InlineEnd)
                                                .child(input_group_password_toggle()),
                                        ),
                                ),
                        )
                        .child(labeled_input(
                            s.api_key_env,
                            "OPENAI_API_KEY",
                            api_key_env_sig,
                            false,
                            saving,
                        ))
                        .child(
                            view()
                                .flex_row()
                                .justify_end()
                                .gap(px(8.))
                                .pt(px(6.))
                                .child(
                                    button()
                                        .variant(ButtonVariant::Ghost)
                                        .size(Size::Sm)
                                        .disabled(move || saving.get())
                                        .on_press(move |_: &_| {
                                            form_error.set(None);
                                            mode.set(RightPane::Overview);
                                        })
                                        .child(text(s.cancel)),
                                )
                                .child(
                                    button()
                                        .size(Size::Sm)
                                        .loading(move || saving.get())
                                        .on_press(move |_: &_| {
                                            let pid = id_sig.get_untracked().trim().to_owned();
                                            if pid.is_empty() {
                                                form_error.set(Some(
                                                    state
                                                        .get_untracked()
                                                        .strings()
                                                        .provider_id_required
                                                        .to_owned(),
                                                ));
                                                return;
                                            }
                                            form_error.set(None);
                                            settings_providers::save(
                                                SettingsAction::SaveProvider(ProviderDraft {
                                                    original_id: initial.original_id.clone(),
                                                    id: pid,
                                                    name: name_sig
                                                        .get_untracked()
                                                        .trim()
                                                        .to_owned(),
                                                    protocol: protocol_sig.get_untracked(),
                                                    base_url: base_url_sig
                                                        .get_untracked()
                                                        .trim()
                                                        .to_owned(),
                                                    api_key: api_key_sig
                                                        .get_untracked()
                                                        .trim()
                                                        .to_owned(),
                                                    api_key_env: api_key_env_sig
                                                        .get_untracked()
                                                        .trim()
                                                        .to_owned(),
                                                }),
                                                saving,
                                                mode,
                                            );
                                        })
                                        .child(text(s.save)),
                                ),
                        ),
                ),
        )
        .into_element()
}

fn labeled_input(
    title: &'static str,
    placeholder: &'static str,
    value: Signal<String>,
    readonly: bool,
    saving: Signal<bool>,
) -> AnyElement {
    view()
        .flex_col()
        .gap(px(5.))
        .child(label().child(text(title)))
        .child(
            input()
                .size(Size::Sm)
                .readonly(readonly)
                .disabled(move || saving.get())
                .placeholder(placeholder)
                .value(move || Some(SharedString::from(value.get())))
                .on_change(move |v: &String| value.set(v.clone())),
        )
        .into_element()
}
