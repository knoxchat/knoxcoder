/**
 * The lexical route (docs/mem-impl.md, NEW-07).
 */
import fs from "fs";
import os from "os";
import path from "path";

import { afterAll, beforeAll, describe, expect, it } from "vitest";

import { keepFullCoverage } from "./reservedSlots.js";

const testDir = path.join(os.tmpdir(), `brain-lexical-route-${Date.now()}`);

let BrainManager: typeof import("./BrainManager.js").BrainManager;
let BrainStore: typeof import("./BrainStore.js").BrainStore;
let RetrievalFusion: typeof import("./RetrievalFusion.js").RetrievalFusion;

beforeAll(async () => {
  fs.mkdirSync(path.join(testDir, "memory"), { recursive: true });
  process.env.KNOX_GLOBAL_DIR = testDir;
  ({ BrainManager } = await import("./BrainManager.js"));
  ({ BrainStore } = await import("./BrainStore.js"));
  ({ RetrievalFusion } = await import("./RetrievalFusion.js"));
  await BrainStore.get();
  await BrainStore.saveConfig("auto_extract_enabled", "false");
  await BrainManager.trackSession("lr", "lexical route", testDir);
});

afterAll(async () => {
  await (await import("./store/connection.js")).close();
  fs.rmSync(testDir, { recursive: true, force: true });
});

const row = (key: string, score: number, pinned = false) => ({ key, score, pinned });

describe("keepFullCoverage", () => {
  it("adds back what the cut dropped, in score order, up to the reserve", () => {
    const ranked = [row("a", 0.9), row("b", 0.8), row("c", 0.7), row("d", 0.6), row("e", 0.5)];
    const kept = ranked.slice(0, 2);
    expect(keepFullCoverage(ranked, kept, new Set(["d"]), 10).map((r) => r.key)).toEqual(["a", "b", "d"]);
    expect(keepFullCoverage(ranked, kept, new Set(["c", "d", "e"]), 10, 2).map((r) => r.key)).toEqual(["a", "b", "c", "d"]);
    expect(keepFullCoverage(ranked, kept, new Set(), 10)).toEqual(kept);
    expect(keepFullCoverage(ranked, kept, new Set(["a"]), 10)).toEqual(kept);
  });

  it("at the limit the lowest ordinary row gives way, never a pinned one", () => {
    const ranked = [row("a", 0.9), row("b", 0.8, true), row("c", 0.7), row("d", 0.6)];
    const kept = [ranked[0], ranked[1]];
    expect(keepFullCoverage(ranked, kept, new Set(["d"]), 2).map((r) => r.key)).toEqual(["b", "d"]);
  });
});

describe("fusion marks the memories that hold the whole question", () => {
  it("marks one that holds every term, and none for a one-term question", async () => {
    await BrainManager.store({
      category: "fact",
      title: "East rack pairing",
      content: "The quokka and the marmot share the east rack.",
      source_session_id: "lr",
      src: "user",
    } as never);
    await BrainManager.store({
      category: "fact",
      title: "Service runbook",
      content: "The quokka ledger uses a marmot throttle before the wombat exporter runs.",
      source_session_id: "lr",
      src: "user",
    } as never);
    const db = await BrainStore.get();
    const wholeId = Number(((await db.get("SELECT id FROM brain_semantic WHERE title = 'Service runbook'")) as { id: number }).id);

    const hits = await RetrievalFusion.search({ query: "quokka marmot wombat", sessionId: "lr", recordInject: false } as never);
    expect(hits.find((h) => h.id === wholeId)?.fullCoverage).toBe(true);
    expect(hits.filter((h) => h.id !== wholeId).every((h) => !h.fullCoverage)).toBe(true);

    const one = await RetrievalFusion.search({ query: "wombat", sessionId: "lr", recordInject: false } as never);
    expect(one.length).toBeGreaterThan(0);
    expect(one.every((h) => !h.fullCoverage)).toBe(true);
  });
});
