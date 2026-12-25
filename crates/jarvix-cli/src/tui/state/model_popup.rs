use jarvix_transport::ReasoningEffort;
use termina::event::{KeyCode, Modifiers};

use super::KeyAction;
use jarvix_transport::models::{ModelChoice, ModelRole, ModelsSnapshot, RoleSelection};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum EffortChoice {
    Effort(Option<ReasoningEffort>),
    FollowMain,
}

impl EffortChoice {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Effort(Some(effort)) => effort.as_str(),
            Self::Effort(None) => "default",
            Self::FollowMain => "Follow main",
        }
    }
}

pub(crate) struct EffortPicker {
    pub(crate) role: ModelRole,
    pub(crate) spec: String,
    pub(crate) choices: Vec<EffortChoice>,
    pub(crate) selected: usize,
    pub(crate) current: Option<usize>,
}

impl EffortPicker {
    pub(crate) fn new(role: ModelRole, model: &ModelChoice, active: &RoleSelection) -> Self {
        let mut choices: Vec<_> = std::iter::once(None)
            .chain(model.reasoning_efforts.iter().copied().map(Some))
            .map(EffortChoice::Effort)
            .collect();
        let explicit = !active.inherited && model.spec == active.spec;
        if role == ModelRole::Utility && explicit {
            if model.reasoning_efforts.is_empty() {
                choices.clear();
            }
            choices.push(EffortChoice::FollowMain);
        }
        let current = choices
            .iter()
            .position(|choice| explicit && *choice == EffortChoice::Effort(active.effort));
        Self {
            role,
            spec: model.spec.clone(),
            choices,
            selected: current.unwrap_or(0),
            current,
        }
    }

    pub(crate) fn apply(&self) -> KeyAction {
        match self.choices[self.selected] {
            EffortChoice::FollowMain => KeyAction::ResetModel(ModelRole::Utility),
            EffortChoice::Effort(reasoning_effort) => KeyAction::SelectModel {
                role: self.role,
                spec: self.spec.clone(),
                reasoning_effort,
            },
        }
    }

    pub(crate) fn handle_key(&mut self, shortcut: (KeyCode, Modifiers)) -> (bool, KeyAction) {
        match shortcut {
            (KeyCode::Escape | KeyCode::Backspace | KeyCode::Left, Modifiers::NONE) => {
                return (true, KeyAction::Continue);
            }
            (KeyCode::Up, Modifiers::NONE)
            | (KeyCode::BackTab, _)
            | (KeyCode::Tab, Modifiers::SHIFT) => {
                self.selected = (self.selected + self.choices.len() - 1) % self.choices.len();
            }
            (KeyCode::Down | KeyCode::Tab, Modifiers::NONE) => {
                self.selected = (self.selected + 1) % self.choices.len();
            }
            (KeyCode::Enter, Modifiers::NONE) => return (true, self.apply()),
            _ => {}
        }
        (false, KeyAction::Continue)
    }
}

pub(crate) struct ModelPopup {
    pub(crate) models: Vec<ModelChoice>,
    pub(crate) active: RoleSelection,
    pub(crate) effort: Option<EffortPicker>,
    pub(crate) query: String,
    pub(crate) selected_model: usize,
    pub(crate) notice: Option<String>,
}

impl ModelPopup {
    pub(crate) fn new(snapshot: ModelsSnapshot) -> Self {
        let selected_model = snapshot
            .models
            .iter()
            .position(|item| item.spec == snapshot.roles.main.spec)
            .unwrap_or(0);
        Self {
            models: snapshot.models,
            active: snapshot.roles.main,
            effort: None,
            query: String::new(),
            selected_model,
            notice: None,
        }
    }

    pub(crate) fn update_snapshot(&mut self, snapshot: ModelsSnapshot) {
        let prev_spec = self.highlighted_model().map(|item| item.spec.clone());
        self.models = snapshot.models;
        self.active = snapshot.roles.main;
        let rows = self.rows();
        self.selected_model = rows
            .iter()
            .position(|row| Some(&row.spec) == prev_spec.as_ref())
            .unwrap_or_else(|| self.selected_model.min(rows.len().saturating_sub(1)));
    }

    pub(crate) fn rows(&self) -> Vec<&ModelChoice> {
        let q = self.query.trim().to_ascii_lowercase();
        self.models
            .iter()
            .filter(|item| {
                q.is_empty()
                    || item.spec.to_ascii_lowercase().contains(&q)
                    || item.provider_name.to_ascii_lowercase().contains(&q)
                    || item.display_name.to_ascii_lowercase().contains(&q)
            })
            .collect()
    }

    fn highlighted_model(&self) -> Option<&ModelChoice> {
        self.rows().get(self.selected_model).copied()
    }

    pub(crate) fn paste(&mut self, text: &str) {
        let clean: String = text
            .chars()
            .filter(|ch| !matches!(ch, '\r' | '\n'))
            .collect();
        if self.effort.is_none() {
            self.query.push_str(&clean);
            self.selected_model = 0;
        }
    }

    pub(crate) fn handle_key(&mut self, shortcut: (KeyCode, Modifiers)) -> (bool, KeyAction) {
        self.notice = None;
        if let Some(effort) = &mut self.effort {
            let (done, action) = effort.handle_key(shortcut);
            if done {
                self.effort = None;
            }
            return (matches!(action, KeyAction::SelectModel { .. }), action);
        }
        match shortcut {
            (KeyCode::Escape, Modifiers::NONE) => {
                if !self.query.is_empty() {
                    self.query.clear();
                    self.selected_model = 0;
                    return (false, KeyAction::Continue);
                }
                (true, KeyAction::Continue)
            }
            (KeyCode::Up, Modifiers::NONE)
            | (KeyCode::BackTab, _)
            | (KeyCode::Tab, Modifiers::SHIFT) => {
                let len = self.rows().len();
                if len > 0 {
                    self.selected_model = if self.selected_model == 0 {
                        len - 1
                    } else {
                        self.selected_model - 1
                    };
                }
                (false, KeyAction::Continue)
            }
            (KeyCode::Down, Modifiers::NONE) | (KeyCode::Tab, Modifiers::NONE) => {
                let len = self.rows().len();
                if len > 0 {
                    self.selected_model = (self.selected_model + 1) % len;
                }
                (false, KeyAction::Continue)
            }
            (KeyCode::Enter, Modifiers::NONE) => {
                let Some(model) = self.highlighted_model() else {
                    return (false, KeyAction::Continue);
                };
                let picker = EffortPicker::new(ModelRole::Main, model, &self.active);
                if picker.choices.len() == 1 {
                    return (true, picker.apply());
                }
                self.effort = Some(picker);
                (false, KeyAction::Continue)
            }
            (KeyCode::Char('r' | 'R'), Modifiers::CONTROL) => (false, KeyAction::RefreshCatalog),
            (KeyCode::Backspace, Modifiers::NONE) => {
                self.query.pop();
                self.selected_model = 0;
                (false, KeyAction::Continue)
            }
            (KeyCode::Char(ch), Modifiers::NONE | Modifiers::SHIFT) => {
                self.query.push(ch);
                self.selected_model = 0;
                (false, KeyAction::Continue)
            }
            _ => (false, KeyAction::Continue),
        }
    }
}
