use super::*;
use jarvix_transport::{
    ReasoningEffort,
    models::{ModelChoice, ModelRoles, ModelsSnapshot, RoleSelection},
    subagent::{SubagentListItem, SubagentStatus},
};
use nsh_core::{ApproxTextEngine, Core, EventKind, EventPayload, MountBatch, MountItem, NodeId};
use std::cell::RefCell;

type BuildPane = Box<dyn FnOnce() -> AnyElement>;

thread_local! {
    static PANE: RefCell<Option<BuildPane>> = const { RefCell::new(None) };
}

struct TestPane;

impl Component for TestPane {
    type Props = ();
    type Event = NoEvent;

    fn view(_: (), _: Scope<NoEvent>) -> impl IntoElement {
        let _ = provide_theme_scope_with(GITHUB_THEME.clone(), || {
            theme_appearance(ThemePreference::Light)
        });
        let build = PANE.take().unwrap();
        view().size_full().flex_col().child(build())
    }
}

pub(super) fn mount(
    build: impl FnOnce() -> AnyElement + 'static,
) -> (Core<ApproxTextEngine>, MountBatch) {
    PANE.set(Some(Box::new(build)));
    let mut core = Core::new(ApproxTextEngine, size(px(1240.), px(900.)));
    core.mount_root(&Root::of::<TestPane>());
    let batch = core.commit().unwrap();
    (core, batch)
}

pub(super) fn press(
    core: &mut Core<ApproxTextEngine>,
    batch: &MountBatch,
    label: &str,
) -> MountBatch {
    let mut path = Vec::new();
    let target = batch
        .items
        .iter()
        .find_map(|item| {
            let id = match item {
                MountItem::Text { id, text, .. } if text.text == label => *id,
                MountItem::ViewProps { id, props }
                    if props.accessibility.label.as_deref() == Some(label) =>
                {
                    *id
                }
                _ => return None,
            };
            core.key_path(id, &mut path);
            path.iter()
                .copied()
                .find(|id| core.listens(*id, EventKind::Press))
        })
        .unwrap_or_else(|| panic!("missing press target: {label}"));
    assert!(core.component_event(target, EventKind::Press, &EventPayload::None));
    core.commit().unwrap()
}

pub(super) fn text_id(batch: &MountBatch, body: &str) -> Option<NodeId> {
    batch.items.iter().find_map(|item| match item {
        MountItem::Text { id, text, .. } if text.text == body => Some(*id),
        _ => None,
    })
}

pub(super) fn render(build: impl FnOnce() -> AnyElement + 'static) -> Vec<String> {
    let (core, batch) = mount(build);
    let mut texts: Vec<_> = batch
        .items
        .iter()
        .filter_map(|item| match item {
            MountItem::Text { id, text, .. } => Some((core.measure(*id)?.page, text.text.clone())),
            _ => None,
        })
        .collect();
    texts.sort_by(|(a, _), (b, _)| {
        a.y.0
            .total_cmp(&b.y.0)
            .then_with(|| a.x.0.total_cmp(&b.x.0))
    });
    texts.into_iter().map(|(_, text)| text).collect()
}

pub(super) fn state_with_session(session: Session) -> Snapshot {
    let mut state = State::default();
    state.focused = Some(session.id.clone());
    state.sessions.insert(session.id.clone(), session);
    signal_with(Arc::new(state), SignalEquals::Never)
}

pub(super) fn catalog() -> Arc<ModelsSnapshot> {
    let role = RoleSelection {
        spec: "local::m0".into(),
        effort: Some(ReasoningEffort::High),
        inherited: false,
    };
    Arc::new(ModelsSnapshot {
        roles: ModelRoles {
            main: role.clone(),
            utility: RoleSelection {
                inherited: true,
                ..role
            },
        },
        models: (0..7)
            .map(|n| ModelChoice {
                provider_id: "local".into(),
                provider_name: "Local".into(),
                model_id: format!("m{n}"),
                display_name: format!("Model {n} (m{n})"),
                spec: format!("local::m{n}"),
                context_window: Some(100_000),
                max_output_tokens: None,
                subagent: n == 1,
                reasoning: n == 0,
                reasoning_efforts: if n == 0 {
                    vec![ReasoningEffort::High]
                } else {
                    vec![]
                },
                input_modalities: vec![],
                cost: None,
            })
            .collect(),
        providers: vec![],
        catalog_stale: true,
    })
}

