use std::{
    path::{Path, PathBuf},
    time::Instant,
};

use jarvix_transport::{
    BtwSnapshot, ImageContent, ModelOptions, TurnEvent, TurnEventKind, TurnExitReason, TurnId,
    UserContent, view_image::load_image_from_path,
};
use ratatui::{
    layout::{Position, Rect},
    widgets::ScrollDirection,
};
use ratatui_textarea::TextArea;
use termina::event::{
    KeyCode, KeyEvent, KeyEventKind, Modifiers, MouseButton, MouseEvent, MouseEventKind,
};

use super::{
    Activity, Chat, Exchange, ExchangeItem, KeyAction, Status, ViewState,
    attachments::{
        PendingImage, PreparedSubmission, delete_editor_attachment_after_cursor,
        delete_editor_attachment_before_cursor, insert_image_attachment,
        move_editor_cursor_over_attachment, parse_inline_submission, parse_pasted_image_paths,
        reconcile_editor_attachments,
    },
    overlays::exchanges_from_history,
};
use crate::tui::{composer, transcript::TranscriptViewport};

const MOUSE_SCROLL_LINES: isize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BtwCloseConfirm {
    pub(crate) confirm_focused: bool,
}

impl BtwCloseConfirm {
    pub(crate) fn new() -> Self {
        Self {
            confirm_focused: false,
        }
    }

    fn handle_key(&mut self, shortcut: (KeyCode, Modifiers)) -> Option<bool> {
        match shortcut {
            (KeyCode::Left, Modifiers::NONE)
            | (KeyCode::Right, Modifiers::NONE)
            | (KeyCode::Tab, Modifiers::NONE)
            | (KeyCode::BackTab, _)
            | (KeyCode::Tab, Modifiers::SHIFT) => {
                self.confirm_focused = !self.confirm_focused;
                None
            }
            (KeyCode::Char('y' | 'Y'), Modifiers::NONE) => Some(true),
            (KeyCode::Char('n' | 'N'), Modifiers::NONE) | (KeyCode::Escape, Modifiers::NONE) => {
                Some(false)
            }
            (KeyCode::Enter, Modifiers::NONE) => Some(self.confirm_focused),
            _ => None,
        }
    }
}

pub(crate) struct BtwPanel {
    pub(crate) id: u64,
    pub(crate) model: String,
    pub(crate) model_label: String,
    pub(crate) model_options: ModelOptions,
    pub(crate) input: TextArea<'static>,
    pub(crate) attachments: Vec<PendingImage>,
    pub(crate) next_image_id: usize,
    pub(crate) exchanges: Vec<Exchange>,
    pub(crate) transcript: TranscriptViewport,
    pub(crate) active_turn: Option<TurnId>,
    pub(crate) retrying: Option<(u32, u32, u64)>,
    pub(crate) needs_resync: bool,
    pub(crate) submit_error: Option<String>,
    pub(crate) focused: bool,
    pub(crate) confirm_close: Option<BtwCloseConfirm>,
    pub(crate) area: Rect,
    pub(crate) close_button_area: Rect,
    pub(crate) cancel_button_area: Rect,
    pub(crate) confirm_button_area: Rect,
    pending_mouse_action: Option<KeyAction>,
}

impl BtwPanel {
    pub(crate) fn from_snapshot(snapshot: BtwSnapshot, focused: bool) -> Self {
        let mut transcript = TranscriptViewport::default();
        transcript.follow_latest();
        Self {
            id: snapshot.id,
            model: snapshot.model,
            model_label: snapshot.model_label,
            model_options: snapshot.options,
            input: composer::new_editor(),
            attachments: Vec::new(),
            next_image_id: 1,
            exchanges: exchanges_from_history(&snapshot.messages),
            transcript,
            active_turn: snapshot.active_turn,
            retrying: None,
            needs_resync: false,
            submit_error: None,
            focused,
            confirm_close: None,
            area: Rect::default(),
            close_button_area: Rect::default(),
            cancel_button_area: Rect::default(),
            confirm_button_area: Rect::default(),
            pending_mouse_action: None,
        }
    }

