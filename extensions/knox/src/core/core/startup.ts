import { ConfigHandler } from "../config/ConfigHandler";
import { BrainManager } from "../context/memory/brain/BrainManager";
import { DataLogger } from "../data/log";
import { SkillManager } from "../skills";
import { setSkillManager } from "../tools/implementations/skillSingleton";
import {
  migrate,
  migrateProjectKnoxToGlobal,
  migrateV1DevDataFiles,
} from "../util/paths";
import { localPathOrUriToPath } from "../util/pathToUri";

import type { IdeInfo, IdeSettings } from "..";
import type { Core } from "./Core";
import type { CoreRuntime } from "./runtime";

export function migrateCoreData(core: CoreRuntime): void {
  // Ensure global ~/.knoxcoder directory is created. Never read `.knox` / `~/.knox`.
  migrateV1DevDataFiles();
  void (async () => {
    try {
      const workspaceDirs = await core.ide.getWorkspaceDirs();
      await migrate("v2-project-knox-to-global", () => {
        migrateProjectKnoxToGlobal(
          workspaceDirs.map((dir) => localPathOrUriToPath(dir)),
        );
      });
    } catch (err) {
      console.warn("[Knox] Failed to seed ~/.knoxcoder/.knoxignore:", err);
    }
  })();
}

export function startBrainAutoConsolidation(core: CoreRuntime): void {
  // Start the Memory Brain auto-consolidation scheduler. Open the store
  // first so the persisted consolidation interval is loaded before the
  // timer is created. Best-effort: memory must never block Core startup.
  void (async () => {
    try {
      try {
        const settings = await core.ide.getIdeSettings();
        const { applyBrainMaxBytesSetting, applyBrainEnabledSetting, applyBrainWorkspaceEnabledSetting, isBrainEnabled } = await import(
          "../context/memory/brain/store/dbSafety.js"
        );
        applyBrainMaxBytesSetting(settings.memoryBrainMaxBytes);
        applyBrainEnabledSetting(settings.memoryBrainEnabled);
        applyBrainWorkspaceEnabledSetting(settings.memoryBrainWorkspaceEnabled);
        if (!isBrainEnabled()) {
          return;
        }
      } catch {
        // IDE overlay is optional
      }
      const { BrainStore } = await import(
        "../context/memory/brain/BrainStore.js"
      );
      await BrainStore.get();
      try {
        const { enforceBrainSizeCap } = await import(
          "../context/memory/brain/store/dbSafety.js"
        );
        const { getMemoryBrainSqlitePath } = await import("../util/paths.js");
        await enforceBrainSizeCap(
          await BrainStore.get(),
          getMemoryBrainSqlitePath(),
        ).catch(() => {});
      } catch {
        // size cap is best-effort
      }
      BrainManager.startAutoConsolidation();

      // Forward memory/autonomous events to the webview
      BrainManager.onEvent((event) => {
        core.messenger.send("brain/memoryEvent", {
          type: event.type,
          timestamp: event.timestamp,
          data: event.data,
        });
      });
    } catch (err) {
      console.warn("[MemoryBrain] Failed to start auto-consolidation:", err);
    }
  })();
}

export type SkillsReloadConfig = {
  paths?: string[];
  urls?: string[];
  pins?: Record<string, string>;
  disableExternalSkills?: boolean;
};

let lastSkillsFingerprint: string | undefined;

export function skillsReloadFingerprint(
  workspaceDirs: string[],
  skills: SkillsReloadConfig | undefined,
): string {
  return JSON.stringify({
    workspaceDirs: [...workspaceDirs].sort(),
    paths: skills?.paths ?? [],
    urls: skills?.urls ?? [],
    pins: skills?.pins ?? {},
    disableExternalSkills: Boolean(skills?.disableExternalSkills),
  });
}

export function resetSkillsReloadFingerprintForTests(): void {
  lastSkillsFingerprint = undefined;
}

