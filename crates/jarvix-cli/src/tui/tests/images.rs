use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use image::{DynamicImage, ImageFormat, Rgb, RgbImage};
use jarvix_core::{
    AssistantContent, AssistantMessage, Core, ImageContent, Message, ModelAdapter, ModelEvent,
    ModelOptions, ModelRequest, ModelStream, TextContent, TurnEventKind, TurnExitReason,
    UserContent, UserMessage,
};
use ratatui::{Terminal, backend::TestBackend, buffer::Buffer};
use tempfile::tempdir;
use termina::event::{KeyCode, KeyEvent, Modifiers, MouseButton, MouseEvent, MouseEventKind};

use super::super::{
    ClipboardReader, handle_clipboard_paste_with,
    state::{
        Chat, KeyAction, Status,
        attachments::{MAX_PENDING_IMAGES, image_placeholder, parse_inline_submission},
    },
    theme, view,
};
use jarvix_runtime::{
    agents::{AgentsDirs, AgentsTracker},
    checkpoint::CheckpointManager,
    config::ConfigPaths,
    models::ModelManager,
    session_store::SessionStore,
    skills::{SkillsDirs, SkillsTracker},
    view_image::encode_rgba_image,
};

struct RecordingVisionAdapter {
    requests: Arc<Mutex<Vec<ModelRequest>>>,
}

impl ModelAdapter for RecordingVisionAdapter {
    fn stream(&self, request: ModelRequest) -> ModelStream<'_> {
        self.requests.lock().unwrap().push(request);
        let msg = AssistantMessage {
            content: vec![AssistantContent::Text(TextContent {
                text: "saw image".into(),
            })],
        };
        Box::pin(futures_util::stream::iter([
            Ok(ModelEvent::TextDelta("saw image".into())),
            Ok(ModelEvent::Completed(msg)),
        ]))
    }
}

fn write_png(path: &Path, width: u32, height: u32) {
    let img = RgbImage::from_pixel(width, height, Rgb([40, 120, 200]));
    DynamicImage::ImageRgb8(img)
        .save_with_format(path, ImageFormat::Png)
        .unwrap();
}

fn draw_screen(terminal: &mut Terminal<TestBackend>, chat: &mut Chat) -> (Buffer, String) {
    terminal
        .draw(|frame| view::render(frame, chat, Duration::ZERO))
        .unwrap();
    let buf = terminal.backend().buffer().clone();
    let text = (buf.area.top()..buf.area.bottom())
        .map(|y| {
            (buf.area.left()..buf.area.right())
                .map(|x| buf[(x, y)].symbol())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n");
    (buf, text)
}

pub(super) fn sample_image(tag: &str, w: u32, h: u32) -> ImageContent {
    ImageContent {
        media_type: "image/png".into(),
        data: tag.into(),
        width: Some(w),
        height: Some(h),
    }
}

fn mouse(kind: MouseEventKind, col: u16, row: u16) -> MouseEvent {
    MouseEvent {
        kind,
        column: col,
        row,
        modifiers: Modifiers::NONE,
    }
}

fn row_text(buf: &Buffer, y: u16) -> String {
    (buf.area.left()..buf.area.right())
        .map(|x| buf[(x, y)].symbol())
        .collect()
}

#[test]
fn terminal_and_clipboard_text_preserve_literal_paths() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("crates")).unwrap();
    fs::create_dir(root.join("scripts")).unwrap();
    fs::write(root.join("my shot.png"), "").unwrap();
    fs::write(root.join("note.txt"), "").unwrap();
    let mut chat = Chat::new("vision".into());
    chat.set_cwd(root.to_owned());
    let image = root.join("my shot.png").display().to_string();
    let uri = format!("file://{}", image.replace('\\', "/").replace(' ', "%20"));
    for text in [
        "crates",
        "scripts",
        ".",
        "..",
        "note.txt",
        &image,
        &uri,
        "  my shot.png  ",
        "\"my shot.png\"",
        "my\\ shot.png",
        "'my shot.png' note.txt",
        "note.txt\nmy shot.png",
    ] {
        chat.view.clear_input();
        chat.view.paste(text);
        assert_eq!(chat.view.input.lines().join("\n"), text);
        chat.view.clear_input();
        let mut clipboard = MockClipboard {
            files: Ok(Vec::new()),
            image: Err("none".into()),
            text: Ok(text.into()),
        };
        handle_clipboard_paste_with(&mut clipboard, &mut chat, root, true);
        assert_eq!(chat.view.input.lines().join("\n"), text);
        assert!(chat.view.attachments.is_empty());
    }
}

