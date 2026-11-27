import { ContextItem, IDE, Tool } from "..";
import { recordSoulEvent } from "../context/soul/recordSoulEvent.js";
import {
  extractSoulFiles,
  formatSoulCheckpointStamp,
} from "../context/soul/extractToolFiles.js";
import {
  deriveEditOracle,
  oracleFromBuildEvent,
} from "../context/soul/oracleVerdict.js";
import type { SoulEventKind, SoulOracle } from "../context/soul/types.js";
import { BrainManager } from "../context/memory/brain/BrainManager.js";

import { ToolCallError, ToolCallErrorCode } from "./errors.js";
import {
  extractMutatingWritePaths,
  extractVerifiedFilePath,
  isRustLanguagePath,
  parseToolArgs,
  lspVerifySkippedItem,
  shouldCheckpointTool,
  shouldSkipLspVerify,
  shouldVerifyTool,
} from "./postEditVerification.js";
import { normalizeToolArgs } from "./middleware.js";
import { recordTurnWrites } from "./turnWrites.js";
import { runPostEditBuildVerify } from "./build/verifyCommand.js";
import { classifyOracleEvent } from "../context/soul/oracleEvents.js";
import { blobTouchedUnsafe } from "./rustEditGuard.js";
import { resolveRustIsLib } from "./build/rustVerify.js";
import { joinPathsToUri } from "../util/uri.js";

function mutatingArgsTouchedUnsafe(args: unknown): boolean {
  const parsed = parseToolArgs(args) ?? {};
  const parts: string[] = [];
  for (const key of ["new_string", "contents", "patch", "diff", "newText", "new_text"]) {
    const value = parsed[key];
    if (typeof value === "string") {
      parts.push(value);
    }
  }
  if (Array.isArray(parsed.edits)) {
    for (const edit of parsed.edits) {
      if (!edit || typeof edit !== "object") {
        continue;
      }
      const entry = edit as Record<string, unknown>;
      for (const key of ["new_string", "newText", "new_text", "contents"]) {
        if (typeof entry[key] === "string") {
          parts.push(entry[key] as string);
        }
      }
    }
  }
  return blobTouchedUnsafe(parts.join("\n"));
}

async function rustVerifyLibHints(
  ide: IDE,
  filePath?: string,
): Promise<{ isLib?: boolean; cargoToml?: string }> {
  // Hints are optional: never let a missing/failed workspace lookup skip the
  // compile oracle that runs after the edit.
  let root: string | undefined;
  try {
    root = (await ide.getWorkspaceDirs())[0];
  } catch {
    root = undefined;
  }
  let cargoToml = "";
  let libRsExists = false;
  if (root) {
    try {
      const tomlUri = joinPathsToUri(root, "Cargo.toml");
      if (await ide.fileExists(tomlUri)) {
        cargoToml = await ide.readFile(tomlUri);
      }
    } catch {
      // optional
    }
    try {
      libRsExists = await ide.fileExists(joinPathsToUri(root, "src", "lib.rs"));
    } catch {
      // optional
    }
  }
  return {
    cargoToml,
    isLib: resolveRustIsLib({ filePath, cargoToml, libRsExists }),
  };
}

export interface SoulHookOptions {
  tool: Tool;
  toolName: string;
  rawArgs: unknown;
  ide: IDE;
  selectedModelTitle?: string;
  sessionId?: string;
  turnId?: string;
  abortSignal?: AbortSignal;
  execute: () => Promise<ContextItem[]>;
  /** HL-07 compile oracle after mutating edits (`verifyCommand`). */
  buildVerify?: {
    command: string;
    maxIterations?: number;
    run: (command: string) => Promise<ContextItem[]>;
  };
  /** K-082: Core skip policy. Host LSP is not consulted when this says skip. */
  lspVerify?: {
    verifyMode?: string;
    verifyCommand?: string;
    rustAnalyzerAvailable?: boolean;
  };
}

function resolveSessionId(explicit?: string): string | undefined {
  return explicit || BrainManager.getActiveSessionId() || undefined;
}

