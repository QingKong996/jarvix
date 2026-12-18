use jarvix_transport::ProviderProtocol;
use termina::event::{KeyCode, Modifiers};

use super::{
    KeyAction,
    model_form::{ModelFormOutcome, ModelFormState},
    provider_models::{ProviderModelRow, ProviderModelsState},
};
use jarvix_transport::models::{ModelChoice, ModelsSnapshot, ProviderDraft, ProviderListItem};

#[derive(Debug, Clone)]
pub(crate) enum ProviderMode {
    Browse,
    ProviderForm(ProviderFormState),
    ProviderModels(ProviderModelsState),
    ModelForm {
        form: ModelFormState,
        return_to_models: bool,
    },
}

#[derive(Debug, Clone)]
pub(crate) struct ProviderFormState {
    pub(crate) field: usize,
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) protocol: ProviderProtocol,
    pub(crate) base_url: String,
    pub(crate) api_key: String,
    pub(crate) api_key_env: String,
    pub(crate) dirty: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProviderTarget {
    Custom,
    Provider(usize),
}

pub(crate) struct ProviderPicker {
    pub(crate) providers: Vec<ProviderListItem>,
    pub(crate) mode: ProviderMode,
    pub(crate) query: String,
    pub(crate) selected: usize,
    pub(crate) notice: Option<String>,
}

impl ProviderPicker {
    pub(crate) fn new(snapshot: ModelsSnapshot) -> Self {
        Self {
            providers: snapshot.providers,
            mode: ProviderMode::Browse,
            query: String::new(),
            selected: 0,
            notice: None,
        }
    }

    pub(crate) fn update_snapshot(&mut self, snapshot: ModelsSnapshot) {
        let prev_id = self.highlighted_provider().map(|item| item.id.clone());
        self.providers = snapshot.providers;
        if let Some(id) = prev_id {
            self.select_provider(&id);
        } else {
            self.clamp_selection();
        }
    }

    pub(crate) fn select_provider(&mut self, id: &str) {
        let targets = self.selectable_targets();
        if let Some(pos) = targets.iter().position(|target| match target {
            ProviderTarget::Provider(idx) => self.providers[*idx].id == id,
            ProviderTarget::Custom => false,
        }) {
            self.selected = pos;
        } else {
            self.clamp_selection();
        }
    }

    pub(crate) fn return_to_browse(&mut self) {
        self.mode = ProviderMode::Browse;
        self.clamp_selection();
    }

    pub(crate) fn open_provider_models(&mut self, provider_id: String, models: Vec<ModelChoice>) {
        self.select_provider(&provider_id);
        self.mode = ProviderMode::ProviderModels(ProviderModelsState::new(provider_id, models));
    }

    pub(crate) fn active_models_provider(&self) -> Option<&str> {
        match &self.mode {
            ProviderMode::ProviderModels(state) => Some(state.provider_id.as_str()),
            ProviderMode::ModelForm {
                form,
                return_to_models: true,
            } => Some(form.provider_id.as_str()),
            _ => None,
        }
    }

    pub(crate) fn update_provider_models(&mut self, provider_id: &str, models: Vec<ModelChoice>) {
        if let ProviderMode::ProviderModels(state) = &mut self.mode
            && state.provider_id == provider_id
        {
            state.update_models(models);
        }
    }

    pub(crate) fn finish_model_save(&mut self, provider_id: &str, models: Vec<ModelChoice>) {
        let return_to_models = matches!(
            self.mode,
            ProviderMode::ModelForm {
                return_to_models: true,
                ..
            }
        );
        if return_to_models {
            let saved_id = match &self.mode {
                ProviderMode::ModelForm { form, .. } => Some(form.model_id.trim().to_owned()),
                _ => None,
            };
            let mut state = ProviderModelsState {
                provider_id: provider_id.to_owned(),
                models,
                query: String::new(),
                selected: 0,
            };
            if let Some(id) = saved_id {
                state.select_model_id(&id);
            }
            self.mode = ProviderMode::ProviderModels(state);
        } else {
            self.return_to_browse();
        }
    }

    pub(crate) fn model_count_for(&self, id: &str) -> usize {
        let trimmed = id.trim();
        self.providers
            .iter()
            .find(|item| item.id.eq_ignore_ascii_case(trimmed))
            .map_or(0, |item| item.model_count)
    }

