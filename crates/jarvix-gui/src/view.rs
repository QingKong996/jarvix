mod ask_user;
#[cfg(test)]
mod ask_user_tests;
mod composer;
mod conversation;
mod drawer;
mod format;
#[cfg(test)]
mod format_tests;
mod goal_bar;
mod icons;
mod markdown;
mod modal;
mod model_picker;
mod motion;
mod right_panel;
#[cfg(test)]
mod right_panel_tests;
mod settings_model_form;
mod settings_page;
mod settings_provider_form;
mod settings_providers;
mod settings_tabs;
#[cfg(test)]
mod settings_tests;
mod sidebar;
mod subagent_tab;
mod subagents;
#[cfg(test)]
mod subagents_tests;
mod theme;
mod transcript;
#[cfg(test)]
mod transcript_tests;

use self::theme::*;
use icons::*;

use crate::state::Overlay;
use crate::{
    hub::{Action, Command, LibraryAction, ProjectAction, SettingsAction, Store},
    state::*,
};
use nsh_core::{
    desktop::{QuitMode, TitleBarControls, TitleBarOptions, TitleBarStyle, WindowAttributes},
    element::{
        FONT_MONO, FONT_SANS, Root, Tokens, close_notification, desktop, next_notification_press,
        notification_permission, request_notification_permission, show_notification,
    },
    file_dialog::{FileFilter, OpenDialog},
    notifications::{Notification, NotificationPermission},
    prelude::*,
};
use nsh_ui::{
    AlertVariant, ButtonShape, ButtonVariant, IconName, Size, alert, alert_action, alert_title,
    button,
    labels::Label as UiLabel,
    spinner,
    theme::{
        provide_theme_scope_with,
        semantic::{BACKGROUND, CARD, FOREGROUND, MUTED_FOREGROUND, SIDEBAR_BORDER},
        theme,
    },
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::{Arc, OnceLock},
};

static STORE: OnceLock<Store> = OnceLock::new();
type Snapshot = Signal<Arc<State>>;
type ExpandedThinking = Signal<BTreeSet<(String, usize)>>;
type ExpandedTools = Signal<BTreeSet<(String, String)>>;
type PendingDelete = Signal<Option<DeleteConfirm>>;
type ProjectSet = Signal<BTreeSet<String>>;
type Preview<T> = Signal<Option<(u64, T)>>;
type OptimisticFocus = Preview<String>;
type OptimisticFilter = Preview<(String, Filter)>;
type RightWorkbench = Signal<BTreeMap<String, right_panel::SessionTabs>>;

const TITLE_BAR_HEIGHT: f32 = 44.;
const NARROW_WIDTH: f32 = 1100.0;
const INLINE_ROWS: usize = 32;
#[cfg(target_os = "windows")]
const WINDOWS_WHEEL_LINE_HEIGHT: f32 = 100.0 / 3.0;

#[derive(Clone, PartialEq, Eq)]
enum DeleteConfirm {
    Session {
        project: String,
        session: String,
        title: String,
        archived: bool,
    },
    Project {
        id: String,
        name: String,
    },
}

pub(super) fn root(store: Store) -> Root {
    assert!(STORE.set(store).is_ok());
    let mut tokens = Tokens::default();
    tokens.set_font(FONT_SANS, UI_FONT);
    tokens.set_font(FONT_MONO, MONO_FONT);
    Root::of::<Shell>().tokens(tokens)
}

fn dispatch(action: Action) {
    STORE.get().expect("desktop store").dispatch(action);
}

fn dispatch_with_feedback(
    pending: Signal<bool>,
    action: Action,
    on_success: impl FnOnce() + 'static,
) {
    if pending.get_untracked() {
        return;
    }
    pending.set(true);
    let reply = STORE
        .get()
        .expect("desktop store")
        .dispatch_with_result(action);
    drop(spawn(async move {
        let success = reply.await.unwrap_or(false);
        if pending.try_set(false) && success {
            on_success();
        }
    }));
}

