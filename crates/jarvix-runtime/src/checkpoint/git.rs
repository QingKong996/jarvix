#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::{
    env,
    ffi::OsStr,
    fs,
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use super::{CheckpointError, DiffSummary};

const JARVIX_DIR: &str = ".jarvix";
const JARVIX_HOME_ENV: &str = "JARVIX_HOME";
const CHECKPOINTS_SUBDIR: &str = "checkpoints";
pub(super) const BASELINE_BYTES_FILE: &str = "jarvix-baseline-bytes";
const TURN_ORDINAL_FILE: &str = "jarvix-turn-seq";
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub(super) fn base_git_command(shadow_dir: &Path, work_tree: Option<&Path>) -> Command {
    let null_cfg = if cfg!(windows) { "NUL" } else { "/dev/null" };
    let mut cmd = Command::new("git");
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd.env_remove("GIT_WORK_TREE")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_OBJECT_DIRECTORY")
        .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
        .env("GIT_DIR", shadow_dir)
        .env("GIT_INDEX_FILE", shadow_dir.join("index"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", null_cfg)
        .env("GIT_TERMINAL_PROMPT", "0")
        .args([
            "-c",
            "core.autocrlf=false",
            "-c",
            "core.longpaths=true",
            "-c",
            "core.quotepath=false",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "gc.auto=0",
        ]);
    if let Some(work_tree) = work_tree {
        cmd.env("GIT_WORK_TREE", work_tree);
    }
    cmd
}

pub(super) fn run_command_with_timeout(
    mut cmd: Command,
    stdin_bytes: Option<&[u8]>,
    timeout: Duration,
) -> Result<Vec<u8>, CheckpointError> {
    cmd.stdin(if stdin_bytes.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    })
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());

    let mut child = cmd.spawn()?;
    if let Some(bytes) = stdin_bytes
        && let Some(mut stdin) = child.stdin.take()
    {
        stdin.write_all(bytes)?;
    }
    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();
    let out_handle = thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(ref mut pipe) = stdout_pipe {
            let _ = pipe.read_to_end(&mut buf);
        }
        buf
    });
    let err_handle = thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(ref mut pipe) = stderr_pipe {
            let _ = pipe.read_to_end(&mut buf);
        }
        buf
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            let _ = out_handle.join();
            let _ = err_handle.join();
            return Err(CheckpointError::Timeout);
        }
        thread::sleep(Duration::from_millis(10));
    };

    let stdout = out_handle.join().unwrap_or_default();
    let stderr = err_handle.join().unwrap_or_default();
    if !status.success() {
        let detail = String::from_utf8_lossy(&stderr).trim().to_owned();
        return Err(CheckpointError::Git(detail));
    }
    Ok(stdout)
}

pub(super) fn parse_diff_tree_z(raw: &[u8]) -> (Vec<String>, Vec<String>, DiffSummary) {
    let mut remove_paths = Vec::new();
    let mut restore_paths = Vec::new();
    let mut summary = DiffSummary::default();

    let mut parts = raw.split(|&b| b == 0).filter(|slice| !slice.is_empty());
    while let (Some(status), Some(path_bytes)) = (parts.next(), parts.next()) {
        let path = String::from_utf8_lossy(path_bytes).into_owned();
        match status.first().copied() {
            Some(b'A') => {
                summary.added += 1;
                remove_paths.push(path);
            }
            Some(b'M' | b'T') => {
                summary.modified += 1;
                restore_paths.push(path);
            }
            Some(b'D') => {
                summary.deleted += 1;
                restore_paths.push(path);
            }
            _ => {}
        }
    }
    (remove_paths, restore_paths, summary)
}

