use std::{
    collections::BTreeMap,
    fs,
    io::{self, Write},
    path::Path,
};

use tempfile::NamedTempFile;
use toml_edit::{DocumentMut, Item, Table, TableLike, de, ser};
use tracing::warn;

use super::{AppConfig, ProviderConfig};

pub(super) fn load(path: &Path) -> AppConfig {
    read(path).map(|file| file.config).unwrap_or_else(|error| {
        warn!("{error}");
        AppConfig::default()
    })
}

struct ConfigFile {
    source: Option<String>,
    document: DocumentMut,
    config: AppConfig,
}

fn read_source(path: &Path) -> Result<Option<String>, String> {
    match fs::read_to_string(path) {
        Ok(raw) => Ok(Some(raw)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("failed to read {}: {error}", path.display())),
    }
}

fn read(path: &Path) -> Result<ConfigFile, String> {
    let source = read_source(path)?;
    let raw = source.as_deref().unwrap_or_default();
    let document = raw.parse::<DocumentMut>().map_err(|error| {
        let line = error.span().map_or(1, |span| {
            raw.as_bytes()[..span.start]
                .iter()
                .filter(|&&b| b == b'\n')
                .count()
                + 1
        });
        format!(
            "invalid TOML in {} at line {line}: {}",
            path.display(),
            error.message()
        )
    })?;
    let config = decode(document.clone(), path)
        .map_err(|error| format!("invalid config in {}: {error}", path.display()))?;
    Ok(ConfigFile {
        source,
        document,
        config,
    })
}

fn decode(mut document: DocumentMut, path: &Path) -> Result<AppConfig, String> {
    let providers = document.remove("providers");
    let mut config: AppConfig = de::from_document(document).map_err(|e| e.to_string())?;
    for role in [&mut config.utility, &mut config.subagent]
        .into_iter()
        .flatten()
    {
        role.model = role.model.trim().to_owned();
        if role.model.is_empty() {
            return Err("role model cannot be empty".into());
        }
    }
    config.providers = decode_entries(providers, path, "providers", |mut table, label| {
        let models = table.remove("models");
        let mut provider: ProviderConfig =
            de::from_document(DocumentMut::from(table)).map_err(|e| e.to_string())?;
        provider.models = decode_entries(models, path, &format!("{label}.models"), |model, _| {
            de::from_document(DocumentMut::from(model)).map_err(|e| e.to_string())
        })?;
        Ok(provider)
    })?;
    Ok(config)
}

fn decode_entries<T>(
    item: Option<Item>,
    path: &Path,
    label: &str,
    decode: impl Fn(Table, &str) -> Result<T, String>,
) -> Result<BTreeMap<String, T>, String> {
    let mut entries = BTreeMap::new();
    let Some(item) = item else {
        return Ok(entries);
    };
    let table = item
        .into_table()
        .map_err(|_| format!("{label} must be a table"))?;
    for (id, entry) in table {
        let key = format!("{label}.{id}");
        let result = entry
            .into_table()
            .map_err(|_| "expected a table".to_owned())
            .and_then(|table| decode(table, &key));
        match result {
            Ok(value) => {
                entries.insert(id, value);
            }
            Err(error) => warn!("skipping {key} in {}: {error}", path.display()),
        }
    }
    Ok(entries)
}

pub(super) fn update(
    path: &Path,
    mutate: impl FnOnce(&mut AppConfig),
) -> Result<AppConfig, String> {
    let ConfigFile {
        source,
        mut document,
        config: mut original,
    } = read(path)?;
    let mut config = original.clone();
    mutate(&mut config);
    if original == config && source.is_some() {
        return Ok(config);
    }
    prepare_entries(&mut document, &mut original, &config)?;
    let before = ser::to_document(&original).map_err(|e| e.to_string())?;
    let after = ser::to_document(&config).map_err(|e| e.to_string())?;
    apply_changes(document.as_table_mut(), before.as_table(), after.as_table())?;
    let mut content = document.to_string();
    if source.as_deref().is_some_and(|raw| raw.contains("\r\n")) {
        content = content.replace('\n', "\r\n");
    }
    write_atomic(path, source.as_deref(), &content)
        .map_err(|error| format!("failed to write {}: {error}", path.display()))?;
    Ok(config)
}

