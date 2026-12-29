use chrono::{DateTime, Local, Utc};
use statig::blocking::IntoStateMachineExt as _;
use termina::event::{KeyCode, Modifiers};

use super::{Chat, KeyAction, turns::Turns};
use jarvix_transport::session_store::{ArchivedSessionSummary, SessionSummary};

pub(crate) fn short_id(id: &str) -> &str {
    let end = id
        .char_indices()
        .nth(8)
        .map_or(id.len(), |(index, _)| index);
    &id[..end]
}

pub(crate) fn format_local_time(dt: DateTime<Utc>) -> String {
    dt.with_timezone(&Local)
        .format("%Y-%m-%d %H:%M")
        .to_string()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SessionActionButton {
    Open,
    Archive,
    Delete,
}

impl SessionActionButton {
    fn next(self) -> Self {
        match self {
            Self::Open => Self::Archive,
            Self::Archive => Self::Delete,
            Self::Delete => Self::Open,
        }
    }

    fn prev(self) -> Self {
        match self {
            Self::Open => Self::Delete,
            Self::Archive => Self::Open,
            Self::Delete => Self::Archive,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ArchiveActionButton {
    RestoreAndOpen,
    Restore,
    Delete,
}

impl ArchiveActionButton {
    fn next(self) -> Self {
        match self {
            Self::RestoreAndOpen => Self::Restore,
            Self::Restore => Self::Delete,
            Self::Delete => Self::RestoreAndOpen,
        }
    }

    fn prev(self) -> Self {
        match self {
            Self::RestoreAndOpen => Self::Delete,
            Self::Restore => Self::RestoreAndOpen,
            Self::Delete => Self::Restore,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DeleteConfirm {
    pub(crate) id: String,
    pub(crate) confirm_focused: bool,
}

impl DeleteConfirm {
    fn new(id: String) -> Self {
        Self {
            id,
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

pub(crate) struct SessionPicker {
    elapsed: std::time::Duration,
    pub(crate) entries: Vec<SessionSummary>,
    pub(crate) selected: usize,
    pub(crate) current_id: String,
    pub(crate) action: SessionActionButton,
    pub(crate) confirm_delete: Option<DeleteConfirm>,
    pub(crate) notice: Option<String>,
}

impl SessionPicker {
    pub(crate) fn new(entries: Vec<SessionSummary>, current_id: String) -> Self {
        let selected = entries
            .iter()
            .position(|entry| entry.id == current_id)
            .unwrap_or(0);
        Self {
            elapsed: std::time::Duration::ZERO,
            entries,
            selected,
            current_id,
            action: SessionActionButton::Open,
            confirm_delete: None,
            notice: None,
        }
    }

    pub(crate) fn animating(&self) -> bool {
        self.entries.iter().any(|entry| entry.title_generating)
    }

    pub(crate) fn spinner(&mut self, dt: std::time::Duration) -> &'static str {
        self.elapsed += dt;
        crate::tui::motion::title_spinner(self.elapsed)
    }

    pub(crate) fn refresh(
        &mut self,
        entries: Vec<SessionSummary>,
        current_id: String,
        notice: Option<String>,
    ) {
        self.entries = entries;
        self.current_id = current_id;
        self.selected = if self.entries.is_empty() {
            0
        } else {
            self.selected.min(self.entries.len() - 1)
        };
        self.action = SessionActionButton::Open;
        self.confirm_delete = None;
        self.notice = notice;
    }

    pub(super) fn handle_key(&mut self, shortcut: (KeyCode, Modifiers)) -> (bool, KeyAction) {
        self.notice = None;
        if let Some(mut confirm) = self.confirm_delete.take() {
            match confirm.handle_key(shortcut) {
                Some(true) => return (false, KeyAction::DeleteSession(confirm.id)),
                Some(false) => return (false, KeyAction::Continue),
                None => {
                    self.confirm_delete = Some(confirm);
                    return (false, KeyAction::Continue);
                }
            }
        }

        match shortcut {
            (KeyCode::Escape, Modifiers::NONE) => (true, KeyAction::Continue),
            (KeyCode::Up, Modifiers::NONE) | (KeyCode::Char('k' | 'K'), Modifiers::NONE) => {
                self.selected = self.selected.saturating_sub(1);
                self.action = SessionActionButton::Open;
                (false, KeyAction::Continue)
            }
            (KeyCode::Down, Modifiers::NONE) | (KeyCode::Char('j' | 'J'), Modifiers::NONE) => {
                if self.selected + 1 < self.entries.len() {
                    self.selected += 1;
                    self.action = SessionActionButton::Open;
                }
                (false, KeyAction::Continue)
            }
            (KeyCode::Right, Modifiers::NONE) | (KeyCode::Tab, Modifiers::NONE) => {
                if !self.entries.is_empty() {
                    self.action = self.action.next();
                }
                (false, KeyAction::Continue)
            }
            (KeyCode::Left, Modifiers::NONE)
            | (KeyCode::BackTab, _)
            | (KeyCode::Tab, Modifiers::SHIFT) => {
                if !self.entries.is_empty() {
                    self.action = self.action.prev();
                }
                (false, KeyAction::Continue)
            }
            (KeyCode::Char('a' | 'A'), Modifiers::NONE) => {
                if let Some(entry) = self.entries.get(self.selected) {
                    return (false, KeyAction::ArchiveSession(entry.id.clone()));
                }
                (false, KeyAction::Continue)
            }
            (KeyCode::Char('d' | 'D'), Modifiers::NONE) => {
                if let Some(entry) = self.entries.get(self.selected) {
                    self.confirm_delete = Some(DeleteConfirm::new(entry.id.clone()));
                }
                (false, KeyAction::Continue)
            }
            (KeyCode::Enter, Modifiers::NONE) => {
                let Some(entry) = self.entries.get(self.selected) else {
                    return (true, KeyAction::Continue);
                };
                match self.action {
                    SessionActionButton::Open => (true, KeyAction::ResumeSession(entry.id.clone())),
                    SessionActionButton::Archive => {
                        (false, KeyAction::ArchiveSession(entry.id.clone()))
                    }
                    SessionActionButton::Delete => {
                        self.confirm_delete = Some(DeleteConfirm::new(entry.id.clone()));
                        (false, KeyAction::Continue)
                    }
                }
            }
            _ => (false, KeyAction::Continue),
        }
    }
}

pub(crate) struct ArchivePicker {
    pub(crate) entries: Vec<ArchivedSessionSummary>,
    pub(crate) selected: usize,
    pub(crate) action: ArchiveActionButton,
    pub(crate) confirm_delete: Option<DeleteConfirm>,
    pub(crate) notice: Option<String>,
}

impl ArchivePicker {
    pub(crate) fn new(entries: Vec<ArchivedSessionSummary>) -> Self {
        Self {
            entries,
            selected: 0,
            action: ArchiveActionButton::RestoreAndOpen,
            confirm_delete: None,
            notice: None,
        }
    }

    pub(crate) fn refresh(&mut self, entries: Vec<ArchivedSessionSummary>, notice: Option<String>) {
        self.entries = entries;
        self.selected = if self.entries.is_empty() {
            0
        } else {
            self.selected.min(self.entries.len() - 1)
        };
        self.action = ArchiveActionButton::RestoreAndOpen;
        self.confirm_delete = None;
        self.notice = notice;
    }

    pub(super) fn handle_key(&mut self, shortcut: (KeyCode, Modifiers)) -> (bool, KeyAction) {
        self.notice = None;
        if let Some(mut confirm) = self.confirm_delete.take() {
            match confirm.handle_key(shortcut) {
                Some(true) => return (false, KeyAction::DeleteArchivedSession(confirm.id)),
                Some(false) => return (false, KeyAction::Continue),
                None => {
                    self.confirm_delete = Some(confirm);
                    return (false, KeyAction::Continue);
                }
            }
        }

        match shortcut {
            (KeyCode::Escape, Modifiers::NONE) => (true, KeyAction::Continue),
            (KeyCode::Up, Modifiers::NONE) | (KeyCode::Char('k' | 'K'), Modifiers::NONE) => {
                self.selected = self.selected.saturating_sub(1);
                self.action = ArchiveActionButton::RestoreAndOpen;
                (false, KeyAction::Continue)
            }
            (KeyCode::Down, Modifiers::NONE) | (KeyCode::Char('j' | 'J'), Modifiers::NONE) => {
                if self.selected + 1 < self.entries.len() {
                    self.selected += 1;
                    self.action = ArchiveActionButton::RestoreAndOpen;
                }
                (false, KeyAction::Continue)
            }
            (KeyCode::Right, Modifiers::NONE) | (KeyCode::Tab, Modifiers::NONE) => {
                if !self.entries.is_empty() {
                    self.action = self.action.next();
                }
                (false, KeyAction::Continue)
            }
            (KeyCode::Left, Modifiers::NONE)
            | (KeyCode::BackTab, _)
            | (KeyCode::Tab, Modifiers::SHIFT) => {
                if !self.entries.is_empty() {
                    self.action = self.action.prev();
                }
                (false, KeyAction::Continue)
            }
            (KeyCode::Char('r' | 'R'), Modifiers::NONE) => {
                if let Some(entry) = self.entries.get(self.selected) {
                    return (false, KeyAction::RestoreSession(entry.id.clone()));
                }
                (false, KeyAction::Continue)
            }
            (KeyCode::Char('d' | 'D'), Modifiers::NONE) => {
                if let Some(entry) = self.entries.get(self.selected) {
                    self.confirm_delete = Some(DeleteConfirm::new(entry.id.clone()));
                }
                (false, KeyAction::Continue)
            }
            (KeyCode::Enter, Modifiers::NONE) => {
                let Some(entry) = self.entries.get(self.selected) else {
                    return (true, KeyAction::Continue);
                };
                match self.action {
                    ArchiveActionButton::RestoreAndOpen => {
                        (false, KeyAction::RestoreAndOpenSession(entry.id.clone()))
                    }
                    ArchiveActionButton::Restore => {
                        (false, KeyAction::RestoreSession(entry.id.clone()))
                    }
                    ArchiveActionButton::Delete => {
                        self.confirm_delete = Some(DeleteConfirm::new(entry.id.clone()));
                        (false, KeyAction::Continue)
                    }
                }
            }
            _ => (false, KeyAction::Continue),
        }
    }
}

impl Chat {
    pub(crate) fn update_session_title(
        &mut self,
        id: &str,
        title: Option<String>,
        generating: bool,
    ) {
        if let Some(picker) = &mut self.view.sessions
            && let Some(entry) = picker.entries.iter_mut().find(|entry| entry.id == id)
        {
            entry.title = title;
            entry.title_generating = generating;
        } else if let Some(picker) = &mut self.view.archive
            && let Some(entry) = picker.entries.iter_mut().find(|entry| entry.id == id)
        {
            entry.title = title;
            entry.title_generating = generating;
        }
    }

    pub(crate) fn open_sessions(&mut self, entries: Vec<SessionSummary>, current_id: String) {
        self.view.clear_overlays();
        self.view.sessions = Some(SessionPicker::new(entries, current_id));
    }

    pub(crate) fn refresh_sessions(
        &mut self,
        entries: Vec<SessionSummary>,
        current_id: String,
        notice: Option<String>,
    ) {
        if let Some(picker) = self.view.sessions.as_mut() {
            picker.refresh(entries, current_id, notice);
        }
    }

    pub(crate) fn set_sessions_notice(&mut self, notice: impl Into<String>) {
        if let Some(picker) = self.view.sessions.as_mut() {
            picker.notice = Some(notice.into());
        }
    }

    pub(crate) fn close_sessions(&mut self) {
        self.view.sessions = None;
    }

    pub(crate) fn open_archive(&mut self, entries: Vec<ArchivedSessionSummary>) {
        self.view.clear_overlays();
        self.view.archive = Some(ArchivePicker::new(entries));
    }

    pub(crate) fn refresh_archive(
        &mut self,
        entries: Vec<ArchivedSessionSummary>,
        notice: Option<String>,
    ) {
        if let Some(picker) = self.view.archive.as_mut() {
            picker.refresh(entries, notice);
        }
    }

    pub(crate) fn set_archive_notice(&mut self, notice: impl Into<String>) {
        if let Some(picker) = self.view.archive.as_mut() {
            picker.notice = Some(notice.into());
        }
    }

    pub(crate) fn reset_to_empty_session(&mut self) {
        self.view.clear_prediction();
        self.turns = Turns.state_machine();
        self.view.exchanges.clear();
        self.view.queued_commands.clear();
        self.view.clear_attachments();
        self.view.submit_error = None;
        self.view.context_tokens = 0;
        self.view.transcript.clear_area();
        self.view.transcript.follow_latest();
    }
}
