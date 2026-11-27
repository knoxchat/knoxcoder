import { fetchwithRequestOptions } from "knoxdev-package/fetch";

import { ChatMessage, IDE, PromptLog } from "..";
import { ConfigHandler } from "../config/ConfigHandler";
import { refreshSkillScope } from "../skills/scope";
import {
  compactMessagesAsync,
  COMPACT_TRIGGER_RATIO,
  type CompactionAppliedEvent,
} from "../compaction/index.js";
import { pinCompactionSoul } from "../context/soul/recordSoulEvent.js";
import { applyTurnInjectToMessages } from "../context/turnBudget";
import { t } from "../i18n/index.js";
import { FromCoreProtocol, ToCoreProtocol } from "../protocol";
import { IMessenger, Message } from "../protocol/messenger";
import {
  applyJevConfig,
  evaluateAgentTurn,
  getJevUserMessage,
  jevTurnUsesAgentTools,
  recentContextFromTurns,
  setJevUserMessage,
} from "../jev";
import type { AgentTurnJudgment } from "../jev";
import {
  checkCitations,
  collectSourcesFromMessages,
  formatCitationWarnings,
  formatUserCitationWarning,
} from "../jev/citation";
import {
  formatGuardrailHint,
  formatOutputGuardrailWarning,
  screenModelOutput,
} from "../jev/guardrail";
import { redactSecrets } from "../util/redactSecrets";
import { jevLogFromTurn, mergeJevPromptLog } from "../jev/promptLog";
import { escalateReasoningEffort } from "../jev/questions";
import {
  detectWorkspaceKindFromIde,
  parseAgentProfileSetting,
  workspaceKindHints,
} from "../config/agentProfile";
import {
  formatMatchedSkillsHint,
  selectTurnSkills,
} from "../skills/skillMatcher";
import type { SkillInfo } from "../skills/types";
import { getSkillToolDescription } from "../tools/implementations/skill";
import { getSkillManager } from "../tools/implementations/skillSingleton";
import { SKILL_TOOL_NAME } from "../tools/definitions/skill";
import { getImageParts } from "../util/messageContent";
import {
  getTurnScope,
  isInTurnScope,
  runWithTurnScopeAsyncGen,
} from "../context/turnScope.js";
import {
  clearLastCompactionResult,
  countFunctionTokens,
  getLastCompactionResult,
} from "./countTokens.js";

function extractUserText(message: ChatMessage): string {
  if (typeof message.content === "string") {
    return message.content;
  }
  if (Array.isArray(message.content)) {
    return message.content
      .map((part) => ("text" in part ? part.text : ""))
      .join(" ");
  }
  return "";
}

function injectSuggestedSkills(
  messages: ChatMessage[],
  hint: string,
): ChatMessage[] {
  if (!hint) {
    return messages;
  }
  return applyTurnInjectToMessages(messages, [{ kind: "skill", text: hint }]);
}

function notifyCompactionApplied(
  messenger: IMessenger<ToCoreProtocol, FromCoreProtocol>,
  result: {
    tokensSaved: number;
    originalMessageCount: number;
    compactedMessageCount: number;
    summarized: boolean;
    deduplicated: boolean;
    summarizationMethod?: CompactionAppliedEvent["summarizationMethod"];
    summaryText?: string;
  },
) {
  if (
    result.tokensSaved <= 0 &&
    result.originalMessageCount <= result.compactedMessageCount
  ) {
    return;
  }
  const payload: CompactionAppliedEvent = {
    tokensSaved: result.tokensSaved,
    originalMessageCount: result.originalMessageCount,
    compactedMessageCount: result.compactedMessageCount,
    summarized: result.summarized,
    deduplicated: result.deduplicated,
    summarizationMethod: result.summarizationMethod ?? "none",
    summaryText: result.summaryText,
  };
  messenger.send("compaction/applied", payload);
  void pinCompactionSoul({
    tokensSaved: result.tokensSaved,
    originalMessageCount: result.originalMessageCount,
    compactedMessageCount: result.compactedMessageCount,
    summaryText: result.summaryText,
  }).catch(() => {});
}