#[test]
fn inline_placeholders_handle_spacing_atomic_cursor_delete_reconcile_and_shortcuts() {
    let core = Core::new(RecordingVisionAdapter {
        requests: Arc::new(Mutex::new(Vec::new())),
    });
    let mut chat = Chat::new("vision".into());
    chat.view
        .attach_image_content(sample_image("shot", 10, 10))
        .unwrap();
    assert_eq!(chat.view.attachments[0].id, 1);
    assert_eq!(chat.view.input.lines(), &["[Image #1] "]);

    let loaded_cb = encode_rgba_image(16, 8, vec![200; 4 * 16 * 8]).unwrap();
    chat.view.attach_image_content(loaded_cb.content).unwrap();
    assert_eq!(chat.view.attachments.len(), 2);
    assert_eq!(chat.view.input.lines(), &["[Image #1] [Image #2] "]);

    let mut terminal = Terminal::new(TestBackend::new(80, 16)).unwrap();
    let (_, landing_screen) = draw_screen(&mut terminal, &mut chat);
    assert!(
        landing_screen.contains("[Image #1] [Image #2]"),
        "landing:\n{landing_screen}"
    );

    chat.handle_key(KeyCode::Backspace.into(), &core);
    assert_eq!(chat.view.input.lines(), &["[Image #1] [Image #2]"]);
    assert_eq!(chat.view.attachments.len(), 2);

    let col_after_img2 = chat.view.input.cursor().1;
    chat.handle_key(KeyCode::Left.into(), &core);
    assert_eq!(
        chat.view.input.cursor().1,
        col_after_img2 - image_placeholder(2).chars().count()
    );
    chat.handle_key(KeyCode::Right.into(), &core);
    assert_eq!(chat.view.input.cursor().1, col_after_img2);

    chat.handle_key(KeyCode::Backspace.into(), &core);
    assert_eq!(chat.view.input.lines(), &["[Image #1] "]);
    assert_eq!(chat.view.attachments.len(), 1);
    assert_eq!(chat.view.attachments[0].id, 1);

    chat.handle_key(KeyCode::Home.into(), &core);
    assert_eq!(chat.view.input.cursor(), (0, 0));
    chat.handle_key(KeyCode::Delete.into(), &core);
    assert_eq!(chat.view.input.lines(), &[" "]);
    assert!(chat.view.attachments.is_empty());

    chat.handle_key(KeyCode::End.into(), &core);
    chat.handle_key(KeyCode::Backspace.into(), &core);
    chat.view.paste("look end");
    chat.handle_key(KeyCode::Home.into(), &core);
    for _ in 0..4 {
        chat.handle_key(KeyCode::Right.into(), &core);
    }
    chat.view
        .attach_image_content(sample_image("A", 10, 10))
        .unwrap();
    assert_eq!(chat.view.attachments[0].id, 1);
    assert_eq!(chat.view.input.lines(), &["look [Image #1] end"]);

    chat.handle_key(KeyCode::Home.into(), &core);
    for _ in 0..5 {
        chat.handle_key(KeyCode::Right.into(), &core);
    }
    chat.view
        .attach_image_content(sample_image("B", 10, 10))
        .unwrap();
    assert_eq!(chat.view.input.lines(), &["look [Image #2] [Image #1] end"]);

    assert!(matches!(
        chat.handle_key(KeyEvent::new(KeyCode::Char('v'), Modifiers::ALT), &core),
        KeyAction::PasteClipboard {
            allow_text_fallback: false
        }
    ));
    assert!(matches!(
        chat.handle_key(KeyEvent::new(KeyCode::Char('v'), Modifiers::CONTROL), &core),
        KeyAction::PasteClipboard {
            allow_text_fallback: true
        }
    ));

    chat.view.show_no_clipboard_image();
    let (_, status_screen) = draw_screen(&mut terminal, &mut chat);
    assert!(status_screen.contains("No image in clipboard"));

    chat.view.clear_input();
    for i in 1..=MAX_PENDING_IMAGES {
        chat.view
            .attach_image_content(sample_image(&format!("img{i}"), 10, 10))
            .unwrap();
    }
    assert!(
        chat.view
            .attach_image_content(sample_image("overflow", 10, 10))
            .is_err()
    );
    chat.view.paste("ui.png");
    assert_eq!(chat.view.attachments.len(), MAX_PENDING_IMAGES);
    assert!(chat.view.input.lines()[0].ends_with(" ui.png"));
}

