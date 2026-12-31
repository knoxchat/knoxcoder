// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The settings of the checkpoints as a form (`checkpoints/config.ts`): what the user typed, its checks, and saving.

use std::collections::HashMap;

use knox_types::protocol::host::CheckpointConfig;
use knox_util::i18n::Language;
use knox_util::js;

use crate::text::Text;

const KB: i64 = 1024;
const MB: i64 = 1024 * KB;
const GB: i64 = 1024 * MB;
const UNITS: [(&str, i64); 4] = [("B", 1), ("KB", KB), ("MB", MB), ("GB", GB)];

/// `1.5 GB`; without a unit they are bytes.
fn parse_size(text: &str) -> Option<i64> {
    let found = re!(r"^(\d+(?:\.\d+)?)\s*([A-Za-z]*)$").captures(js::trim(text))?;
    let unit = if found[2].is_empty() { "B".into() } else { found[2].to_uppercase() };
    let (_, bytes) = UNITS.iter().find(|(name, _)| *name == unit)?;
    let size: f64 = found[1].parse().ok()?;
    (size > 0.0).then(|| js::round(size * *bytes as f64) as i64)
}

/// `1.0 GB`
fn format_size(bytes: i64) -> String {
    let (name, unit) = UNITS.iter().rev().find(|(_, unit)| bytes >= *unit).unwrap_or(&UNITS[0]);
    format!("{} {name}", js::to_fixed(bytes as f64 / *unit as f64, usize::from(*unit > 1)))
}

fn parse_extensions(text: &str) -> Vec<String> {
    let mut extensions: Vec<String> = Vec::new();
    for extension in text.split(',').map(|text| js::trim(text).trim_start_matches('.').to_lowercase()) {
        if !extension.is_empty() && !extensions.contains(&extension) {
            extensions.push(extension);
        }
    }
    extensions
}

/// The number that the text starts with, or 1.
fn parse_number(text: &str) -> i64 {
    re!(r"^[+-]?\d+").find(js::trim(text)).and_then(|digits| digits.as_str().parse().ok()).unwrap_or(1)
}

/// A setting that is typed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Field {
    MaxCheckpoints,
    RetentionDays,
    MaxStorage,
    AutoInterval,
    FileThreshold,
    MaxFiles,
    MaxFileSize,
    Extensions,
}

impl Field {
    pub const ALL: [Self; 8] = [
        Self::MaxCheckpoints,
        Self::RetentionDays,
        Self::MaxStorage,
        Self::AutoInterval,
        Self::FileThreshold,
        Self::MaxFiles,
        Self::MaxFileSize,
        Self::Extensions,
    ];

    /// The least and the most of a number.
    pub fn range(self) -> Option<(i64, i64)> {
        match self {
            Self::MaxCheckpoints | Self::FileThreshold => Some((1, 10_000)),
            Self::RetentionDays => Some((1, 365)),
            Self::AutoInterval => Some((1, 3600)),
            Self::MaxFiles => Some((1, 100_000)),
            Self::MaxStorage | Self::MaxFileSize | Self::Extensions => None,
        }
    }

    fn least_size(self) -> Option<i64> {
        match self {
            Self::MaxStorage => Some(MB),
            Self::MaxFileSize => Some(KB),
            _ => None,
        }
    }

    pub fn placeholder(self) -> Option<Text> {
        match self {
            Self::MaxStorage => Some(Text::Plain("1 GB".into())),
            Self::MaxFileSize => Some(Text::Plain("5 MB".into())),
            Self::Extensions => Some(Text::key("fileExtensionsPlaceholder")),
            _ => None,
        }
    }

