use std::fs;

use super::*;
use crate::tui::{
    ClipboardReader, handle_clipboard_paste_with,
    state::{Activity, CompletionMenu, ExchangeItem, ToolCardStatus},
};

async fn menu(chat: &Chat) -> Option<CompletionMenu> {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let menu = if chat.view.btw_focused() {
                chat.view.btw_completion()
            } else {
                chat.view.completion(false)
            }?;
            if !menu.items.is_empty() {
                return Some(menu);
            }
            chat.view.file_search.ready.notified().await;
        }
    })
    .await
    .expect("file search timed out")
}

#[tokio::test]
async fn both_editors_complete_files_drill_into_quoted_directories_and_dismiss() {
    let dir = tempfile::tempdir().unwrap();
    let (controller, _) = build_controller(dir.path(), PendingAdapter, None);
    let root = controller.client.cwd();
    fs::create_dir_all(root.join("my docs/sub dir")).unwrap();
    fs::write(root.join("my docs/sub dir/photo 1.png"), b"").unwrap();
    fs::write(root.join("my docs/sub dir/other.txt"), b"").unwrap();
    fs::write(root.join("unique.rs"), b"").unwrap();
    for side in [false, true] {
        let mut chat = Chat::new("mock::m1".into());
        chat.set_cwd(root.clone());
        if side {
            controller.open_btw(&mut chat, None);
        }
        let input = |chat: &Chat| {
            if side {
                chat.view.btw.as_ref().unwrap().input.lines().join("\n")
            } else {
                chat.view.input.lines().join("\n")
            }
        };
        let press = |chat: &mut Chat, code| {
            assert!(matches!(
                chat.on_key(key(code), &controller.client),
                KeyAction::Continue
            ));
        };
        chat.view.paste("user@example.com");
        assert!(menu(&chat).await.is_none());
        chat.view.paste(" 看 @myd");
        assert_eq!(menu(&chat).await.unwrap().items[0].name, "my docs/");
        assert!(render_screen(&mut chat, 132, 25).contains("▸ my docs/"));
        press(&mut chat, KeyCode::Tab);
        assert_eq!(input(&chat), "user@example.com 看 @\"my docs/\"");
        assert_eq!(menu(&chat).await.unwrap().items[0].name, "my docs/sub dir/");
        press(&mut chat, KeyCode::Tab);
        assert_eq!(menu(&chat).await.unwrap().items.len(), 2);
        press(&mut chat, KeyCode::Down);
        assert_eq!(menu(&chat).await.unwrap().selected, 1);
        press(&mut chat, KeyCode::Up);
        assert_eq!(menu(&chat).await.unwrap().selected, 0);
        press(&mut chat, KeyCode::Char('p'));
        assert_eq!(
            menu(&chat).await.unwrap().items[0].name,
            "my docs/sub dir/photo 1.png"
        );
        press(&mut chat, KeyCode::Enter);
        let first = "user@example.com 看 @\"my docs/sub dir/photo 1.png\" ";
        assert_eq!(input(&chat), first);
        assert!(menu(&chat).await.is_none());
        for code in [KeyCode::Tab, KeyCode::Char(' ')] {
            chat.view.paste("@uniq");
            assert!(menu(&chat).await.is_some());
            press(&mut chat, code);
        }
        for code in [KeyCode::Enter, KeyCode::Char(' ')] {
            chat.view.paste("@myd");
            assert!(menu(&chat).await.is_some());
            press(&mut chat, code);
        }
        chat.view.paste("@myd");
        assert!(menu(&chat).await.is_some());
        press(&mut chat, KeyCode::Escape);
        assert!(menu(&chat).await.is_none());
        assert_eq!(
            input(&chat),
            format!("{first}@unique.rs @unique.rs @\"my docs/\" @\"my docs/\" @myd")
        );
        assert!(chat.view.attachments.is_empty());
        if side {
            let panel = chat.view.btw.as_ref().unwrap();
            assert!(panel.attachments.is_empty() && panel.confirm_close.is_none());
            assert!(panel.focused);
            press(&mut chat, KeyCode::Tab);
            assert!(!chat.view.btw_focused());
            press(&mut chat, KeyCode::Tab);
            press(&mut chat, KeyCode::Escape);
            assert!(chat.view.btw.as_ref().unwrap().confirm_close.is_some());
        }
    }
}