pub(super) fn remove_workspace_file(project_root: &Path, rel: &str) -> io::Result<()> {
    let rel_path = Path::new(rel);
    if rel_path.components().any(|component| {
        matches!(
            component,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        )
    }) {
        return Ok(());
    }
    let full = project_root.join(rel_path);
    let Ok(meta) = fs::symlink_metadata(&full) else {
        return Ok(());
    };
    if meta.is_file() || meta.file_type().is_symlink() {
        fs::remove_file(&full)?;
        let mut cursor = full.parent();
        while let Some(dir) = cursor {
            if dir == project_root {
                break;
            }
            if fs::remove_dir(dir).is_err() {
                break;
            }
            cursor = dir.parent();
        }
    }
    Ok(())
}

pub(super) fn default_checkpoints_dir(home: Option<&Path>) -> Option<PathBuf> {
    let custom = env::var_os(JARVIX_HOME_ENV);
    resolve_checkpoints_dir(custom.as_deref(), home)
}

pub(super) fn resolve_checkpoints_dir(
    jarvix_home: Option<&OsStr>,
    home: Option<&Path>,
) -> Option<PathBuf> {
    if let Some(custom) = jarvix_home
        && !custom.is_empty()
    {
        return Some(PathBuf::from(custom).join(CHECKPOINTS_SUBDIR));
    }
    home.map(|dir| dir.join(JARVIX_DIR).join(CHECKPOINTS_SUBDIR))
}

pub fn is_dangerous_root(root: &Path, home: Option<&Path>) -> bool {
    let cleaned = clean_path(root);
    if cleaned.parent().is_none() {
        return true;
    }
    home.is_some_and(|dir| clean_path(dir) == cleaned)
}

pub(super) use crate::project::clean_path;

pub fn workspace_hash(path: &Path) -> String {
    let normalized = clean_path(path).to_string_lossy().replace('\\', "/");
    let key = if cfg!(windows) {
        normalized.to_ascii_lowercase()
    } else {
        normalized
    };
    fnv1a_64_hex(&key)
}

pub(super) fn fnv1a_64_hex(key: &str) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in key.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}")
}

pub(super) fn next_global_turn_ordinal(shadow_dir: &Path) -> io::Result<u64> {
    let marker = shadow_dir.join(TURN_ORDINAL_FILE);
    let current = match fs::read_to_string(&marker) {
        Ok(raw) => raw.trim().parse::<u64>().map_err(io::Error::other)?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => 0,
        Err(e) => return Err(e),
    };
    let next = current
        .checked_add(1)
        .ok_or_else(|| io::Error::other("Checkpoint ordinal overflow"))?;
    let mut temp = tempfile::NamedTempFile::new_in(shadow_dir)?;
    write!(&mut temp, "{next}")?;
    temp.as_file().sync_all()?;
    temp.persist(marker).map_err(|e| e.error)?;
    Ok(next)
}

pub(super) fn read_or_init_baseline_bytes(shadow_dir: &Path) -> u64 {
    let marker = shadow_dir.join(BASELINE_BYTES_FILE);
    if let Ok(raw) = fs::read_to_string(&marker)
        && let Ok(value) = raw.trim().parse::<u64>()
        && value > 0
    {
        return value;
    }
    let measured = dir_size_bytes(shadow_dir).max(1);
    let _ = fs::write(&marker, measured.to_string());
    measured
}

pub(super) fn calibrate_baseline_bytes(shadow_dir: &Path, measured_bytes: u64) {
    let marker = shadow_dir.join(BASELINE_BYTES_FILE);
    let current = read_or_init_baseline_bytes(shadow_dir);
    if measured_bytes > current {
        let _ = fs::write(&marker, measured_bytes.to_string());
    }
}

pub fn dir_size_bytes(root: &Path) -> u64 {
    let mut total = 0u64;
    let Ok(entries) = fs::read_dir(root) else {
        return 0;
    };
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.is_file() {
            total = total.saturating_add(meta.len());
        } else if meta.is_dir() {
            total = total.saturating_add(dir_size_bytes(&entry.path()));
        }
    }
    total
}