function soulKindFromError(error: unknown): SoulEventKind {
  if (
    error instanceof ToolCallError &&
    error.code === ToolCallErrorCode.PERMISSION_DENIED
  ) {
    return "tool_denied";
  }
  const message = error instanceof Error ? error.message : String(error);
  if (/permission_denied|blocked by policy|denied/i.test(message)) {
    return "tool_denied";
  }
  return "tool_error";
}

/**
 * Shared mutating-tool side effects for GUI `tools/call` and `builtin_task`
 * children: turn checkpoint, undo snapshots, verification, SoulEvent.
 */
export async function executeToolWithSoulHooks(
  options: SoulHookOptions,
): Promise<ContextItem[]> {
  const {
    toolName,
    rawArgs,
    ide,
    selectedModelTitle,
    execute,
  } = options;
  const sessionId = resolveSessionId(options.sessionId);
  const files = extractSoulFiles(toolName, rawArgs);
  const mutating = shouldVerifyTool(toolName);
  const needsTurnCheckpoint = shouldCheckpointTool(toolName);
  let mutatingBeforeId: string | null = null;
  let workspaceCheckpointId: string | undefined;

  const parsedArgs = normalizeToolArgs(
    toolName,
    (parseToolArgs(rawArgs) ?? {}) as Record<string, unknown>,
  );
  const recordedCommand =
    typeof parsedArgs.command === "string" && parsedArgs.command.trim()
      ? parsedArgs.command.trim()
      : undefined;

  const emit = (
    kind: SoulEventKind,
    ok: boolean,
    summary: string,
    metadata?: Record<string, unknown>,
    verdict?: SoulOracle,
  ) => {
    if (!sessionId) {
      return Promise.resolve(0);
    }
    return recordSoulEvent({
      sessionId,
      kind,
      toolName,
      files,
      workspaceCheckpointId,
      ok,
      policy: kind === "tool_denied" ? "deny" : undefined,
      summary,
      oracle: verdict,
      metadata: {
        ...(recordedCommand ? { command: recordedCommand } : {}),
        ...metadata,
      },
    }).catch(() => 0);
  };

  try {
    if (mutating && typeof ide.runPreRiskyCheckpoint === "function") {
      try {
        const result = await ide.runPreRiskyCheckpoint({
          toolName,
          sessionId,
          turnId: options.turnId,
        });
        if (result && typeof result === "object" && result.checkpointId) {
          workspaceCheckpointId = result.checkpointId;
        }
      } catch (error) {
        console.warn(
          `[Tools/Call] Pre-risky checkpoint failed for ${toolName}:`,
          error instanceof Error ? error.message : String(error),
        );
      }
    }

    // Skip when pre-risky already produced (or reused) this turn's restore point.
    if (
      needsTurnCheckpoint &&
      sessionId &&
      !workspaceCheckpointId &&
      typeof ide.ensureTurnCheckpoint === "function"
    ) {
      try {
        const checkpointId = await ide.ensureTurnCheckpoint({
          sessionId,
          turnId: options.turnId || sessionId,
          toolName,
        });
        if (checkpointId) {
          workspaceCheckpointId = checkpointId;
        }
      } catch (error) {
        console.warn(
          `[Soul] Turn checkpoint failed for ${toolName}:`,
          error instanceof Error ? error.message : String(error),
        );
      }
    }

    if (mutating && typeof ide.captureMutatingToolBefore === "function") {
      try {
        mutatingBeforeId = await ide.captureMutatingToolBefore({
          toolName,
          toolArguments: parsedArgs,
        });
      } catch (error) {
        console.warn(
          `[Tools/Call] Pre-mutation snapshot failed for ${toolName}:`,
          error instanceof Error ? error.message : String(error),
        );
      }
    }

    const contextItems = await execute();

    if (mutating) {
      recordTurnWrites(sessionId, extractMutatingWritePaths(toolName, parsedArgs));
    }

    const writePaths = extractMutatingWritePaths(toolName, parsedArgs);
    const filePath =
      extractVerifiedFilePath(toolName, parsedArgs) ?? writePaths[0];
    if (options.buildVerify?.command && (filePath || writePaths.length)) {
      try {
        const rustHints =
          filePath && isRustLanguagePath(filePath)
            ? await rustVerifyLibHints(ide, filePath)
            : {};
        const buildItems = await runPostEditBuildVerify({
          toolName,
          command: options.buildVerify.command,
          maxIterations: options.buildVerify.maxIterations,
          circuitKey: `${sessionId ?? "anon"}:${options.buildVerify.command}`,
          run: options.buildVerify.run,
          filePath,
          unsafeTouched: mutatingArgsTouchedUnsafe(parsedArgs),
          isLib: rustHints.isLib,
          cargoToml: rustHints.cargoToml,
        });
        if (buildItems.length) {
          contextItems.push(...buildItems);
        }
      } catch (error) {
        console.warn(
          `[Tools/Call] Post-edit build verify failed for ${toolName}:`,
          error instanceof Error ? error.message : String(error),
        );
      }
    } else if (
      mutating &&
      typeof ide.runPostEditVerification === "function"
    ) {
      const verifyPaths = writePaths.length
        ? writePaths
        : filePath
          ? [filePath]
          : [];
      for (const path of verifyPaths) {
        if (
          shouldSkipLspVerify({
            filePath: path,
            verifyMode: options.lspVerify?.verifyMode,
            verifyCommand: options.lspVerify?.verifyCommand,
            rustAnalyzerAvailable: options.lspVerify?.rustAnalyzerAvailable,
          })
        ) {
          contextItems.push(lspVerifySkippedItem(path));
          continue;
        }
        try {
          const verifyItems = await ide.runPostEditVerification({
            toolName,
            toolArguments: parsedArgs,
            selectedModelTitle: selectedModelTitle || "",
            filePath: path,
            abortSignal: options.abortSignal,
          });
          if (verifyItems?.length) {
            contextItems.push(...verifyItems);
          }
        } catch (error) {
          console.warn(
            `[Tools/Call] Post-edit verification failed for ${toolName}:`,
            error instanceof Error ? error.message : String(error),
          );
        }
      }
    }

    if (mutating && typeof ide.recordMutatingToolAfter === "function") {
      try {
        await ide.recordMutatingToolAfter({
          toolName,
          toolArguments: parsedArgs,
          beforeId: mutatingBeforeId,
          commit: true,
        });
      } catch (error) {
        console.warn(
          `[Tools/Call] Undo snapshot record failed for ${toolName}:`,
          error instanceof Error ? error.message : String(error),
        );
      }
    }

    if (workspaceCheckpointId) {
      contextItems.push({
        name: "soul",
        description: "checkpoint",
        content: formatSoulCheckpointStamp(workspaceCheckpointId),
      });
    }

    const summary = contextItems
      .map((item) => item.content)
      .join("\n")
      .slice(0, 1500);
    const oracle = classifyOracleEvent(toolName, summary);
    // Await the soul event so recipe capture at turn-end can see this tool's
    // oracle and checkpoint. Fire-and-forget races `knox/finishTurn`.
    if (oracle) {
      await emit(
        oracle.kind,
        oracle.kind !== "build:fail" && oracle.kind !== "qemu:panic",
        oracle.summary,
        { oracleKind: oracle.kind, signature: oracle.signature },
        oracleFromBuildEvent(oracle.kind, oracle.signature),
      );
    } else {
      await emit(
        "tool_success",
        true,
        (summary || `${toolName} succeeded`).slice(0, 500),
        undefined,
        mutating ? deriveEditOracle(contextItems) : undefined,
      );
    }
    return contextItems;
  } catch (error) {
    if (mutating && mutatingBeforeId && typeof ide.recordMutatingToolAfter === "function") {
      try {
        await ide.recordMutatingToolAfter({
          toolName,
          toolArguments: parsedArgs,
          beforeId: mutatingBeforeId,
          commit: false,
        });
      } catch {
        // Best-effort cleanup.
      }
    }
    const message = error instanceof Error ? error.message : String(error);
    if (!/cancelled/i.test(message)) {
      await emit(soulKindFromError(error), false, message);
    }
    throw error;
  }
}
