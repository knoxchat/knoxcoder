/**
 * Finish the revert a crash interrupted (ORG-163). Called before a run drives
 * anything and before on-call looks at a red build; until it has settled the
 * journal, the merge queue and on-call write nothing to that tree.
 */

import { forRepo, repoIds, seatsWithRole, type Department } from "./department";
import { recordEpicUndo } from "./epicUndo";
import { finishLinkedRevert } from "./multiRepo";
import { finishOnCallRevert } from "./oncall";
import { clearRevertJournal, hasRevertJournal, readRevertJournal, settleRevert, type RevertJournal } from "./revertJournal";
import { withTreeLock } from "./treeLock";
import { CEO_SEAT_ID, ORG_SCHEMA_VERSIONS, type Memo } from "./types";

export interface RevertRecovery {
  repo?: string;
  ticketId?: string;
  outcome: "finished" | "not_started" | "left";
  reason: string;
}

export async function recoverReverts(root: Department): Promise<RevertRecovery[]> {
  const out: RevertRecovery[] = [];
  for (const repo of [undefined, ...repoIds(root)]) {
    const dep = forRepo(root, repo);
    if (!hasRevertJournal(dep)) {
      continue;
    }
    const r = await withTreeLock(dep, () => recoverRepo(root, dep));
    if (!r) {
      continue;
    }
    out.push(r);
    root.log(`interrupted revert${r.ticketId ? ` of ${r.ticketId}` : ""}: ${r.outcome} (${r.reason})`);
    if (r.outcome !== "finished") {
      await tellCeo(root, r).catch(() => undefined);
    }
  }
  return out;
}

async function recoverRepo(root: Department, dep: Department): Promise<RevertRecovery | undefined> {
  if (!hasRevertJournal(dep)) {
    return undefined; // settled while this waited for the lock
  }
  const journal = readRevertJournal(dep);
  if (!journal) {
    clearRevertJournal(dep);
    return { repo: dep.repo, outcome: "left", reason: "the revert journal could not be read; check the tree against the workspace checkpoints" };
  }
  const base = { repo: dep.repo, ticketId: journal.ticketId };
  // Rows already started: the revert was on the tree. What the files hold now is the user's business.
  if (await rowsStarted(dep, journal)) {
    await finishRows(root, dep, journal);
    clearRevertJournal(dep);
    return { ...base, outcome: "finished", reason: "the records were completed" };
  }
  const settled = await settleRevert(dep, journal);
  switch (settled.kind) {
    case "write_failed":
      // Keep the journal: the next run tries again.
      return { ...base, outcome: "left", reason: `could not write the rest of the revert (${settled.message}); checkpoint ${journal.checkpointId} is the tree before it` };
    case "foreign":
      clearRevertJournal(dep);
      return {
        ...base,
        outcome: "left",
        reason: `${settled.paths.join(", ")} changed since; nothing was touched. Checkpoint ${journal.checkpointId} is the tree before the revert${settled.written.length ? `; already reverted: ${settled.written.join(", ")}` : ""}`,
      };
    case "not_started":
      clearRevertJournal(dep);
      return {
        ...base,
        outcome: "not_started",
        reason:
          journal.cause.kind === "oncall"
            ? `no file was reverted; ${journal.cause.incidentId} stays open and ${journal.ticketId} is still on the tree`
            : journal.cause.kind === "epic"
            ? `no file was reverted; ${journal.cause.epicId} is still on the tree`
            : `no file was reverted; ${journal.ticketId} is still on the tree without ${journal.cause.culprit}, which it was to land with`,
      };
    default:
      await finishRows(root, dep, journal);
      clearRevertJournal(dep);
      return { ...base, outcome: "finished", reason: settled.completed.length ? `wrote the rest: ${settled.completed.join(", ")}` : "every file was already reverted" };
  }
}

async function rowsStarted(dep: Department, journal: RevertJournal): Promise<boolean> {
  return (await dep.store.list("incident")).rows.some((i) => i.revertCheckpointId === journal.checkpointId && (i.culprit === journal.ticketId || (journal.cause.kind === "epic" && journal.cause.landings.some((l) => l.ticketId === i.culprit))));
}

async function finishRows(root: Department, dep: Department, journal: RevertJournal): Promise<void> {
  if (journal.cause.kind === "oncall") {
    await finishOnCallRevert(dep, journal);
    return;
  }
  if (journal.cause.kind === "epic") {
    await recordEpicUndo(root, journal);
    return;
  }
  await finishLinkedRevert(root, dep, journal);
}

async function tellCeo(dep: Department, r: RevertRecovery): Promise<void> {
  const from = (seatsWithRole(dep.chart, "sre")[0] ?? seatsWithRole(dep.chart, "head-of-engineering")[0])?.seat.id ?? "head-of-engineering";
  const memo: Memo = {
    schemaVersion: ORG_SCHEMA_VERSIONS.memo as 1,
    id: await dep.store.nextId("memo"),
    from,
    to: { kind: "seat", seat: CEO_SEAT_ID },
    subject: `Interrupted revert${r.ticketId ? `: ${r.ticketId}` : ""}`.slice(0, 200),
    body: `Knox stopped while reverting ${r.ticketId ?? "a landing"}${r.repo ? ` in ${r.repo}` : ""}: ${r.reason}.`.slice(0, 16_000),
    links: r.ticketId ? [r.ticketId] : [],
    createdAt: dep.now(),
  };
  await dep.store.put("memo", memo, { actor: from, reason: "interrupted revert" });
}
