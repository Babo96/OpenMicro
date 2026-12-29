//! Persisted application settings (JSON under the OS config directory).
//!
//! The settings file path is always passed in explicitly so headless tests can
//! use temp paths and never touch the real user configuration.
//!
//! ```text
//! macOS   ~/Library/Application Support/OpenMicro/settings.json
//! Windows %APPDATA%/OpenMicro/settings.json
//! Linux   $XDG_CONFIG_HOME/openmicro/settings.json  (else ~/.config/openmicro/settings.json)
//! ```

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Persisted settings. `Default` = empty settings (all defaults).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    /// Library root folder. `None` means the default (`~/Pictures/OpenMicro`).
    /// `OPENMICRO_LIBRARY_DIR` still takes precedence when set.
    #[serde(default)]
    pub library_root: Option<PathBuf>,
}

/// Settings file path for the current OS / user.
pub fn default_settings_path() -> PathBuf {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    #[cfg(target_os = "macos")]
    {
        home.join("Library")
            .join("Application Support")
            .join("OpenMicro")
            .join("settings.json")
    }
    #[cfg(target_os = "windows")]
    {
        match std::env::var_os("APPDATA") {
            Some(appdata) if !appdata.is_empty() => PathBuf::from(appdata)
                .join("OpenMicro")
                .join("settings.json"),
            _ => home
                .join("AppData")
                .join("Roaming")
                .join("OpenMicro")
                .join("settings.json"),
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
            if !xdg.is_empty() {
                return PathBuf::from(xdg).join("openmicro").join("settings.json");
            }
        }
        home.join(".config").join("openmicro").join("settings.json")
    }
}

/// Load settings from `path`. A missing or invalid file yields defaults
/// (invalid JSON is logged and ignored rather than failing startup).
pub fn load_settings(path: &Path) -> Settings {
    match std::fs::read_to_string(path) {
        Ok(text) => match serde_json::from_str::<Settings>(&text) {
            Ok(settings) => settings,
            Err(e) => {
                tracing::warn!(
                    path = %path.display(),
                    "ignoring invalid settings file: {e}"
                );
                Settings::default()
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Settings::default(),
        Err(e) => {
            tracing::warn!(path = %path.display(), "could not read settings: {e}");
            Settings::default()
        }
    }
}

/// Write settings to `path`, creating parent directories as needed.
pub fn save_settings(path: &Path, settings: &Settings) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("could not create {}: {e}", parent.display()))?;
        }
    }
    let json = serde_json::to_string_pretty(settings)
        .map_err(|e| format!("could not serialise settings: {e}"))?;
    std::fs::write(path, json).map_err(|e| format!("could not write {}: {e}", path.display()))
}

/// Normalise the "Library folder" text field value into the stored setting:
/// * empty / whitespace → `None` (use the default),
/// * `~` and `~/…` expand using `home`,
/// * relative paths are rejected (the user can use Browse…),
/// * a path equal to `default_root` is stored as `None`.
pub fn normalize_library_root(
    input: &str,
    default_root: &Path,
    home: Option<&Path>,
) -> Result<Option<PathBuf>, String> {
    let text = input.trim();
    if text.is_empty() {
        return Ok(None);
    }
    let expanded: PathBuf = if text == "~" {
        match home {
            Some(h) => h.to_path_buf(),
            None => {
                return Err(
                    "Cannot resolve ~ (HOME is not set) — enter an absolute folder path.".into(),
                )
            }
        }
    } else if let Some(rest) = text.strip_prefix("~/").or_else(|| text.strip_prefix("~\\")) {
        match home {
            Some(h) => h.join(rest),
            None => {
                return Err(
                    "Cannot resolve ~ (HOME is not set) — enter an absolute folder path.".into(),
                )
            }
        }
    } else {
        PathBuf::from(text)
    };
    if !expanded.is_absolute() {
        return Err("Enter an absolute folder path, or use Browse…".into());
    }
    let normalized = crate::library::absolutize(&expanded);
    if normalized == crate::library::absolutize(default_root) {
        return Ok(None);
    }
    Ok(Some(normalized))
}