fn preview<T: PartialEq + 'static>(state: Snapshot) -> Preview<T> {
    let pending = signal(None::<(u64, T)>);
    effect(move || {
        if pending.with(|entry| {
            entry
                .as_ref()
                .is_some_and(|(sequence, _)| state.with(|s| s.action_sequence >= *sequence))
        }) {
            pending.set(None);
        }
    });
    pending
}

fn dispatch_preview<T: 'static>(pending: Preview<T>, value: T, action: Action) {
    let sequence = STORE.get().expect("desktop store").dispatch_tracked(action);
    let _ = pending.try_set(Some((sequence, value)));
}

#[derive(Clone)]
struct Shared<T>(Arc<T>);

impl<T> PartialEq for Shared<T> {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

fn loading(locale: Locale) -> AnyElement {
    let t = theme();
    view()
        .flex_1()
        .w_full()
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(8.))
        .child(spinner().size(Some(Size::Sm)))
        .child(
            text(locale.strings().loading)
                .text_size(px(13.))
                .text_color(move || t.color(MUTED_FOREGROUND)),
        )
        .into_element()
}

fn platform_scroll() -> Scroll {
    let view = scroll();
    #[cfg(target_os = "windows")]
    let view = view.wheel_line_height(px(WINDOWS_WHEEL_LINE_HEIGHT));
    view
}

fn scroll_rows<T: Clone + 'static>(
    items: Vec<T>,
    height: f32,
    gap: f32,
    render: impl Fn(usize, T) -> AnyElement + 'static,
) -> AnyElement {
    let count = items.len();
    if count <= INLINE_ROWS {
        let mut col = view().flex_col().gap(px(gap)).w_full();
        for (i, item) in items.into_iter().enumerate() {
            col = col.child(render(i, item));
        }
        return col.into_element();
    }

    let render = stored(move |i: usize| render(i, items[i].clone()));
    list(count, move |at| {
        dynamic(move || render.with(|render| render(at.index())))
    })
    .viewport(ListViewport::Parent)
    .w_full()
    .estimated_item_size(px(height))
    .row_gap(px(gap))
    .into_element()
}

fn error_banner(state: Snapshot) -> AnyElement {
    let error = computed(move || state.with(|st| Some((st.error.clone()?, st.strings().dismiss))));
    dynamic(move || {
        error.get().map(|(error, dismiss_label)| {
            view().px(px(24.)).pt(px(8.)).child(
                alert()
                    .variant(AlertVariant::Destructive)
                    .icon(Some(IconName::OctagonX))
                    .child(alert_title().child(text(error)))
                    .child(
                        alert_action().child(
                            button()
                                .variant(ButtonVariant::Ghost)
                                .size(Size::Xs)
                                .on_press(move |_: &_| dispatch(Action::DismissError))
                                .child(text(dismiss_label)),
                        ),
                    ),
            )
        })
    })
    .into_element()
}

fn scroll_to_bottom_button(
    pinned: Signal<bool>,
    scroll_ref: ElementRef,
    locale: Memo<Locale>,
) -> AnyElement {
    dynamic(move || {
        if pinned.get() {
            return None;
        }
        let t = theme();
        let label_text = locale.get().strings().scroll_to_bottom;
        Some(
            motion::enter_fade(
                view()
                    .absolute()
                    .bottom(px(12.))
                    .left(px(0.))
                    .right(px(0.))
                    .flex_row()
                    .justify_center()
                    .pointer_events(PointerEvents::None)
                    .child(
                        view()
                            .pointer_events(PointerEvents::Auto)
                            .rounded(px(9999.))
                            .bg(move || t.color(CARD))
                            .child(
                                button()
                                    .variant(ButtonVariant::Outline)
                                    .shape(ButtonShape::Round)
                                    .size(Size::Sm)
                                    .icon_only(true)
                                    .icon(Some(IconName::ChevronDown))
                                    .accessibility_label(label_text)
                                    .on_press(move |_: &_| {
                                        pinned.set(true);
                                        scroll_ref.scroll_to_end(true);
                                    }),
                            ),
                    ),
                120.0,
            )
            .into_element(),
        )
    })
    .into_element()
}

