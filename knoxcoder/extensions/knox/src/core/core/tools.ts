import { fetchwithRequestOptions } from "knoxdev-package/fetch";

import { getWorkspaceHookRunner } from "../hooks/workspaceHooks";
import { resolveAgentLoopSettings } from "../config/agentProfile";
import { discoverVerifyCommand } from "../config/verifyDiscovery";
import { BrainManager } from "../context/memory/brain/BrainManager";
import { getJevConfirmedProfile } from "../jev/config";
import { t } from "../i18n/index.js";
import { refreshSkillScope } from "../skills/scope";
import { callTool } from "../tools/callTool";
import { parseToolArgs, shouldVerifyTool } from "../tools/postEditVerification";
import {
  formatUnknownToolError,
  resolveBuiltInToolCall,
  resolveViewSubdirectoryMaxFiles,
} from "../tools/builtIn";
import { executeToolWithSoulHooks } from "../tools/mutatingToolHooks";
import { resolveConfigAgentPolicy } from "../tools/toolPolicy";
import { runTerminalCommandTool } from "../tools/definitions/runTerminalCommand";
import { SHELL_WAIT_HARD_CAP_MS } from "../tools/shellJobs";
import {
  detectBuildCommand,
  resolveVerifyMaxIterations,
} from "../tools/build/verifyCommand";
import { stagedDiskNotice, wrapIdeForStaging } from "../tools/stagedEdits";
import { ensureReviewLoaded } from "../tools/reviewStore";
import { wrapIdeForWorktree } from "../tools/worktree";
import { withIdePorts } from "../tools/toolPorts";

import type { CoreRuntime } from "./runtime";

