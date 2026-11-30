/**
 * Brings the Brain in line with the tree (ORG-185): finishes the memory steps
 * of landings a crash cut short, and follows the user's own checkpoint
 * restores. Runs before every run and when the user restores a checkpoint.
 * A landing is never re-applied here, and nothing here can stop a run.
 */

import { createHash } from "node:crypto";

import { forRepo, repoIds, type Department } from "./department";
import { listLandingRecords, recordPaths, updateLandingRecord, type LandingRecord } from "./landings";
import { hasRevertJournal } from "./revertJournal";
import { readJournal } from "./landingJournal";
import { runLibrarian } from "./rituals/librarian";
import { withTreeLock } from "./treeLock";
import { settleLanding, settleUndone, treeStanding } from "./work";

export interface WorkReconcileResult {
  offTree: string[];
  backOnTree: string[];
  librarian: string[];
}

/** Librarian sessions one run may catch up on. */
const MAX_LIBRARIAN_CATCH_UP = 5;
const LANDED: ReadonlySet<string> = new Set(["landed", "accepted", "done"]);

export async function reconcileWork(root: Department, options: { librarian?: boolean } = {}): Promise<WorkReconcileResult> {
  const out: WorkReconcileResult = { offTree: [], backOnTree: [], librarian: [] };
  for (const repo of [undefined, ...repoIds(root)]) {
    const dep = forRepo(root, repo);
    try {
      await withTreeLock(dep, () => followTree(dep, out));
    } catch (error) {
      root.log(`work records not checked against the tree: ${error instanceof Error ? error.message : String(error)}`);
    }
  }
  // After every repo's status is known: a ticket is dead only when all of it is.
  for (const repo of [undefined, ...repoIds(root)]) {
    const dep = forRepo(root, repo);
    for (const r of listLandingRecords(dep)) {
      await (r.work?.status === "live" ? settleLanding(dep, r) : settleUndone(dep, r)).catch(() => undefined);
    }
    if (options.librarian && dep.memory?.write) {
      for (const r of listLandingRecords(dep).filter((x) => x.work?.status === "live" && !x.work.steps.librarian).slice(-MAX_LIBRARIAN_CATCH_UP)) {
        const ticket = await root.store.get("ticket", r.ticketId).catch(() => undefined);
        if (ticket && LANDED.has(ticket.state)) {
          await runLibrarian(root, { ticketId: r.ticketId, trigger: "landed", checkpointId: r.checkpointId }).catch(() => undefined);
          out.librarian.push(r.ticketId);
        }
      }
    }
  }
  return out;
}

async function followTree(dep: Department, out: WorkReconcileResult): Promise<void> {
  // A half-written land or revert is not a state the user chose.
  if (hasRevertJournal(dep) || readJournal(dep)) {
    return;
  }
  const records = listLandingRecords(dep);
  const tracked = records.filter((r) => r.work && r.work.status !== "reverted");
  if (!tracked.length) {
    return;
  }
  const hashes = new Map<string, string | undefined>();
  for (const p of recordPaths(records)) {
    const text = await dep.lander.read(p);
    hashes.set(p, text === undefined ? undefined : createHash("sha256").update(text).digest("hex"));
  }
  const standing = treeStanding(records, hashes);
  for (const r of tracked) {
    const now = standing.get(r.crId);
    if (r.work!.status === "live" && now === "gone") {
      setStatus(dep, r, "off_tree");
      out.offTree.push(r.crId);
      dep.log(`${r.crId}: no longer on the tree (a checkpoint was restored); what it recorded about the code is closed`);
    } else if (r.work!.status === "off_tree" && now === "there") {
      await backOnTree(dep, r);
      out.backOnTree.push(r.crId);
      dep.log(`${r.crId}: back on the tree`);
    }
  }
}

function setStatus(dep: Department, r: LandingRecord, status: "off_tree"): void {
  updateLandingRecord(dep, r, (x) => ({ ...x, work: { ...x.work!, status, reason: "a checkpoint from before this landing was restored" } }));
}

async function backOnTree(dep: Department, r: LandingRecord): Promise<void> {
  const rows = r.work!.memoriesMade.filter((m) => m.closed?.by === "off_tree").map((m) => ({ id: m.id, closedAt: m.closed!.at }));
  if (rows.length) {
    if (!dep.memory?.reopenState) {
      return;
    }
    const reason = `${r.crId} is back on the tree`;
    const reopened = new Set(await dep.memory.reopenState(rows, reason));
    for (const m of r.work!.memoriesMade) {
      if (m.replaces && reopened.has(m.id)) {
        await dep.memory.supersede?.(m.replaces, m.id, reason).catch(() => false);
      }
    }
  }
  updateLandingRecord(dep, r, (x) => ({
    ...x,
    work: {
      ...x.work!,
      status: "live",
      reason: undefined,
      memoriesMade: x.work!.memoriesMade.map((m) => (m.closed?.by === "off_tree" ? { ...m, closed: undefined } : m)),
    },
  }));
}
