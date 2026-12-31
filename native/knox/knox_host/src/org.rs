// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the Department needs of the editor: the checkpoints of its landings, and the settings for its page (ORG-170,
//! `host/extension/orgSettings.ts`). They are the settings of the editor, so its own page and `settings.json` always agree with this one.

use crate::{Editor, Window};
use anyhow::Result;
use knox_checkpoints::manager::CheckpointManager;
use knox_org::chart::PresetSetting;
use knox_org::checkpoint_pins::referenced_checkpoints;
use knox_org::settings::{ENABLED, GIT_HOSTED, PRESET, RECIPE_REPLAY};
use knox_org::store::org_root;
use knox_types::protocol::org::OrgHostSettings;
use knox_types::protocol::turn::{OrgSettingsGet, OrgSettingsSet};
use knox_util::js;
use serde_json::{Value, json};
use std::sync::Arc;

/// The command that checks every change; the chat uses it, too.
const VERIFY_COMMAND: &str = "knoxchat.verifyCommand";

fn settings(editor: &dyn Editor) -> OrgHostSettings {
    let is_on = |key| editor.setting(key) == true;
    let preset = editor.setting(PRESET);
    OrgHostSettings {
        enabled: is_on(ENABLED),
        preset: preset.as_str().filter(|preset| PresetSetting::parse(preset).is_some()).unwrap_or("auto").into(),
        git_hosted: is_on(GIT_HOSTED),
        recipe_replay: is_on(RECIPE_REPLAY),
        verify_command: editor.setting(VERIFY_COMMAND).as_str().unwrap_or_default().into(),
    }
}

/// The checkpoints that undo a landing stay, also while the Department is off. For the time before a store is opened, which deletes what
/// nobody needs.
pub(crate) fn keep_landings(manager: &CheckpointManager) {
    let root = org_root();
    let kept = move || Ok(referenced_checkpoints(&root)?.into_iter().collect());
    manager.shared.pins.register_checkpoints("org", Arc::new(kept));
}

/// Where the value is in effect: one of the workspace wins over the one of the user.
async fn change(editor: &dyn Editor, key: &str, value: Value) -> Result<()> {
    if editor.has_workspace_value(key) { editor.set_workspace_setting(key, Some(value)).await } else { editor.set_setting(key, Some(value)).await }
}

pub(crate) fn serve(window: &Arc<Window>) {
    window.on(|window, _: OrgSettingsGet| async move { Ok(settings(&*window.editor)) });
    window.on(|window, request: OrgSettingsSet| async move {
        let editor = &*window.editor;
        for (key, value) in [(ENABLED, request.enabled), (GIT_HOSTED, request.git_hosted), (RECIPE_REPLAY, request.recipe_replay)] {
            if let Some(value) = value {
                change(editor, key, json!(value)).await?;
            }
        }
        if let Some(preset) = request.preset.filter(|preset| PresetSetting::parse(preset).is_some()) {
            change(editor, PRESET, json!(preset)).await?;
        }
        if let Some(command) = &request.verify_command {
            let command = Some(js::trim(command)).filter(|command| !command.is_empty()).map(|command| json!(command));
            // It belongs to the project. One of the user would run in every folder.
            if editor.workspace_folders().await?.is_empty() {
                editor.set_setting(VERIFY_COMMAND, command).await?;
            } else {
                editor.set_workspace_setting(VERIFY_COMMAND, command).await?;
            }
        }
        Ok(settings(editor))
    });
}
