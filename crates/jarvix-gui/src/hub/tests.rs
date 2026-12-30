mod chat;
mod delegation;
mod drafts;
mod goal_notifications;
mod navigation;
mod optimistic;
mod streaming;

use super::input::{Clipboard, Paste};
use super::*;
use drafts::wait_for_defaults;
use jarvix_transport::{
    ProviderProtocol, SessionStart, TurnEvent, TurnEventKind, UserMessage,
    ask_user::Prompt,
    config::ModelConfig,
    models::{ModelRole, ProviderDraft},
    skills::{SkillEntry, SkillInvocation},
    subagent::{LiveStep, LiveStepItem},
    view_image::encode_rgba_image,
};
use std::{collections::BTreeMap, fs, time::Duration};
use tempfile::{TempDir, tempdir};

struct Fixture {
    hub: Hub,
    home: TempDir,
    root: TempDir,
    project: String,
}

impl Fixture {
    fn new() -> Self {
        let home = tempdir().unwrap();
        let root = tempdir().unwrap();
        let mut hub = Hub::new(
            Directory::at(home.path()),
            Some(home.path().join("history.jsonl")),
        )
        .unwrap();
        let project = add_project(&mut hub, &root, "First");
        Self {
            hub,
            home,
            root,
            project,
        }
    }
    fn session(&mut self) -> String {
        live_session(&mut self.hub, &self.project)
    }
}

fn live_session(hub: &mut Hub, project: &str) -> String {
    let client = hub
        .directory
        .client(PathBuf::new(), SessionStart::Project(project.into()))
        .unwrap();
    let id = client.session_id();
    hub.track(client).unwrap();
    id
}

fn add_project(hub: &mut Hub, root: &TempDir, name: &str) -> String {
    let project = hub
        .directory
        .registry()
        .create(root.path(), Some(name))
        .unwrap();
    hub.refresh(false).unwrap();
    project.project.id.to_string()
}

fn start(client: &Client) -> jarvix_transport::TurnId {
    let turn = client.send_prompt("test".into(), vec![]).unwrap();
    client.interrupt(turn);
    turn
}

#[tokio::test]
async fn identified_background_events_route_by_both_ids_without_switching_focus() {
    let mut f = Fixture::new();
    let first = f.session();
    let second = f.session();
    let root = tempdir().unwrap();
    let other = add_project(&mut f.hub, &root, "Other");
    let third = live_session(&mut f.hub, &other);
    let turn_id = start(&f.hub.client(&first).unwrap());
    let event = |kind| Event::Turn(TurnEvent { turn_id, kind });
    let send = |hub: &mut Hub, project: &str, session: &str, event| {
        hub.update(Update::Event(IdentifiedEvent {
            project_id: project.into(),
            session_id: session.into(),
            event,
        }))
        .unwrap()
    };
    for (id, project) in [
        (&first, &f.project),
        (&second, &f.project),
        (&third, &other),
    ] {
        send(&mut f.hub, project, id, event(TurnEventKind::Started));
        send(
            &mut f.hub,
            project,
            id,
            event(TurnEventKind::TextDelta(id.clone())),
        );
    }
    send(
        &mut f.hub,
        &other,
        &first,
        event(TurnEventKind::TextDelta("wrong project".into())),
    );
    send(
        &mut f.hub,
        &f.project,
        &first,
        event(TurnEventKind::AskUserChanged(Some(Prompt {
            turn_id,
            request_id: 7,
            call_id: "q".into(),
            questions: vec![],
        }))),
    );
    send(
        &mut f.hub,
        &f.project,
        &second,
        Event::SessionTitle {
            session_id: second.clone(),
            title: Some("Title".into()),
            generating: false,
        },
    );
    assert_eq!(f.hub.state.active().unwrap().id, third);
    for id in [&first, &second, &third] {
        let s = &f.hub.state.sessions[id];
        assert!(s.running());
        assert_eq!(
            s.main.transcript.0[0].as_ref(),
            &Block::Markdown(id.clone())
        );
        assert_eq!(s.unread, id != &third);
    }
    assert_eq!(f.hub.state.sessions[&first].ask().unwrap().request_id, 7);
    assert_eq!(
        f.hub.state.sessions[&second].title.as_deref(),
        Some("Title")
    );
    f.hub.resume(&first).unwrap();
    assert!(!f.hub.state.sessions[&first].unread);
    send(
        &mut f.hub,
        &f.project,
        &first,
        Event::Idle(TurnExitReason::Completed),
    );
    assert!(!f.hub.state.active().unwrap().busy());
    assert!(f.hub.state.active().unwrap().ask().is_none());
    assert!(f.hub.state.sessions[&second].busy());
}