#[tokio::test]
async fn fast_confirmation_uses_the_latest_search_and_preserves_following_text() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("sample.png"), "").unwrap();
    let mut chat = Chat::new("test".into());
    chat.set_cwd(dir.path().to_owned());
    let core = Core::new(PendingAdapter);
    chat.view.paste("see @sam later");
    for _ in 0..6 {
        chat.handle_key(key(KeyCode::Left), &core);
    }
    chat.handle_key(key(KeyCode::Enter), &core);
    if let Some(pending) = chat.view.take_pending_completion() {
        assert!(menu(&chat).await.is_some());
        chat.handle_key(pending, &core);
    }
    assert_eq!(chat.view.input.lines(), &["see @sample.png later"]);
    assert!(chat.pending_message(key(KeyCode::Enter)).is_some());
    assert_eq!(chat.view.input.cursor(), (0, 16));
}

struct MixedCalls {
    requests: Arc<Mutex<Vec<ModelRequest>>>,
}

impl ModelAdapter for MixedCalls {
    fn stream(&self, request: ModelRequest) -> ModelStream<'_> {
        let mut requests = self.requests.lock().unwrap();
        requests.push(request);
        let mut events = Vec::new();
        let content = if requests.len() == 1 {
            [
                "stub_tool",
                "exec_command",
                "view_image",
                "apply_patch",
                "spawn_subagent",
            ]
            .into_iter()
            .map(|name| {
                AssistantContent::ToolCall(ToolCallContent {
                    name: name.into(),
                    call_id: format!("call-{name}"),
                    arguments: json!({"path":"pic.png"}),
                })
            })
            .collect()
        } else {
            events.push(Ok(ModelEvent::TextDelta("finished".into())));
            vec![AssistantContent::Text(TextContent {
                text: "finished".into(),
            })]
        };
        events.push(Ok(ModelEvent::Completed(AssistantMessage { content })));
        Box::pin(futures_util::stream::iter(events))
    }
}

#[tokio::test]
async fn side_chat_executes_only_view_image_and_replays_the_card() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("config.toml"),
        r#"
[providers.mock]
protocol = "openai"
base_url = "http://127.0.0.1:1/v1"
api_key = "k"
[providers.mock.models.m1]
input_modalities = ["text", "image"]
"#,
    )
    .unwrap();
    let requests = Arc::default();
    let (controller, session_id) = build_controller(
        root,
        MixedCalls {
            requests: Arc::clone(&requests),
        },
        None,
    );
    let cwd = controller.client.cwd();
    image::RgbImage::new(16, 12)
        .save(cwd.join("pic.png"))
        .unwrap();
    let mut chat = Chat::new("mock::m1".into());
    chat.set_cwd(cwd);
    let mut events = controller.client.subscribe_btw();
    controller.open_btw(&mut chat, None);
    chat.view.paste("@pic.png ");
    controller.send_btw(&mut chat);
    let mut stages = Vec::new();
    loop {
        let BtwEvent { btw_id, event } =
            tokio::time::timeout(Duration::from_secs(5), events.recv())
                .await
                .unwrap()
                .unwrap();
        let kind = event.kind.clone();
        chat.handle_btw_turn_event(btw_id, event);
        let panel = chat.view.btw.as_ref().unwrap();
        match kind {
            TurnEventKind::ToolCallStarted { name, .. } => {
                assert_eq!(name, "view_image");
                assert!(matches!(panel.activity(), Some(Activity::RunningTool)));
                let screen = render_screen(&mut chat, 144, 28);
                assert!(
                    screen.contains("view_image") && screen.contains("running"),
                    "{screen}"
                );
                stages.push("started");
            }
            TurnEventKind::ToolCallOutput { delta, .. } => {
                assert!(delta.contains("16x12"));
                stages.push("output");
            }
            TurnEventKind::ToolCallFinished { is_error, .. } => {
                assert!(!is_error);
                stages.push("finished");
            }
            TurnEventKind::Exited(reason) => {
                assert_eq!(reason, TurnExitReason::Completed);
                break;
            }
            _ => {}
        }
    }
    assert_eq!(stages, ["started", "output", "finished"]);
    let recorded = requests.lock().unwrap();
    assert_eq!(recorded.len(), 2);
    assert_eq!(
        recorded[0]
            .tools
            .iter()
            .map(|t| t.name.as_str())
            .collect::<Vec<_>>(),
        ["stub_tool", "view_image"]
    );
    assert_eq!(recorded[0].tools, recorded[1].tools);
    assert_eq!(
        recorded[0].options.prompt_cache_key.as_deref(),
        Some(session_id.as_str())
    );
    assert!(
        matches!(recorded[0].messages.last(), Some(Message::User(user)) if !user.has_images() && user.text_body().trim()=="@pic.png")
    );
    let results: Vec<_> = recorded[1]
        .messages
        .iter()
        .filter_map(|msg| match msg {
            Message::ToolResult(result) => Some(result),
            _ => None,
        })
        .collect();
    assert_eq!(results.len(), 5);
    for result in results {
        if result.tool_name == "view_image" {
            assert!(result.has_images() && !result.is_error);
        } else {
            assert!(result.is_error && result.text_body().contains("Only view_image"));
        }
    }
    assert!(controller.client.history().is_empty());
    let (reopened, _) = build_controller(root, PendingAdapter, Some(&session_id));
    let snapshot = reopened.client.btw_snapshot().unwrap();
    assert_eq!(snapshot.messages.len(), 4);
    assert!(
        matches!(&snapshot.messages[2], Message::ToolResult(result) if result.tool_name == "view_image" && result.has_images())
    );
    let mut restored = Chat::new("mock::m1".into());
    restored.open_btw(snapshot);
    for state in [&mut chat, &mut restored] {
        let panel = state.view.btw.as_ref().unwrap();
        let items = &panel.exchanges[0].items;
        assert_eq!(items.len(), 2);
        assert!(matches!(&items[0], ExchangeItem::ToolCall(card)
            if card.output.contains("16x12") && matches!(card.status, ToolCardStatus::Finished{is_error:false,..})));
        state.on_key(
            KeyEvent::new(KeyCode::Char('o'), Modifiers::CONTROL),
            &controller.client,
        );
        let screen = render_screen(state, 144, 28);
        assert!(
            screen.contains("view_image") && screen.contains("pic.png"),
            "{screen}"
        );
        assert!(!screen.contains("stub_tool"));
    }
}

