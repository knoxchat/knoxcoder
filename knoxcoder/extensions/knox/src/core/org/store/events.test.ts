import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { afterEach, beforeEach, describe, expect, it } from "vitest";

import type { OrgRow } from "../types";
import { openSqliteOrgDb, type OrgDb } from "./db";
import { canonicalJson, chainHash, sha256 } from "./events";
import { openOrgStore, orgStorePath, type OrgStore } from "./orgStore";

const T = 1_764_000_000_000;
const WORKSPACE = "/work/knoxcoder";
const PM = { actor: "product-manager-1" };
const ENG = { actor: "engineer-1", reason: "start work" };

let globalDir: string;
let clock: number;
const stores: OrgStore[] = [];

async function store() {
  const s = await openOrgStore({ workspaceDir: WORKSPACE, globalDir, now: () => ++clock });
  stores.push(s);
  return s;
}

function ticket(over: Partial<OrgRow<"ticket">> = {}): OrgRow<"ticket"> {
  return {
    schemaVersion: 1,
    id: "KX-1",
    type: "bug",
    title: "Status exits 0 on error",
    description: "",
    acceptance: [{ id: "ac-1", text: "exit code is 1", met: false }],
    scope: ["src/cli/**"],
    priority: "P1",
    risk: "L1",
    state: "ready",
    reporter: "product-manager-1",
    deps: [],
    createdAt: T,
    updatedAt: T,
    ...over,
  };
}

async function raw<R>(fn: (db: OrgDb) => Promise<R>): Promise<R> {
  const db = await openSqliteOrgDb(orgStorePath(WORKSPACE, globalDir));
  try {
    return await fn(db);
  } finally {
    await db.close();
  }
}

beforeEach(() => {
  globalDir = fs.mkdtempSync(path.join(os.tmpdir(), "knox-org-ev-"));
  clock = T;
});

afterEach(async () => {
  await Promise.all(stores.splice(0).map((s) => s.close()));
  fs.rmSync(globalDir, { recursive: true, force: true });
});