#[tokio::test]
async fn subscribed_clients_forward_real_events_and_release_session_writers() {
    let mut f = Fixture::new();
    let a = f.session();
    let b = f.session();
    f.hub.command(&a, Command::OpenBtw).unwrap();
    f.hub.command(&a, Command::CloseBtw).unwrap();
    for id in [&a, &b] {
        f.hub.edit(id, Pane::Main, "hello".into(), 5).unwrap();
        f.hub.command(id, Command::Submit(Pane::Main)).unwrap();
        f.hub.command(id, Command::Interrupt).unwrap();
    }
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut idle = vec![];
        while idle.len() < 2 {
            let update = f.hub.incoming.recv().await.unwrap();
            if let Update::Event(item) = &update
                && matches!(item.event, Event::Idle(_))
            {
                assert_eq!(item.project_id, f.project);
                idle.push(item.session_id.clone());
            }
            f.hub.update(update).unwrap();
        }
        assert!(idle.contains(&a) && idle.contains(&b));
    })
    .await
    .unwrap();
    assert_eq!(f.hub.state.focused, Some(b));
    assert!(f.hub.state.sessions[&a].unread);
    let directory = f.hub.directory.clone();
    let open = || directory.client(PathBuf::new(), SessionStart::Resume(Some(a.clone())));
    assert!(open().is_err());
    let (store, worker) = f.hub.start();
    assert!(store.take_notifications().is_some());
    assert!(store.clone().take_notifications().is_none());
    shutdown(store, worker).await;
    assert!(open().is_ok());
}

async fn shutdown(store: Store, worker: JoinHandle<()>) {
    let state = store.state.clone();
    store.dispatch(Action::Quit);
    drop(store);
    tokio::time::timeout(Duration::from_secs(10), worker)
        .await
        .expect("hub did not stop after Quit")
        .unwrap();
    assert!(state.borrow().quitting);
}

#[test]
fn saved_and_live_agent_filters_preserve_the_main_target() {
    let mut session = Session::default();
    let mut agents = BTreeMap::new();
    for name in ["saved", "running"] {
        let log = Transcript::live(
            None,
            &Arc::default(),
            &[],
            &LiveStep {
                committed_len: 0,
                items: vec![
                    LiveStepItem::Thinking("thinking".into()),
                    LiveStepItem::Reply(name.into()),
                ],
            },
        );
        agents.insert(
            name.into(),
            Agent {
                parent_agent_id: "main".into(),
                name: name.into(),
                live: None,
                transcript: log,
            },
        );
    }
    session.agents = Arc::new(agents);
    assert_eq!(
        session.transcript(&session.filter),
        Some(&session.main.transcript)
    );
    assert_eq!(session.recipient(), None);
    session.filter = Filter::Main;
    assert_eq!(
        session.transcript(&session.filter),
        Some(&session.main.transcript)
    );
    assert_eq!(session.recipient(), None);
    session.filter = Filter::Child("running".into());
    assert_eq!(session.recipient(), Some("running"));
    let log = session.transcript(&session.filter).unwrap();
    assert_eq!(log.0[1].as_ref(), &Block::Markdown("running".into()));
}