#[tokio::test]
async fn workspace_slash_queries_rank_full_paths_and_merge_directory_entries() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let tui = "crates/jarvix-cli/src/tui/";
    let source = format!("{tui}state.rs");
    let nested = format!("{tui}deep/state.rs");
    fs::create_dir_all(root.join(tui).join("deep")).unwrap();
    fs::write(root.join(&source), "").unwrap();
    fs::write(root.join(&nested), "").unwrap();
    let mut chat = Chat::new("test".into());
    chat.set_cwd(root.to_owned());

    for query in [
        "@tui/st",
        "@tui/state",
        "@crates/state",
        "@crates/jarvix-cli/src/tui/st",
        r"@tui\st",
    ] {
        chat.view.clear_input();
        chat.view.paste(query);
        let results = menu(&chat).await.unwrap();
        let paths: Vec<_> = results
            .items
            .iter()
            .map(|item| item.name.as_str())
            .collect();
        assert_eq!(paths, [source.as_str(), nested.as_str()], "{query}");
    }

    chat.view.clear_input();
    chat.view.paste("@crates/jarvix-cli/src/tu");
    assert_eq!(menu(&chat).await.unwrap().items[0].name, tui);
    chat.handle_key(key(KeyCode::Tab), &Core::new(PendingAdapter));
    assert_eq!(chat.view.input.lines(), &[format!("@{tui}")]);
    let children = menu(&chat).await.unwrap().items;
    assert_eq!(children.len(), 2);
    assert!(children.iter().any(|item| item.name == source));
    assert!(
        children
            .iter()
            .any(|item| item.name == format!("{tui}deep/"))
    );
}

