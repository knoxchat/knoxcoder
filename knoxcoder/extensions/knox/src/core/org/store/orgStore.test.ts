import { createHash } from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { afterEach, beforeEach, describe, expect, it } from "vitest";

import type { OrgRow } from "../types";
import { openSqliteOrgDb, orgBackupsDir, OrgStoreError, ORG_KEEP_BACKUPS, type OrgDb } from "./db";
import { orgIndexText, orgMatchQuery } from "./fts";
import { openOrgStore, orgProjectId, orgStorePath, type OrgStore } from "./orgStore";
import { ORG_DB_SCHEMA_VERSION, ORG_MIGRATIONS } from "./schema";

const T = 1_764_000_000_000;
const BY = { actor: "engineer-1" };
const WORKSPACE = "/work/knoxcoder";

let globalDir: string;
const open: OrgStore[] = [];

async function store(extra: Partial<Parameters<typeof openOrgStore>[0]> = {}) {
  const s = await openOrgStore({ workspaceDir: WORKSPACE, globalDir, ...extra });
  open.push(s);
  return s;
}

function ticket(n: number, over: Partial<OrgRow<"ticket">> = {}): OrgRow<"ticket"> {
  return {
    schemaVersion: 1,
    id: `KX-${n}`,
    type: "feature",
    title: `Ticket ${n}`,
    description: "",
    acceptance: [{ id: "ac-1", text: "it works", met: false }],
    scope: ["src/**"],
    priority: "P2",
    risk: "L1",
    state: "ready",
    reporter: "product-manager-1",
    deps: [],
    createdAt: T,
    updatedAt: T + n,
    ...over,
  };
}

async function raw(fn: (db: Awaited<ReturnType<typeof openSqliteOrgDb>>) => Promise<void>) {
  const db = await openSqliteOrgDb(orgStorePath(WORKSPACE, globalDir));
  try {
    await fn(db);
  } finally {
    await db.close();
  }
}

const sha = (file: string) => createHash("sha256").update(fs.readFileSync(file)).digest("hex");

beforeEach(() => {
  globalDir = fs.mkdtempSync(path.join(os.tmpdir(), "knox-org-"));
});

afterEach(async () => {
  await Promise.all(open.splice(0).map((s) => s.close()));
  fs.rmSync(globalDir, { recursive: true, force: true });
});

describe("org store location (ORG-003, contract I-9)", () => {
  it("lives under <global>/org/<projectId>/org.sqlite", () => {
    const p = orgStorePath(WORKSPACE, globalDir);
    expect(p).toBe(path.join(globalDir, "org", orgProjectId(WORKSPACE), "org.sqlite"));
    expect(orgProjectId(WORKSPACE)).toMatch(/^[0-9a-f]{32}$/);
    expect(orgProjectId(WORKSPACE)).not.toBe(orgProjectId("/work/other"));
  });

  it("defaults to KNOX_GLOBAL_DIR and never ~/.knox", () => {
    const prev = process.env.KNOX_GLOBAL_DIR;
    process.env.KNOX_GLOBAL_DIR = globalDir;
    try {
      expect(orgStorePath(WORKSPACE).startsWith(path.join(globalDir, "org"))).toBe(true);
    } finally {
      if (prev === undefined) {
        delete process.env.KNOX_GLOBAL_DIR;
      } else {
        process.env.KNOX_GLOBAL_DIR = prev;
      }
    }
    expect(orgStorePath(WORKSPACE, path.join(os.homedir(), ".knoxcoder"))).not.toMatch(/[\\/]\.knox[\\/]/);
  });

  it("refuses an empty workspace", () => {
    expect(() => orgStorePath("  ", globalDir)).toThrow();
  });
});

