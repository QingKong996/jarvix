use proptest::prelude::*;

use super::*;

struct InterruptedAdapter;

impl ModelAdapter for InterruptedAdapter {
    fn stream(&self, request: ModelRequest) -> ModelStream<'_> {
        let [Message::User(user)] = request.messages.as_slice() else {
            panic!("expected only the current prompt after a failed turn");
        };
        let [UserContent::Text(TextContent { text: prompt })] = user.content.as_slice() else {
            panic!("expected a single text user message");
        };
        Box::pin(futures_util::stream::iter([
            Ok(ModelEvent::ThinkingDelta(request.model)),
            Ok(ModelEvent::TextDelta(prompt.clone())),
            Err(ModelError("stream interrupted".into())),
        ]))
    }
}

#[tokio::test]
async fn publishes_model_deltas_without_keeping_failed_turns_in_history() {
    let core = Core::new(InterruptedAdapter);
    let mut events = core.subscribe();
    for prompt in ["hello", "try again"] {
        let id = core
            .take_turn(TurnRequest {
                prompt: prompt.into(),
                model: "test-model".into(),
            })
            .unwrap();

        let expected = [
            TurnEventKind::Started,
            TurnEventKind::ThinkingDelta("test-model".into()),
            TurnEventKind::TextDelta(prompt.into()),
            TurnEventKind::Exited(TurnExitReason::Failed("stream interrupted".into())),
        ];
        for expected in expected {
            let event = events.recv().await.unwrap();
            assert_eq!(event.turn_id, id);
            assert_eq!(event.kind, expected);
        }
    }
}

#[tokio::test]
async fn owns_the_active_turn_until_cancellation_finishes() {
    let core = Core::new(InterruptedAdapter);
    let mut events = core.subscribe();
    let request = TurnRequest {
        prompt: "hello".into(),
        model: "test-model".into(),
    };

    let id = core.take_turn(request.clone()).unwrap();
    assert!(matches!(core.take_turn(request), Err(TakeTurnError::Busy)));
    assert!(core.cancel_turn(id));

    let started = events.try_recv().unwrap();
    assert_eq!(started.kind, TurnEventKind::Started);
    let exited = events.recv().await.unwrap();
    assert_eq!(exited.turn_id, id);
    assert_eq!(
        exited.kind,
        TurnEventKind::Exited(TurnExitReason::Cancelled)
    );
    assert!(!core.cancel_turn(id));
}

struct RecordingAdapter {
    seen: Arc<Mutex<Vec<Vec<Message>>>>,
}

impl ModelAdapter for RecordingAdapter {
    fn stream(&self, request: ModelRequest) -> ModelStream<'_> {
        let turn_index = {
            let mut seen = self.seen.lock().unwrap();
            seen.push(request.messages);
            seen.len()
        };
        let events = match turn_index {
            1 => vec![
                Ok(ModelEvent::ThinkingDelta("plan".into())),
                Ok(ModelEvent::TextDelta("first".into())),
                Ok(ModelEvent::Completed(AssistantMessage {
                    content: vec![
                        AssistantContent::Thinking(ThinkingContent {
                            text: Some("plan".into()),
                            signature: Some("sig-1".into()),
                        }),
                        AssistantContent::Text(TextContent {
                            text: "first".into(),
                        }),
                    ],
                })),
            ],
            _ => vec![
                Ok(ModelEvent::ThinkingDelta("plain".into())),
                Ok(ModelEvent::TextDelta("second".into())),
                Ok(ModelEvent::Completed(AssistantMessage {
                    content: vec![
                        AssistantContent::Thinking(ThinkingContent {
                            text: Some("plain".into()),
                            signature: None,
                        }),
                        AssistantContent::Text(TextContent {
                            text: "second".into(),
                        }),
                    ],
                })),
            ],
        };
        Box::pin(futures_util::stream::iter(events))
    }
}

