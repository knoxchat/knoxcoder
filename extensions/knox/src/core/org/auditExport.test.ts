import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { buildAuditExport, hmacKeyId, loadOrCreateOrgHmacKey, orgHmacKeyPath, verifyAuditExport, writeAuditExport, type AuditExport } from "./auditExport";
import { openOrgStore, type OrgStore } from "./store/orgStore";
import type { Memo } from "./types";

const WS = "/ws/audit";
let tmp: string;
let store: OrgStore;
let clock = 0;

beforeEach(async () => {
  tmp = fs.mkdtempSync(path.join(os.tmpdir(), "knox-org-audit-"));
  clock = 0;
  store = await openOrgStore({ workspaceDir: WS, globalDir: tmp, now: () => (clock += 10) });
  const memo = (n: number, body: string): Memo => ({ schemaVersion: 1, id: `MM-${n}`, from: "engineering-manager", to: { kind: "seat", seat: "ceo" }, subject: `s${n}`, body, links: [], createdAt: n });
  await store.put("memo", memo(1, "first"), { actor: "engineering-manager", reason: "plain" }); // at 10
  await store.put("memo", memo(2, "token ghp_abcdefghijklmnopqrstuvwxyz0123456789 leaked"), { actor: "engineering-manager", reason: "key=AKIAABCDEFGHIJKLMNOP" }); // at 20
  await store.put("memo", memo(3, "third"), { actor: "engineering-manager" }); // at 30
});
afterEach(async () => {
  await store.close();
  fs.rmSync(tmp, { recursive: true, force: true });
});

describe("audit export (ORG-105)", () => {
  it("exports a time range, redacted, with the chain links to check", async () => {
    const key = loadOrCreateOrgHmacKey(orgHmacKeyPath(tmp));
    const file = await buildAuditExport(store, { workspaceDir: WS, from: 15, to: 35, now: 99, key });
    expect(file.events.map((e) => [e.seq, e.id])).toEqual([
      [2, "MM-2"],
      [3, "MM-3"],
    ]);
    const text = JSON.stringify(file);
    expect(text).not.toContain("ghp_abcdefghijklmnopqrstuvwxyz0123456789");
    expect(text).not.toContain("AKIAABCDEFGHIJKLMNOP");
    expect(file.events[0]).toMatchObject({ reasonRedacted: true });
    expect(file.events[1].prevChain).toBe(file.events[0].chain);
    expect(file.hmacKeyId).toBe(hmacKeyId(key));
    expect(verifyAuditExport(text, { workspaceDir: WS, key })).toEqual({ ok: true, problems: [], signature: "verified", events: 2, unverifiableLinks: [2] });
  });

  it("refuses another project's file, and detects edits, a wrong HMAC, and a broken chain", async () => {
    const key = loadOrCreateOrgHmacKey(orgHmacKeyPath(tmp));
    const file = await buildAuditExport(store, { workspaceDir: WS, key });
    expect(verifyAuditExport(JSON.stringify(file), { workspaceDir: "/ws/other", key })).toMatchObject({ ok: false, problems: ["refused: the export belongs to another project"] });

    const edited: AuditExport = JSON.parse(JSON.stringify(file));
    edited.events[2].actor = "ceo";
    const r = verifyAuditExport(edited, { workspaceDir: WS, key });
    expect(r.ok).toBe(false);
    expect(r.problems).toEqual(expect.arrayContaining(["content digest mismatch: the file was changed after export", "#3: chain mismatch"]));

    const forged: AuditExport = { ...file, hmacSha256: "0".repeat(64) };
    expect(verifyAuditExport(forged, { workspaceDir: WS, key }).problems).toContain("HMAC mismatch");
    // Another machine's key: the HMAC is not checked, the digest and chain still are.
    expect(verifyAuditExport(file, { workspaceDir: WS, key: Buffer.alloc(32, 7) })).toMatchObject({ ok: true, signature: "other-key" });
    expect(verifyAuditExport("not json", { workspaceDir: WS })).toMatchObject({ ok: false, problems: ["not JSON"] });
  });

  it("writes a 0600 file next to the store and keeps one key", async () => {
    const a = await writeAuditExport(store, { workspaceDir: WS, globalDir: tmp, now: 1_700_000_000_000 });
    expect(a.events).toBe(3);
    expect(path.dirname(a.path)).toBe(path.join(path.dirname(store.info.path), "exports"));
    if (process.platform !== "win32") {
      expect(fs.statSync(a.path).mode & 0o777).toBe(0o600);
      expect(fs.statSync(orgHmacKeyPath(tmp)).mode & 0o777).toBe(0o600);
    }
    const key = fs.readFileSync(orgHmacKeyPath(tmp));
    expect(loadOrCreateOrgHmacKey(orgHmacKeyPath(tmp)).equals(key)).toBe(true);
    expect(verifyAuditExport(fs.readFileSync(a.path, "utf8"), { workspaceDir: WS, key })).toMatchObject({ ok: true, signature: "verified" });
  });
});
