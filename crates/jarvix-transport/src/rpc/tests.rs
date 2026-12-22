use super::*;
use proptest::prelude::*;
use std::io::BufReader;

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