// ---------------------------------------------------------------------------
// Tests (temp dirs only — never the real config directory)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(tag: &str) -> Self {
            static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let path = std::env::temp_dir().join(format!(
                "om_settings_{tag}_{}_{}_{}",
                std::process::id(),
                n,
                nanos
            ));
            std::fs::create_dir_all(&path).expect("create temp dir");
            Self { path }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn settings_roundtrip_with_temp_paths() {
        let tmp = TempDir::new("roundtrip");
        // Nested path: parent directories are created by save.
        let cfg = tmp
            .path
            .join("config")
            .join("OpenMicro")
            .join("settings.json");

        // Missing file -> defaults.
        assert_eq!(load_settings(&cfg), Settings::default());
        assert_eq!(load_settings(&cfg).library_root, None);

        // Save Some(root) -> load returns the same.
        let custom_root = tmp.path.join("My Library");
        let settings = Settings {
            library_root: Some(custom_root.clone()),
        };
        save_settings(&cfg, &settings).unwrap();
        assert!(cfg.is_file(), "settings file written under the temp dir");
        assert_eq!(load_settings(&cfg), settings);
        assert_eq!(
            load_settings(&cfg).library_root.as_deref(),
            Some(custom_root.as_path())
        );
        let raw: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&cfg).unwrap()).unwrap();
        assert_eq!(raw["library_root"], serde_json::json!(custom_root));

        // Save None (back to default) -> load returns None.
        save_settings(&cfg, &Settings { library_root: None }).unwrap();
        assert_eq!(load_settings(&cfg).library_root, None);

        // Invalid JSON -> defaults, no panic.
        std::fs::write(&cfg, "{not json").unwrap();
        assert_eq!(load_settings(&cfg), Settings::default());

        // Partial / empty object -> defaults (serde default).
        std::fs::write(&cfg, "{}").unwrap();
        assert_eq!(load_settings(&cfg), Settings::default());

        // Unknown fields are ignored.
        std::fs::write(&cfg, r#"{"library_root": null, "future_field": 1}"#).unwrap();
        assert_eq!(load_settings(&cfg), Settings::default());
    }

    #[test]
    fn library_root_precedence_env_over_setting_over_default() {
        let default = crate::library::default_library_root();
        assert!(
            default.ends_with("OpenMicro"),
            "default: {}",
            default.display()
        );
        assert!(default.ends_with(Path::new("Pictures").join("OpenMicro")) || cfg!(windows));

        let env = PathBuf::from("/tmp/om-env-root");
        let setting = PathBuf::from("/tmp/om-setting-root");

        // env > setting
        assert_eq!(
            crate::library::resolve_library_root(Some(&env), Some(&setting)),
            env
        );
        // setting > default
        assert_eq!(
            crate::library::resolve_library_root(None, Some(&setting)),
            setting
        );
        // default when neither is set
        assert_eq!(crate::library::resolve_library_root(None, None), default);
        // Empty env / setting values are treated as unset.
        assert_eq!(
            crate::library::resolve_library_root(Some(Path::new("")), Some(&setting)),
            setting
        );
        assert_eq!(
            crate::library::resolve_library_root(Some(Path::new("")), None),
            default
        );
        assert_eq!(
            crate::library::resolve_library_root(Some(Path::new("")), Some(Path::new(""))),
            default
        );
        // env alone
        assert_eq!(crate::library::resolve_library_root(Some(&env), None), env);
    }

    #[test]
    fn normalize_library_root_input() {
        // Use platform-absolute temp paths so the test is valid on Windows too.
        let home = std::env::temp_dir().join("om-settings-home");
        let default = home.join("Pictures").join("OpenMicro");
        // Empty -> None (default).
        assert_eq!(
            normalize_library_root("", &default, Some(&home)).unwrap(),
            None
        );
        assert_eq!(
            normalize_library_root("   ", &default, Some(&home)).unwrap(),
            None
        );
        // Default path (with or without trailing slash) -> None.
        assert_eq!(
            normalize_library_root(default.to_str().unwrap(), &default, Some(&home)).unwrap(),
            None
        );
        let trailing = format!(
            "{}{}",
            default.display(),
            std::path::MAIN_SEPARATOR
        );
        assert_eq!(
            normalize_library_root(&trailing, &default, Some(&home)).unwrap(),
            None
        );
        // ~ expansion and absolute custom path.
        assert_eq!(
            normalize_library_root("~/Pics/Boards", &default, Some(&home)).unwrap(),
            Some(home.join("Pics").join("Boards"))
        );
        assert_eq!(
            normalize_library_root("~", &default, Some(&home)).unwrap(),
            Some(home.clone())
        );
        let custom = std::env::temp_dir().join("om-custom-library");
        assert_eq!(
            normalize_library_root(&format!("  {}  ", custom.display()), &default, Some(&home))
                .unwrap(),
            Some(custom)
        );
        // Relative paths rejected.
        assert!(normalize_library_root("relative/path", &default, Some(&home)).is_err());
        // ~ without HOME rejected.
        assert!(normalize_library_root("~/x", &default, None).is_err());
    }
}
