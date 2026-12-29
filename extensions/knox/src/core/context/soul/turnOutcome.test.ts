import { describe, expect, it } from "vitest";

import { soulTurnOutcome } from "./turnOutcome";
import type { SoulEvent } from "./types";

function event(over: Partial<SoulEvent> & { episodicId: number }): SoulEvent & { episodicId: number } {
  return { sessionId: "s", kind: "tool_success", files: [], ok: true, summary: "", ...over };
}

describe("soulTurnOutcome (FIX-40)", () => {
  it("is unknown without a build or test verdict", () => {
    expect(soulTurnOutcome([])).toEqual({});
    expect(
      soulTurnOutcome([
        event({ episodicId: 1 }),
        event({ episodicId: 2, kind: "tool_error", ok: false }),
        event({ episodicId: 3, oracle: { kind: "lsp", passed: true } }),
      ]),
    ).toEqual({});
  });

  it("the last build or test verdict decides", () => {
    const failThenPass = [
      event({ episodicId: 1, oracle: { kind: "test", passed: false, command: "pnpm test" } }),
      event({ episodicId: 2 }),
      event({ episodicId: 3, oracle: { kind: "test", passed: true, command: "pnpm test" } }),
    ];
    expect(soulTurnOutcome(failThenPass).turnSucceeded).toBe(true);
    expect(soulTurnOutcome([...failThenPass, event({ episodicId: 4, kind: "build:fail", ok: false })]).turnSucceeded).toBe(false);
  });

  it("ignores earlier turns and reports a correction", () => {
    const events = [
      event({ episodicId: 5, oracle: { kind: "build", passed: false } }),
      event({ episodicId: 9, kind: "user_correction" }),
    ];
    expect(soulTurnOutcome(events, 5)).toEqual({ userCorrected: true });
    expect(soulTurnOutcome(events, 4)).toEqual({ turnSucceeded: false, userCorrected: true });
  });
});
