import { afterEach, describe, expect, it } from "vitest";

import { ChatMessage } from "../index.js";
import {
  getTurnScope,
  resetTurnScopeFallbackForTests,
} from "../context/turnScope.js";
import {
  compileChatMessages,
  flattenMessages,
  getLastCompactionResult,
} from "./countTokens.js";

describe("compileChatMessages memory inject", () => {
  afterEach(() => {
    resetTurnScopeFallbackForTests();
  });

  it("preserves mid-list system memory context in the compiled system message", () => {
    const msgs: ChatMessage[] = [
      { role: "system", content: "Default rules" },
      {
        role: "system",
        content:
          "## Relevant Memory Context\n<memory-context>\npinned fact about auth\n</memory-context>",
      },
      { role: "user", content: "How does auth work?" },
    ];

    const compiled = compileChatMessages(
      "gpt-4o",
      msgs,
      128_000,
      2048,
      false,
    );

    expect(compiled[0]?.role).toBe("system");
    const systemText =
      typeof compiled[0].content === "string"
        ? compiled[0].content
        : JSON.stringify(compiled[0].content);
    expect(systemText).toContain("Default rules");
    expect(systemText).toContain("Relevant Memory Context");
    expect(systemText).toContain("pinned fact about auth");
    expect(compiled.some((m) => m.role === "user")).toBe(true);
  });

  it("pairs assistant tool_calls with synthetic tool results before the API", () => {
    const msgs: ChatMessage[] = [
      { role: "system", content: "rules" },
      { role: "user", content: "go" },
      {
        role: "assistant",
        content: "calling",
        toolCalls: [
          {
            id: "c1",
            type: "function",
            function: { name: "builtin_glob", arguments: "{}" },
          },
          {
            id: "c2",
            type: "function",
            function: { name: "builtin_read_file", arguments: "{}" },
          },
        ],
      },
      { role: "tool", toolCallId: "c1", content: "Cargo.toml" },
    ];
    const compiled = compileChatMessages("gpt-4o", msgs, 128_000, 2048, false);
    const assistant = compiled.find((m) => m.role === "assistant");
    const ids =
      assistant && assistant.role === "assistant"
        ? (assistant.toolCalls ?? []).map((c) => c.id)
        : [];
    const toolIds = compiled
      .filter((m) => m.role === "tool")
      .map((m) => (m.role === "tool" ? m.toolCallId : ""));
    expect(ids.sort()).toEqual(["c1", "c2"]);
    expect(toolIds.sort()).toEqual(["c1", "c2"]);
  });

  it("does not merge consecutive tool results (that would drop tool_call_ids)", () => {
    const flat = flattenMessages([
      {
        role: "assistant",
        content: "",
        toolCalls: [
          { id: "c1", type: "function", function: { name: "a", arguments: "{}" } },
          { id: "c2", type: "function", function: { name: "b", arguments: "{}" } },
        ],
      },
      { role: "tool", toolCallId: "c1", content: "one" },
      { role: "tool", toolCallId: "c2", content: "two" },
    ]);
    expect(flat.map((m) => m.role)).toEqual(["assistant", "tool", "tool"]);
    expect(flat.filter((m) => m.role === "tool").map((m) => (m.role === "tool" ? m.toolCallId : ""))).toEqual([
      "c1",
      "c2",
    ]);
  });

  it("merges consecutive user messages with parts content without [object Object]", () => {
    const flat = flattenMessages([
      { role: "user", content: [{ type: "text", text: "memory" }] },
      { role: "user", content: [{ type: "text", text: "real question" }] },
      { role: "user", content: "plain" },
    ]);
    expect(flat).toHaveLength(1);
    expect(JSON.stringify(flat[0].content)).not.toContain("[object Object]");
    const text = (flat[0].content as { type: string; text: string }[])
      .map((p) => p.text)
      .join("");
    expect(text).toContain("real question");
    expect(text).toContain("plain");
  });

  it("merges multiple system messages rather than keeping only the first", () => {
    const msgs: ChatMessage[] = [
      { role: "system", content: "A" },
      { role: "user", content: "hi" },
      { role: "assistant", content: "hello" },
      { role: "system", content: "B-memory" },
      { role: "user", content: "again" },
    ];

    const compiled = compileChatMessages(
      "gpt-4o",
      msgs,
      128_000,
      2048,
      false,
    );

    const systemText =
      typeof compiled[0].content === "string"
        ? compiled[0].content
        : JSON.stringify(compiled[0].content);
    expect(systemText).toContain("A");
    expect(systemText).toContain("B-memory");
  });

  it("keeps gcc errors and verifyCommand after compile-time compaction", () => {
    const cc = Array.from(
      { length: 40 },
      (_, i) => `  CC      kernel/foo${i}.o`,
    ).join("\n");
    const msgs: ChatMessage[] = [
      { role: "system", content: "Default rules\nverifyCommand: make" },
      { role: "user", content: "fix the build" },
      { role: "assistant", content: "running make" },
      {
        role: "tool",
        toolCallId: "b1",
        content: `${cc}\nmm/filemap.c:42:5: error: implicit declaration of function 'copy_to_user'`,
      },
    ];
    for (let i = 0; i < 14; i++) {
      msgs.push({ role: "user", content: `filler ${i} `.repeat(40) });
      msgs.push({ role: "assistant", content: `ack ${i} `.repeat(40) });
    }
    msgs.push({ role: "user", content: "what failed?" });

    const compiled = compileChatMessages("gpt-4o", msgs, 4_000, 500, false);
    const joined = compiled
      .map((m) => (typeof m.content === "string" ? m.content : ""))
      .join("\n");
    expect(joined).toContain("mm/filemap.c");
    expect(joined).toMatch(/copy_to_user/);
    expect(joined).toMatch(/verifyCommand:\s*make/);
  });

  it("keeps volatile injects off the KV-cache prefix", () => {
    const msgs: ChatMessage[] = [
      { role: "system", content: "Default rules" },
      { role: "system", content: "## Codebase Card\nBuild: make" },
      { role: "system", content: "## Turn Context\nActive: foo.ts:1" },
      { role: "system", content: "## Task Execution Plan\n1. do it" },
      { role: "user", content: "hello" },
      { role: "assistant", content: "hi" },
      { role: "user", content: "again" },
    ];
    const compiled = compileChatMessages("gpt-4o", msgs, 128_000, 2048, false);
    expect(compiled[0]?.role).toBe("system");
    const prefix =
      typeof compiled[0].content === "string"
        ? compiled[0].content
        : JSON.stringify(compiled[0].content);
    expect(prefix).toContain("Default rules");
    expect(prefix).toContain("Codebase Card");
    expect(prefix).not.toContain("Turn Context");
    expect(prefix).not.toContain("Task Execution Plan");
    const joined = compiled
      .map((m) => (typeof m.content === "string" ? m.content : ""))
      .join("\n");
    expect(joined).toContain("Turn Context");
    expect(joined).toContain("Task Execution Plan");
    const last = compiled[compiled.length - 1];
    expect(last?.role).toBe("user");
  });

  it("does not rerun heuristic compact after the loop already compacted", () => {
    const marker = {
      tokensSaved: 42,
      summarized: true,
      originalMessageCount: 9,
      compactedMessageCount: 4,
    };
    getTurnScope().compactionRan = true;
    getTurnScope().lastCompactionResult = marker;
    compileChatMessages(
      "gpt-4o",
      [
        { role: "system", content: "rules" },
        { role: "user", content: "hello" },
      ],
      128_000,
      2048,
      false,
    );
    expect(getLastCompactionResult()).toBe(marker);
  });
});
