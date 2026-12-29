/**
 * Checked contradictions (docs/mem-impl.md, NEW-06).
 */
import fs from "fs";
import os from "os";
import path from "path";

import { afterAll, beforeAll, beforeEach, describe, expect, it } from "vitest";

import { CHECKS_PER_RUN, parseOpinion } from "./contradictionCheck.js";
import { contentHash } from "./reconcile.js";

const testDir = path.join(os.tmpdir(), `brain-contradiction-${Date.now()}`);

let BrainManager: typeof import("./BrainManager.js").BrainManager;
let BrainStore: typeof import("./BrainStore.js").BrainStore;
let SleepConsolidation: typeof import("./SleepConsolidation.js").SleepConsolidation;
let check: typeof import("./contradictionCheck.js");

/** Planted directly: the write path would already have reconciled such a pair. */
async function plant(title: string, content: string): Promise<number> {
  const db = await BrainStore.get();
  const res = await db.run(
    `INSERT INTO brain_semantic (category, title, content, source_session_id, keywords, importance_score, valid_from, tier, src, recorded_at, content_hash, scope_key)
     VALUES ('decision', ?, ?, 'cc', '', 0.5, datetime('now'), 'hot', 'user', datetime('now'), ?, (SELECT project_id FROM brain_sessions WHERE id = 'cc'))`,
    [title, content, contentHash("decision", content)],
  );
  return res.lastID!;
}

async function valid(id: number): Promise<boolean> {
  const db = await BrainStore.get();
  const row = (await db.get("SELECT valid_to FROM brain_semantic WHERE id = ?", [id])) as { valid_to: string | null };
  return row.valid_to === null;
}

beforeAll(async () => {
  fs.mkdirSync(path.join(testDir, "memory"), { recursive: true });
  process.env.KNOX_GLOBAL_DIR = testDir;
  ({ BrainManager } = await import("./BrainManager.js"));
  ({ BrainStore } = await import("./BrainStore.js"));
  ({ SleepConsolidation } = await import("./SleepConsolidation.js"));
  check = await import("./contradictionCheck.js");
  await BrainStore.get();
  await BrainStore.saveConfig("auto_extract_enabled", "false");
  await BrainStore.saveConfig("enable_knowledge_extraction", "false");
  await BrainManager.trackSession("cc", "contradictions", testDir);
});

beforeEach(async () => {
  const db = await BrainStore.get();
  await db.exec("DELETE FROM brain_conflict_reviews");
  await db.exec("DELETE FROM brain_memory_supersessions");
  await db.exec("DELETE FROM brain_semantic");
});

afterAll(async () => {
  check.setContradictionChecker(undefined);
  await (await import("./store/connection.js")).close();
  fs.rmSync(testDir, { recursive: true, force: true });
});

describe("reading the model's opinion", () => {
  it("takes verdict and confidence, and treats anything else as unsure", () => {
    expect(parseOpinion('{"verdict":"conflict","confidence":0.9}')).toEqual({ verdict: "conflict", confidence: 0.9 });
    expect(parseOpinion('Sure: {"verdict": "compatible", "confidence": 2}')).toEqual({ verdict: "compatible", confidence: 1 });
    expect(parseOpinion('{"verdict":"maybe"}')).toEqual({ verdict: "unsure", confidence: 0 });
    expect(parseOpinion("no json")).toBeNull();
  });
});

