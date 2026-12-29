mod server;
mod stdio;

use super::*;
use proptest::prelude::*;
use std::io::BufReader;

#[cfg(feature = "codegen")]
#[test]
fn generated_protocol_contains_both_servers_and_their_error_codes() {
    let schema = protocol();
    assert_eq!(schema["version"], VERSION);
    assert_eq!(schema["errors"]["VersionMismatch"], -32004);
    let methods = schema["methods"].as_array().unwrap();
    for method in ["project/list", "state/snapshot"] {
        assert!(methods.iter().any(|entry| entry["method"] == method));
    }
}

#[test]
fn ask_user_replies_are_explicit_and_cleared_prompts_are_observable() {
    let reply = json!({"requestId":"17", "answers":[{"selected":["A"],"custom":"more"}]});
    let parsed: types::AskUserReply = serde_json::from_value(reply.clone()).unwrap();
    assert_eq!(json!(parsed), reply);
    assert!(serde_json::from_value::<types::AskUserCancel>(reply).is_err());
    assert!(serde_json::from_value::<types::AskUserReply>(json!({"requestId":"17"})).is_err());
    let frame = Notice::AskUserChanged(types::AskUserChanged {
        turn_id: "3".into(),
        prompt: None,
    })
    .frame(9);
    assert_eq!(frame["method"], "askUser/changed");
    assert_eq!(
        frame["params"],
        json!({"seq": "9", "data": {"turnId": "3", "prompt": null}})
    );
}

#[tokio::test]
async fn background_panic_is_scoped_to_its_request_and_releases_the_refresh_slot() {
    let mut pending = PendingJobs::default();
    let method = "model/refreshCatalog";
    assert!(
        pending
            .start(method, Some(&json!("first")), async {
                panic!("private panic details")
            })
            .is_ok()
    );
    let frame = pending.next_response().await.unwrap();
    assert_eq!(
        frame,
        json!({
            "jsonrpc":"2.0", "id":"first",
            "error":{"code":-32603,"message":"Internal error"}
        })
    );
    assert!(
        pending
            .start(method, Some(&json!(null)), async { Ok(json!(2)) })
            .is_ok()
    );
    assert_eq!(
        pending.next_response().await,
        Some(json!({"jsonrpc":"2.0","id":null,"result":2}))
    );
    assert!(pending.requests.is_empty());
}

#[tokio::test]
async fn aborted_notification_releases_its_slot_without_a_response() {
    let mut pending = PendingJobs::default();
    assert!(
        pending
            .start("provider/sync", None, std::future::pending())
            .is_ok()
    );
    pending.tasks.abort_all();
    assert!(pending.next_response().await.is_none());
    assert!(pending.requests.is_empty());
}

#[test]
fn model_limits_and_costs_must_be_representable() {
    assert_eq!(
        methods::output_limit("4294967295").ok(),
        Some(u64::from(u32::MAX))
    );
    assert!(matches!(
        methods::output_limit("4294967296"),
        Err(RpcError { code: -32602, .. })
    ));
    for value in [f64::INFINITY, f64::NEG_INFINITY, f64::NAN, -0.01] {
        let cost = types::ModelCost {
            input: Some(1.0),
            output: None,
            cache_read: Some(value),
        };
        assert!(matches!(
            crate::config::ModelCost::try_from(cost),
            Err(RpcError { code: -32602, .. })
        ));
    }
    let model = types::ModelDetail::from(crate::models::ModelChoice {
        provider_id: "mock".into(),
        provider_name: "Mock".into(),
        model_id: "test".into(),
        display_name: "Test".into(),
        spec: "mock::test".into(),
        context_window: None,
        max_output_tokens: None,
        subagent: true,
        reasoning: false,
        reasoning_efforts: vec![],
        input_modalities: vec![],
        cost: Some(crate::config::ModelCost {
            input: Some(f64::NAN),
            output: Some(1.5),
            cache_read: Some(f64::INFINITY),
        }),
    });
    assert!(model.subagent);
    let cost = model.cost.unwrap();
    assert!(cost.input.is_none());
    assert!(cost.cache_read.is_none());
    assert_eq!(cost.output, Some(1.5));
}