async function loadSkillsIfChanged(
  core: CoreRuntime,
  skillsConfig: SkillsReloadConfig | undefined,
  logKind: "Loaded" | "Reloaded",
): Promise<void> {
  const workspaceDirs = await core.ide.getWorkspaceDirs();
  const fingerprint = skillsReloadFingerprint(workspaceDirs, skillsConfig);
  if (fingerprint === lastSkillsFingerprint) {
    return;
  }
  lastSkillsFingerprint = fingerprint;
  try {
    const skillManager = new SkillManager({
      workspaceDirs,
      additionalPaths: skillsConfig?.paths,
      urls: skillsConfig?.urls,
      pins: skillsConfig?.pins,
      disableExternalSkills: skillsConfig?.disableExternalSkills,
    });
    setSkillManager(skillManager);
    await skillManager.load();
    const loadedSkills = skillManager.all();
    if (logKind === "Loaded") {
      const loadedDirs = skillManager.dirs();
      console.log(
        `[Skills] Loaded ${loadedSkills.length} skill(s) from ${loadedDirs.length} dir(s)`,
      );
      if (loadedSkills.length > 0) {
        console.log(
          `[Skills] Available: ${loadedSkills.map((s) => s.name).join(", ")}`,
        );
      }
    } else {
      console.log(
        `[Skills] Reloaded ${loadedSkills.length} skill(s) after config change`,
      );
    }
  } catch (error) {
    lastSkillsFingerprint = undefined;
    throw error;
  }
}

export function wireConfigUpdates(core: CoreRuntime): void {
  core.configHandler.onConfigUpdate(async (result) => {
    const serializedResult = await core.configHandler.getSerializedConfig();
    const { attachSessionPermission } = await import(
      "../agent/sessionPermission.js"
    );
    await attachSessionPermission(serializedResult, core.ide);
    core.messenger.send("configUpdate", {
      result: serializedResult,
      profileId:
        core.configHandler.currentProfile?.profileDescription.id ?? null,
    });

    // update additional submenu context providers registered via VSCode API
    const additionalProviders =
      core.configHandler.getAdditionalSubmenuContextProviders();
    if (additionalProviders.length > 0) {
      core.messenger.send("refreshSubmenuItems", {
        providers: additionalProviders,
      });
    }

    // Give the Memory Brain an LLM so its enhanced features (entity
    // extraction, session summarization, importance scoring) run outside
    // of memory-tool calls too.
    try {
      const chatLlm = result.config?.selectedModelByRole?.chat;
      if (chatLlm) {
        BrainManager.setLlm(chatLlm);
      }
    } catch {
      // LLM wiring is best-effort: heuristic fallbacks cover its absence
    }

    try {
      await loadSkillsIfChanged(core, result.config?.skills, "Reloaded");
    } catch (err) {
      console.error(
        "[Skills] Failed to reload skills on config change:",
        err,
      );
    }
  });

  core.configHandler.onDidChangeAvailableProfiles(
    (profiles, selectedProfileId) =>
      core.messenger.send("didChangeAvailableProfiles", {
        profiles,
        selectedProfileId,
      }),
  );
}

export function wireDataLogger(
  core: Core,
  ideInfoPromise: Promise<IdeInfo>,
  ideSettingsPromise: Promise<IdeSettings>,
): void {
  const dataLogger = DataLogger.getInstance();
  dataLogger.core = core;
  dataLogger.ideInfoPromise = ideInfoPromise;
  dataLogger.ideSettingsPromise = ideSettingsPromise;
}

export function startSkillSystem(core: CoreRuntime): void {
  // ── Skills System ──────────────────────────────────────────────────
  // Initialize the skill manager asynchronously. It will be available
  // for the skill tool by the time any LLM tool call arrives.
  // Reads skills config (paths, urls, disableExternalSkills) from user config.
  const configHandlerRef = core.configHandler;
  void (async () => {
    try {
      const { config } = await configHandlerRef.loadConfig();
      await loadSkillsIfChanged(core, config?.skills, "Loaded");
    } catch (err) {
      console.error("[Skills] Failed to initialize skill system:", err);
    }
  })();
}

export function createConfigHandler(
  core: Pick<CoreRuntime, "ide" | "onWrite">,
  ideSettingsPromise: Promise<IdeSettings>,
): ConfigHandler {
  return new ConfigHandler(core.ide, ideSettingsPromise, core.onWrite);
}
