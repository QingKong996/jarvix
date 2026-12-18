use crate::tui::{
    Controller,
    state::{Chat, KeyAction, turns::TurnClient},
};
use jarvix_core::{Core, TurnId, TurnRequest, UserContent, UserMessage};
use jarvix_runtime::{Runtime, Workspace};
use jarvix_transport::Client;
use std::sync::Arc;
use termina::event::KeyEvent;

impl Controller {
    pub(crate) fn from_workspace(core: &Arc<Core>, workspace: Workspace) -> Controller {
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
    fn steer(&self, id: TurnId, _: &str, message: UserMessage) -> Result<(), String> {
        self.core.steer_turn(id, message).map_err(|e| e.to_string())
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

#[tokio::test]
async fn turn_cleanup_is_independent_of_subscribers() {
    use jarvix_runtime::{
        agents::{AgentsDirs, AgentsTracker},
        checkpoint::CheckpointManager,
        config::ConfigPaths,
        models::ModelManager,
        session_store::SessionStore,
        skills::{SkillsDirs, SkillsTracker},
    };
    use jarvix_transport::{Event, TurnExitReason};
    use std::{sync::Mutex, time::Duration};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let store = SessionStore::new(path.join("sessions"), path.join("archive"));
    let session = Arc::new(store.create(path, "mock::m1"));
    let workspace = Workspace::new(
        store,
        path.to_owned(),
        session.clone(),
        AgentsTracker::new(path.to_owned(), AgentsDirs::default()),
        SkillsTracker::new(path.to_owned(), SkillsDirs::default()),
        ModelManager::load(path, ConfigPaths::default()),
        Arc::new(Mutex::new(CheckpointManager::with_roots(
            path.to_owned(),
            path.join("checkpoints"),
        ))),
    );
    let core = Core::new(super::PendingAdapter).with_session(session.clone());
    let client = Client::connect(Runtime::new(Arc::new(core), workspace));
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
