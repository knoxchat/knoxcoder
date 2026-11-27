import { ChatMessage, MessageContent, MessagePart } from "../index.js";
import { t } from "../i18n/index.js";
import { renderChatMessage } from "../util/messageContent.js";
import {
  compactMessages,
  type CompactionResult,
} from "../compaction/index.js";
import {
  isConversationSummaryContent,
  isMemoryProtectedContent,
} from "../compaction/summarizer.js";
import { TOKEN_BUFFER_FOR_SAFETY } from "./constants.js";
import {
  healToolCallMessages,
  shiftChatHistoryMessage,
} from "./healToolCallMessages.js";
import {
  isStablePromptPrefixInject,
  isVolatileSystemInject,
} from "../context/turnBudget.js";
import { getTurnScope } from "../context/turnScope.js";

/** Last compaction result from compileChatMessages (for GUI affordances). */
export function getLastCompactionResult(): CompactionResult | null {
  return (getTurnScope().lastCompactionResult as CompactionResult | null) ?? null;
}

export function clearLastCompactionResult(): void {
  getTurnScope().lastCompactionResult = null;
}

/**
 * Local context-budget estimate (chars ÷ 4). KnoxChat bills usage at the
 * provider — the extension does not run tiktoken/worker encoders.
 */
const CHARS_PER_CONTEXT_UNIT = 4;

function textToContextUnits(text: string): number {
  if (!text) {
    return 0;
  }
  return Math.ceil(text.length / CHARS_PER_CONTEXT_UNIT);
}

function countImageTokens(content: MessagePart): number {
  if (content.type === "imageUrl") {
    return 85;
  }
  throw new Error(t("nonImageContentType"));
}

function countTokens(
  content: MessageContent,
  // modelName kept for call-site compatibility; estimate is model-agnostic
  _modelName = "anthropic/claude-sonnet-5.5",
): number {
  if (Array.isArray(content)) {
    return content.reduce((acc, part) => {
      if (part.type === "imageUrl") {
        return acc + countImageTokens(part);
      }
      return acc + textToContextUnits(part.text ?? "");
    }, 0);
  }
  return textToContextUnits(content ?? "");
}

function maxCharsForUnits(maxUnits: number): number {
  return Math.max(0, maxUnits * CHARS_PER_CONTEXT_UNIT);
}

function pruneStringFromBottom(
  _modelName: string,
  maxTokens: number,
  prompt: string,
): string {
  const maxChars = maxCharsForUnits(maxTokens);
  if (prompt.length <= maxChars) {
    return prompt;
  }
  return prompt.slice(0, maxChars);
}

function pruneStringFromTop(
  _modelName: string,
  maxTokens: number,
  prompt: string,
): string {
  const maxChars = maxCharsForUnits(maxTokens);
  if (prompt.length <= maxChars) {
    return prompt;
  }
  return prompt.slice(prompt.length - maxChars);
}

function messageHasToolCalls(msg: ChatMessage): boolean {
  return msg.role === "assistant" && !!msg.toolCalls;
}

function mustStayAtomic(msg: ChatMessage): boolean {
  return messageHasToolCalls(msg) || msg.role === "tool";
}

/**
 * Join two same-role message contents. Content can be a string or an array of parts
 * (user messages built by constructMessages are always parts), so never use string `+=`
 * on it: that turns a parts array into "[object Object]".
 */
function mergeMessageContent(
  a: MessageContent,
  b: MessageContent,
): MessageContent {
  if (typeof a === "string" && typeof b === "string") {
    return `${a}\n\n${b || ""}`;
  }
  const toParts = (content: MessageContent): MessagePart[] =>
    Array.isArray(content)
      ? content
      : [{ type: "text", text: content || "" }];
  return [
    ...toParts(a),
    { type: "text", text: "\n\n" },
    ...toParts(b),
  ] as MessagePart[];
}

export function flattenMessages(msgs: ChatMessage[]): ChatMessage[] {
  const flattened: ChatMessage[] = [];

  for (let i = 0; i < msgs.length; i++) {
    const msg = msgs[i];

    if (
      flattened.length > 0 &&
      flattened[flattened.length - 1].role === msg.role &&
      !mustStayAtomic(msg) &&
      !mustStayAtomic(flattened[flattened.length - 1])
    ) {
      const prev = flattened[flattened.length - 1];
      flattened[flattened.length - 1] = {
        ...prev,
        content: mergeMessageContent(
          prev.content as MessageContent,
          msg.content as MessageContent,
        ),
      } as ChatMessage;
    } else {
      flattened.push(msg);
    }
  }

  return flattened;
}

