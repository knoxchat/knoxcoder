// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The settings of the Department (ORG-010). It is off by default (contract I-11).

use crate::chart::PresetSetting;
use knox_types::IdeSettings;

pub const ENABLED: &str = "knoxchat.org.enabled";
pub const PRESET: &str = "knoxchat.org.preset";
/// Reviewed change requests are mirrored to pull requests, and each push asks the CEO (ORG-146).
pub const GIT_HOSTED: &str = "knoxchat.org.gitHosted";
/// An exact verified recipe is replayed in the tree of a ticket before an engineer starts (ORG-187).
pub const RECIPE_REPLAY: &str = "knoxchat.org.recipeReplay";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OrgSettings {
    pub enabled: bool,
    pub preset: PresetSetting,
    pub git_hosted: bool,
    pub recipe_replay: bool,
}

impl From<&IdeSettings> for OrgSettings {
    /// Nothing is on while the Department is off.
    fn from(settings: &IdeSettings) -> Self {
        let enabled = settings.org_enabled == Some(true);
        Self {
            enabled,
            preset: settings.org_preset.as_deref().and_then(PresetSetting::parse).unwrap_or_default(),
            git_hosted: enabled && settings.org_git_hosted == Some(true),
            recipe_replay: enabled && settings.org_recipe_replay == Some(true),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chart::OrgPreset;
    use serde_json::{Value, json};

    #[test]
    fn nothing_is_on_while_the_department_is_off() {
        let read = |settings: Value| OrgSettings::from(&serde_json::from_value::<IdeSettings>(settings).unwrap());
        let on = OrgSettings { enabled: true, ..OrgSettings::default() };
        for (settings, expected) in [
            (json!({}), OrgSettings::default()),
            (json!({"orgEnabled": true, "orgPreset": "solo"}), OrgSettings { preset: PresetSetting::Preset(OrgPreset::Solo), ..on }),
            (json!({"orgPreset": "galaxy"}), OrgSettings::default()),
            (json!({"orgGitHosted": true, "orgRecipeReplay": true}), OrgSettings::default()),
            (json!({"orgEnabled": true, "orgGitHosted": false}), on),
            (json!({"orgEnabled": true, "orgGitHosted": true, "orgRecipeReplay": true}), OrgSettings { git_hosted: true, recipe_replay: true, ..on }),
        ] {
            assert_eq!(read(settings.clone()), expected, "{settings}");
        }
    }

    #[test]
    fn the_ids_are_in_the_catalogue() {
        for id in [ENABLED, PRESET, GIT_HOSTED, RECIPE_REPLAY] {
            assert!(knox_config::settings::SETTING_IDS.contains(&id), "{id}");
            assert_eq!(knox_config::settings::group_of(id).map(|group| group.id), Some("department"));
        }
    }
}