#[tokio::test]
async fn side_chat_restores_collapsed_and_rejects_stale_turns() {
    let mut f = Fixture::new();
    let id = f.session();
    let hub = &mut f.hub;
    hub.command(&id, Command::OpenBtw).unwrap();
    hub.edit(&id, Pane::Main, "main".into(), 4).unwrap();
    hub.edit(&id, Pane::Btw, "side".into(), 4).unwrap();
    hub.command(&id, Command::OpenBtw).unwrap();
    let drawer = hub.state.active().unwrap().drawer.as_ref().unwrap();
    assert_eq!(drawer.chat.composer.text, "side");
    let old = drawer.id;
    hub.command(&id, Command::CloseBtw).unwrap();
    let drawer = hub.state.active().unwrap().drawer.as_ref().unwrap();
    assert!(drawer.confirm_close);
    hub.command(&id, Command::ConfirmCloseBtw(false)).unwrap();
    let drawer = hub.state.active().unwrap().drawer.as_ref().unwrap();
    assert!(!drawer.confirm_close);
    assert_eq!(drawer.chat.composer.text, "side");
    hub.command(&id, Command::CloseBtw).unwrap();
    hub.command(&id, Command::ConfirmCloseBtw(true)).unwrap();
    assert!(hub.state.active().unwrap().drawer.is_none());
    hub.command(&id, Command::OpenBtw).unwrap();
    let current = hub.state.active().unwrap().drawer.as_ref().unwrap().id;
    assert_ne!(current, old);
    let client = hub.client(&id).unwrap();
    let turn_id = client
        .send_btw_message("test".into(), UserMessage::text("test").content)
        .unwrap();
    client.interrupt_btw(current, turn_id);
    for (btw_id, text) in [(old, "ignored"), (current, "reply")] {
        hub.state.route(IdentifiedEvent {
            session_id: id.clone(),
            project_id: f.project.clone(),
            event: Event::BtwTurn {
                btw_id,
                event: TurnEvent {
                    turn_id,
                    kind: TurnEventKind::TextDelta(text.into()),
                },
            },
        });
    }
    let session = hub.state.active().unwrap();
    assert_eq!(session.main.composer.text, "main");
    assert!(session.main.transcript.0.is_empty());
    assert_eq!(
        session.drawer.as_ref().unwrap().chat.transcript.0[0].as_ref(),
        &Block::Markdown("reply".into())
    );
    drop(client);
    hub.forget(&id);
    hub.resume(&id).unwrap();
    assert!(hub.state.active().unwrap().drawer.is_some());
    assert_eq!(hub.state.active().unwrap().btw_open_seq, 0);
}

#[test]
fn commands_skill_and_file_completions_respect_the_pane_and_cursor() {
    let mut composer = Composer::default();
    composer.edit("/re".into(), 3, Pane::Main, &[]);
    assert_eq!(
        composer.completion.as_ref().unwrap().items,
        ["/rewind", "/resume"]
    );
    composer.accept(0);
    assert_eq!(composer.text, "/rewind ");
    assert_eq!(Slash::parse(&composer.text), Some(Slash::Rewind));
    assert_eq!(
        Slash::parse("/resume abc"),
        Some(Slash::Sessions(Some("abc".into())))
    );
    assert_eq!(Slash::parse("/clear"), Some(Slash::New));
    assert_eq!(
        Slash::parse("/compact focus"),
        Some(Slash::Compact(Some("focus".into())))
    );
    assert_eq!(
        Slash::parse("/btw check"),
        Some(Slash::Btw(Some("check".into())))
    );
    assert_eq!(Slash::parse("/unknown"), None);
    let entries =
        [SkillInvocation::AutoAndManual, SkillInvocation::AutoOnly].map(|invocation| SkillEntry {
            name: "fetch".into(),
            description: String::new(),
            enabled: true,
            argument_hint: None,
            invocation,
        });
    let before = "开始 $fe";
    composer.edit(format!("{before} now"), before.len(), Pane::Main, &entries);
    assert_eq!(composer.completion.as_ref().unwrap().items, ["$fetch"]);
    composer.accept(0);
    assert_eq!(composer.text, "开始 $fetch now");
    for text in ["/mo", "$fe", "mail@host"] {
        composer.edit(text.into(), text.len(), Pane::Btw, &entries);
        assert!(composer.completion.is_none());
    }
    let root = tempdir().unwrap();
    let extra = tempdir().unwrap();
    for path in [root.path(), extra.path()] {
        fs::write(path.join("very special.rs"), "").unwrap();
    }
    let items = input::files(&[root.path().into(), extra.path().into()], "vspr", || false);
    assert_eq!(items.len(), 2);
    assert!(
        items
            .iter()
            .all(|v| v.starts_with("@\"") && v.ends_with("special.rs\""))
    );
    composer.edit("@src/lib".into(), 8, Pane::Btw, &[]);
    assert_eq!(composer.completion.unwrap().query, "src/lib");
}

