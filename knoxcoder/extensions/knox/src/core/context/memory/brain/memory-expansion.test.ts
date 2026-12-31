/**
 * Expansion terms (docs/mem-impl.md, NEW-12).
 */
import fs from "fs";
import os from "os";
import path from "path";

import { afterAll, beforeAll, describe, expect, it } from "vitest";

import { EXPANSION_TERMS_MAX, expansionTermsFrom, parseExpansionReply } from "./expansion.js";

const testDir = path.join(os.tmpdir(), `brain-expansion-${Date.now()}`);

let BrainManager: typeof import("./BrainManager.js").BrainManager;
let BrainStore: typeof import("./BrainStore.js").BrainStore;
let MemoryPipeline: typeof import("./MemoryPipeline.js").MemoryPipeline;
let RetrievalFusion: typeof import("./RetrievalFusion.js").RetrievalFusion;
let expansion: typeof import("./expansion.js");

beforeAll(async () => {
  fs.mkdirSync(path.join(testDir, "memory"), { recursive: true });
  process.env.KNOX_GLOBAL_DIR = testDir;
  ({ BrainManager } = await import("./BrainManager.js"));
  ({ BrainStore } = await import("./BrainStore.js"));
  ({ MemoryPipeline } = await import("./MemoryPipeline.js"));
  ({ RetrievalFusion } = await import("./RetrievalFusion.js"));
  expansion = await import("./expansion.js");
  await BrainStore.get();
  await BrainStore.saveConfig("auto_extract_enabled", "false");
  await BrainStore.saveConfig("enable_knowledge_extraction", "false");
  await BrainStore.saveConfig("memory_scope", "global");
  await BrainManager.trackSession("exp", "expansion", testDir);
});

afterAll(async () => {
  expansion.setExpansionWriter(undefined);
  await (await import("./store/connection.js")).close();
  fs.rmSync(testDir, { recursive: true, force: true });
});

describe("what becomes an expansion term", () => {
  it("keeps the words the memory does not hold, without generic ones, up to the cap", () => {
    const terms = expansionTermsFrom(
      ["How do I calculate an invoice total with tax?", "price rounding for money", "error in the function"],
      "Money is integer cents, never floats",
    );
    expect(terms.split(" ")).toEqual(expect.arrayContaining(["invoice", "total", "tax", "price", "rounding"]));
    // Already in the memory, or says nothing about a subject.
    expect(terms.split(" ")).not.toEqual(expect.arrayContaining(["money"]));
    expect(terms.split(" ")).not.toEqual(expect.arrayContaining(["error"]));
    expect(terms.split(" ")).not.toEqual(expect.arrayContaining(["function"]));

    const many = Array.from({ length: 60 }, (_, i) => `zebraword${i}`);
    expect(expansionTermsFrom(many, "").split(" ")).toHaveLength(EXPANSION_TERMS_MAX);
  });

  it("reads the array out of a reply with prose or a fence around it", () => {
    expect(parseExpansionReply('Here you go:\n```json\n["a b", "c"]\n```')).toEqual(["a b", "c"]);
    expect(parseExpansionReply("no json")).toEqual([]);
    expect(parseExpansionReply('[1, "x", null]')).toEqual(["x"]);
  });
});

