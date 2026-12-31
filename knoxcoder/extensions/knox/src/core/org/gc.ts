/**
 * Department GC (ORG-123): what can go without losing evidence.
 *
 *  - Ticket worktrees of done / cancelled tickets (`TicketWorktreeManager.gc`).
 *  - Patch files no change request points at any more: every new head
 *    writes `CR-n-<hash12>.patch`, so a ticket reviewed three times leaves
 *    two superseded files. The current head of every change request stays,
 *    whatever its state (release notes, on-call, and audits read them).
 *  - Free pages in org.sqlite (`OrgStore.compact`). The event log is
 *    append-only and is never pruned here.
 *
 * Landing records cap themselves (`MAX_LANDING_RECORDS`).
 */

import fs from "node:fs";
import path from "node:path";

import type { Department } from "./department";
import { LANDED_ROUNDS_KEPT } from "./rounds";

export interface OrgGcResult {
  worktrees: string[];
  patches: string[];
  bytesBefore: number;
  bytesAfter: number;
  freePages: number;
}

const fileSize = (p: string) => {
  try {
    return fs.statSync(p).size;
  } catch {
    return 0;
  }
};

/** org.sqlite plus its WAL, in bytes. */
export function orgStoreBytes(storePath: string): number {
  return fileSize(storePath) + fileSize(`${storePath}-wal`);
}

export async function gcDepartment(dep: Pick<Department, "store" | "worktrees" | "rounds">): Promise<OrgGcResult> {
  const bytesBefore = orgStoreBytes(dep.store.info.path);
  // ORG-193: before the trees, so the content only old rounds named goes with them.
  if (dep.rounds) {
    const landed = new Set((await dep.store.list("changeRequest", { states: ["landed"] })).rows.map((c) => c.ticketId));
    for (const t of (await dep.store.list("ticket", { states: ["landed", "accepted", "done", "cancelled"] })).rows) {
      dep.rounds.trim(t.id, landed.has(t.id) ? LANDED_ROUNDS_KEPT : t.state === "cancelled" ? 0 : Infinity);
    }
  }
  const worktrees = await dep.worktrees.gc(dep.store);
  const dir = path.join(path.dirname(dep.store.info.path), "patches");
  const live = new Set(
    (await dep.store.list("changeRequest")).rows.map((c) => c.patchPath).filter((p): p is string => Boolean(p)).map((p) => path.resolve(p)),
  );
  const patches: string[] = [];
  let names: string[] = [];
  try {
    names = fs.readdirSync(dir);
  } catch {
    names = [];
  }
  for (const name of names) {
    const abs = path.resolve(dir, name);
    if (/^CR-\d+-[0-9a-f]{12}\.patch$/.test(name) && !live.has(abs)) {
      fs.rmSync(abs, { force: true });
      patches.push(name);
    }
  }
  const { freePages } = await dep.store.compact();
  return { worktrees, patches: patches.sort(), bytesBefore, bytesAfter: orgStoreBytes(dep.store.info.path), freePages };
}
