use std::path::{Path, PathBuf};

use jarvix_transport::{ImageContent, TextContent, UserContent, UserMessage};
use ratatui_textarea::CursorMove;

use super::ViewState;
use super::files::{display_path, mention, resolve_path};

pub(crate) const MAX_PENDING_IMAGES: usize = 10;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PendingImage {
    pub(crate) id: usize,
    pub(crate) content: ImageContent,
}

pub(crate) fn image_placeholder(id: usize) -> String {
    format!("[Image #{id}]")
}

#[derive(PartialEq)]
pub(crate) struct PreparedSubmission {
    pub(crate) display_prompt: String,
    pub(crate) content: Vec<UserContent>,
    pub(crate) history_text: String,
    pub(crate) image_count: usize,
}

impl ViewState {
    pub(crate) fn attach_image_content(&mut self, content: ImageContent) -> Result<(), String> {
        if !self.has_overlay()
            && let Some(btw) = self.btw.as_mut().filter(|btw| btw.focused)
        {
            return btw.attach_image_content(content);
        }
        insert_image_attachment(
            &mut self.input,
            &mut self.attachments,
            &mut self.next_image_id,
            content,
        )?;
        self.submit_error = None;
        self.transcript.clear_selection();
        self.reset_composer_state();
        Ok(())
    }

    pub(crate) fn reconcile_attachments(&mut self) {
        reconcile_editor_attachments(&self.input, &mut self.attachments, &mut self.next_image_id);
    }

    pub(crate) fn clear_attachments(&mut self) {
        self.attachments.clear();
        self.next_image_id = 1;
    }

    pub(super) fn delete_attachment_before_cursor(&mut self) -> bool {
        if !delete_editor_attachment_before_cursor(
            &mut self.input,
            &mut self.attachments,
            &mut self.next_image_id,
        ) {
            return false;
        }
        self.reset_composer_state();
        true
    }

    pub(super) fn delete_attachment_after_cursor(&mut self) -> bool {
        if !delete_editor_attachment_after_cursor(
            &mut self.input,
            &mut self.attachments,
            &mut self.next_image_id,
        ) {
            return false;
        }
        self.reset_composer_state();
        true
    }

    pub(super) fn move_cursor_over_attachment(&mut self, left: bool) -> bool {
        move_editor_cursor_over_attachment(&mut self.input, &self.attachments, left)
    }

    pub(super) fn build_submission(&self) -> PreparedSubmission {
        let raw = self.input.lines().join("\n");
        parse_inline_submission(&raw, &self.attachments)
    }

    pub(crate) fn paste(&mut self, text: &str) {
        self.clear_status();
        if let Some(form) = &mut self.ask_user {
            form.paste(text);
            return;
        }
        if let Some(picker) = self.providers.as_mut() {
            picker.paste(text);
            return;
        }
        if let Some(popup) = self.model_popup.as_mut() {
            popup.paste(text);
            return;
        }
        self.insert_paste(text, false);
    }

    pub(crate) fn paste_paths(&mut self, paths: &[PathBuf], cwd: &Path) -> bool {
        let references = paths
            .iter()
            .filter_map(|path| {
                let path = resolve_path(cwd, path)?;
                let metadata = path.metadata().ok()?;
                (metadata.is_file() || metadata.is_dir())
                    .then(|| mention(&display_path(cwd, &path, metadata.is_dir())))
            })
            .collect::<Vec<_>>()
            .join(" ");
        if references.is_empty() {
            return false;
        }
        self.insert_paste(&references, true);
        true
    }

    fn insert_paste(&mut self, text: &str, spaced: bool) {
        if !self.has_overlay()
            && let Some(btw) = self.btw.as_mut().filter(|btw| btw.focused)
        {
            btw.paste(text, spaced);
            return;
        }
        self.transcript.clear_selection();
        insert_editor_paste(&mut self.input, text, spaced);
        self.reconcile_attachments();
        self.reset_composer_state();
    }
}

pub(super) fn insert_image_attachment(
    input: &mut ratatui_textarea::TextArea<'static>,
    attachments: &mut Vec<PendingImage>,
    next_image_id: &mut usize,
    content: ImageContent,
) -> Result<(), String> {
    reconcile_editor_attachments(input, attachments, next_image_id);
    if attachments.len() == MAX_PENDING_IMAGES {
        return Err(format!(
            "cannot attach more than {MAX_PENDING_IMAGES} images per message"
        ));
    }
    let id = *next_image_id;
    *next_image_id += 1;
    attachments.push(PendingImage { id, content });

    insert_editor_paste(input, &image_placeholder(id), true);
    Ok(())
}

