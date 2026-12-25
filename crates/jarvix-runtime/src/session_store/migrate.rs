use super::{
    ArchiveRecord, ArchiveTag, SESSION_VERSION, SessionMeta, SessionRecord, SessionStore,
    SessionStoreError,
};
use crate::project::{ProjectId, Registry, clean_path, repository_root};
use chrono::{DateTime, SecondsFormat, Utc};
use jarvix_core::{
    AssistantContent, AssistantMessage, ImageContent, Message, SystemMessage, TextContent,
    ThinkingContent, ToolCallContent, ToolResultContent, ToolResultMessage, UserContent,
    UserMessage,
};
use jarvix_session::TitleSource;
use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, BufRead, BufReader, Write},
    path::{Path, PathBuf},
};
use uuid::Uuid;

type Result<T> = std::result::Result<T, SessionStoreError>;

#[derive(serde::Serialize)]
pub struct Migration {
    pub dry_run: bool,
    pub backup: Option<PathBuf>,
    pub sessions: Vec<(String, PathBuf)>,
}
struct LegacyProject {
    name: Option<String>,
    roots: Vec<PathBuf>,
}
struct LegacySession {
    sidecar: Option<PathBuf>,
    model: String,
    created_at: String,
    parent_session_id: Option<String>,
    title: Option<String>,
    archived_at: Option<String>,
    messages: Vec<Message>,
}
enum SourceKind {
    V1,
    Legacy(LegacySession),
}
struct Source {
    path: PathBuf,
    dest_path: PathBuf,
    id: String,
    root: PathBuf,
    project_name: Option<String>,
    kind: SourceKind,
}

fn invalid(path: &Path, reason: &str) -> SessionStoreError {
    SessionStoreError::InvalidFile {
        path: path.to_path_buf(),
        reason: reason.to_owned(),
    }
}

fn clean_root(raw: &str, source_path: &Path) -> Result<PathBuf> {
    let cwd = Path::new(raw);
    if !cwd.is_absolute()
        || cwd
            .components()
            .any(|part| part == std::path::Component::ParentDir)
    {
        return Err(invalid(source_path, "invalid cwd"));
    }
    let cwd = clean_path(cwd);
    Ok(if cwd.is_dir() {
        repository_root(&cwd)
    } else {
        cwd
    })
}

fn format_millis(ms: Option<i64>, fallback: &str) -> String {
    ms.and_then(DateTime::from_timestamp_millis)
        .map(|dt| dt.to_rfc3339_opts(SecondsFormat::Secs, true))
        .unwrap_or_else(|| fallback.to_owned())
}

fn load_legacy_projects(home: &Path) -> Result<BTreeMap<String, LegacyProject>> {
    let mut projects = BTreeMap::new();
    let dir = home.join("projects");
    if !dir.try_exists()? {
        return Ok(projects);
    }
    for entry in fs::read_dir(&dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().is_none_or(|ext| ext != "json") || !entry.file_type()?.is_file() {
            continue;
        }
        let value: Value = serde_json::from_reader(File::open(&path)?)?;
        if value.get("type").and_then(Value::as_str) != Some("project") {
            continue;
        }
        let Some(id) = value.get("id").and_then(Value::as_str) else {
            continue;
        };
        let name = value
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let mut roots = Vec::new();
        if let Some(dirs) = value.get("workingDirectories").and_then(Value::as_array) {
            for item in dirs {
                if let Some(raw) = item.as_str() {
                    roots.push(clean_root(raw, &path)?);
                }
            }
        }
        if !roots.is_empty() {
            projects.insert(id.to_owned(), LegacyProject { name, roots });
        }
    }
    Ok(projects)
}

fn parse_image(part: &Value, path: &Path) -> Result<ImageContent> {
    let data = part
        .get("data")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid(path, "missing image data"))?
        .to_owned();
    let media_type = part
        .get("mimeType")
        .or_else(|| part.get("mediaType"))
        .or_else(|| part.get("media_type"))
        .and_then(Value::as_str)
        .unwrap_or("image/png")
        .to_owned();
    let width = part.get("width").and_then(Value::as_u64).map(|v| v as u32);
    let height = part.get("height").and_then(Value::as_u64).map(|v| v as u32);
    Ok(ImageContent {
        media_type,
        data,
        width,
        height,
    })
}

