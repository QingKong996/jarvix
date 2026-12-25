use jarvix_transport::ReasoningEffort;
use termina::event::{KeyCode, Modifiers};

use super::{
    KeyAction,
    model_form::{ModelFormOutcome, ModelFormState},
};
use jarvix_transport::models::{ModelChoice, ModelRole, ModelRoles, ModelsSnapshot, RoleSelection};

#[derive(Debug, Clone)]
pub(crate) enum ModelPopupStep {
    SelectModel,
    SelectEffort {
        model: ModelChoice,
        choices: Vec<Option<ReasoningEffort>>,
        selected: usize,
    },
    EditDetail(ModelFormState),
}

pub(crate) struct ModelPopup {
    pub(crate) models: Vec<ModelChoice>,
    pub(crate) role: ModelRole,
    roles: ModelRoles,
    pub(crate) step: ModelPopupStep,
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
            role: ModelRole::Main,
            roles: snapshot.roles,
            step: ModelPopupStep::SelectModel,
            query: String::new(),
            selected_model,
            notice: None,
        }
    }

    pub(crate) fn active(&self) -> &RoleSelection {
        self.roles.get(self.role)
    }

    pub(crate) fn update_snapshot(&mut self, snapshot: ModelsSnapshot) {
        let prev_spec = self.highlighted_model().map(|item| item.spec.clone());
        self.models = snapshot.models;
        self.roles = snapshot.roles;
        let rows = self.rows();
        self.selected_model = rows
            .iter()
            .position(|row| row.map(|model| &model.spec) == prev_spec.as_ref())
            .unwrap_or_else(|| self.selected_model.min(rows.len().saturating_sub(1)));
    }

    pub(crate) fn return_to_models(&mut self) {
        self.step = ModelPopupStep::SelectModel;
    }

    pub(crate) fn rows(&self) -> Vec<Option<&ModelChoice>> {
        let q = self.query.trim().to_ascii_lowercase();
        let follow = self.role != ModelRole::Main && "follow main".contains(&q);
        let models = self.models.iter().filter(|item| {
            q.is_empty()
                || item.spec.to_ascii_lowercase().contains(&q)
                || item.provider_name.to_ascii_lowercase().contains(&q)
                || item.display_name.to_ascii_lowercase().contains(&q)
        });
        follow
            .then_some(None)
            .into_iter()
            .chain(models.map(Some))
            .collect()
    }

    fn highlighted_model(&self) -> Option<&ModelChoice> {
        self.rows().get(self.selected_model).copied().flatten()
    }

    pub(crate) fn paste(&mut self, text: &str) {
        let clean: String = text
            .chars()
            .filter(|ch| !matches!(ch, '\r' | '\n'))
            .collect();
        match &mut self.step {
            ModelPopupStep::SelectModel => {
                self.query.push_str(&clean);
                self.selected_model = 0;
            }
            ModelPopupStep::SelectEffort { .. } => {}
            ModelPopupStep::EditDetail(form) => form.push_str(&clean),
        }
    }

    pub(crate) fn handle_key(&mut self, shortcut: (KeyCode, Modifiers)) -> (bool, KeyAction) {
        self.notice = None;
        match &self.step {
            ModelPopupStep::SelectModel => self.handle_select_model(shortcut),
            ModelPopupStep::SelectEffort { .. } => self.handle_select_effort(shortcut),
            ModelPopupStep::EditDetail(_) => self.handle_edit_detail(shortcut),
        }
    }

    fn handle_select_model(&mut self, shortcut: (KeyCode, Modifiers)) -> (bool, KeyAction) {
        match shortcut {
            (key @ (KeyCode::Left | KeyCode::Right), Modifiers::NONE) => {
                self.role = match (self.role, key == KeyCode::Right) {
                    (ModelRole::Main, true) | (ModelRole::Subagent, false) => ModelRole::Utility,
                    (ModelRole::Utility, true) | (ModelRole::Main, false) => ModelRole::Subagent,
                    _ => ModelRole::Main,
                };
                let active = self.active();
                self.selected_model = self
                    .rows()
                    .iter()
                    .position(|row| match row {
                        Some(model) => !active.inherited && model.spec == active.spec,
                        None => active.inherited,
                    })
                    .unwrap_or(0);
                (false, KeyAction::Continue)
            }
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
                let model = match self.rows().get(self.selected_model) {
                    Some(Some(model)) => (*model).clone(),
                    Some(None) => return (true, KeyAction::ResetModel(self.role)),
                    None => return (false, KeyAction::Continue),
                };
                let choices = effort_choices_for(&model);
                if choices.len() > 1 {
                    let active = self.active();
                    let selected = if !active.inherited && model.spec == active.spec {
                        choices
                            .iter()
                            .position(|choice| *choice == active.effort)
                            .unwrap_or(0)
                    } else {
                        0
                    };
                    self.step = ModelPopupStep::SelectEffort {
                        model,
                        choices,
                        selected,
                    };
                    return (false, KeyAction::Continue);
                }
                (
                    true,
                    KeyAction::SelectModel {
                        role: self.role,
                        spec: model.spec,
                        reasoning_effort: None,
                    },
                )
            }
            (KeyCode::Char('e' | 'E'), Modifiers::CONTROL) => {
                if let Some(model) = self.highlighted_model().cloned() {
                    self.step = ModelPopupStep::EditDetail(ModelFormState::from_choice(&model));
                }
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

    fn handle_select_effort(&mut self, shortcut: (KeyCode, Modifiers)) -> (bool, KeyAction) {
        let ModelPopupStep::SelectEffort {
            model,
            choices,
            selected,
        } = &mut self.step
        else {
            return (false, KeyAction::Continue);
        };
        match shortcut {
            (KeyCode::Escape, Modifiers::NONE)
            | (KeyCode::Backspace, Modifiers::NONE)
            | (KeyCode::Left, Modifiers::NONE) => {
                self.step = ModelPopupStep::SelectModel;
                (false, KeyAction::Continue)
            }
            (KeyCode::Up, Modifiers::NONE)
            | (KeyCode::BackTab, _)
            | (KeyCode::Tab, Modifiers::SHIFT) => {
                if !choices.is_empty() {
                    *selected = if *selected == 0 {
                        choices.len() - 1
                    } else {
                        *selected - 1
                    };
                }
                (false, KeyAction::Continue)
            }
            (KeyCode::Down, Modifiers::NONE) | (KeyCode::Tab, Modifiers::NONE) => {
                if !choices.is_empty() {
                    *selected = (*selected + 1) % choices.len();
                }
                (false, KeyAction::Continue)
            }
            (KeyCode::Enter, Modifiers::NONE) => {
                let spec = model.spec.clone();
                let reasoning_effort = choices.get(*selected).copied().flatten();
                (
                    true,
                    KeyAction::SelectModel {
                        role: self.role,
                        spec,
                        reasoning_effort,
                    },
                )
            }
            _ => (false, KeyAction::Continue),
        }
    }

    fn handle_edit_detail(&mut self, shortcut: (KeyCode, Modifiers)) -> (bool, KeyAction) {
        let ModelPopupStep::EditDetail(form) = &mut self.step else {
            return (false, KeyAction::Continue);
        };
        match form.handle_key(shortcut) {
            ModelFormOutcome::Continue => (false, KeyAction::Continue),
            ModelFormOutcome::Cancel => {
                self.step = ModelPopupStep::SelectModel;
                (false, KeyAction::Continue)
            }
            ModelFormOutcome::Error(error) => {
                self.notice = Some(error);
                (false, KeyAction::Continue)
            }
            ModelFormOutcome::Submit {
                provider_id,
                original_model_id,
                model_id,
                detail,
            } => (
                false,
                KeyAction::SaveModelDetail {
                    provider_id,
                    original_model_id,
                    model_id,
                    detail,
                },
            ),
        }
    }
}

fn effort_choices_for(model: &ModelChoice) -> Vec<Option<ReasoningEffort>> {
    let mut out = vec![None];
    if !model.reasoning_efforts.is_empty() {
        out.extend(model.reasoning_efforts.iter().copied().map(Some));
    } else if model.reasoning {
        out.extend(
            [
                ReasoningEffort::Off,
                ReasoningEffort::Low,
                ReasoningEffort::Medium,
                ReasoningEffort::High,
            ]
            .into_iter()
            .map(Some),
        );
    }
    out
}
