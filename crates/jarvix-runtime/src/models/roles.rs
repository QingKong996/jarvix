use super::{ModelManager, ReasoningEffort, catalog::CatalogModel, split_model_spec};
use crate::config::{ModelConfig, RoleConfig};
use jarvix_core::subagent::SubagentModel;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelRole {
    Main,
    Utility,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleSelection {
    pub spec: String,
    pub effort: Option<ReasoningEffort>,
    pub inherited: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelRoles {
    pub main: RoleSelection,
    pub utility: RoleSelection,
}

impl ModelRoles {
    pub fn get(&self, role: ModelRole) -> &RoleSelection {
        match role {
            ModelRole::Main => &self.main,
            ModelRole::Utility => &self.utility,
        }
    }
}

impl ModelManager {
    fn configured_effort(
        &self,
        spec: &str,
        effort: Option<ReasoningEffort>,
    ) -> Option<ReasoningEffort> {
        let configured = split_model_spec(spec)
            .and_then(|(provider, id)| self.config.effective().model_config(provider, id));
        effort.filter(|_| configured.and_then(|model| model.reasoning) != Some(false))
    }

    pub fn resolve_role(
        &self,
        role: ModelRole,
        main: &str,
        effort: Option<ReasoningEffort>,
    ) -> RoleSelection {
        let binding = match role {
            ModelRole::Main => None,
            ModelRole::Utility => self.utility.as_ref(),
        };
        match binding {
            Some(config) => RoleSelection {
                spec: config.model.clone(),
                effort: self.configured_effort(&config.model, config.reasoning_effort),
                inherited: false,
            },
            None => RoleSelection {
                spec: main.to_owned(),
                effort: self.configured_effort(main, effort),
                inherited: role != ModelRole::Main,
            },
        }
    }

    pub fn roles(&self, main: &str, effort: Option<ReasoningEffort>) -> ModelRoles {
        ModelRoles {
            main: self.resolve_role(ModelRole::Main, main, effort),
            utility: self.resolve_role(ModelRole::Utility, main, effort),
        }
    }

    pub fn subagent_models(&self, main: &str) -> Vec<SubagentModel> {
        let mut specs = self
            .config
            .effective()
            .subagent_models()
            .map(|(provider, model)| format!("{provider}::{model}"))
            .collect::<Vec<_>>();
        if specs.is_empty() {
            specs.push(main.to_owned());
        }
        specs
            .into_iter()
            .map(|model| {
                let reasoning_efforts = split_model_spec(&model)
                    .map(|(provider, id)| {
                        let cfg = self.config.effective().model_config(provider, id);
                        let cat = self.catalog.find_model_metadata(provider, id);
                        reasoning(cfg, cat).1
                    })
                    .unwrap_or_default();
                let compaction = self.compaction_config(&model);
                let mut options = self.model_options(&model, None);
                options.max_output_tokens = compaction.max_output_tokens;
                SubagentModel {
                    display_name: self.model_display_name(&model),
                    model,
                    reasoning_efforts,
                    options,
                    compaction,
                }
            })
            .collect()
    }

    pub fn set_subagent_model(
        &mut self,
        provider: &str,
        model: &str,
        allowed: bool,
    ) -> Result<(), String> {
        let (provider, model) = (provider.trim(), model.trim());
        if provider.is_empty() || provider.contains("::") || model.is_empty() {
            return Err("Invalid provider or model ID".into());
        }
        self.config.update_global_then(
            |config| {
                let provider = config.providers.entry(provider.to_owned()).or_default();
                provider
                    .models
                    .entry(model.to_owned())
                    .or_default()
                    .subagent = Some(allowed);
                Ok(())
            },
            || Ok(()),
        )?;
        self.refresh_router();
        Ok(())
    }

    pub fn select_model(
        &mut self,
        spec: &str,
        effort: Option<ReasoningEffort>,
    ) -> Result<(), String> {
        self.select_role_with(ModelRole::Main, Some(spec), effort, || Ok(()))
    }

    pub(crate) fn select_role_with(
        &mut self,
        role: ModelRole,
        spec: Option<&str>,
        effort: Option<ReasoningEffort>,
        commit: impl FnOnce() -> Result<(), String>,
    ) -> Result<(), String> {
        let spec = spec.map(str::trim);
        if spec == Some("") {
            return Err("model cannot be empty".into());
        }
        if spec.is_none() && (role == ModelRole::Main || effort.is_some()) {
            return Err("only Utility can follow Main, including its effort".into());
        }
        let effort = spec.and_then(|model| self.configured_effort(model, effort));
        let binding = spec.map(|model| RoleConfig {
            model: model.to_owned(),
            reasoning_effort: effort,
        });
        self.config.update_global_then(
            |config| {
                match role {
                    ModelRole::Main => {
                        config.model = spec.map(str::to_owned);
                        config.reasoning_effort = effort;
                    }
                    ModelRole::Utility => config.utility = binding.clone(),
                }
                Ok(())
            },
            commit,
        )?;
        match role {
            ModelRole::Main => {}
            ModelRole::Utility => self.utility = binding,
        }
        self.refresh_router();
        Ok(())
    }
}

pub(super) fn rename_utility(utility: &mut Option<RoleConfig>, old: &str, new: &str) {
    if let Some(role) = utility
        && role.model == old
    {
        role.model = new.to_owned();
    }
}

pub(super) fn reasoning(
    cfg: Option<&ModelConfig>,
    catalog: Option<&CatalogModel>,
) -> (bool, Vec<ReasoningEffort>) {
    let mut efforts = cfg
        .and_then(|model| model.reasoning_efforts.clone())
        .or_else(|| catalog.map(|model| model.reasoning_efforts.clone()))
        .unwrap_or_default();
    let reasoning = cfg
        .and_then(|model| model.reasoning)
        .or_else(|| catalog.map(|model| model.reasoning))
        .unwrap_or(!efforts.is_empty());
    if !reasoning {
        return (false, Vec::new());
    }
    if efforts.is_empty() {
        efforts = vec![
            ReasoningEffort::Off,
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
        ];
    }
    (reasoning, efforts)
}