#[test]
fn side_turn_ids_are_canonical_decimal_strings() {
    let ids = json!({"btwId": u64::MAX.to_string(), "turnId":"9007199254740993"});
    let turn: types::BtwTurn = serde_json::from_value(ids.clone()).unwrap();
    assert_eq!(methods::parse_u64(&turn.btw_id).ok(), Some(u64::MAX));
    assert_eq!(
        methods::parse_u64(&turn.turn_id).ok(),
        Some(9007199254740993)
    );
    assert_eq!(json!(turn), ids);
    for value in ["", "01", "-1", "+2", "3 ", "4.5", "18446744073709551616"] {
        assert!(matches!(
            methods::parse_u64(value),
            Err(RpcError { code: -32602, .. })
        ));
    }
    for invalid in [
        json!({"btwId":1, "turnId":"2"}),
        json!({"btwId":"1", "turnId":2}),
        json!({"turnId":"2"}),
        json!({"btwId":"1", "turnId":"2", "extra":true}),
    ] {
        assert!(serde_json::from_value::<types::BtwTurn>(invalid).is_err());
    }
}

#[test]
fn title_request_defaults_to_protected_and_notifies_for_the_target_session() {
    let input: types::GenerateSessionTitle =
        serde_json::from_value(json!({"sessionId": "old"})).unwrap();
    assert_eq!(input.force, None);
    assert!(
        serde_json::from_value::<types::GenerateSessionTitle>(
            json!({"sessionId":"old", "force":1})
        )
        .is_err()
    );
    let frame = Notice::from_event(crate::Event::SessionTitle {
        session_id: input.session_id,
        title: Some("A short title".into()),
        generating: false,
    })
    .unwrap()
    .frame(7);
    assert_eq!(frame["method"], "session/titleChanged");
    assert_eq!(
        frame["params"],
        json!({"seq":"7","data":{
            "sessionId":"old", "title":"A short title", "titleGenerating":false
        }})
    );
}

#[test]
fn model_and_skill_requests_reject_extra_fields_and_wrong_types() {
    let model = json!({"providerId":"mock","modelId":"test"});
    let input: types::SaveModelDetail = serde_json::from_value(model.clone()).unwrap();
    assert!(input.original_model_id.is_none() && input.cost.is_none());
    for (field, value) in [
        ("contextWindow", json!(42)),
        ("maxOutputTokens", json!(false)),
        ("subagent", json!("yes")),
        ("reasoningEfforts", json!(["bad"])),
        ("inputModalities", json!(["bad"])),
        ("cost", json!({"cache_read":0.4})),
        ("apiKey", json!("private")),
    ] {
        let mut invalid = model.clone();
        invalid[field] = value;
        assert!(serde_json::from_value::<types::SaveModelDetail>(invalid).is_err());
    }
    assert!(
        serde_json::from_value::<types::ProviderId>(json!({
            "providerId":"mock", "apiKey":"private"
        }))
        .is_err()
    );
    for invalid in [
        json!({"entries":[{"name":"assist", "enabled":true, "description":"text"}]}),
        json!({"entries":[{"name":"assist", "enabled":1}]}),
        json!({"entries":[], "extra":false}),
    ] {
        assert!(serde_json::from_value::<types::ApplySkills>(invalid).is_err());
    }
}

#[test]
fn side_events_are_tagged_and_keep_usage_out_of_the_main_stream() {
    let event = Notice::Btw(types::BtwEvent {
        btw_id: u64::MAX.to_string(),
        event: types::TurnPayload::Usage(types::Usage {
            turn_id: "1".into(),
            input_tokens: "9007199254740993".into(),
            output_tokens: "10".into(),
            total_tokens: "9007199254741003".into(),
            cached_tokens: None,
        }),
    });
    let frame = event.frame(3);
    assert_eq!(
        frame,
        json!({
            "jsonrpc":"2.0", "method":"btw/turn",
            "params":{"seq":"3", "data":{
                "btwId":"18446744073709551615",
                "event":{"type":"usage", "turnId":"1", "inputTokens":"9007199254740993",
                    "outputTokens":"10", "totalTokens":"9007199254741003", "cachedTokens":null}
            }}
        })
    );
}

#[test]
fn side_snapshot_exposes_the_selected_model_and_visible_history() {
    let snapshot = types::BtwSnapshot::from(crate::BtwSnapshot {
        id: u64::MAX,
        model: "mock::test".into(),
        model_label: "Test".into(),
        options: crate::ModelOptions {
            reasoning_effort: Some(crate::ReasoningEffort::High),
            supports_images: true,
            ..Default::default()
        },
        messages: vec![crate::Message::User(crate::UserMessage::text(
            "side question",
        ))],
        active_turn: None,
    });
    assert_eq!(
        json!(snapshot),
        json!({
            "btwId":"18446744073709551615",
            "model":{"spec":"mock::test","label":"Test","effort":"high","supportsImages":true},
            "history":[{"role":"user","content":[{"type":"text","text":"side question"}]}],
            "activeTurnId":null
        })
    );
}

