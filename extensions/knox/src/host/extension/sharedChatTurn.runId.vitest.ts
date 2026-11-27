import { describe, expect, it } from "vitest";

import { hydrateChatTurnEvent } from "./sharedChatTurn";

describe("hydrateChatTurnEvent", () => {
  it("strips leaked budget tags from assistant content", () => {
    const event = hydrateChatTurnEvent({
      type: "assistant",
      assistant: {
        role: "assistant",
        content:
          "Let me look at the harness.\n<budget:token_budget>200000</budget:token_budget>",
      },
      toolCalls: [],
    });
    expect(event.type).toBe("assistant");
    if (event.type !== "assistant") {
      return;
    }
    expect(String(event.assistant.content)).toContain("Let me look at the harness.");
    expect(String(event.assistant.content)).not.toMatch(/budget:token_budget/);
  });

  it("leaves non-assistant events unchanged", () => {
    const event = { type: "done" as const, stoppedReason: "completed" as const, steps: 0, summary: "ok" };
    expect(hydrateChatTurnEvent(event)).toBe(event);
  });
});