pub(super) fn test_agent(status: SubagentStatus) -> Agent {
    Agent {
        parent_agent_id: "main".into(),
        name: "Helper".into(),
        live: Some(SubagentListItem {
            parent_agent_id: "main".into(),
            depth: 2,
            id: "child".into(),
            name: Some("Helper".into()),
            status,
            is_self: false,
            task_preview: "inspect".into(),
            pending: Default::default(),
            live_step: Default::default(),
            current_activity: Some("Checking files".into()),
            turns_completed: 2,
            last_worked: None,
            last_reply_preview: None,
            last_error: None,
        }),
        transcript: Transcript::from(vec![Arc::new(Block::Markdown("Agent answer".into()))]),
    }
}

pub(super) fn test_drawer() -> Drawer {
    Drawer {
        id: 7,
        model: "Utility model".into(),
        confirm_close: false,
        chat: Chat {
            transcript: Transcript::from(vec![Arc::new(Block::User("Side question".into()))]),
            retry: Some("Retry side chat".into()),
            ..Default::default()
        },
    }
}

#[test]
fn foreground_and_watch_updates_apply_the_same_snapshot_once() {
    use nsh_core::element::reactive::{Runtime, create_root};
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, (state, tabs, updates)) = create_root(|| {
        let state = signal_with(Arc::new(State::default()), SignalEquals::Never);
        let updates = stored(0);
        effect(move || {
            state.with(|_| updates.replace(updates.get() + 1));
        });
        (state, signal(BTreeMap::new()), updates)
    });
    let initial = updates.get();
    let mut latest = State::default();
    let session = latest.sessions.entry("chat".into()).or_default();
    session.id = "chat".into();
    session.drawer = Some(test_drawer());
    session.btw_open_seq = 1;
    let latest = Arc::new(latest);
    apply_snapshot(state, tabs, latest.clone());
    assert!(Arc::ptr_eq(&state.get_untracked(), &latest));
    assert!(right_panel::is_open(tabs, "chat"));
    apply_snapshot(state, tabs, latest);
    assert_eq!(updates.get(), initial + 1);
    owner.dispose();
}

#[test]
fn active_filters_and_modal_shortcuts_are_scoped_to_the_active_session() {
    use nsh_core::element::reactive::{Runtime, create_root};
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, ()) = create_root(|| {
        let mut session = Session::default();
        session.id = "chat".into();
        session.filter = Filter::Main;
        let pending = signal(Some((1, ("another".to_owned(), Filter::All))));
        assert_eq!(active_filter(&session, pending), Filter::Main);
        pending.set(Some((2, ("chat".into(), Filter::Child("worker".into())))));
        assert_eq!(
            active_filter(&session, pending),
            Filter::Child("worker".into())
        );
        let state = state_with_session(session);
        let delete = signal(None);
        assert!(!has_blocking_modal(state, delete));
        state.update(|s| {
            Arc::make_mut(s).overlay = Some(Overlay::Settings {
                tab: SettingsTab::General,
            })
        });
        assert!(!has_blocking_modal(state, delete));
        delete.set(Some(DeleteConfirm::Project {
            id: "pid".into(),
            name: "Project".into(),
        }));
        assert!(has_blocking_modal(state, delete));
        delete.set(None);
        state.update(|s| Arc::make_mut(s).overlay = Some(Overlay::Compact("chat".into())));
        assert!(has_blocking_modal(state, delete));
        state.update(|s| {
            let s = Arc::make_mut(s);
            s.overlay = None;
            s.sessions.get_mut("chat").unwrap().drawer = Some(Drawer {
                confirm_close: true,
                ..test_drawer()
            });
        });
        assert!(has_blocking_modal(state, delete));
    });
    owner.dispose();
}

#[test]
fn settings_mount_the_selected_controls_and_empty_states() {
    let s = Locale::En.strings();
    for (tab, expected) in [
        (
            SettingsTab::General,
            vec![
                s.language,
                s.appearance,
                s.prompt_prediction,
                s.desktop_notifications,
            ],
        ),
        (
            SettingsTab::Models,
            vec![s.default_models, s.stale, s.subagent],
        ),
        (SettingsTab::Skills, vec![s.no_skills]),
        (SettingsTab::Archived, vec![s.no_archived]),
    ] {
        let texts = render(move || {
            let mut state = State::default();
            state.overlay = Some(Overlay::Settings { tab });
            state.settings.models = Some(catalog());
            settings_page::pane(
                signal_with(Arc::new(state), SignalEquals::Never),
                signal(None),
            )
        });
        for label in expected {
            assert!(texts.iter().any(|text| text == label), "{label}: {texts:?}");
        }
    }
}