struct MockClipboard {
    files: Result<Vec<PathBuf>, String>,
    image: Result<(u32, u32, Vec<u8>), String>,
    text: Result<String, String>,
}

impl ClipboardReader for MockClipboard {
    fn file_list(&mut self) -> Result<Vec<PathBuf>, String> {
        self.files.clone()
    }

    fn image(&mut self) -> Result<(u32, u32, Vec<u8>), String> {
        self.image.clone()
    }

    fn text(&mut self) -> Result<String, String> {
        std::mem::replace(&mut self.text, Err("already read".into()))
    }
}

#[test]
fn clipboard_paste_prioritizes_files_then_bitmap_then_optional_text_fallback() {
    let dir = tempdir().unwrap();
    let pic = dir.path().join("pic.png");
    let txt = dir.path().join("note.txt");
    write_png(&pic, 14, 10);
    fs::write(&txt, "hi").unwrap();

    let mut chat = Chat::new("vision".into());
    chat.set_cwd(dir.path().to_path_buf());

    let mut files_and_img = MockClipboard {
        files: Ok(vec![txt.clone(), pic.clone()]),
        image: Ok((4, 4, vec![255; 64])),
        text: Ok("fallback".into()),
    };
    handle_clipboard_paste_with(&mut files_and_img, &mut chat, dir.path(), true);
    assert!(chat.view.attachments.is_empty());
    assert_eq!(chat.view.input.lines(), &["@note.txt @pic.png "]);

    let mut only_non_image_file_and_bitmap = MockClipboard {
        files: Ok(vec![txt]),
        image: Ok((8, 6, vec![128; 4 * 8 * 6])),
        text: Ok("ignored".into()),
    };
    handle_clipboard_paste_with(
        &mut only_non_image_file_and_bitmap,
        &mut chat,
        dir.path(),
        true,
    );
    assert!(chat.view.attachments.is_empty());
    assert_eq!(chat.view.input.lines(), &["@note.txt @pic.png @note.txt "]);

    let mut bitmap = MockClipboard {
        files: Ok(vec![]),
        image: Ok((8, 6, vec![128; 4 * 8 * 6])),
        text: Ok("pic.png".into()),
    };
    handle_clipboard_paste_with(&mut bitmap, &mut chat, dir.path(), true);
    assert_eq!(bitmap.text.as_deref(), Ok("pic.png"));
    assert_eq!(chat.view.attachments.len(), 1);
    assert_eq!(
        chat.view.input.lines(),
        &["@note.txt @pic.png @note.txt [Image #1] "]
    );
    handle_clipboard_paste_with(&mut bitmap, &mut chat, dir.path(), false);
    assert_eq!(chat.view.attachments.len(), 2);
    assert_eq!(chat.view.attachments[1].id, 2);

    let mut bad_bitmap = MockClipboard {
        files: Err("none".into()),
        image: Ok((0, 0, Vec::new())),
        text: Ok("ignored".into()),
    };
    handle_clipboard_paste_with(&mut bad_bitmap, &mut chat, dir.path(), true);
    assert!(chat.view.submit_error.is_some());
    chat.view.submit_error = None;

    let mut text_only = MockClipboard {
        files: Err("none".into()),
        image: Err("none".into()),
        text: Ok("note.txt".into()),
    };
    handle_clipboard_paste_with(&mut text_only, &mut chat, dir.path(), false);
    assert_eq!(chat.view.status(), Some(Status::NoClipboardImage));
    assert_eq!(text_only.text.as_deref(), Ok("note.txt"));

    handle_clipboard_paste_with(&mut text_only, &mut chat, dir.path(), true);
    assert_eq!(
        chat.view.input.lines(),
        &["@note.txt @pic.png @note.txt [Image #1] [Image #2] note.txt"]
    );

    let mut empty_cb = MockClipboard {
        files: Err("none".into()),
        image: Err("none".into()),
        text: Ok(String::new()),
    };
    handle_clipboard_paste_with(&mut empty_cb, &mut chat, dir.path(), true);
    assert_eq!(chat.view.status(), Some(Status::NoClipboardImage));
}

