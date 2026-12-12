#[cfg(test)]
mod tests;

use std::{
    collections::HashSet,
    env, fs,
    path::{Component, Path, PathBuf},
};

use jarvix_core::{Core, Message, SystemMessage};
use serde_json::Value;
use tracing::warn;

use crate::{
    apply_patch::{APPLY_PATCH_TOOL, patch_target_paths},
    shell::EXEC_COMMAND_TOOL,
};

const AGENTS_FILENAME: &str = "AGENTS.md";
const AGENTS_HOME_ENV: &str = "AGENTS_HOME";
const JARVIX_HOME_ENV: &str = "JARVIX_HOME";
const AGENTS_DIR: &str = ".agents";
const JARVIX_DIR: &str = ".jarvix";
const TAG_PREFIX: &str = "<agents_instructions path=";
const TAG_CLOSE: &str = "\n</agents_instructions>";
const REMOVED_SUFFIX: &str = " status=\"removed\" />";
const UPDATED_SUFFIX: &str = " status=\"updated\">\n";

#[derive(Debug, Clone, Default)]
pub(crate) struct AgentsDirs {
    pub(crate) agents_home: Option<PathBuf>,
    pub(crate) jarvix_home: Option<PathBuf>,
}

impl AgentsDirs {
    pub(crate) fn default_locations() -> Self {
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
}

#[derive(Debug, Clone)]
struct TrackedAgent {
    key: String,
    path: PathBuf,
    content: String,
}

#[derive(Debug, Clone)]
pub(crate) struct AgentsTracker {
    cwd: PathBuf,
    project_root: PathBuf,
    dirs: AgentsDirs,
    tracked: Vec<TrackedAgent>,
}

impl AgentsTracker {
    pub(crate) fn new(cwd: PathBuf, dirs: AgentsDirs) -> Self {
        let cwd = clean_path(&cwd);
        let project_root = find_project_root(&cwd);
        Self {
            cwd,
            project_root,
            dirs,
            tracked: Vec::new(),
        }
    }

    pub(crate) fn from_history(cwd: PathBuf, dirs: AgentsDirs, history: &[Message]) -> Self {
        let mut tracker = Self::new(cwd, dirs);
        for message in history {
            let Message::System(system) = message else {
                continue;
            };
            match parse_injected_prompt(&system.text) {
                Some(ParsedPrompt::Loaded { path, content })
                | Some(ParsedPrompt::Updated { path, content }) => {
                    let key = path_key(&path);
                    if let Some(existing) = tracker.tracked.iter_mut().find(|item| item.key == key)
                    {
                        existing.content = content;
                    } else {
                        tracker.tracked.push(TrackedAgent { key, path, content });
                    }
                }
                Some(ParsedPrompt::Removed { path }) => {
                    let key = path_key(&path);
                    tracker.tracked.retain(|item| item.key != key);
                }
                None => {}
            }
        }
        tracker
    }

    pub(crate) fn dirs(&self) -> &AgentsDirs {
        &self.dirs
    }

    pub(crate) fn snapshot_messages(&mut self) -> Vec<SystemMessage> {
        let mut candidates = self.base_candidates();
        let mut seen: HashSet<String> = candidates.iter().map(|path| path_key(path)).collect();
        for tracked in &self.tracked {
            if seen.insert(tracked.key.clone()) {
                candidates.push(tracked.path.clone());
            }
        }
        let mut reserved_contents = HashSet::new();
        let mut desired = Vec::new();
        for path in candidates {
            let Some(content) = read_agents_file(&path) else {
                continue;
            };
            let normalized = normalize_content(&content);
            if reserved_contents.insert(normalized) {
                desired.push(TrackedAgent {
                    key: path_key(&path),
                    path,
                    content,
                });
            }
        }
        let messages = desired
            .iter()
            .map(|item| SystemMessage::text(format_loaded(&item.path, &item.content)))
            .collect();
        self.tracked = desired;
        messages
    }