function countChatMessageTokens(
  modelName: string,
  chatMessage: ChatMessage,
): number {
  // Doing simpler, safer version of what is here:
  // https://github.com/openai/openai-cookbook/blob/main/examples/How_to_count_tokens_with_tiktoken.ipynb
  // every message follows <|im_start|>{role/name}\n{content}<|end|>\n
  const TOKENS_PER_MESSAGE: number = 4;
  let tokens = countTokens(chatMessage.content, modelName) + TOKENS_PER_MESSAGE;
  if (chatMessage.role === "assistant" && chatMessage.toolCalls?.length) {
    tokens += countTokens(JSON.stringify(chatMessage.toolCalls), modelName);
  }
  return tokens;
}

/** Tokens occupied by tool/function schemas sent with the request. */
export function countFunctionTokens(
  functions: unknown[] | undefined,
  modelName: string,
): number {
  if (!functions?.length) {
    return 0;
  }
  let tokens = 0;
  for (const func of functions) {
    tokens += countTokens(JSON.stringify(func), modelName);
  }
  return tokens;
}

/**
 * Drop whole lines from one end until the rest fits `maxTokens`.
 *
 * The estimate (chars / 4, rounded up per string) is not additive: subtracting each removed
 * line's own count ignores its newline and rounds every line up, so the running total
 * drifted and the result stayed far over budget (a 100k-line list pruned to 50k tokens came
 * back at 88k). Binary search on how many lines to drop and re-count the remainder instead.
 */
function pruneLinesToFit(
  prompt: string,
  maxTokens: number,
  modelName: string,
  from: "top" | "bottom",
): string {
  if (countTokens(prompt, modelName) <= maxTokens) {
    return prompt;
  }
  const lines = prompt.split("\n");
  const kept = (drop: number) =>
    from === "top" ? lines.slice(drop) : lines.slice(0, lines.length - drop);
  let lo = 0; // known not to fit (drop 0 does not fit)
  let hi = lines.length; // dropping everything always fits
  while (hi - lo > 1) {
    const mid = (lo + hi) >> 1;
    if (countTokens(kept(mid).join("\n"), modelName) <= maxTokens) {
      hi = mid;
    } else {
      lo = mid;
    }
  }
  return kept(hi).join("\n");
}

function pruneLinesFromTop(
  prompt: string,
  maxTokens: number,
  modelName: string,
): string {
  return pruneLinesToFit(prompt, maxTokens, modelName, "top");
}

function pruneLinesFromBottom(
  prompt: string,
  maxTokens: number,
  modelName: string,
): string {
  return pruneLinesToFit(prompt, maxTokens, modelName, "bottom");
}

function pruneRawPromptFromTop(
  modelName: string,
  contextLength: number,
  prompt: string,
  tokensForCompletion: number,
): string {
  const maxTokens =
    contextLength - tokensForCompletion - TOKEN_BUFFER_FOR_SAFETY;
  return pruneStringFromTop(modelName, maxTokens, prompt);
}

function pruneRawPromptFromBottom(
  modelName: string,
  contextLength: number,
  prompt: string,
  tokensForCompletion: number,
): string {
  const maxTokens =
    contextLength - tokensForCompletion - TOKEN_BUFFER_FOR_SAFETY;
  return pruneStringFromBottom(modelName, maxTokens, prompt);
}

function summarize(message: ChatMessage): string {
  return `${renderChatMessage(message).substring(0, 100)}...`;
}

/**
 * System prompt, plan, loop-state, memory and conversation-summary messages
 * must survive last-resort truncation.
 */
export function isPruneProtected(message: ChatMessage): boolean {
  if (message.role === "system") {
    return true;
  }
  const text = renderChatMessage(message);
  return (
    isMemoryProtectedContent(text) || isConversationSummaryContent(text)
  );
}

function pruneChatHistory(
  modelName: string,
  chatHistory: ChatMessage[],
  contextLength: number,
  tokensForCompletion: number,
): ChatMessage[] {
  const protectedMessages = chatHistory.filter(isPruneProtected);
  if (protectedMessages.length > 0 && protectedMessages.length < chatHistory.length) {
    const rest = chatHistory.filter((m) => !isPruneProtected(m));
    const protectedTokens = protectedMessages.reduce(
      (acc, m) => acc + countChatMessageTokens(modelName, m),
      0,
    );
    // Never let protected content starve the conversation entirely.
    const remaining = Math.max(
      Math.floor(contextLength / 2),
      contextLength - protectedTokens,
    );
    const pruned = pruneChatHistoryUnprotected(
      modelName,
      rest,
      remaining,
      tokensForCompletion,
    );
    const keep = new Set(pruned);
    const ordered = chatHistory.filter(
      (m) => isPruneProtected(m) || keep.has(m),
    );
    chatHistory.length = 0;
    chatHistory.push(...ordered);
    return chatHistory;
  }
  return pruneChatHistoryUnprotected(
    modelName,
    chatHistory,
    contextLength,
    tokensForCompletion,
  );
}

