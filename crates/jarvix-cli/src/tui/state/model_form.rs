use jarvix_transport::ReasoningEffort;
use termina::event::{KeyCode, Modifiers};

use jarvix_transport::{
    config::{Modality, ModelConfig, ModelCost},
    models::{ModelChoice, format_usd},
};

#[derive(Debug, Clone)]
pub(crate) struct ModelFormState {
    pub(crate) creating: bool,
    pub(crate) provider_id: String,
    pub(crate) original_model_id: Option<String>,
    pub(crate) model_id: String,
    pub(crate) name: String,
    pub(crate) field: usize,
    pub(crate) context_window: String,
    pub(crate) max_output_tokens: String,
    pub(crate) input_modalities: Vec<Modality>,
    pub(crate) modality_cursor: usize,
    pub(crate) cost_input: String,
    pub(crate) cost_output: String,
    pub(crate) cost_cache_read: Option<f64>,
    pub(crate) subagent: bool,
    pub(crate) reasoning: bool,
    pub(crate) reasoning_efforts: Vec<ReasoningEffort>,
    pub(crate) effort_cursor: usize,
}

pub(crate) enum ModelFormOutcome {
    Continue,
    Cancel,
    Error(String),
    Submit {
        provider_id: String,
        original_model_id: Option<String>,
        model_id: String,
        detail: Box<ModelConfig>,
    },
}

impl ModelFormState {
    pub(crate) fn new_for_provider(provider_id: String) -> Self {
        Self {
            creating: true,
            provider_id,
            original_model_id: None,
            model_id: String::new(),
            name: String::new(),
            field: 0,
            context_window: String::new(),
            max_output_tokens: String::new(),
            input_modalities: vec![Modality::Text],
            modality_cursor: 0,
            cost_input: String::new(),
            cost_output: String::new(),
            cost_cache_read: None,
            subagent: false,
            reasoning: false,
            reasoning_efforts: Vec::new(),
            effort_cursor: 0,
        }
    }

    pub(crate) fn from_choice(choice: &ModelChoice) -> Self {
        let reasoning_efforts = ReasoningEffort::ALL
            .into_iter()
            .filter(|effort| choice.reasoning_efforts.contains(effort))
            .collect::<Vec<_>>();
        let effort_cursor = reasoning_efforts
            .first()
            .and_then(|first| ReasoningEffort::ALL.iter().position(|item| item == first))
            .unwrap_or(0);
        let input_modalities = Modality::ALL
            .into_iter()
            .filter(|modality| choice.input_modalities.contains(modality))
            .collect::<Vec<_>>();
        let modality_cursor = input_modalities
            .first()
            .and_then(|first| Modality::ALL.iter().position(|item| item == first))
            .unwrap_or(0);
        let cost_input = choice
            .cost
            .as_ref()
            .and_then(|cost| cost.input)
            .map(format_usd)
            .unwrap_or_default();
        let cost_output = choice
            .cost
            .as_ref()
            .and_then(|cost| cost.output)
            .map(format_usd)
            .unwrap_or_default();
        let cost_cache_read = choice.cost.as_ref().and_then(|cost| cost.cache_read);
        Self {
            creating: false,
            provider_id: choice.provider_id.clone(),
            original_model_id: Some(choice.model_id.clone()),
            model_id: choice.model_id.clone(),
            name: if choice.display_name != choice.model_id {
                choice.display_name.clone()
            } else {
                String::new()
            },
            field: 0,
            context_window: choice
                .context_window
                .map(|value| value.to_string())
                .unwrap_or_default(),
            max_output_tokens: choice
                .max_output_tokens
                .map(|value| value.to_string())
                .unwrap_or_default(),
            input_modalities,
            modality_cursor,
            cost_input,
            cost_output,
            cost_cache_read,
            subagent: choice.subagent,
            reasoning: choice.reasoning,
            reasoning_efforts,
            effort_cursor,
        }
    }

    pub(crate) fn has_modality(&self, modality: Modality) -> bool {
        self.input_modalities.contains(&modality)
    }

    pub(crate) fn has_effort(&self, effort: ReasoningEffort) -> bool {
        self.reasoning_efforts.contains(&effort)
    }