    pub(crate) fn sync_changes(&mut self, core: &Core) {
        let mut candidates = self.base_candidates();
        let mut seen: HashSet<String> = candidates.iter().map(|path| path_key(path)).collect();
        for tracked in &self.tracked {
            if seen.insert(tracked.key.clone()) {
                candidates.push(tracked.path.clone());
            }
        }

        let disk_present: Vec<DiskCandidate> = candidates
            .into_iter()
            .filter_map(|path| {
                let content = read_agents_file(&path)?;
                let normalized = normalize_content(&content);
                Some(DiskCandidate {
                    key: path_key(&path),
                    path,
                    content,
                    normalized,
                })
            })
            .collect();

        let mut reserved_contents = HashSet::new();
        let mut kept_unchanged = HashSet::new();
        for candidate in &disk_present {
            let unchanged = self.tracked.iter().any(|item| {
                item.key == candidate.key
                    && normalize_content(&item.content) == candidate.normalized
            });
            if unchanged && reserved_contents.insert(candidate.normalized.clone()) {
                kept_unchanged.insert(candidate.key.clone());
            }
        }

        let mut desired = Vec::new();
        for candidate in disk_present {
            if kept_unchanged.contains(&candidate.key)
                || reserved_contents.insert(candidate.normalized.clone())
            {
                desired.push(candidate);
            }
        }

        let desired_keys: HashSet<&str> = desired.iter().map(|item| item.key.as_str()).collect();
        let mut removed_indices = Vec::new();
        for (index, item) in self.tracked.iter().enumerate() {
            if !desired_keys.contains(item.key.as_str()) {
                let prompt = format_removed(&item.path);
                if core.inject_system(prompt).is_ok() {
                    removed_indices.push(index);
                }
            }
        }
        for index in removed_indices.into_iter().rev() {
            self.tracked.remove(index);
        }

        for candidate in desired {
            let existing_pos = self
                .tracked
                .iter()
                .position(|item| item.key == candidate.key);
            match existing_pos {
                None => {
                    let prompt = format_loaded(&candidate.path, &candidate.content);
                    if core.inject_system(prompt).is_ok() {
                        self.tracked.push(TrackedAgent {
                            key: candidate.key,
                            path: candidate.path,
                            content: candidate.content,
                        });
                    }
                }
                Some(index)
                    if normalize_content(&self.tracked[index].content) != candidate.normalized =>
                {
                    let prompt = format_updated(&candidate.path, &candidate.content);
                    if core.inject_system(prompt).is_ok() {
                        self.tracked[index].content = candidate.content;
                    }
                }
                Some(_) => {}
            }
        }
    }

