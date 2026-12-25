mod io;

#[cfg(test)]
mod tests;

use std::{
    collections::{BTreeMap, HashSet},
    env,
    path::{Path, PathBuf},
};

use jarvix_core::{Core, Message, SystemMessage};
use serde_json::Value;

use self::io::{
    SkillInvocationPayload, clean_path, descendant_components, extract_dollar_mentions,
    format_skills_invoked, format_skills_update, load_disabled, parse_skills_update, path_key,
    read_skill_body, save_disabled, scan_skills_root,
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
    pub(super) content_key: String,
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
}

impl SkillsTracker {
    pub fn new(cwd: PathBuf, dirs: SkillsDirs) -> Self {
        let cwd = clean_path(&cwd);
        let disabled = load_disabled(&dirs);
        Self {
            roots: vec![cwd.clone()],
            cwd,
            dirs,
            lazy_dirs: Vec::new(),
            disabled,
            tracked: BTreeMap::new(),
        }
    }

    pub fn set_roots(&mut self, roots: Vec<PathBuf>) {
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
        self.discover_skills()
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
        let discovered = self.discover_skills();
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
        let mut bodies = Vec::with_capacity(matched.len());
        for (skill, mention) in &matched {
            let body = read_skill_body(&skill.path)?;
            let args = if matched.len() == 1 && mention.is_leading {
                mention.trailing
            } else {
                full_prompt
            };
            bodies.push((skill.name.as_str(), skill.path.as_path(), body, args));
        }
        let payloads: Vec<SkillInvocationPayload<'_>> = bodies
            .iter()
            .map(|(name, path, body, args)| SkillInvocationPayload {
                name,
                path,
                body,
                args,
            })
            .collect();
        let message = format_skills_invoked(&payloads);
        core.inject_system(message)
            .map_err(|error| error.to_string())
    }

    pub fn apply_entries(&mut self, core: &Core, entries: &[SkillEntry]) {
        let mut changed = false;
        for entry in entries {
            let currently_disabled = self.disabled.contains(&entry.name);
            let want_disabled = !entry.enabled;
            if currently_disabled != want_disabled {
                if want_disabled {
                    self.disabled.insert(entry.name.clone());
                } else {
                    self.disabled.remove(&entry.name);
                }
                changed = true;
            }
        }
        if !changed {
            return;
        }
        save_disabled(&self.dirs, &self.disabled);
        let session_started = !self.tracked.is_empty()
            || core
                .history()
                .iter()
                .any(|message| matches!(message, Message::User(_)));
        if session_started {
            self.sync_changes(core);
        }
    }

    pub fn sync_changes(&mut self, core: &Core) {
        let discovered = self.discover_skills();
        let mut desired: BTreeMap<String, &DiscoveredSkill> = BTreeMap::new();
        for (name, skill) in &discovered {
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
        let mut roots = self.base_skill_roots();
        let mut seen_roots: HashSet<String> = roots.iter().map(|dir| path_key(dir)).collect();
        for dir in &self.lazy_dirs {
            if seen_roots.insert(path_key(dir)) {
                roots.push(dir.clone());
            }
        }

        let mut by_name: BTreeMap<String, DiscoveredSkill> = BTreeMap::new();
        let mut seen_paths: HashSet<String> = HashSet::new();
        for root in roots {
            let global = [
                self.dirs.agents_home.as_ref(),
                self.dirs.jarvix_home.as_ref(),
            ]
            .into_iter()
            .flatten()
            .any(|dir| clean_path(dir).join(SKILLS_SUBDIR) == root);
            if !global && crate::project::resolve_path(&self.roots, &root).is_err() {
                continue;
            }
            for skill in scan_skills_root(&root) {
                if !seen_paths.insert(skill.path_key.clone()) {
                    continue;
                }
                by_name.insert(skill.name.clone(), skill);
            }
        }

        let mut reserved_contents = HashSet::new();
        let mut kept_unchanged = HashSet::new();
        for (name, skill) in &by_name {
            let unchanged = self.tracked.get(name).is_some_and(|prev| {
                skill.invocation.allows_model()
                    && prev.path_key == skill.path_key
                    && prev.description == skill.description
            });
            if unchanged && reserved_contents.insert(skill.content_key.clone()) {
                kept_unchanged.insert(name.clone());
            }
        }

        let mut deduped = BTreeMap::new();
        for (name, skill) in by_name {
            if kept_unchanged.contains(&name) || reserved_contents.insert(skill.content_key.clone())
            {
                deduped.insert(name, skill);
            }
        }
        deduped
    }

    fn base_skill_roots(&self) -> Vec<PathBuf> {
        let mut raw = Vec::new();
        if let Some(dir) = &self.dirs.agents_home {
            raw.push(clean_path(dir).join(SKILLS_SUBDIR));
        }
        if let Some(dir) = &self.dirs.jarvix_home {
            raw.push(clean_path(dir).join(SKILLS_SUBDIR));
        }
        for root in self.roots.iter().rev() {
            raw.push(root.join(AGENTS_DIR).join(SKILLS_SUBDIR));
            raw.push(root.join(JARVIX_DIR).join(SKILLS_SUBDIR));
        }

        let mut deduped = Vec::new();
        let mut seen = HashSet::new();
        for dir in raw {
            if seen.insert(path_key(&dir)) {
                deduped.push(dir);
            }
        }
        deduped
    }
}

pub fn is_skill_name_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_')
}

pub fn is_dollar_blocker(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || matches!(ch, '_' | '$' | '\\')
}
