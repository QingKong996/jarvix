use std::path::{Path, PathBuf};

use jarvix_core::{ImageContent, TextContent, UserContent, UserMessage};
use ratatui_textarea::CursorMove;

use super::ViewState;
use crate::view_image::{has_image_extension, load_image_from_path};

pub(crate) const MAX_PENDING_IMAGES: usize = 10;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PendingImage {
    pub(crate) id: usize,
    pub(crate) content: ImageContent,
}

pub(crate) fn image_placeholder(id: usize) -> String {
    format!("[Image #{id}]")
}

pub(crate) struct PreparedSubmission {
    pub(crate) display_prompt: String,
    pub(crate) content: Vec<UserContent>,
    pub(crate) history_text: String,
    pub(crate) image_count: usize,
}

impl ViewState {
    pub(crate) fn attach_image_content(&mut self, content: ImageContent) -> Result<(), String> {
        self.reconcile_attachments();
        if self.attachments.len() >= MAX_PENDING_IMAGES {
            return Err(format!(
                "cannot attach more than {MAX_PENDING_IMAGES} images per message"
            ));
        }
        let id = self.next_image_id;
        self.next_image_id += 1;
        self.attachments.push(PendingImage { id, content });

        let cursor = self.input.cursor();
        let (row, col) = (cursor.0, cursor.1);
        let line = self.input.lines().get(row).map_or("", String::as_str);
        let chars: Vec<char> = line.chars().collect();
        let need_leading = col > 0 && !chars[col - 1].is_whitespace();
        let need_trailing = col >= chars.len() || !chars[col].is_whitespace();
        let mut inserted = String::new();
        if need_leading {
            inserted.push(' ');
        }
        inserted.push_str(&image_placeholder(id));
        if need_trailing {
            inserted.push(' ');
        }
        self.input.insert_str(inserted);
        self.submit_error = None;
        self.transcript.clear_selection();
        self.reset_composer_state();
        Ok(())
    }

    pub(crate) fn attach_image_paths(&mut self, cwd: &Path, paths: &[PathBuf]) -> usize {
        self.reconcile_attachments();
        let mut attached = 0;
        let mut error = None;
        for path in paths {
            if self.attachments.len() >= MAX_PENDING_IMAGES {
                error = Some(format!(
                    "cannot attach more than {MAX_PENDING_IMAGES} images per message"
                ));
                break;
            }
            match load_image_from_path(cwd, path) {
                Ok(loaded) => match self.attach_image_content(loaded.content) {
                    Ok(()) => attached += 1,
                    Err(err) => {
                        error = Some(err);
                        break;
                    }
                },
                Err(err) => {
                    error = Some(err);
                    break;
                }
            }
        }
        if let Some(err) = error {
            self.submit_error = Some(err);
        }
        attached
    }

    pub(crate) fn reconcile_attachments(&mut self) {
        if self.attachments.is_empty() {
            return;
        }
        let full = self.input.lines().join("\n");
        self.attachments
            .retain(|img| full.contains(&image_placeholder(img.id)));
        if self.attachments.is_empty() {
            self.next_image_id = 1;
        }
    }

    pub(crate) fn clear_attachments(&mut self) {
        self.attachments.clear();
        self.next_image_id = 1;
    }

    pub(super) fn delete_attachment_before_cursor(&mut self) -> bool {
        let Some(token_chars) = self.placeholder_before_cursor() else {
            return false;
        };
        for _ in 0..token_chars {
            self.input.delete_char();
        }
        self.reconcile_attachments();
        self.reset_composer_state();
        true
    }

    pub(super) fn delete_attachment_after_cursor(&mut self) -> bool {
        let Some(token_chars) = self.placeholder_after_cursor() else {
            return false;
        };
        for _ in 0..token_chars {
            self.input.delete_next_char();
        }
        self.reconcile_attachments();
        self.reset_composer_state();
        true
    }

    pub(super) fn move_cursor_over_attachment(&mut self, left: bool) -> bool {
        let token_chars = if left {
            self.placeholder_before_cursor()
        } else {
            self.placeholder_after_cursor()
        };
        let Some(count) = token_chars else {
            return false;
        };
        let step = if left {
            CursorMove::Back
        } else {
            CursorMove::Forward
        };
        for _ in 0..count {
            self.input.move_cursor(step);
        }
        true
    }

    pub(super) fn build_submission(&self) -> PreparedSubmission {
        let raw = self.input.lines().join("\n");
        parse_inline_submission(&raw, &self.attachments)
    }