    pub(crate) fn configured_indices(&self) -> Vec<usize> {
        let q = self.query.trim().to_ascii_lowercase();
        self.providers
            .iter()
            .enumerate()
            .filter(|(_, item)| is_configured(item) && matches_query(item, &q))
            .map(|(idx, _)| idx)
            .collect()
    }

    pub(crate) fn available_indices(&self) -> Vec<usize> {
        let q = self.query.trim().to_ascii_lowercase();
        self.providers
            .iter()
            .enumerate()
            .filter(|(_, item)| !is_configured(item) && matches_query(item, &q))
            .map(|(idx, _)| idx)
            .collect()
    }

    pub(crate) fn show_custom_provider_row(&self) -> bool {
        let q = self.query.trim().to_ascii_lowercase();
        q.is_empty() || "custom provider".contains(&q) || "add".contains(&q)
    }

    pub(crate) fn selectable_targets(&self) -> Vec<ProviderTarget> {
        let configured = self.configured_indices();
        let available = self.available_indices();
        let mut out = Vec::with_capacity(configured.len() + available.len() + 1);
        for idx in configured {
            out.push(ProviderTarget::Provider(idx));
        }
        if self.show_custom_provider_row() {
            out.push(ProviderTarget::Custom);
        }
        for idx in available {
            out.push(ProviderTarget::Provider(idx));
        }
        out
    }

    pub(crate) fn highlighted_target(&self) -> Option<ProviderTarget> {
        self.selectable_targets().get(self.selected).copied()
    }

    pub(crate) fn highlighted_provider(&self) -> Option<&ProviderListItem> {
        match self.highlighted_target()? {
            ProviderTarget::Provider(idx) => self.providers.get(idx),
            ProviderTarget::Custom => None,
        }
    }

    pub(crate) fn paste(&mut self, text: &str) {
        let clean: String = text
            .chars()
            .filter(|ch| !matches!(ch, '\r' | '\n'))
            .collect();
        match &mut self.mode {
            ProviderMode::Browse => {
                self.query.push_str(&clean);
                self.selected = 0;
            }
            ProviderMode::ProviderForm(form) => form.push_str(&clean),
            ProviderMode::ProviderModels(state) => {
                state.query.push_str(&clean);
                state.selected = 0;
            }
            ProviderMode::ModelForm { form, .. } => form.push_str(&clean),
        }
    }

    pub(crate) fn handle_key(&mut self, shortcut: (KeyCode, Modifiers)) -> (bool, KeyAction) {
        self.notice = None;
        match &self.mode {
            ProviderMode::Browse => self.handle_browse_key(shortcut),
            ProviderMode::ProviderForm(_) => self.handle_provider_form_key(shortcut),
            ProviderMode::ProviderModels(_) => self.handle_provider_models_key(shortcut),
            ProviderMode::ModelForm { .. } => self.handle_model_form_key(shortcut),
        }
    }

    fn handle_browse_key(&mut self, shortcut: (KeyCode, Modifiers)) -> (bool, KeyAction) {
        match shortcut {
            (KeyCode::Escape, Modifiers::NONE) => {
                if !self.query.is_empty() {
                    self.query.clear();
                    self.selected = 0;
                    return (false, KeyAction::Continue);
                }
                (true, KeyAction::Continue)
            }
            (KeyCode::Up, Modifiers::NONE) => {
                self.selected = self.selected.saturating_sub(1);
                (false, KeyAction::Continue)
            }
            (KeyCode::Down, Modifiers::NONE) => {
                let len = self.selectable_targets().len();
                if self.selected + 1 < len {
                    self.selected += 1;
                }
                (false, KeyAction::Continue)
            }
            (KeyCode::Enter, Modifiers::NONE) => {
                let Some(target) = self.highlighted_target() else {
                    return (false, KeyAction::Continue);
                };
                let form = match target {
                    ProviderTarget::Custom => ProviderFormState::blank(),
                    ProviderTarget::Provider(idx) => {
                        ProviderFormState::from_item(&self.providers[idx])
                    }
                };
                self.mode = ProviderMode::ProviderForm(form);
                (false, KeyAction::Continue)
            }
            (KeyCode::Char('n' | 'N'), Modifiers::CONTROL) => {
                if let Some(provider) = self.highlighted_provider() {
                    self.mode = ProviderMode::ModelForm {
                        form: ModelFormState::new_for_provider(provider.id.clone()),
                        return_to_models: false,
                    };
                }
                (false, KeyAction::Continue)
            }
            (KeyCode::Char('r' | 'R'), Modifiers::CONTROL) => (false, KeyAction::RefreshCatalog),
            (KeyCode::Backspace, Modifiers::NONE) => {
                self.query.pop();
                self.selected = 0;
                (false, KeyAction::Continue)
            }
            (KeyCode::Char(ch), Modifiers::NONE | Modifiers::SHIFT) => {
                self.query.push(ch);
                self.selected = 0;
                (false, KeyAction::Continue)
            }
            _ => (false, KeyAction::Continue),
        }
    }