#[test]
fn fork_params_are_optional_nullable_and_strict() {
    for params in [json!({}), json!({"messageIndex": null})] {
        assert_eq!(
            serde_json::from_value::<types::Fork>(params)
                .unwrap()
                .message_index,
            None
        );
    }
    assert_eq!(
        serde_json::from_value::<types::Fork>(json!({"messageIndex": 0}))
            .unwrap()
            .message_index,
        Some(0)
    );
    for invalid in [json!({"messageIndex": -1}), json!({"index": 2})] {
        assert!(serde_json::from_value::<types::Fork>(invalid).is_err());
    }
}

#[test]
fn invalid_utf8_does_not_consume_the_next_unterminated_frame() {
    let mut reader = &b"\xff\n{\"jsonrpc\":\"2.0\",\"method\":\"session/list\"}"[..];
    let invalid = read_frame(&mut reader, MAX_FRAME).unwrap().unwrap();
    assert!(matches!(
        parse(&invalid),
        Err(RpcError { code: -32700, .. })
    ));
    let last = read_frame(&mut reader, MAX_FRAME).unwrap().unwrap();
    assert!(matches!(parse(&last), Ok(request) if request.method == "session/list"));
    assert!(read_frame(&mut reader, MAX_FRAME).unwrap().is_none());
}

#[test]
fn malformed_envelopes_do_not_reach_dispatch() {
    for frame in [
        json!(null),
        json!([]),
        json!({"jsonrpc":"1.0","method":"session/new"}),
        json!({"method":"session/new"}),
        json!({"jsonrpc":"2.0","method":false}),
        json!({"jsonrpc":"2.0","id":false,"method":"session/new"}),
        json!({"jsonrpc":"2.0","id":[],"method":"session/new"}),
        json!({"jsonrpc":"2.0","id":{},"method":"session/new"}),
    ] {
        assert!(
            matches!(
                parse(frame.to_string().as_bytes()),
                Err(RpcError { code: -32600, .. })
            ),
            "accepted invalid envelope {frame}"
        );
    }
}

#[tokio::test]
async fn outbound_delta_is_one_line_with_lossless_ids_and_sequence() {
    let mut output = Vec::new();
    let delta = "你好\r\n\"\\\0";
    let event = Notice::Text(types::Delta {
        turn_id: "9007199254740993".into(),
        delta: delta.into(),
    });
    write_frame(&mut output, event.frame(u64::MAX))
        .await
        .unwrap();
    let mut reader = output.as_slice();
    let line = read_frame(&mut reader, MAX_FRAME).unwrap().unwrap();
    assert!(reader.is_empty());
    assert_eq!(line.last(), Some(&b'\n'));
    assert_eq!(
        serde_json::from_slice::<Value>(&line).unwrap(),
        json!({
            "jsonrpc": "2.0",
            "method": "turn/textDelta",
            "params": {
                "seq": "18446744073709551615",
                "data": { "turnId": "9007199254740993", "delta": delta }
            }
        })
    );
}

proptest! {
    #[test]
    fn arbitrary_text_and_ids_survive_fragmented_ndjson(
        id in any::<String>(),
        text in any::<String>(),
        capacity in 1usize..32,
    ) {
        let frame = json!({"jsonrpc":"2.0","id":id,"method":"turn/start","params":{"text":text}});
        let wire = format!("{frame}\r\n{{}}\n");
        let mut reader = BufReader::with_capacity(capacity, wire.as_bytes());
        let line = read_frame(&mut reader, MAX_FRAME).unwrap().unwrap();
        let request = parse(&line).ok().unwrap();
        let prompt: types::Prompt = serde_json::from_value(request.params).unwrap();
        prop_assert_eq!(request.id, Some(Value::String(id)));
        prop_assert_eq!(prompt.text, text);
        prop_assert!(prompt.images.is_empty());
        prop_assert_eq!(read_frame(&mut reader, MAX_FRAME).unwrap().unwrap(), b"{}\n");
    }

    #[test]
    fn frame_limit_discards_only_the_oversized_line(
        limit in 3usize..1024,
        extra in 0usize..32,
        capacity in 1usize..32,
    ) {
        let exact = format!("{}\n", "x".repeat(limit - 1));
        let wire = format!("{exact}{}\n{{}}\n", "y".repeat(limit + extra));
        let mut reader = BufReader::with_capacity(capacity, wire.as_bytes());
        prop_assert_eq!(read_frame(&mut reader, limit).unwrap().unwrap(), exact.as_bytes());
        prop_assert_eq!(read_frame(&mut reader, limit).unwrap(), Some(Vec::new()));
        prop_assert_eq!(read_frame(&mut reader, limit).unwrap().unwrap(), b"{}\n");
        prop_assert!(read_frame(&mut reader, limit).unwrap().is_none());
    }
}
