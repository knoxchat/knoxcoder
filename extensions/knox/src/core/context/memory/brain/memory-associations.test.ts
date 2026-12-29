/**
 * Learned associations (docs/mem-impl.md, NEW-12).
 */
import fs from "fs";
import os from "os";
import path from "path";

import { afterAll, beforeAll, describe, expect, it } from "vitest";

import { ASSOCIATION_WEIGHT_MAX, associationWeight } from "./associations.js";

const testDir = path.join(os.tmpdir(), `brain-assoc-${Date.now()}`);

let BrainManager: typeof import("./BrainManager.js").BrainManager;
let BrainStore: typeof import("./BrainStore.js").BrainStore;
let RetrievalFusion: typeof import("./RetrievalFusion.js").RetrievalFusion;
let assoc: typeof import("./associations.js");

beforeAll(async () => {
  fs.mkdirSync(path.join(testDir, "memory"), { recursive: true });
  process.env.KNOX_GLOBAL_DIR = testDir;
  ({ BrainManager } = await import("./BrainManager.js"));
  ({ BrainStore } = await import("./BrainStore.js"));
  ({ RetrievalFusion } = await import("./RetrievalFusion.js"));
  assoc = await import("./associations.js");
  await BrainStore.get();
  await BrainStore.saveConfig("auto_extract_enabled", "false");
  await BrainStore.saveConfig("enable_knowledge_extraction", "false");
  await BrainStore.saveConfig("memory_scope", "global");
  await BrainManager.trackSession("as", "assoc", testDir);
});

afterAll(async () => {
  await (await import("./store/connection.js")).close();
  fs.rmSync(testDir, { recursive: true, force: true });
});

async function found(id: number, q: string): Promise<boolean> {
  const hits = await RetrievalFusion.search({ query: q, originalQuery: q, recordInject: false });
  return hits.some((h) => h.type === "semantic" && h.id === id);
}

/** One accepted answer that cited `memoryId` for the question `text`. */
async function helpfulCitation(text: string, memoryId: number, turn: string, age = "-1 minutes"): Promise<void> {
  const db = await BrainStore.get();
  await BrainManager.recordMessage("as", "user", text);
  await db.run(
    `INSERT INTO brain_attribution (turn_id, session_id, mem_type, mem_id, injected, cited, helpful, created_at)
     VALUES (?, 'as', 'semantic', ?, 1, 1, 1, datetime('now', ?))`,
    [turn, String(memoryId), age],
  );
}

describe("the weight of a link", () => {
  it("is 0.4 · s / (s + 1): one citation 0.2, never the word itself", () => {
    expect(associationWeight(1)).toBeCloseTo(0.2, 10);
    expect(associationWeight(3)).toBeCloseTo(0.3, 10);
    expect(associationWeight(1000)).toBeLessThan(ASSOCIATION_WEIGHT_MAX);
    expect(associationWeight(0)).toBe(0);
  });
});

describe("a question learns the words of the memory that answered it", () => {
  it("links after accepted citations and then finds the memory by the question's own words", async () => {
    const deploy = await BrainStore.storeSemanticDeduped({
      category: "fact",
      title: "Rollout procedure",
      content: "Releases go out with rollout_canary at ten percent, then full.",
      keywords: "rollout_canary",
      session_id: "as",
      src: "user",
    });
    await BrainStore.storeSemanticDeduped({
      category: "fact", title: "Lunch order", content: "The team orders noodles on Thursdays.", keywords: "noodles", session_id: "as", src: "user",
    });
    const question = "when did we last ship the gateway";
    expect(await found(deploy.id, question)).toBe(false);

    const db = await BrainStore.get();
    // Two accepted answers to such a question cited the rollout note.
    await helpfulCitation("how do we ship the gateway", deploy.id, "as-1", "-0 minutes");
    await helpfulCitation("what is the way to ship a gateway build", deploy.id, "as-2", "-0 minutes");
    expect(await assoc.learnAssociations(db as never)).toBeGreaterThan(0);

    const links = await assoc.linkedTerms(db as never, question);
    expect(links.length).toBeGreaterThan(0);
    expect(new Set(links.map((l) => l.term)).size).toBeLessThanOrEqual(assoc.ASSOCIATION_QUERY_TERMS_MAX);
    // Only words the question did not contain, from the memory.
    for (const link of links) {
      expect(["ship", "gateway"]).toContain(link.source);
      expect(question).not.toContain(link.term);
      expect(link.weight).toBeLessThan(ASSOCIATION_WEIGHT_MAX);
    }
    expect(await found(deploy.id, question)).toBe(true);

    // Learned once: a second pass over the same log writes nothing.
    expect(await assoc.learnAssociations(db as never)).toBe(0);
  });

  it("an old link fades, and a single citation is not enough", async () => {
    const db = await BrainStore.get();
    const flag = await BrainStore.storeSemanticDeduped({
      category: "fact", title: "Flag service", content: "Toggles live in the heron registry.", keywords: "heron", session_id: "as", src: "user",
    });
    await helpfulCitation("where are the switches kept", flag.id, "as-old", "-200 days");
    await assoc.learnAssociations(db as never);
    // 200 days is more than six half-lives: under the strength a link needs.
    expect(await assoc.linkedTerms(db as never, "where are the switches kept")).toEqual([]);
  });

  it("content from a tool never gets links, and an erase removes them", async () => {
    const db = await BrainStore.get();
    const scraped = await BrainStore.storeSemanticDeduped({
      category: "fact", title: "Vendor page", content: "The osprey plan includes priority support.", keywords: "osprey", session_id: "as", src: "external",
    });
    await helpfulCitation("which tier has faster help", scraped.id, "as-ext-1", "-0 minutes");
    await helpfulCitation("which tier has faster help desk", scraped.id, "as-ext-2", "-0 minutes");
    await assoc.learnAssociations(db as never);
    const forExternal = (await db.all("SELECT 1 FROM brain_term_links WHERE mem_type = 'semantic' AND mem_id = ?", [scraped.id])) as unknown[];
    expect(forExternal).toHaveLength(0);

    const deploy = (await db.get("SELECT id FROM brain_semantic WHERE title = 'Rollout procedure'")) as { id: number };
    const before = (await db.all("SELECT 1 FROM brain_term_links WHERE mem_id = ?", [deploy.id])) as unknown[];
    expect(before.length).toBeGreaterThan(0);
    const { eraseMemories } = await import("./store/erasure.js");
    await eraseMemories("semantic", [deploy.id], "test");
    const after = (await db.all("SELECT 1 FROM brain_term_links WHERE mem_id = ?", [deploy.id])) as unknown[];
    expect(after).toHaveLength(0);
    expect(await assoc.linkedTerms(db as never, "when did we last ship the gateway")).toEqual([]);
  });
});
