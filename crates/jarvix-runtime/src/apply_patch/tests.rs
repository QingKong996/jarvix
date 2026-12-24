// Test cases adapted from OpenAI Codex (`codex-rs/apply-patch`)
// Source: https://github.com/openai/codex/tree/3ce49efb2151da65cd03d45b6ba46441b7edcfcd/codex-rs/apply-patch
// Copyright 2025 OpenAI. Licensed under the Apache License, Version 2.0.

use std::{
    fs,
    path::PathBuf,
    sync::{Arc, Mutex},
};

use futures_util::stream;
use jarvix_core::{
    AssistantContent, AssistantMessage, Core, Message, ModelAdapter, ModelEvent, ModelRequest,
    ModelStream, TextContent, Tool, ToolCallContent, ToolResultMessage, TurnEventKind,
    TurnExitReason, TurnRequest,
};
use serde_json::json;
use tempfile::tempdir;

use super::{
    APPLY_PATCH_TOOL, ApplyPatchArgs, ApplyPatchTool, apply_patch,
    parser::{Hunk, ParseError, ParseMode, UpdateFileChunk, parse_patch, parse_patch_text},
    preview_patch_diff,
    seek_sequence::seek_sequence,
    streaming_parser::StreamingPatchParser,
};

fn wrap_patch(body: &str) -> String {
    format!("*** Begin Patch\n{body}\n*** End Patch")
}

fn to_vec(strings: &[&str]) -> Vec<String> {
    strings.iter().map(ToString::to_string).collect()
}

#[test]
fn seek_sequence_handles_exact_whitespace_and_length_bounds() {
    assert_eq!(
        seek_sequence(
            &to_vec(&["foo", "bar", "baz"]),
            &to_vec(&["bar", "baz"]),
            0,
            false
        ),
        Some(1)
    );
    assert_eq!(
        seek_sequence(
            &to_vec(&["foo   ", "bar\t\t"]),
            &to_vec(&["foo", "bar"]),
            0,
            false
        ),
        Some(0)
    );
    assert_eq!(
        seek_sequence(
            &to_vec(&["    foo   ", "   bar\t"]),
            &to_vec(&["foo", "bar"]),
            0,
            false
        ),
        Some(0)
    );
    assert_eq!(
        seek_sequence(
            &to_vec(&["just one line"]),
            &to_vec(&["too", "many", "lines"]),
            0,
            false
        ),
        None
    );
}

#[test]
fn parse_patch_strict_and_lenient_modes() {
    assert_eq!(
        parse_patch_text("bad", ParseMode::Strict),
        Err(ParseError::InvalidPatchError(
            "The first line of the patch must be '*** Begin Patch'".to_string()
        ))
    );
    assert_eq!(
        parse_patch_text("*** Begin Patch\nbad", ParseMode::Strict),
        Err(ParseError::InvalidPatchError(
            "The last line of the patch must be '*** End Patch'".to_string()
        ))
    );
    assert_eq!(
        parse_patch_text(
            "*** Begin Patch\n*** Update File: test.py\n*** End Patch",
            ParseMode::Strict
        ),
        Err(ParseError::InvalidHunkError {
            message: "Update file hunk for path 'test.py' is empty".to_string(),
            line_number: 2,
        })
    );

    let patch_text = "*** Begin Patch\n*** Update File: file2.py\n import foo\n+bar\n*** End Patch";
    let expected = ApplyPatchArgs {
        hunks: vec![Hunk::UpdateFile {
            path: PathBuf::from("file2.py"),
            move_path: None,
            chunks: vec![UpdateFileChunk {
                change_context: None,
                old_lines: vec!["import foo".to_string()],
                new_lines: vec!["import foo".to_string(), "bar".to_string()],
                context_line_indices: vec![(0, 0)],
                is_end_of_file: false,
            }],
        }],
    };
    assert_eq!(
        parse_patch_text(patch_text, ParseMode::Strict).as_ref(),
        Ok(&expected)
    );

    for heredoc in [
        format!("<<EOF\n{patch_text}\nEOF\n"),
        format!("<<'EOF'\n{patch_text}\nEOF\n"),
        format!("<<\"EOF\"\n{patch_text}\nEOF\n"),
    ] {
        assert!(parse_patch_text(&heredoc, ParseMode::Strict).is_err());
        assert_eq!(
            parse_patch_text(&heredoc, ParseMode::Lenient).as_ref(),
            Ok(&expected)
        );
    }
}

