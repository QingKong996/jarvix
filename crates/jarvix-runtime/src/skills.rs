mod io;

#[cfg(test)]
mod tests;

use std::{
    collections::{BTreeMap, HashSet},
    env,
    path::{Path, PathBuf},
    sync::Arc,
};

use jarvix_core::{Core, Message, SystemMessage};
use serde_json::Value;

use self::io::{
    DollarMention, SkillInvocationPayload, clean_path, descendant_components,
    extract_dollar_mentions, format_skills_invoked, format_skills_update, load_disabled,
    parse_skills_update, path_key, resolved_path_key, save_disabled, scan_skills_root,
};
use crate::{
    apply_patch::{APPLY_PATCH_TOOL, patch_target_paths},
    shell::EXEC_COMMAND_TOOL,
};

const SKILLS_SUBDIR: &str = "skills";
const SKILLS_STATE_FILE: &str = "skills.json";
const AGENTS_HOME_ENV: &str = "AGENTS_HOME";
const JARVIX_HOME_ENV: &str = "JARVIX_HOME";
const AGENTS_DIR: &str = ".agents";
const JARVIX_DIR: &str = ".jarvix";

#[derive(Debug, Clone, Default)]
pub struct SkillsDirs {
    pub agents_home: Option<PathBuf>,
    pub jarvix_home: Option<PathBuf>,
}