fn prepare_entries(
    document: &mut DocumentMut,
    original: &mut AppConfig,
    config: &AppConfig,
) -> Result<(), String> {
    let Some(providers) = document
        .get_mut("providers")
        .and_then(Item::as_table_like_mut)
    else {
        return Ok(());
    };
    for (id, provider) in &config.providers {
        let Some(entry) = providers.get_mut(id) else {
            continue;
        };
        let Some(previous) = original.providers.get_mut(id) else {
            return Err(format!(
                "fix invalid provider `{id}` in config.toml before saving"
            ));
        };
        let Some(models) = entry
            .as_table_like_mut()
            .and_then(|table| table.get_mut("models"))
            .and_then(Item::as_table_like_mut)
        else {
            continue;
        };
        let added: Vec<_> = provider
            .models
            .keys()
            .filter(|key| !previous.models.contains_key(*key))
            .collect();
        for key in &added {
            if models.contains_key(key) {
                return Err(format!(
                    "fix invalid model `{id}::{key}` in config.toml before saving"
                ));
            }
        }
        // Model renames are the only operation that removes a model and adds one in the same edit.
        if let [new] = added.as_slice()
            && let Some(old) = previous
                .models
                .keys()
                .find(|key| !provider.models.contains_key(*key))
                .cloned()
            && let Some(item) = models.remove(&old)
            && let Some(detail) = previous.models.remove(&old)
        {
            models.insert(new, item);
            previous.models.insert((*new).clone(), detail);
        }
    }
    Ok(())
}

// Compare the two typed snapshots so fields omitted by Serde stay in the original document.
fn apply_changes(
    target: &mut dyn TableLike,
    before: &dyn TableLike,
    after: &dyn TableLike,
) -> Result<(), String> {
    for (key, _) in before.iter() {
        if !after.contains_key(key) {
            target.remove(key);
        }
    }
    for (key, next) in after.iter() {
        let previous = before.get(key);
        if let Some(next_table) = next.as_table_like() {
            let empty = Table::new();
            let previous_table = previous.and_then(Item::as_table_like).unwrap_or(&empty);
            if !target.contains_key(key) {
                let mut table = Table::new();
                table.set_implicit(
                    !next_table.is_empty() && next_table.iter().all(|(_, v)| v.is_table_like()),
                );
                target.insert(key, Item::Table(table));
            }
            let current = target
                .get_mut(key)
                .and_then(Item::as_table_like_mut)
                .ok_or_else(|| format!("cannot edit invalid config entry `{key}`"))?;
            apply_changes(current, previous_table, next_table)?;
        } else if previous.is_none_or(|old| old.to_string() != next.to_string()) {
            let mut replacement = next.clone();
            if let Some(existing) = target.get_mut(key) {
                if let (Some(old), Some(new)) = (existing.as_value(), replacement.as_value_mut()) {
                    *new.decor_mut() = old.decor().clone();
                }
                *existing = replacement;
            } else {
                target.insert(key, replacement);
            }
        }
    }
    Ok(())
}

fn write_atomic(path: &Path, source: Option<&str>, content: &str) -> io::Result<()> {
    let target = match fs::canonicalize(path) {
        Ok(target) => target,
        Err(error) if error.kind() == io::ErrorKind::NotFound => path.to_owned(),
        Err(error) => return Err(error),
    };
    let parent = target.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    let mut temp = NamedTempFile::new_in(parent)?;
    temp.write_all(content.as_bytes())?;
    temp.as_file().sync_all()?;
    if let Some(original) = source {
        if fs::read_to_string(&target)? != original {
            return Err(io::Error::other(
                "config changed while saving, retry the edit",
            ));
        }
        temp.persist(target)?;
    } else {
        temp.persist_noclobber(target)?;
    }
    Ok(())
}
