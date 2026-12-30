use jarvix_transport::ProviderProtocol;
use termina::event::{KeyCode, Modifiers};

use super::{
    EffortPicker, KeyAction,
    model_form::{ModelFormOutcome, ModelFormState},
    provider_models::{ProviderModelColumn, ProviderModelRow, ProviderModelsState},
};
use jarvix_transport::models::{
    ModelChoice, ModelRole, ModelsSnapshot, ProviderDraft, ProviderListItem, RoleSelection,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProviderPane {
    Providers,
    Models,
}

#[derive(Debug, Clone)]
pub(crate) enum ProviderMode {
    Browse,
    ProviderForm(ProviderFormState),
    ModelForm(ModelFormState),
}

#[derive(Debug, Clone)]
pub(crate) struct ProviderFormState {
    original_id: Option<String>,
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

type ModelLoader = Box<dyn Fn(&str) -> Vec<ModelChoice> + Send + Sync>;

pub(crate) struct ProviderPicker {
    load_models: ModelLoader,
    pub(crate) pane: ProviderPane,
    pub(crate) models: Option<ProviderModelsState>,
    pub(crate) utility: RoleSelection,
    pub(crate) effort: Option<EffortPicker>,
    pub(crate) providers: Vec<ProviderListItem>,
    pub(crate) mode: ProviderMode,
    pub(crate) query: String,
    pub(crate) selected: usize,
    pub(crate) notice: Option<String>,
}

impl ProviderPicker {
    pub(crate) fn new(snapshot: ModelsSnapshot, load_models: ModelLoader) -> Self {
        let mut picker = Self {
            load_models,
            pane: ProviderPane::Providers,
            models: None,
            utility: snapshot.roles.utility,
            effort: None,
            providers: snapshot.providers,
            mode: ProviderMode::Browse,
            query: String::new(),
            selected: 0,
            notice: None,
        };
        picker.sync_models(false);
        picker
    }

    pub(crate) fn update_snapshot(&mut self, snapshot: ModelsSnapshot) {
        let prev_id = self.highlighted_provider().map(|item| item.id.clone());
        self.utility = snapshot.roles.utility;
        self.providers = snapshot.providers;
        if let Some(id) = prev_id {
            self.select_provider(&id);
        } else {
            self.clamp_selection();
        }
        self.sync_models(true);
    }

    fn sync_models(&mut self, refresh: bool) {
        let Some(provider) = self.highlighted_provider() else {
            self.models = None;
            self.effort = None;
            self.pane = ProviderPane::Providers;
            return;
        };
        let id = provider.id.clone();
        if let Some(state) = &mut self.models
            && state.provider_id == id
        {
            if refresh {
                state.update_models((self.load_models)(&id));
                if self
                    .effort
                    .as_ref()
                    .is_some_and(|picker| !state.models.iter().any(|m| m.spec == picker.spec))
                {
                    self.effort = None;
                }
            }
            return;
        }
        self.effort = None;
        let models = (self.load_models)(&id);
        self.models = Some(ProviderModelsState::new(id, models));
    }

    fn select_provider(&mut self, id: &str) {
        if let Some(pos) = self
            .selectable_targets()
            .iter()
            .position(|target| match target {
                ProviderTarget::Provider(idx) => self.providers[*idx].id == id,
                ProviderTarget::Custom => false,
            })
        {
            self.selected = pos;
        } else {
            self.clamp_selection();
        }
    }

    fn focus_models(&mut self) {
        if let Some(state) = &mut self.models {
            state.column = ProviderModelColumn::Model;
            self.pane = ProviderPane::Models;
        }
    }

    pub(crate) fn select_saved_provider(&mut self, id: &str, open_models: bool) {
        self.mode = ProviderMode::Browse;
        if self
            .highlighted_provider()
            .is_none_or(|provider| provider.id != id)
        {
            self.query.clear();
            self.select_provider(id);
            self.sync_models(false);
        }
        if open_models {
            self.focus_models();
        }
    }

    pub(crate) fn finish_model_save(&mut self, provider_id: &str, model_id: &str) {
        self.select_saved_provider(provider_id, false);
        if let Some(state) = &mut self.models {
            state.focus_model(model_id);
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
        if self.effort.is_some() {
            return;
        }
        let clean: String = text
            .chars()
            .filter(|ch| !matches!(ch, '\r' | '\n'))
            .collect();
        match &mut self.mode {
            ProviderMode::Browse if self.pane == ProviderPane::Providers => {
                self.query.push_str(&clean);
                self.selected = 0;
                self.sync_models(false);
            }
            ProviderMode::Browse => {
                if let Some(state) = &mut self.models {
                    state.query.push_str(&clean);
                    state.selected = 0;
                }
            }
            ProviderMode::ProviderForm(form) => form.push_str(&clean),
            ProviderMode::ModelForm(form) => form.push_str(&clean),
        }
    }

    pub(crate) fn handle_key(&mut self, shortcut: (KeyCode, Modifiers)) -> (bool, KeyAction) {
        self.notice = None;
        if let Some(effort) = &mut self.effort {
            let (done, action) = effort.handle_key(shortcut);
            if done {
                self.effort = None;
            }
            return (false, action);
        }
        match self.mode {
            ProviderMode::Browse if self.pane == ProviderPane::Providers => {
                self.handle_browse_key(shortcut)
            }
            ProviderMode::Browse => self.handle_provider_models_key(shortcut),
            ProviderMode::ProviderForm(_) => self.handle_provider_form_key(shortcut),
            ProviderMode::ModelForm(_) => self.handle_model_form_key(shortcut),
        }
    }

    fn handle_browse_key(&mut self, shortcut: (KeyCode, Modifiers)) -> (bool, KeyAction) {
        match shortcut {
            (KeyCode::Escape, Modifiers::NONE) if self.query.is_empty() => {
                return (true, KeyAction::Continue);
            }
            (KeyCode::Escape, Modifiers::NONE) => {
                self.query.clear();
                self.selected = 0;
            }
            (KeyCode::Up, Modifiers::NONE) => self.selected = self.selected.saturating_sub(1),
            (KeyCode::Down, Modifiers::NONE) => {
                self.selected += 1;
                self.clamp_selection();
            }
            (KeyCode::Right | KeyCode::Tab, Modifiers::NONE)
            | (KeyCode::Tab, Modifiers::SHIFT)
            | (KeyCode::BackTab, _) => self.focus_models(),
            (KeyCode::Enter, Modifiers::NONE) => {
                if let Some(target) = self.highlighted_target() {
                    let form = match target {
                        ProviderTarget::Custom => ProviderFormState::blank(),
                        ProviderTarget::Provider(idx) => {
                            ProviderFormState::from_item(&self.providers[idx])
                        }
                    };
                    self.mode = ProviderMode::ProviderForm(form);
                }
            }
            (KeyCode::Char('n' | 'N'), Modifiers::CONTROL) => {
                if let Some(provider) = self.highlighted_provider() {
                    self.mode = ProviderMode::ModelForm(ModelFormState::new_for_provider(
                        provider.id.clone(),
                    ));
                }
            }
            (KeyCode::Char('r' | 'R'), Modifiers::CONTROL) => {
                return (false, KeyAction::RefreshCatalog);
            }
            (KeyCode::Backspace, Modifiers::NONE) => {
                self.query.pop();
                self.selected = 0;
            }
            (KeyCode::Char(ch), Modifiers::NONE | Modifiers::SHIFT) => {
                self.query.push(ch);
                self.selected = 0;
            }
            _ => return (false, KeyAction::Continue),
        }
        self.sync_models(false);
        (false, KeyAction::Continue)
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
            (KeyCode::Enter, Modifiers::NONE) => {
                let open_models = form.field == 7;
                if open_models && !form.dirty {
                    let id = form.id.clone();
                    self.select_saved_provider(&id, true);
                    return (false, KeyAction::Continue);
                }
                (
                    false,
                    KeyAction::SaveProvider {
                        draft: form.to_draft(),
                        open_models,
                    },
                )
            }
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
        let Some(state) = &mut self.models else {
            self.pane = ProviderPane::Providers;
            return (false, KeyAction::Continue);
        };
        match shortcut {
            (KeyCode::Escape, Modifiers::NONE) if state.query.is_empty() => {
                return (true, KeyAction::Continue);
            }
            (KeyCode::Escape, Modifiers::NONE) => {
                let selected = state
                    .highlighted_model()
                    .map(|model| model.model_id.clone());
                state.query.clear();
                state.selected = if state.models.is_empty() { 0 } else { 2 };
                if let Some(id) = selected {
                    state.select_model_id(&id);
                }
            }
            (KeyCode::Up, Modifiers::NONE) => state.selected = state.selected.saturating_sub(1),
            (KeyCode::Down, Modifiers::NONE) => {
                if state.selected + 1 < state.rows().len() {
                    state.selected += 1;
                }
            }
            (KeyCode::Tab, Modifiers::NONE | Modifiers::SHIFT) | (KeyCode::BackTab, _) => {
                self.pane = ProviderPane::Providers;
            }
            (KeyCode::Left, Modifiers::NONE) => {
                if !state.role_focused() {
                    self.pane = ProviderPane::Providers;
                } else if state.column == ProviderModelColumn::Subagent {
                    state.column = ProviderModelColumn::Utility;
                } else {
                    state.column = ProviderModelColumn::Model;
                }
            }
            (KeyCode::Right, Modifiers::NONE) => {
                if state.highlighted_model().is_some() {
                    state.column = match state.column {
                        ProviderModelColumn::Model => ProviderModelColumn::Utility,
                        _ => ProviderModelColumn::Subagent,
                    };
                }
            }
            (KeyCode::Enter, Modifiers::NONE) => return (false, self.activate_row()),
            (KeyCode::Char(' '), Modifiers::NONE | Modifiers::SHIFT) if state.role_focused() => {
                return (false, self.activate_row());
            }
            (KeyCode::Char('f' | 'F'), Modifiers::CONTROL) => {
                return (
                    false,
                    KeyAction::SyncProviderModels(state.provider_id.clone()),
                );
            }
            (KeyCode::Backspace, Modifiers::NONE) => {
                state.query.pop();
                state.selected = 0;
            }
            (KeyCode::Char(ch), Modifiers::NONE | Modifiers::SHIFT) => {
                state.query.push(ch);
                state.selected = 0;
            }
            _ => {}
        }
        (false, KeyAction::Continue)
    }

    fn activate_row(&mut self) -> KeyAction {
        let Some(state) = &self.models else {
            return KeyAction::Continue;
        };
        let Some(row) = state.highlighted_row() else {
            return KeyAction::Continue;
        };
        match row {
            ProviderModelRow::AddModel => {
                self.mode = ProviderMode::ModelForm(ModelFormState::new_for_provider(
                    state.provider_id.clone(),
                ));
            }
            ProviderModelRow::FetchModels => {
                return KeyAction::SyncProviderModels(state.provider_id.clone());
            }
            ProviderModelRow::Model(index) => {
                let model = &state.models[index];
                match state.column {
                    ProviderModelColumn::Model => {
                        self.mode = ProviderMode::ModelForm(ModelFormState::from_choice(model))
                    }
                    ProviderModelColumn::Utility => {
                        let picker = EffortPicker::new(ModelRole::Utility, model, &self.utility);
                        if picker.choices.len() == 1 {
                            return picker.apply();
                        }
                        self.effort = Some(picker);
                    }
                    ProviderModelColumn::Subagent => {
                        return KeyAction::SetSubagentModel {
                            provider_id: state.provider_id.clone(),
                            model_id: model.model_id.clone(),
                            allowed: !model.subagent,
                        };
                    }
                }
            }
        }
        KeyAction::Continue
    }

    fn handle_model_form_key(&mut self, shortcut: (KeyCode, Modifiers)) -> (bool, KeyAction) {
        let ProviderMode::ModelForm(form) = &mut self.mode else {
            return (false, KeyAction::Continue);
        };
        match form.handle_key(shortcut) {
            ModelFormOutcome::Continue => (false, KeyAction::Continue),
            ModelFormOutcome::Cancel => {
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
            original_id: None,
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

    fn from_item(item: &ProviderListItem) -> Self {
        Self {
            original_id: item.configured.then(|| item.id.clone()),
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
            original_id: self.original_id.clone(),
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
