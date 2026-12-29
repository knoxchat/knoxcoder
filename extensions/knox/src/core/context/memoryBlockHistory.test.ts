import { beforeEach, describe, expect, it } from "vitest";

import type { ChatMessage } from "..";
import { applyCacheBreakpoints } from "../llm/promptCache";
import { formatMemoryUserMessage, isMemoryUserMessage } from "./memory/brain/injectFormat";
import {
  MEMORY_BLOCKS_KEPT_MAX,
  forgetMemoryBlocks,
  resetMemoryBlockHistoryForTests,
  stabilizeMemoryBlocks,
} from "./memoryBlockHistory";
import { applyTurnInjectToMessages, classifyInjectedContext } from "./turnBudget";

const sys: ChatMessage = { role: "system", content: "You are Knox." };
const user = (text: string): ChatMessage => ({ role: "user", content: text });
const asst = (text: string): ChatMessage => ({ role: "assistant", content: text });
const mem = (note: string) => `<memory-context>\n=== Relevant Knowledge from Memory ===\n[mem:semantic:1] [fact] ${note}\n</memory-context>`;

/** What the host builds for one request: history, this turn's inject, then the stable layout. */
function request(session: string, history: ChatMessage[], inject?: string): ChatMessage[] {
  const packed = applyTurnInjectToMessages([sys, ...history], classifyInjectedContext(inject ?? ""));
  return stabilizeMemoryBlocks(session, packed);
}

describe("cache-stable memory layout (FIX-10)", () => {
  beforeEach(() => resetMemoryBlockHistoryForTests());

  it("the next turn's request starts with exactly what the last turn sent", () => {
    const turn1 = request("s", [user("how do we deploy")], mem("deploys go through helm"));
    expect(turn1.map((m) => m.role)).toEqual(["system", "user", "user"]);
    expect(isMemoryUserMessage(String(turn1[1].content))).toBe(true);

    // Same turn, after a tool round: nothing before the new traffic moved.
    const turn1b = request("s", [user("how do we deploy"), asst("checking")], mem("deploys go through helm"));
    expect(turn1b.slice(0, turn1.length)).toEqual(turn1);

    // Next turn: the history the GUI sends has no memory block in it.
    const turn2 = request(
      "s",
      [user("how do we deploy"), asst("checking"), asst("with helm"), user("and rollback?")],
      mem("rollback is helm rollback"),
    );
    expect(turn2.slice(0, turn1b.length)).toEqual(turn1b);
    const blocks = turn2.filter((m) => isMemoryUserMessage(String(m.content)));
    expect(blocks).toHaveLength(2);
    expect(String(blocks[0].content)).toContain("deploys go through helm");
    expect(String(blocks[1].content)).toContain("rollback is helm rollback");
    // This turn's block is the one right before the last user message.
    expect(turn2[turn2.length - 2]).toBe(blocks[1]);
    expect(turn2[turn2.length - 1]).toEqual(user("and rollback?"));
  });

  it("a turn without recalled notes keeps the earlier blocks and adds none", () => {
    request("s", [user("how do we deploy")], mem("deploys go through helm"));
    const turn2 = request("s", [user("how do we deploy"), asst("with helm"), user("thanks")]);
    const blocks = turn2.filter((m) => isMemoryUserMessage(String(m.content)));
    expect(blocks).toHaveLength(1);
    expect(turn2.indexOf(blocks[0])).toBe(1);
  });

  it("packing a stabilized request again leaves earlier blocks where they are", () => {
    request("s", [user("how do we deploy")], mem("deploys go through helm"));
    const turn2 = request(
      "s",
      [user("how do we deploy"), asst("with helm"), user("and rollback?")],
      mem("rollback is helm rollback"),
    );
    // chatTurn and streamChat pack once more for hooks and skills.
    expect(applyTurnInjectToMessages(turn2)).toEqual(turn2);
  });

  it("conversations do not share blocks, and the same question twice has two anchors", () => {
    request("a", [user("status?")], mem("note for a"));
    const other = request("b", [user("status?")]);
    expect(other.some((m) => isMemoryUserMessage(String(m.content)))).toBe(false);

    const again = request("a", [user("status?"), asst("fine"), user("status?")], mem("second note"));
    const blocks = again.filter((m) => isMemoryUserMessage(String(m.content)));
    expect(blocks.map((b) => String(b.content).includes("second note"))).toEqual([false, true]);

    forgetMemoryBlocks("a");
    expect(request("a", [user("status?")]).some((m) => isMemoryUserMessage(String(m.content)))).toBe(false);
  });

  it("drops the older half at once when a conversation passes the limit", () => {
    const history: ChatMessage[] = [];
    let last: ChatMessage[] = [];
    for (let i = 0; i <= MEMORY_BLOCKS_KEPT_MAX; i++) {
      history.push(user(`question ${i}`));
      last = request("long", [...history], mem(`note ${i}`));
      history.push(asst(`answer ${i}`));
    }
    const kept = last.filter((m) => isMemoryUserMessage(String(m.content)));
    expect(kept.length).toBeLessThanOrEqual(MEMORY_BLOCKS_KEPT_MAX);
    expect(kept.length).toBeGreaterThanOrEqual(8);
    expect(String(kept[kept.length - 1].content)).toContain(`note ${MEMORY_BLOCKS_KEPT_MAX}`);
    expect(kept.some((m) => String(m.content).includes("note 0\n") || String(m.content).endsWith("note 0"))).toBe(false);
  });

  it("cache breakpoints sit on what the user typed, not on a memory block", () => {
    const messages = [
      sys,
      { role: "user", content: formatMemoryUserMessage("[mem:semantic:1] old") },
      user("first"),
      asst("ok"),
      { role: "user", content: formatMemoryUserMessage("[mem:semantic:2] new") },
      user("second"),
    ];
    const marked = applyCacheBreakpoints(messages as never) as Array<{ content: unknown }>;
    const hasBreakpoint = (m: { content: unknown }) =>
      Array.isArray(m.content) && m.content.some((p) => p && typeof p === "object" && "cache_control" in p);
    expect(marked.map(hasBreakpoint)).toEqual([true, false, true, false, false, true]);
  });
});
