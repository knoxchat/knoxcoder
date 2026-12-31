// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The figures a benchmark or a self-improvement run publishes for the Overview (MEM-10, MEM-40 to MEM-42), in
//! `theorem-window.json` beside the brain. It is neither a checkpoint nor the size of addressable memory.

use crate::config::js_number;
use anyhow::Result;
use knox_util::log::Logger;
use knox_util::{atomic, clock, js};
use serde::Serialize;
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

pub const FILE_NAME: &str = "theorem-window.json";
const LOG: Logger = Logger("brain");

/// ε_B: `Some(None)` says that a flat index has no beam to lose anything, which is not the same as no measurement.
type Epsilon = Option<Option<f64>>;

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(default)]
pub struct PublishedWindow {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rec_rolling: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub h_0_85: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sigma: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub epsilon_b: Epsilon,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub epsilon_b_note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub epsilon_s: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub epsilon_omega: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rec_w: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub theorem_held: Option<bool>,
    /// Empty: now.
    pub published_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

pub fn publish(mut window: PublishedWindow, dir: &Path) -> Result<PathBuf> {
    if window.published_at.is_empty() {
        window.published_at = clock::now_iso();
    }
    std::fs::create_dir_all(dir)?;
    let path = dir.join(FILE_NAME);
    atomic::write(&path, format!("{}\n", js::stringify_pretty(&window)?).as_bytes())?;
    Ok(path)
}

/// `None` without a file or without any figure in it. Older runs used other names for the figures.
pub fn load(dir: &Path) -> Option<PublishedWindow> {
    let path = dir.join(FILE_NAME);
    let text = std::fs::read_to_string(&path).ok()?;
    let raw: Map<String, Value> = match serde_json::from_str(&text) {
        Ok(raw) => raw,
        Err(error) => {
            LOG.warn(format_args!("{} is not readable: {error}", path.display()));
            return None;
        }
    };
    let number = |value: &Value| match value {
        Value::Number(number) => number.as_f64(),
        Value::String(text) if !js::trim(text).is_empty() => js_number(text).filter(|number| number.is_finite()),
        _ => None,
    };
    let figure = |names: &[&str]| names.iter().find_map(|name| raw.get(*name).filter(|value| !value.is_null())).and_then(number);
    let text = |name: &str| raw.get(name).and_then(Value::as_str).map(js::trim).filter(|text| !text.is_empty()).map(str::to_owned);
    let epsilon_b = match ["epsilon_b", "epsilonB"].iter().find_map(|name| raw.get(*name)) {
        None => None,
        Some(Value::Null) => Some(None),
        Some(Value::String(text)) if text.to_lowercase().contains("n/a") => Some(None),
        Some(value) => number(value).map(Some),
    };
    let window = PublishedWindow {
        rec_rolling: figure(&["rec_rolling", "rec", "recallAtK"]),
        h_0_85: figure(&["h_0_85", "h085", "answerable_horizon"]),
        sigma: figure(&["sigma"]),
        epsilon_b,
        epsilon_b_note: text("epsilon_b_note"),
        epsilon_s: figure(&["epsilon_s", "epsilonS"]),
        epsilon_omega: figure(&["epsilon_omega", "epsilonOmega"]),
        rec_w: figure(&["rec_w", "recW"]),
        theorem_held: raw.get("theorem_held").and_then(Value::as_bool),
        published_at: raw.get("published_at").and_then(Value::as_str).map_or_else(|| js::iso_string(0), str::to_owned),
        source: text("source"),
    };
    let figures = [window.rec_rolling, window.h_0_85, window.sigma, window.epsilon_s, window.epsilon_omega];
    (window.epsilon_b.is_some() || figures.iter().any(Option::is_some)).then_some(window)
}

#[cfg(test)]
mod tests {
    use super::*;
    use knox_util::testing::TempDir;

    #[test]
    fn figures_round_trip_with_a_null_epsilon() {
        let dir = TempDir::new("published-window");
        assert_eq!(load(dir.path()), None);
        let window = PublishedWindow {
            rec_rolling: Some(1.0),
            epsilon_b: Some(None),
            published_at: "2026-01-01T00:00:00.000Z".into(),
            source: Some("bench".into()),
            ..PublishedWindow::default()
        };
        let path = publish(window.clone(), dir.path()).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "{\n  \"rec_rolling\": 1,\n  \"epsilon_b\": null,\n  \"published_at\": \"2026-01-01T00:00:00.000Z\",\n  \"source\": \"bench\"\n}\n"
        );
        assert_eq!(load(dir.path()), Some(window));
    }

    #[test]
    fn older_names_and_words_are_read() {
        let dir = TempDir::new("published-window-old");
        let read = |json: &str| {
            std::fs::write(dir.path().join(FILE_NAME), json).unwrap();
            load(dir.path())
        };
        let window = read(r#"{"rec": "0.91", "h085": 40, "epsilonB": "n/a (flat)", "epsilonS": 0.02, "sigma": "x", "recW": 1}"#).unwrap();
        assert_eq!((window.rec_rolling, window.h_0_85, window.epsilon_b, window.epsilon_s), (Some(0.91), Some(40.0), Some(None), Some(0.02)));
        assert_eq!((window.sigma, window.rec_w, window.published_at.as_str()), (None, Some(1.0), "1970-01-01T00:00:00.000Z"));
        assert_eq!(read(r#"{"rec_w": 1, "source": "x"}"#), None);
        assert_eq!(read("not json"), None);
    }
}
