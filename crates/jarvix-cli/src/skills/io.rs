use std::{
    collections::HashSet,
    fs,
    path::{Component, Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use tracing::warn;
use yaml_rust2::{Yaml, YamlLoader};

use super::{DiscoveredSkill, ParsedSkillEvent, SkillChange, SkillInvocation, SkillsDirs};

const SKILL_FILENAME: &str = "SKILL.md";
const BLOCK_OPEN: &str = "<skills_update>\n";
const BLOCK_CLOSE: &str = "\n</skills_update>";
const ITEM_PREFIX: &str = "<skill name=";
const ITEM_CLOSE: &str = "</skill>";
const INVOKED_BLOCK_OPEN: &str = "<skills_invoked>\n";
const INVOKED_BLOCK_CLOSE: &str = "\n</skills_invoked>";
const INVOKED_PREFIX: &str = "<skill_invoked name=";
const INVOKED_CLOSE: &str = "</skill_invoked>";
const ARGUMENTS_PLACEHOLDER: &str = "$ARGUMENTS";

pub(super) struct SkillInvocationPayload<'a> {
    pub(super) name: &'a str,
    pub(super) path: &'a Path,
    pub(super) body: &'a str,
    pub(super) args: &'a str,
}

pub(super) struct DollarMention<'a> {
    pub(super) name: &'a str,
    pub(super) trailing: &'a str,
    pub(super) is_leading: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct PersistedSkillState {
    #[serde(default)]
    disabled: Vec<String>,
}

pub(super) fn format_skills_update(changes: &[SkillChange]) -> String {
    let mut out = String::from(BLOCK_OPEN);
    for (index, change) in changes.iter().enumerate() {
        if index > 0 {
            out.push('\n');
        }
        match change {
            SkillChange::Enabled {
                name,
                path,
                description,
            } => {
                out.push_str(&format!(
                    "{ITEM_PREFIX}{} path={} status=\"enabled\">\n{description}\n{ITEM_CLOSE}",
                    encode_json_str(name),
                    encode_path(path),
                ));
            }
            SkillChange::Updated {
                name,
                path,
                description,
            } => {
                out.push_str(&format!(
                    "{ITEM_PREFIX}{} path={} status=\"updated\">\n{description}\n{ITEM_CLOSE}",
                    encode_json_str(name),
                    encode_path(path),
                ));
            }
            SkillChange::Disabled { name, path } => {
                out.push_str(&format!(
                    "{ITEM_PREFIX}{} path={} status=\"disabled\" />",
                    encode_json_str(name),
                    encode_path(path),
                ));
            }
            SkillChange::Removed { name, path } => {
                out.push_str(&format!(
                    "{ITEM_PREFIX}{} path={} status=\"removed\" />",
                    encode_json_str(name),
                    encode_path(path),
                ));
            }
        }
    }
    out.push_str(BLOCK_CLOSE);
    out
}

pub(super) fn format_skills_invoked(invocations: &[SkillInvocationPayload<'_>]) -> String {
    let mut out = String::from(INVOKED_BLOCK_OPEN);
    for (index, item) in invocations.iter().enumerate() {
        if index > 0 {
            out.push('\n');
        }
        let rendered = if item.body.contains(ARGUMENTS_PLACEHOLDER) {
            item.body.replace(ARGUMENTS_PLACEHOLDER, item.args)
        } else {
            item.body.to_owned()
        };
        let rendered = rendered.trim();
        if rendered.is_empty() {
            out.push_str(&format!(
                "{INVOKED_PREFIX}{} path={} />",
                encode_json_str(item.name),
                encode_path(item.path),
            ));
        } else {
            out.push_str(&format!(
                "{INVOKED_PREFIX}{} path={}>\n{rendered}\n{INVOKED_CLOSE}",
                encode_json_str(item.name),
                encode_path(item.path),
            ));
        }
    }
    out.push_str(INVOKED_BLOCK_CLOSE);
    out
}

pub(super) fn extract_dollar_mentions(prompt: &str) -> Vec<DollarMention<'_>> {
    let trimmed = prompt.trim();
    let mut mentions = Vec::new();
    let mut prev: Option<char> = None;
    for (idx, ch) in trimmed.char_indices() {
        if ch == '$' && !prev.is_some_and(super::is_dollar_blocker) {
            let name_start = idx + '$'.len_utf8();
            let rest = &trimmed[name_start..];
            let name_len = rest
                .char_indices()
                .find(|(_, c)| !super::is_skill_name_char(*c))
                .map_or(rest.len(), |(pos, _)| pos);
            if name_len > 0 {
                let name = &rest[..name_len];
                let trailing = rest[name_len..].trim();
                mentions.push(DollarMention {
                    name,
                    trailing,
                    is_leading: idx == 0,
                });
            }
        }
        prev = Some(ch);
    }
    mentions
}

pub(super) fn read_skill_body(path: &Path) -> Result<String, String> {
    let raw = fs::read_to_string(path)
        .map_err(|error| format!("failed to read {}: {error}", path.display()))?;
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let stripped = normalized.trim_start_matches('\u{feff}');
    let (_, body) = split_frontmatter(stripped)
        .ok_or_else(|| format!("missing frontmatter in {}", path.display()))?;
    Ok(body.trim().to_owned())
}

pub(super) fn parse_skills_update(text: &str) -> Vec<ParsedSkillEvent> {
    let Some(body) = text
        .strip_prefix(BLOCK_OPEN)
        .and_then(|rest| rest.strip_suffix(BLOCK_CLOSE))
    else {
        return Vec::new();
    };

    let mut events = Vec::new();
    let mut rest = body;
    while !rest.is_empty() {
        rest = rest.trim_start_matches('\n');
        if rest.is_empty() {
            break;
        }
        let Some(after_prefix) = rest.strip_prefix(ITEM_PREFIX) else {
            break;
        };
        let Some((name, after_name)) = take_json_string(after_prefix) else {
            break;
        };
        let Some(after_path_key) = after_name.strip_prefix(" path=") else {
            break;
        };
        let Some((raw_path, after_path)) = take_json_string(after_path_key) else {
            break;
        };
        let Some(after_status_key) = after_path.strip_prefix(" status=") else {
            break;
        };
        let Some((status, after_status)) = take_json_string(after_status_key) else {
            break;
        };

        if let Some(next) = after_status.strip_prefix(" />") {
            match status.as_str() {
                "disabled" => events.push(ParsedSkillEvent::Disabled { name }),
                "removed" => events.push(ParsedSkillEvent::Removed { name }),
                _ => {}
            }
            rest = next;
            continue;
        }
        let Some(content_start) = after_status.strip_prefix(">\n") else {
            break;
        };
        let close_marker = format!("\n{ITEM_CLOSE}");
        let Some(end) = content_start.find(&close_marker) else {
            break;
        };
        let description = content_start[..end].to_owned();
        let path = clean_path(Path::new(&raw_path));
        match status.as_str() {
            "enabled" => events.push(ParsedSkillEvent::Enabled {
                name,
                path,
                description,
            }),
            "updated" => events.push(ParsedSkillEvent::Updated {
                name,
                path,
                description,
            }),
            _ => {}
        }
        rest = &content_start[end + close_marker.len()..];
    }
    events
}

pub(super) fn scan_skills_root(root: &Path) -> Vec<DiscoveredSkill> {
    if !root.is_dir() {
        return Vec::new();
    }
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut dirs: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| !name.starts_with('.'))
        })
        .collect();
    dirs.sort();

    let mut skills = Vec::new();
    for dir in dirs {
        let skill_file = dir.join(SKILL_FILENAME);
        if !skill_file.is_file() {
            continue;
        }
        let fallback_name = dir
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        if let Some(parsed) = parse_skill_file(&dir, &skill_file, fallback_name) {
            let cleaned = clean_path(&skill_file);
            skills.push(DiscoveredSkill {
                name: parsed.name,
                path_key: path_key(&cleaned),
                path: cleaned,
                description: parsed.description,
                argument_hint: parsed.argument_hint,
                invocation: parsed.invocation,
                content_key: parsed.content_key,
            });
        }
    }
    skills
}

