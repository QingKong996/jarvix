use std::{
    cell::RefCell,
    cmp::Reverse,
    collections::HashSet,
    ffi::OsStr,
    path::{Component, MAIN_SEPARATOR, Path, PathBuf, is_separator},
    sync::{Arc, mpsc},
    thread,
};

use ignore::WalkBuilder;
use nucleo_matcher::{
    Config, Matcher, Utf32Str,
    pattern::{Atom, AtomKind, CaseMatching, Normalization},
};
use tokio::sync::Notify;

const MAX_RESULTS: usize = 100;

#[cfg(test)]
mod tests;

pub(super) fn resolve_path(cwd: &Path, path: &Path) -> Option<PathBuf> {
    let path = if let Ok(rest) = path.strip_prefix("~") {
        std::env::home_dir()?.join(rest)
    } else {
        cwd.join(path)
    };
    #[cfg(unix)]
    if path.components().any(|part| part == Component::ParentDir) {
        return path.canonicalize().ok();
    }
    std::path::absolute(path).ok()
}

pub(super) fn display_path(cwd: &Path, path: &Path, directory: bool) -> String {
    let (mut name, separator) = match path.strip_prefix(cwd) {
        Ok(relative) if relative.as_os_str().is_empty() => (".".to_owned(), '/'),
        Ok(relative) => (relative.to_string_lossy().replace(MAIN_SEPARATOR, "/"), '/'),
        Err(_) => (path.display().to_string(), MAIN_SEPARATOR),
    };
    if directory && !name.ends_with(is_separator) {
        name.push(separator);
    }
    name
}

pub(super) fn mention(path: &str) -> String {
    if path.contains(char::is_whitespace) {
        format!("@\"{path}\"")
    } else {
        format!("@{path}")
    }
}

#[derive(Default)]
pub(crate) struct FileSearch {
    pub(crate) roots: Option<Vec<PathBuf>>,
    pub(crate) ready: Arc<Notify>,
    worker: RefCell<Option<Worker>>,
}

struct Worker {
    requests: mpsc::Sender<String>,
    responses: mpsc::Receiver<(String, Vec<String>)>,
    query: Option<String>,
    results: Option<Vec<String>>,
}

impl FileSearch {
    pub(super) fn clear(&self) {
        self.worker.borrow_mut().take();
    }

    pub(super) fn search(&self, cwd: &Path, query: &str) -> Option<Vec<String>> {
        let query = query.replace('\\', "/");
        let mut slot = self.worker.borrow_mut();
        let worker = slot.get_or_insert_with(|| {
            Worker::start(cwd.to_owned(), self.roots.clone(), self.ready.clone())
        });
        if worker.query.as_ref() != Some(&query) {
            worker.query = Some(query.clone());
            worker.results = None;
            if worker.requests.send(query).is_err() {
                return Some(Vec::new());
            }
        }
        for (needle, paths) in worker.responses.try_iter() {
            if worker.query.as_ref() == Some(&needle) {
                worker.results = Some(paths);
            }
        }
        worker.results.clone()
    }
}

impl Worker {
    fn start(cwd: PathBuf, roots: Option<Vec<PathBuf>>, ready: Arc<Notify>) -> Self {
        let (requests, incoming) = mpsc::channel::<String>();
        let (outgoing, responses) = mpsc::channel();
        thread::spawn(move || {
            let mut index = None;
            let mut matcher = Matcher::new(Config::DEFAULT.match_paths());
            while let Ok(first) = incoming.recv() {
                let mut query = incoming.try_iter().last().unwrap_or(first);
                if index.is_none() && uses_workspace_index(&query) {
                    index = workspace_paths(&cwd, roots.as_deref(), &incoming, &mut query);
                }
                let paths = candidates(
                    &cwd,
                    roots.as_deref(),
                    &query,
                    index.as_deref().unwrap_or_default(),
                    &mut matcher,
                );
                if outgoing.send((query, paths)).is_err() {
                    break;
                }
                ready.notify_one();
            }
        });
        Self {
            requests,
            responses,
            query: None,
            results: None,
        }
    }
}

fn is_git(name: &OsStr) -> bool {
    name.as_encoded_bytes().eq_ignore_ascii_case(b".git")
}

fn is_directory(kind: std::fs::FileType, path: &Path) -> bool {
    if kind.is_symlink() {
        path.is_dir()
    } else {
        kind.is_dir()
    }
}

fn workspace_walk(cwd: &Path) -> WalkBuilder {
    let mut walk = WalkBuilder::new(cwd);
    walk.hidden(false)
        .require_git(false)
        .filter_entry(|entry| !is_git(entry.file_name()));
    walk
}