#[test]
fn file_completion_stops_on_empty_query_and_keeps_the_best_matches_in_order() {
    use nucleo_matcher::{
        Config, Matcher,
        pattern::{CaseMatching, Normalization, Pattern},
    };
    use std::cell::Cell;

    let root = tempdir().unwrap();
    let roots = [root.path().to_path_buf()];
    for index in 0..COMPLETION_LIMIT * 2 {
        fs::write(root.path().join(format!("old-sample-{index:03}.rs")), "").unwrap();
    }
    fs::write(root.path().join("sample.rs"), "").unwrap();
    let visits = Cell::new(0);
    let items = input::files(&roots, "", || {
        visits.set(visits.get() + 1);
        false
    });
    assert_eq!(items.len(), COMPLETION_LIMIT);
    assert_eq!(visits.get(), COMPLETION_LIMIT);
    assert!(input::files(&roots, "sample", || true).is_empty());

    let paths = ignore::WalkBuilder::new(root.path())
        .require_git(false)
        .build()
        .flatten()
        .filter(|entry| entry.depth() > 0)
        .map(|entry| entry.file_name().to_string_lossy().into_owned());
    let mut matcher = Matcher::new(Config::DEFAULT.match_paths());
    let expected = Pattern::parse("sample", CaseMatching::Smart, Normalization::Smart)
        .match_list(paths, &mut matcher)
        .into_iter()
        .take(COMPLETION_LIMIT)
        .map(|(path, _)| format!("@{path}"))
        .collect::<Vec<_>>();
    assert_eq!(input::files(&roots, "sample", || false), expected);
}

#[tokio::test]
async fn queued_slash_waits_for_idle_and_cancel_drops_pending_actions() {
    let mut f = Fixture::new();
    let id = f.session();
    let hub = &mut f.hub;
    let idle = |reason| {
        Update::Event(IdentifiedEvent {
            session_id: id.clone(),
            project_id: f.project.clone(),
            event: Event::Idle(reason),
        })
    };
    hub.session(&id).unwrap().waiting = true;
    hub.edit(&id, Pane::Main, "/fork".into(), 5).unwrap();
    hub.command(&id, Command::Submit(Pane::Main)).unwrap();
    assert!(hub.state.overlay.is_none());
    assert_eq!(hub.state.active().unwrap().queued.len(), 1);
    hub.update(idle(TurnExitReason::Completed)).unwrap();
    assert!(matches!(hub.state.overlay, Some(Overlay::Fork { .. })));
    hub.dispatch(Action::Overlay(None)).unwrap();
    hub.session(&id).unwrap().waiting = true;
    hub.command(&id, Command::Slash(Slash::New)).unwrap();
    hub.command(&id, Command::Slash(Slash::Settings(SettingsTab::Providers)))
        .unwrap();
    assert!(matches!(
        hub.state.overlay,
        Some(Overlay::Settings {
            tab: SettingsTab::Providers,
            ..
        })
    ));
    hub.update(idle(TurnExitReason::Cancelled)).unwrap();
    assert!(hub.state.active().unwrap().queued.is_empty());
    assert_eq!(hub.clients.len(), 1);
}

