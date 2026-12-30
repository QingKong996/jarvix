use super::*;
use jarvix_transport::{
    Message,
    subagent::{SubagentListItem, SubagentStatus},
};
use std::{hint::black_box, time::Instant};

fn history(count: usize) -> Arc<Vec<Message>> {
    let pair: [Message; 2] = serde_json::from_value(serde_json::json!([
        {"role":"user", "content":[{"type":"text","text":"Summarize the recent changes."}]},
        {"role":"assistant", "content":[{"type":"text","text":"The project now supports **streaming** replies."}]}
    ]))
    .unwrap();
    Arc::new(pair.into_iter().cycle().take(count).collect())
}

fn running_agent(count: usize) -> SubagentListItem {
    SubagentListItem {
        parent_agent_id: "main".into(),
        depth: 2,
        id: "worker".into(),
        name: None,
        status: SubagentStatus::Running,
        is_self: false,
        task_preview: "Summarize the recent changes.".into(),
        pending: Default::default(),
        live_step: LiveStep {
            committed_len: count,
            items: vec![LiveStepItem::Reply("Progress".into())],
        },
        current_activity: Some("responding".into()),
        turns_completed: 0,
        last_worked: None,
        last_reply_preview: None,
        last_error: None,
    }
}

#[test]
fn agent_updates_share_history_and_keep_published_replies_intact() {
    let mut session = Session::default();
    let messages = history(2);
    let mut worker = running_agent(2);
    let mut other = running_agent(2);
    other.id = "other".into();
    session.update_agents([
        (worker.clone(), messages.clone()),
        (other.clone(), messages.clone()),
    ]);
    let published = session.agents.clone();
    worker.live_step.items[0] = LiveStepItem::Reply("Progress report".into());
    other.status = SubagentStatus::Waiting;
    session.update_agents([(worker, messages.clone()), (other, messages.clone())]);
    let before = &published["worker"].transcript.0;
    let after = &session.agents["worker"].transcript.0;
    assert!(Arc::ptr_eq(&before[0], &after[0]));
    assert_eq!(before[2].as_ref(), &Block::Markdown("Progress".into()));
    assert_eq!(
        after[2].as_ref(),
        &Block::Markdown("Progress report".into())
    );
    assert!(Arc::ptr_eq(
        &published["other"].transcript.0,
        &session.agents["other"].transcript.0,
    ));
    assert_eq!(
        session.agents["other"].live.as_ref().unwrap().status,
        SubagentStatus::Waiting
    );
    assert_eq!(Arc::strong_count(&messages), 1);
}

#[test]
fn replaced_history_invalidates_cached_blocks_and_late_steps_do_not_repeat() {
    let mut session = Session::default();
    let mut messages = history(2);
    let worker = running_agent(2);
    session.update_agents([(worker.clone(), messages.clone())]);
    let previous = session.agents.clone();
    Arc::make_mut(&mut messages)[0] = Message::User(UserMessage::text("replacement"));
    session.update_agents([(worker.clone(), messages.clone())]);
    let replaced = &session.agents["worker"].transcript.0;
    assert_eq!(replaced[0].as_ref(), &Block::User("replacement".into()));
    assert_ne!(previous["worker"].transcript.0[0], replaced[0]);
    Arc::make_mut(&mut messages).push(Message::User(UserMessage::text("next")));
    session.update_agents([(worker, messages.clone())]);
    let committed = session.agents["worker"].transcript.clone();
    assert_eq!(committed, Transcript::history(&messages));
    session.update_agents([]);
    assert!(session.agents["worker"].live.is_none());
    assert_eq!(session.agents["worker"].transcript, committed);
}

#[test]
fn edits_to_restored_tools_and_rollbacks_preserve_the_order_of_later_blocks() {
    let messages: Vec<Message> = serde_json::from_value(serde_json::json!([
        {"role":"user","content":[{"type":"text","text":"check"}]},
        {"role":"assistant","content":[
            {"type":"tool_call","call_id":"c","name":"shell","arguments":{}},
            {"type":"text","text":"working"}
        ]}
    ]))
    .unwrap();
    let mut session = Session::default();
    session.load_history(&messages);
    let restored = session.main.transcript.clone();
    session.main.transcript.user("pending".into());
    session.main.transcript.notice("later");
    session
        .main
        .transcript
        .card("c")
        .unwrap()
        .output
        .push_str("ok");
    session.rollback(Composer::default(), 3..4);
    let log = &session.main.transcript;
    assert_eq!(log.0.len(), 4);
    assert!(matches!(restored.0[1].as_ref(), Block::Tool(t) if t.output.is_empty()));
    assert!(matches!(log.0[1].as_ref(), Block::Tool(t) if t.output == "ok"));
    assert_eq!(log.0[2], restored.0[2]);
    assert_eq!(log.0[3].as_ref(), &Block::Notice("later".into()));
    let published = log.clone();
    session.set_fork_points(&[]);
    assert_eq!(session.main.transcript, published);
}

