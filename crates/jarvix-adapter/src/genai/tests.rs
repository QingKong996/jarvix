use std::{
    io::{self, BufRead, BufReader, Read, Write},
    net::TcpListener,
    thread,
    time::Duration,
};

use ::genai::{
    ModelIden, ServiceTarget,
    adapter::AdapterKind,
    chat::{ChatStreamEvent, StreamChunk},
    resolver::{AuthData, Endpoint},
};
use jarvix_core::{Core, ModelRequest, TurnEventKind, TurnExitReason};
use serde_json::{Value, json};

use super::{GenaiAdapter, model_event};

#[test]
fn keeps_transport_frames_and_provider_error_details_in_the_adapter() {
    for frame in [
        ChatStreamEvent::Start,
        ChatStreamEvent::Heartbeat,
        ChatStreamEvent::ThoughtSignatureChunk(StreamChunk {
            content: "opaque signature".into(),
        }),
    ] {
        assert!(model_event(Ok(frame)).is_none());
    }

    let error = super::model_error(::genai::Error::ChatResponse {
        model_iden: ModelIden::new(AdapterKind::OpenAI, "fixture"),
        body: json!({"error": "raw response body"}),
    });
    assert_eq!(error.0, "model provider returned an invalid response");
}

#[tokio::test]
async fn broadcasts_jarvix_events_from_a_genai_response() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = Endpoint::from_owned(format!("http://{}/", listener.local_addr().unwrap()));
    let server = thread::spawn(move || serve_reply(listener));
    let client = ::genai::Client::builder()
        .with_auth_resolver_fn(|_| Ok(Some(AuthData::from_single("test"))))
        .with_service_target_resolver_fn(move |mut target: ServiceTarget| {
            target.endpoint = endpoint.clone();
            Ok(target)
        })
        .build()
        .unwrap();
    let core = Core::new(GenaiAdapter { client });
    let mut subscriber = core.subscribe();
    let id = core
        .take_turn(ModelRequest {
            model: "deepseek::deepseek-chat".into(),
            prompt: "Say hello".into(),
        })
        .unwrap();

    let expected = [
        TurnEventKind::Started,
        TurnEventKind::ThinkingDelta("Greeting".into()),
        TurnEventKind::TextDelta("Hello".into()),
        TurnEventKind::TextDelta(" world".into()),
        TurnEventKind::Exited(TurnExitReason::Completed),
    ];
    for expected in expected {
        let event = subscriber.recv().await.unwrap();
        assert_eq!(event.turn_id, id);
        assert_eq!(event.kind, expected);
    }

    let request = server.join().unwrap().unwrap();
    assert_eq!(request["messages"][0]["role"], "user");
    assert_eq!(request["messages"][0]["content"], "Say hello");
}

fn serve_reply(listener: TcpListener) -> io::Result<Value> {
    let (mut socket, _) = listener.accept()?;
    socket.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut reader = BufReader::new(&mut socket);
    let mut content_length = 0;
    for line in (&mut reader).lines() {
        let line = line?;
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            content_length = value.trim().parse().expect("valid content length");
        }
    }
    let mut request = vec![0; content_length];
    reader.read_exact(&mut request)?;

    let response = concat!(
        "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"Greeting\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"Hello\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\" world\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
        "data: [DONE]\n\n",
    );
    write!(
        socket,
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}",
        response.len(),
    )?;
    Ok(serde_json::from_slice(&request).expect("valid request JSON"))
}