fn active_filter(session: &Session, optimistic: OptimisticFilter) -> Filter {
    optimistic
        .get()
        .map(|(_, value)| value)
        .filter(|(id, _)| id == &session.id)
        .map(|(_, filter)| filter)
        .unwrap_or_else(|| session.filter.clone())
}

fn has_blocking_modal(state: Snapshot, pending_delete: PendingDelete) -> bool {
    if pending_delete.get_untracked().is_some() {
        return true;
    }
    state.with_untracked(|s| {
        if let Some(active) = s.active()
            && active.drawer.as_ref().is_some_and(|d| d.confirm_close)
        {
            return true;
        }
        matches!(
            s.overlay,
            Some(
                Overlay::Project(_)
                    | Overlay::Fork { .. }
                    | Overlay::Rewind { .. }
                    | Overlay::Compact(_)
            )
        )
    })
}

fn pick_folder(title: &'static str, on_pick: impl FnOnce(PathBuf) + 'static) {
    drop(spawn(async move {
        if let Ok(Some(paths)) = pick_paths(OpenDialog::folders().title(title)).await
            && let Some(path) = paths.into_iter().next()
        {
            on_pick(path);
        }
    }));
}

fn pick_images(filter_name: &'static str, on_pick: impl FnOnce(Vec<PathBuf>) + 'static) {
    drop(spawn(async move {
        let dialog = OpenDialog::files().multiple(true).filter(FileFilter::new(
            filter_name,
            ["png", "jpg", "jpeg", "webp", "gif"],
        ));
        if let Ok(Some(paths)) = pick_paths(dialog).await
            && !paths.is_empty()
        {
            on_pick(paths);
        }
    }));
}

fn open_folder(path: PathBuf) {
    drop(spawn(async move {
        let _ = open_path(path).await;
    }));
}

fn translate_ui_label_zh(label: UiLabel) -> Option<SharedString> {
    let translated = match label {
        UiLabel::Loading => "加载中",
        UiLabel::Close => "关闭",
        UiLabel::Back => "返回",
        UiLabel::NoItems => "未找到匹配项",
        UiLabel::Clear => "清除",
        UiLabel::Remove => "移除",
        UiLabel::Cancel => "取消",
        UiLabel::Apply => "应用",
        UiLabel::Done => "完成",
        UiLabel::Search => "搜索",
        UiLabel::ShowPassword => "显示密码",
        UiLabel::MoreTabs => "更多",
        _ => return None,
    };
    Some(SharedString::from(translated))
}

struct Shell;

impl Component for Shell {
    type Props = ();
    type Event = NoEvent;

