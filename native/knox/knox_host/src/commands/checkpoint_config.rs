// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The commands for the settings of the checkpoints (`checkpoints/CheckpointCommands.ts`).

use crate::Window;
use crate::editor::{Input, Pick, PickItem};
use anyhow::Result;
use futures::FutureExt;
use knox_checkpoints::TEXTS;
use knox_checkpoints::engine::format;
use knox_checkpoints::ignore::presets;
use knox_types::ToastType;
use knox_util::{js, paths, uri};
use regex::Regex;
use serde_json::{Value, json};
use std::sync::{Arc, LazyLock};

const NONE: Result<Value> = Ok(Value::Null);
const MB: u64 = 1024 * 1024;

/// `parseInt(text, 10)`.
pub(super) fn parse_int(text: &str) -> Option<f64> {
    static NUMBER: LazyLock<Regex> = LazyLock::new(|| js::regex(r"^\s*([+-]?\d+)"));
    NUMBER.captures(text)?[1].parse().ok()
}

/// `parseFloat(text)`, without `Infinity`.
fn parse_float(text: &str) -> Option<f64> {
    static NUMBER: LazyLock<Regex> = LazyLock::new(|| js::regex(r"^\s*([+-]?(?:\d+\.?\d*|\.\d+)(?:[eE][+-]?\d+)?)"));
    NUMBER.captures(text)?[1].parse().ok()
}

pub(super) async fn show_configuration(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    let manager = &window.checkpoints.manager;
    let settings = manager.shared.settings();
    let (metrics, store) = manager.read_active(|engine| Ok((engine.scan_metrics(), engine.store.clone()))).await?;
    let store = store.to_string_lossy().into_owned();
    let depth = match settings.max_scan_depth {
        0 => TEXTS.t("checkpoint.config.scanDepthUnlimitedDetail"),
        depth => TEXTS.t_with("checkpoint.config.scanDepthDetail", &[("depth", &depth)]),
    };
    let scans = TEXTS.t_with("checkpoint.config.perfMetricsDetail", &[("scans", &metrics.scans), ("duration", &js::to_fixed(metrics.average_ms, 0))]);
    let items = [
        ("scanDepth", depth),
        ("maxFileSize", TEXTS.t_with("checkpoint.config.maxFileSizeDetail", &[("size", &format::file_size(settings.max_file_size))])),
        ("perfMetrics", scans),
        ("storageLocation", store.clone()),
        ("createKnoxIgnore", TEXTS.t("checkpoint.config.createKnoxIgnoreDetail")),
        ("resetDefaults", TEXTS.t("checkpoint.config.resetDefaultsDetail")),
    ];
    let items = items.map(|(name, detail)| PickItem::new(TEXTS.t(&format!("checkpoint.config.{name}"))).detail(detail));
    let picked = window.editor.pick(Pick { title: None, placeholder: TEXTS.t("checkpoint.config.title"), items: items.into() }).await?;
    // Through `run`, so that an error gets the text of its own command.
    let command = match picked {
        Some(0) => "knox.checkpoints.configureScanDepth",
        Some(1) => "knox.checkpoints.configureMaxFileSize",
        Some(2) => "knox.checkpoints.showScanMetrics",
        Some(3) => {
            if window.editor.run_command("revealFileInOS", vec![json!(uri::editor_uri(store.as_ref()))]).await.is_err() {
                window.say(ToastType::Error, "checkpoint.config.failedOpenStorage", &[]).await?;
            }
            return NONE;
        }
        Some(4) => "knox.checkpoints.createKnoxIgnore",
        Some(5) => "knox.checkpoints.resetConfiguration",
        _ => return NONE,
    };
    // A command that calls another one has a type that contains itself.
    Ok(async move { window.run(command, Vec::new()).await }.boxed().await)
}

pub(super) async fn create_knox_ignore(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    // The file is always there, so 2.x asked every time; an empty one is not worth a question.
    if tokio::fs::read_to_string(paths::global_knoxignore()).await.is_ok_and(|text| !js::trim(&text).is_empty()) {
        let answers = ["checkpoint.yes", "checkpoint.no"].map(|key| TEXTS.t(key));
        let overwrite = window.editor.notify(ToastType::Warning, &TEXTS.t("checkpoint.config.knoxignoreOverwrite"), &answers).await?;
        if overwrite.as_ref() != Some(&answers[0]) {
            return NONE;
        }
    }
    let folder = window.editor.workspace_folders().await?.into_iter().next();
    let detected = match folder {
        Some(folder) => Some(tokio::task::spawn_blocking(move || presets::detect(&folder)).await?),
        None => None,
    };
    let items = presets::ALL.iter().map(|preset| {
        let item = PickItem::new(preset.name).description(preset.description);
        if detected.is_some_and(|detected| detected.name == preset.name) { item.detail("$(check) Detected") } else { item }
    });
    let pick = Pick { title: None, placeholder: TEXTS.t("checkpoint.config.selectPreset"), items: items.collect() };
    let Some(preset) = window.editor.pick(pick).await?.and_then(|index| presets::ALL.get(index)) else { return NONE };
    let path = preset.write_global()?;
    window.say(ToastType::Info, "checkpoint.config.createdKnoxIgnore", &[("preset", &preset.name)]).await?;
    window.show_file(&path).await.map(|()| Value::Null)
}

