use jarvix_transport::ForkPoint;
use termina::event::{KeyCode, Modifiers};

use super::{Chat, KeyAction, ViewState};

pub(crate) struct ForkPicker {
    pub(crate) points: Vec<ForkPoint>,
    pub(crate) selected: usize,
}

impl Chat {
    pub(crate) fn open_fork(&mut self, points: Vec<ForkPoint>) {
        let selected = points.len().saturating_sub(1);
        self.view.clear_overlays();
        self.view.fork = Some(ForkPicker { points, selected });
    }

    pub(crate) fn apply_fork_view(&mut self, notice: String) {
        self.view.clear_input();
        self.append_notice(notice);
    }
}

impl ViewState {
    pub(super) fn handle_fork_key(&mut self, shortcut: (KeyCode, Modifiers)) -> KeyAction {
        let Some(picker) = self.fork.as_mut() else {
            return KeyAction::Continue;
        };
        match shortcut {
            (KeyCode::Escape, Modifiers::NONE) => self.fork = None,
            (KeyCode::Up | KeyCode::Char('k' | 'K'), Modifiers::NONE) => {
                picker.selected = picker.selected.saturating_sub(1);
            }
            (KeyCode::Down | KeyCode::Char('j' | 'J'), Modifiers::NONE) => {
                picker.selected = (picker.selected + 1).min(picker.points.len().saturating_sub(1));
            }
            (KeyCode::Enter, Modifiers::NONE) => {
                let action = picker
                    .points
                    .get(picker.selected)
                    .map(|point| KeyAction::ApplyFork {
                        message_index: point.message_index,
                    })
                    .unwrap_or(KeyAction::Continue);
                self.fork = None;
                return action;
            }
            _ => {}
        }
        KeyAction::Continue
    }
}