describe("a memory found by words it does not contain", () => {
  const question = "calculate the invoice total with tax and discount";

  async function found(id: number, q: string = question): Promise<boolean> {
    const hits = await RetrievalFusion.search({ query: q, originalQuery: q, recordInject: false });
    return hits.some((h) => h.type === "semantic" && h.id === id);
  }

  async function row(id: number): Promise<any> {
    const db = await BrainStore.get();
    return db.get("SELECT * FROM brain_semantic WHERE id = ?", [id]);
  }

  it("is not found before consolidation, found after, and its text is untouched", async () => {
    const text = "All amounts are stored and passed as integer cents. Convert to decimal only at the UI edge.";
    const money = await BrainStore.storeSemanticDeduped({
      category: "decision", title: "Money is integer cents, never floats", content: text, keywords: "money, cents", session_id: "exp", src: "user",
    });
    const tool = await BrainStore.storeSemanticDeduped({
      category: "fact", title: "Scraped pricing page", content: "The vendor pricing page lists three plans.", keywords: "vendor", session_id: "exp", src: "external",
    });
    expect(await found(money.id)).toBe(false);

    const asked: number[] = [];
    expansion.setExpansionWriter(async (memory) => {
      asked.push(memory.id);
      return memory.id === money.id
        ? ["How do we calculate an invoice total?", "tax and discount rounding", "price representation"]
        : [];
    });
    const db = await BrainStore.get();
    expect(await expansion.expandMemories(db as never)).toBe(1);
    // Content from a tool or a web page is never expanded.
    expect(asked).toContain(money.id);
    expect(asked).not.toContain(tool.id);
    expect((await row(tool.id)).expansion_terms).toBeNull();

    const after = await row(money.id);
    expect(after.content).toBe(text);
    expect(after.expansion_terms.split(" ")).toEqual(expect.arrayContaining(["invoice", "total", "tax", "discount"]));
    expect(await found(money.id)).toBe(true);

    // Shown as it was written: the expansion words route, they are not content.
    const built = await MemoryPipeline.runPreTurn({ message: question, session_id: "exp", ephemeral: true });
    const block = built.context?.context ?? "";
    expect(block).toContain(`[mem:semantic:${money.id}]`);
    expect(block).not.toContain("invoice total?");
    expect(block).not.toContain("discount rounding");

    // Asked once: a second cycle has nothing to do for it.
    asked.length = 0;
    await expansion.expandMemories(db as never);
    expect(asked).not.toContain(money.id);
  });

  it("a word found only among expansion terms counts half of a word the memory holds", async () => {
    const { measureCoverage } = await import("./coverage.js");
    const db = await BrainStore.get();
    const money = (await db.get("SELECT id FROM brain_semantic WHERE title LIKE 'Money is integer%'")) as { id: number };
    const own = await measureCoverage(db as never, "integer cents", [{ type: "semantic", id: money.id }]);
    const viaExpansion = await measureCoverage(db as never, "invoice tax", [{ type: "semantic", id: money.id }]);
    expect(own.byKey.get(`semantic:${money.id}`)).toBeCloseTo(1, 5);
    expect(viaExpansion.byKey.get(`semantic:${money.id}`)).toBeCloseTo(0.5, 5);
  });

  it("an edit clears the terms for a new pass, and an erase removes them from the index", async () => {
    const db = await BrainStore.get();
    const money = (await db.get("SELECT id FROM brain_semantic WHERE title LIKE 'Money is integer%'")) as { id: number };
    await BrainStore.updateSemantic({ id: money.id, category: "decision", title: "Money is integer cents, never floats", content: "Amounts are int64 cents everywhere.", keywords: "money, cents" } as never);
    expect((await row(money.id)).expansion_terms).toBeNull();
    expect(await found(money.id)).toBe(false);

    expansion.setExpansionWriter(async () => ["invoice total with tax"]);
    await expansion.expandMemories(db as never);
    expect(await found(money.id)).toBe(true);

    const { eraseMemories } = await import("./store/erasure.js");
    await eraseMemories("semantic", [money.id], "test");
    expect((await row(money.id)).expansion_terms).toBe("");
    const left = (await db.all("SELECT rowid FROM brain_semantic_fts WHERE brain_semantic_fts MATCH 'invoice'")) as unknown[];
    expect(left).toHaveLength(0);
  });

  it("without a model nothing is written and nothing is marked done", async () => {
    const stored = await BrainStore.storeSemanticDeduped({
      category: "fact", title: "Queue backend", content: "Background jobs run on the shared broker.", keywords: "queue", session_id: "exp", src: "user",
    });
    expansion.setExpansionWriter(async () => null);
    const db = await BrainStore.get();
    expect(await expansion.expandMemories(db as never)).toBe(0);
    expect((await row(stored.id)).expansion_terms).toBeNull();
  });
});

describe("an index from before the expansion column", () => {
  it("is rebuilt with it, and its rows stay searchable", async () => {
    const db = await BrainStore.get();
    const stored = await BrainStore.storeSemanticDeduped({
      category: "fact", title: "Kestrel tunnel port", content: "The kestrel tunnel listens on 7001.", keywords: "kestrel", session_id: "exp", src: "user",
    });
    for (const t of ["insert", "delete", "update"]) await db.exec(`DROP TRIGGER IF EXISTS brain_semantic_fts_${t}`);
    await db.exec("DROP TABLE brain_semantic_fts");
    await db.exec(`CREATE VIRTUAL TABLE brain_semantic_fts USING fts5(title, content, keywords, content='brain_semantic', content_rowid='id', tokenize='porter unicode61 remove_diacritics 2')`);
    await db.exec(`CREATE TRIGGER brain_semantic_fts_insert AFTER INSERT ON brain_semantic BEGIN SELECT 1; /* cjk_seq */ END`);

    await RetrievalFusion.initFts5Tables(db as never);
    const table = (await db.get("SELECT sql FROM sqlite_master WHERE name = 'brain_semantic_fts'")) as { sql: string };
    expect(table.sql).toMatch(/\bexpansion\b/);
    const hit = (await db.all("SELECT rowid FROM brain_semantic_fts WHERE brain_semantic_fts MATCH 'kestrel'")) as Array<{ rowid: number }>;
    expect(hit.map((h) => h.rowid)).toContain(stored.id);
  });
});