describe("a flagged pair is checked before the older fact is closed", () => {
  it("a confident conflict closes it; a confident compatible keeps both and is not asked again", async () => {
    const port = await plant("API port", "The API runs on port 8080.");
    const docs = await plant("API port", "The API docs are served on port 8080.");
    const oldDb = await plant("Primary database", "The primary database is MySQL.");
    const newDb = await plant("Primary database", "The primary database is PostgreSQL.");

    const asked: Array<[number, number]> = [];
    check.setContradictionChecker(async (older, newer) => {
      asked.push([older.id, newer.id]);
      return older.id === oldDb
        ? { verdict: "conflict", confidence: 0.95 }
        : { verdict: "compatible", confidence: 0.9 };
    });
    await SleepConsolidation.runCycle({ trigger: "manual" } as never);
    expect(await valid(oldDb)).toBe(false);
    expect(await valid(newDb)).toBe(true);
    // Overlapping words, both true.
    expect(await valid(port)).toBe(true);
    expect(await valid(docs)).toBe(true);
    expect(asked).toContainEqual([port, docs]);

    asked.length = 0;
    await SleepConsolidation.runCycle({ trigger: "manual" } as never);
    expect(asked).not.toContainEqual([port, docs]);
  });

  it("an unsure or weak opinion closes nothing and waits for the user", async () => {
    const a = await plant("Cache lifetime", "Listings are cached for 60 seconds.");
    const b = await plant("Cache lifetime", "Listings are cached for five minutes in staging.");
    check.setContradictionChecker(async () => ({ verdict: "conflict", confidence: 0.5 }));
    await SleepConsolidation.runCycle({ trigger: "manual" } as never);
    expect(await valid(a)).toBe(true);
    expect(await valid(b)).toBe(true);

    const pending = await BrainManager.listPendingConflicts();
    expect(pending).toHaveLength(1);
    expect([pending[0].older.id, pending[0].newer.id]).toEqual([a, b]);

    // Not asked again while it waits.
    let calls = 0;
    check.setContradictionChecker(async () => {
      calls++;
      return { verdict: "conflict", confidence: 0.99 };
    });
    await SleepConsolidation.runCycle({ trigger: "manual" } as never);
    expect(calls).toBe(0);
    expect(await valid(a)).toBe(true);

    // The user decides.
    expect(await BrainManager.resolveConflict(pending[0].id, "close_older")).toBe(true);
    expect(await valid(a)).toBe(false);
    expect(await valid(b)).toBe(true);
    expect(await BrainManager.listPendingConflicts()).toHaveLength(0);
    expect(await BrainManager.resolveConflict(pending[0].id, "keep_both")).toBe(false);
  });

  it("keep both is remembered, and an erase removes the verdict", async () => {
    const a = await plant("Log format", "Logs are JSON lines.");
    const b = await plant("Log format", "Logs are JSON lines with a request id.");
    check.setContradictionChecker(async () => ({ verdict: "unsure", confidence: 0 }));
    await SleepConsolidation.runCycle({ trigger: "manual" } as never);
    const [pending] = await BrainManager.listPendingConflicts();
    expect(await BrainManager.resolveConflict(pending.id, "keep_both")).toBe(true);
    expect(await valid(a)).toBe(true);
    expect(await valid(b)).toBe(true);

    const db = await BrainStore.get();
    const { eraseMemories } = await import("./store/erasure.js");
    await eraseMemories("semantic", [a], "user forget");
    expect((await db.all("SELECT 1 FROM brain_conflict_reviews")) as unknown[]).toHaveLength(0);
  });

  it("without a model the lexical decision stands, and a run checks a bounded number of pairs", async () => {
    const a = await plant("Indent", "Indent with tabs.");
    const b = await plant("Indent", "Indent with two spaces.");
    check.setContradictionChecker(async () => null);
    await SleepConsolidation.runCycle({ trigger: "manual" } as never);
    expect(await valid(a)).toBe(false);
    expect(await valid(b)).toBe(true);

    const db = await BrainStore.get();
    await db.exec("DELETE FROM brain_memory_supersessions");
    await db.exec("DELETE FROM brain_semantic");
    for (let i = 0; i < CHECKS_PER_RUN + 6; i++) {
      await plant(`Setting number ${i} value`, `Setting ${i} is on.`);
      await plant(`Setting number ${i} value`, `Setting ${i} is off.`);
    }
    let calls = 0;
    check.setContradictionChecker(async () => {
      calls++;
      return { verdict: "compatible", confidence: 0.9 };
    });
    await SleepConsolidation.runCycle({ trigger: "manual" } as never);
    expect(calls).toBe(CHECKS_PER_RUN);
  });
});