#[test]
fn streaming_parser_handles_indented_markers_empty_lines_and_crlf() {
    let mut parser = StreamingPatchParser::default();
    let patch = "*** Begin Patch\r\n*** Update File: a.txt\r\n@@\r\n-old a\r\n+new a\r\n *** Update File: b.txt\r\n\r\n*** End Patch\r\n";
    for ch in patch.chars() {
        parser.push_delta(&ch.to_string()).unwrap();
    }
    let hunks = parser.finish().unwrap();
    assert_eq!(
        hunks,
        vec![Hunk::UpdateFile {
            path: PathBuf::from("a.txt"),
            move_path: None,
            chunks: vec![UpdateFileChunk {
                change_context: None,
                old_lines: vec![
                    "old a".to_string(),
                    "*** Update File: b.txt".to_string(),
                    String::new(),
                ],
                new_lines: vec![
                    "new a".to_string(),
                    "*** Update File: b.txt".to_string(),
                    String::new(),
                ],
                context_line_indices: vec![(1, 1), (2, 2)],
                is_end_of_file: false,
            }],
        }]
    );
}

#[test]
fn apply_patch_supports_add_update_move_delete_and_relative_or_absolute_paths() {
    let dir = tempdir().unwrap();
    let modify_path = dir.path().join("modify.txt");
    let delete_path = dir.path().join("delete.txt");
    let move_src = dir.path().join("old/name.txt");
    let abs_add = dir.path().join("abs-added.txt");
    fs::create_dir_all(move_src.parent().unwrap()).unwrap();
    fs::write(&modify_path, "line1\nline2\n").unwrap();
    fs::write(&delete_path, "obsolete\n").unwrap();
    fs::write(&move_src, "old content\n").unwrap();

    let patch = wrap_patch(&format!(
        "*** Add File: nested/new.txt\n+created\n*** Add File: {}\n+abs\n*** Delete File: delete.txt\n*** Update File: modify.txt\n@@\n-line2\n+changed\n*** Update File: old/name.txt\n*** Move to: renamed/dir/name.txt\n@@\n-old content\n+new content",
        abs_add.display()
    ));

    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    apply_patch(&patch, dir.path(), &mut stdout, &mut stderr).unwrap();

    assert_eq!(String::from_utf8(stderr).unwrap(), "");
    assert_eq!(
        String::from_utf8(stdout).unwrap(),
        format!(
            "Success. Updated the following files:\nA nested/new.txt\nA {}\nM modify.txt\nM renamed/dir/name.txt\nD delete.txt\n",
            abs_add.display()
        )
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("nested/new.txt")).unwrap(),
        "created\n"
    );
    assert_eq!(fs::read_to_string(&abs_add).unwrap(), "abs\n");
    assert_eq!(
        fs::read_to_string(&modify_path).unwrap(),
        "line1\nchanged\n"
    );
    assert!(!delete_path.exists());
    assert!(!move_src.exists());
    assert_eq!(
        fs::read_to_string(dir.path().join("renamed/dir/name.txt")).unwrap(),
        "new content\n"
    );
}

#[test]
fn apply_patch_preserves_crlf_cr_and_mixed_line_endings() {
    let dir = tempdir().unwrap();

    for (name, original, patch, expected) in [
        (
            "crlf.txt",
            b"one\r\ntwo\r\nthree\r\n".as_slice(),
            "*** Begin Patch\n*** Update File: crlf.txt\n@@\n-one\n+uno\n@@\n two\n+\n+between\n three\n*** End Patch",
            b"uno\r\ntwo\r\n\r\nbetween\r\nthree\r\n".as_slice(),
        ),
        (
            "cr.txt",
            b"one\rtwo\rthree\r".as_slice(),
            "*** Begin Patch\n*** Update File: cr.txt\n@@\n-one\n+uno\n@@\n two\n+\n+between\n three\n*** End Patch",
            b"uno\rtwo\r\rbetween\rthree\r".as_slice(),
        ),
        (
            "mixed.txt",
            b"one\r\ntwo\rthree\nfour\r\n".as_slice(),
            "*** Begin Patch\n*** Update File: mixed.txt\n@@\n one\n two\n-three\n+THREE\n four\n*** End Patch",
            b"one\r\ntwo\rTHREE\r\nfour\r\n".as_slice(),
        ),
        (
            "repeated_context.txt",
            b"same\r\nsame\n".as_slice(),
            "*** Begin Patch\n*** Update File: repeated_context.txt\n@@\n-same\n same\n*** End Patch",
            b"same\n".as_slice(),
        ),
    ] {
        let target = dir.path().join(name);
        fs::write(&target, original).unwrap();
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        apply_patch(patch, dir.path(), &mut stdout, &mut stderr).unwrap();
        assert_eq!(fs::read(&target).unwrap(), expected, "failed for {name}");
    }
}

