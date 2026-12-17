// Derived from OpenAI Codex (`codex-rs/apply-patch/src/lib.rs`)
// Source: https://github.com/openai/codex/blob/3ce49efb2151da65cd03d45b6ba46441b7edcfcd/codex-rs/apply-patch/src/lib.rs
// Copyright 2025 OpenAI. Licensed under the Apache License, Version 2.0.
// Adapted for Jarvix: operates directly on local `std::fs` paths.

mod file_update;
mod parser;
mod seek_sequence;
mod streaming_parser;
mod text_file;
mod tool;

#[cfg(test)]
mod tests;

use std::{
    collections::HashSet,
    fs, io,
    path::{Path, PathBuf},
};

use thiserror::Error;

use self::{
    file_update::{apply_chunks_to_str, derive_new_contents_from_chunks},
    parser::{
        ADD_FILE_MARKER, BEGIN_PATCH_MARKER, DELETE_FILE_MARKER, END_PATCH_MARKER, EOF_MARKER,
        Hunk, MOVE_TO_MARKER, ParseError, UPDATE_FILE_MARKER, UpdateFileChunk, parse_patch,
    },
};

pub(crate) use self::tool::{
    APPLY_PATCH_TOOL, ApplyPatchTool, patch_target_paths, preview_patch_diff,
};