    pub(crate) fn paste(&mut self, text: &str) {
        self.clear_status();
        if let Some(picker) = self.providers.as_mut() {
            picker.paste(text);
            return;
        }
        if let Some(popup) = self.model_popup.as_mut() {
            popup.paste(text);
            return;
        }
        if let Some(cwd) = self.cwd.clone()
            && let Some(paths) = parse_pasted_image_paths(text, &cwd)
        {
            self.attach_image_paths(&cwd, &paths);
            return;
        }
        self.transcript.clear_selection();
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        self.input.insert_str(normalized);
        self.reconcile_attachments();
        self.reset_composer_state();
    }

    fn placeholder_before_cursor(&self) -> Option<usize> {
        if self.attachments.is_empty() {
            return None;
        }
        let cursor = self.input.cursor();
        let (row, col) = (cursor.0, cursor.1);
        let line = self.input.lines().get(row)?;
        let byte_col = char_col_to_byte(line, col);
        let before = &line[..byte_col];
        self.attachments.iter().find_map(|img| {
            let token = image_placeholder(img.id);
            before.ends_with(&token).then(|| token.chars().count())
        })
    }

    fn placeholder_after_cursor(&self) -> Option<usize> {
        if self.attachments.is_empty() {
            return None;
        }
        let cursor = self.input.cursor();
        let (row, col) = (cursor.0, cursor.1);
        let line = self.input.lines().get(row)?;
        let byte_col = char_col_to_byte(line, col);
        let after = &line[byte_col..];
        self.attachments.iter().find_map(|img| {
            let token = image_placeholder(img.id);
            after.starts_with(&token).then(|| token.chars().count())
        })
    }
}

fn char_col_to_byte(line: &str, col: usize) -> usize {
    line.char_indices()
        .nth(col)
        .map_or(line.len(), |(byte, _)| byte)
}

pub(crate) fn parse_inline_submission(
    raw: &str,
    attachments: &[PendingImage],
) -> PreparedSubmission {
    if attachments.is_empty() {
        return PreparedSubmission {
            display_prompt: raw.to_owned(),
            content: Vec::new(),
            history_text: raw.to_owned(),
            image_count: 0,
        };
    }

    let tokens: Vec<(String, &ImageContent)> = attachments
        .iter()
        .map(|img| (image_placeholder(img.id), &img.content))
        .collect();

    let mut content = Vec::new();
    let mut history_raw = String::new();
    let mut image_count = 0_usize;
    let mut cursor = 0_usize;

    while cursor < raw.len() {
        let rest = &raw[cursor..];
        let next = tokens
            .iter()
            .filter_map(|(token, img)| {
                rest.find(token.as_str())
                    .map(|pos| (pos, token.len(), *img))
            })
            .min_by_key(|(pos, _, _)| *pos);
        let Some((rel_pos, token_len, img)) = next else {
            let tail = &raw[cursor..];
            history_raw.push_str(tail);
            if !tail.trim().is_empty() {
                content.push(UserContent::Text(TextContent {
                    text: tail.to_owned(),
                }));
            }
            break;
        };
        let before = &rest[..rel_pos];
        history_raw.push_str(before);
        if !before.trim().is_empty() {
            content.push(UserContent::Text(TextContent {
                text: before.to_owned(),
            }));
        }
        content.push(UserContent::Image(img.clone()));
        image_count += 1;
        cursor += rel_pos + token_len;
    }

    if image_count == 0 {
        return PreparedSubmission {
            display_prompt: raw.to_owned(),
            content: Vec::new(),
            history_text: raw.to_owned(),
            image_count: 0,
        };
    }

    let display_prompt = UserMessage {
        content: content.clone(),
    }
    .inline_text(image_placeholder);
    let history_text = clean_history_text(&history_raw);
    PreparedSubmission {
        display_prompt,
        content,
        history_text,
        image_count,
    }
}

fn clean_history_text(raw: &str) -> String {
    let lines: Vec<String> = raw
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|line| !line.is_empty())
        .collect();
    lines.join("\n")
}