#[tokio::test]
async fn workspace_fuzzy_search_uses_ignore_rules_and_explicit_paths() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    let source = "crates/jarvix-cli/src/tui/state.rs";
    for directory in ["crates/jarvix-cli/src/tui", "target", ".git"] {
        fs::create_dir_all(root.join(directory)).unwrap();
    }
    for file in [source, "target/tuist.log", ".git/tuist", ".env", "a.txt"] {
        fs::write(root.join(file), "").unwrap();
    }
    fs::write(root.join(".gitignore"), "target/\n.env\n").unwrap();
    let mut chat = Chat::new("test".into());
    chat.set_cwd(root.clone());
    chat.view.paste("@");
    let list = menu(&chat).await.unwrap().items;
    assert!(list.iter().any(|item| item.name == "crates/"));
    assert!(list.iter().any(|item| item.name == "a.txt"));
    assert!(
        list.iter()
            .all(|item| !matches!(item.name.as_str(), "target/" | ".env" | ".git/"))
    );
    for (query, expected) in [
        ("tuist", source),
        ("target/", "target/tuist.log"),
        ("target/tui", "target/tuist.log"),
        (".env", ".env"),
        ("tar", "target/"),
    ] {
        chat.view.clear_input();
        chat.view.paste(&format!("@{query}"));
        let list = menu(&chat).await.unwrap().items;
        assert_eq!(list[0].name, expected);
        if query == "tuist" {
            assert_eq!(list.len(), 1);
        }
    }
    for query in ["@.git/", "@.git/tui", "@git/tui"] {
        chat.view.clear_input();
        chat.view.paste(query);
        assert!(menu(&chat).await.is_none());
    }
    let external = dir.path().join("external notes.md");
    fs::write(&external, "").unwrap();
    fs::create_dir(root.join("sub")).unwrap();
    fs::write(root.join("sub/external.txt"), "").unwrap();
    for prefix in [
        "../ext".to_owned(),
        dir.path().join("ext").display().to_string(),
    ] {
        chat.view.clear_input();
        chat.view.paste(&format!("@\"{prefix}"));
        let entries = menu(&chat).await.unwrap().items;
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, external.display().to_string());
        chat.handle_key(key(KeyCode::Tab), &Core::new(PendingAdapter));
        assert_eq!(
            chat.view.input.lines(),
            &[format!("@\"{}\" ", external.display())]
        );
    }
    chat.view.clear_input();
    chat.view.paste("@~/");
    if let Some(home) = std::env::home_dir()
        && home.read_dir().unwrap().next().is_some()
    {
        let result = menu(&chat).await.unwrap();
        assert!(
            result
                .items
                .iter()
                .all(|item| Path::new(&item.name).starts_with(&home))
        );
    }
}

struct FilesClipboard(Vec<std::path::PathBuf>);

impl ClipboardReader for FilesClipboard {
    fn file_list(&mut self) -> Result<Vec<std::path::PathBuf>, String> {
        Ok(self.0.clone())
    }
    fn image(&mut self) -> Result<(u32, u32, Vec<u8>), String> {
        panic!("file list takes precedence")
    }
    fn text(&mut self) -> Result<String, String> {
        panic!("file list takes precedence")
    }
}

#[test]
fn both_editors_preserve_text_and_insert_mentions_for_file_lists() {
    let dir = tempfile::tempdir().unwrap();
    let (controller, _) = build_controller(dir.path(), PendingAdapter, None);
    let root = controller.client.cwd();
    let folder = root.join("my docs");
    fs::create_dir_all(&folder).unwrap();
    let outside = dir.path().join("outside file.txt");
    let image = root.join("my docs/pic.png");
    fs::write(&outside, "").unwrap();
    fs::write(&image, "not decoded").unwrap();
    for side in [false, true] {
        let mut chat = Chat::new("test".into());
        chat.set_cwd(root.clone());
        if side {
            controller.open_btw(&mut chat, None);
        }
        let pasted = "my\\ docs/pic.png\n\"../outside file.txt\"";
        chat.view.paste("see ");
        chat.view.paste(pasted);
        let mut clipboard = FilesClipboard(vec![outside.clone(), folder.clone(), image.clone()]);
        handle_clipboard_paste_with(&mut clipboard, &mut chat, &root, true);
        chat.view.paste("ordinary text\r\nnext");
        let submission = if side {
            chat.view.btw.as_ref().unwrap().build_submission()
        } else {
            chat.pending_message(key(KeyCode::Enter)).unwrap()
        };
        assert_eq!(submission.image_count, 0);
        assert!(submission.content.is_empty());
        assert_eq!(
            submission.history_text,
            format!(
                "see {pasted} @\"{}\" @\"my docs/\" @\"my docs/pic.png\" ordinary text\nnext",
                outside.display()
            )
        );
    }
}
