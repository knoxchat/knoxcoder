import { stabilizeMemoryBlocks } from "core/context/memoryBlockHistory";
import type { ChatMessage, IDE, Tool } from "core";
import {
  buildDoomLoopBlockedMessage,
  buildDoomLoopSummaryInstruction,
  detectDoomLoop,
  type DoomLoopCall,
} from "core/agent/doomLoop";
import {
  detectWorkspaceKindFromIde,
  overlayAutoProfile,
  resolveAgentMaxSteps,
  resolveDoomLoopThreshold,
} from "core/config/agentProfile";
import { loadCodebaseCard, setCodebaseCardInject } from "core/context/codebaseCard";
import {
  loadTurnContext,
  setTurnContextInject,
} from "core/context/turnContext";
import {
  applyTurnInjectToMessages,
  classifyInjectedContext,
} from "core/context/turnBudget";
import {
  rustPolicyShouldEnable,
  setRustPolicyEnabled,
  setRustUserTask,
} from "core/context/rustPolicy";
import {
  loadSerialContextFromJobs,
  setSerialContextInject,
} from "core/context/serialContext";
import { getJevConfirmedProfile } from "core/jev/config";
import { constructMessages } from "core/llm/constructMessages";
import type {
  NativeAgentRequestInput,
  NativeAgentRequestOutput,
  NativeDoomLoopCall,
  NativeDoomLoopInput,
  NativeDoomLoopOutput,
  NativeHydrateAssistantInput,
  NativeHydrateAssistantOutput,
  NativeToolPolicyInput,
  NativeToolPolicyOutput,
} from "core/protocol/nativeAgent";
import { hydrateAssistantTextToolCalls } from "core/llm/parseTextToolCalls";
import {
  isToolAutoApproved,
  normalizePermissionMode,
  resolvePermissionToolName,
  type ToolSetting,
} from "core/agent/permissions";
import {
  evaluateToolPolicy,
  resolveConfigAgentPolicy,
  type AgentToolPolicy,
} from "core/tools/toolPolicy";
import { BuiltInToolNames } from "core/tools/builtIn";
import { filterPlanModeTools } from "core/agent/planMode";
import { selectAgentTools } from "core/tools/catalog";
import { shouldPromoteLsp, splitDeferredTools } from "core/tools/deferred";
import { listShellJobs } from "core/tools/shellJobs";
import { isInTurnScope, runWithTurnScopeAsync } from "core/context/turnScope";

type Experimental = {
  agentProfile?: unknown;
  agentProfileSetting?: unknown;
  agentMaxSteps?: unknown;
  agentDoomLoopThreshold?: unknown;
};

type PolicyExperimental = {
  agentPolicy?: AgentToolPolicy | null;
  agentPolicyFromRules?: AgentToolPolicy | null;
};

export interface NativeAgentRequestDeps {
  ide: Pick<IDE, "getWorkspaceDirs" | "listDir" | "fileExists" | "readFile"> &
    Partial<Pick<IDE, "debugControl">>;
  configTools: Tool[] | undefined;
  experimental: Experimental | undefined;
  enableCompositeTools?: boolean;
}

function messageText(message: ChatMessage | undefined): string {
  if (!message) {
    return "";
  }
  if (typeof message.content === "string") {
    return message.content;
  }
  if (Array.isArray(message.content)) {
    return message.content
      .map((part) => ("text" in part ? part.text : ""))
      .join("\n");
  }
  return "";
}

/**
 * Merge GUI/host `injectedContext` (memory, restore, recipe) under the Core
 * turn-inject cap (K-072). Existing constructMessages injects are re-packed
 * with the incoming blocks so pinned memory and the task plan win.
 */
export function mergeInjectIntoMessages(
  messages: ChatMessage[],
  injected: string | undefined,
): ChatMessage[] {
  const extra = classifyInjectedContext(injected ?? "");
  if (extra.length === 0) {
    return applyTurnInjectToMessages(messages);
  }
  return applyTurnInjectToMessages(messages, extra);
}