#[tokio::test]
async fn keeps_thinking_and_signatures_in_conversation_history() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let core = Core::new(RecordingAdapter {
        seen: Arc::clone(&seen),
    });
    let mut events = core.subscribe();

    for prompt in ["one", "two", "three"] {
        let id = core
            .take_turn(TurnRequest {
                prompt: prompt.into(),
                model: "test-model".into(),
            })
            .unwrap();
        loop {
            let event = events.recv().await.unwrap();
            if event.turn_id == id && matches!(event.kind, TurnEventKind::Exited(_)) {
                assert_eq!(event.kind, TurnEventKind::Exited(TurnExitReason::Completed));
                break;
            }
        }
    }

    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 3);
    assert_eq!(
        seen[2],
        vec![
            Message::User(UserMessage::text("one")),
            Message::Assistant(AssistantMessage {
                content: vec![
                    AssistantContent::Thinking(ThinkingContent {
                        text: Some("plan".into()),
                        signature: Some("sig-1".into()),
                    }),
                    AssistantContent::Text(TextContent {
                        text: "first".into(),
                    }),
                ],
            }),
            Message::User(UserMessage::text("two")),
            Message::Assistant(AssistantMessage {
                content: vec![
                    AssistantContent::Thinking(ThinkingContent {
                        text: Some("plain".into()),
                        signature: None,
                    }),
                    AssistantContent::Text(TextContent {
                        text: "second".into(),
                    }),
                ],
            }),
            Message::User(UserMessage::text("three")),
        ],
    );
}

#[tokio::test]
async fn rejects_empty_requests_and_skips_history_for_textless_replies() {
    struct ThinkingOnlyAdapter {
        seen: Arc<Mutex<Vec<Vec<Message>>>>,
    }

    impl ModelAdapter for ThinkingOnlyAdapter {
        fn stream(&self, request: ModelRequest) -> ModelStream<'_> {
            self.seen.lock().unwrap().push(request.messages);
            Box::pin(futures_util::stream::iter([
                Ok(ModelEvent::ThinkingDelta("silent".into())),
                Ok(ModelEvent::Completed(AssistantMessage {
                    content: vec![AssistantContent::Thinking(ThinkingContent {
                        text: Some("silent".into()),
                        signature: None,
                    })],
                })),
            ]))
        }
    }

    let seen = Arc::new(Mutex::new(Vec::new()));
    let core = Core::new(ThinkingOnlyAdapter {
        seen: Arc::clone(&seen),
    });
    assert!(matches!(
        core.take_turn(TurnRequest {
            prompt: "   ".into(),
            model: "test-model".into(),
        }),
        Err(TakeTurnError::EmptyPrompt),
    ));
    assert!(matches!(
        core.take_turn(TurnRequest {
            prompt: "hello".into(),
            model: " \t ".into(),
        }),
        Err(TakeTurnError::EmptyModel),
    ));

    let mut events = core.subscribe();
    for prompt in ["first", "second"] {
        let id = core
            .take_turn(TurnRequest {
                prompt: prompt.into(),
                model: "test-model".into(),
            })
            .unwrap();
        loop {
            let event = events.recv().await.unwrap();
            if event.turn_id == id && matches!(event.kind, TurnEventKind::Exited(_)) {
                assert_eq!(event.kind, TurnEventKind::Exited(TurnExitReason::Completed));
                break;
            }
        }
    }

    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[1], vec![Message::User(UserMessage::text("second"))]);
}

#[derive(Debug, Clone)]
enum TurnOutcomeScript {
    Reply(String),
    ThinkingOnly(String),
    ImmediateFailure,
}

fn non_empty_text() -> impl Strategy<Value = String> {
    "[a-zA-Z0-9\u{4e00}-\u{9fff}][a-zA-Z0-9 \u{4e00}-\u{9fff}]{0,15}"
}

