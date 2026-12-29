/**
 * Derived memories (docs/mem-impl.md, NEW-02).
 */
import fs from "fs";
import os from "os";
import path from "path";

import { afterAll, beforeAll, describe, expect, it } from "vitest";

const testDir = path.join(os.tmpdir(), `brain-derivation-${Date.now()}`);

let BrainManager: typeof import("./BrainManager.js").BrainManager;
let BrainStore: typeof import("./BrainStore.js").BrainStore;
let eraseMemories: typeof import("./store/erasure.js").eraseMemories;

async function semantic(id: number): Promise<any> {
  const db = await BrainStore.get();
  return db.get("SELECT * FROM brain_semantic WHERE id = ?", [id]);
}

async function turn(session: string, role: string, text: string): Promise<number> {
  return BrainStore.addEpisodic(session, role === "user" ? "user_message" : "assistant_message", role, text, 10, 0.5, {});
}

async function derivations(id: number): Promise<number> {
  const db = await BrainStore.get();
  const row = (await db.get("SELECT COUNT(DISTINCT derivation) AS n FROM brain_memory_sources WHERE memory_id = ?", [id])) as { n: number };
  return row.n;
}

beforeAll(async () => {
  fs.mkdirSync(path.join(testDir, "memory"), { recursive: true });
  process.env.KNOX_GLOBAL_DIR = testDir;
  ({ BrainManager } = await import("./BrainManager.js"));
  ({ BrainStore } = await import("./BrainStore.js"));
  ({ eraseMemories } = await import("./store/erasure.js"));
  await BrainStore.get();
  await BrainStore.saveConfig("auto_extract_enabled", "false");
  await BrainStore.saveConfig("enable_knowledge_extraction", "false");
  await BrainManager.trackSession("dv", "derivation", testDir);
  await BrainManager.trackSession("dv2", "derivation 2", testDir);
});

afterAll(async () => {
  await (await import("./store/connection.js")).close();
  fs.rmSync(testDir, { recursive: true, force: true });
});

describe("a fact does not survive the erasure of what it was derived from", () => {
  it("is forgotten with its source turn", async () => {
    const said = await turn("dv", "user", "the ibis exporter must never run before 02:00 UTC");
    const fact = await BrainStore.storeSemanticDeduped({
      category: "fact", title: "ibis exporter window", content: "The ibis exporter must never run before 02:00 UTC.", keywords: "ibis", session_id: "dv", src: "user",
      derived_from: [{ type: "episodic", id: said }],
    });
    expect(await derivations(fact.id)).toBe(1);

    await eraseMemories("episodic", [said], "user forget");
    const after = await semantic(fact.id);
    expect(after.tombstoned_at).not.toBeNull();
    expect(String(after.content ?? "")).not.toContain("ibis");
    expect(await derivations(fact.id)).toBe(0);
  });

  it("stays while another conversation still supports it", async () => {
    const first = await turn("dv", "user", "we deploy the heron service on Tuesdays");
    const fact = await BrainStore.storeSemanticDeduped({
      category: "fact", title: "heron deploy day", content: "The heron service is deployed on Tuesdays.", keywords: "heron", session_id: "dv", src: "user",
      derived_from: [{ type: "episodic", id: first }],
    });
    // Said again in another conversation: the same fact, a second derivation.
    const second = await turn("dv2", "user", "as always, heron goes out on Tuesday");
    const again = await BrainStore.storeSemanticDeduped({
      category: "fact", title: "heron deploy day", content: "The heron service is deployed on Tuesdays.", keywords: "heron", session_id: "dv", src: "user",
      derived_from: [{ type: "episodic", id: second }],
    });
    expect(again.id).toBe(fact.id);
    expect(await derivations(fact.id)).toBe(2);

    await eraseMemories("episodic", [first], "user forget");
    expect((await semantic(fact.id)).tombstoned_at).toBeNull();
    expect(await derivations(fact.id)).toBe(1);

    await eraseMemories("episodic", [second], "user forget");
    expect((await semantic(fact.id)).tombstoned_at).not.toBeNull();
  });

  it("follows the chain: what was derived from a forgotten memory goes too", async () => {
    const base = await BrainStore.storeSemanticDeduped({
      category: "fact", title: "curlew region", content: "The curlew cluster runs in the Frankfurt region.", keywords: "curlew", session_id: "dv", src: "user",
    });
    const note = await BrainStore.storeSemanticDeduped({
      category: "fact", title: "curlew latency note", content: "Latency to curlew is low from Europe because it runs in Frankfurt.", keywords: "curlew, latency", session_id: "dv", src: "assistant",
      derived_from: [{ type: "semantic", id: base.id }],
    });
    const insight = await BrainStore.storeSemanticDeduped({
      category: "insight", title: "European clusters", content: "curlew is one of the European clusters, in Frankfurt.", keywords: "clusters", session_id: "dv", src: "assistant",
      derived_from: [{ type: "semantic", id: note.id }],
    });
    await eraseMemories("semantic", [base.id], "user forget");
    expect((await semantic(note.id)).tombstoned_at).not.toBeNull();
    expect((await semantic(insight.id)).tombstoned_at).not.toBeNull();
  });

  it("a fact the user stored by hand is not made forgettable by a later restatement", async () => {
    const byHand = await BrainStore.storeSemanticDeduped({
      category: "fact", title: "egret quota", content: "The egret API allows 500 calls per minute.", keywords: "egret", session_id: "dv", src: "user",
    });
    const said = await turn("dv", "user", "remember the egret API allows 500 calls per minute");
    const again = await BrainStore.storeSemanticDeduped({
      category: "fact", title: "egret quota", content: "The egret API allows 500 calls per minute.", keywords: "egret", session_id: "dv", src: "user",
      derived_from: [{ type: "episodic", id: said }],
    });
    expect(again.id).toBe(byHand.id);
    expect(await derivations(byHand.id)).toBe(0);
    await eraseMemories("episodic", [said], "user forget");
    expect((await semantic(byHand.id)).tombstoned_at).toBeNull();
  });

  it("a TTL expiry and a deleted conversation keep the facts learned there", async () => {
    await BrainManager.trackSession("dv-gone", "to delete", testDir);
    const said = await turn("dv-gone", "user", "the plover job needs 4 GB of memory");
    const fact = await BrainStore.storeSemanticDeduped({
      category: "fact", title: "plover memory", content: "The plover job needs 4 GB of memory.", keywords: "plover", session_id: "dv-gone", src: "user",
      derived_from: [{ type: "episodic", id: said }],
    });
    await BrainStore.deleteSession("dv-gone");
    expect((await semantic(fact.id)).tombstoned_at).toBeNull();

    const expiring = await turn("dv", "user", "the skua cache is warmed at 05:00");
    const kept = await BrainStore.storeSemanticDeduped({
      category: "fact", title: "skua warmup", content: "The skua cache is warmed at 05:00.", keywords: "skua", session_id: "dv", src: "user",
      derived_from: [{ type: "episodic", id: expiring }],
    });
    await eraseMemories("episodic", [expiring], "ttl", { via: "ttl" });
    expect((await semantic(kept.id)).tombstoned_at).toBeNull();
  });
});

