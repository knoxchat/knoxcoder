/**
 * K-035: runs the memory benchmark and compares it with the checked-in baseline.
 *
 *   npx vitest run context/memory/bench           compare with baseline.json
 *   npm run bench:memory                           rewrite baseline.json
 *
 * Quality numbers (recall, precision, false-inject rate, tokens) are
 * deterministic and gated with a small tolerance. Latency depends on the
 * machine, so it only has a loose absolute ceiling here.
 */
import fs from "fs";
import path from "path";

import { describe, expect, it } from "vitest";

import { REAL_WORLD_MEMORIES, REAL_WORLD_QUERIES } from "./fixturesRealWorld";
import { runMemoryBench, type BenchReport } from "./runMemoryBench";

const baselinePath = path.join(__dirname, "baseline.json");
const writeMode = process.env.KNOX_BENCH_WRITE === "1";

/** A turn that takes longer than this is a regression on any dev machine or CI runner. */
const LATENCY_CEILING_MS = 2_000;

describe("memory benchmark (K-035)", () => {
  it("meets the baseline and the injection cap", async () => {
    const report = await runMemoryBench();
    const { perQuery, ...summary } = report;
    console.log("[memory-bench]", JSON.stringify(summary));

    // Hard cap: no turn injects more than the cap (4 chars/token estimate).
    expect(report.tokensMax).toBeLessThanOrEqual(report.tokenCap + 64);
    expect(report.latencyMaxMs).toBeLessThan(LATENCY_CEILING_MS);

    // MC-46: `npm run mc:gate` reads this fresh summary and compares it with the baseline itself.
    if (process.env.KNOX_BENCH_OUT) {
      fs.writeFileSync(process.env.KNOX_BENCH_OUT, JSON.stringify(summary, null, 2) + "\n");
    }

    if (writeMode) {
      fs.writeFileSync(baselinePath, JSON.stringify({ ...summary, perQuery }, null, 2) + "\n");
      return;
    }

    const baseline = JSON.parse(fs.readFileSync(baselinePath, "utf8")) as BenchReport;
    // FIX-42: the numbers are deterministic, so the tolerances are small. A
    // lower recall or precision, or any false inject, is a regression.
    expect(report.recallAtK).toBeGreaterThanOrEqual(baseline.recallAtK - 0.01);
    expect(report.precision).toBeGreaterThanOrEqual(baseline.precision - 0.05);
    expect(report.falseInjectRate).toBeLessThanOrEqual(baseline.falseInjectRate + 0.05);
    expect(report.tokensMean).toBeLessThanOrEqual(Math.ceil(baseline.tokensMean * 1.25) + 20);
    // Absolute floors, measured 2026-12-29 with the coverage floor (FIX-24):
    // recall 0.867, precision 0.867, false inject 0. Before it: 1.0 / 0.278 /
    // 0.333, where "recall 1.0" was every memory sharing any word. The two
    // gold memories now missed (q-multi: db-postgres, api-rest) share one
    // word with a three-part request.
    expect(report.recallAtK).toBeGreaterThanOrEqual(0.85);
    expect(report.precision).toBeGreaterThanOrEqual(0.8);
    expect(report.falseInjectRate).toBe(0);
    // MEM-42: fixture bench stays a smoke test. Tree is not ingested, so ε_B
    // is n/a — flat FTS and the theorem is not claimed from this run.
    expect(report.sigma).toBe(1);
    expect(report.epsilon_b).toBeNull();
    expect(report.epsilon_b_note).toBe("n/a — flat FTS");
    expect(report.epsilon_s).toBeGreaterThanOrEqual(0);
    expect(report.epsilon_omega ?? 0).toBe(0);
    expect(report.theorem_held).toBe(false);
  }, 60_000);

  it("reads the hard cap from the environment with a floor", async () => {
    const { getMemoryInjectHardCap, MEMORY_INJECT_HARD_CAP_TOKENS } = await import(
      "../brain/memoryConfigAccess.js"
    );
    expect(getMemoryInjectHardCap()).toBe(MEMORY_INJECT_HARD_CAP_TOKENS);
    process.env.KNOX_MEMORY_INJECT_CAP = "1200";
    expect(getMemoryInjectHardCap()).toBe(1200);
    process.env.KNOX_MEMORY_INJECT_CAP = "10";
    expect(getMemoryInjectHardCap()).toBe(MEMORY_INJECT_HARD_CAP_TOKENS);
    delete process.env.KNOX_MEMORY_INJECT_CAP;
  });

  /**
   * P1-7 stable thresholds on the messy, real-world style set (`fixturesRealWorld.ts`).
   * Absolute floors, not baseline-relative, so they hold across platforms. Measured on
   * 2026-10-07: recall 0.75, precision 0.545, false-inject 0. Floors sit a little below.
   *
   * T6/T12 synonym expansion covers invoice/tax → money/cents, icon-only → a11y,
   * and settings-card → design-system. Chinese queries use overlapping FTS bigrams.
   * Embeddings stay out of scope.
   */
  it("meets the real-world thresholds", async () => {
    const report = await runMemoryBench({
      memories: REAL_WORLD_MEMORIES,
      queries: REAL_WORLD_QUERIES,
    });
    const { perQuery, ...summary } = report;
    console.log("[memory-bench:real-world]", JSON.stringify(summary));

    // Measured 2026-12-29 with the coverage floor (FIX-24) and the synonym
    // table reduced to real synonyms (FIX-26): recall 0.75, precision 0.6,
    // false inject 0 (before both: 1.0 / 0.32 / 0).
    expect(report.recallAtK).toBeGreaterThanOrEqual(0.74);
    expect(report.precision).toBeGreaterThanOrEqual(0.55);
    // Unrelated chatter ("thanks", a regex question) must not pull memories in.
    expect(report.falseInjectRate).toBe(0);
    expect(report.tokensMax).toBeLessThanOrEqual(report.tokenCap + 64);
    expect(report.latencyMaxMs).toBeLessThan(LATENCY_CEILING_MS);

    // Keep the easy, clearly-worded cases from regressing even if the mean holds.
    // Not in this list since FIX-24, as honest misses: rw-q-install ("add
    // lodash-es to the billing package" shares only "add" with the yarn note),
    // rw-q-ui (shares no word with the design-system note) and rw-q-date
    // (shares "time" only). They were "found" when any shared word injected a
    // memory. Bridging such gaps is expansion terms and learned associations
    // (docs/mem-impl.md, NEW-12). The same goes for rw-q-money ("invoice
    // total with tax" for the integer-cents note), which a hand-written
    // "invoice ≈ cents" synonym used to answer (FIX-26).
    const injected = (id: string) => perQuery.find((q) => q.id === id)?.injected ?? [];
    for (const [id, key] of [
      ["rw-q-boot", "rw-env-local"],
      ["rw-q-flaky", "rw-flaky-e2e"],
      ["rw-q-auth", "rw-auth-new"],
      ["rw-q-friday", "rw-deploy-friday"],
      ["rw-q-sql", "rw-orm"],
      ["rw-q-log", "rw-pii"],
      ["rw-q-license", "rw-license"],
      ["rw-q-zh-migrate", "rw-zh-db"],
      ["rw-q-button", "rw-a11y"],
    ] as const) {
      expect(injected(id), id).toContain(key);
    }
  }, 60_000);
});