    pub(crate) fn is_running(&self) -> bool {
        self.active_turn.is_some()
    }

    pub(crate) fn activity(&self) -> Option<Activity> {
        if !self.is_running() {
            return None;
        }
        if let Some((attempt, max_attempts, delay_secs)) = self.retrying {
            return Some(Activity::Retrying {
                attempt,
                max_attempts,
                delay_secs,
            });
        }
        let exchange = self.exchanges.last()?;
        match exchange.active_items().last() {
            Some(ExchangeItem::Reply(_)) => Some(Activity::Streaming),
            Some(ExchangeItem::Thinking(_)) => Some(Activity::Thinking),
            Some(
                ExchangeItem::ToolCall(_)
                | ExchangeItem::Notice(_)
                | ExchangeItem::UserPrompt { .. },
            )
            | None => Some(Activity::Waiting),
        }
    }

    pub(crate) fn reset_hit_boxes(&mut self) {
        self.close_button_area = Rect::default();
        self.cancel_button_area = Rect::default();
        self.confirm_button_area = Rect::default();
    }

    pub(crate) fn clear_areas(&mut self) {
        self.area = Rect::default();
        self.reset_hit_boxes();
        self.transcript.hide_area();
    }

    pub(crate) fn clear_input(&mut self) {
        self.input = composer::new_editor();
        self.attachments.clear();
        self.next_image_id = 1;
    }

    pub(crate) fn restore_submission(&mut self, prepared: &PreparedSubmission) -> bool {
        if !self.input.lines().iter().all(String::is_empty) || !self.attachments.is_empty() {
            return false;
        }
        self.input = composer::new_editor();
        self.input.insert_str(&prepared.display_prompt);
        self.attachments.clear();
        let mut next_id = 1_usize;
        for part in &prepared.content {
            if let UserContent::Image(image) = part {
                self.attachments.push(PendingImage {
                    id: next_id,
                    content: image.clone(),
                });
                next_id += 1;
            }
        }
        self.next_image_id = next_id;
        true
    }

    pub(crate) fn build_submission(&self) -> PreparedSubmission {
        let raw = self.input.lines().join("\n");
        parse_inline_submission(&raw, &self.attachments)
    }

    pub(crate) fn attach_image_content(&mut self, content: ImageContent) -> Result<(), String> {
        insert_image_attachment(
            &mut self.input,
            &mut self.attachments,
            &mut self.next_image_id,
            content,
        )?;
        self.submit_error = None;
        self.transcript.clear_selection();
        Ok(())
    }

