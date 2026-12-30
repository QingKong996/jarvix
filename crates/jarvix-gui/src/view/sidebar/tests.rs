use super::*;
use crate::view::tests::render;
use jarvix_transport::{Directory, directory::IndexedSession, session_store::SessionSummary};
use nsh_core::{ApproxTextEngine, Core, MountItem};
use tempfile::tempdir;

fn project(count: usize) -> ProjectRow {
    let home = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let info = Directory::at(home.path())
        .registry()
        .create(root.path(), Some("Demo"))
        .unwrap();
    let rows = (0..count)
        .map(|i| IndexedSession {
            summary: SessionSummary {
                project_id: info.project.id.clone(),
                id: format!("s{i}"),
                parent_session_id: None,
                created_at: String::new(),
                updated_at: nsh_ui::chrono::Utc::now(),
                title: None,
                title_generating: false,
                preview: format!("Saved {i}"),
            },
            archived_at: None,
        })
        .collect();
    ProjectRow {
        id: info.project.id.to_string(),
        info,
        read_only_reason: None,
        rows: Arc::new(rows),
        has_more: false,
    }
}

#[test]
fn collapsed_projects_count_live_sessions_once_and_keep_the_focused_row_visible() {
    let mut project = project(8);
    let pid = project.info.project.id.to_string();
    let mut live = BTreeMap::new();
    for (id, project) in [("new", pid.as_str()), ("s1", &pid), ("other", "different")] {
        let mut session = Session::default();
        session.id = id.into();
        session.title = Some(format!("Live {id}"));
        live.insert(
            id.to_owned(),
            (project.to_owned(), SessionItem::open(&session, Locale::En)),
        );
    }
    let collapsed = project_item(&live, Locale::En, &project, false, Some("s7"));
    let ids = collapsed
        .sessions
        .iter()
        .map(|r| r.id.as_str())
        .collect::<Vec<_>>();
    assert_eq!(ids, ["new", "s0", "s1", "s2", "s3", "s4", "s7"]);
    assert!(collapsed.hidden);
    assert_eq!(collapsed.sessions[2].title, "Live s1");
    assert!(!collapsed.sessions[1].open);
    assert!(collapsed.sessions[2].open);
    assert!(!collapsed.read_only);
    project.read_only_reason = Some("offline".into());
    project.has_more = true;
    let expanded = project_item(&live, Locale::En, &project, true, None);
    assert_eq!(expanded.sessions.len(), 9);
    assert!(!expanded.hidden);
    assert!(expanded.read_only && expanded.has_more);
    Arc::make_mut(&mut project.rows).truncate(5);
    let exact = project_item(&live, Locale::En, &project, false, None);
    assert_eq!(exact.sessions.len(), 6);
    assert!(!exact.hidden);
}

#[test]
fn saved_and_live_rows_distinguish_generating_titles_and_locked_sessions() {
    let mut project = project(1);
    let row = &mut Arc::make_mut(&mut project.rows)[0];
    let locale = Locale::En;
    let item = |row: &IndexedSession| SessionItem::indexed(row, locale);
    assert_eq!(item(row).title, "Saved 0");
    row.summary.title_generating = true;
    assert_eq!(item(row).title, locale.strings().generating);
    assert!(item(row).running);
    row.summary.title = Some("Explicit".into());
    assert_eq!(item(row).title, "Explicit");
    row.summary.title = Some("  ".into());
    assert_eq!(item(row).title, "Saved 0");
    row.summary.preview.clear();
    assert_eq!(item(row).title, locale.strings().new_session);

    let mut session = Session::default();
    session.generating = true;
    let open = |s: &Session| SessionItem::open(s, locale);
    assert_eq!(open(&session).title, locale.strings().generating);
    assert!(open(&session).running);
    assert!(!open(&session).locked);
    session.title = Some("Current".into());
    assert_eq!(open(&session).title, "Current");
    session.generating = false;
    session.syncing = true;
    session.unread = true;
    let row = open(&session);
    assert!(row.locked && row.unread && !row.running);
    session.syncing = false;
    session.starting = true;
    let row = open(&session);
    assert!(row.running && row.locked);
}

#[test]
fn sidebar_renders_only_visible_sessions_and_the_next_page_control() {
    let texts = render(|| {
        let mut state = State::default();
        state.projects = Arc::new(vec![project(8)]);
        state.opening = Some("s7".into());
        pane(
            signal_with(Arc::new(state), SignalEquals::Never),
            signal(None),
            signal(true),
            signal(BTreeSet::new()),
            signal(BTreeSet::new()),
            signal(None),
        )
        .into_element()
    });
    for label in [
        "Demo",
        "Saved 0",
        "Saved 5",
        "Saved 7",
        Locale::En.strings().show_more,
    ] {
        assert!(texts.iter().any(|text| text == label), "{label}: {texts:?}");
    }
    assert!(!texts.iter().any(|text| text == "Saved 6"));
}