function pruneChatHistoryUnprotected(
  modelName: string,
  chatHistory: ChatMessage[],
  contextLength: number,
  tokensForCompletion: number,
): ChatMessage[] {
  let totalTokens =
    tokensForCompletion +
    chatHistory.reduce((acc, message) => {
      return acc + countChatMessageTokens(modelName, message);
    }, 0);

  // 0. Prune any messages that take up more than 1/3 of the context length.
  // Skip when already under budget: a negative delta would *grow* totalTokens.
  if (totalTokens > contextLength) {
    const longestMessages = [...chatHistory];
    longestMessages.sort(
      (a, b) =>
        countTokens(b.content, modelName) - countTokens(a.content, modelName),
    );

    const longerThanOneThird = longestMessages.filter(
      (message: ChatMessage) =>
        countTokens(message.content, modelName) > contextLength / 3,
    );
    const distanceFromThird = longerThanOneThird.map(
      (message: ChatMessage) =>
        countTokens(message.content, modelName) - contextLength / 3,
    );

    for (let i = 0; i < longerThanOneThird.length; i++) {
      const deltaNeeded = totalTokens - contextLength;
      if (deltaNeeded <= 0) {
        break;
      }
      const message = longerThanOneThird[i];
      const content = renderChatMessage(message);
      const delta = Math.min(deltaNeeded, distanceFromThird[i]);
      message.content = pruneStringFromTop(
        modelName,
        countTokens(message.content, modelName) - delta,
        content,
      );
      totalTokens -= delta;
    }
  }

  // 1. Replace beyond last 5 messages with summary
  let i = 0;
  while (totalTokens > contextLength && i < chatHistory.length - 5) {
    const message = chatHistory[i];
    if (mustStayAtomic(message)) {
      i++;
      continue;
    }
    totalTokens -= countTokens(message.content, modelName);
    totalTokens += countTokens(summarize(message), modelName);
    message.content = summarize(message);
    i++;
  }

  // 2. Remove entire messages until the last 5
  while (
    chatHistory.length > 5 &&
    totalTokens > contextLength &&
    chatHistory.length > 0
  ) {
    const removed = shiftChatHistoryMessage(chatHistory);
    for (const message of removed) {
      totalTokens -= countTokens(message.content, modelName);
    }
  }

  // 3. Truncate message in the last 5, except last 1
  i = 0;
  while (
    totalTokens > contextLength &&
    chatHistory.length > 0 &&
    i < chatHistory.length - 1
  ) {
    const message = chatHistory[i];
    if (mustStayAtomic(message)) {
      i++;
      continue;
    }
    totalTokens -= countTokens(message.content, modelName);
    totalTokens += countTokens(summarize(message), modelName);
    message.content = summarize(message);
    i++;
  }

  // 4. Remove entire messages in the last 5, except last 1
  while (totalTokens > contextLength && chatHistory.length > 1) {
    const removed = shiftChatHistoryMessage(chatHistory);
    for (const message of removed) {
      totalTokens -= countTokens(message.content, modelName);
    }
  }

  // 5. Truncate last message
  if (totalTokens > contextLength && chatHistory.length > 0) {
    const message = chatHistory[0];
    message.content = pruneRawPromptFromTop(
      modelName,
      contextLength,
      renderChatMessage(message),
      tokensForCompletion,
    );
    totalTokens = contextLength;
  }

  return chatHistory;
}

function messageIsEmpty(message: ChatMessage): boolean {
  if (typeof message.content === "string") {
    return message.content.trim() === "";
  }
  if (Array.isArray(message.content)) {
    return message.content.every(
      (item) => item.type === "text" && item.text?.trim() === "",
    );
  }
  return false;
}

function addSpaceToAnyEmptyMessages(messages: ChatMessage[]): ChatMessage[] {
  return messages.map((message) => {
    if (messageIsEmpty(message)) {
      message.content = " ";
    }
    return message;
  });
}

function chatMessageIsEmpty(message: ChatMessage): boolean {
  switch (message.role) {
    case "system":
    case "user":
      return (
        typeof message.content === "string" && message.content.trim() === ""
      );
    case "assistant":
      return (
        typeof message.content === "string" &&
        message.content.trim() === "" &&
        !message.toolCalls
      );
    case "thinking":
    case "tool":
      return false;
  }
}