    pub(crate) fn handle_key(&mut self, shortcut: (KeyCode, Modifiers)) -> ModelFormOutcome {
        const SAVE_FIELD: usize = 10;
        const FIELD_COUNT: usize = SAVE_FIELD + 1;
        const SUBAGENT_FIELD: usize = 9;
        const MODALITIES_FIELD: usize = 4;
        const REASONING_FIELD: usize = 7;
        const EFFORTS_FIELD: usize = 8;
        match shortcut {
            (KeyCode::Escape, Modifiers::NONE) => ModelFormOutcome::Cancel,
            (KeyCode::Up, Modifiers::NONE)
            | (KeyCode::BackTab, _)
            | (KeyCode::Tab, Modifiers::SHIFT) => {
                self.field = if self.field == 0 {
                    FIELD_COUNT - 1
                } else if self.field == SUBAGENT_FIELD && !self.reasoning {
                    REASONING_FIELD
                } else {
                    self.field - 1
                };
                ModelFormOutcome::Continue
            }
            (KeyCode::Down, Modifiers::NONE) | (KeyCode::Tab, Modifiers::NONE) => {
                self.field = (self.field + 1) % FIELD_COUNT;
                if self.field == EFFORTS_FIELD && !self.reasoning {
                    self.field = SUBAGENT_FIELD;
                }
                ModelFormOutcome::Continue
            }
            (KeyCode::Left, Modifiers::NONE) if self.field == MODALITIES_FIELD => {
                let len = Modality::ALL.len();
                self.modality_cursor = if self.modality_cursor == 0 {
                    len - 1
                } else {
                    self.modality_cursor - 1
                };
                ModelFormOutcome::Continue
            }
            (KeyCode::Right, Modifiers::NONE) if self.field == MODALITIES_FIELD => {
                self.modality_cursor = (self.modality_cursor + 1) % Modality::ALL.len();
                ModelFormOutcome::Continue
            }
            (KeyCode::Char(' '), Modifiers::NONE) if self.field == MODALITIES_FIELD => {
                self.toggle_modality();
                ModelFormOutcome::Continue
            }
            (KeyCode::Left, Modifiers::NONE)
            | (KeyCode::Right, Modifiers::NONE)
            | (KeyCode::Char(' '), Modifiers::NONE)
                if self.field == REASONING_FIELD =>
            {
                self.reasoning = !self.reasoning;
                if !self.reasoning {
                    self.reasoning_efforts.clear();
                }
                ModelFormOutcome::Continue
            }
            (KeyCode::Left | KeyCode::Right | KeyCode::Char(' '), Modifiers::NONE)
                if self.field == SUBAGENT_FIELD =>
            {
                self.subagent = !self.subagent;
                ModelFormOutcome::Continue
            }
            (KeyCode::Left, Modifiers::NONE) if self.field == EFFORTS_FIELD && self.reasoning => {
                let len = ReasoningEffort::ALL.len();
                self.effort_cursor = if self.effort_cursor == 0 {
                    len - 1
                } else {
                    self.effort_cursor - 1
                };
                ModelFormOutcome::Continue
            }
            (KeyCode::Right, Modifiers::NONE) if self.field == EFFORTS_FIELD && self.reasoning => {
                self.effort_cursor = (self.effort_cursor + 1) % ReasoningEffort::ALL.len();
                ModelFormOutcome::Continue
            }
            (KeyCode::Char(' '), Modifiers::NONE)
                if self.field == EFFORTS_FIELD && self.reasoning =>
            {
                self.toggle_effort();
                ModelFormOutcome::Continue
            }
            (KeyCode::Enter, Modifiers::NONE) => self.submit(),
            (KeyCode::Char(' '), Modifiers::NONE) if self.field == SAVE_FIELD => self.submit(),
            (KeyCode::Backspace, Modifiers::NONE) => {
                self.pop_char();
                ModelFormOutcome::Continue
            }
            (KeyCode::Char(ch), Modifiers::NONE | Modifiers::SHIFT) => {
                self.push_char(ch);
                ModelFormOutcome::Continue
            }
            _ => ModelFormOutcome::Continue,
        }
    }