#[tokio::test]
async fn settings_refresh_all_projects_and_keep_local_models() {
    let mut f = Fixture::new();
    let first = f.session();
    let second = f.session();
    let root = tempdir().unwrap();
    let other = add_project(&mut f.hub, &root, "Other");
    let hub = &mut f.hub;
    let third = live_session(hub, &other);
    hub.command(&second, Command::SwitchModel("local::only".into(), None))
        .unwrap();
    hub.state.focus(&first);
    hub.global_settings(SettingsAction::ProviderModels("shared".into()))
        .unwrap();
    hub.global_settings(SettingsAction::SaveProvider(ProviderDraft {
        original_id: None,
        id: "shared".into(),
        name: "Shared".into(),
        protocol: ProviderProtocol::Auto,
        base_url: "http://localhost:8123".into(),
        api_key: String::new(),
        api_key_env: String::new(),
    }))
    .unwrap();
    hub.global_settings(SettingsAction::SaveModel {
        provider: "shared".into(),
        original: None,
        id: "small".into(),
        detail: Box::new(ModelConfig::default()),
    })
    .unwrap();
    hub.global_settings(SettingsAction::AllowSubagent {
        provider: "shared".into(),
        model: "small".into(),
        allowed: true,
    })
    .unwrap();
    hub.global_settings(SettingsAction::SwitchRole(
        ModelRole::Utility,
        "shared::small".into(),
        None,
    ))
    .unwrap();
    let mode = jarvix_transport::config::PermissionMode::FullAccess;
    hub.global_settings(SettingsAction::SetPermissionMode(mode))
        .unwrap();
    assert_eq!(hub.state.settings.permission_mode, mode);
    for id in [&second, &third] {
        let client = hub.client(id).unwrap();
        assert_eq!(client.permission_mode(), mode);
        assert!(client.provider_models("shared")[0].subagent);
        assert_eq!(client.model().roles.utility.spec, "shared::small");
        let models = hub.state.sessions[id].models.as_ref().unwrap();
        assert_eq!(models.roles.utility.spec, "shared::small");
    }
    assert!(hub.state.settings.choices[0].subagent);
    assert_eq!(hub.client(&second).unwrap().model().spec, "local::only");
    hub.global_settings(SettingsAction::ResetRole(ModelRole::Utility))
        .unwrap();
    assert!(hub.client(&third).unwrap().model().roles.utility.inherited);
}

#[tokio::test]
async fn project_mutations_rebind_missing_primary_and_preserve_workspace_files() {
    let mut f = Fixture::new();
    assert!(f.hub.clients.is_empty());
    let id = f.session();
    let extra = tempdir().unwrap();
    let replacement = tempdir().unwrap();
    let hub = &mut f.hub;
    let project = f.project;
    let effort = Some(jarvix_transport::ReasoningEffort::High);
    hub.command(&id, Command::SwitchModel("local::model".into(), effort))
        .unwrap();
    let (tx, rx) = watch::channel(Arc::new(hub.state.clone()));
    hub.snapshots = Some(tx);
    hub.project(ProjectAction::Rename {
        project: project.clone(),
        workspace: None,
        name: "Renamed".into(),
    })
    .unwrap();
    assert_eq!(rx.borrow().projects[0].info.project.name, "Renamed");
    assert_eq!(hub.state.projects[0].info.project.name, "Renamed");
    assert_eq!(hub.state.sessions[&id].effort, effort);
    hub.project(ProjectAction::Add {
        project: project.clone(),
        path: extra.path().into(),
    })
    .unwrap();
    assert_eq!(hub.state.sessions[&id].roots.len(), 2);
    let workspace = hub.state.projects[0].info.workspaces[1].id.to_string();
    hub.project(ProjectAction::Remove {
        project: project.clone(),
        workspace,
    })
    .unwrap();
    assert_eq!(hub.state.sessions[&id].roots.len(), 1);
    assert!(extra.path().exists());
    f.root.close().unwrap();
    hub.refresh(false).unwrap();
    assert!(hub.state.projects[0].read_only_reason.is_some());
    assert!(hub.state.sessions[&id].read_only_reason.is_some());
    assert!(hub.open_draft(&project).is_err());
    assert!(
        hub.command(&id, Command::SwitchModel("test".into(), None))
            .is_err()
    );
    assert_eq!(hub.state.sessions[&id].model_spec, "local::model");
    hub.project(ProjectAction::Repoint {
        project: project.clone(),
        path: replacement.path().into(),
    })
    .unwrap();
    assert!(hub.state.sessions[&id].read_only_reason.is_none());
    assert_eq!(
        hub.state.sessions[&id].roots,
        hub.state.projects[0].info.live_paths()
    );
    hub.project(ProjectAction::Delete(project)).unwrap();
    assert!(hub.clients.is_empty());
    assert!(hub.state.projects.is_empty());
    assert!(hub.state.focused.is_none());
}

