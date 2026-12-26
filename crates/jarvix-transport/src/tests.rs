use super::*;

#[tokio::test]
async fn two_clients_share_configuration_and_run_independent_turns() {
    let home = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let directory = Directory::at(home.path());
    let open = || {
        directory
            .client(root.path().to_owned(), SessionStart::New)
            .unwrap()
    };
    let first = open();
    let second = open();
    let spec = second.model().spec;
    first
        .save_provider(ProviderDraft {
            id: "custom".into(),
            name: "Local".into(),
            protocol: ProviderProtocol::Auto,
            base_url: "http://localhost:9999".into(),
            api_key: String::new(),
            api_key_env: String::new(),
        })
        .unwrap();
    first
        .save_model_detail("custom", None, "example", ModelConfig::default())
        .unwrap();
    first.set_subagent_model("custom", "example", true).unwrap();
    assert!(second.provider_models("custom").is_empty());
    second.reload_models().unwrap();
    assert!(second.provider_models("custom")[0].subagent);
    assert_eq!(second.model().spec, spec);
    let mut streams = [first.subscribe_identified(), second.subscribe_identified()];
    for client in [&first, &second] {
        client.send_prompt("hello".into(), vec![]).unwrap();
    }
    assert_ne!(first.session_id(), second.session_id());
    assert_eq!(first.project_id(), second.project_id());
    for (client, events) in [first, second].into_iter().zip(&mut streams) {
        client.interrupt_all();
        let item = events.recv().await.unwrap();
        assert_eq!(item.project_id, client.project_id());
        assert_eq!(item.session_id, client.session_id());
    }
}