pub(super) fn insert_editor_paste(
    input: &mut ratatui_textarea::TextArea<'static>,
    text: &str,
    spaced: bool,
) {
    if !spaced {
        input.insert_str(text.replace("\r\n", "\n").replace('\r', "\n"));
        return;
    }
    let cursor = input.cursor();
    let (row, col) = (cursor.0, cursor.1);
    let line = input.lines().get(row).map_or("", String::as_str);
    let chars: Vec<char> = line.chars().collect();
    let need_leading = col
        .checked_sub(1)
        .and_then(|idx| chars.get(idx))
        .is_some_and(|ch| !ch.is_whitespace());
    let need_trailing = chars.get(col).is_none_or(|ch| !ch.is_whitespace());
    let mut inserted = String::new();
    if need_leading {
        inserted.push(' ');
    }
    inserted.push_str(text);
    if need_trailing {
        inserted.push(' ');
    }
    input.insert_str(inserted);
}

pub(super) fn reconcile_editor_attachments(
    input: &ratatui_textarea::TextArea<'static>,
    attachments: &mut Vec<PendingImage>,
    next_image_id: &mut usize,
) {
    if attachments.is_empty() {
        return;
    }
    let full = input.lines().join("\n");
    attachments.retain(|img| full.contains(&image_placeholder(img.id)));
    if attachments.is_empty() {
        *next_image_id = 1;
    }
}

pub(super) fn delete_editor_attachment_before_cursor(
    input: &mut ratatui_textarea::TextArea<'static>,
    attachments: &mut Vec<PendingImage>,
    next_image_id: &mut usize,
) -> bool {
    let Some(token_chars) = placeholder_before_cursor(input, attachments) else {
        return false;
    };
    for _ in 0..token_chars {
        input.delete_char();
    }
    reconcile_editor_attachments(input, attachments, next_image_id);
    true
}

pub(super) fn delete_editor_attachment_after_cursor(
    input: &mut ratatui_textarea::TextArea<'static>,
    attachments: &mut Vec<PendingImage>,
    next_image_id: &mut usize,
) -> bool {
    let Some(token_chars) = placeholder_after_cursor(input, attachments) else {
        return false;
    };
    for _ in 0..token_chars {
        input.delete_next_char();
    }
    reconcile_editor_attachments(input, attachments, next_image_id);
    true
}

pub(super) fn move_editor_cursor_over_attachment(
    input: &mut ratatui_textarea::TextArea<'static>,
    attachments: &[PendingImage],
    left: bool,
) -> bool {
    let token_chars = if left {
        placeholder_before_cursor(input, attachments)
    } else {
        placeholder_after_cursor(input, attachments)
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
        input.move_cursor(step);
    }
    true
}

fn placeholder_before_cursor(
    input: &ratatui_textarea::TextArea<'static>,
    attachments: &[PendingImage],
) -> Option<usize> {
    if attachments.is_empty() {
        return None;
    }
    let cursor = input.cursor();
    let (row, col) = (cursor.0, cursor.1);
    let line = input.lines().get(row)?;
    let byte_col = char_col_to_byte(line, col);
    let before = &line[..byte_col];
    attachments.iter().find_map(|img| {
        let token = image_placeholder(img.id);
        before.ends_with(&token).then(|| token.chars().count())
    })
}

fn placeholder_after_cursor(
    input: &ratatui_textarea::TextArea<'static>,
    attachments: &[PendingImage],
) -> Option<usize> {
    if attachments.is_empty() {
        return None;
    }
    let cursor = input.cursor();
    let (row, col) = (cursor.0, cursor.1);
    let line = input.lines().get(row)?;
    let byte_col = char_col_to_byte(line, col);
    let after = &line[byte_col..];
    attachments.iter().find_map(|img| {
        let token = image_placeholder(img.id);
        after.starts_with(&token).then(|| token.chars().count())
    })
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
        .filter(|(token, _)| !token.is_empty())
        .collect();

    let mut content = Vec::new();
    let mut history_raw = String::new();
    let mut image_count = 0_usize;
    let mut rest = raw;

    while !rest.is_empty() {
        let next = tokens
            .iter()
            .filter_map(|(token, img)| {
                rest.find(token.as_str())
                    .map(|pos| (pos, token.len(), *img))
            })
            .min_by_key(|(pos, _, _)| *pos);
        let Some((rel_pos, token_len, img)) = next else {
            history_raw.push_str(rest);
            if !rest.trim().is_empty() {
                content.push(UserContent::Text(TextContent {
                    text: rest.to_owned(),
                }));
            }
            break;
        };
        let (before, after_start) = rest.split_at(rel_pos);
        history_raw.push_str(before);
        if !before.trim().is_empty() {
            content.push(UserContent::Text(TextContent {
                text: before.to_owned(),
            }));
        }
        content.push(UserContent::Image(img.clone()));
        image_count += 1;
        let (_, tail) = after_start.split_at(token_len);
        rest = tail;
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