#[tokio::test]
async fn directory_archive_restore_delete_and_lazy_open() {
    let mut f = Fixture::new();
    let id = f.session();
    let hub = &mut f.hub;
    hub.command(&id, Command::OpenBtw).unwrap();
    hub.command(&id, Command::CloseBtw).unwrap();
    hub.library(&f.project, &id, LibraryAction::Archive)
        .unwrap();
    assert!(hub.clients.is_empty());
    hub.refresh(true).unwrap();
    assert_eq!(hub.state.projects[0].rows[0].summary.id, id);
    hub.library(&f.project, &id, LibraryAction::Restore)
        .unwrap();
    hub.refresh(false).unwrap();
    assert!(hub.clients.is_empty());
    hub.resume(&id).unwrap();
    hub.resume(&id).unwrap();
    assert_eq!(hub.clients.len(), 1);
    hub.library(&f.project, &id, LibraryAction::Delete).unwrap();
    assert!(hub.state.projects[0].rows.is_empty());
}

#[tokio::test]
async fn clipboard_and_history_preserve_text_and_isolate_images() {
    struct Fake(Paste);
    impl Clipboard for Fake {
        fn read(&mut self) -> Result<Paste> {
            Ok(std::mem::replace(&mut self.0, Paste::Text(String::new())))
        }
    }
    let mut f = Fixture::new();
    let id = f.session();
    let hub = &mut f.hub;
    let text = "one\ntwo";
    hub.paste(&id, Pane::Main, &mut Fake(Paste::Text(text.into())))
        .unwrap();
    let image = encode_rgba_image(1, 1, vec![0, 0, 0, 255]).unwrap().content;
    hub.paste(&id, Pane::Main, &mut Fake(Paste::Image(image)))
        .unwrap();
    let message = hub.state.active().unwrap().main.composer.message();
    assert!(message.has_images());
    assert_eq!(message.text_body(), text);
    hub.remember(text);
    hub.remember(text);
    let history = f.home.path().join("history.jsonl");
    assert_eq!(input::last_prompt(Some(&history)).as_deref(), Some(text));
    let value: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(history).unwrap()).unwrap();
    assert!(value["ts"].is_number());
    assert_eq!(value["text"], text);
}

#[tokio::test]
async fn thinking_markdown_retry_and_patch_cards_follow_turn_lifecycle() {
    let mut f = Fixture::new();
    let id = f.session();
    let turn_id = start(&f.hub.client(&id).unwrap());
    let mut chat = Chat::default();
    let event = |kind| TurnEvent { turn_id, kind };
    let patch = "*** Begin Patch\n*** Add File: example.txt\n+test\n*** End Patch";
    for kind in [
        TurnEventKind::Started,
        TurnEventKind::ThinkingDelta("think".into()),
        TurnEventKind::ThinkingDelta("ing".into()),
        TurnEventKind::TextDelta("**reply**".into()),
        TurnEventKind::ToolCallStarted {
            call_id: "1".into(),
            name: "apply_patch".into(),
            arguments: serde_json::json!({"input":patch}),
        },
        TurnEventKind::ToolCallOutput {
            call_id: "1".into(),
            delta: "patch".into(),
        },
        TurnEventKind::ToolCallFinished {
            call_id: "1".into(),
            summary: "done".into(),
            is_error: false,
        },
        TurnEventKind::Retrying {
            attempt: 1,
            max_attempts: 3,
            delay: Duration::from_secs(1),
            reason: "busy".into(),
        },
    ] {
        chat.apply(event(kind));
    }
    assert!(chat.retry.is_some());
    assert_eq!(
        chat.transcript.0[0].as_ref(),
        &Block::Thinking("thinking".into())
    );
    assert_eq!(
        chat.transcript.0[1].as_ref(),
        &Block::Markdown("**reply**".into())
    );
    let card = chat.transcript.card("1").unwrap();
    assert!(card.diff.as_ref().unwrap().contains("+test"));
    assert_eq!(card.output, "patch");
    assert_eq!(card.result.as_deref(), Some("done"));
    chat.apply(event(TurnEventKind::Exited(TurnExitReason::Completed)));
    assert!(chat.retry.is_none() && chat.turn.is_none());
}