fn uses_workspace_index(query: &str) -> bool {
    let path = Path::new(query);
    !query.is_empty()
        && !query.ends_with('/')
        && !path.starts_with("~")
        && path
            .components()
            .all(|part| matches!(part, Component::Normal(_) | Component::CurDir))
}

fn workspace_paths(
    cwd: &Path,
    roots: Option<&[PathBuf]>,
    incoming: &mpsc::Receiver<String>,
    query: &mut String,
) -> Option<Vec<String>> {
    let mut paths = Vec::new();
    let mut walk = workspace_walk(cwd);
    if let Some(roots) = roots {
        for root in roots.iter().filter(|r| r.as_path() != cwd) {
            walk.add(root);
        }
    }
    for (i, entry) in walk.build().flatten().enumerate() {
        if i.is_multiple_of(256) {
            match incoming.try_recv() {
                Err(mpsc::TryRecvError::Disconnected) => return None,
                Ok(next) => {
                    *query = incoming.try_iter().last().unwrap_or(next);
                    if !uses_workspace_index(query) {
                        return None;
                    }
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if entry.depth() < 2 && entry.path().starts_with(cwd)
            || roots.is_some_and(|r| {
                jarvix_transport::directory::resolve_path(r, entry.path()).is_err()
            })
        {
            continue;
        }
        let directory = entry
            .file_type()
            .is_some_and(|kind| is_directory(kind, entry.path()));
        paths.push(display_path(cwd, entry.path(), directory));
    }
    Some(paths)
}

fn children(cwd: &Path, directory: &Path, needle: &str) -> Vec<String> {
    let Ok(entries) = directory.read_dir() else {
        return Vec::new();
    };
    let mut rules = workspace_walk(cwd).build_matchers().remove(0);
    let respect_ignore = directory.strip_prefix(cwd).is_ok_and(|relative| {
        relative.as_os_str().is_empty() || !rules.matched(relative, true).is_ignore()
    });
    let prefix = needle.to_lowercase();
    let mut paths = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        if is_git(&name) {
            continue;
        }
        let explicit =
            !prefix.is_empty() && name.to_string_lossy().to_lowercase().starts_with(&prefix);
        let path = entry.path();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let directory = is_directory(kind, &path);
        if respect_ignore
            && !explicit
            && let Ok(relative) = path.strip_prefix(cwd)
            && rules.matched(relative, directory).is_ignore()
        {
            continue;
        }
        paths.push(display_path(cwd, &path, directory));
    }
    paths
}

fn candidates(
    cwd: &Path,
    roots: Option<&[PathBuf]>,
    query: &str,
    index: &[String],
    matcher: &mut Matcher,
) -> Vec<String> {
    let split = query.rfind('/').map_or(0, |i| i + 1);
    let (prefix, needle) = query.split_at(split);
    let Some(directory) = resolve_path(cwd, Path::new(prefix)) else {
        return Vec::new();
    };
    if directory.iter().any(is_git)
        || roots.is_some_and(|r| jarvix_transport::directory::resolve_path(r, &directory).is_err())
    {
        return Vec::new();
    }
    let mut local = children(cwd, &directory, needle);
    if let Some(roots) = roots {
        if prefix.is_empty() {
            local.extend(
                roots
                    .iter()
                    .filter(|p| p.as_path() != cwd)
                    .map(|p| display_path(cwd, p, true)),
            );
        }
        local.retain(|p| jarvix_transport::directory::resolve_path(roots, Path::new(p)).is_ok());
    }
    let recursive = uses_workspace_index(query);
    let workspace = if recursive { index } else { &[] };
    let pattern = Atom::new(
        if recursive {
            query.trim_start_matches("./")
        } else {
            needle
        },
        CaseMatching::Ignore,
        Normalization::Smart,
        AtomKind::Fuzzy,
        false,
    );
    let mut buf = Vec::new();
    let mut matches = Vec::new();
    let mut seen = HashSet::new();
    for path in local.iter().chain(workspace) {
        let name = if recursive {
            path.as_str()
        } else {
            Path::new(path)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(path)
        };
        if let Some(score) = pattern.score(Utf32Str::new(name, &mut buf), matcher)
            && (prefix.is_empty() || seen.insert(path))
        {
            matches.push((Reverse(score), path.len(), path));
        }
    }
    if matches.len() > MAX_RESULTS {
        matches.select_nth_unstable(MAX_RESULTS);
        matches.truncate(MAX_RESULTS);
    }
    matches.sort_unstable();
    matches
        .into_iter()
        .map(|(_, _, path)| path.clone())
        .collect()
}
