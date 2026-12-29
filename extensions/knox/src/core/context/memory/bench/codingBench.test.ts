/**
 * Coding-shaped memory benchmark (docs/mem-impl.md, FIX-43).
 *
 * Floors are absolute. They start at what the code measured when the set was
 * written and are raised as retrieval is repaired; the comment beside each
 * floor says when it was last measured.
 */
import fs from "fs";

import { describe, expect, it } from "vitest";

import { CODING_MEMORIES, CODING_QUERIES } from "./fixturesCoding";
import { runMemoryBench } from "./runMemoryBench";

describe("memory benchmark, coding-shaped (FIX-43)", () => {
  it("answers identifier, path, error and fix questions without noise", async () => {
    const report = await runMemoryBench({ memories: CODING_MEMORIES, queries: CODING_QUERIES });
    const { perQuery, ...summary } = report;
    console.log("[memory-bench:coding]", JSON.stringify(summary));
    if (process.env.KNOX_CODING_BENCH_OUT) {
      fs.writeFileSync(process.env.KNOX_CODING_BENCH_OUT, JSON.stringify(report, null, 2) + "\n");
    }

    expect(report.recallAtK).toBeGreaterThanOrEqual(CODING_FLOORS.recall);
    expect(report.precision).toBeGreaterThanOrEqual(CODING_FLOORS.precision);
    expect(report.falseInjectRate).toBeLessThanOrEqual(CODING_FLOORS.falseInject);
    expect(report.tokensMax).toBeLessThanOrEqual(report.tokenCap + 64);
  }, 60_000);
});

/**
 * Measured 2026-12-29:
 *   before the retrieval repairs   recall 1.0, precision 0.207, false inject 0.833 (5 of 6)
 *   with FIX-23 … FIX-29           recall 1.0, precision 0.818, false inject 0.333 (2 of 6)
 * The two false injects left are a stemming coincidence each ("sort" in
 * "sorted set", "time" in "3 times").
 */
export const CODING_FLOORS = { recall: 0.95, precision: 0.75, falseInject: 0.34 };
