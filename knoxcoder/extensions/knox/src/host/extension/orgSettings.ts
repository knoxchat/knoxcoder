import * as vscode from "vscode";

import type { OrgHostSettings } from "core/protocol/org";
import { isOrgPresetSetting } from "core/org/orgChart";

/**
 * ORG-170: the Department's `knoxchat.*` settings for the Settings page. They are the real settings,
 * so the Settings UI and `settings.json` always agree. Values are validated here, not trusted.
 */

export function readOrgHostSettings(): OrgHostSettings {
  const cfg = vscode.workspace.getConfiguration("knoxchat");
  const preset = cfg.get<string>("org.preset", "auto");
  return {
    enabled: cfg.get<boolean>("org.enabled", false) === true,
    preset: isOrgPresetSetting(preset) ? preset : "auto",
    gitHosted: cfg.get<boolean>("org.gitHosted", false) === true,
    recipeReplay: cfg.get<boolean>("org.recipeReplay", false) === true,
    verifyCommand: cfg.get<string>("verifyCommand", "") ?? "",
  };
}

export async function writeOrgHostSettings(patch: Partial<OrgHostSettings>): Promise<OrgHostSettings> {
  const cfg = vscode.workspace.getConfiguration("knoxchat");
  // A value set in this workspace wins over the user's, so change it where it is in effect.
  const target = (key: string) =>
    cfg.inspect(key)?.workspaceValue !== undefined ? vscode.ConfigurationTarget.Workspace : vscode.ConfigurationTarget.Global;
  if (typeof patch.enabled === "boolean") {
    await cfg.update("org.enabled", patch.enabled, target("org.enabled"));
  }
  if (isOrgPresetSetting(patch.preset)) {
    await cfg.update("org.preset", patch.preset, target("org.preset"));
  }
  if (typeof patch.gitHosted === "boolean") {
    await cfg.update("org.gitHosted", patch.gitHosted, target("org.gitHosted"));
  }
  if (typeof patch.recipeReplay === "boolean") {
    await cfg.update("org.recipeReplay", patch.recipeReplay, target("org.recipeReplay"));
  }
  if (typeof patch.verifyCommand === "string") {
    // The check belongs to this project; a user-wide one would run in every folder.
    const folder = vscode.workspace.workspaceFolders?.length;
    await cfg.update("verifyCommand", patch.verifyCommand.trim() || undefined, folder ? vscode.ConfigurationTarget.Workspace : vscode.ConfigurationTarget.Global);
  }
  return readOrgHostSettings();
}
