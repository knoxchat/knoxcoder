// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! K-060: a plan beside its session, `sessions/<id>.plan.json`, so that a restart still has the steps that are left. The format is
//! that of 2.x, and a window of 2.x may use the same file.

use super::{PlanStep, TaskPlan};
use anyhow::Result;
use knox_util::{atomic, clock, js, lock};
use serde_json::{Value, json};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

pub fn path(sessions: &Path, session: &str) -> PathBuf {
    sessions.join(format!("{session}.plan.json"))
}

/// `None`: there is no plan, it was cleared, or the file cannot be read.
pub fn read(sessions: &Path, session: &str) -> Option<TaskPlan> {
    let raw: Value = serde_json::from_slice(&fs::read(path(sessions, session)).ok()?).ok()?;
    if raw.get("cleared") == Some(&Value::Bool(true)) {
        return None;
    }
    let steps: Vec<PlanStep> = serde_json::from_value(raw.get("steps")?.clone()).ok()?;
    let title = raw.get("title")?.as_str()?.to_string();
    Some(TaskPlan { title, steps, updated_at: raw.get("updatedAt").and_then(Value::as_i64).unwrap_or(0) })
}

/// Only a session that was saved gets a file; `None` marks the plan as cleared.
pub fn write(sessions: &Path, session: &str, plan: Option<&TaskPlan>) -> Result<()> {
    if !sessions.join(format!("{session}.json")).exists() {
        return Ok(());
    }
    let text = match plan {
        Some(plan) => js::stringify(plan)?,
        None => js::stringify(&json!({"cleared": true, "updatedAt": clock::now_ms()}))?,
    };
    let file = path(sessions, session);
    let mut lock = file.clone().into_os_string();
    lock.push(".lock");
    lock::with_file_lock_sync(Path::new(&lock), lock::Options::default(), || atomic::write(&file, text))??;
    Ok(())
}

pub fn remove(sessions: &Path, session: &str) -> Result<()> {
    match fs::remove_file(path(sessions, session)) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error.into()),
        _ => Ok(()),
    }
}
