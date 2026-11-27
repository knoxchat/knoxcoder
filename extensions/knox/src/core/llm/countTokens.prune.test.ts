import { describe, expect, it } from "vitest";

import type { ChatMessage } from "../index.js";
import { pruneChatHistoryUnprotected } from "./countTokens.js";

function user(content: ChatMessage["content"]): ChatMessage {
  return { role: "user", content };
}

function assistant(
  content: string,
  toolCalls?: Array<{
    id: string;
    type: "function";
    function: { name: string; arguments: string };
  }>,
): ChatMessage {
  return toolCalls
    ? { role: "assistant", content, toolCalls }
    : { role: "assistant", content };
}

function pad(tag: string, chars: number): string {
  const prefix = `${tag}:`;
  return prefix + "x".repeat(Math.max(0, chars - prefix.length));
}

describe("pruneChatHistoryUnprotected", () => {
  it("does not shrink oversized messages when already under budget", () => {
    const body = pad("keep", 2_000);
    const history: ChatMessage[] = [user(body)];
    const out = pruneChatHistoryUnprotected("gpt-4o", history, 10_000, 0);
    expect(out).toHaveLength(1);
    expect(out[0].content).toBe(body);
  });

  it("sorts stage 0 by token count, not MessagePart[] length", () => {
    const huge = pad("huge", 8_000);
    const tinyParts: ChatMessage["content"] = Array.from(
      { length: 40 },
      (_, i) => ({ type: "text" as const, text: `p${i}` }),
    );
    const history: ChatMessage[] = [
      user(tinyParts),
      user(huge),
      user("tail"),
    ];
    const out = pruneChatHistoryUnprotected("gpt-4o", history, 1_200, 0);
    const hugeAfter = typeof out[1].content === "string" ? out[1].content : "";
    expect(hugeAfter.length).toBeLessThan(huge.length);
    expect(hugeAfter.endsWith("x".repeat(20))).toBe(true);
    expect(out[0].content).toEqual(tinyParts);
  });

  it("summarizes successive early messages in stage 1, not only history[0]", () => {
    const history: ChatMessage[] = Array.from({ length: 8 }, (_, i) =>
      user(pad(`m${i}`, 400)),
    );
    const originals = history.map((message) =>
      typeof message.content === "string" ? message.content : "",
    );
    const out = pruneChatHistoryUnprotected("gpt-4o", history, 700, 0);
    expect(out).toHaveLength(8);
    expect(String(out[0].content)).toBe(`${originals[0].substring(0, 100)}...`);
    expect(String(out[1].content)).toBe(`${originals[1].substring(0, 100)}...`);
    expect(out[7].content).toBe(originals[7]);
  });

  it("does not summarize tool-call pairs in stage 1", () => {
    const toolBody = pad("tool", 400);
    const history: ChatMessage[] = [
      assistant("calling", [
        {
          id: "c1",
          type: "function",
          function: { name: "builtin_read_file", arguments: "{}" },
        },
      ]),
      { role: "tool", toolCallId: "c1", content: toolBody },
      ...Array.from({ length: 8 }, (_, i) => user(pad(`u${i}`, 400))),
    ];
    const out = pruneChatHistoryUnprotected("gpt-4o", history, 900, 0);
    const tool = out.find((message) => message.role === "tool");
    const withCalls = out.find(
      (message) => message.role === "assistant" && message.toolCalls,
    );
    expect(tool?.content).toBe(toolBody);
    expect(withCalls?.content).toBe("calling");
    expect(
      withCalls && "toolCalls" in withCalls && withCalls.toolCalls?.[0]?.id,
    ).toBe("c1");
  });

  it("does not summarize tool-call pairs in stage 3", () => {
    const toolBody = pad("tool", 1_200);
    const history: ChatMessage[] = [
      user(pad("u0", 1_200)),
      assistant("calling", [
        {
          id: "c1",
          type: "function",
          function: { name: "builtin_read_file", arguments: "{}" },
        },
      ]),
      { role: "tool", toolCallId: "c1", content: toolBody },
      assistant(pad("a1", 1_200)),
      user(pad("u1", 1_200)),
    ];
    const out = pruneChatHistoryUnprotected("gpt-4o", history, 1_000, 0);
    const tool = out.find((message) => message.role === "tool");
    const withCalls = out.find(
      (message) => message.role === "assistant" && message.toolCalls,
    );
    expect(tool?.content).toBe(toolBody);
    expect(withCalls?.content).toBe("calling");
    expect(withCalls && "toolCalls" in withCalls && withCalls.toolCalls?.[0]?.id).toBe(
      "c1",
    );
  });
});