describe("org store (ORG-003)", () => {
  it("creates a WAL database at the current schema version", async () => {
    const s = await store();
    expect(s.info).toMatchObject({ fromVersion: 0, schemaVersion: ORG_DB_SCHEMA_VERSION });
    expect(s.info.backupPath).toBeUndefined();
    await s.close();
    await raw(async (db) => {
      expect(await db.get("PRAGMA user_version")).toEqual({ user_version: ORG_DB_SCHEMA_VERSION });
      expect(await db.get("PRAGMA journal_mode")).toEqual({ journal_mode: "wal" });
    });
  });

  it("hands out sequential ids per kind, unique under concurrency", async () => {
    const s = await store();
    expect(await s.nextId("ticket")).toBe("KX-1");
    expect(await s.nextId("ticket")).toBe("KX-2");
    expect(await s.nextId("epic")).toBe("EP-1");
    const many = await Promise.all(Array.from({ length: 25 }, () => s.nextId("memo")));
    expect(new Set(many).size).toBe(25);
    expect(many.sort((a, b) => Number(a.slice(3)) - Number(b.slice(3)))[24]).toBe("MM-25");
  });

  it("keeps ids unique across two connections to one file (two windows)", async () => {
    const a = await store();
    const b = await store();
    const ids = await Promise.all(
      Array.from({ length: 20 }, (_, i) => (i % 2 ? a : b).nextId("ticket")),
    );
    expect(new Set(ids).size).toBe(20);
  });

  it("round-trips rows and survives reopen", async () => {
    const s = await store();
    const t = ticket(1);
    expect(await s.put("ticket", t, BY)).toEqual(t);
    expect(await s.get("ticket", "KX-1")).toEqual(t);
    expect(await s.get("ticket", "KX-2")).toBeUndefined();
    expect(await s.get("epic", "KX-1")).toBeUndefined();
    await s.close();
    const again = await store();
    expect(again.info.fromVersion).toBe(ORG_DB_SCHEMA_VERSION);
    expect(await again.get("ticket", "KX-1")).toEqual(t);
  });

  it("rejects an invalid row and writes nothing", async () => {
    const s = await store();
    const bad = { ...ticket(1), state: "merged" };
    await expect(s.put("ticket", bad, BY)).rejects.toMatchObject({ code: "invalid_row" });
    await expect(s.put("ticket", bad, BY)).rejects.toBeInstanceOf(OrgStoreError);
    expect(await s.get("ticket", "KX-1")).toBeUndefined();
    expect(await s.nextId("ticket")).toBe("KX-1");
  });

  it("keeps the counter ahead of explicitly numbered rows", async () => {
    const s = await store();
    await s.put("ticket", ticket(50), BY);
    expect(await s.nextId("ticket")).toBe("KX-51");
    await s.put("ticket", ticket(3), BY);
    expect(await s.nextId("ticket")).toBe("KX-52");
  });

  it("lists newest first with a state filter and paging", async () => {
    const s = await store();
    for (let n = 1; n <= 5; n++) {
      await s.put("ticket", ticket(n, { state: n % 2 ? "ready" : "in_progress", assignee: "engineer-1" }), BY);
    }
    const all = await s.list("ticket");
    expect(all.rows.map((r) => r.id)).toEqual(["KX-5", "KX-4", "KX-3", "KX-2", "KX-1"]);
    expect(all.unreadable).toEqual([]);
    const ready = await s.list("ticket", { states: ["ready"] });
    expect(ready.rows.map((r) => r.id)).toEqual(["KX-5", "KX-3", "KX-1"]);
    expect((await s.list("ticket", { limit: 2, offset: 1 })).rows.map((r) => r.id)).toEqual(["KX-4", "KX-3"]);
    expect((await s.list("ticket", { states: [] })).rows).toEqual([]);
    expect((await s.list("epic")).rows).toEqual([]);
  });

  it("updates a row in place", async () => {
    const s = await store();
    await s.put("ticket", ticket(1), BY);
    await s.put("ticket", ticket(1, { state: "in_progress", assignee: "engineer-1", updatedAt: T + 100 }), BY);
    const { rows } = await s.list("ticket");
    expect(rows).toHaveLength(1);
    expect(rows[0].state).toBe("in_progress");
    expect((await s.list("ticket", { states: ["ready"] })).rows).toEqual([]);
  });

  it("reports rows that no longer validate instead of hiding them", async () => {
    const s = await store();
    await s.put("ticket", ticket(1), BY);
    await s.put("ticket", ticket(2), BY);
    await s.close();
    await raw(async (db) => {
      await db.run("UPDATE org_rows SET body = ? WHERE id = ?", ['{"broken":', "KX-1"]);
      await db.run("UPDATE org_rows SET body = ? WHERE id = ?", [
        JSON.stringify({ ...ticket(2), id: "KX-9" }),
        "KX-2",
      ]);
    });
    const again = await store();
    await expect(again.get("ticket", "KX-1")).rejects.toMatchObject({ code: "unreadable_row" });
    await expect(again.get("ticket", "KX-2")).rejects.toMatchObject({ code: "unreadable_row" });
    const listed = await again.list("ticket");
    expect(listed.rows).toEqual([]);
    expect(listed.unreadable.sort()).toEqual(["KX-1", "KX-2"]);
  });

  it("searches lexically: words, identifier parts, CJK, kind filter", async () => {
    const s = await store();
    await s.put("ticket", ticket(1, { title: "Bounce red CRs from the mergeQueue" }), BY);
    await s.put("ticket", ticket(2, { title: "每个迁移都要写测试", description: "数据库迁移" }), BY);
    await s.put("ticket", ticket(3, { title: "Docs for status --json" }), BY);
    await s.put("memo", {
      schemaVersion: 1,
      id: "MM-1",
      from: "tech-lead-1",
      to: { kind: "seat", seat: "engineer-1" },
      subject: "Queue ordering",
      body: "Land in priority order.",
      links: ["KX-1"],
      createdAt: T,
    }, BY);

    const ids = async (q: string, kinds?: ("ticket" | "memo")[]) =>
      (await s.search(q, { kinds })).map((h) => h.id);

    expect(await ids("queue")).toEqual(expect.arrayContaining(["KX-1", "MM-1"]));
    expect(await ids("queue", ["ticket"])).toEqual(["KX-1"]);
    expect(await ids("迁移")).toEqual(["KX-2"]);
    expect(await ids("json")).toEqual(["KX-3"]);
    expect(await ids("stat")).toEqual(["KX-3"]); // prefix
    expect(await ids("nothing-matches-this")).toEqual([]);
    expect(await ids("   ")).toEqual([]);
    expect(await s.search("queue", { kinds: [] })).toEqual([]);

    const ranked = await s.search("queue ordering");
    expect(ranked[0]).toMatchObject({ kind: "memo", id: "MM-1" });
    expect(ranked[0].score).toBeGreaterThan(ranked[1].score);
  });

  it("treats FTS syntax in a query as plain text", async () => {
    const s = await store();
    await s.put("ticket", ticket(1, { title: "NEAR and OR are words" }), BY);
    for (const q of ['"', "title:x", "a AND", "NEAR(", "*", "-x", "^", "(((", "OR"]) {
      await expect(s.search(q)).resolves.toBeInstanceOf(Array);
    }
    expect((await s.search("near")).map((h) => h.id)).toEqual(["KX-1"]);
  });

  it("re-indexes on update and removes on delete", async () => {
    const s = await store();
    await s.put("ticket", ticket(1, { title: "alpha" }), BY);
    await s.put("ticket", ticket(1, { title: "beta" }), BY);
    expect(await s.search("alpha")).toEqual([]);
    expect((await s.search("beta")).map((h) => h.id)).toEqual(["KX-1"]);
    expect(await s.remove("ticket", "KX-1", BY)).toBe(true);
    expect(await s.remove("ticket", "KX-1", BY)).toBe(false);
    expect(await s.get("ticket", "KX-1")).toBeUndefined();
    expect(await s.search("beta")).toEqual([]);
    await s.close();
    await raw(async (db) => {
      expect(await db.get("SELECT count(*) AS n FROM org_fts")).toEqual({ n: 0 });
    });
  });

  it("refuses calls after close", async () => {
    const s = await store();
    await s.close();
    await expect(s.get("ticket", "KX-1")).rejects.toMatchObject({ code: "closed" });
    await expect(s.nextId("ticket")).rejects.toBeInstanceOf(OrgStoreError);
    await s.close();
  });
});