function injectSystemInstruction(messages: ChatMessage[], text: string): ChatMessage[] {
  const trimmed = text.trim();
  if (!trimmed) {
    return messages;
  }
  const marker = trimmed.slice(0, 48);
  for (const msg of messages) {
    if (msg.role === "system" && messageText(msg).includes(marker)) {
      return messages;
    }
  }
  return [...messages, { role: "system", content: trimmed }];
}

function toDoomCall(call: NativeDoomLoopCall): DoomLoopCall {
  return { name: call.name, args: call.args, output: call.output, ok: call.ok };
}

function loopProfile(experimental: Experimental | undefined) {
  return overlayAutoProfile(experimental, false, getJevConfirmedProfile());
}

/** Doom-loop threshold for the active profile (shared-loop turns). */
export function resolveNativeDoomLoopThreshold(
  experimental: Experimental | undefined,
): number | null {
  return resolveDoomLoopThreshold(
    experimental?.agentDoomLoopThreshold,
    loopProfile(experimental),
  );
}

async function debugSessionActive(
  ide: NativeAgentRequestDeps["ide"],
): Promise<boolean> {
  try {
    const status = await ide.debugControl?.({ op: "status" });
    return Boolean(status?.sessionActive);
  } catch {
    return false;
  }
}

async function refreshSystemInjects(
  ide: NativeAgentRequestDeps["ide"],
  lastUserText: string,
  skipTurnContext = false,
): Promise<void> {
  try {
    const card = await loadCodebaseCard(ide as IDE);
    setCodebaseCardInject(card);
    setRustPolicyEnabled(rustPolicyShouldEnable({ card }));
    setRustUserTask(lastUserText);
  } catch {
    setCodebaseCardInject("");
    setRustPolicyEnabled(false);
    setRustUserTask("");
  }
  if (skipTurnContext) {
    setTurnContextInject("");
  } else {
    try {
      setTurnContextInject(await loadTurnContext(ide as IDE));
    } catch {
      setTurnContextInject("");
    }
  }
  try {
    setSerialContextInject(loadSerialContextFromJobs(listShellJobs()));
  } catch {
    setSerialContextInject("");
  }
}

export async function selectNativeAgentTools(
  input: Pick<
    NativeAgentRequestInput,
    "toolSettings" | "excludedGroups" | "dropSearchWeb" | "planMode"
  >,
  deps: NativeAgentRequestDeps,
): Promise<Tool[]> {
  const systems = loopProfile(deps.experimental) === "systems";
  const settings = input.toolSettings ?? {};
  const excluded = new Set(input.excludedGroups ?? []);
  const selected = selectAgentTools(deps.configTools ?? [], {
    systems,
    debugSessionActive: await debugSessionActive(deps.ide),
    enableCompositeTools: deps.enableCompositeTools === true,
  }).filter((tool) => {
    if (settings[tool.function.name] === "disabled" || excluded.has(tool.group)) {
      return false;
    }
    return !(input.dropSearchWeb && tool.function.name === BuiltInToolNames.SearchWeb);
  });
  return input.planMode ? filterPlanModeTools(selected) : selected;
}

