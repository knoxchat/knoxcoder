// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Backups of the memory: as a file, back from one, and the end of all of it (`brain/{export,import,wipe}`).

use super::WindowMemory;
use super::pages::Pages;
use anyhow::{Context as _, Result, bail};
use knox_brain::export_crypto::EncryptedExport;
use knox_brain::store::io;
use knox_brain::types::MemoryExport;
use knox_types::protocol::core::{BrainExport, BrainImport, BrainWipe, ExportedBrain, ResultText, WipedBrain};
use knox_util::messenger::Messenger;
use knox_util::{atomic, clock, js};
use serde_json::Value;
use std::fs;
use std::sync::Arc;

pub(super) fn serve(memory: &Arc<WindowMemory>, messenger: &Messenger) {
    let pages = Pages { memory, messenger };
    pages.act(|this, request: BrainExport| export(this, request.password.as_deref().map(js::trim).filter(|password| !password.is_empty())));
    pages.act(|this, request: BrainImport| import(this, &request));
    pages.act(|this, _: BrainWipe| Ok(WipedBrain { backup: this.wipe()?.map(|file| file.display().to_string()) }));
}

/// Writes everything into a file next to the database, which only the user can read.
fn export(this: &WindowMemory, password: Option<&str>) -> Result<ExportedBrain> {
    let (folder, plain) = {
        let db = this.brain().db()?;
        (db.dir().to_path_buf(), js::stringify_pretty(&io::export(&db)?)?)
    };
    let data = match password {
        Some(password) => js::stringify_pretty(&EncryptedExport::encrypt(&plain, password)?)?,
        None => plain,
    };
    let kind = if password.is_some() { ".enc" } else { "" };
    let file = folder.join(format!("brain-export-{}{kind}.json", clock::now_ms()));
    atomic::write_with_mode(&file, &data, Some(0o600)).with_context(|| format!("Cannot write {}", file.display()))?;
    Ok(ExportedBrain { data, file_path: Some(file.display().to_string()), encrypted: Some(password.is_some()) })
}

fn import(this: &WindowMemory, request: &BrainImport) -> Result<ResultText> {
    let given = |text: &Option<String>| text.clone().filter(|text| !text.is_empty());
    let text = match (given(&request.data), given(&request.file_path)) {
        (Some(data), _) => data,
        (None, Some(path)) => fs::read_to_string(&path).with_context(|| format!("Cannot read {path}"))?,
        (None, None) => bail!("brain/import requires filePath or data"),
    };
    let mut data: Value = serde_json::from_str(&text)?;
    if let Some(sealed) = EncryptedExport::from_json(&data) {
        // Trimmed as when the backup was made.
        data = serde_json::from_str(&sealed.decrypt(js::trim(request.password.as_deref().unwrap_or_default()))?)?;
    }
    if data["version"].as_str().is_none_or(str::is_empty) {
        bail!("Invalid export file: missing version field");
    }
    let counts = this.memory.import_data(&serde_json::from_value::<MemoryExport>(data)?)?;
    let counts: Vec<String> = counts.iter().map(|(name, count)| format!("{name}: {count}")).collect();
    Ok(ResultText { result: format!("Import complete: {}", counts.join(", ")) })
}