    fn error_key(self) -> &'static str {
        match self {
            Self::MaxCheckpoints => "checkpointInvalidMaxCheckpoints",
            Self::RetentionDays => "checkpointInvalidRetentionDays",
            Self::MaxStorage => "checkpointInvalidStorageSize",
            Self::AutoInterval => "checkpointInvalidAutoInterval",
            Self::FileThreshold => "checkpointInvalidAutoFileThreshold",
            Self::MaxFiles => "checkpointInvalidMaxFiles",
            Self::MaxFileSize => "checkpointInvalidFileSize",
            // Any list is one.
            Self::Extensions => "",
        }
    }
}

/// A setting that is on or off.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Switch {
    AutoCheckpoints,
    TimedAuto,
    Notifications,
    AutoCleanup,
    Compression,
    Encryption,
    BinaryFiles,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    Field(Field),
    Switch(Switch),
    /// One of [`INTERVALS`].
    Interval,
}

/// How often old checkpoints are removed: the hours, and their name.
pub const INTERVALS: [(i64, &str); 6] = [(1, "hourly"), (6, "every6Hours"), (12, "every12Hours"), (24, "daily"), (72, "every3Days"), (168, "weekly")];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConfigRow {
    pub control: Control,
    pub label_key: &'static str,
    pub help_key: &'static str,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigSection {
    pub title_key: &'static str,
    /// The name of its Lucide icon.
    pub icon: &'static str,
    pub rows: Vec<ConfigRow>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConfigStatus {
    Saved,
    /// With the error, when there is one.
    Failed(Option<String>),
    /// The highlighted settings must be right before they are saved.
    Invalid,
    /// The host did not answer: these are the defaults.
    Defaults,
    Reset,
}

impl ConfigStatus {
    pub fn is_error(&self) -> bool {
        matches!(self, Self::Failed(_) | Self::Invalid)
    }

    pub fn show(&self, language: Language) -> String {
        let text = |key| Text::key(key).show(language);
        match self {
            Self::Saved => text("checkpointConfigSaved"),
            Self::Failed(error) => format!("{}: {}", text("checkpointSaveFailed"), error.clone().unwrap_or_else(|| text("unknownError"))),
            Self::Invalid => text("checkpointFixValidationErrors"),
            Self::Defaults => text("checkpointUseDefaultConfig"),
            Self::Reset => text("checkpointResetToDefault"),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct ConfigForm {
    pub(crate) saved: CheckpointConfig,
    pub(crate) draft: CheckpointConfig,
    /// What a field holds while it is typed. It may not be a number or a size yet.
    typed: HashMap<Field, String>,
    /// It loads or saves: nothing can be changed.
    pub is_busy: bool,
    pub status: Option<ConfigStatus>,
}

impl ConfigForm {
    pub(crate) fn show(&mut self, config: CheckpointConfig, status: Option<ConfigStatus>) {
        self.typed.clear();
        (self.saved, self.draft, self.status) = (config.clone(), config, status);
    }

    pub(crate) fn set_draft(&mut self, config: CheckpointConfig, status: Option<ConfigStatus>) {
        self.typed.clear();
        (self.draft, self.status) = (config, status);
    }

    /// The settings that show now.
    pub fn sections(&self) -> Vec<ConfigSection> {
        let row = |control, label_key, help_key| ConfigRow { control, label_key, help_key };
        let field = |field, label_key, help_key| row(Control::Field(field), label_key, help_key);
        let switch = |switch, label_key, help_key| row(Control::Switch(switch), label_key, help_key);
        let mut automation = vec![
            switch(Switch::AutoCheckpoints, "enableAutoCheckpoints", "checkpointAutoCheckpointsHelp"),
            switch(Switch::TimedAuto, "enableTimedAutoCheckpoints", "checkpointTimedAutoHelp"),
        ];
        if self.draft.auto_enabled {
            automation.extend([
                field(Field::AutoInterval, "autoMinIntervalSeconds", "checkpointAutoIntervalHelp"),
                field(Field::FileThreshold, "autoFileChangeThreshold", "checkpointAutoFileThresholdHelp"),
                switch(Switch::Notifications, "autoShowNotifications", "checkpointAutoNotifyHelp"),
            ]);
        }
        automation.push(switch(Switch::AutoCleanup, "autoCleanup", "checkpointAutoCleanupHelp"));
        if self.draft.auto_cleanup {
            automation.push(row(Control::Interval, "cleanupInterval", "checkpointCleanupIntervalHelp"));
        }
        let storage = vec![
            field(Field::MaxCheckpoints, "maxCheckpoints", "checkpointMaxHelp"),
            field(Field::RetentionDays, "retentionPeriodDays", "checkpointRetentionHelp"),
            field(Field::MaxStorage, "maxStorageSize", "checkpointStorageHelp"),
        ];
        let performance = vec![
            field(Field::MaxFiles, "maxFilesPerCheckpoint", "checkpointMaxFilesHelp"),
            field(Field::MaxFileSize, "maxFileSize", "checkpointMaxFileSizeHelp"),
            switch(Switch::Compression, "enableCompression", "checkpointCompressionHelp"),
            switch(Switch::Encryption, "encryptAtRest", "checkpointEncryptAtRestHelp"),
        ];
        let tracking = vec![
            field(Field::Extensions, "trackedFileExtensions", "checkpointTrackedExtensionsHelp"),
            switch(Switch::BinaryFiles, "captureBinaryFiles", "checkpointCaptureBinaryHelp"),
        ];
        let section = |title_key, icon, rows| ConfigSection { title_key, icon, rows };
        vec![
            section("storageLimits", "hard-drive", storage),
            section("checkpointAutomation", "clock", automation),
            section("performanceSettings", "zap", performance),
            section("fileTracking", "file-text", tracking),
        ]
    }

    fn number(&mut self, field: Field) -> Option<&mut i64> {
        match field {
            Field::MaxCheckpoints => Some(&mut self.draft.max_checkpoints),
            Field::RetentionDays => Some(&mut self.draft.retention_days),
            Field::MaxStorage => Some(&mut self.draft.max_storage_bytes),
            Field::AutoInterval => Some(&mut self.draft.auto_min_interval_ms),
            Field::FileThreshold => Some(&mut self.draft.auto_file_change_threshold),
            Field::MaxFiles => Some(&mut self.draft.max_files_per_checkpoint),
            Field::MaxFileSize => Some(&mut self.draft.max_file_size_bytes),
            Field::Extensions => None,
        }
    }

    fn formatted(config: &CheckpointConfig, field: Field) -> String {
        match field {
            Field::MaxCheckpoints => config.max_checkpoints.to_string(),
            Field::RetentionDays => config.retention_days.to_string(),
            Field::MaxStorage => format_size(config.max_storage_bytes),
            Field::AutoInterval => js::number_to_string(js::round(config.auto_min_interval_ms as f64 / 1000.0)),
            Field::FileThreshold => config.auto_file_change_threshold.to_string(),
            Field::MaxFiles => config.max_files_per_checkpoint.to_string(),
            Field::MaxFileSize => format_size(config.max_file_size_bytes),
            Field::Extensions => config.tracked_extensions.join(", "),
        }
    }

    /// What the field holds.
    pub fn text(&self, field: Field) -> String {
        self.typed.get(&field).cloned().unwrap_or_else(|| Self::formatted(&self.draft, field))
    }

    pub(crate) fn set_text(&mut self, field: Field, text: &str) {
        self.typed.insert(field, text.into());
        let value = match field {
            Field::Extensions => {
                self.draft.tracked_extensions = parse_extensions(text);
                return;
            }
            Field::MaxStorage | Field::MaxFileSize => parse_size(text),
            Field::AutoInterval => Some(parse_number(text).saturating_mul(1000)),
            _ => Some(parse_number(text)),
        };
        if let Some((number, value)) = self.number(field).zip(value) {
            *number = value;
        }
    }

    /// The field lost the keyboard: it shows the value as it is saved. A size that is wrong stays for the user to correct.
    pub(crate) fn blur(&mut self, field: Field) {
        if field.least_size().is_none() || self.error_key(field).is_none() {
            self.typed.remove(&field);
        }
    }

    pub fn is_on(&self, switch: Switch) -> bool {
        match switch {
            Switch::AutoCheckpoints => self.draft.enable_auto_checkpoints,
            Switch::TimedAuto => self.draft.auto_enabled,
            Switch::Notifications => self.draft.auto_show_notifications,
            Switch::AutoCleanup => self.draft.auto_cleanup,
            Switch::Compression => self.draft.enable_compression,
            Switch::Encryption => self.draft.encrypt_at_rest,
            Switch::BinaryFiles => self.draft.capture_binary_files,
        }
    }

    pub(crate) fn toggle(&mut self, switch: Switch) {
        let value = match switch {
            Switch::AutoCheckpoints => &mut self.draft.enable_auto_checkpoints,
            Switch::TimedAuto => &mut self.draft.auto_enabled,
            Switch::Notifications => &mut self.draft.auto_show_notifications,
            Switch::AutoCleanup => &mut self.draft.auto_cleanup,
            Switch::Compression => &mut self.draft.enable_compression,
            Switch::Encryption => &mut self.draft.encrypt_at_rest,
            Switch::BinaryFiles => &mut self.draft.capture_binary_files,
        };
        *value = !*value;
    }

    pub fn interval(&self) -> i64 {
        self.draft.cleanup_interval_hours
    }

    /// Why the field cannot be saved. A size is judged by its text: the draft keeps the last one that was right.
    pub fn error_key(&self, field: Field) -> Option<&'static str> {
        let draft = &self.draft;
        let in_range = |value: i64| field.range().is_none_or(|(least, most)| (least..=most).contains(&value));
        let is_right = match field {
            Field::MaxCheckpoints => in_range(draft.max_checkpoints),
            Field::RetentionDays => in_range(draft.retention_days),
            Field::AutoInterval => (1000..=3_600_000).contains(&draft.auto_min_interval_ms),
            Field::FileThreshold => in_range(draft.auto_file_change_threshold),
            Field::MaxFiles => in_range(draft.max_files_per_checkpoint),
            Field::MaxStorage | Field::MaxFileSize => parse_size(&self.text(field)).zip(field.least_size()).is_some_and(|(size, least)| size >= least),
            Field::Extensions => true,
        };
        (!is_right).then(|| field.error_key())
    }

    pub fn has_errors(&self) -> bool {
        Field::ALL.into_iter().any(|field| self.error_key(field).is_some())
    }

    /// A size that is no size yet is a change too.
    pub fn is_dirty(&self) -> bool {
        let storage = self.text(Field::MaxStorage);
        self.draft != self.saved || (parse_size(&storage).is_none() && js::trim(&storage) != Self::formatted(&self.saved, Field::MaxStorage))
    }

    pub fn can_save(&self) -> bool {
        !self.is_busy && self.is_dirty() && !self.has_errors()
    }

    pub fn can_cancel(&self) -> bool {
        !self.is_busy && self.is_dirty()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;
    use crate::text::assert_translated;

    fn fixture(name: &str) -> Vec<(Value, Value)> {
        let all: Value = serde_json::from_str(include_str!("../../fixtures/checkpoint_formats.json")).unwrap();
        serde_json::from_value(all[name].clone()).unwrap()
    }

    #[test]
    fn values_are_read_and_written_like_in_2_x() {
        for (text, expected) in fixture("storage") {
            assert_eq!(parse_size(text.as_str().unwrap()), expected.as_i64(), "{text}");
        }
        for (bytes, expected) in fixture("bytes") {
            assert_eq!(format_size(bytes.as_i64().unwrap()), expected.as_str().unwrap());
        }
        for (text, expected) in fixture("extensions") {
            assert_eq!(serde_json::json!(parse_extensions(text.as_str().unwrap())), expected);
        }
        for (text, expected) in fixture("numbers") {
            assert_eq!(parse_number(text.as_str().unwrap()), expected.as_i64().unwrap(), "{text}");
        }
    }

    #[test]
    fn a_wrong_value_is_not_saved() {
        let mut form = ConfigForm::default();
        assert!(!form.is_dirty() && !form.has_errors() && !form.can_save());
        for (field, wrong, right) in [
            (Field::MaxCheckpoints, "0", "10000"),
            (Field::RetentionDays, "366", "30"),
            (Field::MaxStorage, "1 KB", "2 GB"),
            (Field::MaxStorage, "2 G", "2 GB"),
            (Field::AutoInterval, "3601", "90"),
            (Field::FileThreshold, "-1", "9"),
            (Field::MaxFiles, "100001", "500"),
            (Field::MaxFileSize, "1000", "1 KB"),
        ] {
            form.set_text(field, wrong);
            assert!(form.error_key(field).is_some() && form.is_dirty() && !form.can_save(), "{field:?} {wrong}");
            assert_translated(form.error_key(field));
            form.set_text(field, right);
            assert!(form.can_save(), "{field:?} {right}");
        }
        assert_eq!((form.draft.auto_min_interval_ms, form.draft.max_storage_bytes), (90_000, 2 * GB));
        form.is_busy = true;
        assert!(!form.can_save() && !form.can_cancel());
    }

    #[test]
    fn a_field_shows_what_is_typed_until_it_is_left() {
        let mut form = ConfigForm::default();
        form.set_text(Field::MaxStorage, "2048 MB");
        assert_eq!(form.text(Field::MaxStorage), "2048 MB");
        form.blur(Field::MaxStorage);
        assert_eq!(form.text(Field::MaxStorage), "2.0 GB");
        form.set_text(Field::MaxStorage, "2 G");
        form.blur(Field::MaxStorage);
        assert_eq!(form.text(Field::MaxStorage), "2 G", "to correct it");
        form.set_text(Field::Extensions, ".RS, ts,rs,");
        assert_eq!((form.text(Field::Extensions).as_str(), &form.draft.tracked_extensions), (".RS, ts,rs,", &vec!["rs".to_string(), "ts".into()]));
        form.blur(Field::Extensions);
        assert_eq!(form.text(Field::Extensions), "rs, ts");
        form.set_text(Field::RetentionDays, "");
        assert_eq!((form.text(Field::RetentionDays).as_str(), form.draft.retention_days), ("", 1));
        form.blur(Field::RetentionDays);
        assert_eq!(form.text(Field::RetentionDays), "1");
    }

    #[test]
    fn settings_that_depend_on_others() {
        let mut form = ConfigForm::default();
        let count = |form: &ConfigForm| form.sections().iter().map(|section| section.rows.len()).collect::<Vec<_>>();
        assert_eq!(count(&form), [3, 7, 4, 2]);
        form.toggle(Switch::TimedAuto);
        form.toggle(Switch::AutoCleanup);
        assert_eq!(count(&form), [3, 3, 4, 2]);
        assert!(!form.is_on(Switch::TimedAuto) && form.is_dirty());
        let sections = ConfigForm::default().sections();
        assert_translated(sections.iter().flat_map(|section| section.rows.iter().flat_map(|row| [row.label_key, row.help_key]).chain([section.title_key])));
        assert_translated(INTERVALS.iter().map(|(_, key)| *key));
        assert_eq!(ConfigStatus::Failed(None).show(Language::English), "Failed to save configuration: Unknown error");
        for status in [ConfigStatus::Saved, ConfigStatus::Invalid, ConfigStatus::Defaults, ConfigStatus::Reset] {
            assert!(Language::ALL.iter().all(|language| !status.show(*language).starts_with("checkpoint")));
        }
    }
}