    fn handle_provider_form_key(&mut self, shortcut: (KeyCode, Modifiers)) -> (bool, KeyAction) {
        let ProviderMode::ProviderForm(form) = &mut self.mode else {
            return (false, KeyAction::Continue);
        };
        const FIELD_COUNT: usize = 8;
        match shortcut {
            (KeyCode::Escape, Modifiers::NONE) => {
                self.mode = ProviderMode::Browse;
                (false, KeyAction::Continue)
            }
            (KeyCode::Up, Modifiers::NONE)
            | (KeyCode::BackTab, _)
            | (KeyCode::Tab, Modifiers::SHIFT) => {
                form.field = if form.field == 0 {
                    FIELD_COUNT - 1
                } else {
                    form.field - 1
                };
                (false, KeyAction::Continue)
            }
            (KeyCode::Down, Modifiers::NONE) | (KeyCode::Tab, Modifiers::NONE) => {
                form.field = (form.field + 1) % FIELD_COUNT;
                (false, KeyAction::Continue)
            }
            (KeyCode::Left, Modifiers::NONE) if form.field == 2 => {
                form.protocol = form.protocol.prev();
                form.dirty = true;
                (false, KeyAction::Continue)
            }
            (KeyCode::Right, Modifiers::NONE) | (KeyCode::Char(' '), Modifiers::NONE)
                if form.field == 2 =>
            {
                form.protocol = form.protocol.next();
                form.dirty = true;
                (false, KeyAction::Continue)
            }
            (KeyCode::Enter, Modifiers::NONE) => match form.field {
                7 => (
                    false,
                    KeyAction::OpenProviderModels {
                        draft: form.to_draft(),
                        save_first: form.dirty,
                    },
                ),
                _ => (
                    false,
                    KeyAction::SaveProvider {
                        draft: form.to_draft(),
                    },
                ),
            },
            (KeyCode::Backspace, Modifiers::NONE) => {
                form.pop_char();
                (false, KeyAction::Continue)
            }
            (KeyCode::Char(ch), Modifiers::NONE | Modifiers::SHIFT) => {
                form.push_char(ch);
                (false, KeyAction::Continue)
            }
            _ => (false, KeyAction::Continue),
        }
    }

    fn handle_provider_models_key(&mut self, shortcut: (KeyCode, Modifiers)) -> (bool, KeyAction) {
        let ProviderMode::ProviderModels(state) = &mut self.mode else {
            return (false, KeyAction::Continue);
        };
        match shortcut {
            (KeyCode::Escape, Modifiers::NONE) => {
                if !state.query.is_empty() {
                    state.query.clear();
                    state.selected = 0;
                    return (false, KeyAction::Continue);
                }
                let provider_id = state.provider_id.clone();
                let mut form = self
                    .providers
                    .iter()
                    .find(|item| item.id == provider_id)
                    .map(ProviderFormState::from_item)
                    .unwrap_or_else(|| ProviderFormState::with_id(provider_id));
                form.field = 7;
                self.mode = ProviderMode::ProviderForm(form);
                (false, KeyAction::Continue)
            }
            (KeyCode::Up, Modifiers::NONE) => {
                state.selected = state.selected.saturating_sub(1);
                (false, KeyAction::Continue)
            }
            (KeyCode::Down, Modifiers::NONE) => {
                let len = state.rows().len();
                if state.selected + 1 < len {
                    state.selected += 1;
                }
                (false, KeyAction::Continue)
            }
            (KeyCode::Enter, Modifiers::NONE) => {
                let Some(row) = state.highlighted_row() else {
                    return (false, KeyAction::Continue);
                };
                let provider_id = state.provider_id.clone();
                match row {
                    ProviderModelRow::AddModel => {
                        self.mode = ProviderMode::ModelForm {
                            form: ModelFormState::new_for_provider(provider_id),
                            return_to_models: true,
                        };
                        (false, KeyAction::Continue)
                    }
                    ProviderModelRow::FetchModels => {
                        (false, KeyAction::SyncProviderModels(provider_id))
                    }
                    ProviderModelRow::Model(idx) => {
                        let form = ModelFormState::from_choice(&state.models[idx]);
                        self.mode = ProviderMode::ModelForm {
                            form,
                            return_to_models: true,
                        };
                        (false, KeyAction::Continue)
                    }
                }
            }
            (KeyCode::Char('f' | 'F'), Modifiers::CONTROL) => (
                false,
                KeyAction::SyncProviderModels(state.provider_id.clone()),
            ),
            (KeyCode::Backspace, Modifiers::NONE) => {
                state.query.pop();
                state.selected = 0;
                (false, KeyAction::Continue)
            }
            (KeyCode::Char(ch), Modifiers::NONE | Modifiers::SHIFT) => {
                state.query.push(ch);
                state.selected = 0;
                (false, KeyAction::Continue)
            }
            _ => (false, KeyAction::Continue),
        }
    }