struct ParsedSkillMeta {
    name: String,
    description: String,
    argument_hint: Option<String>,
    invocation: SkillInvocation,
    content_key: String,
}

fn parse_skill_file(dir: &Path, path: &Path, fallback_name: &str) -> Option<ParsedSkillMeta> {
    let raw = match fs::read_to_string(path) {
        Ok(content) => content,
        Err(error) => {
            warn!("failed to read {}: {error}", path.display());
            return None;
        }
    };
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let stripped = normalized.trim_start_matches('\u{feff}');
    let (frontmatter, body) = split_frontmatter(stripped)?;
    let docs = match YamlLoader::load_from_str(frontmatter) {
        Ok(docs) => docs,
        Err(error) => {
            warn!("failed to parse frontmatter in {}: {error}", path.display());
            return None;
        }
    };
    let doc = docs.first()?;
    let name = doc["name"]
        .as_str()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(fallback_name)
        .to_owned();
    if name.is_empty() {
        return None;
    }
    let description = doc["description"]
        .as_str()
        .map(collapse_whitespace)
        .filter(|value| !value.is_empty())?;
    let argument_hint = doc["argument-hint"]
        .as_str()
        .map(collapse_whitespace)
        .filter(|value| !value.is_empty());
    let model_invocable = match parse_yaml_bool(&doc["disable-model-invocation"]) {
        Some(disabled) => !disabled,
        None => load_openai_allow_implicit(dir).unwrap_or(true),
    };
    let user_invocable = parse_yaml_bool(&doc["user-invocable"]).unwrap_or(true);
    let invocation = SkillInvocation::from_flags(model_invocable, user_invocable);
    let content_key = format!("{description}\n{}", body.trim());
    Some(ParsedSkillMeta {
        name,
        description,
        argument_hint,
        invocation,
        content_key,
    })
}