#[derive(Debug, Error)]
pub(crate) enum ApplyPatchError {
    #[error(transparent)]
    ParseError(#[from] ParseError),
    #[error(transparent)]
    IoError(#[from] IoError),
    #[error("{0}")]
    ComputeReplacements(String),
    #[error("No files were modified.")]
    EmptyPatch,
}

impl From<io::Error> for ApplyPatchError {
    fn from(source: io::Error) -> Self {
        ApplyPatchError::IoError(IoError {
            context: "I/O error".to_string(),
            source,
        })
    }
}

#[derive(Debug, Error)]
#[error("{context}: {source}")]
pub(crate) struct IoError {
    context: String,
    #[source]
    source: io::Error,
}

#[derive(Debug, PartialEq)]
pub(crate) struct ApplyPatchArgs {
    pub(crate) hunks: Vec<Hunk>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct AffectedPaths {
    pub(crate) added: Vec<PathBuf>,
    pub(crate) modified: Vec<PathBuf>,
    pub(crate) deleted: Vec<PathBuf>,
}

impl AffectedPaths {
    pub(crate) fn len(&self) -> usize {
        self.added.len() + self.modified.len() + self.deleted.len()
    }
}

pub(crate) fn apply_patch_to_text(
    original: &str,
    label: &str,
    patch: &str,
) -> Result<String, ApplyPatchError> {
    let normalized = normalize_text_patch(label, patch)?;
    let parsed = parse_patch(&normalized)?;
    let [hunk] = parsed.hunks.as_slice() else {
        return Err(ApplyPatchError::ParseError(ParseError::InvalidPatchError(
            format!("{label} patch must contain exactly one update section"),
        )));
    };
    match hunk {
        Hunk::UpdateFile {
            move_path: None,
            chunks,
            ..
        } => apply_chunks_to_str(original, label, chunks),
        _ => Err(ApplyPatchError::ParseError(ParseError::InvalidPatchError(
            format!("{label} patch only supports in-place updates"),
        ))),
    }
}

pub(crate) fn preview_text_patch_diff(patch: &str) -> String {
    let normalized = match normalize_text_patch("whiteboard", patch) {
        Ok(text) => text,
        Err(_) => return String::new(),
    };
    if parse_patch(&normalized).is_err() {
        return String::new();
    }
    let mut out = Vec::new();
    let mut in_patch = false;
    for line in normalized.lines() {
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
        if trimmed == EOF_MARKER
            || trimmed.starts_with(UPDATE_FILE_MARKER)
            || trimmed.starts_with(ADD_FILE_MARKER)
            || trimmed.starts_with(DELETE_FILE_MARKER)
            || trimmed.starts_with(MOVE_TO_MARKER)
        {
            continue;
        }
        out.push(line.to_owned());
    }
    out.join("\n")
}

fn normalize_text_patch(label: &str, patch: &str) -> Result<String, ApplyPatchError> {
    let raw_lines: Vec<&str> = patch.lines().collect();
    let start = raw_lines
        .iter()
        .position(|line| !line.trim().is_empty())
        .ok_or(ApplyPatchError::EmptyPatch)?;
    let end = raw_lines
        .iter()
        .rposition(|line| !line.trim().is_empty())
        .map_or(start, |idx| idx + 1);
    let lines = &raw_lines[start..end];
    let inner = match lines {
        [first, .., last]
            if matches!(first.trim(), "<<EOF" | "<<'EOF'" | "<<\"EOF\"")
                && last.trim().ends_with("EOF")
                && lines.len() >= 3 =>
        {
            &lines[1..lines.len() - 1]
        }
        _ => lines,
    };
    let Some(first) = inner.first().map(|line| line.trim()) else {
        return Err(ApplyPatchError::EmptyPatch);
    };
    if first == BEGIN_PATCH_MARKER {
        return Ok(inner.join("\n"));
    }
    if first.starts_with(ADD_FILE_MARKER) || first.starts_with(DELETE_FILE_MARKER) {
        return Err(ApplyPatchError::ParseError(ParseError::InvalidPatchError(
            format!("{label} patch only supports in-place updates"),
        )));
    }
    let body = inner.join("\n");
    if first.starts_with(UPDATE_FILE_MARKER) {
        Ok(format!("{BEGIN_PATCH_MARKER}\n{body}\n{END_PATCH_MARKER}"))
    } else {
        Ok(format!(
            "{BEGIN_PATCH_MARKER}\n{UPDATE_FILE_MARKER}{label}\n{body}\n{END_PATCH_MARKER}"
        ))
    }
}

pub(crate) fn apply_patch(
    patch: &str,
    cwd: &Path,
    stdout: &mut impl io::Write,
    stderr: &mut impl io::Write,
) -> Result<AffectedPaths, ApplyPatchError> {
    let hunks = match parse_patch(patch) {
        Ok(source) => source.hunks,
        Err(error) => {
            match &error {
                ParseError::InvalidPatchError(message) => {
                    writeln!(stderr, "Invalid patch: {message}")?;
                }
                ParseError::InvalidHunkError {
                    message,
                    line_number,
                } => {
                    writeln!(
                        stderr,
                        "Invalid patch hunk on line {line_number}: {message}"
                    )?;
                }
            }
            return Err(ApplyPatchError::ParseError(error));
        }
    };

    apply_hunks(&hunks, cwd, stdout, stderr)
}

fn apply_hunks(
    hunks: &[Hunk],
    cwd: &Path,
    stdout: &mut impl io::Write,
    stderr: &mut impl io::Write,
) -> Result<AffectedPaths, ApplyPatchError> {
    match verify_hunks(hunks, cwd).and_then(|()| apply_hunks_to_files(hunks, cwd)) {
        Ok(affected) => {
            print_summary(&affected, stdout)?;
            Ok(affected)
        }
        Err(error) => {
            writeln!(stderr, "{error}")?;
            Err(error)
        }
    }
}

// Match Codex's verify_apply_patch_args. Recheck updates at execution time
// because an earlier move can change the contents of a later source.
fn verify_hunks(hunks: &[Hunk], cwd: &Path) -> Result<(), ApplyPatchError> {
    let mut sources = HashSet::new();
    for hunk in hunks {
        let path = hunk.resolve_path(cwd);
        if !sources.insert(path.clone()) {
            return Err(ParseError::InvalidPatchError(format!(
                "multiple operations target {}",
                path.display()
            ))
            .into());
        }
        match hunk {
            Hunk::AddFile { .. } => {}
            Hunk::DeleteFile { .. } => {
                fs::read_to_string(&path).map_err(|source| IoError {
                    context: format!("Failed to delete file {}: failed to read", path.display()),
                    source,
                })?;
            }
            Hunk::UpdateFile { chunks, .. } => {
                derive_new_contents_from_chunks(&path, chunks)?;
            }
        }
    }
    Ok(())
}

fn apply_hunks_to_files(hunks: &[Hunk], cwd: &Path) -> Result<AffectedPaths, ApplyPatchError> {
    if hunks.is_empty() {
        return Err(ApplyPatchError::EmptyPatch);
    }

    let mut added = Vec::new();
    let mut modified = Vec::new();
    let mut deleted = Vec::new();

    for hunk in hunks {
        let affected_path = hunk.path().to_path_buf();
        let path = hunk.resolve_path(cwd);
        match hunk {
            Hunk::AddFile { contents, .. } => {
                write_file_with_parent_dirs(&path, contents.as_bytes())?;
                added.push(affected_path);
            }
            Hunk::DeleteFile { .. } => {
                if fs::metadata(&path).is_ok_and(|meta| meta.is_dir()) {
                    return Err(ApplyPatchError::IoError(IoError {
                        context: format!("Failed to delete file {}", path.display()),
                        source: io::Error::new(io::ErrorKind::InvalidInput, "path is a directory"),
                    }));
                }
                fs::remove_file(&path).map_err(|source| {
                    ApplyPatchError::IoError(IoError {
                        context: format!("Failed to delete file {}", path.display()),
                        source,
                    })
                })?;
                deleted.push(affected_path);
            }
            Hunk::UpdateFile {
                move_path, chunks, ..
            } => {
                let new_contents = derive_new_contents_from_chunks(&path, chunks)?;
                if let Some(dest) = move_path {
                    let dest_path = cwd.join(dest);
                    write_file_with_parent_dirs(&dest_path, new_contents.as_bytes())?;
                    // Creating the destination directories can make a path through `..` resolve to the source.
                    let source_path = fs::canonicalize(&path)?;
                    if source_path != fs::canonicalize(&dest_path)? {
                        fs::remove_file(&path).map_err(|source| {
                            ApplyPatchError::IoError(IoError {
                                context: format!("Failed to remove original {}", path.display()),
                                source,
                            })
                        })?;
                    } else if source_path.file_name() != dest_path.file_name()
                        && !fs::symlink_metadata(&path)?.is_symlink()
                        && !fs::symlink_metadata(&dest_path)?.is_symlink()
                    {
                        fs::rename(&path, &dest_path).map_err(|source| IoError {
                            context: format!(
                                "Failed to rename {} to {}",
                                path.display(),
                                dest_path.display()
                            ),
                            source,
                        })?;
                    }
                    modified.push(affected_path);
                } else {
                    fs::write(&path, new_contents.as_bytes()).map_err(|source| {
                        ApplyPatchError::IoError(IoError {
                            context: format!("Failed to write file {}", path.display()),
                            source,
                        })
                    })?;
                    modified.push(affected_path);
                }
            }
        }
    }

    Ok(AffectedPaths {
        added,
        modified,
        deleted,
    })
}

fn write_file_with_parent_dirs(path: &Path, contents: &[u8]) -> Result<(), ApplyPatchError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|source| {
            ApplyPatchError::IoError(IoError {
                context: format!("Failed to create parent directories for {}", path.display()),
                source,
            })
        })?;
    }
    fs::write(path, contents).map_err(|source| {
        ApplyPatchError::IoError(IoError {
            context: format!("Failed to write file {}", path.display()),
            source,
        })
    })
}

fn print_summary(affected: &AffectedPaths, out: &mut impl io::Write) -> io::Result<()> {
    writeln!(out, "Success. Updated the following files:")?;
    for path in &affected.added {
        writeln!(out, "A {}", path.display())?;
    }
    for path in &affected.modified {
        writeln!(out, "M {}", path.display())?;
    }
    for path in &affected.deleted {
        writeln!(out, "D {}", path.display())?;
    }
    Ok(())
}
