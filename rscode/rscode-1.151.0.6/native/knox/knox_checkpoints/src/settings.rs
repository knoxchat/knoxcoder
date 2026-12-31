// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The settings `knox.checkpoints.*` and `~/.knoxcoder/checkpoint-config.json` (`checkpointSettings.ts`, `config.ts`,
//! `checkpointConfiguration.ts`). The defaults are those the editor lists for the settings (KN-382).

use crate::engine::classify::Tracking;
use crate::engine::format::file_size;
use crate::host::Host;
use knox_util::js;
use knox_util::log::Logger;
use serde::Serialize;
use serde_json::{Map, Value, json};
use std::collections::HashSet;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

const LOG: Logger = Logger("Checkpoints");

pub const DEFAULT_EXTENSIONS: &[&str] = &[
    "js", "jsx", "ts", "tsx", "py", "java", "cpp", "c", "cs", "go", "rs", "php", "rb", "swift", "kt", "html", "css", "scss", "json", "yaml", "yml", "md", "txt",
];

/// The settings that the engine reads; a change of one takes effect at once.
pub const ENGINE_KEYS: [&str; 11] = [
    "maxFileSizeBytes",
    "captureBinaryFiles",
    "enableCompression",
    "encryptAtRest",
    "trackedExtensions",
    "maxCheckpoints",
    "maxStorageBytes",
    "maxFilesPerCheckpoint",
    "retentionDays",
    "autoCleanup",
    "cleanupIntervalHours",
];

/// The settings of automatic checkpoints on the settings page, under their names in `checkpoint-config.json`.
const AUTO_KEYS: [(&str, &str); 4] = [
    ("autoEnabled", "enabled"),
    ("autoMinIntervalMs", "minIntervalMs"),
    ("autoFileChangeThreshold", "fileChangeThreshold"),
    ("autoShowNotifications", "showNotifications"),
];

fn setting_id(key: &str) -> String {
    format!("knox.checkpoints.{key}")
}

/// What the engine works with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    /// 0 for no limit: ignore rules cut the walk, not the depth.
    pub max_scan_depth: usize,
    pub max_file_size: u64,
    pub tracking: Tracking,
    pub compress: bool,
    pub encrypt: bool,
    pub max_checkpoints: usize,
    pub max_storage_bytes: u64,
    /// Only warns: a checkpoint is never cut.
    pub max_files: usize,
    pub retention_days: u32,
    pub auto_cleanup: bool,
    pub cleanup_interval_hours: u64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            max_scan_depth: 0,
            max_file_size: 5_242_880,
            tracking: Tracking { binaries: true, extensions: HashSet::new() },
            compress: true,
            encrypt: false,
            max_checkpoints: 1000,
            max_storage_bytes: 1_000_000_000,
            max_files: 10_000,
            retention_days: 7,
            auto_cleanup: true,
            cleanup_interval_hours: 24,
        }
    }
}

impl Settings {
    pub const LEAST_MAX_FILE_SIZE: u64 = 1024;

    /// Takes over what is valid in `config`; the rest stays as it is.
    pub fn apply(&mut self, config: &Map<String, Value>) {
        let number = |key: &str, least: f64| config.get(key).and_then(Value::as_f64).filter(|number| *number >= least).map(f64::floor);
        let flag = |key: &str| config.get(key).and_then(Value::as_bool);
        if let Some(bytes) = number("maxFileSizeBytes", Self::LEAST_MAX_FILE_SIZE as f64) {
            self.max_file_size = bytes as u64;
        }
        if let Some(count) = number("maxCheckpoints", 1.0) {
            self.max_checkpoints = count as usize;
        }
        if let Some(bytes) = number("maxStorageBytes", 1.0) {
            self.max_storage_bytes = bytes as u64;
        }
        if let Some(count) = number("maxFilesPerCheckpoint", 1.0) {
            self.max_files = count as usize;
        }
        if let Some(days) = number("retentionDays", 1.0) {
            self.retention_days = days as u32;
        }
        if let Some(hours) = number("cleanupIntervalHours", 1.0) {
            self.cleanup_interval_hours = hours as u64;
        }
        self.tracking.binaries = flag("captureBinaryFiles").unwrap_or(self.tracking.binaries);
        self.compress = flag("enableCompression").unwrap_or(self.compress);
        self.encrypt = flag("encryptAtRest").unwrap_or(self.encrypt);
        self.auto_cleanup = flag("autoCleanup").unwrap_or(self.auto_cleanup);
        if let Some(extensions) = config.get("trackedExtensions").and_then(Value::as_array) {
            let extensions = extensions.iter().filter_map(Value::as_str).map(|extension| extension.to_lowercase().trim_start_matches('.').to_owned());
            self.tracking.extensions = extensions.filter(|extension| !extension.is_empty()).collect();
        }
        LOG.info(format!(
            "Checkpoint settings: maxFileSize={}, binaryCapture={}, compression={}, encryptAtRest={}, extraExtensions={}, maxCheckpoints={}, \
             maxStorageBytes={}, maxFilesPerCheckpoint={}, retentionDays={}, autoCleanup={}",
            file_size(self.max_file_size),
            self.tracking.binaries,
            self.compress,
            self.encrypt,
            self.tracking.extensions.len(),
            self.max_checkpoints,
            file_size(self.max_storage_bytes),
            self.max_files,
            self.retention_days,
            self.auto_cleanup,
        ));
    }
}