describe("trust is not raised by passing through the model", () => {
  it("a note takes the lowest trust among its sources and what was in the prompt", async () => {
    const page = await BrainStore.storeSemanticDeduped({
      category: "fact", title: "Vendor changelog", content: "The petrel SDK drops Node 18 in version 9.", keywords: "petrel", session_id: "dv", src: "external",
    });
    const asked = await turn("dv", "user", "which Node versions does petrel 9 support");
    const cited = await BrainStore.storeSemanticDeduped({
      category: "fact", title: "petrel 9 Node support", content: "petrel 9 requires Node 20 or newer.", keywords: "petrel, node", session_id: "dv", src: "assistant",
      derived_from: [{ type: "episodic", id: asked }, { type: "semantic", id: page.id }],
    });
    expect((await semantic(cited.id)).src).toBe("external");

    // Shown, not cited: it bounds the trust, and is not a source.
    const shown = await BrainStore.storeSemanticDeduped({
      category: "fact", title: "petrel upgrade plan", content: "Upgrade to petrel 9 after the Node 20 migration.", keywords: "petrel, upgrade", session_id: "dv", src: "assistant",
      derived_from: [{ type: "episodic", id: asked }],
      trust_sources: [{ type: "semantic", id: page.id }],
    });
    expect((await semantic(shown.id)).src).toBe("external");
    await eraseMemories("semantic", [page.id], "user forget");
    expect((await semantic(cited.id)).tombstoned_at).not.toBeNull();
    expect((await semantic(shown.id)).tombstoned_at).toBeNull();

    // From the user's own words only, a user fact stays a user fact.
    const own = await BrainStore.storeSemanticDeduped({
      category: "preference", title: "Editor width", content: "Wrap code at 100 columns.", keywords: "wrap", session_id: "dv", src: "user",
      derived_from: [{ type: "episodic", id: asked }],
    });
    expect((await semantic(own.id)).src).toBe("user");
  });
});

describe("the extractors record where a fact came from", () => {
  it("a fact pulled from a message is derived from that message", async () => {
    const { AutoMemory } = await import("./AutoMemory.js");
    const said = await turn("dv", "user", "Remember that we always use the kingfisher proxy for outbound webhooks in production.");
    const result = await AutoMemory.extract(
      "Remember that we always use the kingfisher proxy for outbound webhooks in production.",
      "user",
      "dv",
      undefined,
      said,
    );
    expect(result.semantic_count).toBeGreaterThan(0);
    const db = await BrainStore.get();
    const derived = (await db.all(
      "SELECT memory_id FROM brain_memory_sources WHERE source_type = 'episodic' AND source_id = ?",
      [said],
    )) as Array<{ memory_id: number }>;
    expect(derived.length).toBeGreaterThan(0);
    await eraseMemories("episodic", [said], "user forget");
    for (const row of derived) expect((await semantic(row.memory_id)).tombstoned_at).not.toBeNull();
  });
});