#[test]
fn side_panel_tabs_show_only_their_own_transcript_and_retry_state() {
    use right_panel::RightTab;
    for (tab, expected, absent) in [
        (
            RightTab::Btw,
            vec!["Utility model", "Side question", "Retry side chat"],
            "Agent answer",
        ),
        (
            RightTab::Subagent("child".into()),
            vec!["Agent answer", "Checking files"],
            "Side question",
        ),
        (RightTab::Cluster, vec!["Helper"], "Agent answer"),
    ] {
        let texts = render(move || {
            let mut session = Session::default();
            session.id = "s".into();
            session.drawer = Some(test_drawer());
            session.agents = Arc::new(BTreeMap::from([(
                "child".into(),
                test_agent(SubagentStatus::Running),
            )]));
            let state = state_with_session(session);
            let tabs = signal(BTreeMap::new());
            assert!(!right_panel::is_open(tabs, "s"));
            right_panel::toggle_sidebar(tabs, "s");
            assert!(right_panel::has_tab(tabs, "s", &RightTab::Cluster));
            right_panel::collapse_sidebar(tabs, "s");
            assert!(!right_panel::is_open(tabs, "s"));
            right_panel::open_tab(tabs, "s", tab.clone());
            assert!(right_panel::is_open(tabs, "s"));
            assert!(right_panel::has_tab(tabs, "s", &tab));
            assert!(!right_panel::has_tab(tabs, "other", &tab));
            right_panel::pane(
                state,
                signal(BTreeSet::new()),
                signal(BTreeSet::new()),
                signal(None),
                tabs,
            )
        });
        for label in expected {
            assert!(
                texts.iter().any(|text| text.contains(label)),
                "{label}: {texts:?}"
            );
        }
        assert!(!texts.iter().any(|text| text == absent));
    }
}

#[test]
fn session_dialogs_show_their_own_title_and_content() {
    let s = Locale::En.strings();
    for (overlay, title, body) in [
        (Overlay::Compact("s".into()), s.compact, s.focus),
        (
            Overlay::Fork {
                session: "s".into(),
                points: Default::default(),
            },
            s.fork,
            s.no_messages,
        ),
        (
            Overlay::Rewind {
                session: "s".into(),
                entries: Default::default(),
            },
            s.rewind,
            s.no_checkpoints,
        ),
    ] {
        let texts = render(move || {
            let mut state = State::default();
            state.overlay = Some(overlay);
            modal::host(
                signal_with(Arc::new(state), SignalEquals::Never),
                signal(None),
            )
        });
        for label in [title, body] {
            assert!(texts.iter().any(|text| text == label), "{label}: {texts:?}");
        }
    }
}

#[test]
fn markdown_mounts_quotes_lists_table_cells_and_inline_styles_in_reading_order() {
    let texts = render(|| {
        markdown::render_markdown(
            "# Title\n> quote\n1. first\n2. second\n\nName | Count\n--- | ---\nAlpha | 12\n\n**bold** and `code`\n---\n~~~rust\nfn main() {}\n~~~",
            Locale::En,
        )
    });
    let body = texts.join(" ");
    let mut rest = body.as_str();
    for part in [
        "Title",
        "quote",
        "1.",
        "first",
        "2.",
        "second",
        "Name",
        "Count",
        "Alpha",
        "12",
        "bold",
        "and",
        "code",
        "fn main() {}",
    ] {
        rest = rest
            .split_once(part)
            .unwrap_or_else(|| panic!("{part}: {texts:?}"))
            .1;
    }
}

#[test]
fn chinese_ui_labels_match_the_controls_they_describe() {
    for (label, expected) in [
        (UiLabel::Loading, "加载中"),
        (UiLabel::Close, "关闭"),
        (UiLabel::Back, "返回"),
        (UiLabel::NoItems, "未找到匹配项"),
        (UiLabel::Clear, "清除"),
        (UiLabel::Remove, "移除"),
        (UiLabel::Cancel, "取消"),
        (UiLabel::Apply, "应用"),
        (UiLabel::Done, "完成"),
        (UiLabel::Search, "搜索"),
        (UiLabel::ShowPassword, "显示密码"),
        (UiLabel::MoreTabs, "更多"),
    ] {
        assert_eq!(
            translate_ui_label_zh(label),
            Some(SharedString::from(expected))
        );
    }
}