export async function buildNativeAgentRequest(
  input: NativeAgentRequestInput,
  deps: NativeAgentRequestDeps,
): Promise<NativeAgentRequestOutput> {
  if (!isInTurnScope()) {
    return runWithTurnScopeAsync(() => buildNativeAgentRequest(input, deps));
  }
  const history = input.history ?? [];
  const lastUser = [...history].reverse().find((item) => item.message.role === "user");
  await refreshSystemInjects(
    deps.ide,
    messageText(lastUser?.message),
    input.skipTurnContext === true,
  );

  let messages = constructMessages([...history], input.sessionId, {
    systems: loopProfile(deps.experimental) === "systems",
    roots: await deps.ide.getWorkspaceDirs().catch(() => [] as string[]),
  });
  messages = mergeInjectIntoMessages(messages, input.injectedContext);
  // FIX-10: earlier turns' memory blocks go back where they were shown, so the
  // conversation prefix stays identical from one request to the next.
  messages = stabilizeMemoryBlocks(input.sessionId, messages);

  const profile = loopProfile(deps.experimental);
  const maxSteps = resolveAgentMaxSteps(deps.experimental?.agentMaxSteps, profile);
  const output: NativeAgentRequestOutput = {
    messages,
    tools: [],
    maxSteps,
    atMaxSteps: false,
  };
  if (!input.includeTools) {
    return output;
  }

  const threshold = resolveDoomLoopThreshold(
    deps.experimental?.agentDoomLoopThreshold,
    profile,
  );
  const hit = detectDoomLoop((input.turnToolCalls ?? []).map(toDoomCall), { threshold });
  if (hit) {
    output.messages = injectSystemInstruction(messages, buildDoomLoopSummaryInstruction(hit));
    output.doomLoop = { kind: hit.kind, toolName: hit.toolName, count: hit.count };
    return output;
  }

  const steps = input.toolLoopSteps ?? 0;
  if (maxSteps !== null && steps >= maxSteps) {
    output.messages = injectSystemInstruction(
      messages,
      [
        `[Agent max steps] You have reached the maximum of ${maxSteps} tool rounds for this turn.`,
        "Do not call any tools.",
        "Summarize what you accomplished, what is still unfinished, and the recommended next steps for the user.",
      ].join(" "),
    );
    output.atMaxSteps = true;
    return output;
  }

  output.tools = await selectNativeAgentTools(input, deps);
  if (input.deferTools) {
    const kind = await detectWorkspaceKindFromIde(deps.ide).catch(() => null);
    const systems = profile === "systems";
    const { memoryToolActive } = await import("core/context/memory/brain/memoryToolActive");
    const split = splitDeferredTools(output.tools, {
      systems,
      lspActive: shouldPromoteLsp(kind, systems),
      memoryActive: await memoryToolActive().catch(() => false),
      enableCompositeTools: deps.enableCompositeTools === true,
    });
    output.tools = split.active;
    if (split.deferred.length > 0) {
      output.deferredTools = split.deferred;
    }
  }
  return output;
}

export function evaluateNativeToolPolicy(
  input: NativeToolPolicyInput,
  experimental: PolicyExperimental | undefined,
  workspaceDirs: string[],
): NativeToolPolicyOutput {
  const policy = experimental?.agentPolicy ?? null;
  const policyFromRules = experimental?.agentPolicyFromRules ?? null;
  const decision = evaluateToolPolicy({
    toolName: resolvePermissionToolName(input.toolName),
    args: input.args,
    policy: resolveConfigAgentPolicy({
      agentPolicy: policy,
      agentPolicyFromRules: policyFromRules,
    }),
    workspaceDirs,
  });
  const hardDeny = decision.action === "deny";
  if (hardDeny) {
    return { hardDeny, autoApproved: false, reason: decision.reason };
  }
  const permissionMode = normalizePermissionMode(input.permissionMode);
  return {
    hardDeny,
    autoApproved: isToolAutoApproved({
      toolName: input.toolName,
      toolSettings: (input.toolSettings ?? {}) as Record<string, ToolSetting>,
      permissionMode,
      sessionAllowlist: input.sessionAllowlist,
      args: input.args,
      policy,
      policyFromRules,
      workspaceDirs,
    }),
  };
}

export function hydrateNativeAssistant(
  input: NativeHydrateAssistantInput,
): NativeHydrateAssistantOutput {
  return hydrateAssistantTextToolCalls(input.content ?? "", input.toolCalls ?? []);
}

export function checkNativeDoomLoop(
  input: NativeDoomLoopInput,
  experimental: Experimental | undefined,
): NativeDoomLoopOutput {
  const threshold = resolveDoomLoopThreshold(
    experimental?.agentDoomLoopThreshold,
    loopProfile(experimental),
  );
  const hit = detectDoomLoop(
    [...(input.turnToolCalls ?? []), input.pending].map(toDoomCall),
    { threshold },
  );
  return hit
    ? {
        blockedMessage: buildDoomLoopBlockedMessage(hit),
        kind: hit.kind,
        toolName: hit.toolName,
      }
    : {};
}