/// `checkpoint-config.json`, empty when there is none.
fn read_file(file: &Path) -> Map<String, Value> {
    let read = fs::read(file).map_err(|error| (error.kind() == ErrorKind::NotFound, error.to_string()));
    match read.and_then(|bytes| serde_json::from_slice(&bytes).map_err(|error| (false, error.to_string()))) {
        Ok(config) => config,
        Err((missing, error)) => {
            if !missing {
                LOG.warn(format!("Cannot read {}: {error}", file.display()));
            }
            Map::new()
        }
    }
}

/// What the engine works with now: the file, then the settings of the editor.
pub fn engine_config(host: &dyn Host, file: &Path) -> Map<String, Value> {
    let mut config = read_file(file);
    let settings = ENGINE_KEYS.iter().filter_map(|key| Some(((*key).to_owned(), host.setting(&setting_id(key)).filter(|value| !value.is_null())?)));
    config.extend(settings);
    config
}

pub fn default_config() -> Map<String, Value> {
    let settings = Settings::default();
    let config = json!({
        "maxCheckpoints": settings.max_checkpoints,
        "retentionDays": settings.retention_days,
        "maxStorageBytes": settings.max_storage_bytes,
        "maxFilesPerCheckpoint": settings.max_files,
        "maxFileSizeBytes": settings.max_file_size,
        "captureBinaryFiles": settings.tracking.binaries,
        "enableCompression": settings.compress,
        "encryptAtRest": settings.encrypt,
        "enableAutoCheckpoints": true,
        "trackedExtensions": DEFAULT_EXTENSIONS,
        "autoCleanup": settings.auto_cleanup,
        "cleanupIntervalHours": settings.cleanup_interval_hours,
    });
    config.as_object().cloned().unwrap_or_default()
}

fn auto_defaults() -> impl Iterator<Item = (&'static str, &'static str, Value)> {
    let defaults = serde_json::to_value(AutoSettings::default()).unwrap_or_default();
    AUTO_KEYS.into_iter().map(move |(key, setting)| (key, setting, defaults[setting].clone()))
}

/// The settings page: defaults, then the file, then the settings of the editor.
pub fn page_config(host: &dyn Host, file: &Path) -> Map<String, Value> {
    let mut config = default_config();
    let keys: Vec<String> = config.keys().cloned().collect();
    config.extend(auto_defaults().map(|(key, _, value)| (key.into(), value)));
    config.extend(read_file(file));
    config.extend(keys.into_iter().filter_map(|key| host.setting(&setting_id(&key)).map(|value| (key, value))));
    config.extend(auto_defaults().filter_map(|(key, setting, _)| Some((key.to_owned(), host.setting(&setting_id(&format!("auto.{setting}")))?))));
    config
}