    fn view(_: (), _: Scope<NoEvent>) -> impl IntoElement {
        desktop::set_quit_mode(QuitMode::LastWindowClosed);
        let mut incoming = STORE.get().expect("desktop store").state.clone();
        let state = signal_with(incoming.borrow_and_update().clone(), SignalEquals::Never);
        let theme_pref = computed(move || state.with(|s| s.theme_preference));
        provide_context(theme_pref);
        let _ = provide_theme_scope_with(GITHUB_THEME.clone(), move || {
            theme_appearance(theme_pref.get())
        });
        set_color_scheme(nsh_appearance(theme_pref.get_untracked()));
        let locale = computed(move || state.with(|s| s.locale));
        nsh_ui::labels::set_translator(move |label| match locale.get() {
            Locale::En => None,
            Locale::ZhCn => translate_ui_label_zh(label),
        });
        let thinking = signal(BTreeSet::<(String, usize)>::new());
        let expanded_tools = signal(BTreeSet::<(String, String)>::new());
        let pending_delete = signal(None::<DeleteConfirm>);
        let sidebar_open = signal(true);
        let workbench: RightWorkbench = signal(BTreeMap::new());
        let toggled_projects = signal(BTreeSet::<String>::new());
        let expanded_lists = signal(BTreeSet::<String>::new());
        let optimistic_focus = preview(state);
        let optimistic_filter = preview(state);
        drop(spawn(async move {
            while incoming.changed().await.is_ok() {
                let next = incoming.borrow_and_update().clone();
                if next.quitting {
                    desktop::quit();
                    break;
                }
                batch(|| {
                    let mut tabs = workbench.get_untracked();
                    state.with_untracked(|previous| {
                        right_panel::sync_sessions(&mut tabs, previous, &next)
                    });
                    workbench.set(tabs);
                    state.set(next);
                });
            }
        }));
        let mut title_bar = TitleBarOptions::default();
        title_bar.style = TitleBarStyle::Hidden;
        title_bar.height = Some(px(TITLE_BAR_HEIGHT));
        title_bar.controls = TitleBarControls::System;
        let mut attrs = WindowAttributes::default();
        attrs.min_size = Some(Some(size(px(920.), px(560.))));
        attrs.title_bar = Some(title_bar);
        desktop::window()
            .id("main")
            .title(move || {
                state.with(|s| {
                    s.locale
                        .window_title(s.active().and_then(|a| a.title.as_deref()))
                })
            })
            .default_size(size(px(1240.), px(800.)))
            .restore_bounds(true)
            .attributes(attrs)
            .on_open_change(|change| {
                if !change.open {
                    dispatch(Action::Quit);
                }
            })
            .content(move || {
                provide_context(theme_pref);
                let t = provide_theme_scope_with(GITHUB_THEME.clone(), move || {
                    theme_appearance(theme_pref.get())
                });
                effect(move || {
                    set_color_scheme(nsh_appearance(theme_pref.get()));
                });
                let win = desktop::current_window();
                let last_focused = stored(None::<bool>);
                let focus_win = win.clone();
                effect(move || {
                    if let Some(ws) = focus_win.state() {
                        let focused = ws.focused && !ws.minimized;
                        if last_focused.replace(Some(focused)) != Some(focused) {
                            dispatch(Action::SetWindowFocused(focused));
                        }
                    }
                });
                if let Some(mut effects) = STORE.get().expect("desktop store").take_notifications()
                {
                    drop(spawn(async move {
                        while let Some(effect) = effects.recv().await {
                            match effect {
                                NotificationEffect::Show(item) => {
                                    if notification_permission().await
                                        == NotificationPermission::Default
                                    {
                                        let _ = request_notification_permission().await;
                                    }
                                    let _ = show_notification(Notification::new(
                                        item.id, item.title, item.body,
                                    ))
                                    .await;
                                }
                                NotificationEffect::Close(id) => close_notification(id),
                            }
                        }
                    }));
                    let press_win = win.clone();
                    drop(spawn(async move {
                        loop {
                            let id = next_notification_press().await;
                            press_win.focus();
                            dispatch(Action::OpenNotification(id));
                        }
                    }));
                }
                let window_w = signal(1240.0f32);
                let in_settings = computed(move || {
                    state.with(|s| matches!(s.overlay, Some(Overlay::Settings { .. })))
                });
                on_key("mod+b", move |_| {
                    if !in_settings.get_untracked() && !has_blocking_modal(state, pending_delete) {
                        sidebar_open.update(|open| *open = !*open);
                    }
                });
                on_key("mod+,", move |_| {
                    if has_blocking_modal(state, pending_delete) {
                        return;
                    }
                    if in_settings.get_untracked() {
                        dispatch(Action::Overlay(None));
                    } else {
                        dispatch(Action::OpenSettings(SettingsTab::General));
                    }
                });
                on_key("mod+n", move |_| {
                    if in_settings.get_untracked() || has_blocking_modal(state, pending_delete) {
                        return;
                    }
                    let target = state.with_untracked(|s| {
                        let active_writable = s.active().and_then(|a| {
                            s.projects
                                .iter()
                                .find(|p| {
                                    p.info.project.id.as_str() == a.project
                                        && p.read_only_reason.is_none()
                                })
                                .map(|p| p.info.project.id.to_string())
                        });
                        active_writable.or_else(|| {
                            s.projects
                                .iter()
                                .find(|p| p.read_only_reason.is_none())
                                .map(|p| p.info.project.id.to_string())
                        })
                    });
                    if let Some(pid) = target {
                        dispatch(Action::New(pid));
                    }
                });
                view()
                    .size_full()
                    .flex_row()
                    .bg(move || t.color(BACKGROUND))
                    .text_color(move || t.color(FOREGROUND))
                    .on_layout(move |frame: &Bounds<Points>| {
                        let w = frame.size.width.0;
                        if w > 0.0 && (window_w.get_untracked() - w).abs() > 1.0 {
                            window_w.set(w);
                        }
                    })
                    .child(dynamic(move || {
                        if in_settings.get() {
                            settings_page::pane(state, pending_delete)
                        } else {
                            let shell_ref = element_ref();
                            let right_open = computed(move || {
                                state.with(|s| {
                                    s.active()
                                        .is_some_and(|a| right_panel::is_open(workbench, &a.id))
                                })
                            });
                            let last_panes =
                                stored((sidebar_open.get_untracked(), right_open.get_untracked()));
                            effect(move || {
                                let w = window_w.get();
                                let left = sidebar_open.get();
                                let right = right_open.get();
                                let (prev_left, _prev_right) = last_panes.replace((left, right));
                                if w < NARROW_WIDTH && left && right {
                                    if left && !prev_left {
                                        if let Some(sid) = state
                                            .with_untracked(|s| s.active().map(|a| a.id.clone()))
                                        {
                                            right_panel::collapse_sidebar(workbench, &sid);
                                        }
                                    } else {
                                        sidebar_open.set(false);
                                    }
                                }
                            });
                            let last_layout =
                                stored((sidebar_open.get_untracked(), right_open.get_untracked()));
                            effect(move || {
                                let next_layout = (sidebar_open.get(), right_open.get());
                                if last_layout.replace(next_layout) != next_layout {
                                    motion::animate_region(shell_ref, 200.0);
                                }
                            });
                            let sidebar_slot = motion::all_transition(
                                view()
                                    .h_full()
                                    .flex_row()
                                    .flex_shrink_0()
                                    .overflow_hidden()
                                    .accessibility_elements_hidden(move || !sidebar_open.get())
                                    .style_with(move |s| {
                                        if sidebar_open.get() {
                                            s.w(px(sidebar::SIDEBAR_WIDTH + 1.0)).opacity(1.0)
                                        } else {
                                            s.w(px(0.0))
                                                .opacity(0.0)
                                                .pointer_events(PointerEvents::None)
                                        }
                                    })
                                    .child(sidebar::pane(
                                        state,
                                        pending_delete,
                                        sidebar_open,
                                        toggled_projects,
                                        expanded_lists,
                                        optimistic_focus,
                                    ))
                                    .child(
                                        view()
                                            .w(px(1.))
                                            .h_full()
                                            .flex_shrink_0()
                                            .bg(move || t.color(SIDEBAR_BORDER)),
                                    ),
                                200.0,
                            );

                            motion::enter_fade(
                                view()
                                    .element_ref(&shell_ref)
                                    .size_full()
                                    .flex_row()
                                    .child(sidebar_slot)
                                    .child(conversation::pane(
                                        state,
                                        thinking,
                                        expanded_tools,
                                        optimistic_filter,
                                        sidebar_open,
                                        workbench,
                                    ))
                                    .child(right_panel::pane(
                                        state,
                                        thinking,
                                        expanded_tools,
                                        optimistic_filter,
                                        workbench,
                                        window_w,
                                    )),
                                150.0,
                            )
                            .into_element()
                        }
                    }))
                    .child(modal::host(state, pending_delete))
            })
    }
}
