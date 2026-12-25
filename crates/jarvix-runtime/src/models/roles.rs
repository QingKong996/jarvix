use super::{ModelManager, ReasoningEffort};
use crate::config::RoleConfig;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelRole {
    Main,
    Utility,
    Subagent,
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
    pub subagent: RoleSelection,
}

impl ModelRoles {
    pub fn get(&self, role: ModelRole) -> &RoleSelection {
        match role {
            ModelRole::Main => &self.main,
            ModelRole::Utility => &self.utility,
            ModelRole::Subagent => &self.subagent,
        }
    }
}

impl ModelManager {
    pub fn resolve_role(
        &self,
        role: ModelRole,
        main: &str,
        effort: Option<ReasoningEffort>,
    ) -> RoleSelection {
        let binding = match role {
            ModelRole::Main => None,
            ModelRole::Utility => self.utility.as_ref(),
            ModelRole::Subagent => self.subagent.as_ref(),
        };
        match binding {
            Some(config) => RoleSelection {
                spec: config.model.clone(),
                effort: config.reasoning_effort,
                inherited: false,
            },
            None => RoleSelection {
                spec: main.to_owned(),
                effort,
                inherited: role != ModelRole::Main,
            },
        }
    }

    pub fn roles(&self, main: &str, effort: Option<ReasoningEffort>) -> ModelRoles {
        ModelRoles {
            main: self.resolve_role(ModelRole::Main, main, effort),
            utility: self.resolve_role(ModelRole::Utility, main, effort),
            subagent: self.resolve_role(ModelRole::Subagent, main, effort),
        }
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
            return Err("only Utility and Subagent can follow Main, including its effort".into());
        }
        let binding = spec.map(|model| RoleConfig {
            model: model.to_owned(),
            reasoning_effort: effort,
        });
        self.config.update_global_then(
            |config| match role {
                ModelRole::Main => {
                    config.model = spec.map(str::to_owned);
                    config.reasoning_effort = effort;
                }
                ModelRole::Utility => config.utility = binding.clone(),
                ModelRole::Subagent => config.subagent = binding.clone(),
            },
            commit,
        )?;
        match role {
            ModelRole::Main => {}
            ModelRole::Utility => self.utility = binding,
            ModelRole::Subagent => self.subagent = binding,
        }
        self.refresh_router();
        Ok(())
    }
}

pub(super) fn rename_roles(
    utility: &mut Option<RoleConfig>,
    subagent: &mut Option<RoleConfig>,
    old: &str,
    new: &str,
) {
    for role in [utility, subagent].into_iter().flatten() {
        if role.model == old {
            role.model = new.to_owned();
        }
    }
}