#[test]
fn explicit_theme_preferences_control_both_window_and_content_colors() {
    use nsh_core::platform::Appearance;
    use nsh_ui::theme::ThemeAppearance;

    assert_eq!(nsh_appearance(ThemePreference::System), Appearance::System);
    assert_eq!(theme_appearance(ThemePreference::System), None);
    let color = AdaptiveColor::rgb(0x101010, 0xf0f0f0);
    for (pref, window, content, expected) in [
        (
            ThemePreference::Light,
            Appearance::Light,
            ThemeAppearance::Light,
            color.light,
        ),
        (
            ThemePreference::Dark,
            Appearance::Dark,
            ThemeAppearance::Dark,
            color.dark,
        ),
    ] {
        assert_eq!(nsh_appearance(pref), window);
        assert_eq!(theme_appearance(pref), Some(content));
        mount(move || {
            provide_context(computed(move || pref));
            assert_eq!(resolve_color(color), expected);
            view().into_element()
        });
    }
}

#[test]
fn conversation_shows_the_project_recovery_action_only_for_read_only_sessions() {
    let s = Locale::En.strings();
    for read_only in [false, true] {
        let texts = render(move || {
            let mut session = Session::default();
            session.id = "chat".into();
            session.read_only_reason = read_only.then(|| "Missing workspace".into());
            conversation::pane(
                state_with_session(session),
                signal(BTreeSet::new()),
                signal(BTreeSet::new()),
                signal(None),
                signal(true),
                signal(BTreeMap::new()),
            )
            .into_element()
        });
        assert_eq!(
            texts.iter().any(|t| t == "Missing workspace"),
            read_only,
            "{texts:?}"
        );
        assert_eq!(texts.iter().any(|t| t == s.repoint_primary), read_only);
        assert_eq!(texts.iter().any(|t| t == "Jarvix"), !read_only);
    }
}

#[test]
fn markdown_heading_sizes_and_inline_code_follow_their_text_context() {
    let (_, batch) = mount(|| {
        markdown::render_markdown(
            "# First\n## Second\n### Third\n#### Fourth\nInline `code`",
            Locale::En,
        )
    });
    for (body, size, height) in [
        ("First", 19., 28.),
        ("Second", 17., 26.),
        ("Third", 15., 24.),
        ("Fourth", 14., 22.),
    ] {
        let style = batch
            .items
            .iter()
            .find_map(|item| match item {
                MountItem::Text { text, .. } if text.text == body => Some(text.spans[0].style),
                _ => None,
            })
            .unwrap();
        assert_eq!(
            (style.font_size.0, style.line_height.0, style.font_weight),
            (size, height, 600)
        );
    }
    let sizes = batch
        .items
        .iter()
        .filter_map(|item| match item {
            MountItem::Text { text, .. } if text.text.contains("code") => Some(&text.spans),
            _ => None,
        })
        .flatten()
        .map(|span| span.style.font_size.0)
        .collect::<Vec<_>>();
    assert_eq!(sizes, [14., 13.]);
}

#[test]
fn fenced_code_virtualization_starts_at_eight_complete_chunks_and_keeps_line_boundaries() {
    for count in [64, 65] {
        let lines = (0..count).map(|i| format!("line {i}")).collect::<Vec<_>>();
        let code = lines.join("\n");
        let source = format!("~~~rust\n{code}\n~~~");
        let texts = render(move || {
            platform_scroll()
                .size_full()
                .child(markdown::render_markdown(&source, Locale::En))
                .into_element()
        });
        if count == 64 {
            assert!(texts.contains(&code));
        } else {
            assert!(texts.contains(&lines[..8].join("\n")), "{texts:?}");
            assert!(texts.contains(&lines[8..16].join("\n")));
            assert!(!texts.contains(&code));
        }
    }
}