    pub(crate) fn push_str(&mut self, text: &str) {
        if let Some(buf) = self.active_text_mut() {
            buf.push_str(text);
        }
    }

    fn submit(&self) -> ModelFormOutcome {
        let model_id = self.model_id.trim().to_owned();
        if model_id.is_empty() {
            return ModelFormOutcome::Error("model ID cannot be empty".into());
        }
        match self.to_config() {
            Ok(detail) => ModelFormOutcome::Submit {
                provider_id: self.provider_id.clone(),
                original_model_id: self.original_model_id.clone(),
                model_id,
                detail: Box::new(detail),
            },
            Err(error) => ModelFormOutcome::Error(error),
        }
    }

    fn toggle_modality(&mut self) {
        let modality = Modality::ALL[self.modality_cursor];
        if let Some(pos) = self
            .input_modalities
            .iter()
            .position(|item| *item == modality)
        {
            self.input_modalities.remove(pos);
        } else {
            self.input_modalities.push(modality);
            self.input_modalities = Modality::ALL
                .into_iter()
                .filter(|item| self.input_modalities.contains(item))
                .collect();
        }
    }

    fn toggle_effort(&mut self) {
        let effort = ReasoningEffort::ALL[self.effort_cursor];
        if let Some(pos) = self
            .reasoning_efforts
            .iter()
            .position(|item| *item == effort)
        {
            self.reasoning_efforts.remove(pos);
        } else {
            self.reasoning_efforts.push(effort);
            self.reasoning_efforts = ReasoningEffort::ALL
                .into_iter()
                .filter(|item| self.reasoning_efforts.contains(item))
                .collect();
        }
    }

    fn active_text_mut(&mut self) -> Option<&mut String> {
        match self.field {
            0 => Some(&mut self.model_id),
            1 => Some(&mut self.name),
            2 => Some(&mut self.context_window),
            3 => Some(&mut self.max_output_tokens),
            5 => Some(&mut self.cost_input),
            6 => Some(&mut self.cost_output),
            _ => None,
        }
    }

    fn push_char(&mut self, ch: char) {
        if let Some(buf) = self.active_text_mut() {
            buf.push(ch);
        }
    }

    fn pop_char(&mut self) {
        if let Some(buf) = self.active_text_mut() {
            buf.pop();
        }
    }

    fn to_config(&self) -> Result<ModelConfig, String> {
        let name = (!self.name.trim().is_empty()).then(|| self.name.trim().to_owned());
        let context_window = parse_opt_u64(&self.context_window, "context_window")?;
        let max_output_tokens = parse_opt_u64(&self.max_output_tokens, "max_output_tokens")?;
        let input_cost = parse_opt_cost(&self.cost_input, "input cost")?;
        let output_cost = parse_opt_cost(&self.cost_output, "output cost")?;
        let cost_value = ModelCost {
            input: input_cost,
            output: output_cost,
            cache_read: self.cost_cache_read,
        };
        let cost = (!cost_value.is_empty()).then_some(cost_value);
        let input_modalities =
            (!self.input_modalities.is_empty()).then(|| self.input_modalities.clone());
        let reasoning_efforts = (self.reasoning && !self.reasoning_efforts.is_empty())
            .then(|| self.reasoning_efforts.clone());
        Ok(ModelConfig {
            name,
            context_window,
            max_output_tokens,
            subagent: Some(self.subagent),
            reasoning: Some(self.reasoning),
            reasoning_efforts,
            input_modalities,
            cost,
        })
    }
}

fn parse_opt_u64(raw: &str, label: &str) -> Result<Option<u64>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    trimmed
        .parse::<u64>()
        .map(Some)
        .map_err(|_| format!("invalid {label}"))
}

fn parse_opt_cost(raw: &str, label: &str) -> Result<Option<f64>, String> {
    let trimmed = raw.trim().trim_start_matches('$');
    if trimmed.is_empty() {
        return Ok(None);
    }
    let value = trimmed
        .parse::<f64>()
        .map_err(|_| format!("invalid {label}"))?;
    if !value.is_finite() || value < 0.0 {
        return Err(format!("invalid {label}"));
    }
    Ok(Some(value))
}
