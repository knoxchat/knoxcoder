/**
 * ORG-080 — memory scopes as provenance tags: store, scoped recall, erasure.
 */
import fs from "fs";
import os from "os";
import path from "path";

import { afterAll, beforeAll, beforeEach, describe, expect, it } from "vitest";

import { isStrongScope, normalizeMemoryScope, normalizeMemoryScopes } from "./store/scopeTags.js";

const testDir = path.join(os.tmpdir(), `brain-org080-${Date.now()}`);
const SESSION = "org080-session";

let BrainManager: typeof import("./BrainManager.js").BrainManager;
let BrainStore: typeof import("./BrainStore.js").BrainStore;
let checkErasure: typeof import("./invariants.js").checkErasure;
let scopeTags: typeof import("./store/scopeTags.js");

beforeAll(async () => {
  fs.mkdirSync(path.join(testDir, "memory"), { recursive: true });
  process.env.KNOX_GLOBAL_DIR = testDir;
  ({ BrainManager } = await import("./BrainManager.js"));
  ({ BrainStore } = await import("./BrainStore.js"));
  ({ checkErasure } = await import("./invariants.js"));
  scopeTags = await import("./store/scopeTags.js");
  await BrainStore.get();
  await BrainStore.saveConfig("auto_extract_enabled", "false");
  await BrainStore.saveConfig("enable_knowledge_extraction", "false");
});

afterAll(() => {
  try {
    fs.rmSync(testDir, { recursive: true, force: true });
  } catch {}
});

beforeEach(async () => {
  const db = await BrainStore.get();
  for (const t of ["brain_tags", "brain_associations", "brain_summary_tree", "brain_episodic", "brain_semantic", "brain_audit_log"]) {
    await db.exec(`DELETE FROM ${t}`);
  }
});

describe("scope tag syntax", () => {
  it("canonicalises valid scopes and rejects the rest", () => {
    expect(normalizeMemoryScope("project")).toBe("scope:project");
    expect(normalizeMemoryScope("team:Web")).toBe("scope:team:web");
    expect(normalizeMemoryScope("role:tech-lead")).toBe("scope:role:tech-lead");
    expect(normalizeMemoryScope("ticket:KX-12")).toBe("scope:ticket:kx-12");
    expect(normalizeMemoryScope("file:./src/Cli.ts")).toBe("scope:file:src/cli.ts");
    expect(normalizeMemoryScope("scope:team:web")).toBe("scope:team:web");
    for (const bad of ["file:../etc/passwd", "file:/abs", "file:~/x", "ticket:CR-1", "team:", "nope:x", "pinned", "file:c:/x"]) {
      expect(normalizeMemoryScope(bad), bad).toBeUndefined();
    }
    expect(normalizeMemoryScopes(["team:web", "TEAM:web", "bad"])).toEqual(["scope:team:web"]);
    expect(isStrongScope("scope:file:a.ts") && isStrongScope("scope:ticket:kx-1") && !isStrongScope("scope:team:web")).toBe(true);
  });
});

describe("scoped store and recall (ORG-080)", () => {
  it("ranks the caller's scopes first and pulls in strongly scoped rows lexically missed", async () => {
    await BrainManager.trackSession(SESSION, "ORG-080", testDir);
    const generic = await BrainManager.store({
      category: "code_pattern",
      session_id: SESSION,
      title: "Zorblax parser retries",
      content: "The zorblaxparser retries on unknown flags for compatibility",
    });
    const teamWeb = await BrainManager.store({
      category: "code_pattern",
      session_id: SESSION,
      title: "Zorblax parser in the web app",
      content: "The web zorblaxparser flags must stay kebab-case",
      scopes: ["team:web"],
    });
    const fileOnly = await BrainManager.store({
      category: "error_fix",
      session_id: SESSION,
      title: "Gotcha in config loader",
      content: "config loader caches the env on first read; reset it in tests",
      scopes: ["file:src/config.ts", "ticket:KX-3"],
    });
    expect((await scopeTags.memoryScopesOf("semantic", [teamWeb])).get(teamWeb)).toEqual(["scope:team:web"]);

    const plain = await BrainManager.recall({ query: "zorblaxparser", include_episodic: false, limit: 5 });
    const plainIds = plain.semantic.map((m: { id: number }) => m.id);
    expect(plainIds).toContain(generic);
    expect(plainIds).not.toContain(fileOnly);

    const scoped = await BrainManager.recall({
      query: "zorblaxparser",
      include_episodic: false,
      limit: 5,
      scopes: ["team:web", "file:src/config.ts"],
    });
    const ids = scoped.semantic.map((m: { id: number }) => m.id);
    // Scope hits first (lexical team row, then the file row with no shared words), then the rest.
    expect(ids.slice(0, 2)).toEqual([teamWeb, fileOnly]);
    expect(ids).toContain(generic);
    expect(scoped.semantic[1]).toMatchObject({ scope_match: true, scope_only: true });
    // A weak scope alone never pulls in a row without a lexical hit.
    const weak = await BrainManager.recall({ query: "zorblaxparser", include_episodic: false, scopes: ["role:engineer"] });
    expect(weak.semantic.map((m: { id: number }) => m.id)).not.toContain(fileOnly);
  });

  it("drops scope tags on erasure and the erasure invariant stays met", async () => {
    const id = await BrainManager.store({
      category: "error_fix",
      title: "Token refresh race",
      content: "refresh token race in src/auth/session.ts when two tabs refresh",
      scopes: ["file:src/auth/session.ts", "team:auth"],
    });
    expect((await scopeTags.memoryScopesOf("semantic", [id])).get(id)?.length).toBe(2);
    await BrainManager.forget(id);
    expect((await scopeTags.memoryScopesOf("semantic", [id])).get(id)).toBeUndefined();
    expect(await scopeTags.liveSemanticIdsWithScopes(["file:src/auth/session.ts"])).toEqual([]);
    const erasure = await checkErasure();
    expect(erasure.met).toBe(true);
  });

  it("reports a tag left on an erased memory as an erasure leak", async () => {
    const id = await BrainManager.store({ category: "error_fix", title: "Leaky", content: "leaky memory content here", scopes: ["ticket:KX-9"] });
    await BrainManager.forget(id);
    const db = await BrainStore.get();
    await db.run(`INSERT INTO brain_tags (memory_type, memory_id, tag) VALUES ('semantic', ?, 'scope:ticket:kx-9')`, [id]);
    const erasure = await checkErasure();
    expect(erasure.met).toBe(false);
    expect(erasure.leak_ids).toContainEqual({ type: "semantic", id, reason: "tags" });
  });
});
