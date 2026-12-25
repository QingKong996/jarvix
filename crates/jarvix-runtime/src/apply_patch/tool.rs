// Derived from OpenAI Codex (`codex-rs/core/src/tools/handlers/apply_patch_spec.rs`)
// Source: https://github.com/openai/codex/blob/9417cf969682330ea5fcccbdf39818bc4b213167/codex-rs/core/src/tools/handlers/apply_patch_spec.rs
// Copyright 2025 OpenAI. Licensed under the Apache License, Version 2.0.
// Adapted for Jarvix: implements `jarvix_core::Tool` over the local `apply_patch` engine.

use std::{fmt::Write as _, path::PathBuf};

use futures_util::future::BoxFuture;
use jarvix_core::{Tool, ToolContext, ToolDefinition, ToolExecution};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    AffectedPaths, ApplyPatchError, apply_patch,
    parser::{
        ADD_FILE_MARKER, BEGIN_PATCH_MARKER, DELETE_FILE_MARKER, END_PATCH_MARKER, EOF_MARKER,
        Hunk, MOVE_TO_MARKER, UPDATE_FILE_MARKER, parse_patch,
    },
};

pub const APPLY_PATCH_TOOL: &str = "apply_patch";

// Verbatim tool instructions from OpenAI Codex (`apply_patch_spec.rs` @ 9417cf969682330ea5fcccbdf39818bc4b213167).
const APPLY_PATCH_JSON_TOOL_DESCRIPTION: &str = r#"Use the `apply_patch` tool to edit files.
Your patch language is a stripped‑down, file‑oriented diff format designed to be easy to parse and safe to apply. You can think of it as a high‑level envelope:

*** Begin Patch
[ one or more file sections ]
*** End Patch

Within that envelope, you get a sequence of file operations.
You MUST include a header to specify the action you are taking.
Each operation starts with one of three headers:

*** Add File: <path> - create a new file. Every following line is a + line (the initial contents).
*** Delete File: <path> - remove an existing file. Nothing follows.
*** Update File: <path> - patch an existing file in place (optionally with a rename).

May be immediately followed by *** Move to: <new path> if you want to rename the file.
Then one or more “hunks”, each introduced by @@ (optionally followed by a hunk header).
Within a hunk each line starts with:

For instructions on [context_before] and [context_after]:
- By default, show 3 lines of code immediately above and 3 lines immediately below each change. If a change is within 3 lines of a previous change, do NOT duplicate the first change’s [context_after] lines in the second change’s [context_before] lines.
- If 3 lines of context is insufficient to uniquely identify the snippet of code within the file, use the @@ operator to indicate the class or function to which the snippet belongs. For instance, we might have:
@@ class BaseClass
[3 lines of pre-context]
- [old_code]
+ [new_code]
[3 lines of post-context]

- If a code block is repeated so many times in a class or function such that even a single `@@` statement and 3 lines of context cannot uniquely identify the snippet of code, you can use multiple `@@` statements to jump to the right context. For instance:

@@ class BaseClass
@@ 	 def method():
[3 lines of pre-context]
- [old_code]
+ [new_code]
[3 lines of post-context]

The full grammar definition is below:
Patch := Begin { FileOp } End
Begin := "*** Begin Patch" NEWLINE
End := "*** End Patch" NEWLINE
FileOp := AddFile | DeleteFile | UpdateFile
AddFile := "*** Add File: " path NEWLINE { "+" line NEWLINE }
DeleteFile := "*** Delete File: " path NEWLINE
UpdateFile := "*** Update File: " path NEWLINE [ MoveTo ] { Hunk }
MoveTo := "*** Move to: " newPath NEWLINE
Hunk := "@@" [ header ] NEWLINE { HunkLine } [ "*** End of File" NEWLINE ]
HunkLine := (" " | "-" | "+") text NEWLINE

A full patch can combine several operations:

*** Begin Patch
*** Add File: hello.txt
+Hello world
*** Update File: src/app.py
*** Move to: src/main.py
@@ def greet():
-print("Hi")
+print("Hello, world!")
*** Delete File: obsolete.txt
*** End Patch

It is important to remember:

- You must include a header with your intended action (Add/Delete/Update)
- You must prefix new lines with `+` even when creating a new file
- File references can only be relative, NEVER ABSOLUTE.
"#;

#[derive(Deserialize)]
struct ApplyPatchToolArgs {
    input: String,
}

pub struct ApplyPatchTool {
    roots: Vec<PathBuf>,
}

impl ApplyPatchTool {
    pub fn new(cwd: PathBuf) -> Self {
        Self::for_roots(vec![crate::project::clean_path(&cwd)])
    }
    pub(crate) fn for_roots(roots: Vec<PathBuf>) -> Self {
        Self { roots }
    }
}