#[tokio::test]
async fn waiting_for_a_reply_yields_to_questions_retries_and_streamed_text() {
    use jarvix_transport::{
        Directory, SessionStart,
        ask_user::{Choice, Prompt, Question},
    };

    let home = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let client = Directory::at(home.path())
        .client(root.path().into(), SessionStart::New)
        .unwrap();
    let turn = client.send_prompt("test".into(), vec![]).unwrap();
    client.interrupt(turn);
    let mut session = Session::default();
    session.id = "chat".into();
    session.main.turn = Some(turn);
    session.main.transcript = Transcript::from(vec![Arc::new(Block::User("prompt".into()))]);
    session
        .main
        .queue_steer(jarvix_transport::UserMessage::text("next"));
    session
        .main
        .queue_steer(jarvix_transport::UserMessage::text("last"));
    let display = |session: &Session| {
        let session = session.clone();
        render(move || {
            conversation::pane(
                state_with_session(session),
                signal(BTreeSet::new()),
                signal(BTreeSet::new()),
                signal(None),
                signal(false),
                signal(BTreeMap::new()),
            )
            .into_element()
        })
    };
    let s = Locale::En.strings();
    let labels = display(&session);
    assert!(labels.iter().any(|t| t == s.working));
    assert!(labels.contains(&Locale::En.queued_slash("next", 1)));
    session.main.ask = Some(Prompt {
        turn_id: turn,
        request_id: 12,
        call_id: "ask".into(),
        questions: vec![Question {
            header: Some("Format".into()),
            question: "Which format?".into(),
            multi_select: false,
            options: vec![Choice {
                label: "JSON".into(),
                description: Some("Machine readable".into()),
            }],
        }],
    });
    let labels = display(&session);
    assert!(!labels.iter().any(|t| t == s.working));
    for expected in [
        "Format",
        "Which format?",
        "JSON",
        "Machine readable",
        s.submit,
    ] {
        assert!(labels.iter().any(|t| t == expected), "{labels:?}");
    }
    session.main.ask = None;
    session.main.retry = Some("Retrying".into());
    assert!(!display(&session).iter().any(|t| t == s.working));
    session.main.retry = None;
    Arc::make_mut(&mut session.main.transcript.0).push(Arc::new(Block::Markdown("partial".into())));
    assert!(!display(&session).iter().any(|t| t == s.working));
}

#[test]
fn reduced_motion_disables_pulses_and_transition_durations() {
    let (mut core, batch) = mount(|| {
        let pulse = motion::pulse_running();
        text(move || format!("{} {}", motion::ms(180.), pulse.get())).into_element()
    });
    assert!(text_id(&batch, "180 true").is_some());
    core.set_environment(nsh_core::element::Environment {
        reduce_motion: true,
        ..Default::default()
    });
    assert!(text_id(&core.commit().unwrap(), "0 false").is_some());
}

#[test]
fn fork_dialog_identifies_numbered_turns_and_the_latest_conversation_separately() {
    use jarvix_transport::ForkPoint;
    let texts = render(|| {
        let mut state = State::default();
        state.overlay = Some(Overlay::Fork {
            session: "s".into(),
            points: Arc::new(vec![
                ForkPoint {
                    message_index: Some(9),
                    turn_number: Some(3),
                    preview: "Past answer".into(),
                    is_latest: false,
                },
                ForkPoint {
                    message_index: None,
                    turn_number: None,
                    preview: "Current conversation".into(),
                    is_latest: true,
                },
            ]),
        });
        modal::host(
            signal_with(Arc::new(state), SignalEquals::Never),
            signal(None),
        )
    });
    for label in [
        "#3",
        "Past answer",
        Locale::En.strings().latest,
        "Current conversation",
    ] {
        assert!(texts.iter().any(|t| t == label), "{label}: {texts:?}");
    }
}

#[test]
fn tables_scroll_horizontally_instead_of_squeezing_columns_below_their_minimum() {
    let (_, batch) = mount(|| {
        view()
            .w(px(180.))
            .child(markdown::render_markdown(
                "A | B | C\n--- | --- | ---\n1 | 2 | 3",
                Locale::En,
            ))
            .into_element()
    });
    let scroll = batch
        .items
        .iter()
        .find_map(|item| match item {
            MountItem::ScrollConfig {
                id,
                horizontal: true,
                ..
            } => Some(*id),
            _ => None,
        })
        .unwrap();
    assert!(
        batch
            .items
            .iter()
            .any(|item| matches!(item, MountItem::ScrollContent { id, size }
        if *id == scroll && size.width.0 == 330.))
    );
}

#[test]
fn streamed_replies_switch_to_a_virtual_list_after_thirty_two_paragraphs() {
    for count in [32, 33] {
        let source = (0..count)
            .map(|i| format!("paragraph {i}"))
            .collect::<Vec<_>>()
            .join("\n\n");
        let (core, batch) = mount(move || {
            let block = Arc::new(Block::Markdown(source));
            platform_scroll()
                .h(px(80.))
                .w_full()
                .child(markdown::render_tail(
                    move || Some(block.clone()),
                    computed(|| Locale::En),
                ))
                .into_element()
        });
        assert!(text_id(&batch, "paragraph 0").is_some());
        let position = batch.items.iter().find_map(|item| match item {
            MountItem::Create { id, .. } => core.list_scroll_position(*id),
            _ => None,
        });
        assert_eq!(position.map(|p| p.index), (count > 32).then_some(0));
    }
}
