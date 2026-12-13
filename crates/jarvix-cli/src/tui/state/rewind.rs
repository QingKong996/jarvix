use chrono::{DateTime, Utc};
use termina::event::{KeyCode, Modifiers};

use super::KeyAction;
use crate::checkpoint::{CheckpointKind, DiffSummary};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RewindMode {
    ChatAndCode,
    CodeOnly,
    ChatOnly,
}

impl RewindMode {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::ChatAndCode => "Restore chat & code",
            Self::CodeOnly => "Restore code only",
            Self::ChatOnly => "Restore chat only",
        }
    }

    pub(crate) fn restores_code(self) -> bool {
        matches!(self, Self::ChatAndCode | Self::CodeOnly)
    }

    pub(crate) fn restores_chat(self) -> bool {
        matches!(self, Self::ChatAndCode | Self::ChatOnly)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RewindEntry {
    pub(crate) id: String,
    pub(crate) kind: CheckpointKind,
    pub(crate) label: String,
    pub(crate) created_at: DateTime<Utc>,
    pub(crate) diff: Option<DiffSummary>,
}

impl RewindEntry {
    pub(crate) fn available_modes(&self) -> Vec<RewindMode> {
        if self.diff.is_some() {
            vec![
                RewindMode::ChatAndCode,
                RewindMode::CodeOnly,
                RewindMode::ChatOnly,
            ]
        } else {
            vec![RewindMode::ChatOnly]
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RewindStep {
    SelectCheckpoint,
    SelectMode { mode_index: usize },
}

pub(crate) struct RewindPicker {
    pub(crate) entries: Vec<RewindEntry>,
    pub(crate) selected: usize,
    pub(crate) step: RewindStep,
}

impl RewindPicker {
    pub(crate) fn new(entries: Vec<RewindEntry>) -> Self {
        Self {
            entries,
            selected: 0,
            step: RewindStep::SelectCheckpoint,
        }
    }

    pub(crate) fn selected_entry(&self) -> Option<&RewindEntry> {
        self.entries.get(self.selected)
    }

    pub(crate) fn handle_key(&mut self, shortcut: (KeyCode, Modifiers)) -> (bool, KeyAction) {
        match self.step {
            RewindStep::SelectCheckpoint => match shortcut {
                (KeyCode::Escape, Modifiers::NONE) => (true, KeyAction::Continue),
                (KeyCode::Up, Modifiers::NONE) | (KeyCode::Char('k' | 'K'), Modifiers::NONE) => {
                    self.selected = self.selected.saturating_sub(1);
                    (false, KeyAction::Continue)
                }
                (KeyCode::Down, Modifiers::NONE) | (KeyCode::Char('j' | 'J'), Modifiers::NONE) => {
                    if self.selected + 1 < self.entries.len() {
                        self.selected += 1;
                    }
                    (false, KeyAction::Continue)
                }
                (KeyCode::Enter, Modifiers::NONE) => {
                    if self.entries.is_empty() {
                        (true, KeyAction::Continue)
                    } else {
                        self.step = RewindStep::SelectMode { mode_index: 0 };
                        (false, KeyAction::Continue)
                    }
                }
                _ => (false, KeyAction::Continue),
            },
            RewindStep::SelectMode { mut mode_index } => {
                let modes = self
                    .selected_entry()
                    .map(RewindEntry::available_modes)
                    .unwrap_or_default();
                if modes.is_empty() {
                    return (true, KeyAction::Continue);
                }
                match shortcut {
                    (KeyCode::Escape, Modifiers::NONE)
                    | (KeyCode::Left, Modifiers::NONE)
                    | (KeyCode::Backspace, Modifiers::NONE) => {
                        self.step = RewindStep::SelectCheckpoint;
                        (false, KeyAction::Continue)
                    }
                    (KeyCode::Up, Modifiers::NONE)
                    | (KeyCode::Char('k' | 'K'), Modifiers::NONE) => {
                        mode_index = mode_index.saturating_sub(1);
                        self.step = RewindStep::SelectMode { mode_index };
                        (false, KeyAction::Continue)
                    }
                    (KeyCode::Down, Modifiers::NONE)
                    | (KeyCode::Char('j' | 'J'), Modifiers::NONE) => {
                        if mode_index + 1 < modes.len() {
                            mode_index += 1;
                        }
                        self.step = RewindStep::SelectMode { mode_index };
                        (false, KeyAction::Continue)
                    }
                    (KeyCode::Enter, Modifiers::NONE) => {
                        let entry = self.entries[self.selected].clone();
                        let mode = modes[mode_index.min(modes.len() - 1)];
                        (
                            true,
                            KeyAction::ApplyRewind {
                                checkpoint_id: entry.id,
                                mode,
                            },
                        )
                    }
                    _ => (false, KeyAction::Continue),
                }
            }
        }
    }
}
