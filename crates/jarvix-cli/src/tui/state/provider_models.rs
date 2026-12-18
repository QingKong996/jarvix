use jarvix_transport::models::ModelChoice;

#[derive(Debug, Clone)]
pub(crate) struct ProviderModelsState {
    pub(crate) provider_id: String,
    pub(crate) models: Vec<ModelChoice>,
    pub(crate) query: String,
    pub(crate) selected: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProviderModelRow {
    AddModel,
    FetchModels,
    Model(usize),
}

impl ProviderModelsState {
    pub(crate) fn new(provider_id: String, models: Vec<ModelChoice>) -> Self {
        let selected = if models.is_empty() { 0 } else { 2 };
        Self {
            provider_id,
            models,
            query: String::new(),
            selected,
        }
    }

    pub(crate) fn rows(&self) -> Vec<ProviderModelRow> {
        let q = self.query.trim().to_ascii_lowercase();
        let mut out = Vec::new();
        if q.is_empty() || "add model".contains(&q) {
            out.push(ProviderModelRow::AddModel);
        }
        if q.is_empty() || "fetch /models".contains(&q) || "sync".contains(&q) {
            out.push(ProviderModelRow::FetchModels);
        }
        for (idx, item) in self.models.iter().enumerate() {
            if q.is_empty()
                || item.model_id.to_ascii_lowercase().contains(&q)
                || item.display_name.to_ascii_lowercase().contains(&q)
            {
                out.push(ProviderModelRow::Model(idx));
            }
        }
        out
    }

    pub(crate) fn highlighted_row(&self) -> Option<ProviderModelRow> {
        self.rows().get(self.selected).copied()
    }

    pub(crate) fn highlighted_model(&self) -> Option<&ModelChoice> {
        match self.highlighted_row()? {
            ProviderModelRow::Model(idx) => self.models.get(idx),
            ProviderModelRow::AddModel | ProviderModelRow::FetchModels => None,
        }
    }

    pub(crate) fn update_models(&mut self, models: Vec<ModelChoice>) {
        let prev_id = self.highlighted_model().map(|item| item.model_id.clone());
        self.models = models;
        if let Some(id) = prev_id {
            self.select_model_id(&id);
        } else {
            let len = self.rows().len();
            self.selected = if len == 0 {
                0
            } else {
                self.selected.min(len - 1)
            };
        }
    }

    pub(crate) fn select_model_id(&mut self, model_id: &str) {
        let rows = self.rows();
        if let Some(pos) = rows.iter().position(|row| match row {
            ProviderModelRow::Model(idx) => self.models[*idx].model_id == model_id,
            ProviderModelRow::AddModel | ProviderModelRow::FetchModels => false,
        }) {
            self.selected = pos;
        } else {
            self.selected = if rows.is_empty() {
                0
            } else {
                self.selected.min(rows.len() - 1)
            };
        }
    }
}