fn split_frontmatter(text: &str) -> Option<(&str, &str)> {
    let rest = text.strip_prefix("---\n")?;
    if let Some(pos) = rest.find("\n---\n") {
        Some((&rest[..pos], &rest[pos + 5..]))
    } else {
        Some((rest.strip_suffix("\n---")?, ""))
    }
}

fn collapse_whitespace(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn parse_yaml_bool(value: &Yaml) -> Option<bool> {
    if let Some(flag) = value.as_bool() {
        return Some(flag);
    }
    match value.as_str().map(str::trim) {
        Some(text) if text.eq_ignore_ascii_case("true") => Some(true),
        Some(text) if text.eq_ignore_ascii_case("false") => Some(false),
        _ => None,
    }
}

fn load_openai_allow_implicit(skill_dir: &Path) -> Option<bool> {
    let policy_file = skill_dir.join("agents").join("openai.yaml");
    if !policy_file.is_file() {
        return None;
    }
    let raw = match fs::read_to_string(&policy_file) {
        Ok(content) => content,
        Err(error) => {
            warn!("failed to read {}: {error}", policy_file.display());
            return None;
        }
    };
    let docs = match YamlLoader::load_from_str(&raw) {
        Ok(docs) => docs,
        Err(error) => {
            warn!("failed to parse {}: {error}", policy_file.display());
            return None;
        }
    };
    let doc = docs.first()?;
    parse_yaml_bool(&doc["policy"]["allow_implicit_invocation"])
}

pub(super) fn load_disabled(dirs: &SkillsDirs) -> HashSet<String> {
    let Some(path) = dirs.state_file() else {
        return HashSet::new();
    };
    if !path.is_file() {
        return HashSet::new();
    }
    match fs::read_to_string(&path)
        .ok()
        .and_then(|raw| serde_json::from_str::<PersistedSkillState>(&raw).ok())
    {
        Some(state) => state.disabled.into_iter().collect(),
        None => {
            warn!("skipping unreadable skill state {}", path.display());
            HashSet::new()
        }
    }
}

pub(super) fn save_disabled(dirs: &SkillsDirs, disabled: &HashSet<String>) {
    let Some(path) = dirs.state_file() else {
        return;
    };
    if let Some(parent) = path.parent()
        && let Err(error) = fs::create_dir_all(parent)
    {
        warn!("failed to create {}: {error}", parent.display());
        return;
    }
    let mut names: Vec<String> = disabled.iter().cloned().collect();
    names.sort();
    let payload = PersistedSkillState { disabled: names };
    match serde_json::to_string_pretty(&payload) {
        Ok(json) => {
            if let Err(error) = fs::write(&path, format!("{json}\n")) {
                warn!("failed to save {}: {error}", path.display());
            }
        }
        Err(error) => warn!("failed to serialize skill state: {error}"),
    }
}

fn encode_json_str(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| format!("{value:?}"))
}

fn encode_path(path: &Path) -> String {
    let display = strip_verbatim_prefix(path).display().to_string();
    encode_json_str(&display)
}

fn take_json_string(input: &str) -> Option<(String, &str)> {
    let mut stream = serde_json::Deserializer::from_str(input).into_iter::<String>();
    let value = stream.next()?.ok()?;
    Some((value, &input[stream.byte_offset()..]))
}

pub(super) fn find_project_root(cwd: &Path) -> PathBuf {
    for ancestor in cwd.ancestors() {
        if ancestor.join(".git").exists() {
            return ancestor.to_path_buf();
        }
    }
    cwd.to_path_buf()
}

pub(super) fn descendant_components(base: &Path, target: &Path) -> Option<Vec<std::ffi::OsString>> {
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

pub(super) fn clean_path(path: &Path) -> PathBuf {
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

pub(super) fn path_key(path: &Path) -> String {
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