describe("org store safety (ORG-003)", () => {
  it("backs up before migrating and keeps the newest few", async () => {
    const first = await store();
    await first.put("ticket", ticket(1), BY);
    await first.close();

    let migrations = [...ORG_MIGRATIONS];
    for (let step = 1; step <= ORG_KEEP_BACKUPS + 2; step++) {
      migrations = [...migrations, async (db) => void (await db.exec(`CREATE TABLE extra_${step} (x)`))];
      const s = await store({ migrations });
      expect(s.info.fromVersion).toBe(ORG_DB_SCHEMA_VERSION + step - 1);
      expect(s.info.schemaVersion).toBe(ORG_DB_SCHEMA_VERSION + step);
      expect(s.info.backupPath && fs.existsSync(s.info.backupPath)).toBe(true);
      expect(await s.get("ticket", "KX-1")).toEqual(ticket(1));
      await s.close();
    }
    const dbPath = orgStorePath(WORKSPACE, globalDir);
    const backups = fs.readdirSync(orgBackupsDir(dbPath)).filter((f) => f.endsWith(".sqlite"));
    expect(backups).toHaveLength(ORG_KEEP_BACKUPS);
  });

  it("rolls back a failing migration and leaves the version alone", async () => {
    const first = await store();
    await first.put("ticket", ticket(1), BY);
    await first.close();
    const failing = [
      ...ORG_MIGRATIONS,
      async (db: OrgDb) => {
        await db.exec("CREATE TABLE half_done (x)");
        throw new Error("boom");
      },
    ];
    await expect(store({ migrations: failing })).rejects.toThrow("boom");
    await raw(async (db) => {
      expect(await db.get("PRAGMA user_version")).toEqual({ user_version: ORG_DB_SCHEMA_VERSION });
      expect(await db.get("SELECT name FROM sqlite_master WHERE name = 'half_done'")).toBeUndefined();
    });
    expect(await (await store()).get("ticket", "KX-1")).toEqual(ticket(1));
  });

  it("refuses a newer schema and leaves the file byte-identical", async () => {
    const s = await store();
    await s.put("ticket", ticket(1), BY);
    await s.close();
    await raw(async (db) => {
      await db.exec("PRAGMA user_version = 99");
      await db.exec("PRAGMA wal_checkpoint(TRUNCATE)");
    });
    const dbPath = orgStorePath(WORKSPACE, globalDir);
    const before = sha(dbPath);
    await expect(store()).rejects.toMatchObject({ code: "newer_schema" });
    expect(sha(dbPath)).toBe(before);
    expect(fs.existsSync(orgBackupsDir(dbPath))).toBe(false);
  });

  it("moves a corrupt file aside and starts fresh", async () => {
    const dbPath = orgStorePath(WORKSPACE, globalDir);
    fs.mkdirSync(path.dirname(dbPath), { recursive: true });
    fs.writeFileSync(dbPath, "this is not a sqlite database ".repeat(200));
    const s = await store();
    expect(s.info.corruptPath).toBeDefined();
    expect(fs.existsSync(s.info.corruptPath!)).toBe(true);
    expect(s.info.fromVersion).toBe(0);
    await s.put("ticket", ticket(1), BY);
    expect(await s.get("ticket", "KX-1")).toEqual(ticket(1));
  });

  it("drops an orphan WAL before creating a new file", async () => {
    const dbPath = orgStorePath(WORKSPACE, globalDir);
    fs.mkdirSync(path.dirname(dbPath), { recursive: true });
    fs.writeFileSync(`${dbPath}-wal`, "stale");
    const s = await store();
    await s.put("ticket", ticket(1), BY);
    expect(await s.get("ticket", "KX-1")).toEqual(ticket(1));
  });
});

describe("org search text (ORG-003)", () => {
  it("expands identifiers and CJK runs", () => {
    expect(orgIndexText("fix mergeQueue and HTTPServer")).toMatch(/\bmerge\b.*\bQueue\b/s);
    expect(orgIndexText("fix mergeQueue and HTTPServer")).toMatch(/\bHTTP\b.*\bServer\b/s);
    expect(orgIndexText("每个迁移")).toContain("迁移");
    expect(orgIndexText("plain words")).toBe("plain words");
  });

  it("quotes every term", () => {
    expect(orgMatchQuery('say "hi" OR x*')).toBe('"say"* OR "hi"* OR "or"* OR "x"*');
    expect(orgMatchQuery("迁移测试")).toBe('"迁移" OR "移测" OR "测试"');
    expect(orgMatchQuery("!!! ---")).toBeUndefined();
  });
});