#[test]
fn apply_patch_handles_interleaved_eof_pure_addition_and_unicode_punctuation() {
    let dir = tempdir().unwrap();

    let interleaved = dir.path().join("interleaved.txt");
    fs::write(&interleaved, "a\nb\nc\nd\ne\nf\n").unwrap();
    let patch = wrap_patch(
        "*** Update File: interleaved.txt\n@@\n a\n-b\n+B\n@@\n c\n d\n-e\n+E\n@@\n f\n+g\n*** End of File",
    );
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    apply_patch(&patch, dir.path(), &mut stdout, &mut stderr).unwrap();
    assert_eq!(
        fs::read_to_string(&interleaved).unwrap(),
        "a\nB\nc\nd\nE\nf\ng\n"
    );

    let addition_then_remove = dir.path().join("order.txt");
    fs::write(&addition_then_remove, "line1\nline2\nline3\n").unwrap();
    let patch = wrap_patch(
        "*** Update File: order.txt\n@@\n+after-context\n+second-line\n@@\n line1\n-line2\n-line3\n+line2-replacement",
    );
    apply_patch(&patch, dir.path(), &mut Vec::new(), &mut Vec::new()).unwrap();
    assert_eq!(
        fs::read_to_string(&addition_then_remove).unwrap(),
        "line1\nline2-replacement\nafter-context\nsecond-line\n"
    );

    let unicode = dir.path().join("unicode.py");
    fs::write(
        &unicode,
        "import asyncio  # local import \u{2013} avoids top\u{2011}level dep\n",
    )
    .unwrap();
    let patch = wrap_patch(
        "*** Update File: unicode.py\n@@\n-import asyncio  # local import - avoids top-level dep\n+import asyncio  # HELLO",
    );
    apply_patch(&patch, dir.path(), &mut Vec::new(), &mut Vec::new()).unwrap();
    assert_eq!(
        fs::read_to_string(&unicode).unwrap(),
        "import asyncio  # HELLO\n"
    );
}

#[test]
fn verification_failure_leaves_earlier_files_untouched() {
    let dir = tempdir().unwrap();
    let keep = dir.path().join("keep.txt");
    fs::write(&keep, "user work\n").unwrap();
    fs::write(dir.path().join("edit.txt"), "current\n").unwrap();

    for (operation, expected) in [
        (
            "*** Update File: edit.txt\n@@\n-old\n+new",
            "Failed to find expected lines",
        ),
        ("*** Delete File: missing.txt", "missing.txt"),
        (
            "*** Add File: ./keep.txt\n+new",
            "multiple operations target",
        ),
    ] {
        let patch = format!(
            "*** Begin Patch\n*** Delete File: keep.txt\n*** Add File: created.txt\n+hi\n{operation}\n*** End Patch"
        );
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        apply_patch(&patch, dir.path(), &mut stdout, &mut stderr).unwrap_err();
        assert!(stdout.is_empty());
        assert!(String::from_utf8_lossy(&stderr).contains(expected));
        assert_eq!(fs::read_to_string(&keep).unwrap(), "user work\n");
        assert!(!dir.path().join("created.txt").exists());
    }
}

#[test]
fn add_and_move_can_overwrite_existing_files() {
    let dir = tempdir().unwrap();
    for name in ["added.txt", "source.txt", "destination.txt"] {
        fs::write(dir.path().join(name), "old\n").unwrap();
    }
    let patch = concat!(
        "*** Begin Patch\n",
        "*** Add File: added.txt\n+added\n",
        "*** Update File: source.txt\n*** Move to: destination.txt\n",
        "@@\n-old\n+moved\n",
        "*** End Patch",
    );
    apply_patch(patch, dir.path(), &mut Vec::new(), &mut Vec::new()).unwrap();
    assert_eq!(
        fs::read_to_string(dir.path().join("added.txt")).unwrap(),
        "added\n"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("destination.txt")).unwrap(),
        "moved\n"
    );
    assert!(!dir.path().join("source.txt").exists());
}