    pub(crate) fn observe_tool_call(&mut self, core: &Core, name: &str, arguments: &Value) {
        match name {
            APPLY_PATCH_TOOL => {
                if let Some(input) = arguments.get("input").and_then(Value::as_str) {
                    for path in patch_target_paths(input) {
                        self.observe_path(core, &path, false);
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
                    self.observe_path(core, Path::new(dir), true);
                }
            }
            _ => {}
        }
    }

    pub(crate) fn observe_path(&mut self, core: &Core, raw: &Path, is_dir: bool) {
        let full = if raw.is_absolute() {
            raw.to_path_buf()
        } else {
            self.cwd.join(raw)
        };
        let target_dir = if is_dir || full.is_dir() {
            full
        } else {
            let Some(parent) = full.parent() else {
                return;
            };
            parent.to_path_buf()
        };
        let normalized_dir = clean_path(&target_dir);
        let Some(children) = descendant_components(&self.cwd, &normalized_dir) else {
            return;
        };

        let mut cursor = self.cwd.clone();
        for component in children {
            cursor.push(component);
            let candidate = cursor.join(AGENTS_FILENAME);
            let key = path_key(&candidate);
            if self.tracked.iter().any(|item| item.key == key) {
                continue;
            }
            if let Some(content) = read_agents_file(&candidate) {
                let normalized = normalize_content(&content);
                if self
                    .tracked
                    .iter()
                    .any(|item| normalize_content(&item.content) == normalized)
                {
                    continue;
                }
                let prompt = format_loaded(&candidate, &content);
                if core.inject_system(prompt).is_ok() {
                    self.tracked.push(TrackedAgent {
                        key,
                        path: candidate,
                        content,
                    });
                }
            }
        }
    }

    fn base_candidates(&self) -> Vec<PathBuf> {
        let mut raw = Vec::new();
        if let Some(dir) = &self.dirs.agents_home {
            raw.push(clean_path(dir).join(AGENTS_FILENAME));
        }
        if let Some(dir) = &self.dirs.jarvix_home {
            raw.push(clean_path(dir).join(AGENTS_FILENAME));
        }

        let mut chain = Vec::new();
        let mut cursor = self.cwd.as_path();
        loop {
            chain.push(cursor.join(AGENTS_FILENAME));
            if path_key(cursor) == path_key(&self.project_root) {
                break;
            }
            let Some(parent) = cursor.parent() else {
                break;
            };
            cursor = parent;
        }
        chain.reverse();
        raw.extend(chain);

        let mut deduped = Vec::new();
        let mut seen = HashSet::new();
        for path in raw {
            if seen.insert(path_key(&path)) {
                deduped.push(path);
            }
        }
        deduped
    }
}

struct DiskCandidate {
    key: String,
    path: PathBuf,
    content: String,
    normalized: String,
}

enum ParsedPrompt {
    Loaded { path: PathBuf, content: String },
    Updated { path: PathBuf, content: String },
    Removed { path: PathBuf },
}

fn format_loaded(path: &Path, content: &str) -> String {
    let encoded = encode_path(path);
    format!("{TAG_PREFIX}{encoded}>\n{content}{TAG_CLOSE}")
}

fn format_updated(path: &Path, content: &str) -> String {
    let encoded = encode_path(path);
    format!("{TAG_PREFIX}{encoded}{UPDATED_SUFFIX}{content}{TAG_CLOSE}")
}

fn format_removed(path: &Path) -> String {
    let encoded = encode_path(path);
    format!("{TAG_PREFIX}{encoded}{REMOVED_SUFFIX}")
}

fn encode_path(path: &Path) -> String {
    let display = strip_verbatim_prefix(path).display().to_string();
    serde_json::to_string(&display).unwrap_or_else(|_| format!("{display:?}"))
}

fn parse_injected_prompt(text: &str) -> Option<ParsedPrompt> {
    let rest = text.strip_prefix(TAG_PREFIX)?;
    let mut stream = serde_json::Deserializer::from_str(rest).into_iter::<String>();
    let raw_path = stream.next()?.ok()?;
    let after_path = &rest[stream.byte_offset()..];
    let path = clean_path(Path::new(&raw_path));

    if after_path == REMOVED_SUFFIX {
        return Some(ParsedPrompt::Removed { path });
    }
    if let Some(body) = after_path
        .strip_prefix(UPDATED_SUFFIX)
        .and_then(|body| body.strip_suffix(TAG_CLOSE))
    {
        return Some(ParsedPrompt::Updated {
            path,
            content: body.to_owned(),
        });
    }
    if let Some(body) = after_path
        .strip_prefix(">\n")
        .and_then(|body| body.strip_suffix(TAG_CLOSE))
    {
        return Some(ParsedPrompt::Loaded {
            path,
            content: body.to_owned(),
        });
    }
    None
}

fn normalize_content(content: &str) -> String {
    content
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .trim()
        .to_owned()
}

fn find_project_root(cwd: &Path) -> PathBuf {
    for ancestor in cwd.ancestors() {
        if ancestor.join(".git").exists() {
            return ancestor.to_path_buf();
        }
    }
    cwd.to_path_buf()
}

fn read_agents_file(path: &Path) -> Option<String> {
    if !path.is_file() {
        return None;
    }
    match fs::read_to_string(path) {
        Ok(content) if !content.trim().is_empty() => Some(content),
        Ok(_) => None,
        Err(error) => {
            warn!("failed to read {}: {error}", path.display());
            None
        }
    }
}

fn descendant_components(base: &Path, target: &Path) -> Option<Vec<std::ffi::OsString>> {
    let base_parts: Vec<_> = base.components().collect();
    let target_parts: Vec<_> = target.components().collect();
    if target_parts.len() <= base_parts.len() {
        return None;
    }
    for (left, right) in base_parts.iter().zip(target_parts.iter()) {
        if !components_equal(left, right) {
            return None;
        }
    }
    Some(
        target_parts[base_parts.len()..]
            .iter()
            .map(|part| part.as_os_str().to_os_string())
            .collect(),
    )
}

fn components_equal(left: &Component<'_>, right: &Component<'_>) -> bool {
    #[cfg(windows)]
    {
        left.as_os_str()
            .to_string_lossy()
            .eq_ignore_ascii_case(&right.as_os_str().to_string_lossy())
    }
    #[cfg(not(windows))]
    {
        left == right
    }
}

fn clean_path(path: &Path) -> PathBuf {
    let mut tail = Vec::new();
    let mut cursor = path;
    let resolved_base = loop {
        if cursor.exists() {
            let canonical = fs::canonicalize(cursor).unwrap_or_else(|_| cursor.to_path_buf());
            break strip_verbatim_prefix(&canonical);
        }
        if let Some(name) = cursor.file_name() {
            tail.push(name.to_os_string());
        }
        match cursor.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => cursor = parent,
            _ => break strip_verbatim_prefix(path),
        }
    };
    let mut out = resolved_base;
    for part in tail.into_iter().rev() {
        out.push(part);
    }
    normalize_lexically(&out)
}

fn normalize_lexically(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn path_key(path: &Path) -> String {
    let cleaned = clean_path(path);
    let text = cleaned.to_string_lossy();
    #[cfg(windows)]
    {
        text.replace('/', "\\")
            .trim_end_matches('\\')
            .to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        if text == "/" {
            "/".into()
        } else {
            text.trim_end_matches('/').to_owned()
        }
    }
}

fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        let text = path.to_string_lossy();
        if let Some(stripped) = text.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{stripped}"));
        }
        if let Some(stripped) = text.strip_prefix(r"\\?\") {
            return PathBuf::from(stripped);
        }
    }
    path.to_path_buf()
}
