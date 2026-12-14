use std::{
    collections::VecDeque,
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
};

use chrono::Utc;
use ratatui_textarea::{CursorMove, TextArea};
use serde::{Deserialize, Serialize};
use tracing::warn;
use uuid::Uuid;

use crate::tui::composer;

const MAX_HISTORY_ENTRIES: usize = 1_000;
const MAX_ENTRY_BYTES: usize = 8 * 1024;
const MAX_HISTORY_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct HistoryLimits {
    pub(crate) max_entries: usize,
    pub(crate) max_entry_bytes: usize,
    pub(crate) max_file_bytes: usize,
}

impl Default for HistoryLimits {
    fn default() -> Self {
        Self {
            max_entries: MAX_HISTORY_ENTRIES,
            max_entry_bytes: MAX_ENTRY_BYTES,
            max_file_bytes: MAX_HISTORY_BYTES,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct HistoryRecord {
    text: String,
    ts: i64,
}

pub(crate) struct PromptHistoryStore {
    path: PathBuf,
    limits: HistoryLimits,
    disk_lines: usize,
}

impl PromptHistoryStore {
    pub(crate) fn new(path: PathBuf) -> Self {
        Self::with_limits(path, HistoryLimits::default())
    }

    pub(crate) fn with_limits(path: PathBuf, limits: HistoryLimits) -> Self {
        Self {
            path,
            limits,
            disk_lines: 0,
        }
    }

    pub(crate) fn limits(&self) -> HistoryLimits {
        self.limits
    }

    pub(crate) fn load(&mut self) -> Vec<String> {
        let Some((kept, needs_rewrite)) = self.read_trimmed() else {
            self.disk_lines = 0;
            return Vec::new();
        };
        self.disk_lines = kept.len();
        if needs_rewrite {
            self.rewrite_records(&kept);
        }
        kept.into_iter().map(|record| record.text).collect()
    }

    pub(crate) fn append(&mut self, text: &str) -> Option<Vec<String>> {
        if text.trim().is_empty() || text.len() > self.limits.max_entry_bytes {
            return None;
        }
        let record = HistoryRecord {
            text: text.to_owned(),
            ts: Utc::now().timestamp_millis(),
        };
        let Ok(mut line) = serde_json::to_string(&record) else {
            return None;
        };
        line.push('\n');
        if line.len() > self.limits.max_file_bytes {
            return None;
        }
        if let Some(parent) = self.path.parent()
            && let Err(error) = fs::create_dir_all(parent)
        {
            warn!("failed to create {}: {error}", parent.display());
            return None;
        }
        let mut file = match OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
        {
            Ok(file) => file,
            Err(error) => {
                warn!("failed to open {}: {error}", self.path.display());
                return None;
            }
        };
        if let Err(error) = file.write_all(line.as_bytes()) {
            warn!("failed to append {}: {error}", self.path.display());
            return None;
        }
        self.disk_lines += 1;
        let file_bytes = file.metadata().map(|meta| meta.len()).unwrap_or(0);
        if self.disk_lines > self.limits.max_entries
            || file_bytes > self.limits.max_file_bytes as u64
        {
            return self.compact();
        }
        None
    }

    fn compact(&mut self) -> Option<Vec<String>> {
        let (kept, _) = self.read_trimmed()?;
        self.disk_lines = kept.len();
        self.rewrite_records(&kept);
        Some(kept.into_iter().map(|record| record.text).collect())
    }

    fn read_trimmed(&self) -> Option<(Vec<HistoryRecord>, bool)> {
        if !self.path.is_file() {
            return None;
        }
        let bytes = match fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(error) => {
                warn!("failed to read {}: {error}", self.path.display());
                return None;
            }
        };
        let file_bytes = bytes.len();
        let raw = String::from_utf8_lossy(&bytes);
        let mut records: Vec<HistoryRecord> = Vec::new();
        let mut had_dropped_line = false;
        for line in raw.lines() {
            if line.trim().is_empty() {
                continue;
            }
            let Ok(record) = serde_json::from_str::<HistoryRecord>(line) else {
                had_dropped_line = true;
                continue;
            };
            if record.text.trim().is_empty() || record.text.len() > self.limits.max_entry_bytes {
                had_dropped_line = true;
                continue;
            }
            if records.last().is_some_and(|prev| prev.text == record.text) {
                had_dropped_line = true;
                continue;
            }
            records.push(record);
        }
        let (kept, trimmed) = trim_records(records, self.limits);
        let needs_rewrite = trimmed || had_dropped_line || file_bytes > self.limits.max_file_bytes;
        Some((kept, needs_rewrite))
    }

    fn rewrite_records(&self, records: &[HistoryRecord]) {
        let mut out = String::new();
        for record in records {
            if let Ok(line) = serde_json::to_string(record) {
                out.push_str(&line);
                out.push('\n');
            }
        }
        if let Err(error) = write_atomic(&self.path, out.as_bytes()) {
            warn!("failed to compact {}: {error}", self.path.display());
        }
    }
}

pub(crate) struct InputHistory {
    entries: VecDeque<String>,
    cursor: Option<usize>,
    draft: Option<String>,
    limits: HistoryLimits,
    store: Option<PromptHistoryStore>,
}

impl Default for InputHistory {
    fn default() -> Self {
        Self::with_limits(HistoryLimits::default())
    }
}

impl InputHistory {
    pub(crate) fn with_limits(limits: HistoryLimits) -> Self {
        Self {
            entries: VecDeque::new(),
            cursor: None,
            draft: None,
            limits,
            store: None,
        }
    }

    pub(crate) fn from_store(mut store: PromptHistoryStore) -> Self {
        let limits = store.limits();
        let entries = store.load().into();
        Self {
            entries,
            cursor: None,
            draft: None,
            limits,
            store: Some(store),
        }
    }

    pub(super) fn reset_navigation(&mut self) {
        self.cursor = None;
        self.draft = None;
    }

    pub(crate) fn record(&mut self, text: &str) {
        self.reset_navigation();
        if self.limits.max_entries == 0
            || text.trim().is_empty()
            || text.len() > self.limits.max_entry_bytes
        {
            return;
        }
        if self.entries.back().is_some_and(|last| last == text) {
            return;
        }
        if self.entries.len() == self.limits.max_entries {
            self.entries.pop_front();
        }
        self.entries.push_back(text.to_owned());
        if let Some(store) = self.store.as_mut()
            && let Some(synced) = store.append(text)
        {
            self.entries = synced.into();
        }
    }

    pub(crate) fn navigate(&mut self, input: &mut TextArea<'static>, up: bool) -> bool {
        let before = input.cursor();
        input.move_cursor(if up { CursorMove::Up } else { CursorMove::Down });
        if input.cursor() != before {
            return false;
        }
        let next = if up {
            let current = input.lines().join("\n");
            self.navigate_up(&current)
        } else {
            self.navigate_down()
        };
        let Some(text) = next else {
            return false;
        };
        *input = composer::new_editor();
        input.insert_str(text);
        if up {
            input.move_cursor(CursorMove::Top);
            input.move_cursor(CursorMove::End);
        }
        true
    }

    fn navigate_up(&mut self, current_input: &str) -> Option<String> {
        if self.entries.is_empty() {
            return None;
        }
        let next = match self.cursor {
            None => {
                self.draft = Some(current_input.to_owned());
                self.entries.len() - 1
            }
            Some(0) => return None,
            Some(idx) => idx - 1,
        };
        self.cursor = Some(next);
        self.entries.get(next).cloned()
    }

    fn navigate_down(&mut self) -> Option<String> {
        let idx = self.cursor?;
        if idx + 1 < self.entries.len() {
            let next = idx + 1;
            self.cursor = Some(next);
            self.entries.get(next).cloned()
        } else {
            self.cursor = None;
            Some(self.draft.take().unwrap_or_default())
        }
    }
}

fn trim_records(records: Vec<HistoryRecord>, limits: HistoryLimits) -> (Vec<HistoryRecord>, bool) {
    let total_in = records.len();
    let mut kept = Vec::new();
    let mut used_bytes = 0_usize;
    for record in records.into_iter().rev() {
        if kept.len() == limits.max_entries {
            break;
        }
        let line_bytes = serialized_line_bytes(&record);
        if used_bytes.saturating_add(line_bytes) > limits.max_file_bytes {
            break;
        }
        used_bytes += line_bytes;
        kept.push(record);
    }
    kept.reverse();
    let trimmed = kept.len() < total_in;
    (kept, trimmed)
}

fn serialized_line_bytes(record: &HistoryRecord) -> usize {
    serde_json::to_string(record).map_or(0, |line| line.len() + 1)
}

fn write_atomic(path: &Path, content: &[u8]) -> Result<(), String> {
    let tmp = path.with_file_name(format!(".history.{}.tmp", Uuid::new_v4()));
    if let Err(error) = fs::write(&tmp, content) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("failed to write {}: {error}", tmp.display()));
    }
    if let Err(error) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("failed to replace {}: {error}", path.display()));
    }
    Ok(())
}