#[test]
fn apply_patch_rejects_empty_patch_missing_context_and_deleting_directories() {
    let dir = tempdir().unwrap();
    fs::create_dir(dir.path().join("subdir")).unwrap();
    let target = dir.path().join("modify.txt");
    fs::write(&target, "line1\nline2\n").unwrap();

    let mut stderr = Vec::new();
    assert!(
        apply_patch(
            "*** Begin Patch\n*** End Patch",
            dir.path(),
            &mut Vec::new(),
            &mut stderr
        )
        .is_err()
    );
    assert_eq!(
        String::from_utf8(stderr).unwrap(),
        "No files were modified.\n"
    );

    let mut stderr = Vec::new();
    assert!(
        apply_patch(
            "*** Begin Patch\n*** Update File: modify.txt\n@@\n-missing\n+changed\n*** End Patch",
            dir.path(),
            &mut Vec::new(),
            &mut stderr,
        )
        .is_err()
    );
    assert!(
        String::from_utf8(stderr)
            .unwrap()
            .contains("Failed to find expected lines")
    );
    assert_eq!(fs::read_to_string(&target).unwrap(), "line1\nline2\n");

    let mut stderr = Vec::new();
    assert!(
        apply_patch(
            "*** Begin Patch\n*** Delete File: subdir\n*** End Patch",
            dir.path(),
            &mut Vec::new(),
            &mut stderr,
        )
        .is_err()
    );
    assert!(
        String::from_utf8(stderr)
            .unwrap()
            .contains("Failed to delete file")
    );
    assert!(dir.path().join("subdir").is_dir());
}

#[test]
fn preview_patch_diff_formats_hunks_and_rejects_invalid_patches() {
    let patch = "<<'EOF'\n*** Begin Patch\n*** Add File: a.txt\n+hi\n*** Update File: b.txt\n*** Move to: c.txt\n@@ fn f()\n keep\n-x\n+y\n*** End of File\n*** Delete File: d.txt\n*** End Patch\nEOF";
    assert_eq!(
        preview_patch_diff(patch),
        "A a.txt\n+hi\nM b.txt -> c.txt\n@@ fn f()\n keep\n-x\n+y\nD d.txt"
    );
    assert!(preview_patch_diff("not a patch").is_empty());
    assert!(
        preview_patch_diff("*** Begin Patch\n*** Update File: empty.rs\n*** End Patch").is_empty()
    );
    assert!(parse_patch(patch).is_ok());
}

struct RecordingToolAdapter {
    calls: Vec<ToolCallContent>,
    seen: Arc<Mutex<Vec<ModelRequest>>>,
}

impl ModelAdapter for RecordingToolAdapter {
    fn stream(&self, request: ModelRequest) -> ModelStream<'_> {
        let index = {
            let mut seen = self.seen.lock().unwrap();
            let index = seen.len();
            seen.push(request);
            index
        };
        let event = if let Some(call) = self.calls.get(index) {
            ModelEvent::Completed(AssistantMessage {
                content: vec![AssistantContent::ToolCall(call.clone())],
            })
        } else {
            ModelEvent::Completed(AssistantMessage {
                content: vec![AssistantContent::Text(TextContent {
                    text: "done".into(),
                })],
            })
        };
        Box::pin(stream::iter([Ok(event)]))
    }
}

fn last_tool_result(request: &ModelRequest) -> &ToolResultMessage {
    request
        .messages
        .iter()
        .rev()
        .find_map(|msg| match msg {
            Message::ToolResult(result) => Some(result),
            _ => None,
        })
        .expect("expected a ToolResultMessage in followup request")
}

