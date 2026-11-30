import { describe, expect, it } from "vitest";

import { KNOX_CHAT_SETTING_IDS } from "../config/settingIds";
import { groupForSetting } from "../config/settingGroups";
import { ORG_ENABLED_SETTING, ORG_GIT_HOSTED_SETTING, ORG_PRESET_SETTING, ORG_RECIPE_REPLAY_SETTING, resolveOrgSettings } from "./settings";

describe("org settings (ORG-010)", () => {
  it("are in the frozen catalog and the Department group", () => {
    for (const id of [ORG_ENABLED_SETTING, ORG_PRESET_SETTING, ORG_GIT_HOSTED_SETTING, ORG_RECIPE_REPLAY_SETTING]) {
      expect(KNOX_CHAT_SETTING_IDS).toContain(id);
      expect(groupForSetting(id)?.id).toBe("department");
    }
  });

  it("is off by default and only true turns it on", () => {
    expect(resolveOrgSettings(undefined)).toEqual({ enabled: false, preset: "auto", gitHosted: false, recipeReplay: false });
    expect(resolveOrgSettings({ enabled: "true" }).enabled).toBe(false);
    expect(resolveOrgSettings({ enabled: 1 }).enabled).toBe(false);
    expect(resolveOrgSettings({ enabled: true, preset: "solo" })).toEqual({ enabled: true, preset: "solo", gitHosted: false, recipeReplay: false });
    expect(resolveOrgSettings({ preset: "galaxy" }).preset).toBe("auto");
    // ORG-146: git-hosted mode needs the Department on and a literal true.
    expect(resolveOrgSettings({ gitHosted: true }).gitHosted).toBe(false);
    expect(resolveOrgSettings({ enabled: true, gitHosted: "yes" }).gitHosted).toBe(false);
    expect(resolveOrgSettings({ enabled: true, gitHosted: true }).gitHosted).toBe(true);
    expect(resolveOrgSettings({ recipeReplay: true }).recipeReplay).toBe(false);
    expect(resolveOrgSettings({ enabled: true, recipeReplay: true }).recipeReplay).toBe(true);
  });
});