export async function* llmStreamChat(
  configHandler: ConfigHandler,
  abortedMessageIds: Set<string>,
  msg: Message<ToCoreProtocol["llm/streamChat"][0]>,
  ide: IDE,
  messenger: IMessenger<ToCoreProtocol, FromCoreProtocol>,
): AsyncGenerator<ChatMessage, PromptLog> {
  if (!isInTurnScope()) {
    return yield* runWithTurnScopeAsyncGen(() =>
      llmStreamChat(configHandler, abortedMessageIds, msg, ide, messenger),
    );
  }
  const { config } = await configHandler.loadConfig();
  if (!config) {
    throw new Error(t("configNotLoaded"));
  }

  const jevRuntime = applyJevConfig(config.experimental?.jev);
  await refreshSkillScope(ide);

  const { title, legacySlashCommandData, completionOptions: rawCompletionOptions, messages } =
    msg.data;
  let completionOptions = rawCompletionOptions;

  // Stay on the composer model. Harness judgments still hint skills, escalate
  // reasoning, and may drop tools; they do not switch to a second LLM.
  const effectiveTitle = title;
  let turnJudgment: AgentTurnJudgment | undefined;

  if (messages.length > 0) {
    const lastMessage = messages[messages.length - 1];
    if (lastMessage.role === "user") {
      const messageContent = extractUserText(lastMessage);
      const hasContext =
        messages.length > 1 ||
        messageContent.toLowerCase().includes("file") ||
        messageContent.toLowerCase().includes("code") ||
        (completionOptions?.tools?.length ?? 0) > 0;
      let skills: SkillInfo[] = [];
      try {
        const manager = getSkillManager();
        if (manager?.isLoaded) {
          skills = manager.visible();
        }
      } catch {
        skills = [];
      }
      turnJudgment = await evaluateAgentTurn({
        userMessage: messageContent,
        images: getImageParts(lastMessage.content),
        recentContext: recentContextFromTurns(
          messages.slice(0, -1).flatMap((message) => {
            if (message.role !== "user" && message.role !== "assistant") {
              return [];
            }
            const text = extractUserText(message).replace(/\s+/g, " ").trim();
            return text ? [{ role: message.role, text }] : [];
          }),
        ),
        skills,
        hasViewRead: false,
        hasContext,
        agentProfileSetting: parseAgentProfileSetting(
          config.experimental?.agentProfileSetting ??
            config.experimental?.agentProfile,
        ),
        workspaceHints: workspaceKindHints(
          await detectWorkspaceKindFromIde(ide).catch(() => null),
        ),
        runtime: jevRuntime,
      });
      setJevUserMessage(messageContent);
      console.log(
        `[Turn] Using composer model (${turnJudgment?.source ?? "heuristic"}): ${turnJudgment?.reason ?? "default"}`,
      );
      if (turnJudgment.route === "chat_high") {
        completionOptions = {
          ...completionOptions,
          reasoningEffort: escalateReasoningEffort(
            completionOptions?.reasoningEffort,
          ),
        };
      }
      if (
        completionOptions?.tools?.length &&
        !jevTurnUsesAgentTools(jevRuntime.enabled, turnJudgment)
      ) {
        completionOptions = { ...completionOptions };
        delete completionOptions.tools;
        console.log(
          `[Cost Optimization] Backend: Dropping tools for Jev ${turnJudgment.route} route`,
        );
      }
    }
  }

  const model = await configHandler.llmFromTitle(effectiveTitle);

  // Log to return in case of error
  const errorPromptLog = {
    modelTitle: model.title ?? model.model,
    completion: "",
    prompt: "",
    completionOptions: {
      ...msg.data.completionOptions,
      model: model.model,
    },
  };

  if (legacySlashCommandData) {
    const { command, contextItems, historyIndex, input, selectedCode } =
      legacySlashCommandData;
    const slashCommand = config.slashCommands?.find(
      (sc) => sc.name === command.name,
    );
    if (!slashCommand) {
      throw new Error(t("unknownSlashCommand", { name: command.name }));
    }


    const gen = slashCommand.run({
      input,
      history: messages,
      llm: model,
      contextItems,
      params: command.params,
      ide,
      addContextItem: (item) => {
        void messenger.request("addContextItem", {
          item,
          historyIndex,
        });
      },
      selectedCode,
      config,
      fetch: (url, init) =>
        fetchwithRequestOptions(url, init, config.requestOptions),
      completionOptions,
    });
    const checkActiveInterval = setInterval(() => {
      if (abortedMessageIds.has(msg.messageId)) {
        abortedMessageIds.delete(msg.messageId);
        clearInterval(checkActiveInterval);
      }
    }, 100);
    try {
      let next = await gen.next();
      while (!next.done) {
        if (abortedMessageIds.has(msg.messageId)) {
          abortedMessageIds.delete(msg.messageId);
          next = await gen.return(errorPromptLog);
          clearInterval(checkActiveInterval);
          break;
        }
        if (next.value) {
          yield {
            role: "assistant",
            content: next.value,
          };
        }
        next = await gen.next();
      }
      if (!next.done) {
        throw new Error("Will never happen");
      }

      return next.value;
    } catch (e) {
      throw e;
    } finally {
      clearInterval(checkActiveInterval);
    }
  } else {
    // Inject dynamic skill tool description so the LLM sees available skill names
    if (completionOptions?.tools) {
      const dynamicDesc = getSkillToolDescription();
      completionOptions = {
        ...completionOptions,
        tools: completionOptions.tools.map((tool) =>
          tool.function.name === SKILL_TOOL_NAME
            ? {
                ...tool,
                function: {
                  ...tool.function,
                  description: dynamicDesc,
                },
              }
            : tool,
        ),
      };
    }

    // Optional LLM summarization. Skip when the agent loop already compacted
    // this turn so heuristic compileChatMessages cannot undo it.
    let chatMessages = messages;
    let notifiedLlmCompaction = false;
    const useLlmSummarization =
      config.experimental?.useLlmSummarization === true &&
      !getTurnScope().compactionRan;
    if (useLlmSummarization) {
      const summarizeLlm =
        config.selectedModelByRole.summarize ?? model;
      try {
        const compaction = await compactMessagesAsync(
          chatMessages,
          model.model,
          model.contextLength,
          completionOptions?.maxTokens ?? model.completionOptions?.maxTokens ?? 2048,
          countFunctionTokens(completionOptions?.tools, model.model),
          350,
          {
            useLlmSummarization: true,
            maxHistoryRatio: COMPACT_TRIGGER_RATIO,
          },
          (prompt, signal) => summarizeLlm.complete(prompt, signal),
        );
        const scope = getTurnScope();
        scope.lastCompactionResult = compaction;
        scope.compactionRan = true;
        if (compaction.tokensSaved > 0) {
          chatMessages = compaction.messages;
          notifyCompactionApplied(messenger, compaction);
          notifiedLlmCompaction = true;
        }
      } catch (err) {
        console.warn(
          "[Compaction] LLM summarization failed; falling back to heuristic:",
          err,
        );
      }
    }

    // Suggest skills after compaction (names only; full body via tool).
    try {
      const manager = getSkillManager();
      const lastUser = [...messages]
        .reverse()
        .find((message) => message.role === "user");
      const kind = await detectWorkspaceKindFromIde(ide).catch(() => undefined);
      const selected = lastUser
        ? selectTurnSkills({
            message: extractUserText(lastUser),
            skills: manager?.visible() ?? [],
            openPaths: manager?.getActivePaths(),
            jevSkillName: turnJudgment?.skillName,
            profile: turnJudgment?.profile,
            workspaceKind: kind,
          })
        : [];
      const skillHint = formatMatchedSkillsHint(selected) || turnJudgment?.skillHint || "";
      const hints = [
        skillHint,
        turnJudgment?.clarifyHint ?? "",
        turnJudgment?.guardrail
          ? formatGuardrailHint(turnJudgment.guardrail)
          : "",
      ].filter(Boolean);
      if (hints.length > 0) {
        chatMessages = injectSuggestedSkills(
          chatMessages,
          hints.join("\n\n"),
        );
      }
    } catch {
      // Skill matching is best-effort
    }

    if (!getTurnScope().compactionRan) {
      clearLastCompactionResult();
    }
    const gen = model.streamChat(
      chatMessages,
      new AbortController().signal,
      completionOptions,
    );
    let next = await gen.next();
    // Heuristic compaction runs inside compileChatMessages on first tick.
    if (!notifiedLlmCompaction) {
      const syncCompaction = getLastCompactionResult();
      if (syncCompaction) {
        notifyCompactionApplied(messenger, syncCompaction);
      }
    }
    while (!next.done) {
      if (abortedMessageIds.has(msg.messageId)) {
        abortedMessageIds.delete(msg.messageId);
        next = await gen.return(errorPromptLog);
        break;
      }

      const chunk = next.value;

      yield chunk;
      next = await gen.next();
    }
    if (!next.done) {
      throw new Error("Will never happen");
    }

    const promptLog = next.value;
    let jevLog = jevLogFromTurn(turnJudgment);
    try {
      const lastUser = [...chatMessages]
        .reverse()
        .find((message) => message.role === "user");
      const [citationResults, outputGuard] = await Promise.all([
        checkCitations({
          completion: promptLog.completion,
          sources: collectSourcesFromMessages(chatMessages),
          runtime: jevRuntime,
        }),
        screenModelOutput({
          completion: promptLog.completion,
          userMessage: lastUser ? extractUserText(lastUser) : getJevUserMessage(),
          runtime: jevRuntime,
        }),
      ]);
      const warnings = formatCitationWarnings(citationResults);
      if (warnings) {
        console.warn(warnings);
      }
      jevLog = mergeJevPromptLog(jevLog, {
        citations: citationResults,
        outputGuardrail: outputGuard,
      });
      const outputWarning = [
        formatOutputGuardrailWarning(outputGuard),
        formatUserCitationWarning(citationResults),
      ]
        .filter(Boolean)
        .join("\n\n");
      if (outputWarning) {
        yield { role: "assistant", content: `\n\n${outputWarning}` };
      }
    } catch {
      // Citation / output screen is optional polish; never block the turn.
    }
    return {
      ...promptLog,
      prompt:
        typeof promptLog.prompt === "string"
          ? redactSecrets(promptLog.prompt)
          : promptLog.prompt,
      completion:
        typeof promptLog.completion === "string"
          ? redactSecrets(promptLog.completion)
          : promptLog.completion,
      jev: Object.keys(jevLog).length > 0 ? jevLog : undefined,
    };
  }
}