#[tokio::test]
async fn apply_patch_tool_executes_and_reports_errors_through_core() {
    let dir = tempdir().unwrap();
    let tool = ApplyPatchTool::new(dir.path().to_path_buf());
    let def = tool.definition();
    assert_eq!(def.name, APPLY_PATCH_TOOL);
    assert_eq!(def.parameters["required"], json!(["input"]));
    assert_eq!(def.parameters["additionalProperties"], json!(false));

    let seen = Arc::new(Mutex::new(Vec::new()));
    let core = Core::new(RecordingToolAdapter {
        calls: vec![
            ToolCallContent {
                call_id: "bad-args".into(),
                name: APPLY_PATCH_TOOL.into(),
                arguments: json!({}),
            },
            ToolCallContent {
                call_id: "bad-patch".into(),
                name: APPLY_PATCH_TOOL.into(),
                arguments: json!({"input": "not a patch"}),
            },
            ToolCallContent {
                call_id: "apply-ok".into(),
                name: APPLY_PATCH_TOOL.into(),
                arguments: json!({
                    "input": "*** Begin Patch\n*** Add File: hello.txt\n+hello world\n*** End Patch"
                }),
            },
            ToolCallContent {
                call_id: "update-ok".into(),
                name: APPLY_PATCH_TOOL.into(),
                arguments: json!({
                    "input": "*** Begin Patch\n*** Update File: hello.txt\n@@\n-hello world\n+hello jarvix\n*** End Patch"
                }),
            },
        ],
        seen: Arc::clone(&seen),
    })
    .with_tool(tool);
    let mut events = core.subscribe();

    let id = core
        .take_turn(TurnRequest::new("test-model", "patch files"))
        .unwrap();

    let mut finished = Vec::new();
    let mut outputs = Vec::new();
    loop {
        let event = events.recv().await.unwrap();
        if event.turn_id != id {
            continue;
        }
        match event.kind {
            TurnEventKind::ToolCallOutput { call_id, delta } => outputs.push((call_id, delta)),
            TurnEventKind::ToolCallFinished {
                call_id,
                summary,
                is_error,
            } => finished.push((call_id, summary, is_error)),
            TurnEventKind::Exited(reason) => {
                assert_eq!(reason, TurnExitReason::Completed);
                break;
            }
            _ => {}
        }
    }

    assert_eq!(
        finished,
        vec![
            ("bad-args".into(), "invalid arguments".into(), true),
            ("bad-patch".into(), "invalid patch".into(), true),
            ("apply-ok".into(), "1 file".into(), false),
            ("update-ok".into(), "1 file".into(), false),
        ]
    );
    assert!(outputs.contains(&("apply-ok".into(), "A hello.txt\n".into())));
    assert!(outputs.contains(&("update-ok".into(), "M hello.txt\n".into())));

    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 5);
    assert!(last_tool_result(&seen[1]).is_error);
    assert!(last_tool_result(&seen[2]).is_error);
    assert!(
        last_tool_result(&seen[2])
            .text_body()
            .contains("Invalid patch: The first line of the patch must be '*** Begin Patch'")
    );
    assert!(!last_tool_result(&seen[3]).is_error);
    assert_eq!(
        last_tool_result(&seen[3]).text_body(),
        "Success. Updated the following files:\nA hello.txt\n"
    );
    assert!(!last_tool_result(&seen[4]).is_error);
    assert_eq!(
        last_tool_result(&seen[4]).text_body(),
        "Success. Updated the following files:\nM hello.txt\n"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("hello.txt")).unwrap(),
        "hello jarvix\n"
    );
}

#[test]
fn streaming_parser_context_eof_errors_and_multi_file_counts() {
    let mut parser = StreamingPatchParser::default();
    let patch = concat!(
        "*** Begin Patch\n",
        "*** Update File: demo.rs\n",
        "@@ fn greet()\n",
        " line1\n",
        "-old\n",
        "+new\n",
        "*** End Patch",
    );
    let hunks = {
        parser.push_delta(patch).unwrap();
        parser.finish().unwrap()
    };
    let super::parser::Hunk::UpdateFile { chunks, .. } = &hunks[0] else {
        panic!("expected UpdateFile");
    };
    assert_eq!(chunks[0].change_context.as_deref(), Some("fn greet()"));

    for (bad, expected_substr, expected_line) in [
        (
            "*** Begin Patch\n*** Update File: a.txt\n@@\n*** End Patch",
            "does not contain any lines",
            Some(4),
        ),
        (
            "*** Begin Patch\n*** Update File: a.txt\n@@\n*** End of File\n*** End Patch\n",
            "does not contain any lines",
            Some(4),
        ),
        (
            "*** Begin Patch\n*** Update File: a.txt\n@@\n+ok\n*** End of File\nbad\n*** End Patch\n",
            "Expected update hunk to start with a @@ context marker",
            Some(6),
        ),
        (
            "*** Begin Patch\n*** Update File: a.txt\n@@\n+ok\nbad\n*** End Patch\n",
            "Expected update hunk to start with a @@ context marker",
            Some(5),
        ),
        (
            "*** Begin Patch\n*** Update File: a.txt\n@@\n@@\n+x\n*** End Patch\n",
            "Unexpected line found in update hunk",
            Some(4),
        ),
    ] {
        let mut p = StreamingPatchParser::default();
        let err = p.push_delta(bad).and_then(|_| p.finish()).unwrap_err();
        match err {
            super::parser::ParseError::InvalidHunkError {
                message,
                line_number,
            } => {
                assert!(
                    message.contains(expected_substr),
                    "expected {expected_substr:?} in {message:?}"
                );
                if let Some(expected_line) = expected_line {
                    assert_eq!(line_number, expected_line, "bad={bad:?}");
                }
            }
            other => panic!("expected InvalidHunkError for {bad:?}, got {other:?}"),
        }
    }

    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("keep.txt"),
        "fn a()\nval = 1\nfn b()\nval = 1",
    )
    .unwrap();
    fs::write(dir.path().join("drop.txt"), "bye\n").unwrap();
    let multi = concat!(
        "*** Begin Patch\n",
        "*** Add File: added.txt\n",
        "+hi\n",
        "*** Update File: keep.txt\n",
        "@@ fn b()\n",
        "-val = 1\n",
        "+val = 2\n",
        " \n",
        "*** Delete File: drop.txt\n",
        "*** End Patch\n",
    );
    let mut out = Vec::new();
    let mut err = Vec::new();
    let affected = apply_patch(multi, dir.path(), &mut out, &mut err).unwrap();
    assert_eq!(affected.len(), 3);
    assert_eq!(
        fs::read_to_string(dir.path().join("keep.txt")).unwrap(),
        "fn a()\nval = 1\nfn b()\nval = 2\n"
    );
}