#[tokio::test]
async fn model_metadata_completion_dismissal_and_project_overlay_follow_session() {
    let mut f = Fixture::new();
    let id = f.session();
    let hub = &mut f.hub;
    assert!(!hub.state.sessions[&id].model_spec.is_empty());

    hub.command(
        &id,
        Command::Edit {
            pane: Pane::Main,
            text: "/fo".into(),
            cursor: 3,
        },
    )
    .unwrap();
    assert!(hub.state.sessions[&id].main.composer.completion.is_some());
    hub.command(&id, Command::DismissCompletion(Pane::Main))
        .unwrap();
    assert!(hub.state.sessions[&id].main.composer.completion.is_none());

    hub.open_settings(SettingsTab::Providers).unwrap();
    assert!(hub.state.settings.provider.is_some());

    hub.state.overlay = Some(Overlay::Project(f.project.clone()));
    hub.project(ProjectAction::Rename {
        project: f.project.clone(),
        workspace: None,
        name: "Updated".into(),
    })
    .unwrap();
    assert!(matches!(
        &hub.state.overlay,
        Some(Overlay::Project(p)) if p == &f.project
    ));
    assert_eq!(hub.state.projects[0].info.project.name, "Updated");
}

#[tokio::test]
async fn locale_preference_switches_live_and_persists_to_gui_json() {
    let mut f = Fixture::new();
    let prefs_file = f.home.path().join("gui.json");
    assert_eq!(f.hub.state.locale_preference, LocalePreference::System);

    f.hub
        .dispatch(Action::SetLocale(LocalePreference::ZhCn))
        .unwrap();
    assert_eq!(f.hub.state.locale_preference, LocalePreference::ZhCn);
    assert_eq!(f.hub.state.locale, Locale::ZhCn);
    assert!(prefs_file.exists());
    let saved: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&prefs_file).unwrap()).unwrap();
    assert_eq!(saved["locale"], "zh_cn");

    let reloaded = Hub::new(
        Directory::at(f.home.path()),
        Some(f.home.path().join("history.jsonl")),
    )
    .unwrap();
    assert_eq!(reloaded.state.locale_preference, LocalePreference::ZhCn);
    assert_eq!(reloaded.state.locale, Locale::ZhCn);

    f.hub
        .dispatch(Action::SetLocale(LocalePreference::En))
        .unwrap();
    assert_eq!(f.hub.state.locale_preference, LocalePreference::En);
    assert_eq!(f.hub.state.locale, Locale::En);

    let reloaded_en = Hub::new(
        Directory::at(f.home.path()),
        Some(f.home.path().join("history.jsonl")),
    )
    .unwrap();
    assert_eq!(reloaded_en.state.locale_preference, LocalePreference::En);
    assert_eq!(reloaded_en.state.locale, Locale::En);

    f.hub
        .dispatch(Action::SetLocale(LocalePreference::System))
        .unwrap();
    assert_eq!(f.hub.state.locale_preference, LocalePreference::System);
    assert_eq!(f.hub.state.locale, f.hub.system_locale);
}

