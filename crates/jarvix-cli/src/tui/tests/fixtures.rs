use crate::tui::{
    Controller,
    state::{Chat, KeyAction, turns::TurnClient},
};
use jarvix_core::{Core, TurnId, TurnRequest, UserContent, UserMessage};
use jarvix_runtime::{Runtime, RuntimeState};
use jarvix_transport::{Client, SteerError};
use std::sync::Arc;
use termina::event::KeyEvent;

pub(super) struct PendingAdapter;

impl super::ModelAdapter for PendingAdapter {
    fn stream(&self, _request: super::ModelRequest) -> super::ModelStream<'_> {
        Box::pin(futures_util::stream::pending())
    }
}

impl Controller {
    pub(crate) fn from_workspace(core: &Arc<Core>, workspace: RuntimeState) -> Controller {
        Controller {
            client: Client::connect(Runtime::new(core.clone(), workspace)),
        }
    }
}
struct TestTurns<'a> {
    core: &'a Core,
    request: TurnRequest,
}

impl TurnClient for TestTurns<'_> {
    fn send_message(
        &self,
        prompt: String,
        content: Vec<UserContent>,
        _: Option<String>,
    ) -> Result<TurnId, String> {
        self.core
            .take_turn(TurnRequest {
                prompt,
                content,
                ..self.request.clone()
            })
            .map_err(|e| e.to_string())
    }
    fn steer(&self, id: TurnId, _: &str, message: UserMessage) -> Result<(), SteerError> {
        self.core.steer_turn(id, message).map_err(SteerError::from)
    }
    fn interrupt(&self, id: TurnId) -> bool {
        self.core.cancel_turn(id)
    }
}

impl Chat {
    pub(crate) fn handle_key(&mut self, key: KeyEvent, core: &Core) -> KeyAction {
        let request = TurnRequest::new(self.active_model(), "")
            .with_options(self.active_model_options())
            .with_compaction(self.active_compaction_config());
        self.on_key(key, &TestTurns { core, request })
    }
}

impl Chat {
    pub(crate) fn pending_submit(&self, key: KeyEvent) -> Option<(String, Option<String>)> {
        if self.is_busy() {
            return None;
        }
        let input = self.pending_message(key)?;
        Some((
            input.display_prompt,
            (!input.history_text.trim().is_empty()).then_some(input.history_text),
        ))
    }
    pub(crate) fn pending_steer(&self, key: KeyEvent) -> Option<String> {
        if !self.is_running() {
            return None;
        }
        Some(self.pending_message(key)?.display_prompt)
    }
}

pub(super) fn test_client(
    path: &std::path::Path,
    adapter: impl jarvix_core::ModelAdapter + 'static,
) -> (Client, Arc<jarvix_runtime::Session>) {
    use jarvix_runtime::{
        agents::{AgentsDirs, AgentsTracker},
        checkpoint::CheckpointManager,
        config::ConfigPaths,
        models::ModelManager,
        session_store::SessionStore,
        skills::{SkillsDirs, SkillsTracker},
    };
    use std::sync::Mutex;
    let cwd = path.join("workspace");
    std::fs::create_dir(&cwd).unwrap();
    let store = SessionStore::new(path.join("sessions"), path.join("archive"));
    let session = Arc::new(store.create(
        &store.registry().resolve(&cwd).unwrap().project.id,
        "mock::m1",
    ));
    let workspace = RuntimeState::new(
        store,
        cwd.clone(),
        session.clone(),
        AgentsTracker::new(cwd.clone(), AgentsDirs::default()),
        SkillsTracker::new(cwd.clone(), SkillsDirs::default()),
        ModelManager::load(&cwd, ConfigPaths::default()),
        Arc::new(Mutex::new(CheckpointManager::with_roots(
            cwd,
            path.join("checkpoints"),
        ))),
    );
    let core = Core::new(adapter).with_session(session.clone());
    let client = Client::connect(Runtime::interactive(core, workspace));
    (client, session)
}

#[tokio::test]
async fn turn_cleanup_is_independent_of_subscribers() {
    use jarvix_transport::{Event, TurnExitReason};
    use std::time::Duration;
    let dir = tempfile::tempdir().unwrap();
    let (client, session) = test_client(dir.path(), super::PendingAdapter);
    let first = client.send_prompt("first".into(), vec![]).unwrap();
    assert!(client.new_session().is_err());
    assert!(client.interrupt(first));
    tokio::time::timeout(Duration::from_secs(3),async{
        while !matches!(session.messages().last(),Some(jarvix_core::Message::System(m)) if m.text==jarvix_core::TURN_CANCELLED_NOTICE){
            tokio::task::yield_now().await;
        }
    }).await.unwrap();
    assert_eq!(session.take_active_turn_seq(), None);
    let mut left = client.subscribe();
    let mut right = client.subscribe();
    let second = client.send_prompt("second".into(), vec![]).unwrap();
    assert!(client.interrupt(second));
    for receiver in [&mut left, &mut right] {
        let Event::Turn(event) = receiver.recv().await.unwrap() else {
            panic!("expected turn")
        };
        assert_eq!(event.turn_id, second);
        let Event::Turn(event) = receiver.recv().await.unwrap() else {
            panic!("expected exit")
        };
        assert_eq!(
            event.kind,
            jarvix_core::TurnEventKind::Exited(TurnExitReason::Cancelled)
        );
    }
    assert_eq!(session.take_active_turn_seq(), None);
}

#[tokio::test]
async fn submitting_before_the_completed_event_arrives_starts_exactly_one_followup() {
    use jarvix_core::{
        AssistantContent, AssistantMessage, ModelAdapter, ModelEvent, ModelRequest, ModelStream,
        TextContent,
    };
    use jarvix_transport::{Event, TurnEventKind, TurnExitReason};
    use termina::event::KeyCode;

    struct ImmediateReply;
    impl ModelAdapter for ImmediateReply {
        fn stream(&self, _: ModelRequest) -> ModelStream<'_> {
            Box::pin(futures_util::stream::iter([Ok(ModelEvent::Completed(
                AssistantMessage {
                    content: vec![AssistantContent::Text(TextContent {
                        text: "done".into(),
                    })],
                },
            ))]))
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let (client, _) = test_client(dir.path(), ImmediateReply);
    let mut events = client.subscribe();
    let mut chat = Chat::new("mock::m1".into());
    chat.view.paste("first");
    chat.on_key(KeyCode::Enter.into(), &client);
    let exit = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if let Event::Turn(event) = events.recv().await.unwrap() {
                if matches!(event.kind, TurnEventKind::Exited(_)) {
                    break event;
                }
                chat.handle_client_turn(event, &client);
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(exit.kind, TurnEventKind::Exited(TurnExitReason::Completed));
    chat.view.paste("second");
    chat.on_key(KeyCode::Enter.into(), &client);
    assert!(chat.view.submit_error.is_none());
    assert_eq!(chat.view.exchanges.len(), 1);
    chat.handle_client_turn(exit.clone(), &client);
    chat.handle_client_turn(exit, &client);
    assert_eq!(chat.view.exchanges.len(), 2);
    assert_eq!(chat.view.exchanges[1].prompt, "second");
    assert_eq!(chat.view.input.lines(), &[""]);
}