fn turn_script_strategy() -> impl Strategy<Value = (String, TurnOutcomeScript)> {
    let outcome = prop_oneof![
        non_empty_text().prop_map(TurnOutcomeScript::Reply),
        non_empty_text().prop_map(TurnOutcomeScript::ThinkingOnly),
        Just(TurnOutcomeScript::ImmediateFailure),
    ];
    (non_empty_text(), outcome)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn history_keeps_only_completed_turns_with_reply_text(
        scripts in prop::collection::vec(turn_script_strategy(), 1..=6),
    ) {
        struct ScriptedAdapter {
            turns: Mutex<Vec<TurnOutcomeScript>>,
            seen: Arc<Mutex<Vec<Vec<Message>>>>,
        }

        impl ModelAdapter for ScriptedAdapter {
            fn stream(&self, request: ModelRequest) -> ModelStream<'_> {
                self.seen.lock().unwrap().push(request.messages);
                let next = {
                    let mut turns = self.turns.lock().unwrap();
                    if turns.is_empty() {
                        None
                    } else {
                        Some(turns.remove(0))
                    }
                };
                let events = match next {
                    Some(TurnOutcomeScript::Reply(text)) => vec![
                        Ok(ModelEvent::TextDelta(text.clone())),
                        Ok(ModelEvent::Completed(AssistantMessage {
                            content: vec![AssistantContent::Text(TextContent { text })],
                        })),
                    ],
                    Some(TurnOutcomeScript::ThinkingOnly(thought)) => vec![
                        Ok(ModelEvent::ThinkingDelta(thought.clone())),
                        Ok(ModelEvent::Completed(AssistantMessage {
                            content: vec![AssistantContent::Thinking(ThinkingContent {
                                text: Some(thought),
                                signature: None,
                            })],
                        })),
                    ],
                    Some(TurnOutcomeScript::ImmediateFailure) => {
                        vec![Err(ModelError("boom".into()))]
                    }
                    None => vec![Ok(ModelEvent::Completed(AssistantMessage {
                        content: vec![AssistantContent::Text(TextContent {
                            text: "probe".into(),
                        })],
                    }))],
                };
                Box::pin(futures_util::stream::iter(events))
            }
        }

        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let (final_history, expected_history) = runtime.block_on(async {
            let seen = Arc::new(Mutex::new(Vec::new()));
            let outcomes: Vec<_> = scripts.iter().map(|(_, outcome)| outcome.clone()).collect();
            let core = Core::new(ScriptedAdapter {
                turns: Mutex::new(outcomes),
                seen: Arc::clone(&seen),
            });
            let mut events = core.subscribe();

            let mut expected = Vec::new();
            for (prompt, outcome) in &scripts {
                let id = core
                    .take_turn(TurnRequest {
                        prompt: prompt.clone(),
                        model: "test-model".into(),
                    })
                    .unwrap();
                loop {
                    let event = events.recv().await.unwrap();
                    if event.turn_id == id && matches!(event.kind, TurnEventKind::Exited(_)) {
                        break;
                    }
                }
                if let TurnOutcomeScript::Reply(text) = outcome {
                    expected.push(Message::User(UserMessage::text(prompt.clone())));
                    expected.push(Message::Assistant(AssistantMessage {
                        content: vec![AssistantContent::Text(TextContent {
                            text: text.clone(),
                        })],
                    }));
                }
            }

            let probe_id = core
                .take_turn(TurnRequest {
                    prompt: "probe".into(),
                    model: "test-model".into(),
                })
                .unwrap();
            loop {
                let event = events.recv().await.unwrap();
                if event.turn_id == probe_id && matches!(event.kind, TurnEventKind::Exited(_)) {
                    break;
                }
            }

            let mut probe_messages = seen.lock().unwrap().last().unwrap().clone();
            assert_eq!(
                probe_messages.pop(),
                Some(Message::User(UserMessage::text("probe")))
            );
            (probe_messages, expected)
        });

        prop_assert_eq!(final_history, expected_history);
    }
}
