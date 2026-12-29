use super::*;
use crate::tui::{Controller, execute_key_action};
use jarvix_core::{
    AssistantContent, AssistantMessage, Message, ModelEvent, TextContent, ToolCallContent,
};
use jarvix_transport::{Event, ask_user::Response};
use tokio::sync::{broadcast, mpsc};

struct QuestionAdapter(bool);

impl ModelAdapter for QuestionAdapter {
    fn stream(&self, request: ModelRequest) -> ModelStream<'_> {
        assert!(request.tools.iter().any(|tool| tool.name == "ask_user"));
        let reply = if request
            .messages
            .iter()
            .any(|m| matches!(m, Message::ToolResult(_)))
        {
            AssistantContent::Text(TextContent {
                text: "Continuing".into(),
            })
        } else {
            let mut questions = vec![json!({
                "question": "Which color?",
                "options": [{"label":"Blue", "description":"Cool tone"}, {"label":"Red"}]
            })];
            if self.0 {
                questions.push(json!({
                    "header":"Extras", "question":"Which extras?", "multi_select":true,
                    "options":[{"label":"A"}, {"label":"B"}]
                }));
            }
            AssistantContent::ToolCall(ToolCallContent {
                name: "ask_user".into(),
                call_id: "q".into(),
                arguments: json!({"questions":questions}),
            })
        };
        Box::pin(futures_util::stream::iter([Ok(ModelEvent::Completed(
            AssistantMessage {
                content: vec![reply],
            },
        ))]))
    }
}

struct Interaction {
    chat: Chat,
    controller: Controller,
    events: broadcast::Receiver<Event>,
    _directory: tempfile::TempDir,
}

impl Interaction {
    async fn start(multiple: bool) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let (client, _) = fixtures::test_client(directory.path(), QuestionAdapter(multiple));
        let mut interaction = Self {
            chat: Chat::new("mock::m1".into()),
            events: client.subscribe(),
            controller: Controller { client },
            _directory: directory,
        };
        interaction.chat.view.paste("Choose settings");
        interaction.key(KeyCode::Enter);
        interaction.chat.view.paste("saved draft");
        interaction
            .wait_for(|kind| matches!(kind, TurnEventKind::AskUserChanged(Some(_))))
            .await;
        interaction
    }

    fn tab(&self) -> usize {
        self.chat.view.ask_user.as_ref().unwrap().tab
    }

    fn key(&mut self, key: impl Into<KeyEvent>) {
        let action = self.chat.on_key(key.into(), &self.controller.client);
        let (tx, _) = mpsc::unbounded_channel();
        assert!(!execute_key_action(
            action,
            &mut self.chat,
            &mut self.controller,
            &tx,
            &mut None
        ));
    }

    async fn wait_for(&mut self, matches: impl Fn(&TurnEventKind) -> bool) {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Event::Turn(event) = self.events.recv().await.unwrap() {
                    let done = matches(&event.kind);
                    self.chat.handle_client_turn(event, &self.controller.client);
                    if done {
                        break;
                    }
                }
            }
        })
        .await
        .unwrap();
    }

    fn screen(&mut self) -> String {
        let mut terminal = Terminal::new(TestBackend::new(86, 22)).unwrap();
        terminal
            .draw(|frame| view::render(frame, &mut self.chat, SETTLE))
            .unwrap();
        let buffer = terminal.backend().buffer();
        (0..22)
            .map(|y| row_text(buffer, y))
            .collect::<Vec<_>>()
            .join("\n")
    }

    async fn result(&mut self, status: &str) -> Response {
        self.wait_for(|kind| matches!(kind, TurnEventKind::Exited(TurnExitReason::Completed)))
            .await;
        assert!(self.controller.client.pending_ask_user().is_none());
        assert!(self.chat.view.ask_user.is_none());
        assert_eq!(self.chat.view.input.lines(), &["saved draft"]);
        let history = self.controller.client.history();
        let restored = Chat::from_history("mock::m1".into(), &history);
        for chat in [&self.chat, &restored] {
            let card = chat.view.exchanges[0]
                .items
                .iter()
                .find_map(|item| match item {
                    ExchangeItem::ToolCall(card) => Some(card),
                    _ => None,
                })
                .unwrap();
            assert!(
                matches!(&card.status, ToolCardStatus::Finished {summary, is_error:false} if summary == status)
            );
            assert!(!card.output.contains("selected"));
            if status == "answered" {
                assert!(card.output.contains("Which color?"));
            }
        }
        history
            .iter()
            .find_map(|message| match message {
                Message::ToolResult(result) => {
                    Some(serde_json::from_str(&result.text_body()).unwrap())
                }
                _ => None,
            })
            .unwrap()
    }
}