function compileChatMessages(
  modelName: string,
  msgs: ChatMessage[] | undefined,
  contextLength: number,
  maxTokens: number,
  supportsImages: boolean,
  prompt: string | undefined = undefined,
  functions: any[] | undefined = undefined,
  systemMessage: string | undefined = undefined,
): ChatMessage[] {
  // Split system text so the KV-cache prefix stays byte-stable:
  // systemPrompt + .knoxrules + codebaseCard + rustPolicy at index 0.
  // Volatile injects (turn context, plan, serial, holds) sit at the tail.
  const promptParts: string[] = [];
  const cardParts: string[] = [];
  const volatileParts: string[] = [];
  if (msgs) {
    for (const msg of msgs) {
      if (msg.role === "system" && !chatMessageIsEmpty(msg)) {
        const part = renderChatMessage(msg).trim();
        if (!part) {
          continue;
        }
        if (isVolatileSystemInject(part)) {
          volatileParts.push(part);
        } else if (isStablePromptPrefixInject(part)) {
          cardParts.push(part);
        } else {
          promptParts.push(part);
        }
      }
    }
  }

  let msgsCopy = msgs
    ? msgs
      .map((msg) => ({ ...msg }))
      .filter((msg) => !chatMessageIsEmpty(msg) && msg.role !== "system")
    : [];

  msgsCopy = addSpaceToAnyEmptyMessages(msgsCopy);

  if (prompt) {
    const promptMsg: ChatMessage = {
      role: "user",
      content: prompt,
    };
    msgsCopy.push(promptMsg);
  }

  const rules = systemMessage?.trim() ?? "";
  const stableContent = [...promptParts, rules, ...cardParts]
    .filter((part) => part.length > 0)
    .join("\n\n");
  if (stableContent) {
    msgsCopy.unshift({
      role: "system",
      content: stableContent,
    });
  }

  if (volatileParts.length > 0) {
    const volatileMsg: ChatMessage = {
      role: "system",
      content: volatileParts.join("\n\n"),
    };
    if (msgsCopy.length === 0) {
      msgsCopy.push(volatileMsg);
    } else {
      msgsCopy.splice(-1, 0, volatileMsg);
    }
  }

  const functionTokens = countFunctionTokens(functions, modelName);

  if (maxTokens + functionTokens + TOKEN_BUFFER_FOR_SAFETY >= contextLength) {
    throw new Error(
      `maxTokens (${maxTokens}) is too close to contextLength (${contextLength}), which doesn't leave room for response. Try increasing the contextLength parameter of the model in your config.json.`,
    );
  }

  // If images not supported, convert MessagePart[] to string
  if (!supportsImages) {
    for (const msg of msgsCopy) {
      if ("content" in msg && Array.isArray(msg.content)) {
        const content = renderChatMessage(msg);
        msg.content = content;
      }
    }
  }

  // One compaction owner per turn: the agent loop (or llmStreamChat LLM
  // pre-pass) already ran at COMPACT_TRIGGER_RATIO. Skip the heuristic
  // pass so it cannot strip what the summarizer kept. Last-resort prune
  // below still enforces the hard context window.
  if (!getTurnScope().compactionRan) {
    const compactionResult = compactMessages(
      msgsCopy,
      modelName,
      contextLength,
      maxTokens,
      functionTokens,
      TOKEN_BUFFER_FOR_SAFETY,
    );
    getTurnScope().lastCompactionResult = compactionResult;
    if (compactionResult.tokensSaved > 0) {
      console.log(
        `[Compaction] Reduced context budget ~${compactionResult.tokensSaved} units ` +
        `(dedup: ${compactionResult.deduplicated}, summarized: ${compactionResult.summarized}, ` +
        `${compactionResult.originalMessageCount} → ${compactionResult.compactedMessageCount} messages)`,
      );
      msgsCopy = compactionResult.messages;
    }
  }

  const history = pruneChatHistory(
    modelName,
    msgsCopy,
    contextLength,
    functionTokens + maxTokens + TOKEN_BUFFER_FOR_SAFETY,
  );

  const flattenedHistory = healToolCallMessages(flattenMessages(history));

  return flattenedHistory;
}

export {
  compileChatMessages,
  countChatMessageTokens,
  countTokens,
  pruneChatHistoryUnprotected,
  pruneLinesFromBottom,
  pruneLinesFromTop,
  pruneRawPromptFromTop,
  pruneStringFromBottom,
  pruneStringFromTop,
};

