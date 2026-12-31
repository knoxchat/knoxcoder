/**
 * ORG-182 — the Department's memory on the real Brain, with default settings
 * (`memory_scope: project`) and no chat session open.
 */
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { afterAll, beforeAll, beforeEach, describe, expect, it } from "vitest";

import { createBrainMemoryPort, filedMemories, orgBrainSessionId } from "./memory";

const testDir = path.join(os.tmpdir(), `org-memory-${process.pid}-${Date.now()}`);
const A = "file:///work/app-a";
const B = "file:///work/app-b";

let BrainManager: typeof import("../context/memory/brain/BrainManager.js").BrainManager;
let BrainStore: typeof import("../context/memory/brain/BrainStore.js").BrainStore;

beforeAll(async () => {
  fs.mkdirSync(path.join(testDir, "memory"), { recursive: true });
  process.env.KNOX_GLOBAL_DIR = testDir;
  ({ BrainManager } = await import("../context/memory/brain/BrainManager.js"));
  ({ BrainStore } = await import("../context/memory/brain/BrainStore.js"));
  await BrainStore.get();
});

afterAll(() => {
  try {
    fs.rmSync(testDir, { recursive: true, force: true });
  } catch {
    // Windows: the Brain keeps its database open until the process ends.
  }
});

beforeEach(async () => {
  const db = await BrainStore.get();
  for (const t of ["brain_tags", "brain_semantic", "brain_episodic", "brain_sessions"]) {
    await db.exec(`DELETE FROM ${t}`);
  }
  await BrainStore.saveConfig("memory_scope", "project");
  (await BrainManager.dispatch("clear_cache", {}).catch(() => undefined));
});

const lesson = {
  title: "Retrying the invoice POST double-charges",
  content: "Retrying the zorblax invoice POST double-charges the customer because the endpoint is not idempotent.\n\nSources: KX-4, CR-2",
  scopes: ["file:src/invoice.ts", "ticket:KX-4"],
  category: "error_fix",
};
const ask = { query: "zorblax invoice retry", scopes: ["file:src/invoice.ts"], limit: 6 };

describe("Department memory on the real Brain (ORG-182)", () => {
  it("recalls what the Librarian filed, with no chat open, and leaves the active session alone", async () => {
    const port = createBrainMemoryPort({ workspaceDir: A });
    const before = BrainManager.getActiveSessionId();
    const id = await port.write!(lesson);
    expect(id).toBeDefined();
    const hits = await createBrainMemoryPort({ workspaceDir: A }).recall(ask);
    expect(hits).toEqual([expect.objectContaining({ id, scopeMatch: true })]);
    expect(BrainManager.getActiveSessionId()).toBe(before);
  });

  it("shares a project with chat turns on the same folder", async () => {
    await BrainManager.trackSession("chat-1", "Chat", A);
    await BrainManager.store({ category: "decision", title: "Zorblax invoice currency", content: "The zorblax invoice retry currency is always EUR cents", session_id: "chat-1" });
    expect((await createBrainMemoryPort({ workspaceDir: A }).recall(ask)).map((h) => h.title)).toEqual(["Zorblax invoice currency"]);
  });

  it("keeps projects apart, in project scope and as scope matches in global scope", async () => {
    await createBrainMemoryPort({ workspaceDir: A }).write!(lesson);
    const other = createBrainMemoryPort({ workspaceDir: B });
    expect(await other.recall(ask)).toEqual([]);
    expect(await other.recall({ ...ask, query: "nothing in common", scopes: ["ticket:KX-4"] })).toEqual([]);
    await BrainStore.saveConfig("memory_scope", "global");
    const hits = await other.recall({ ...ask, scopes: ["ticket:KX-4"], limit: 5 });
    expect(hits.filter((h) => h.scopeMatch)).toEqual([]);
    expect(await other.recall({ query: "qqqunrelated", scopes: ["ticket:KX-4"], limit: 5 })).toEqual([]);
  });

  it("works again after the session row is wiped", async () => {
    const port = createBrainMemoryPort({ workspaceDir: A });
    await port.write!(lesson);
    const db = await BrainStore.get();
    await db.exec("DELETE FROM brain_sessions");
    await port.write!({ ...lesson, title: "Second", content: "The zorblax invoice retry budget is three attempts per hour per customer." });
    expect((await port.recall({ ...ask, query: "zorblax invoice retry budget" })).length).toBeGreaterThan(0);
  });

  it("adopts rows filed before ORG-182, and only those the memos name", async () => {
    const id = await BrainManager.store({ ...lesson, category: "error_fix" });
    const stray = await BrainManager.store({ category: "insight", title: "Stray zorblax", content: "A zorblax invoice retry note nobody filed for a ticket", scopes: ["ticket:KX-9"] });
    expect(await createBrainMemoryPort({ workspaceDir: A }).recall(ask)).toEqual([]);

    const memos = [
      { subject: "Knowledge filed from KX-4 (landed)", body: `- memory ${id} [file:src/invoice.ts] text (KX-4)`, links: ["KX-4"] },
      { subject: "Knowledge filed from KX-5 (landed)", body: `- memory ${stray} [project] wrong ticket (KX-5)`, links: ["KX-5"] },
      { subject: "Something else KX-4", body: `- memory ${stray} [project] x`, links: ["KX-4"] },
    ];
    expect(filedMemories(memos)).toEqual([{ id, ticketId: "KX-4" }, { id: stray, ticketId: "KX-5" }]);
    const port = createBrainMemoryPort({ workspaceDir: A, filed: async () => filedMemories(memos) });
    expect((await port.recall(ask)).map((h) => h.id)).toEqual([String(id)]);
    const db = await BrainStore.get();
    const rows = (await db.all("SELECT id, source_session_id FROM brain_semantic ORDER BY id")) as { id: number; source_session_id: string | null }[];
    expect(rows.find((r) => r.id === id)?.source_session_id).toBe(orgBrainSessionId(A));
    expect(rows.find((r) => r.id === stray)?.source_session_id).toBeNull();
  });

  it("M7: a brain rewind also drops later rows of other projects, which is why undo never uses it", async () => {
    const pin = await BrainManager.createCheckpoint("landing in A", "cp_1");
    await createBrainMemoryPort({ workspaceDir: B }).write!(lesson);
    await BrainManager.rollbackCheckpoint(pin.id);
    expect(await createBrainMemoryPort({ workspaceDir: B }).recall({ ...ask, limit: 5 })).toEqual([]);
  });
});