#[tokio::test]
async fn single_select_submits_immediately_and_preserves_the_composer() {
    let mut interaction = Interaction::start(false).await;
    let screen = interaction.screen();
    assert!(screen.find("Choose settings").unwrap() < screen.find("Cool tone").unwrap());
    assert!(screen.contains("Other") && screen.contains("waiting…"));
    assert!(!screen.contains("Review"));
    assert!(screen.contains("Which color?"));
    for code in [
        KeyCode::Tab,
        KeyCode::BackTab,
        KeyCode::Left,
        KeyCode::Right,
    ] {
        interaction.key(code);
        assert_eq!(interaction.tab(), 0);
    }
    let mut repeated = KeyEvent::from(KeyCode::Enter);
    repeated.kind = termina::event::KeyEventKind::Repeat;
    interaction.key(repeated);
    assert!(interaction.controller.client.pending_ask_user().is_some());
    assert!(matches!(
        interaction.chat.on_key(
            KeyEvent::new(KeyCode::Char('v'), Modifiers::CONTROL),
            &interaction.controller.client
        ),
        KeyAction::PasteClipboard {
            allow_text_fallback: true
        }
    ));
    interaction.key(KeyCode::Down);
    interaction.key(KeyCode::Enter);
    let response = interaction.result("answered").await;
    assert_eq!(response.answers[0].selected, ["Red"]);

    let mut custom = Interaction::start(false).await;
    custom.key(KeyCode::Char('z'));
    custom.key(KeyCode::Up);
    custom.key(KeyCode::Char('X'));
    custom.key(KeyCode::Char(' '));
    custom.key(KeyCode::Char('Y'));
    custom.key(KeyCode::Enter);
    let response = custom.result("answered").await;
    assert_eq!(response.answers[0].custom.as_deref(), Some("X Y"));
    assert!(response.answers[0].selected.is_empty());
}

#[tokio::test]
async fn arrows_edit_other_text_and_navigate_tabs_from_presets_and_review() {
    let mut interaction = Interaction::start(true).await;
    interaction.key(KeyCode::Right);
    assert_eq!(interaction.tab(), 1);
    interaction.key(KeyCode::Left);
    assert_eq!(interaction.tab(), 0);

    interaction.key(KeyCode::Up);
    interaction.chat.view.paste("gren");
    interaction.key(KeyCode::Left);
    interaction.key(KeyCode::Char('e'));
    interaction.key(KeyCode::Right);
    interaction.key(KeyCode::Char('!'));
    let form = interaction.chat.view.ask_user.as_ref().unwrap();
    assert_eq!(form.tab, 0);
    assert_eq!(form.drafts[0].custom.lines(), &["green!"]);

    interaction.key(KeyCode::Tab);
    assert_eq!(interaction.tab(), 1);
    interaction.key(KeyCode::BackTab);
    assert_eq!(interaction.tab(), 0);
    interaction.key(KeyEvent::new(KeyCode::Tab, Modifiers::SHIFT));
    assert_eq!(interaction.tab(), 2);
    interaction.key(KeyCode::Right);
    assert_eq!(interaction.tab(), 0);
    interaction.key(KeyCode::BackTab);
    interaction.key(KeyCode::Left);
    assert_eq!(interaction.tab(), 1);

    interaction.key(KeyCode::Char(' '));
    interaction.key(KeyCode::Enter);
    interaction.key(KeyCode::Enter);
    let response = interaction.result("answered").await;
    assert_eq!(response.answers[0].custom.as_deref(), Some("green!"));
}

#[tokio::test]
async fn review_requires_every_answer_and_keeps_choices_with_supplementary_text() {
    let mut interaction = Interaction::start(true).await;
    interaction.key(KeyEvent::new(KeyCode::Tab, Modifiers::SHIFT));
    assert!(interaction.screen().contains("Unanswered"));
    interaction.key(KeyCode::Enter);
    assert!(interaction.screen().contains("Q1"));
    interaction.key(KeyCode::Enter);
    interaction.key(KeyCode::Char(' '));
    interaction.key(KeyCode::Down);
    interaction.key(KeyCode::Char(' '));
    interaction.key(KeyCode::Down);
    interaction.chat.view.paste("extra");
    interaction.key(KeyCode::Char('!'));
    interaction.key(KeyCode::BackTab);
    interaction.key(KeyCode::Tab);
    assert!(interaction.screen().contains("extra"));
    interaction.key(KeyCode::Tab);
    let review = interaction.screen();
    assert!(review.contains("A, B, extra!"));
    interaction.key(KeyCode::Down);
    assert_eq!(
        interaction
            .chat
            .view
            .ask_user
            .as_ref()
            .unwrap()
            .review_scroll,
        1
    );
    interaction.key(KeyCode::Up);
    assert!(review.contains("Review"));
    assert!(interaction.controller.client.pending_ask_user().is_some());
    interaction.key(KeyCode::Enter);
    let response = interaction.result("answered").await;
    assert_eq!(response.answers[0].selected, ["Blue"]);
    assert_eq!(response.answers[1].selected, ["A", "B"]);
    assert_eq!(response.answers[1].custom.as_deref(), Some("extra!"));
}

#[tokio::test]
async fn escape_skips_the_questions_and_control_c_interrupts_the_turn() {
    let mut skipped = Interaction::start(true).await;
    skipped.key(KeyCode::Escape);
    let result = skipped.result("cancelled").await;
    assert!(result.cancelled && result.answers.is_empty());

    let mut stopped = Interaction::start(false).await;
    stopped.key(KeyEvent::new(KeyCode::Char('c'), Modifiers::CONTROL));
    stopped
        .wait_for(|kind| matches!(kind, TurnEventKind::Exited(TurnExitReason::Cancelled)))
        .await;
    assert!(stopped.chat.view.ask_user.is_none());
    assert!(stopped.controller.client.pending_ask_user().is_none());
    assert!(stopped.controller.client.new_session().is_ok());
}
