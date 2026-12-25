use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

use crate::{Core, Message, SystemMessage};
use serde_json::Value;
const AGENTS_FILENAME: &str = "AGENTS.md";
const TAG_PREFIX: &str = "<agents_instructions path=";
const TAG_CLOSE: &str = "\n</agents_instructions>";
const REMOVED_SUFFIX: &str = " status=\"removed\" />";
const UPDATED_SUFFIX: &str = " status=\"updated\">\n";

pub trait InstructionSource {
    fn global_dirs(&self) -> Vec<&Path>;
    fn resolve(&self, path: &Path) -> PathBuf;
    fn is_dir(&self, path: &Path) -> bool;
    fn read(&self, path: &Path) -> Option<String>;
    fn tool_paths(&self, name: &str, arguments: &Value) -> Vec<(PathBuf, bool)>;
}
#[derive(Debug, Clone)]
struct TrackedAgent {
    key: String,
    path: PathBuf,
    content: String,
}

#[derive(Debug, Clone)]
pub struct AgentsTracker<S> {
    roots: Vec<PathBuf>,
    cwd: PathBuf,
    source: S,
    tracked: Vec<TrackedAgent>,
}

impl<S: InstructionSource> AgentsTracker<S> {
    pub fn new(cwd: PathBuf, source: S) -> Self {
        let cwd = source.resolve(&cwd);
        Self {
            roots: vec![cwd.clone()],
            cwd,
            source,
            tracked: Vec::new(),
        }
    }

    pub fn set_roots(&mut self, roots: Vec<PathBuf>) {
        self.roots = roots;
    }
    pub fn roots(&self) -> &[PathBuf] {
        &self.roots
    }
    pub fn from_history(cwd: PathBuf, source: S, history: &[Message]) -> Self {
        let mut tracker = Self::new(cwd, source);
        for message in history {
            let Message::System(system) = message else {
                continue;
            };
            match parse_injected_prompt(&tracker.source, &system.text) {
                Some(ParsedPrompt::Loaded { path, content })
                | Some(ParsedPrompt::Updated { path, content }) => {
                    let key = path_key(&tracker.source, &path);
                    if let Some(existing) = tracker.tracked.iter_mut().find(|item| item.key == key)
                    {
                        existing.content = content;
                    } else {
                        tracker.tracked.push(TrackedAgent { key, path, content });
                    }
                }
                Some(ParsedPrompt::Removed { path }) => {
                    let key = path_key(&tracker.source, &path);
                    tracker.tracked.retain(|item| item.key != key);
                }
                None => {}
            }
        }
        tracker
    }

    pub fn source(&self) -> &S {
        &self.source
    }

    fn allowed(&self, path: &Path) -> bool {
        let resolved = self.source.resolve(path);
        self.roots
            .iter()
            .any(|root| crate::within_workspace(&resolved, root))
            || self
                .source
                .global_dirs()
                .into_iter()
                .any(|dir| self.source.resolve(dir).join(AGENTS_FILENAME) == resolved)
    }

    pub fn current_instructions(&self) -> Option<String> {
        if !self.tracked.iter().any(|item| self.allowed(&item.path)) {
            return None;
        }
        Some(
            self.tracked
                .iter()
                .filter(|item| self.allowed(&item.path))
                .map(|item| format_loaded(&item.path, &item.content))
                .collect::<Vec<_>>()
                .join("\n\n"),
        )
    }

    pub fn snapshot_messages(&mut self) -> Vec<SystemMessage> {
        let mut candidates = self.base_candidates();
        let mut seen: HashSet<String> = candidates
            .iter()
            .map(|path| path_key(&self.source, path))
            .collect();
        for tracked in &self.tracked {
            if seen.insert(tracked.key.clone()) {
                candidates.push(tracked.path.clone());
            }
        }
        let mut reserved_contents = HashSet::new();
        let mut desired = Vec::new();
        for path in candidates {
            if !self.allowed(&path) {
                continue;
            }
            let Some(content) = self.source.read(&path) else {
                continue;
            };
            let normalized = normalize_content(&content);
            if reserved_contents.insert(normalized) {
                desired.push(TrackedAgent {
                    key: path_key(&self.source, &path),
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

    pub fn sync_changes(&mut self, core: &Core) {
        let mut candidates = self.base_candidates();
        let mut seen: HashSet<String> = candidates
            .iter()
            .map(|path| path_key(&self.source, path))
            .collect();
        for tracked in &self.tracked {
            if seen.insert(tracked.key.clone()) {
                candidates.push(tracked.path.clone());
            }
        }

        let disk_present: Vec<InstructionCandidate> = candidates
            .into_iter()
            .filter(|path| self.allowed(path))
            .filter_map(|path| {
                let content = self.source.read(&path)?;
                let normalized = normalize_content(&content);
                Some(InstructionCandidate {
                    key: path_key(&self.source, &path),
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

    pub fn observe_tool_call(&mut self, core: &Core, name: &str, arguments: &Value) {
        for (path, is_dir) in self.source.tool_paths(name, arguments) {
            self.observe_path(core, &path, is_dir);
        }
    }
    pub fn observe_path(&mut self, core: &Core, raw: &Path, is_dir: bool) {
        let full = if raw.is_absolute() {
            raw.to_path_buf()
        } else {
            self.cwd.join(raw)
        };
        let target_dir = if is_dir || self.source.is_dir(&full) {
            full
        } else {
            let Some(parent) = full.parent() else {
                return;
            };
            parent.to_path_buf()
        };
        let normalized_dir = self.source.resolve(&target_dir);
        let Some((root, children)) = self.roots.iter().find_map(|root| {
            descendant_components(root, &normalized_dir).map(|parts| (root, parts))
        }) else {
            return;
        };

        let mut cursor = root.clone();
        for component in children {
            cursor.push(component);
            let candidate = cursor.join(AGENTS_FILENAME);
            let key = path_key(&self.source, &candidate);
            if self.tracked.iter().any(|item| item.key == key) {
                continue;
            }
            if self.allowed(&candidate)
                && let Some(content) = self.source.read(&candidate)
            {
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
        let mut raw: Vec<_> = self
            .source
            .global_dirs()
            .into_iter()
            .map(|dir| self.source.resolve(dir).join(AGENTS_FILENAME))
            .collect();
        raw.extend(self.roots.iter().map(|root| root.join(AGENTS_FILENAME)));

        let mut deduped = Vec::new();
        let mut seen = HashSet::new();
        for path in raw {
            if seen.insert(path_key(&self.source, &path)) {
                deduped.push(path);
            }
        }
        deduped
    }
}

struct InstructionCandidate {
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

fn parse_injected_prompt(source: &impl InstructionSource, text: &str) -> Option<ParsedPrompt> {
    let rest = text.strip_prefix(TAG_PREFIX)?;
    let mut stream = serde_json::Deserializer::from_str(rest).into_iter::<String>();
    let raw_path = stream.next()?.ok()?;
    let after_path = &rest[stream.byte_offset()..];
    let path = source.resolve(Path::new(&raw_path));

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

use crate::descendant_components;

fn path_key(source: &impl InstructionSource, path: &Path) -> String {
    let cleaned = source.resolve(path);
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

pub fn strip_verbatim_prefix(path: &Path) -> PathBuf {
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