pub(super) async fn configure_scan_depth(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    let manager = &window.checkpoints.manager;
    let depth = |text: &str| parse_int(text).filter(|depth| (0.0..=50.0).contains(depth));
    let input = Input { prompt: TEXTS.t("checkpoint.config.enterScanDepth"), value: manager.shared.settings().max_scan_depth.to_string(), ..Input::default() };
    let check = |text: &str| depth(text).is_none().then(|| TEXTS.t("checkpoint.config.scanDepthValidation"));
    let Some(depth) = window.ask(input, check).await?.and_then(|typed| depth(&typed)) else { return NONE };
    manager.set_max_scan_depth(depth as usize);
    match depth as usize {
        0 => window.inform("checkpoint.config.updatedScanDepthUnlimited").await,
        depth => window.say(ToastType::Info, "checkpoint.config.updatedScanDepth", &[("depth", &depth)]).await,
    }
}

pub(super) async fn configure_max_file_size(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    let manager = &window.checkpoints.manager;
    let current = manager.shared.settings().max_file_size;
    let sizes = [("512 KB", MB / 2), ("1 MB (Default)", MB), ("2 MB", 2 * MB), ("5 MB", 5 * MB), ("10 MB", 10 * MB)];
    let items = sizes.map(|(label, size)| {
        let item = PickItem::new(label);
        // 2.x marked only the default.
        if size == current { item.detail("$(check) Current") } else { item }
    });
    let placeholder = TEXTS.t_with("checkpoint.config.selectMaxFileSize", &[("size", &format::file_size(current))]);
    let items = items.into_iter().chain([PickItem::new("Custom...")]).collect();
    let Some(picked) = window.editor.pick(Pick { title: None, placeholder, items }).await? else { return NONE };
    let size = match sizes.get(picked) {
        Some((_, size)) => *size,
        None => {
            let megabytes = |text: &str| parse_float(text).filter(|size| (0.001..=100.0).contains(size));
            let input =
                Input { prompt: TEXTS.t("checkpoint.config.enterFileSizeMB"), value: js::number_to_string(current as f64 / MB as f64), ..Input::default() };
            let check = |text: &str| megabytes(text).is_none().then(|| TEXTS.t("checkpoint.config.fileSizeValidation"));
            let Some(size) = window.ask(input, check).await?.and_then(|typed| megabytes(&typed)) else { return NONE };
            (size * MB as f64) as u64
        }
    };
    manager.set_max_file_size(size)?;
    window.say(ToastType::Info, "checkpoint.config.updatedMaxFileSize", &[("size", &format::file_size(size))]).await
}

pub(super) async fn show_scan_metrics(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    let metrics = window.checkpoints.manager.read_active(|engine| Ok(engine.scan_metrics())).await?;
    let per_scan = if metrics.scans > 0 { js::to_fixed(metrics.files as f64 / metrics.scans as f64, 1) } else { "0".into() };
    let last = knox_checkpoints::time::Time(metrics.last_at);
    let text = format!(
        "📊 Checkpoint Performance Metrics\n\nTotal Scans: {}\nFiles Scanned: {}\nLast Scan: {}ms\nAverage Scan: {}ms\nLast Scan Time: {}\n\n\
         Efficiency: {per_scan} files/scan",
        metrics.scans,
        metrics.files,
        js::round(metrics.last_ms),
        js::to_fixed(metrics.average_ms, 2),
        // 2.x showed the first second of 1970 here.
        if metrics.scans > 0 { format::local(last) } else { "-".into() },
    );
    let buttons = ["checkpoint.config.copyToClipboard", "checkpoint.config.close"].map(|key| TEXTS.t(key));
    if window.editor.ask(ToastType::Info, &text, &buttons).await? == Some(0) {
        window.editor.copy_text(&text).await?;
        window.inform("checkpoint.config.metricsCopied").await?;
    }
    NONE
}

pub(super) async fn reset_configuration(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    let buttons = ["checkpoint.config.reset", "checkpoint.cancel"].map(|key| TEXTS.t(key));
    if window.editor.ask(ToastType::Warning, &TEXTS.t("checkpoint.config.resetConfirm"), &buttons).await? != Some(0) {
        return NONE;
    }
    let manager = &window.checkpoints.manager;
    manager.set_max_scan_depth(0);
    manager.set_max_file_size(MB)?;
    window.inform("checkpoint.config.resetSuccess").await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_read_as_in_javascript() {
        let ints = ["7", " 12 days", "3.9", "-1", "", "x7"].map(parse_int);
        assert_eq!(ints, [Some(7.0), Some(12.0), Some(3.0), Some(-1.0), None, None]);
        let floats = ["1.5", ".5MB", "2.", "1e2", "MB"].map(parse_float);
        assert_eq!(floats, [Some(1.5), Some(0.5), Some(2.0), Some(100.0), None]);
    }
}