    pub(crate) fn attach_image_paths(&mut self, cwd: &Path, paths: &[PathBuf]) -> usize {
        reconcile_editor_attachments(&self.input, &mut self.attachments, &mut self.next_image_id);
        let mut attached = 0;
        let mut error = None;
        for path in paths {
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

    pub(crate) fn paste(&mut self, text: &str, cwd: Option<&Path>) {
        if self.confirm_close.is_some() {
            return;
        }
        if let Some(cwd) = cwd
            && let Some(paths) = parse_pasted_image_paths(text, cwd)
        {
            self.attach_image_paths(cwd, &paths);
            return;
        }
        self.transcript.clear_selection();
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        self.input.insert_str(normalized);
        reconcile_editor_attachments(&self.input, &mut self.attachments, &mut self.next_image_id);
    }

    pub(crate) fn begin_turn(
        &mut self,
        turn_id: TurnId,
        display_prompt: String,
        image_count: usize,
    ) {
        self.exchanges.push(Exchange {
            prompt: display_prompt,
            image_count,
            started_at: Some(Instant::now()),
            ..Exchange::default()
        });
        self.active_turn = Some(turn_id);
        self.retrying = None;
        self.submit_error = None;
        self.transcript.follow_latest();
    }

    pub(crate) fn handle_turn_event(&mut self, event: TurnEvent) -> bool {
        if self.active_turn != Some(event.turn_id) {
            return false;
        }
        match event.kind {
            TurnEventKind::Started | TurnEventKind::StepCompleted { .. } => {
                self.retrying = None;
                if let Some(exchange) = self.exchanges.last_mut() {
                    exchange.mark_step_boundary();
                }
            }
            TurnEventKind::StepRolledBack => {
                if let Some(exchange) = self.exchanges.last_mut() {
                    exchange.rollback_step_output();
                }
            }
            TurnEventKind::ThinkingDelta(delta) => {
                self.retrying = None;
                if let Some(exchange) = self.exchanges.last_mut() {
                    exchange.append_thinking(&delta);
                }
            }
            TurnEventKind::TextDelta(delta) => {
                self.retrying = None;
                if let Some(exchange) = self.exchanges.last_mut() {
                    exchange.append_reply(&delta);
                }
            }
            TurnEventKind::Retrying {
                attempt,
                max_attempts,
                delay,
                ..
            } => {
                let delay_secs = delay
                    .as_secs()
                    .saturating_add(u64::from(delay.subsec_millis() >= 500))
                    .max(1);
                self.retrying = Some((attempt, max_attempts, delay_secs));
                if let Some(exchange) = self.exchanges.last_mut() {
                    exchange.rollback_step_output();
                }
            }
            TurnEventKind::Exited(reason) => {
                self.active_turn = None;
                self.retrying = None;
                if let Some(exchange) = self.exchanges.last_mut() {
                    exchange.exit = Some(reason);
                    exchange.worked = exchange.started_at.map(|start| start.elapsed());
                }
                return true;
            }
            TurnEventKind::ToolCallStarted { .. }
            | TurnEventKind::AskUserChanged(_)
            | TurnEventKind::ToolCallOutput { .. }
            | TurnEventKind::ToolCallFinished { .. }
            | TurnEventKind::Usage(_)
            | TurnEventKind::Compacted(_)
            | TurnEventKind::UserSteered(_)
            | TurnEventKind::WakeupDelivered(_) => {}
        }
        false
    }

    pub(crate) fn mark_lagged(&mut self) {
        self.needs_resync = true;
        if self.is_running()
            && let Some(exchange) = self.exchanges.last_mut()
        {
            exchange.skipped_output = true;
        }
    }
}

fn cursor_at_end(input: &TextArea<'_>) -> bool {
    let lines = input.lines();
    let last_row = lines.len().saturating_sub(1);
    let last_col = lines.get(last_row).map_or(0, |line| line.chars().count());
    input.cursor() == (last_row, last_col)
}

impl ViewState {
    pub(crate) fn btw_focused(&self) -> bool {
        self.btw.as_ref().is_some_and(|btw| btw.focused)
    }

    pub(super) fn try_focus_btw_from_main(
        &mut self,
        shortcut: (KeyCode, Modifiers),
        compacting: bool,
    ) -> bool {
        if self.has_overlay()
            || self.btw.is_none()
            || self.btw_focused()
            || self.subagents.focused()
            || self.completion(compacting).is_some()
        {
            return false;
        }
        let should_focus = match shortcut {
            (KeyCode::Tab, Modifiers::NONE) => true,
            (KeyCode::Right, Modifiers::NONE) => cursor_at_end(&self.input),
            _ => false,
        };
        if !should_focus {
            return false;
        }
        self.transcript.clear_selection();
        self.clear_status();
        if let Some(btw) = self.btw.as_mut() {
            btw.focused = true;
        }
        true
    }

    pub(super) fn handle_btw_key(&mut self, key: KeyEvent) -> Option<KeyAction> {
        if self.has_overlay() || !self.btw_focused() {
            return None;
        }
        let shortcut = (key.code, key.modifiers);
        if shortcut == (KeyCode::Char('c'), Modifiers::CONTROL)
            || shortcut == (KeyCode::Char('C'), Modifiers::CONTROL)
        {
            if key.kind == KeyEventKind::Press
                && let Some(btw) = self.btw.as_ref()
                && btw.transcript.has_selection()
                && let Some(text) = btw
                    .transcript
                    .selected_text(&btw.exchanges, btw.submit_error.as_deref())
            {
                return Some(KeyAction::Copy(text));
            }
            if key.kind != KeyEventKind::Press || !self.confirm(Status::Quit) {
                return Some(KeyAction::Continue);
            }
            return Some(KeyAction::Quit);
        }

        if let Some(mut confirm) = self.btw.as_mut().and_then(|btw| btw.confirm_close.take()) {
            self.clear_status();
            return Some(match confirm.handle_key(shortcut) {
                Some(true) => KeyAction::CloseBtw,
                Some(false) => KeyAction::Continue,
                None => {
                    if let Some(btw) = self.btw.as_mut() {
                        btw.confirm_close = Some(confirm);
                    }
                    KeyAction::Continue
                }
            });
        }

        if shortcut == (KeyCode::Escape, Modifiers::NONE) {
            if let Some(btw) = self.btw.as_mut()
                && btw.transcript.clear_selection()
            {
                self.clear_status();
                return Some(KeyAction::Continue);
            }
            if let Some((btw_id, turn_id)) = self
                .btw
                .as_ref()
                .and_then(|btw| btw.active_turn.map(|turn_id| (btw.id, turn_id)))
            {
                if key.kind != KeyEventKind::Press || !self.confirm(Status::Stop) {
                    return Some(KeyAction::Continue);
                }
                return Some(KeyAction::InterruptBtw { btw_id, turn_id });
            }
            self.clear_status();
            if let Some(btw) = self.btw.as_mut() {
                btw.confirm_close = Some(BtwCloseConfirm::new());
            }
            return Some(KeyAction::Continue);
        }

        self.clear_status();
        let btw = self.btw.as_mut()?;
        match shortcut {
            (KeyCode::Tab, Modifiers::NONE)
            | (KeyCode::BackTab, _)
            | (KeyCode::Tab, Modifiers::SHIFT) => {
                btw.focused = false;
                btw.transcript.clear_selection();
            }
            (KeyCode::Left, Modifiers::NONE) if btw.input.cursor() == (0, 0) => {
                btw.focused = false;
                btw.transcript.clear_selection();
            }
            (KeyCode::Char('b' | 'B'), Modifiers::CONTROL) => {
                self.subagents.toggle();
            }
            (KeyCode::Enter, Modifiers::NONE) | (KeyCode::Char('s' | 'S'), Modifiers::CONTROL) => {
                let raw = btw.input.lines().join("\n");
                let trimmed = raw.trim();
                if trimmed == "/close" || trimmed == "/exit" {
                    btw.clear_input();
                    btw.submit_error = None;
                    btw.confirm_close = Some(BtwCloseConfirm::new());
                    return Some(KeyAction::Continue);
                }
                if !btw.is_running() {
                    return Some(KeyAction::SendBtw);
                }
            }
            (KeyCode::Char('v' | 'V'), Modifiers::ALT) => {
                return Some(KeyAction::PasteClipboard {
                    allow_text_fallback: false,
                });
            }
            (KeyCode::Char('v' | 'V'), Modifiers::CONTROL) => {
                return Some(KeyAction::PasteClipboard {
                    allow_text_fallback: true,
                });
            }
            (KeyCode::Backspace, Modifiers::NONE)
                if delete_editor_attachment_before_cursor(
                    &mut btw.input,
                    &mut btw.attachments,
                    &mut btw.next_image_id,
                ) =>
            {
                btw.transcript.clear_selection();
            }
            (KeyCode::Delete, Modifiers::NONE)
                if delete_editor_attachment_after_cursor(
                    &mut btw.input,
                    &mut btw.attachments,
                    &mut btw.next_image_id,
                ) =>
            {
                btw.transcript.clear_selection();
            }
            (KeyCode::Left, Modifiers::NONE)
                if move_editor_cursor_over_attachment(&mut btw.input, &btw.attachments, true) =>
            {
                btw.transcript.clear_selection();
            }
            (KeyCode::Right, Modifiers::NONE)
                if move_editor_cursor_over_attachment(&mut btw.input, &btw.attachments, false) =>
            {
                btw.transcript.clear_selection();
            }
            (KeyCode::Enter, Modifiers::SHIFT)
            | (KeyCode::Enter, Modifiers::ALT)
            | (KeyCode::Char('j' | 'J'), Modifiers::CONTROL) => {
                btw.input.insert_newline();
            }
            (KeyCode::PageUp, Modifiers::NONE) => {
                btw.transcript.scroll_page(ScrollDirection::Backward);
            }
            (KeyCode::PageDown, Modifiers::NONE) => {
                btw.transcript.scroll_page(ScrollDirection::Forward);
            }
            (KeyCode::Char('o' | 'O'), Modifiers::CONTROL) => {
                btw.transcript.toggle_all_collapsed(&btw.exchanges);
            }
            _ => {
                btw.transcript.clear_selection();
                if btw.input.input(composer::editor_input(key)) {
                    reconcile_editor_attachments(
                        &btw.input,
                        &mut btw.attachments,
                        &mut btw.next_image_id,
                    );
                }
            }
        }
        Some(KeyAction::Continue)
    }

    pub(crate) fn take_mouse_action(&mut self) -> Option<KeyAction> {
        self.btw.as_mut()?.pending_mouse_action.take()
    }

    pub(super) fn handle_btw_mouse(&mut self, mouse: MouseEvent) -> Option<bool> {
        let btw = self.btw.as_mut()?;
        if btw.area.is_empty() {
            return None;
        }
        let pos = Position::new(mouse.column, mouse.row);
        match mouse.kind {
            MouseEventKind::ScrollUp if btw.area.contains(pos) => {
                Some(btw.transcript.scroll_at(pos, -MOUSE_SCROLL_LINES))
            }
            MouseEventKind::ScrollDown if btw.area.contains(pos) => {
                Some(btw.transcript.scroll_at(pos, MOUSE_SCROLL_LINES))
            }
            MouseEventKind::Down(MouseButton::Left) if btw.area.contains(pos) => {
                btw.focused = true;
                self.transcript.clear_selection();
                self.subagents.unfocus();
                if btw.confirm_close.is_some() {
                    if btw.confirm_button_area.contains(pos) {
                        btw.pending_mouse_action = Some(KeyAction::CloseBtw);
                    } else if btw.cancel_button_area.contains(pos) {
                        btw.confirm_close = None;
                    }
                    return Some(true);
                }
                if btw.close_button_area.contains(pos) {
                    btw.confirm_close = Some(BtwCloseConfirm::new());
                    return Some(true);
                }
                btw.transcript.mouse_down(pos);
                Some(true)
            }
            MouseEventKind::Drag(MouseButton::Left) if btw.transcript.move_selection(pos, true) => {
                Some(true)
            }
            MouseEventKind::Up(MouseButton::Left) if btw.transcript.mouse_up(pos) => Some(true),
            _ => None,
        }
    }

    pub(super) fn unfocus_btw_on_outside_click(&mut self) -> bool {
        let Some(btw) = self.btw.as_mut() else {
            return false;
        };
        if !btw.focused {
            return false;
        }
        btw.focused = false;
        btw.transcript.clear_selection();
        true
    }
}

impl Chat {
    pub(crate) fn restore_btw(&mut self, snapshot: Option<BtwSnapshot>) {
        self.view.btw = snapshot.map(|snapshot| BtwPanel::from_snapshot(snapshot, false));
    }

    pub(crate) fn open_btw(&mut self, snapshot: BtwSnapshot) {
        self.view.clear_overlays();
        self.view.transcript.clear_selection();
        self.view.subagents.unfocus();
        if let Some(btw) = self.view.btw.as_mut()
            && btw.id == snapshot.id
        {
            btw.focused = true;
            btw.confirm_close = None;
        } else {
            self.view.btw = Some(BtwPanel::from_snapshot(snapshot, true));
        }
    }

    pub(crate) fn close_btw(&mut self) {
        let was_focused = self.view.btw_focused();
        self.view.btw = None;
        if self.view.status() == Some(Status::Stop)
            && (was_focused || (!self.is_running() && self.view.running_subagents == 0))
        {
            self.view.clear_status();
        }
    }

    pub(crate) fn mark_btw_lagged(&mut self) {
        if let Some(btw) = self.view.btw.as_mut() {
            btw.mark_lagged();
        }
    }

    pub(crate) fn restore_main_btw_draft(&mut self, prepared: &PreparedSubmission) {
        if !self.view.input.lines().iter().all(String::is_empty)
            || !self.view.attachments.is_empty()
        {
            return;
        }
        self.view.input = composer::new_editor();
        self.view
            .input
            .insert_str(format!("/btw {}", prepared.display_prompt));
        self.view.attachments.clear();
        let mut next_id = 1_usize;
        for part in &prepared.content {
            if let UserContent::Image(image) = part {
                self.view.attachments.push(PendingImage {
                    id: next_id,
                    content: image.clone(),
                });
                next_id += 1;
            }
        }
        self.view.next_image_id = next_id;
    }

    pub(crate) fn handle_btw_turn_event(&mut self, btw_id: u64, event: TurnEvent) -> bool {
        let Some(btw) = self.view.btw.as_mut() else {
            return false;
        };
        if btw.id != btw_id {
            return false;
        }
        let exited = btw.handle_turn_event(event);
        let needs_resync = exited && btw.needs_resync;
        if exited
            && self.view.status() == Some(Status::Stop)
            && (self.view.btw_focused() || (!self.is_running() && self.view.running_subagents == 0))
        {
            self.view.clear_status();
        }
        needs_resync
    }

    pub(crate) fn reconcile_btw(&mut self, snapshot: Option<BtwSnapshot>) {
        let Some(snapshot) = snapshot else {
            self.close_btw();
            return;
        };
        let Some(btw) = self.view.btw.as_mut() else {
            return;
        };
        if btw.id != snapshot.id {
            let focused = btw.focused;
            self.view.btw = Some(BtwPanel::from_snapshot(snapshot, focused));
            return;
        }
        if snapshot.active_turn.is_none() && (btw.active_turn.is_some() || btw.needs_resync) {
            let prev_len = btw.exchanges.len();
            let preserved_failed = btw
                .exchanges
                .last()
                .is_some_and(|ex| matches!(ex.exit, Some(TurnExitReason::Failed(_))))
                .then(|| btw.exchanges.pop())
                .flatten();
            let mut synced = exchanges_from_history(&snapshot.messages);
            if let Some(mut failed) = preserved_failed {
                failed.skipped_output = false;
                if synced.len() < prev_len {
                    synced.push(failed);
                } else if let Some(last) = synced.last_mut() {
                    last.exit = failed.exit;
                    last.worked = failed.worked;
                }
            }
            btw.active_turn = None;
            btw.retrying = None;
            btw.needs_resync = false;
            btw.exchanges = synced;
            btw.transcript.follow_latest();
            if self.view.status() == Some(Status::Stop)
                && (self.view.btw_focused()
                    || (!self.is_running() && self.view.running_subagents == 0))
            {
                self.view.clear_status();
            }
        }
    }
}
