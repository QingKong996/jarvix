use super::*;
use crate::state::{ToolCard, Transcript};
use jarvix_transport::Message;
use serde_json::json;

fn fork_point(message_index: Option<usize>, preview: &str) -> ForkPoint {
    ForkPoint {
        message_index,
        turn_number: message_index,
        preview: preview.into(),
        is_latest: false,
    }
}

#[test]
fn loading_history_indexes_final_text_parts_by_source_message() {
    let messages: Vec<Message> = serde_json::from_value(json!([
        {"role":"system", "text":"instructions"},
        {"role":"user", "content":[{"type":"text", "text":"question"}]},
        {"role":"assistant", "content":[{"type":"text", "text":"checking"}]},
        {"role":"assistant", "content":[
            {"type":"thinking", "text":"thinking"},
            {"type":"text", "text":"first"},
            {"type":"text", "text":"second"},
            {"type":"text", "text":"   "}
        ]},
        {"role":"user", "content":[{"type":"text", "text":"again"}]},
        {"role":"assistant", "content":[{"type":"text", "text":"second"}]},
        {"role":"user", "content":[{"type":"text", "text":"pending"}]},
        {"role":"assistant", "content":[
            {"type":"text", "text":"busy"},
            {"type":"tool_call", "call_id":"id", "name":"shell", "arguments":{}}
        ]}
    ]))
    .unwrap();
    let mut session = Session::default();
    session.load_history(&messages);
    assert_eq!(session.main.transcript, Transcript::history(&messages));
    assert_eq!(*session.fork_indices, BTreeMap::from([(4, 3), (7, 5)]));
    session.load_history(&messages[..2]);
    assert!(session.fork_indices.is_empty());
}

#[test]
fn assistant_fork_indices_maps_final_turn_replies_and_skips_intermediate_or_aborted() {
    let tool = ToolCard {
        id: "t1".into(),
        name: "shell".into(),
        arguments: json!({}),
        diff: None,
        output: String::new(),
        result: Some("ok".into()),
        error: false,
    };
    let blocks = vec![
        Arc::new(Block::User("turn 1".into())),
        Arc::new(Block::Markdown("checking...".into())),
        Arc::new(Block::Tool(tool)),
        Arc::new(Block::Thinking("hmm".into())),
        Arc::new(Block::Markdown("first\n  reply".into())),
        Arc::new(Block::Notice("· Continuing goal".into())),
        Arc::new(Block::Markdown("second reply".into())),
        Arc::new(Block::User("turn 3".into())),
        Arc::new(Block::Markdown("partial".into())),
        Arc::new(Block::Notice("Interrupted".into())),
    ];
    let points = vec![
        fork_point(Some(3), "first reply"),
        fork_point(Some(5), "second reply"),
        fork_point(None, "Current conversation"),
    ];
    assert_eq!(
        assistant_fork_indices(&blocks, &points),
        BTreeMap::from([(4, 3), (6, 5)])
    );

    let repeated = vec![
        Arc::new(Block::User("1".into())),
        Arc::new(Block::Markdown("ok".into())),
        Arc::new(Block::User("2".into())),
        Arc::new(Block::Markdown("ok".into())),
        Arc::new(Block::Notice("Interrupted".into())),
    ];
    assert_eq!(
        assistant_fork_indices(&repeated, &[fork_point(Some(1), "ok")]),
        BTreeMap::from([(1, 1)])
    );
}

#[test]
fn missing_fork_previews_do_not_consume_earlier_matches() {
    let blocks = vec![
        Arc::new(Block::User("1".into())),
        Arc::new(Block::Markdown("first".into())),
        Arc::new(Block::Markdown("\n  reply ".into())),
        Arc::new(Block::User("2".into())),
        Arc::new(Block::Markdown("ok".into())),
        Arc::new(Block::User("3".into())),
        Arc::new(Block::Markdown("ok".into())),
        Arc::new(Block::Notice("Interrupted".into())),
    ];
    let points = [
        fork_point(Some(1), "first reply"),
        fork_point(Some(3), "ok"),
        fork_point(Some(5), "missing"),
        fork_point(Some(7), "ok"),
    ];
    assert_eq!(
        assistant_fork_indices(&blocks, &points),
        BTreeMap::from([(2, 1), (4, 3), (6, 7)])
    );
}

#[test]
fn fork_points_split_agent_turns_and_never_reuse_the_same_reply() {
    for notice in [
        "· Message from Bob",
        "· Subagent Alice finished",
        "· 2 updates from subagents",
    ] {
        assert!(is_turn_boundary(&Block::Notice(notice.into())));
    }
    for notice in ["· ordinary", "2 updates from subagents"] {
        assert!(!is_turn_boundary(&Block::Notice(notice.into())));
    }

    let mut session = Session::default();
    session.main.transcript = Transcript(Arc::new(vec![
        Arc::new(Block::User("first".into())),
        Arc::new(Block::Markdown("ok".into())),
        Arc::new(Block::Notice("· Message from Bob".into())),
        Arc::new(Block::Markdown("part".into())),
        Arc::new(Block::Markdown("two".into())),
        Arc::new(Block::Error("failed".into())),
    ]));
    session.set_fork_points(&[fork_point(Some(2), "ok"), fork_point(Some(4), "part two")]);
    assert_eq!(*session.fork_indices, BTreeMap::from([(1, 2), (4, 4)]));
    session.set_fork_points(&[fork_point(Some(1), "ok"), fork_point(Some(2), "ok")]);
    assert_eq!(*session.fork_indices, BTreeMap::from([(1, 2)]));
    session.set_fork_points(&[]);
    assert!(session.fork_indices.is_empty());
}
