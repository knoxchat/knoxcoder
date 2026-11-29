/**
 * Department settings (ORG-010). Ids are frozen in `config/settingIds.ts`
 * (KN-382). Off by default (contract I-11).
 */

import { isOrgPresetSetting, type OrgPresetSetting } from "./orgChart";

export const ORG_ENABLED_SETTING = "knoxchat.org.enabled";
export const ORG_PRESET_SETTING = "knoxchat.org.preset";
/** ORG-146: mirror reviewed change requests to pull requests (each push still asks the CEO). */
export const ORG_GIT_HOSTED_SETTING = "knoxchat.org.gitHosted";

export interface OrgSettings {
  enabled: boolean;
  preset: OrgPresetSetting;
  gitHosted: boolean;
}

/** Normalise raw values from `workspace.getConfiguration("knoxchat")`. */
export function resolveOrgSettings(raw: { enabled?: unknown; preset?: unknown; gitHosted?: unknown } | undefined): OrgSettings {
  return {
    enabled: raw?.enabled === true,
    preset: isOrgPresetSetting(raw?.preset) ? raw.preset : "auto",
    gitHosted: raw?.enabled === true && raw?.gitHosted === true,
  };
}