#[test]
fn project_dialog_uses_the_requested_project_and_shows_the_unavailable_workspace() {
    let texts = render(|| {
        let mut row = project(0);
        row.read_only_reason = Some("Workspace missing".into());
        let mut state = State::default();
        state.overlay = Some(Overlay::Project(row.info.project.id.to_string()));
        state.projects = Arc::new(vec![row]);
        modal::host(
            signal_with(Arc::new(state), SignalEquals::Never),
            signal(None),
        )
    });
    let s = Locale::En.strings();
    for label in [
        s.project,
        s.workspaces,
        s.rename,
        "Workspace missing",
        s.repoint_primary,
    ] {
        assert!(texts.iter().any(|text| text == label), "{label}: {texts:?}");
    }
}

#[test]
fn writable_projects_start_expanded_and_unavailable_projects_can_be_opened_for_browsing() {
    use crate::view::tests::mount;

    for read_only in [false, true] {
        for toggled in [false, true] {
            let (_, batch) = mount(move || {
                let mut row = project(1);
                row.read_only_reason = read_only.then(|| "offline".into());
                let mut projects = BTreeSet::new();
                if toggled {
                    projects.insert(row.info.project.id.to_string());
                }
                let mut state = State::default();
                state.projects = Arc::new(vec![row]);
                pane(
                    signal_with(Arc::new(state), SignalEquals::Never),
                    signal(None),
                    signal(true),
                    signal(projects),
                    signal(BTreeSet::new()),
                    signal(None),
                )
                .into_element()
            });
            let visible = batch.items.iter().any(|item| {
                matches!(item, MountItem::Text { text, .. }
                if text.text == "Saved 0")
            });
            assert_eq!(visible, read_only == toggled);
            let can_create = batch.items.iter().any(|item| {
                matches!(item, MountItem::ViewProps { props, .. }
                if props.accessibility.label.as_deref() == Some(Locale::En.strings().new_chat))
            });
            assert_eq!(can_create, !read_only);
        }
    }
}

#[test]
fn new_chat_shortcut_prefers_the_active_project_and_falls_back_to_a_writable_one() {
    let mut state = State::default();
    assert_eq!(new_chat_project(&state), None);
    let first = project(0);
    let second = project(0);
    let first_id = first.info.project.id.to_string();
    let second_id = second.info.project.id.to_string();
    state.projects = Arc::new(vec![first, second]);
    assert_eq!(new_chat_project(&state).as_ref(), Some(&first_id));
    let session = state.sessions.entry("chat".into()).or_default();
    session.project = second_id.clone();
    state.focused = Some("chat".into());
    assert_eq!(new_chat_project(&state), Some(second_id));
    Arc::make_mut(&mut state.projects)[1].read_only_reason = Some("offline".into());
    assert_eq!(new_chat_project(&state), Some(first_id));
    Arc::make_mut(&mut state.projects)[0].read_only_reason = Some("missing".into());
    assert_eq!(new_chat_project(&state), None);
}

struct Sidebar;

impl Component for Sidebar {
    type Props = ();
    type Event = NoEvent;

    fn view(_: (), _: Scope<NoEvent>) -> impl IntoElement {
        let _ = provide_theme_scope_with(GITHUB_THEME.clone(), || {
            theme_appearance(ThemePreference::default())
        });
        let home = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let mut state = State::default();
        state.locale = Locale::ZhCn;
        for (mode, name, title) in [
            (InteractionMode::Normal, "Solo", "Direct chat"),
            (InteractionMode::Delegation, "Team", "Team chat"),
        ] {
            let info = Directory::at(home.path())
                .for_mode(mode)
                .registry()
                .create(workspace.path(), Some(name))
                .unwrap();
            let mut session = Session::default();
            session.id = scoped_id(mode, "session");
            session.title = Some(title.into());
            session.project = scoped_id(mode, info.project.id.as_str());
            Arc::make_mut(&mut state.projects).push(ProjectRow {
                id: session.project.clone(),
                info,
                read_only_reason: None,
                rows: Arc::default(),
                has_more: false,
            });
            state.sessions.insert(session.id.clone(), session);
        }
        pane(
            signal_with(Arc::new(state), SignalEquals::Never),
            signal(None),
            signal(true),
            signal(BTreeSet::new()),
            signal(BTreeSet::new()),
            signal(None),
        )
    }
}

#[test]
fn sidebar_groups_sessions_by_mode_with_delegation_first() {
    let mut core = Core::new(
        ApproxTextEngine,
        size(px(f32::from(SidebarWidths::default().left)), px(560.)),
    );
    core.mount_root(&Root::of::<Sidebar>());
    let batch = core.commit().unwrap();
    let labels = [
        "委托模式",
        "Team",
        "Team chat",
        "普通模式",
        "Solo",
        "Direct chat",
    ];
    let positions = labels.map(|label| {
        let id = batch
            .items
            .iter()
            .find_map(|item| match item {
                MountItem::Text { id, text, .. } if text.text == label => Some(*id),
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing sidebar label: {label}"));
        let bounds = core.measure(id).unwrap();
        assert!(bounds.frame.size.width.0 > 0.);
        bounds.page.y.0
    });
    assert!(
        positions.windows(2).all(|pair| pair[0] < pair[1]),
        "{positions:?}"
    );
}
