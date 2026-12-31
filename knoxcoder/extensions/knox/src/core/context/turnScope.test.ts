import { afterEach, describe, expect, it } from "vitest";

import {
  getTurnScope,
  resetTurnScopeFallbackForTests,
  runWithTurnScopeAsync,
} from "./turnScope";

describe("turnScope", () => {
  afterEach(() => {
    resetTurnScopeFallbackForTests();
  });

  it("isolates injects across overlapping async turns", async () => {
    const seen: string[] = [];
    await Promise.all([
      runWithTurnScopeAsync(async () => {
        getTurnScope().codebaseCard = "A";
        await new Promise((resolve) => setTimeout(resolve, 15));
        seen.push(getTurnScope().codebaseCard);
      }),
      runWithTurnScopeAsync(async () => {
        getTurnScope().codebaseCard = "B";
        await new Promise((resolve) => setTimeout(resolve, 5));
        seen.push(getTurnScope().codebaseCard);
      }),
    ]);
    expect(seen.sort()).toEqual(["A", "B"]);
  });

  it("nested scopes copy injects then isolate writes", async () => {
    await runWithTurnScopeAsync(async () => {
      getTurnScope().codebaseCard = "parent";
      getTurnScope().compactionRan = true;
      await runWithTurnScopeAsync(async () => {
        expect(getTurnScope().codebaseCard).toBe("parent");
        expect(getTurnScope().compactionRan).toBe(true);
        getTurnScope().codebaseCard = "child";
        getTurnScope().compactionRan = false;
      });
      expect(getTurnScope().codebaseCard).toBe("parent");
      expect(getTurnScope().compactionRan).toBe(true);
    });
  });
});
