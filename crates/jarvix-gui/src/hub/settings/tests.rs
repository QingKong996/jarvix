use super::*;
use jarvix_transport::{
    ReasoningEffort,
    models::{ModelRoles, RoleSelection},
};

#[test]
fn utility_role_follows_main_until_explicitly_overridden_and_again_after_reset() {
    let main = RoleSelection {
        spec: "test::base".into(),
        effort: None,
        inherited: false,
    };
    let mut models = ModelsSnapshot {
        roles: ModelRoles {
            main: main.clone(),
            utility: RoleSelection {
                inherited: true,
                ..main
            },
        },
        models: vec![],
        providers: vec![],
        catalog_stale: false,
    };
    let high = Some(ReasoningEffort::High);
    preview_role(
        &mut models,
        &SettingsAction::SwitchRole(ModelRole::Main, "test::new".into(), high),
    );
    assert_eq!(models.roles.utility.spec, "test::new");
    assert_eq!(models.roles.utility.effort, high);
    assert!(models.roles.utility.inherited);
    preview_role(
        &mut models,
        &SettingsAction::SwitchRole(ModelRole::Utility, "test::small".into(), None),
    );
    assert!(!models.roles.utility.inherited);
    preview_role(
        &mut models,
        &SettingsAction::Effort(ModelRole::Main, Some(ReasoningEffort::Low)),
    );
    assert_eq!(models.roles.utility.spec, "test::small");
    assert_eq!(models.roles.utility.effort, None);
    preview_role(&mut models, &SettingsAction::ResetRole(ModelRole::Utility));
    assert!(models.roles.utility.inherited);
    assert_eq!(models.roles.utility.spec, "test::new");
    assert_eq!(models.roles.utility.effort, Some(ReasoningEffort::Low));
}
