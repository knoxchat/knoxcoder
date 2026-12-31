// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The settings of the Department (ORG-010). It is off by default (contract I-11).

use crate::chart::PresetSetting;
use serde_json::Value;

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

impl OrgSettings {
    /// Reads them by their id. Only a literal `true` turns something on, and nothing is on while the Department is off.
    pub fn resolve<'a>(value_of: impl Fn(&str) -> Option<&'a Value>) -> Self {
        let is_on = |id| value_of(id) == Some(&Value::Bool(true));
        let enabled = is_on(ENABLED);
        Self {
            enabled,
            preset: value_of(PRESET).and_then(Value::as_str).and_then(PresetSetting::parse).unwrap_or_default(),
            git_hosted: enabled && is_on(GIT_HOSTED),
            recipe_replay: enabled && is_on(RECIPE_REPLAY),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chart::OrgPreset;
    use serde_json::json;

    fn resolve(settings: Value) -> OrgSettings {
        OrgSettings::resolve(|id| settings.get(id.trim_start_matches("knoxchat.org.")))
    }

    #[test]
    fn the_department_is_off_until_a_literal_true() {
        let on = OrgSettings { enabled: true, ..OrgSettings::default() };
        for (settings, expected) in [
            (json!({}), OrgSettings::default()),
            (json!({"enabled": "true"}), OrgSettings::default()),
            (json!({"enabled": 1}), OrgSettings::default()),
            (json!({"enabled": true, "preset": "solo"}), OrgSettings { preset: PresetSetting::Preset(OrgPreset::Solo), ..on }),
            (json!({"preset": "galaxy"}), OrgSettings::default()),
            (json!({"gitHosted": true, "recipeReplay": true}), OrgSettings::default()),
            (json!({"enabled": true, "gitHosted": "yes"}), on),
            (json!({"enabled": true, "gitHosted": true, "recipeReplay": true}), OrgSettings { git_hosted: true, recipe_replay: true, ..on }),
        ] {
            assert_eq!(resolve(settings.clone()), expected, "{settings}");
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