pub(crate) fn parse_pasted_image_paths(text: &str, cwd: &Path) -> Option<Vec<PathBuf>> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(path) = resolve_existing_image(trimmed, cwd) {
        return Some(vec![path]);
    }
    if trimmed.contains('\n') || trimmed.contains('\r') {
        let mut out = Vec::new();
        for raw_line in trimmed.lines() {
            let line = raw_line.trim();
            if line.is_empty() {
                continue;
            }
            if let Some(path) = resolve_existing_image(line, cwd) {
                out.push(path);
            } else {
                let tokens = tokenize_paths(line)?;
                for token in tokens {
                    out.push(resolve_existing_image(&token, cwd)?);
                }
            }
        }
        return (!out.is_empty()).then_some(out);
    }
    let tokens = tokenize_paths(trimmed)?;
    let mut out = Vec::with_capacity(tokens.len());
    for token in tokens {
        out.push(resolve_existing_image(&token, cwd)?);
    }
    (!out.is_empty()).then_some(out)
}

fn resolve_existing_image(raw: &str, cwd: &Path) -> Option<PathBuf> {
    let cleaned = strip_matching_quotes(raw.trim());
    if cleaned.is_empty() {
        return None;
    }
    if let Some(uri_path) = parse_file_uri(&cleaned) {
        return existing_image_file(&uri_path, cwd);
    }
    if let Some(found) = existing_image_file(Path::new(&cleaned), cwd) {
        return Some(found);
    }
    if cleaned.contains('\\') {
        let unescaped = unescape_shell_path(&cleaned);
        if unescaped != cleaned {
            return existing_image_file(Path::new(&unescaped), cwd);
        }
    }
    None
}

fn existing_image_file(path: &Path, cwd: &Path) -> Option<PathBuf> {
    let resolved = if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    };
    (has_image_extension(&resolved) && resolved.is_file()).then_some(resolved)
}

fn strip_matching_quotes(raw: &str) -> String {
    if raw.len() >= 2 && raw.starts_with('\'') && raw.ends_with('\'') {
        return raw[1..raw.len() - 1].replace("''", "'");
    }
    if raw.len() >= 2 && raw.starts_with('"') && raw.ends_with('"') {
        return raw[1..raw.len() - 1].to_owned();
    }
    raw.to_owned()
}

fn parse_file_uri(raw: &str) -> Option<PathBuf> {
    let rest = raw
        .strip_prefix("file://localhost")
        .or_else(|| raw.strip_prefix("file://"))?;
    let decoded = percent_decode(rest);
    let normalized = strip_windows_uri_leading_slash(&decoded);
    Some(PathBuf::from(normalized))
}

pub(crate) fn strip_windows_uri_leading_slash(path: &str) -> &str {
    let bytes = path.as_bytes();
    if bytes.len() >= 3 && bytes[0] == b'/' && bytes[1].is_ascii_alphabetic() && bytes[2] == b':' {
        &path[1..]
    } else {
        path
    }
}

pub(crate) fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut idx = 0;
    while idx < bytes.len() {
        if bytes[idx] == b'%'
            && idx + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[idx + 1]), hex_val(bytes[idx + 2]))
        {
            out.push((hi << 4) | lo);
            idx += 3;
            continue;
        }
        out.push(bytes[idx]);
        idx += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

pub(crate) fn unescape_shell_path(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\'
            && let Some(&next) = chars.peek()
            && matches!(
                next,
                ' ' | '\t' | '\'' | '"' | '\\' | '(' | ')' | '[' | ']' | '&' | ';' | '$'
            )
        {
            out.push(chars.next().unwrap());
            continue;
        }
        out.push(ch);
    }
    out
}

fn tokenize_paths(input: &str) -> Option<Vec<String>> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut chars = input.chars().peekable();
    let mut quote: Option<char> = None;

    while let Some(ch) = chars.next() {
        match quote {
            Some('\'') => {
                if ch == '\'' {
                    if chars.peek() == Some(&'\'') {
                        chars.next();
                        current.push('\'');
                    } else {
                        quote = None;
                    }
                } else {
                    current.push(ch);
                }
            }
            Some('"') => {
                if ch == '"' {
                    quote = None;
                } else {
                    current.push(ch);
                }
            }
            None => match ch {
                '\'' | '"' if current.is_empty() => quote = Some(ch),
                '\\' if matches!(
                    chars.peek(),
                    Some(' ' | '\t' | '\'' | '"' | '(' | ')' | '[' | ']')
                ) =>
                {
                    current.push(chars.next().unwrap());
                }
                c if c.is_whitespace() => {
                    if !current.is_empty() {
                        tokens.push(std::mem::take(&mut current));
                    }
                }
                c => current.push(c),
            },
            Some(_) => unreachable!(),
        }
    }
    if quote.is_some() {
        return None;
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    (!tokens.is_empty()).then_some(tokens)
}
