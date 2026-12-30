use super::*;
use ignore::WalkBuilder;
use jarvix_transport::{ImageContent, view_image::encode_rgba_image};
use nucleo_matcher::{
    Config, Matcher, Utf32Str,
    pattern::{CaseMatching, Normalization, Pattern},
};
use std::{
    cmp::Reverse,
    collections::BinaryHeap,
    fs::{self, File},
    io::{BufRead, BufReader, Write},
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

pub(super) enum Paste {
    Text(String),
    Image(ImageContent),
}

pub(super) trait Clipboard {
    fn read(&mut self) -> Result<Paste>;
}

pub(super) struct DesktopClipboard;

impl Clipboard for DesktopClipboard {
    fn read(&mut self) -> Result<Paste> {
        let mut clipboard = arboard::Clipboard::new().map_err(|e| e.to_string())?;
        if let Ok(image) = clipboard.get_image() {
            return encode_rgba_image(
                image.width as u32,
                image.height as u32,
                image.bytes.into_owned(),
            )
            .map(|image| Paste::Image(image.content));
        }
        clipboard
            .get_text()
            .map(Paste::Text)
            .map_err(|e| e.to_string())
    }
}

pub(super) fn copy_text(text: String) -> Result {
    let mut clipboard = arboard::Clipboard::new().map_err(|e| e.to_string())?;
    clipboard.set_text(text).map_err(|e| e.to_string())
}

pub(super) fn last_prompt(path: Option<&Path>) -> Option<String> {
    let file = File::open(path?).ok()?;
    BufReader::new(file)
        .lines()
        .map_while(std::result::Result::ok)
        .filter_map(|line| {
            let record = serde_json::from_str::<serde_json::Value>(&line).ok()?;
            let text = record["text"].as_str()?;
            (text.len() <= 8192).then(|| text.to_owned())
        })
        .last()
}

fn append(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let record = serde_json::json!({"text":text,"ts":ts});
    let mut file = File::options().create(true).append(true).open(path)?;
    file.write_all(format!("{record}\n").as_bytes())
}

pub(super) fn files(roots: &[PathBuf], query: &str, cancelled: impl Fn() -> bool) -> Vec<String> {
    let pattern = Pattern::parse(
        &query.replace('\\', "/"),
        CaseMatching::Smart,
        Normalization::Smart,
    );
    let mut matcher = (!query.is_empty()).then(|| Matcher::new(Config::DEFAULT.match_paths()));
    let mut buffer = Vec::new();
    let mut best = BinaryHeap::with_capacity(COMPLETION_LIMIT + 1);
    let mut order = 0usize;
    'search: for root in roots {
        let walk = WalkBuilder::new(root)
            .hidden(false)
            .require_git(false)
            .filter_entry(|e| e.file_name() != ".git")
            .build();
        for entry in walk
            .flatten()
            .filter(|e| e.depth() > 0 && !e.path_is_symlink())
        {
            if cancelled() {
                return Vec::new();
            }
            let path = entry.path();
            let relative = path.strip_prefix(&roots[0]).unwrap_or(path);
            let mut value = relative.to_string_lossy().replace('\\', "/");
            if entry.file_type().is_some_and(|kind| kind.is_dir()) {
                value.push('/');
            }
            let score = if let Some(matcher) = &mut matcher {
                let Some(score) = pattern.score(Utf32Str::new(&value, &mut buffer), matcher) else {
                    continue;
                };
                score
            } else {
                0
            };
            let item = (Reverse(score), order, value);
            order += 1;
            if best.len() < COMPLETION_LIMIT {
                best.push(item);
                if query.is_empty() && best.len() == COMPLETION_LIMIT {
                    break 'search;
                }
            } else if let Some(mut worst) = best.peek_mut()
                && item < *worst
            {
                *worst = item;
            }
        }
    }
    best.into_sorted_vec()
        .into_iter()
        .map(|(_, _, path)| {
            if path.contains(char::is_whitespace) {
                format!("@\"{path}\"")
            } else {
                format!("@{path}")
            }
        })
        .collect()
}

impl Hub {
    pub(super) fn request_prediction(&mut self) {
        if self.state.settings.prompt_prediction
            && let Some(session) = self.state.active()
            && session.can_predict()
            && let Some(live) = self.clients.get(&session.id)
        {
            self.prediction = Some(live.client.predict_prompt());
        }
    }

    pub(super) fn clear_prediction(&mut self, id: Option<&str>) {
        self.prediction = None;
        if let Some(session) = id.and_then(|id| self.state.sessions.get_mut(id)) {
            session.main.composer.prediction = None;
        }
    }

    pub(super) fn remember(&mut self, text: &str) {
        if text.trim().is_empty() || text.len() > 8192 {
            return;
        }
        if self.last_prompt.as_deref() == Some(text) {
            return;
        }
        if let Some(path) = &self.history
            && let Err(e) = append(path, text)
        {
            tracing::warn!("Cannot save prompt history: {e}");
            return;
        }
        self.last_prompt = Some(text.to_owned());
    }
    pub(super) fn edit(&mut self, id: &str, pane: Pane, text: String, cursor: usize) -> Result {
        let key = (id.to_owned(), pane);
        self.searches.remove(&key);
        let s = self.session(id)?;
        let skills = s.skills.clone();
        let composer = &mut s.chat_mut(pane)?.composer;
        composer.edit(text, cursor, pane, &skills);
        if let Some(menu) = &composer.completion
            && menu.prefix == '@'
        {
            let query = menu.query.clone();
            let roots = s.roots.clone();
            let project = self.state.drafts.get(id).and_then(|draft| {
                self.state
                    .projects
                    .iter()
                    .find(|row| row.info.project.id.as_str() == draft.session.project)
                    .map(|row| row.info.clone())
            });
            let tx = self.outgoing.clone();
            let id = id.to_owned();
            let (mut cancelled, interest) = tokio::sync::oneshot::channel();
            self.searches.insert(key, interest);
            self.jobs.spawn(async move {
                tokio::select! {
                    _ = cancelled.closed() => return,
                    _ = tokio::time::sleep(std::time::Duration::from_millis(90)) => {}
                }
                let needle = query.clone();
                let items = tokio::task::spawn_blocking(move || {
                    let roots = project.map_or(roots, |info| info.live_paths());
                    let items = files(&roots, &needle, || cancelled.is_closed());
                    (!cancelled.is_closed()).then_some(items)
                })
                .await
                .map_err(|error| error.to_string());
                if let Some(items) = items.transpose() {
                    let _ = tx.send(Update::Files {
                        id,
                        pane,
                        query,
                        items,
                    });
                }
            });
        }
        Ok(())
    }
    pub(super) fn paste(&mut self, id: &str, pane: Pane, clipboard: &mut dyn Clipboard) -> Result {
        let composer = &mut self.session(id)?.chat_mut(pane)?.composer;
        match clipboard.read()? {
            Paste::Text(text) => {
                let value = format!("{}{text}", composer.text);
                let cursor = value.len();
                self.edit(id, pane, value, cursor)?;
            }
            Paste::Image(image) => Arc::make_mut(&mut composer.attachments).push(image),
        }
        Ok(())
    }
}