#[test]
fn move_to_equivalent_path_or_case_only_rename_preserves_file() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("foo.txt"), "old\n").unwrap();

    let alias_patch =
        wrap_patch("*** Update File: foo.txt\n*** Move to: new/../foo.txt\n@@\n-old\n+updated\n");
    let mut out = Vec::new();
    let mut err = Vec::new();
    apply_patch(&alias_patch, dir.path(), &mut out, &mut err).unwrap();
    assert_eq!(
        fs::read_to_string(dir.path().join("foo.txt")).unwrap(),
        "updated\n"
    );

    let case_patch =
        wrap_patch("*** Update File: foo.txt\n*** Move to: Foo.txt\n@@\n-updated\n+renamed\n");
    apply_patch(&case_patch, dir.path(), &mut out, &mut err).unwrap();
    assert_eq!(
        fs::read_to_string(dir.path().join("Foo.txt")).unwrap(),
        "renamed\n"
    );
    let names: Vec<String> = fs::read_dir(dir.path())
        .unwrap()
        .filter(|entry| entry.as_ref().unwrap().path().is_file())
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, vec!["Foo.txt".to_string()]);
}

#[test]
fn whiteboard_preview_preserves_marker_like_context_and_requires_a_complete_heredoc() {
    use super::{apply_patch_to_text, preview_text_patch_diff};
    let body = "@@\n *** End Patch\n-before\n+after";
    for start in ["<<EOF", "<<'EOF'", "<<\"EOF\""] {
        let patch = format!("{start}\n{body}\n*** End of File\nEOF");
        assert_eq!(preview_text_patch_diff(&patch), body);
        assert_eq!(
            apply_patch_to_text("*** End Patch\nbefore\n", "board", &patch).unwrap(),
            "*** End Patch\nafter\n"
        );
        let incomplete = format!("{start}\n@@\n-before\n+after\n+still EOF");
        assert!(apply_patch_to_text("before\n", "board", &incomplete).is_err());
        assert!(preview_text_patch_diff(&incomplete).is_empty());
    }
    for header in ["*** Add File: a", "*** Delete File: a"] {
        assert!(super::normalize_text_patch("board", header).is_err());
    }
    let patch = wrap_patch(
        "*** Add File: a\n+x\n*** Update File: b\n*** Move to: c\n@@\n-y\n+z\n*** Delete File: d",
    );
    assert_eq!(preview_text_patch_diff(&patch), "+x\n@@\n-y\n+z");
    assert!(parse_patch_text(&format!("<<EOF\n{patch}\nNOTEOF"), ParseMode::Lenient).is_err());
}

#[cfg(unix)]
#[test]
fn moving_to_a_symlink_alias_does_not_replace_the_link_or_delete_its_target() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("source");
    let alias = dir.path().join("alias");
    fs::write(&file, "before\n").unwrap();
    std::os::unix::fs::symlink("source", &alias).unwrap();
    let patch = wrap_patch("*** Update File: source\n*** Move to: alias\n@@\n-before\n+after");
    apply_patch(&patch, dir.path(), &mut Vec::new(), &mut Vec::new()).unwrap();
    assert!(alias.is_symlink());
    assert_eq!(fs::read_to_string(file).unwrap(), "after\n");
}
