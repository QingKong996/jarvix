use super::right_panel::{RightTab, SessionTabs};
use crate::state::{Agent, Transcript};
use std::collections::BTreeMap;

#[test]
fn right_tab_key_round_trips_all_variants() {
    for tab in [
        RightTab::Cluster,
        RightTab::Btw,
        RightTab::Subagent("worker-1".into()),
    ] {
        assert_eq!(RightTab::from_key(&tab.key()), Some(tab));
    }
    assert_eq!(RightTab::from_key(""), None);
    assert_eq!(RightTab::from_key("agent:"), None);
    assert_eq!(RightTab::from_key("unknown"), None);
}

#[test]
fn session_tabs_support_parallel_open_switch_close_and_collapse() {
    let mut tabs = SessionTabs::default();
    assert!(!tabs.open);

    tabs.toggle_sidebar();
    assert!(tabs.open);
    assert_eq!(tabs.tabs, vec![RightTab::Cluster]);
    assert_eq!(tabs.active, Some(RightTab::Cluster));

    tabs.open_tab(RightTab::Btw);
    tabs.open_tab(RightTab::Subagent("a1".into()));
    assert_eq!(
        tabs.tabs,
        vec![
            RightTab::Cluster,
            RightTab::Btw,
            RightTab::Subagent("a1".into())
        ]
    );
    assert_eq!(tabs.active, Some(RightTab::Subagent("a1".into())));

    tabs.open_tab(RightTab::Btw);
    assert_eq!(tabs.tabs.len(), 3);
    assert_eq!(tabs.active, Some(RightTab::Btw));

    tabs.toggle_sidebar();
    assert!(!tabs.open);
    assert_eq!(tabs.tabs.len(), 3);

    tabs.toggle_sidebar();
    assert!(tabs.open);
    assert_eq!(tabs.active, Some(RightTab::Btw));

    tabs.close_tab(&RightTab::Btw);
    assert!(tabs.open);
    assert_eq!(
        tabs.tabs,
        vec![RightTab::Cluster, RightTab::Subagent("a1".into())]
    );
    assert_eq!(tabs.active, Some(RightTab::Subagent("a1".into())));

    tabs.close_tab(&RightTab::Subagent("a1".into()));
    assert!(tabs.open);
    assert_eq!(tabs.active, Some(RightTab::Cluster));

    tabs.close_tab(&RightTab::Cluster);
    assert!(!tabs.open);
    assert!(tabs.tabs.is_empty());
    assert_eq!(tabs.active, None);
}

#[test]
fn session_tabs_prune_missing_subagents_without_closing_other_tabs() {
    let mut tabs = SessionTabs::default();
    tabs.open_tab(RightTab::Cluster);
    tabs.open_tab(RightTab::Subagent("alive".into()));
    tabs.open_tab(RightTab::Subagent("gone".into()));

    let mut agents = BTreeMap::new();
    agents.insert(
        "alive".into(),
        Agent {
            name: "Alive".into(),
            live: None,
            transcript: Transcript::default(),
        },
    );

    tabs.prune_missing_subagents(&agents);
    assert!(tabs.open);
    assert_eq!(
        tabs.tabs,
        vec![RightTab::Cluster, RightTab::Subagent("alive".into())]
    );
    assert_eq!(tabs.active, Some(RightTab::Subagent("alive".into())));
}

#[test]
fn drawer_sync_tracks_background_reopens_and_releases_removed_sessions() {
    use super::right_panel::sync_sessions;
    use crate::state::{Chat, Drawer, State};
    let mut tabs = BTreeMap::new();
    let mut state = State::default();
    let session = state.sessions.entry("background".into()).or_default();
    session.id = "background".into();
    session.drawer = Some(Drawer {
        id: 1,
        model: String::new(),
        chat: Chat::default(),
        confirm_close: false,
    });
    sync_sessions(&mut tabs, &State::default(), &state);
    assert!(tabs.is_empty());
    let mut opened = state.clone();
    opened.sessions.get_mut("background").unwrap().btw_open_seq = 1;
    sync_sessions(&mut tabs, &state, &opened);
    let entry = tabs.get_mut("background").unwrap();
    assert_eq!(entry.active, Some(RightTab::Btw));
    entry.toggle_sidebar();
    sync_sessions(&mut tabs, &opened, &opened);
    assert!(!tabs["background"].open);
    let mut reopened = opened.clone();
    reopened
        .sessions
        .get_mut("background")
        .unwrap()
        .btw_open_seq = 2;
    sync_sessions(&mut tabs, &opened, &reopened);
    assert!(tabs["background"].open);
    let mut closed = reopened.clone();
    closed.sessions.get_mut("background").unwrap().drawer = None;
    sync_sessions(&mut tabs, &reopened, &closed);
    assert!(tabs["background"].tabs.is_empty());
    sync_sessions(&mut tabs, &closed, &State::default());
    assert!(tabs.is_empty());
}