#[tokio::test]
async fn open_ready_and_global_settings_work_without_focused_session() {
    let home = tempdir().unwrap();
    let mut empty_hub = Hub::new(
        Directory::at(home.path()),
        Some(home.path().join("history.jsonl")),
    )
    .unwrap();
    empty_hub.open_ready().unwrap();
    assert!(empty_hub.state.focused.is_none());

    empty_hub
        .dispatch(Action::OpenSettings(SettingsTab::Providers))
        .unwrap();
    assert!(empty_hub.state.projects.is_empty());
    assert!(empty_hub.state.settings.models.is_some());
    assert!(empty_hub.state.settings.provider.is_some());

    empty_hub
        .dispatch(Action::GlobalSettings(SettingsAction::SaveProvider(
            ProviderDraft {
                original_id: None,
                id: "custom".into(),
                name: "Custom".into(),
                protocol: ProviderProtocol::Auto,
                base_url: "http://localhost:9999".into(),
                api_key: String::new(),
                api_key_env: String::new(),
            },
        )))
        .unwrap();
    assert!(
        empty_hub
            .state
            .settings
            .models
            .as_ref()
            .unwrap()
            .providers
            .iter()
            .any(|p| p.id == "custom")
    );
    assert!(empty_hub.state.projects.is_empty());

    let root = tempdir().unwrap();
    empty_hub
        .dispatch(Action::Project(ProjectAction::Create {
            mode: InteractionMode::Normal,
            path: root.path().to_owned(),
            name: Some("Auto".into()),
        }))
        .unwrap();
    assert!(empty_hub.state.focused.is_some());
    wait_for_defaults(&mut empty_hub).await;
    assert!(empty_hub.clients.is_empty());
    assert!(empty_hub.state.active().unwrap().models.is_some());
    let mode = jarvix_transport::config::PermissionMode::FullAccess;
    empty_hub
        .dispatch(Action::GlobalSettings(SettingsAction::SetPermissionMode(
            mode,
        )))
        .unwrap();

    let mut fresh = Hub::new(
        Directory::at(home.path()),
        Some(home.path().join("history.jsonl")),
    )
    .unwrap();
    fresh.open_ready().unwrap();
    assert!(fresh.state.focused.is_some());
    wait_for_defaults(&mut fresh).await;
    assert_eq!(fresh.state.settings.permission_mode, mode);
}

#[tokio::test]
async fn archived_tab_isolates_live_projects_and_advances_focus_on_archive() {
    let mut f = Fixture::new();
    let first = f.session();
    let second = f.session();
    f.hub.command(&second, Command::OpenBtw).unwrap();
    f.hub.command(&second, Command::CloseBtw).unwrap();
    assert_eq!(f.hub.state.focused.as_deref(), Some(second.as_str()));

    f.hub
        .dispatch(Action::Library {
            project: f.project.clone(),
            session: second.clone(),
            operation: LibraryAction::Archive,
        })
        .unwrap();
    assert_eq!(f.hub.state.focused.as_deref(), Some(first.as_str()));

    f.hub
        .edit(&first, Pane::Main, "/archive".into(), 8)
        .unwrap();
    f.hub.command(&first, Command::Submit(Pane::Main)).unwrap();
    assert!(matches!(
        f.hub.state.overlay,
        Some(Overlay::Settings {
            tab: SettingsTab::Archived
        })
    ));
    assert!(!f.hub.state.archived);
    assert_eq!(f.hub.state.archived_projects[0].rows[0].summary.id, second);
    assert!(
        !f.hub.state.projects[0]
            .rows
            .iter()
            .any(|r| r.summary.id == second)
    );
}

#[tokio::test]
async fn open_ready_prefers_writable_project_over_unavailable_project() {
    let mut f = Fixture::new();
    let dead_session = f.session();
    f.hub.command(&dead_session, Command::OpenBtw).unwrap();
    f.hub.command(&dead_session, Command::CloseBtw).unwrap();

    let live_root = tempdir().unwrap();
    let live_project = add_project(&mut f.hub, &live_root, "Live");
    f.root.close().unwrap();

    let mut fresh = Hub::new(
        Directory::at(f.home.path()),
        Some(f.home.path().join("history.jsonl")),
    )
    .unwrap();
    fresh.open_ready().unwrap();
    let active = fresh.state.active().unwrap();
    assert_eq!(active.project, live_project);
    assert!(active.read_only_reason.is_none());
}