/// Saves what the settings page sends, in the file and in the settings of the editor. What else the file has stays.
pub async fn save_page_config(host: &dyn Host, file: &Path, config: &Map<String, Value>) -> anyhow::Result<()> {
    // The settings alone are enough to go on.
    let mut saved = read_file(file);
    saved.extend(config.clone());
    if let Err(error) = js::stringify_pretty(&saved).map_err(anyhow::Error::from).and_then(|text| Ok(fs::write(file, text)?)) {
        LOG.error(format!("Cannot save {}: {error}", file.display()));
    }
    for key in default_config().keys() {
        host.set_setting(&setting_id(key), config.get(key).cloned()).await?;
    }
    for (key, setting, default) in auto_defaults() {
        let same_type = |value: &&Value| std::mem::discriminant(*value) == std::mem::discriminant(&default);
        let value = config.get(key).filter(same_type).unwrap_or(&default).clone();
        host.set_setting(&setting_id(&format!("auto.{setting}")), Some(value)).await?;
    }
    Ok(())
}

/// Declares a group of settings with their defaults, and how it is read from the editor.
macro_rules! group {
    ($(#[$meta:meta])* $name:ident, $prefix:literal { $($field:ident = $setting:literal: $ty:ty = $default:expr;)* }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
        pub struct $name { $(#[serde(rename = $setting)] pub $field: $ty),* }

        impl Default for $name {
            fn default() -> Self {
                Self { $($field: $default),* }
            }
        }

        impl $name {
            pub fn read(host: &dyn Host) -> Self {
                let read = |setting: &str| host.setting(&format!("knox.checkpoints.{}.{setting}", $prefix));
                Self { $($field: read($setting).and_then(|value| serde_json::from_value(value).ok()).unwrap_or($default)),* }
            }
        }
    };
}

group!(
    /// `knox.checkpoints.auto`.
    AutoSettings, "auto" {
        enabled = "enabled": bool = true;
        min_interval_ms = "minIntervalMs": u64 = 60_000;
        max_interval_ms = "maxIntervalMs": u64 = 300_000;
        file_change_threshold = "fileChangeThreshold": usize = 5;
        checkpoint_before_risky = "checkpointBeforeRisky": bool = true;
        max_undo_stack = "maxUndoStack": usize = 50;
        show_notifications = "showNotifications": bool = false;
        debounce_ms = "debounceMs": u64 = 3_000;
    }
);

group!(
    /// `knox.checkpoints.smart`. Its `maxCheckpoints` is deprecated and ignored.
    SmartSettings, "smart" {
        enabled = "enabled": bool = true;
        agent_mode_only = "agentModeOnly": bool = true;
        max_tracked_files = "maxTrackedFiles": usize = 100;
        max_memory_usage_mb = "maxMemoryUsageMB": u64 = 50;
        max_file_size_kb = "maxFileSizeKB": u64 = 5120;
        verbose_logging = "verboseLogging": bool = false;
        enable_metrics = "enableMetrics": bool = true;
    }
);

group!(
    /// `knox.checkpoints.inlineDiff`.
    InlineDiffSettings, "inlineDiff" {
        enabled = "enabled": bool = false;
        show_line_decorations = "showLineDecorations": bool = true;
        show_gutter_icons = "showGutterIcons": bool = true;
        show_hover_previews = "showHoverPreviews": bool = true;
        show_code_lens = "showCodeLens": bool = true;
        highlight_word_changes = "highlightWordChanges": bool = true;
    }
);

fn on_unless_changed(host: &dyn Host, key: &str) -> bool {
    host.setting(&setting_id(key)).is_none_or(|value| value == true)
}

/// Stash unsaved work before a hard branch switch or a detached checkout (CP-39).
pub fn auto_stash_on_checkout(host: &dyn Host) -> bool {
    on_unless_changed(host, "autoStashOnCheckout")
}

/// Checkpoints that the AI makes by itself.
pub fn ai_checkpoints(host: &dyn Host) -> bool {
    on_unless_changed(host, "enableAutoCheckpoints")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TestHost;
    use knox_util::testing::TempDir;

    /// `contributes.configuration` of the 2.x `package.json`.
    fn contributed() -> Value {
        json!({
            "maxCheckpoints": 1000, "retentionDays": 7, "maxStorageBytes": 1_000_000_000, "maxFilesPerCheckpoint": 10_000, "maxFileSizeBytes": 5_242_880,
            "captureBinaryFiles": true, "enableCompression": true, "encryptAtRest": false, "enableAutoCheckpoints": true,
            "trackedExtensions": ["js", "jsx", "ts", "tsx", "py", "java", "cpp", "c", "cs", "go", "rs", "php", "rb", "swift", "kt", "html", "css", "scss",
                "json", "yaml", "yml", "md", "txt"],
            "autoCleanup": true, "cleanupIntervalHours": 24,
        })
    }

    #[test]
    fn the_defaults_are_the_contributed_ones() {
        assert_eq!(Value::Object(default_config()), contributed());
        assert!(ENGINE_KEYS.iter().all(|key| contributed().get(key).is_some()));
        assert_eq!(
            serde_json::to_value(AutoSettings::default()).unwrap(),
            json!({
                "enabled": true, "minIntervalMs": 60_000, "maxIntervalMs": 300_000, "fileChangeThreshold": 5, "checkpointBeforeRisky": true,
                "maxUndoStack": 50, "showNotifications": false, "debounceMs": 3_000,
            })
        );
        assert_eq!(
            serde_json::to_value(SmartSettings::default()).unwrap(),
            json!({
                "enabled": true, "agentModeOnly": true, "maxTrackedFiles": 100, "maxMemoryUsageMB": 50, "maxFileSizeKB": 5120, "verboseLogging": false,
                "enableMetrics": true,
            })
        );
        assert_eq!(
            serde_json::to_value(InlineDiffSettings::default()).unwrap(),
            json!({
                "enabled": false, "showLineDecorations": true, "showGutterIcons": true, "showHoverPreviews": true, "showCodeLens": true,
                "highlightWordChanges": true,
            })
        );
        let host = TestHost::default();
        assert!(ai_checkpoints(&host) && auto_stash_on_checkout(&host));
        host.set("knox.checkpoints.autoStashOnCheckout", json!(false));
        host.set("knox.checkpoints.auto.minIntervalMs", json!(15_000));
        assert!(!auto_stash_on_checkout(&host));
        assert_eq!(AutoSettings::read(&host), AutoSettings { min_interval_ms: 15_000, ..AutoSettings::default() });
    }

    #[test]
    fn values_that_make_no_sense_are_left_out() {
        let mut settings = Settings::default();
        let config = json!({
            "maxFileSizeBytes": 100, "maxCheckpoints": 0, "retentionDays": 2.9, "maxStorageBytes": "many", "encryptAtRest": 1,
            "trackedExtensions": [".LOG", "zip", "", 5], "enableCompression": false,
        });
        settings.apply(config.as_object().unwrap());
        let expected = Settings {
            retention_days: 2,
            compress: false,
            tracking: Tracking { binaries: true, extensions: ["log".into(), "zip".into()].into() },
            ..Settings::default()
        };
        assert_eq!(settings, expected);
    }

    #[tokio::test]
    async fn the_page_saves_the_file_and_the_settings() {
        let dir = TempDir::new("checkpoint-config");
        let file = dir.path().join("checkpoint-config.json");
        let host = TestHost::default();
        assert_eq!(page_config(&host, &file)["autoMinIntervalMs"], 60_000);

        fs::write(&file, r#"{"maxCheckpoints": 5, "autoEnabled": false, "retentionDays": 3}"#).unwrap();
        host.set("knox.checkpoints.maxCheckpoints", json!(9));
        let config = page_config(&host, &file);
        assert_eq!((&config["maxCheckpoints"], &config["autoEnabled"], &config["retentionDays"]), (&json!(9), &json!(false), &json!(3)));
        assert_eq!(engine_config(&host, &file)["maxCheckpoints"], 9);

        let mut page = config.clone();
        page.insert("maxCheckpoints".into(), json!(11));
        page.insert("autoMinIntervalMs".into(), json!("soon"));
        save_page_config(&host, &file, &page).await.unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&fs::read(&file).unwrap()).unwrap()["maxCheckpoints"], 11);
        assert_eq!(host.setting("knox.checkpoints.maxCheckpoints"), Some(json!(11)));
        assert_eq!(host.setting("knox.checkpoints.auto.minIntervalMs"), Some(json!(60_000)));
        assert_eq!(host.setting("knox.checkpoints.auto.enabled"), Some(json!(false)));

        fs::write(&file, "{broken").unwrap();
        assert_eq!(page_config(&host, &file)["maxCheckpoints"], 11);
    }
}
