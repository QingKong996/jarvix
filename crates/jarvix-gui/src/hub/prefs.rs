use crate::state::{Locale, LocalePreference, SidebarWidths, ThemePreference};
use std::{
    env, fs,
    io::Write,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct GuiPrefs {
    pub(super) locale: LocalePreference,
    pub(super) theme: ThemePreference,
    pub(super) desktop_notifications: bool,
    pub(super) sidebar_widths: SidebarWidths,
}

impl Default for GuiPrefs {
    fn default() -> Self {
        Self {
            locale: LocalePreference::default(),
            theme: ThemePreference::default(),
            desktop_notifications: true,
            sidebar_widths: SidebarWidths::default(),
        }
    }
}

pub(super) fn prefs_path(history: Option<&Path>) -> Option<PathBuf> {
    history
        .and_then(Path::parent)
        .map(|dir| dir.join("gui.json"))
}

pub(super) fn detect_system_locale() -> Locale {
    for var in ["JARVIX_LANG", "LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(value) = env::var(var)
            && !value.trim().is_empty()
        {
            return Locale::detect_from_tag(&value);
        }
    }
    detect_os_locale()
}

#[cfg(target_os = "windows")]
fn detect_os_locale() -> Locale {
    unsafe extern "system" {
        fn GetUserDefaultUILanguage() -> u16;
    }
    let lang_id = unsafe { GetUserDefaultUILanguage() };
    let primary = lang_id & 0x03FF;
    if primary == 0x0004 {
        Locale::ZhCn
    } else {
        Locale::En
    }
}

#[cfg(not(target_os = "windows"))]
fn detect_os_locale() -> Locale {
    Locale::En
}

pub(super) fn read_prefs(path: Option<&Path>) -> GuiPrefs {
    let Some(path) = path else {
        return GuiPrefs::default();
    };
    let value = match fs::read_to_string(path)
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).map_err(Into::into))
    {
        Ok(value) => value,
        Err(error) => {
            if error.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(path = %path.display(), "Cannot read GUI preferences: {error}");
            }
            return GuiPrefs::default();
        }
    };
    let locale = value
        .get("locale")
        .and_then(serde_json::Value::as_str)
        .and_then(LocalePreference::parse)
        .unwrap_or_default();
    let theme = value
        .get("theme")
        .and_then(serde_json::Value::as_str)
        .and_then(ThemePreference::parse)
        .unwrap_or_default();
    let desktop_notifications = value
        .get("desktop_notifications")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(true);
    let defaults = SidebarWidths::default();
    let width = |key: &str, min: u16, fallback: u16| {
        value
            .get(key)
            .and_then(serde_json::Value::as_u64)
            .and_then(|n| u16::try_from(n).ok())
            .filter(|n| *n >= min)
            .unwrap_or(fallback)
    };
    GuiPrefs {
        locale,
        theme,
        desktop_notifications,
        sidebar_widths: SidebarWidths {
            left: width("left_sidebar_width", SidebarWidths::MIN_LEFT, defaults.left),
            right: width(
                "right_sidebar_width",
                SidebarWidths::MIN_RIGHT,
                defaults.right,
            ),
        },
    }
}

pub(super) fn write_prefs(path: &Path, prefs: &GuiPrefs) -> std::io::Result<()> {
    let parent = path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    let payload = serde_json::json!({
        "locale": prefs.locale.as_str(),
        "theme": prefs.theme.as_str(),
        "desktop_notifications": prefs.desktop_notifications,
        "left_sidebar_width": prefs.sidebar_widths.left,
        "right_sidebar_width": prefs.sidebar_widths.right,
    });
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer_pretty(&mut temp, &payload)?;
    temp.write_all(b"\n")?;
    temp.as_file().sync_all()?;
    temp.persist(path)?;
    Ok(())
}