fn extract_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(items) => items
            .iter()
            .filter_map(|item| item.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn convert_user(content: &Value, path: &Path) -> Result<UserMessage> {
    match content {
        Value::String(s) => Ok(UserMessage::text(s)),
        Value::Array(items) => {
            let mut parts = Vec::new();
            for item in items {
                match item.get("type").and_then(Value::as_str) {
                    Some("text") => {
                        if let Some(text) = item.get("text").and_then(Value::as_str) {
                            parts.push(UserContent::Text(TextContent {
                                text: text.to_owned(),
                            }));
                        }
                    }
                    Some("image") => parts.push(UserContent::Image(parse_image(item, path)?)),
                    _ => {}
                }
            }
            if parts.is_empty() {
                parts.push(UserContent::Text(TextContent {
                    text: String::new(),
                }));
            }
            Ok(UserMessage { content: parts })
        }
        _ => Ok(UserMessage::text(String::new())),
    }
}

fn convert_assistant(content: &Value, path: &Path) -> Result<AssistantMessage> {
    match content {
        Value::String(s) => Ok(AssistantMessage {
            content: vec![AssistantContent::Text(TextContent { text: s.clone() })],
        }),
        Value::Array(items) => {
            let mut parts = Vec::new();
            for item in items {
                match item.get("type").and_then(Value::as_str) {
                    Some("thinking") => {
                        let text = item
                            .get("thinking")
                            .or_else(|| item.get("text"))
                            .and_then(Value::as_str)
                            .map(str::to_owned);
                        let signature = item
                            .get("signature")
                            .and_then(Value::as_str)
                            .map(str::to_owned);
                        parts.push(AssistantContent::Thinking(ThinkingContent {
                            text,
                            signature,
                        }));
                    }
                    Some("text") => {
                        let text = item
                            .get("text")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned();
                        parts.push(AssistantContent::Text(TextContent { text }));
                    }
                    Some("toolCall") => {
                        let call_id = item
                            .get("id")
                            .or_else(|| item.get("call_id"))
                            .and_then(Value::as_str)
                            .ok_or_else(|| invalid(path, "missing toolCall id"))?
                            .to_owned();
                        let name = item
                            .get("name")
                            .and_then(Value::as_str)
                            .ok_or_else(|| invalid(path, "missing toolCall name"))?
                            .to_owned();
                        let arguments = item.get("arguments").cloned().unwrap_or(Value::Null);
                        parts.push(AssistantContent::ToolCall(ToolCallContent {
                            call_id,
                            name,
                            arguments,
                        }));
                    }
                    _ => {}
                }
            }
            Ok(AssistantMessage { content: parts })
        }
        _ => Ok(AssistantMessage::default()),
    }
}

fn convert_tool_result(msg: &Value, path: &Path) -> Result<ToolResultMessage> {
    let call_id = msg
        .get("toolCallId")
        .or_else(|| msg.get("call_id"))
        .and_then(Value::as_str)
        .ok_or_else(|| invalid(path, "missing toolCallId"))?
        .to_owned();
    let tool_name = msg
        .get("toolName")
        .or_else(|| msg.get("tool_name"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let is_error = msg
        .get("isError")
        .or_else(|| msg.get("is_error"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let content = match msg.get("content") {
        Some(Value::String(s)) => vec![ToolResultContent::Text(TextContent { text: s.clone() })],
        Some(Value::Array(items)) => {
            let mut parts = Vec::new();
            for item in items {
                match item.get("type").and_then(Value::as_str) {
                    Some("text") => {
                        if let Some(text) = item.get("text").and_then(Value::as_str) {
                            parts.push(ToolResultContent::Text(TextContent {
                                text: text.to_owned(),
                            }));
                        }
                    }
                    Some("image") => parts.push(ToolResultContent::Image(parse_image(item, path)?)),
                    _ => {}
                }
            }
            if parts.is_empty() {
                parts.push(ToolResultContent::Text(TextContent {
                    text: String::new(),
                }));
            }
            parts
        }
        _ => vec![ToolResultContent::Text(TextContent {
            text: String::new(),
        })],
    };
    Ok(ToolResultMessage {
        call_id,
        tool_name,
        content,
        is_error,
    })
}

fn inspect_legacy(
    path: &Path,
    archive_dir: &Path,
    home: &Path,
    header: &Value,
    lines: &mut io::Lines<BufReader<File>>,
    projects: &BTreeMap<String, LegacyProject>,
) -> Result<Source> {
    let id = header["id"]
        .as_str()
        .ok_or_else(|| invalid(path, "missing id"))?;
    if path.file_stem().and_then(|s| s.to_str()) != Some(id) {
        return Err(invalid(path, "id differs from filename"));
    }
    let sidecar_path = path.with_extension("meta.json");
    let (sidecar, meta_val) = if sidecar_path.is_file() {
        let val: Value = serde_json::from_reader(File::open(&sidecar_path)?)?;
        (Some(sidecar_path), Some(val))
    } else {
        (None, None)
    };
    let pick_str = |key: &str| {
        meta_val
            .as_ref()
            .and_then(|m| m.get(key))
            .or_else(|| header.get(key))
            .and_then(Value::as_str)
    };
    let pick_i64 = |key: &str| {
        meta_val
            .as_ref()
            .and_then(|m| m.get(key))
            .or_else(|| header.get(key))
            .and_then(Value::as_i64)
    };
    let (root, project_name) = pick_str("projectId")
        .and_then(|pid| projects.get(pid))
        .map(|p| (p.roots[0].clone(), p.name.clone()))
        .unwrap_or_else(|| {
            (
                clean_path(&home.join("legacy-unassigned")),
                Some("Legacy Unassigned".into()),
            )
        });
    let now_str = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true);
    let created_at = format_millis(pick_i64("createdAt"), &now_str);
    let in_archive = path.parent() == Some(archive_dir);
    let is_archived =
        in_archive || pick_str("status") == Some("archived") || pick_i64("archivedAt").is_some();
    let archived_at = is_archived.then(|| format_millis(pick_i64("archivedAt"), &created_at));
    let dest_path = if is_archived {
        archive_dir.join(format!("{id}.jsonl"))
    } else {
        path.to_owned()
    };
    let title = pick_str("name")
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "未命名会话")
        .map(str::to_owned);
    let parent_session_id = pick_str("parentSessionId")
        .or_else(|| pick_str("agentParentId"))
        .map(str::to_owned);

    let mut messages = Vec::new();
    let mut last_model = None;
    for raw in lines {
        let raw = raw?;
        if raw.trim().is_empty() {
            continue;
        }
        let val: Value = serde_json::from_str(&raw)?;
        match val.get("type").and_then(Value::as_str) {
            Some("todo") => continue,
            Some("message") => {
                let msg = val
                    .get("message")
                    .ok_or_else(|| invalid(path, "missing message payload"))?;
                if let Some(m) = msg
                    .get("model")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    let provider = msg
                        .get("provider")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty());
                    last_model = Some(match provider {
                        Some(p) if !m.contains("::") => format!("{p}::{m}"),
                        _ => m.to_owned(),
                    });
                }
                let converted = match msg.get("role").and_then(Value::as_str) {
                    Some("system") => Message::System(SystemMessage::text(extract_text(
                        msg.get("content").unwrap_or(&Value::Null),
                    ))),
                    Some("user") => Message::User(convert_user(
                        msg.get("content").unwrap_or(&Value::Null),
                        path,
                    )?),
                    Some("assistant") => Message::Assistant(convert_assistant(
                        msg.get("content").unwrap_or(&Value::Null),
                        path,
                    )?),
                    Some("toolResult") => Message::ToolResult(convert_tool_result(msg, path)?),
                    _ => return Err(invalid(path, "unknown legacy message role")),
                };
                messages.push(converted);
            }
            _ => return Err(invalid(path, "unknown legacy record type")),
        }
    }
    Ok(Source {
        path: path.to_owned(),
        dest_path,
        id: id.into(),
        root,
        project_name,
        kind: SourceKind::Legacy(LegacySession {
            sidecar,
            model: last_model.unwrap_or_else(|| "unknown".into()),
            created_at,
            parent_session_id,
            title,
            archived_at,
            messages,
        }),
    })
}

fn inspect(
    path: &Path,
    archive_dir: &Path,
    home: &Path,
    projects: &BTreeMap<String, LegacyProject>,
) -> Result<Option<Source>> {
    let mut lines = BufReader::new(File::open(path)?).lines();
    let line = lines
        .next()
        .transpose()?
        .ok_or_else(|| invalid(path, "empty session"))?;
    let header: Value = serde_json::from_str(&line)?;
    if header.get("type").and_then(Value::as_str) == Some("session") {
        return inspect_legacy(path, archive_dir, home, &header, &mut lines, projects).map(Some);
    }
    if header["version"] == SESSION_VERSION {
        serde_json::from_value::<SessionMeta>(header)?;
        return Ok(None);
    }
    if header["version"] != 1 {
        return Err(invalid(path, "unknown session version"));
    }
    let id = header["id"]
        .as_str()
        .ok_or_else(|| invalid(path, "missing id"))?;
    if path.file_stem().and_then(|s| s.to_str()) != Some(id) {
        return Err(invalid(path, "id differs from filename"));
    }
    let raw_cwd = header["cwd"]
        .as_str()
        .ok_or_else(|| invalid(path, "missing cwd"))?;
    let root = clean_root(raw_cwd, path)?;
    Ok(Some(Source {
        path: path.to_owned(),
        dest_path: path.to_owned(),
        id: id.into(),
        root,
        project_name: None,
        kind: SourceKind::V1,
    }))
}

fn rewrite(source: &Source, project: &ProjectId, output: &mut impl Write) -> Result<()> {
    match &source.kind {
        SourceKind::V1 => {
            for (index, line) in BufReader::new(File::open(&source.path)?)
                .lines()
                .enumerate()
            {
                let line = line?;
                if line.trim().is_empty() {
                    continue;
                }
                let mut value: Value = serde_json::from_str(&line)?;
                if index == 0 {
                    value["version"] = SESSION_VERSION.into();
                    value["project_id"] = project.to_string().into();
                    let meta: SessionMeta = serde_json::from_value(value)?;
                    serde_json::to_writer(&mut *output, &meta)?;
                } else if value["role"] == "checkpoint" {
                    value["project_id"] = project.to_string().into();
                    value["roots"] = serde_json::json!({});
                    value["tree_hash"] = Value::Null;
                    serde_json::from_value::<SessionRecord>(value.clone())?;
                    serde_json::to_writer(&mut *output, &value)?;
                } else {
                    output.write_all(line.as_bytes())?;
                }
                output.write_all(b"\n")?;
            }
        }
        SourceKind::Legacy(legacy) => {
            let meta = SessionMeta {
                version: SESSION_VERSION,
                id: source.id.clone(),
                project_id: project.clone(),
                model: legacy.model.clone(),
                created_at: legacy.created_at.clone(),
                parent_session_id: legacy.parent_session_id.clone(),
                subagent: None,
                title: legacy.title.clone(),
                title_source: legacy.title.is_some().then_some(TitleSource::Auto),
            };
            serde_json::to_writer(&mut *output, &meta)?;
            output.write_all(b"\n")?;
            for message in &legacy.messages {
                serde_json::to_writer(&mut *output, message)?;
                output.write_all(b"\n")?;
            }
            if let Some(archived_at) = &legacy.archived_at {
                serde_json::to_writer(
                    &mut *output,
                    &ArchiveRecord {
                        role: ArchiveTag::Archive,
                        archived_at: archived_at.clone(),
                    },
                )?;
                output.write_all(b"\n")?;
            }
        }
    }
    Ok(())
}

fn import_legacy_projects(
    registry: &Registry,
    projects: &BTreeMap<String, LegacyProject>,
) -> Result<()> {
    for legacy in projects.values() {
        let info = registry.import_named_path(legacy.roots[0].clone(), legacy.name.as_deref())?;
        for extra in &legacy.roots[1..] {
            if extra.is_dir() {
                let _ = registry.add(info.project.id.as_str(), extra);
            }
        }
    }
    Ok(())
}

fn copy_db(home: &Path, destination: &Path) -> Result<()> {
    let db = home.join("state.sqlite");
    if db.try_exists()? {
        let source = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        source.execute(
            "VACUUM INTO ?",
            [destination.join("state.sqlite").to_string_lossy()],
        )?;
    }
    Ok(())
}

impl SessionStore {
    pub fn migrate(&self, dry_run: bool) -> Result<Migration> {
        let registry = self.registry();
        let home = &registry.home;
        let _lock = if dry_run {
            None
        } else {
            Some(self.lock_sessions(false)?)
        };
        let legacy_projects = load_legacy_projects(home)?;
        let mut sources = Vec::new();
        for dir in [&self.dir, &self.archive_dir] {
            if !dir.try_exists()? {
                continue;
            }
            for entry in fs::read_dir(dir)? {
                let entry = entry?;
                let path = entry.path();
                if path.extension().is_some_and(|s| s == "jsonl")
                    && entry.file_type()?.is_file()
                    && let Some(source) = inspect(&path, &self.archive_dir, home, &legacy_projects)?
                {
                    sources.push(source);
                }
            }
        }
        sources.sort_by_key(|s| s.root.components().count());
        let mut report = Migration {
            dry_run,
            backup: None,
            sessions: vec![],
        };
        if sources.is_empty() {
            return Ok(report);
        }
        let scratch = tempfile::tempdir()?;
        copy_db(home, scratch.path())?;
        let preview = Registry::new(scratch.path().to_owned());
        import_legacy_projects(&preview, &legacy_projects)?;
        for source in &sources {
            let info =
                preview.import_named_path(source.root.clone(), source.project_name.as_deref())?;
            rewrite(source, &info.project.id, &mut io::sink())?;
            report
                .sessions
                .push((source.id.clone(), info.primary().to_owned()));
        }
        if dry_run {
            return Ok(report);
        }
        let backup = home.join(format!("pre-projects-{}", Uuid::new_v4()));
        fs::create_dir(&backup)?;
        copy_db(home, &backup)?;
        if home.join("registry.json").try_exists()? {
            fs::copy(home.join("registry.json"), backup.join("registry.json"))?;
        }
        let legacy_dir = home.join("projects");
        if legacy_dir.try_exists()? {
            let out = backup.join("projects");
            fs::create_dir(&out)?;
            for entry in fs::read_dir(&legacy_dir)? {
                let entry = entry?;
                if entry.file_type()?.is_file()
                    && entry.path().extension().is_some_and(|s| s == "json")
                {
                    fs::copy(entry.path(), out.join(entry.file_name()))?;
                }
            }
        }
        for dir in [&self.dir, &self.archive_dir] {
            if !dir.try_exists()? {
                continue;
            }
            let out = backup.join(dir.file_name().unwrap());
            fs::create_dir(&out)?;
            for entry in fs::read_dir(dir)? {
                let entry = entry?;
                let name = entry.file_name();
                let keep = entry.file_type()?.is_file()
                    && (entry.path().extension().is_some_and(|s| s == "jsonl")
                        || name.to_string_lossy().ends_with(".meta.json"));
                if keep {
                    fs::copy(entry.path(), out.join(name))?;
                }
            }
        }
        report.backup = Some(backup);
        import_legacy_projects(&registry, &legacy_projects)?;
        for source in sources {
            let info =
                registry.import_named_path(source.root.clone(), source.project_name.as_deref())?;
            let dest_dir = source.dest_path.parent().unwrap();
            fs::create_dir_all(dest_dir)?;
            let mut temp = tempfile::NamedTempFile::new_in(dest_dir)?;
            rewrite(&source, &info.project.id, &mut temp)?;
            temp.as_file()
                .set_modified(fs::metadata(&source.path)?.modified()?)?;
            temp.as_file().sync_all()?;
            self.mark_dirty(&source.id)?;
            temp.persist(&source.dest_path).map_err(|e| e.error)?;
            if source.dest_path != source.path {
                fs::remove_file(&source.path)?;
            }
            if let SourceKind::Legacy(legacy) = &source.kind
                && let Some(sidecar) = &legacy.sidecar
                && sidecar.try_exists()?
            {
                fs::remove_file(sidecar)?;
            }
            self.sync_index(&source.id)?;
        }
        Ok(report)
    }
}