#[tokio::test]
async fn interleaved_submission_renumbering_transcript_styling_selection_and_resume() {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let ws = tempdir().unwrap();
    let home = tempdir().unwrap();
    let store = SessionStore::new(home.path().join("sessions"), home.path().join("archive"));
    let session = Arc::new(store.create(
        &store.registry().resolve(ws.path()).unwrap().project.id,
        "vision-model",
    ));
    let core = Core::new(RecordingVisionAdapter {
        requests: Arc::clone(&requests),
    })
    .with_session(Arc::clone(&session));
    let mut events = core.subscribe();
    let mut runtime = jarvix_runtime::RuntimeState::new(
        store,
        ws.path().to_path_buf(),
        session,
        AgentsTracker::new(
            ws.path().to_path_buf(),
            AgentsDirs {
                jarvix_home: None,
                agents_home: None,
            },
        ),
        SkillsTracker::new(
            ws.path().to_path_buf(),
            SkillsDirs {
                jarvix_home: None,
                agents_home: None,
            },
        ),
        ModelManager::load(
            ws.path(),
            ConfigPaths {
                jarvix_home: Some(home.path().to_path_buf()),
                models_dev_url: Some("http://127.0.0.1:1/unused".into()),
            },
        ),
        Arc::new(Mutex::new(CheckpointManager::with_roots(
            ws.path().to_path_buf(),
            home.path().join("checkpoints"),
        ))),
    );

    let mut chat = Chat::new("text-only".into());
    chat.view
        .attach_image_content(sample_image("IMG1", 640, 480))
        .unwrap();
    assert!(chat.pending_submit(KeyCode::Enter.into()).is_none());
    chat.handle_key(KeyCode::Enter.into(), &core);
    assert!(
        chat.view
            .submit_error
            .as_deref()
            .is_some_and(|e| e.contains("does not support image")),
        "err: {:?}",
        chat.view.submit_error
    );
    assert_eq!(chat.view.attachments.len(), 1);
    assert_eq!(chat.view.input.lines(), &["[Image #1] "]);

    chat.set_model_options(ModelOptions {
        supports_images: true,
        ..ModelOptions::default()
    });
    assert_eq!(
        chat.pending_submit(KeyCode::Enter.into()),
        Some(("[Image #1]".into(), None))
    );
    let (prompt, prefill) = chat.pending_submit(KeyCode::Enter.into()).unwrap();
    runtime
        .prepare_turn(&core, &prompt, prefill.as_deref())
        .unwrap();
    assert_eq!(
        runtime.session.checkpoints().last().unwrap().label,
        "[Image #1]"
    );
    assert_eq!(runtime.session.checkpoints().last().unwrap().prompt, None);

    chat.handle_key(KeyCode::Enter.into(), &core);
    assert!(chat.view.attachments.is_empty());
    loop {
        let ev = events.recv().await.unwrap();
        let kind = ev.kind.clone();
        chat.handle_turn_event(ev);
        runtime.observe_turn_event(&core, &kind);
        if matches!(kind, TurnEventKind::Exited(TurnExitReason::Completed)) {
            break;
        }
    }

    chat.view.paste("Compare");
    chat.view
        .attach_image_content(sample_image("FIRST", 100, 80))
        .unwrap();
    chat.view.paste("and");
    chat.view
        .attach_image_content(sample_image("SECOND", 200, 120))
        .unwrap();
    chat.view.paste("please");
    assert_eq!(
        chat.view.input.lines(),
        &["Compare [Image #1] and [Image #2] please"]
    );

    let (prompt2, prefill2) = chat.pending_submit(KeyCode::Enter.into()).unwrap();
    assert_eq!(prompt2, "Compare [Image #1] and [Image #2] please");
    assert_eq!(prefill2.as_deref(), Some("Compare and please"));
    runtime
        .prepare_turn(&core, &prompt2, prefill2.as_deref())
        .unwrap();
    chat.handle_key(KeyCode::Enter.into(), &core);
    loop {
        let ev = events.recv().await.unwrap();
        let kind = ev.kind.clone();
        chat.handle_turn_event(ev);
        runtime.observe_turn_event(&core, &kind);
        if matches!(kind, TurnEventKind::Exited(TurnExitReason::Completed)) {
            break;
        }
    }

    let sent = requests.lock().unwrap();
    let second_req = &sent[1];
    let last_user = second_req
        .messages
        .iter()
        .rev()
        .find_map(|m| match m {
            Message::User(u) => Some(u),
            _ => None,
        })
        .unwrap();
    assert!(matches!(
        last_user.content.as_slice(),
        [
            UserContent::Text(TextContent { text: t1 }),
            UserContent::Image(i1),
            UserContent::Text(TextContent { text: t2 }),
            UserContent::Image(i2),
            UserContent::Text(TextContent { text: t3 }),
        ] if t1 == "Compare "
            && i1.data == "FIRST"
            && t2 == " and "
            && i2.data == "SECOND"
            && t3 == " please"
    ));

    let mut terminal = Terminal::new(TestBackend::new(80, 20)).unwrap();
    let (buf, screen) = draw_screen(&mut terminal, &mut chat);
    assert!(screen.contains("┃ [Image #1]"), "screen:\n{screen}");
    assert!(
        screen.contains("┃ Compare [Image #1] and [Image #2] please"),
        "screen:\n{screen}"
    );

    let compare_y = (0..20)
        .find(|&y| row_text(&buf, y).contains("Compare [Image #1]"))
        .unwrap();
    let line = row_text(&buf, compare_y);
    let col_of = |row: &str, needle: &str| row[..row.find(needle).unwrap()].chars().count() as u16;
    let compare_col = col_of(&line, "Compare");
    let img_tag_col = col_of(&line, "[Image #1]");
    assert_eq!(buf[(compare_col, compare_y)].fg, theme::INK_STRONG);
    assert_eq!(buf[(img_tag_col, compare_y)].fg, theme::INK_MUTED);

    let end_col = col_of(&line, "please") + "please".len() as u16 - 1;
    assert!(chat.view.handle_mouse(mouse(
        MouseEventKind::Down(MouseButton::Left),
        compare_col,
        compare_y
    )));
    assert!(chat.view.handle_mouse(mouse(
        MouseEventKind::Drag(MouseButton::Left),
        end_col,
        compare_y
    )));
    assert!(chat.view.handle_mouse(mouse(
        MouseEventKind::Up(MouseButton::Left),
        end_col,
        compare_y
    )));
    assert_eq!(
        chat.view
            .transcript
            .selected_text(&chat.view.exchanges, None)
            .as_deref(),
        Some("Compare [Image #1] and [Image #2] please")
    );

    let history = core.history();
    let mut resumed = Chat::from_history("vision-model".into(), &history);
    let (resumed_buf, resumed_screen) = draw_screen(&mut terminal, &mut resumed);
    assert!(
        resumed_screen.contains("┃ [Image #1]")
            && resumed_screen.contains("┃ Compare [Image #1] and [Image #2] please"),
        "resumed:\n{resumed_screen}"
    );
    let resumed_y = (0..20)
        .find(|&y| row_text(&resumed_buf, y).contains("Compare [Image #1]"))
        .unwrap();
    let resumed_img_col = col_of(&row_text(&resumed_buf, resumed_y), "[Image #1]");
    assert_eq!(
        resumed_buf[(resumed_img_col, resumed_y)].fg,
        theme::INK_MUTED
    );

    let literal_history = vec![Message::User(UserMessage::text("literal [Image #1] text"))];
    let mut literal_chat = Chat::from_history("vision-model".into(), &literal_history);
    let (lit_buf, _) = draw_screen(&mut terminal, &mut literal_chat);
    let lit_y = (0..20)
        .find(|&y| row_text(&lit_buf, y).contains("literal [Image #1]"))
        .unwrap();
    let lit_col = col_of(&row_text(&lit_buf, lit_y), "[Image #1]");
    assert_eq!(lit_buf[(lit_col, lit_y)].fg, theme::INK_STRONG);

    let renumbered = parse_inline_submission(
        "see [Image #2] now",
        &[super::super::state::attachments::PendingImage {
            id: 2,
            content: sample_image("TWO", 10, 10),
        }],
    );
    assert_eq!(renumbered.display_prompt, "see [Image #1] now");
    assert_eq!(renumbered.history_text, "see now");
    assert_eq!(renumbered.image_count, 1);

    let unmatched = parse_inline_submission(
        "no tag here",
        &[super::super::state::attachments::PendingImage {
            id: 1,
            content: sample_image("ONE", 10, 10),
        }],
    );
    assert_eq!(unmatched.image_count, 0);
    assert!(unmatched.content.is_empty());

    let mut tiny = Terminal::new(TestBackend::new(10, 8)).unwrap();
    draw_screen(&mut tiny, &mut resumed);
}