    fn handle_model_form_key(&mut self, shortcut: (KeyCode, Modifiers)) -> (bool, KeyAction) {
        let ProviderMode::ModelForm {
            form,
            return_to_models,
        } = &mut self.mode
        else {
            return (false, KeyAction::Continue);
        };
        let provider_id = form.provider_id.clone();
        let go_models = *return_to_models;
        match form.handle_key(shortcut) {
            ModelFormOutcome::Continue => (false, KeyAction::Continue),
            ModelFormOutcome::Cancel => {
                if go_models {
                    return (
                        false,
                        KeyAction::OpenProviderModels {
                            draft: ProviderDraft {
                                id: provider_id,
                                name: String::new(),
                                protocol: ProviderProtocol::Auto,
                                base_url: String::new(),
                                api_key: String::new(),
                                api_key_env: String::new(),
                            },
                            save_first: false,
                        },
                    );
                }
                self.mode = ProviderMode::Browse;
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

    fn clamp_selection(&mut self) {
        let len = self.selectable_targets().len();
        if len == 0 {
            self.selected = 0;
        } else {
            self.selected = self.selected.min(len - 1);
        }
    }
}

impl ProviderFormState {
    fn blank() -> Self {
        Self {
            field: 0,
            id: String::new(),
            name: String::new(),
            protocol: ProviderProtocol::OpenAi,
            base_url: String::new(),
            api_key: String::new(),
            api_key_env: String::new(),
            dirty: true,
        }
    }

    fn with_id(id: String) -> Self {
        Self {
            id,
            dirty: false,
            ..Self::blank()
        }
    }

    fn from_item(item: &ProviderListItem) -> Self {
        Self {
            field: 4,
            id: item.id.clone(),
            name: item.name.clone(),
            protocol: item.protocol,
            base_url: item.base_url.clone().unwrap_or_default(),
            api_key: item.api_key.clone().unwrap_or_default(),
            api_key_env: item.api_key_env.clone().unwrap_or_default(),
            dirty: false,
        }
    }

    fn active_text_mut(&mut self) -> Option<&mut String> {
        match self.field {
            0 => Some(&mut self.id),
            1 => Some(&mut self.name),
            3 => Some(&mut self.base_url),
            4 => Some(&mut self.api_key),
            5 => Some(&mut self.api_key_env),
            _ => None,
        }
    }

    fn push_char(&mut self, ch: char) {
        if let Some(buf) = self.active_text_mut() {
            buf.push(ch);
            self.dirty = true;
        }
    }

    fn push_str(&mut self, text: &str) {
        if let Some(buf) = self.active_text_mut() {
            buf.push_str(text);
            self.dirty = true;
        }
    }

    fn pop_char(&mut self) {
        if let Some(buf) = self.active_text_mut()
            && buf.pop().is_some()
        {
            self.dirty = true;
        }
    }

    fn to_draft(&self) -> ProviderDraft {
        ProviderDraft {
            id: self.id.clone(),
            name: self.name.clone(),
            protocol: self.protocol,
            base_url: self.base_url.clone(),
            api_key: self.api_key.clone(),
            api_key_env: self.api_key_env.clone(),
        }
    }
}

fn is_configured(item: &ProviderListItem) -> bool {
    item.configured || item.has_credentials
}

fn matches_query(item: &ProviderListItem, q: &str) -> bool {
    q.is_empty()
        || item.id.to_ascii_lowercase().contains(q)
        || item.name.to_ascii_lowercase().contains(q)
}