impl Tool for ApplyPatchTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: APPLY_PATCH_TOOL.into(),
            description: APPLY_PATCH_JSON_TOOL_DESCRIPTION.into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "input": {
                        "type": "string",
                        "description": "The entire contents of the apply_patch command"
                    }
                },
                "required": ["input"],
                "additionalProperties": false
            }),
        }
    }

    fn execute<'a>(
        &'a self,
        arguments: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, ToolExecution> {
        Box::pin(async move {
            let args: ApplyPatchToolArgs = match serde_json::from_value(arguments) {
                Ok(args) => args,
                Err(error) => {
                    let message = format!("error: {error}");
                    context.emit_output(format!("{message}\n"));
                    return ToolExecution {
                        output: message,
                        summary: "invalid arguments".into(),
                        is_error: true,
                        images: Vec::new(),
                    };
                }
            };

            if context.cancellation().is_cancelled() {
                return ToolExecution {
                    output: "error: patch cancelled".into(),
                    summary: "cancelled".into(),
                    is_error: true,
                    images: Vec::new(),
                };
            }

            for path in patch_target_paths(&args.input) {
                if let Err(output) = crate::project::resolve_path(&self.roots, &path) {
                    return ToolExecution {
                        output,
                        summary: "invalid patch path".into(),
                        is_error: true,
                        images: vec![],
                    };
                }
            }
            let cwd = self.roots[0].clone();
            let input = args.input;
            let outcome = tokio::task::spawn_blocking(move || {
                let mut stdout = Vec::new();
                let mut stderr = Vec::new();
                let result = apply_patch(&input, &cwd, &mut stdout, &mut stderr);
                (result, stdout, stderr)
            })
            .await;

            match outcome {
                Ok((Ok(affected), stdout, _)) => {
                    let display = format_affected_lines(&affected);
                    context.emit_output(display);
                    let count = affected.len();
                    let summary = if count == 1 {
                        "1 file".into()
                    } else {
                        format!("{count} files")
                    };
                    ToolExecution {
                        output: String::from_utf8_lossy(&stdout).into_owned(),
                        summary,
                        is_error: false,
                        images: Vec::new(),
                    }
                }
                Ok((Err(error), _, stderr)) => {
                    let stderr_text = String::from_utf8_lossy(&stderr);
                    let message = if stderr_text.trim().is_empty() {
                        error.to_string()
                    } else {
                        stderr_text.trim_end().to_owned()
                    };
                    context.emit_output(format!("{message}\n"));
                    let summary = match error {
                        ApplyPatchError::ParseError(_) => "invalid patch",
                        _ => "patch failed",
                    };
                    ToolExecution {
                        output: message,
                        summary: summary.into(),
                        is_error: true,
                        images: Vec::new(),
                    }
                }
                Err(error) => {
                    let message = format!("error: patch task failed: {error}");
                    context.emit_output(format!("{message}\n"));
                    ToolExecution {
                        output: message,
                        summary: "patch failed".into(),
                        is_error: true,
                        images: Vec::new(),
                    }
                }
            }
        })
    }
}

pub fn preview_patch_diff(patch: &str) -> String {
    if parse_patch(patch).is_err() {
        return String::new();
    }
    let mut out = Vec::new();
    let mut in_patch = false;
    for line in patch.lines() {
        let trimmed = line.trim();
        if !in_patch {
            if trimmed == BEGIN_PATCH_MARKER {
                in_patch = true;
            }
            continue;
        }
        if trimmed == END_PATCH_MARKER {
            break;
        }
        if trimmed == EOF_MARKER {
            continue;
        }
        if let Some(path) = trimmed.strip_prefix(ADD_FILE_MARKER) {
            out.push(format!("A {path}"));
        } else if let Some(path) = trimmed.strip_prefix(DELETE_FILE_MARKER) {
            out.push(format!("D {path}"));
        } else if let Some(path) = trimmed.strip_prefix(UPDATE_FILE_MARKER) {
            out.push(format!("M {path}"));
        } else if let Some(dest) = trimmed.strip_prefix(MOVE_TO_MARKER) {
            if let Some(last) = out.last_mut() {
                last.push_str(" -> ");
                last.push_str(dest);
            }
        } else {
            out.push(line.to_owned());
        }
    }
    out.join("\n")
}

pub fn patch_target_paths(patch: &str) -> Vec<PathBuf> {
    let Ok(parsed) = parse_patch(patch) else {
        return Vec::new();
    };
    let mut paths = Vec::new();
    for hunk in parsed.hunks {
        match hunk {
            Hunk::AddFile { path, .. } | Hunk::DeleteFile { path } => paths.push(path),
            Hunk::UpdateFile {
                path, move_path, ..
            } => {
                paths.push(path);
                if let Some(dest) = move_path {
                    paths.push(dest);
                }
            }
        }
    }
    paths
}

fn format_affected_lines(affected: &AffectedPaths) -> String {
    let mut out = String::new();
    for path in &affected.added {
        let _ = writeln!(out, "A {}", path.display());
    }
    for path in &affected.modified {
        let _ = writeln!(out, "M {}", path.display());
    }
    for path in &affected.deleted {
        let _ = writeln!(out, "D {}", path.display());
    }
    out
}