describe("org event log (ORG-004, contract I-10)", () => {
  it("appends one event per real mutation with actor and before/after hashes", async () => {
    const s = await store();
    const v1 = ticket();
    const v2 = ticket({ state: "in_progress", assignee: "engineer-1", updatedAt: T + 1 });
    await s.put("ticket", v1, PM);
    await s.put("ticket", v1, PM); // identical: no event
    await s.put("ticket", v2, ENG);
    await s.remove("ticket", "KX-1", { actor: "ceo", reason: "duplicate" });

    const h = await s.history("ticket", "KX-1");
    expect(h.map((e) => [e.seq, e.op, e.actor, e.reason])).toEqual([
      [1, "put", "product-manager-1", null],
      [2, "put", "engineer-1", "start work"],
      [3, "remove", "ceo", "duplicate"],
    ]);
    const hash = (row: unknown) => sha256(canonicalJson(row));
    expect(h[0]).toMatchObject({ beforeHash: null, afterHash: hash(v1), row: v1, at: T + 1 });
    expect(h[1]).toMatchObject({ beforeHash: hash(v1), afterHash: hash(v2), row: v2 });
    expect(h[2]).toMatchObject({ beforeHash: hash(v2), afterHash: null, row: null });
    expect(h[0].chain).toBe(chainHash("", { ...h[0] }));
    expect(h[1].chain).toBe(chainHash(h[0].chain, { ...h[1] }));
    expect(await s.remove("ticket", "KX-1", PM)).toBe(false);
    expect(await s.history("ticket", "KX-1")).toHaveLength(3);
  });

  it("hashes canonically, independent of key order", () => {
    expect(canonicalJson({ b: 1, a: { d: [1, { z: 1, y: 2 }], c: 2 } })).toBe(
      '{"a":{"c":2,"d":[1,{"y":2,"z":1}]},"b":1}',
    );
  });

  it("requires a valid actor and writes nothing without one", async () => {
    const s = await store();
    for (const actor of ["", "Engineer 1", "../x", undefined]) {
      await expect(s.put("ticket", ticket(), { actor } as never)).rejects.toMatchObject({
        code: "invalid_actor",
      });
    }
    await expect(s.put("ticket", ticket(), undefined as never)).rejects.toMatchObject({
      code: "invalid_actor",
    });
    expect(await s.get("ticket", "KX-1")).toBeUndefined();
    expect(await s.events()).toEqual([]);
  });

  it("filters events by seq, kind, id, and limit", async () => {
    const s = await store();
    await s.put("ticket", ticket(), PM);
    await s.put("ticket", ticket({ id: "KX-2" }), PM);
    await s.put("epic", {
      schemaVersion: 1,
      id: "EP-1",
      title: "Exit codes",
      intent: "Make failures visible to scripts.",
      state: "open",
      createdAt: T,
      updatedAt: T,
    }, PM);
    expect((await s.events()).map((e) => e.id)).toEqual(["KX-1", "KX-2", "EP-1"]);
    expect((await s.events({ afterSeq: 1 })).map((e) => e.seq)).toEqual([2, 3]);
    expect((await s.events({ kind: "epic" })).map((e) => e.id)).toEqual(["EP-1"]);
    expect((await s.events({ id: "KX-2" })).map((e) => e.seq)).toEqual([2]);
    expect((await s.events({ limit: 1 })).map((e) => e.seq)).toEqual([1]);
  });

  it("is append-only in SQL, not just in the API", async () => {
    const s = await store();
    await s.put("ticket", ticket(), PM);
    await s.close();
    await raw(async (db) => {
      await expect(db.run("DELETE FROM org_events")).rejects.toThrow("append-only");
      await expect(db.run("UPDATE org_events SET actor = 'ceo'")).rejects.toThrow("append-only");
      await expect(db.run("UPDATE org_events SET body = '{}'")).rejects.toThrow("append-only");
      await expect(db.run("UPDATE org_events SET body = NULL, reason = 'x'")).rejects.toThrow("append-only");
      // The one permitted change: erasure blanks a body.
      await db.run("UPDATE org_events SET body = NULL");
    });
  });

  it("verifies a clean log, including across two connections", async () => {
    const a = await store();
    const b = await store();
    await Promise.all(
      Array.from({ length: 12 }, (_, i) =>
        (i % 2 ? a : b).put("ticket", ticket({ id: `KX-${i + 1}` }), PM),
      ),
    );
    await a.put("ticket", ticket({ id: "KX-1", state: "in_progress", assignee: "engineer-1" }), ENG);
    await b.remove("ticket", "KX-2", PM);
    const result = await a.verify();
    expect(result).toEqual({ ok: true, events: 14, problems: [] });
    const seqs = (await a.events()).map((e) => e.seq);
    expect(seqs).toEqual(Array.from({ length: 14 }, (_, i) => i + 1));
  });

  it("detects tampering with history and projection drift", async () => {
    const s = await store();
    await s.put("ticket", ticket(), PM);
    await s.put("ticket", ticket({ state: "in_progress", assignee: "engineer-1" }), ENG);
    await s.close();
    await raw(async (db) => {
      await db.exec("DROP TRIGGER org_events_scrub_only");
      await db.run("UPDATE org_events SET actor = 'ceo' WHERE seq = 1");
      await db.run("UPDATE org_rows SET body = ? WHERE id = 'KX-1'", [
        canonicalJson(ticket({ state: "done" })),
      ]);
      await db.run("INSERT INTO org_rows (kind, id, schema_version, state, body, updated_at) VALUES ('ticket', 'KX-9', 1, 'ready', ?, 0)", [
        canonicalJson(ticket({ id: "KX-9" })),
      ]);
    });
    const again = await store();
    const result = await again.verify();
    expect(result.ok).toBe(false);
    expect(result.problems).toEqual(
      expect.arrayContaining([
        "#1: chain mismatch",
        "ticket KX-1: row differs from its last event",
        "ticket KX-9: row without a put event",
      ]),
    );
  });

  it("detects an event deleted from the middle of the log", async () => {
    const s = await store();
    await s.put("ticket", ticket(), PM);
    await s.put("ticket", ticket({ id: "KX-2" }), PM);
    await s.put("ticket", ticket({ id: "KX-3" }), PM);
    await s.close();
    await raw(async (db) => {
      await db.exec("DROP TRIGGER org_events_no_delete");
      await db.run("DELETE FROM org_events WHERE seq = 2");
      await db.run("DELETE FROM org_rows WHERE id = 'KX-2'");
    });
    const result = await (await store()).verify();
    expect(result.ok).toBe(false);
    expect(result.problems).toContain("#3: chain mismatch");
  });

  it("detects a body that does not match its hash", async () => {
    const s = await store();
    await s.put("ticket", ticket(), PM);
    await s.close();
    await raw(async (db) => {
      await db.exec("DROP TRIGGER org_events_scrub_only");
      await db.run("UPDATE org_events SET body = ?", [canonicalJson(ticket({ title: "forged" }))]);
    });
    expect((await (await store()).verify()).problems).toContain("#1: body does not match after_hash");
  });

  it("rebuilds the projection and search index from the log", async () => {
    const s = await store();
    await s.put("ticket", ticket({ title: "zebra crossing" }), PM);
    await s.put("ticket", ticket({ id: "KX-2", title: "gone soon" }), PM);
    await s.remove("ticket", "KX-2", PM);
    await s.close();
    await raw(async (db) => {
      await db.exec("DELETE FROM org_fts; DELETE FROM org_rows;");
    });
    const again = await store();
    expect(await again.get("ticket", "KX-1")).toBeUndefined();
    expect((await again.verify()).ok).toBe(false);
    expect(await again.rebuildProjection()).toEqual({ rows: 1, unreadable: [] });
    expect(await again.get("ticket", "KX-1")).toEqual(ticket({ title: "zebra crossing" }));
    expect(await again.get("ticket", "KX-2")).toBeUndefined();
    expect((await again.search("zebra")).map((h) => h.id)).toEqual(["KX-1"]);
    expect(await again.verify()).toMatchObject({ ok: true, events: 3 });
    expect(await again.nextId("ticket")).toBe("KX-3");
  });

  it("reverts by appending, never by rewriting", async () => {
    const s = await store();
    const v1 = ticket();
    await s.put("ticket", v1, PM);
    await s.put("ticket", ticket({ title: "renamed" }), ENG);
    const reverted = await s.revertTo("ticket", "KX-1", 1, { actor: "ceo" });
    expect(reverted).toEqual(v1);
    expect(await s.get("ticket", "KX-1")).toEqual(v1);
    const h = await s.history("ticket", "KX-1");
    expect(h.map((e) => [e.seq, e.actor, e.reason])).toEqual([
      [1, "product-manager-1", null],
      [2, "engineer-1", "start work"],
      [3, "ceo", "revert to #1"],
    ]);
    expect(h[2].afterHash).toBe(h[0].afterHash);
    await expect(s.revertTo("ticket", "KX-1", 99, PM)).rejects.toMatchObject({ code: "not_found" });
    await expect(s.revertTo("epic", "KX-1", 1, PM)).rejects.toMatchObject({ code: "not_found" });
    expect((await s.verify()).ok).toBe(true);
  });

  it("erases content everywhere but keeps a verifiable trail", async () => {
    const s = await store();
    const secret = "zqxsecretcodeword";
    await s.put("ticket", ticket({ description: `contains ${secret}` }), PM);
    await s.put("ticket", ticket({ description: `still ${secret}`, state: "in_progress", assignee: "engineer-1" }), ENG);
    await s.put("ticket", ticket({ id: "KX-2", title: "unrelated" }), PM);

    expect(await s.erase("ticket", "KX-1", { actor: "ceo", reason: "privacy request" })).toEqual({
      existed: true,
      scrubbed: 2,
    });
    expect(await s.get("ticket", "KX-1")).toBeUndefined();
    expect(await s.search(secret)).toEqual([]);
    const h = await s.history("ticket", "KX-1");
    expect(h.map((e) => [e.op, e.row])).toEqual([
      ["put", null],
      ["put", null],
      ["erase", null],
    ]);
    expect(h[2]).toMatchObject({ actor: "ceo", reason: "privacy request", afterHash: null });
    expect(h[2].beforeHash).toBe(h[1].afterHash);
    expect(await s.verify()).toMatchObject({ ok: true, events: 4 });
    await expect(s.revertTo("ticket", "KX-1", 1, PM)).rejects.toMatchObject({ code: "not_found" });
    expect(await s.get("ticket", "KX-2")).toMatchObject({ title: "unrelated" });
    expect(await s.rebuildProjection()).toEqual({ rows: 1, unreadable: [] });

    const dbPath = s.info.path;
    await s.close();
    await raw(async (db) => {
      await db.exec("PRAGMA wal_checkpoint(TRUNCATE)");
    });
    for (const file of [dbPath, `${dbPath}-wal`]) {
      if (fs.existsSync(file)) {
        expect(fs.readFileSync(file).includes(secret), file).toBe(false);
      }
    }
  });

  it("records erasure of a row that is already gone", async () => {
    const s = await store();
    await s.put("ticket", ticket(), PM);
    await s.remove("ticket", "KX-1", PM);
    expect(await s.erase("ticket", "KX-1", { actor: "ceo" })).toEqual({ existed: false, scrubbed: 1 });
    expect((await s.history("ticket", "KX-1")).map((e) => e.op)).toEqual(["put", "remove", "erase"]);
    expect((await s.verify()).ok).toBe(true);
  });
});