#[tokio::test]
#[ignore = "manual release timing"]
async fn measure_transcript_updates() {
    let _ = tracing_subscriber::fmt()
        .without_time()
        .with_ansi(false)
        .try_init();
    let mut f = Fixture::new();
    let id = f.session();
    let turn_id = start(&f.hub.client(&id).unwrap());
    let delta = |text: &str| TurnEvent {
        turn_id,
        kind: TurnEventKind::TextDelta(text.into()),
    };
    for count in [10, 1_000, 24_000] {
        let messages = history(count);
        let mut session = Session::default();
        session.load_history(&messages);
        session.main.transcript.user("Continue.".into());
        session.main.apply(delta("Progress"));
        let mut agent = running_agent(count);
        session.update_agents([(agent.clone(), messages.clone())]);
        let mut main_ns = Vec::new();
        let mut agent_ns = Vec::new();
        for _ in 0..31 {
            let start = Instant::now();
            for _ in 0..8 {
                let previous = black_box(session.main.transcript.clone());
                black_box(session.main.apply(delta(" more")));
                drop(previous);
            }
            main_ns.push(start.elapsed().as_nanos() / 8);
            let start = Instant::now();
            for _ in 0..8 {
                let previous = black_box(session.agents.clone());
                let LiveStepItem::Reply(text) = &mut agent.live_step.items[0] else {
                    unreachable!()
                };
                text.push_str(" more");
                session.update_agents([(agent.clone(), messages.clone())]);
                drop(previous);
            }
            agent_ns.push(start.elapsed().as_nanos() / 8);
        }
        let reply = Block::Markdown(format!("Progress{}", " more".repeat(31 * 8)));
        let worker = &session.agents["worker"].transcript;
        assert_eq!(worker.0.len(), count + 1);
        assert_eq!(worker.0[count].as_ref(), &reply);
        assert_eq!(session.main.transcript.0.len(), count + 2);
        assert_eq!(session.main.transcript.0[count + 1].as_ref(), &reply);
        main_ns.sort_unstable();
        agent_ns.sort_unstable();
        tracing::info!(
            count,
            main_median_ns = main_ns[15],
            main_p95_ns = main_ns[29],
            agent_median_ns = agent_ns[15],
            agent_p95_ns = agent_ns[29],
        );
    }
}

#[tokio::test]
async fn worker_refresh_bursts_leave_room_for_main_results_and_idle() {
    let mut f = Fixture::new();
    let id = f.session();
    let turn_id = start(&f.hub.client(&id).unwrap());
    let pending = f.hub.clients[&id].agents_queued.clone();
    for text in ["first", "second"] {
        f.hub.session(&id).unwrap().main.turn = Some(turn_id);
        let (events, rx) = broadcast::channel(1024);
        let (_launches, requests) = mpsc::unbounded_channel();
        let (tx, mut updates) = mpsc::unbounded_channel();
        let send = |event| {
            let item = IdentifiedEvent {
                project_id: f.project.clone(),
                session_id: id.clone(),
                event,
            };
            assert!(events.send(item).is_ok());
        };
        for _ in 0..800 {
            send(Event::SubagentsChanged);
        }
        send(Event::Turn(TurnEvent {
            turn_id,
            kind: TurnEventKind::TextDelta(text.into()),
        }));
        send(Event::Idle(TurnExitReason::Completed));
        drop(events);
        Hub::forward_session(id.clone(), rx, requests, tx, pending.clone()).await;
        assert_eq!(updates.len(), 3);
        while let Ok(update) = updates.try_recv() {
            f.hub.update(update).unwrap();
        }
        assert!(!f.hub.state.sessions[&id].running());
    }
    assert_eq!(
        *f.hub.state.sessions[&id].main.transcript.0[0],
        Block::Markdown("firstsecond".into())
    );
}