impl SkillsDirs {
    pub fn default_locations() -> Self {
        let home = env::home_dir();
        let agents_home = env::var_os(AGENTS_HOME_ENV)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| home.as_ref().map(|dir| dir.join(AGENTS_DIR)));
        let jarvix_home = env::var_os(JARVIX_HOME_ENV)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| home.map(|dir| dir.join(JARVIX_DIR)));
        Self {
            agents_home,
            jarvix_home,
        }
    }

    pub(super) fn state_file(&self) -> Option<PathBuf> {
        self.jarvix_home
            .as_ref()
            .map(|dir| clean_path(dir).join(SKILLS_STATE_FILE))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkillInvocation {
    AutoAndManual,
    ManualOnly,
    AutoOnly,
    None,
}

impl SkillInvocation {
    pub fn from_flags(model_invocable: bool, user_invocable: bool) -> Self {
        match (model_invocable, user_invocable) {
            (true, true) => Self::AutoAndManual,
            (false, true) => Self::ManualOnly,
            (true, false) => Self::AutoOnly,
            (false, false) => Self::None,
        }
    }

    pub fn allows_model(self) -> bool {
        matches!(self, Self::AutoAndManual | Self::AutoOnly)
    }

    pub fn allows_user(self) -> bool {
        matches!(self, Self::AutoAndManual | Self::ManualOnly)
    }

    pub fn tag(self) -> &'static str {
        match self {
            Self::AutoAndManual => "[auto+manual]",
            Self::ManualOnly => "[manual]",
            Self::AutoOnly => "[auto]",
            Self::None => "[none]",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillEntry {
    pub name: String,
    pub description: String,
    pub argument_hint: Option<String>,
    pub invocation: SkillInvocation,
    pub enabled: bool,
}

#[derive(Debug, Clone)]
pub(super) struct DiscoveredSkill {
    pub(super) name: String,
    pub(super) path: PathBuf,
    pub(super) path_key: String,
    pub(super) description: String,
    pub(super) argument_hint: Option<String>,
    pub(super) invocation: SkillInvocation,
    pub(super) body: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TrackedSkill {
    name: String,
    path: PathBuf,
    path_key: String,
    description: String,
}

pub(super) enum SkillChange {
    Enabled {
        name: String,
        path: PathBuf,
        description: String,
    },
    Updated {
        name: String,
        path: PathBuf,
        description: String,
    },
    Disabled {
        name: String,
        path: PathBuf,
    },
    Removed {
        name: String,
        path: PathBuf,
    },
}

pub(super) enum ParsedSkillEvent {
    Enabled {
        name: String,
        path: PathBuf,
        description: String,
    },
    Updated {
        name: String,
        path: PathBuf,
        description: String,
    },
    Disabled {
        name: String,
    },
    Removed {
        name: String,
    },
}

#[derive(Debug, Clone)]
pub struct SkillsTracker {
    roots: Vec<PathBuf>,
    cwd: PathBuf,
    dirs: SkillsDirs,
    lazy_dirs: Vec<PathBuf>,
    disabled: HashSet<String>,
    tracked: BTreeMap<String, TrackedSkill>,
    synced_entries: Option<Arc<[SkillEntry]>>,
}

impl SkillsTracker {
    pub fn new(cwd: PathBuf, dirs: SkillsDirs) -> Self {
        let cwd = clean_path(&cwd);
        let mut tracker = Self {
            roots: vec![cwd.clone()],
            cwd,
            dirs,
            lazy_dirs: Vec::new(),
            disabled: HashSet::new(),
            tracked: BTreeMap::new(),
            synced_entries: None,
        };
        tracker.reload_preferences();
        tracker
    }

    pub(crate) fn reload_preferences(&mut self) {
        let Some(path) = self.dirs.state_file() else {
            return;
        };
        match load_disabled(&path) {
            Ok((_, disabled)) if self.disabled != disabled => {
                self.disabled = disabled;
                self.synced_entries = None;
            }
            Ok(_) => {}
            Err(error) => tracing::warn!("{error}"),
        }
    }

    pub fn set_roots(&mut self, roots: Vec<PathBuf>) {
        self.synced_entries = None;
        self.roots = roots;
        self.lazy_dirs.clear();
        let paths: Vec<_> = self.tracked.values().map(|s| s.path.clone()).collect();
        for path in paths {
            self.record_lazy_dir_for_skill(&path);
        }
    }
    pub fn roots(&self) -> &[PathBuf] {
        &self.roots
    }
    pub fn from_history(cwd: PathBuf, dirs: SkillsDirs, history: &[Message]) -> Self {
        let mut tracker = Self::new(cwd, dirs);
        for message in history {
            let Message::System(system) = message else {
                continue;
            };
            for parsed in parse_skills_update(&system.text) {
                match parsed {
                    ParsedSkillEvent::Enabled {
                        name,
                        path,
                        description,
                    }
                    | ParsedSkillEvent::Updated {
                        name,
                        path,
                        description,
                    } => {
                        let path_key = path_key(&path);
                        tracker.record_lazy_dir_for_skill(&path);
                        tracker.tracked.insert(
                            name.clone(),
                            TrackedSkill {
                                name,
                                path,
                                path_key,
                                description,
                            },
                        );
                    }
                    ParsedSkillEvent::Disabled { name } | ParsedSkillEvent::Removed { name } => {
                        tracker.tracked.remove(&name);
                    }
                }
            }
        }
        tracker
    }

    pub fn dirs(&self) -> &SkillsDirs {
        &self.dirs
    }

    pub fn snapshot_messages(&mut self) -> Vec<SystemMessage> {
        self.synced_entries = None;
        let discovered = self.discover_skills();
        let mut desired: BTreeMap<String, TrackedSkill> = BTreeMap::new();
        let mut changes = Vec::new();
        for (name, skill) in discovered {
            if !self.disabled.contains(&name) && skill.invocation.allows_model() {
                changes.push(SkillChange::Enabled {
                    name: skill.name.clone(),
                    path: skill.path.clone(),
                    description: skill.description.clone(),
                });
                desired.insert(
                    name,
                    TrackedSkill {
                        name: skill.name,
                        path: skill.path,
                        path_key: skill.path_key,
                        description: skill.description,
                    },
                );
            }
        }
        self.tracked = desired;
        if changes.is_empty() {
            Vec::new()
        } else {
            vec![SystemMessage::text(format_skills_update(&changes))]
        }
    }

    pub fn list_entries(&self) -> Vec<SkillEntry> {
        self.entries(self.discover_skills())
    }

    pub(crate) fn refresh_entries(&mut self) -> Arc<[SkillEntry]> {
        self.update_entries(self.discover_skills()).clone()
    }

    fn update_entries(
        &mut self,
        discovered: BTreeMap<String, DiscoveredSkill>,
    ) -> &Arc<[SkillEntry]> {
        let entries = self.entries(discovered);
        let current = self.synced_entries.get_or_insert_default();
        if current.as_ref() != entries {
            *current = entries.into();
        }
        current
    }

    pub(crate) fn synced_entries(&self) -> Option<Arc<[SkillEntry]>> {
        self.synced_entries.clone()
    }

    fn entries(&self, discovered: BTreeMap<String, DiscoveredSkill>) -> Vec<SkillEntry> {
        discovered
            .into_values()
            .map(|skill| SkillEntry {
                enabled: !self.disabled.contains(&skill.name),
                name: skill.name,
                description: skill.description,
                argument_hint: skill.argument_hint,
                invocation: skill.invocation,
            })
            .collect()
    }

    pub fn inject_prompt_invocations(&self, core: &Core, prompt: &str) -> Result<(), String> {
        let mentions = extract_dollar_mentions(prompt);
        if mentions.is_empty() {
            return Ok(());
        }
        self.inject_mentions(core, prompt, mentions, &self.discover_skills())
    }

    pub(crate) fn prepare_prompt(&mut self, core: &Core, prompt: &str) -> Result<(), String> {
        self.reload_preferences();
        let discovered = self.discover_skills();
        self.sync_discovered(core, &discovered);
        self.inject_mentions(core, prompt, extract_dollar_mentions(prompt), &discovered)?;
        self.update_entries(discovered);
        Ok(())
    }

    fn inject_mentions(
        &self,
        core: &Core,
        prompt: &str,
        mentions: Vec<DollarMention<'_>>,
        discovered: &BTreeMap<String, DiscoveredSkill>,
    ) -> Result<(), String> {
        let mut seen = HashSet::new();
        let mut matched = Vec::new();
        for mention in mentions {
            let Some(skill) = discovered
                .get(mention.name)
                .or_else(|| {
                    discovered
                        .values()
                        .find(|skill| skill.name.eq_ignore_ascii_case(mention.name))
                })
                .filter(|skill| {
                    !self.disabled.contains(&skill.name) && skill.invocation.allows_user()
                })
            else {
                continue;
            };
            if seen.insert(skill.name.as_str()) {
                matched.push((skill, mention));
            }
        }
        if matched.is_empty() {
            return Ok(());
        }
        let full_prompt = prompt.trim();
        let payloads: Vec<_> = matched
            .iter()
            .map(|(skill, mention)| SkillInvocationPayload {
                name: &skill.name,
                path: &skill.path,
                body: &skill.body,
                args: if matched.len() == 1 && mention.is_leading {
                    mention.trailing
                } else {
                    full_prompt
                },
            })
            .collect();
        let message = format_skills_invoked(&payloads);
        core.inject_system(message)
            .map_err(|error| error.to_string())
    }

    pub fn apply_entries(&mut self, core: &Core, entries: &[SkillEntry]) {
        if let Err(error) = self.try_apply_entries(core, entries) {
            tracing::warn!("{error}");
        }
    }

    pub(crate) fn try_apply_entries(
        &mut self,
        core: &Core,
        entries: &[SkillEntry],
    ) -> Result<(), String> {
        let path = self.dirs.state_file();
        let (source, mut disabled) = match &path {
            Some(path) => load_disabled(path)?,
            None => (None, self.disabled.clone()),
        };
        let mut changed = false;
        for entry in entries {
            changed |= if entry.enabled {
                disabled.remove(&entry.name)
            } else {
                disabled.insert(entry.name.clone())
            };
        }
        if changed && let Some(path) = path {
            save_disabled(&path, source.as_deref(), &disabled)?;
        }
        if self.disabled == disabled {
            return Ok(());
        }
        self.disabled = disabled;
        self.synced_entries = None;
        let session_started = !self.tracked.is_empty()
            || core
                .history_snapshot()
                .iter()
                .any(|message| matches!(message, Message::User(_)));
        if session_started {
            self.sync_changes(core);
        }
        Ok(())
    }

    pub fn sync_changes(&mut self, core: &Core) {
        let discovered = self.discover_skills();
        self.sync_discovered(core, &discovered);
        self.update_entries(discovered);
    }

    fn sync_discovered(&mut self, core: &Core, discovered: &BTreeMap<String, DiscoveredSkill>) {
        let mut desired: BTreeMap<String, &DiscoveredSkill> = BTreeMap::new();
        for (name, skill) in discovered {
            if !self.disabled.contains(name) && skill.invocation.allows_model() {
                desired.insert(name.clone(), skill);
            }
        }

        let mut changes = Vec::new();
        for (name, tracked) in &self.tracked {
            if !desired.contains_key(name) {
                if discovered.contains_key(name) {
                    changes.push(SkillChange::Disabled {
                        name: name.clone(),
                        path: tracked.path.clone(),
                    });
                } else {
                    changes.push(SkillChange::Removed {
                        name: name.clone(),
                        path: tracked.path.clone(),
                    });
                }
            }
        }
        for (name, skill) in &desired {
            match self.tracked.get(name) {
                None => changes.push(SkillChange::Enabled {
                    name: name.clone(),
                    path: skill.path.clone(),
                    description: skill.description.clone(),
                }),
                Some(prev)
                    if prev.path_key != skill.path_key || prev.description != skill.description =>
                {
                    changes.push(SkillChange::Updated {
                        name: name.clone(),
                        path: skill.path.clone(),
                        description: skill.description.clone(),
                    });
                }
                Some(_) => {}
            }
        }

        if changes.is_empty() {
            return;
        }

        let prompt = format_skills_update(&changes);
        if core.inject_system(prompt).is_ok() {
            self.tracked = desired
                .into_iter()
                .map(|(name, skill)| {
                    (
                        name,
                        TrackedSkill {
                            name: skill.name.clone(),
                            path: skill.path.clone(),
                            path_key: skill.path_key.clone(),
                            description: skill.description.clone(),
                        },
                    )
                })
                .collect();
        }
    }

    pub fn observe_tool_call(&mut self, core: &Core, name: &str, arguments: &Value) {
        let mut added_dir = false;
        match name {
            APPLY_PATCH_TOOL => {
                if let Some(input) = arguments.get("input").and_then(Value::as_str) {
                    for path in patch_target_paths(input) {
                        added_dir |= self.record_descendant_dirs(&path, false);
                    }
                }
            }
            EXEC_COMMAND_TOOL => {
                if let Some(dir) = arguments
                    .get("working_dir")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|dir| !dir.is_empty())
                {
                    added_dir |= self.record_descendant_dirs(Path::new(dir), true);
                }
            }
            _ => {}
        }
        if added_dir {
            self.sync_changes(core);
        }
    }

    fn record_descendant_dirs(&mut self, raw: &Path, is_dir: bool) -> bool {
        let full = if raw.is_absolute() {
            raw.to_path_buf()
        } else {
            self.cwd.join(raw)
        };
        let target_dir = if is_dir || full.is_dir() {
            full
        } else {
            let Some(parent) = full.parent() else {
                return false;
            };
            parent.to_path_buf()
        };
        let normalized_dir = clean_path(&target_dir);
        let Some((root, children)) = self.roots.iter().find_map(|root| {
            descendant_components(root, &normalized_dir).map(|parts| (root, parts))
        }) else {
            return false;
        };

        let mut added = false;
        let mut cursor = root.clone();
        for component in children {
            cursor.push(component);
            for skills_dir in [
                cursor.join(AGENTS_DIR).join(SKILLS_SUBDIR),
                cursor.join(JARVIX_DIR).join(SKILLS_SUBDIR),
            ] {
                if skills_dir.is_dir() {
                    let key = path_key(&skills_dir);
                    if !self.lazy_dirs.iter().any(|dir| path_key(dir) == key) {
                        self.lazy_dirs.push(skills_dir);
                        added = true;
                    }
                }
            }
        }
        added
    }

    fn record_lazy_dir_for_skill(&mut self, skill_file: &Path) {
        let Some(skill_dir) = skill_file.parent() else {
            return;
        };
        let Some(skills_root) = skill_dir.parent() else {
            return;
        };
        let Some(scope_dir) = skills_root.parent().and_then(Path::parent) else {
            return;
        };
        if !self
            .roots
            .iter()
            .any(|r| descendant_components(r, &clean_path(scope_dir)).is_some())
        {
            return;
        }
        let cleaned = clean_path(skills_root);
        let key = path_key(&cleaned);
        if !self.lazy_dirs.iter().any(|dir| path_key(dir) == key) {
            self.lazy_dirs.push(cleaned);
        }
    }

    fn discover_skills(&self) -> BTreeMap<String, DiscoveredSkill> {
        let mut by_name: BTreeMap<String, DiscoveredSkill> = BTreeMap::new();
        let mut seen_paths: HashSet<String> = HashSet::new();
        for root in self.skill_roots() {
            for skill in scan_skills_root(&root) {
                if !seen_paths.insert(skill.path_key.clone()) {
                    continue;
                }
                by_name.insert(skill.name.clone(), skill);
            }
        }

        let mut reserved_contents = HashSet::new();
        let mut kept = HashSet::new();
        for (name, skill) in &by_name {
            let unchanged = self.tracked.get(name).is_some_and(|prev| {
                skill.invocation.allows_model()
                    && prev.path_key == skill.path_key
                    && prev.description == skill.description
            });
            if unchanged && reserved_contents.insert((&skill.description, &skill.body)) {
                kept.insert(name.clone());
            }
        }
        for (name, skill) in &by_name {
            if reserved_contents.insert((&skill.description, &skill.body)) {
                kept.insert(name.clone());
            }
        }
        by_name.retain(|name, _| kept.contains(name));
        by_name
    }

    fn skill_roots(&self) -> Vec<PathBuf> {
        let global = [
            self.dirs.agents_home.as_ref(),
            self.dirs.jarvix_home.as_ref(),
        ]
        .into_iter()
        .flatten()
        .map(|home| home.join(SKILLS_SUBDIR))
        .filter(|dir| dir.is_dir())
        .map(|dir| clean_path(&dir));
        let local = self
            .roots
            .iter()
            .rev()
            .flat_map(|root| {
                [
                    root.join(AGENTS_DIR).join(SKILLS_SUBDIR),
                    root.join(JARVIX_DIR).join(SKILLS_SUBDIR),
                ]
            })
            .chain(self.lazy_dirs.iter().cloned())
            .filter(|dir| dir.is_dir())
            .filter_map(|dir| crate::project::resolve_path(&self.roots, &dir).ok());
        let mut seen = HashSet::new();
        global
            .chain(local)
            .filter(|dir| seen.insert(resolved_path_key(dir)))
            .collect()
    }
}

pub fn is_skill_name_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_')
}

pub fn is_dollar_blocker(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || matches!(ch, '_' | '$' | '\\')
}