export function registerToolHandlers(core: CoreRuntime): void {
  const on = core.messenger.on.bind(core.messenger);

  on("tools/call", async (msg) => {
    const {
      toolCall,
      selectedModelTitle,
      sessionId: requestSessionId,
      turnId,
    } = msg.data;
    const requestedName = toolCall.function.name;
    const parsedArgs = parseToolArgs(toolCall.function.arguments) ?? {};
    const toolName =
      resolveBuiltInToolCall(requestedName, parsedArgs) || requestedName;
    if (toolName !== requestedName) {
      toolCall.function.name = toolName;
      console.log(
        `[Tools/Call] Canonicalized tool name '${requestedName}' → '${toolName}'`,
      );
    }
    console.log(
      `[Tools/Call] Executing ${toolName} with model: ${selectedModelTitle}`,
    );

    if (core.abortedMessageIds.has(msg.messageId)) {
      core.abortedMessageIds.delete(msg.messageId);
      throw new Error(`Tool "${toolName}" cancelled`);
    }

    const toolAbort = new AbortController();
    core.activeToolAborts.set(msg.messageId, {
      controller: toolAbort,
      sessionId: requestSessionId,
      toolCallId: toolCall.id,
    });

    try {
    const { config } = await core.configHandler.loadConfig();
    if (!config) {
      throw new Error(t("configNotLoaded"));
    }

    const tool = config.tools.find((t) => t.function.name === toolName);

    if (!tool) {
      throw new Error(formatUnknownToolError(toolName));
    }

    const llm = await core.configHandler.llmFromTitle(selectedModelTitle);

    // ── Argument handling is now delegated to the middleware layer ──
    // The middleware in callTool handles:
    // - String → object parsing
    // - Malformed JSON repair (trailing commas, single quotes, etc.)
    // - Missing required parameter validation
    // We pass raw arguments through — the middleware deals with it.
    const rawArgs = toolCall.function.arguments;
    const sessionId =
      requestSessionId || BrainManager.getActiveSessionId() || undefined;
    const abortRec = core.activeToolAborts.get(msg.messageId);
    if (abortRec && sessionId) {
      abortRec.sessionId = sessionId;
    }
    const baseIde = core.agentWorktree
      ? wrapIdeForWorktree(core.ide, core.agentWorktree)
      : core.ide;
    if (sessionId) {
      ensureReviewLoaded(core, sessionId);
    }
    const staged = sessionId ? core.stagedReview.get(sessionId) : undefined;
    const toolIde = staged ? wrapIdeForStaging(baseIde, staged) : baseIde;
    const loopSettings = resolveAgentLoopSettings(
      config.experimental,
      undefined,
      getJevConfirmedProfile(),
    );
    await refreshSkillScope(toolIde);
    let verifyCommand = loopSettings.verifyCommand;
    let verifyMode = loopSettings.verifyMode;
    const ideSettings = await toolIde.getIdeSettings?.().catch(() => undefined);
    // P1.2: default profile discovers a verify command (AGENTS.md, then kind
    // default) even when the host also has LSP diagnostics.
    if (!verifyCommand && verifyMode !== "off" && shouldVerifyTool(toolName)) {
      const detected =
        (await discoverVerifyCommand(toolIde).catch(() => "")) ||
        (await detectBuildCommand(toolIde).catch(() => undefined));
      if (detected) {
        verifyCommand = detected;
        verifyMode = "command";
      }
    }

    try {
      const contextItems = await executeToolWithSoulHooks({
        tool,
        toolName,
        rawArgs,
        ide: toolIde,
        selectedModelTitle,
        sessionId,
        turnId,
        abortSignal: toolAbort.signal,
        buildVerify:
          verifyMode === "command" && verifyCommand
            ? {
                command: verifyCommand,
                maxIterations: resolveVerifyMaxIterations(
                  config.experimental?.agentVerifyMaxIterations,
                ),
                run: async (command) =>
                  callTool(
                    runTerminalCommandTool,
                    // Oracle must block for its result; otherwise cargo is
                    // auto-backgrounded and treated as green while still running.
                    { command, block_until_ms: SHELL_WAIT_HARD_CAP_MS },
                    {
                      ...withIdePorts(toolIde),
                      llm,
                      fetch: (url, init) =>
                        fetchwithRequestOptions(
                          url,
                          init,
                          config.requestOptions,
                        ),
                      tool: runTerminalCommandTool,
                      abortSignal: toolAbort.signal,
                    },
                    {
                      retry: false,
                      timeout: false,
                      circuitBreaker: false,
                      logging: false,
                      agentPolicy: resolveConfigAgentPolicy(
                        config.experimental,
                      ),
                      workspaceDirs: await toolIde.getWorkspaceDirs(),
                    },
                  ),
              }
            : undefined,
        lspVerify: {
          verifyMode,
          verifyCommand,
          rustAnalyzerAvailable: ideSettings?.rustAnalyzerAvailable === true,
        },
        execute: async () => {
          if (
            toolAbort.signal.aborted ||
            core.abortedMessageIds.has(msg.messageId)
          ) {
            core.abortedMessageIds.delete(msg.messageId);
            throw new Error(`Tool "${toolName}" cancelled`);
          }

          const middlewareOptions = {
            agentPolicy: resolveConfigAgentPolicy(config.experimental),
            workspaceDirs: await toolIde.getWorkspaceDirs(),
            hooks: await getWorkspaceHookRunner(toolIde),
            defaultMaxFiles: resolveViewSubdirectoryMaxFiles(
              config.experimental?.agentViewSubdirectoryMaxFiles,
            ),
          };
          const items = await callTool(
            tool,
            rawArgs,
            {
              ...withIdePorts(toolIde),
              llm,
              fetch: (url, init) =>
                fetchwithRequestOptions(url, init, config.requestOptions),
              tool,
              abortSignal: toolAbort.signal,
              resolveModel: async (title) => {
                try {
                  return (await core.configHandler.llmFromTitle(title)) ?? undefined;
                } catch {
                  return undefined;
                }
              },
              toolCallId: toolCall.id,
              soul: { sessionId, turnId },
              middleware: middlewareOptions,
              onPartialOutput: (items) => {
                if (!toolCall.id) {
                  return;
                }
                core.send("tools/partialOutput", {
                  toolCallId: toolCall.id,
                  contextItems: items,
                });
              },
            },
            middlewareOptions,
          );

          // If the write already succeeded, return it. Throwing
          // "cancelled" here marked a finished builtin_edit_file as a
          // user Stop and aborted the agent. Pre-execute abort still
          // throws above.
          if (core.abortedMessageIds.has(msg.messageId)) {
            core.abortedMessageIds.delete(msg.messageId);
          }

          if (tool.faviconUrl) {
            items.forEach((item) => {
              item.icon = tool.faviconUrl;
            });
          }
          const notice = stagedDiskNotice(toolName, staged);
          if (notice) {
            items.push({
              name: "Staged edits",
              description: "staged review notice",
              content: notice,
            });
          }
          return items;
        },
      });

      return { contextItems };
    } catch (error) {
      const errorInfo =
        error instanceof Error
          ? {
              message: error.message,
              name: error.name,
              stack: error.stack?.split("\n").slice(0, 5).join("\n"),
            }
          : { message: String(error) };

      console.error(`[Tools/Call] Tool "${toolName}" failed:`, errorInfo);
      throw error;
    }
    } finally {
      core.activeToolAborts.delete(msg.messageId);
    }
  });
}
