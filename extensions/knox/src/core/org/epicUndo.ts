/**
 * Undo an epic (ORG-195): the CEO takes a whole epic off the tree. Every
 * landing of the epic is reverted newest first by 3-way merge from its record
 * (`revertLandings`), so later edits by the user survive. All of it is proven
 * on queue trees before any file changes; a conflict or a red tree stops it
 * with nothing written. It lands under one checkpoint per repo, behind the
 * same revert journal as on-call, and every revert is an incident.
 */

import { forRepo, repoIds, seatsWithRole, type Department } from "./department";
import { listLandingRecords, recordPaths, revertLandings, type LandingRecord } from "./landings";
import { readJournal } from "./landingJournal";
import { clearRevertJournal, hasRevertJournal, writeRevertJournal, type RevertJournal } from "./revertJournal";
import { withTreeLock } from "./treeLock";
import { CEO_SEAT_ID, ORG_SCHEMA_VERSIONS, type Incident } from "./types";
import { landingReverted } from "./work";
import { transitionTicket } from "./workflow";

export interface EpicUndoResult {
  ok: boolean;
  reason?: string;
  /** Tickets whose landing was taken off the tree. */
  reverted: string[];
  checkpoints: string[];
}

/** Work that could still land on the tree under the undo. */
const IN_FLIGHT: ReadonlySet<string> = new Set(["ready", "in_progress", "in_review", "changes_requested", "approved", "qa", "security_review", "queued", "landing"]);

interface Plan {
  dep: Department;
  records: LandingRecord[];
  current: Map<string, string | undefined>;
  files: Map<string, string | undefined>;
}

const fail = (reason: string, extra: Partial<EpicUndoResult> = {}): EpicUndoResult => ({ ok: false, reason, reverted: [], checkpoints: [], ...extra });

export async function undoEpic(root: Department, epicId: string): Promise<EpicUndoResult> {
  const epic = await root.store.get("epic", epicId).catch(() => undefined);
  if (!epic) {
    return fail(`no epic ${epicId}`);
  }
  const tickets = (await root.store.list("ticket")).rows.filter((t) => t.epicId === epicId);
  const busy = tickets.filter((t) => IN_FLIGHT.has(t.state)).map((t) => t.id);
  if (busy.length) {
    return fail(`${busy.join(", ")} ${busy.length === 1 ? "is" : "are"} still in work; cancel or finish first`);
  }
  const deps = [undefined, ...repoIds(root)].map((r) => forRepo(root, r));
  // Every repo's tree is held for the whole undo, so nothing lands in between.
  const locked = (i: number): Promise<EpicUndoResult> => (i < deps.length ? withTreeLock(deps[i], () => locked(i + 1)) : run(root, epicId, deps));
  return locked(0);
}

async function run(root: Department, epicId: string, deps: readonly Department[]): Promise<EpicUndoResult> {
  const tickets = new Map((await root.store.list("ticket")).rows.map((t) => [t.id, t]));
  const plans: Plan[] = [];
  const known = new Set<string>();
  for (const dep of deps) {
    if (hasRevertJournal(dep) || readJournal(dep)) {
      return fail("an interrupted land or revert is not settled yet; continue the department's work first");
    }
    const all = listLandingRecords(dep).filter((r) => tickets.get(r.ticketId)?.epicId === epicId);
    all.forEach((r) => known.add(r.crId));
    const records = all.filter((r) => (r.work ? r.work.status === "live" : tickets.get(r.ticketId)?.state !== "cancelled"));
    if (!records.length) {
      continue;
    }
    const current = new Map<string, string | undefined>();
    for (const p of recordPaths(records)) {
      current.set(p, await dep.lander.read(p));
    }
    const undo = revertLandings(records, current);
    if (!undo.ok) {
      return fail(`cannot undo ${undo.path}: ${undo.reason}. Nothing was changed.`);
    }
    plans.push({ dep, records, current, files: undo.files });
  }
  const lost = (await root.store.list("changeRequest", { states: ["landed"] })).rows.filter((c) => tickets.get(c.ticketId)?.epicId === epicId && !known.has(c.id));
  if (lost.length) {
    return fail(`no landing record for ${lost.map((c) => c.ticketId).join(", ")} any more; restore a checkpoint by hand. Nothing was changed.`);
  }
  if (!plans.length) {
    return fail(`${epicId} has nothing on the tree`);
  }
  for (const p of plans) {
    const tree = await p.dep.lander.queueTree(`undo-${epicId}`);
    try {
      await tree.write(p.files);
      const v = await p.dep.verifier.verify(tree.target);
      if (!v.oracle?.passed) {
        return fail(`the tree without ${epicId} is ${v.oracle ? "red" : "not verifiable"}; nothing was changed.\n${v.output.slice(-1_500)}`);
      }
    } finally {
      await tree.dispose().catch(() => undefined);
    }
  }
  const out: EpicUndoResult = { ok: true, reverted: [], checkpoints: [] };
  for (const p of plans) {
    const ids = [...new Set(p.records.map((r) => r.ticketId))];
    const checkpoint = await p.dep.lander.checkpoint(`Knox Department: undo ${epicId} (${ids.join(", ")})`, {
      paths: [...p.files.keys()],
      tags: [`epic:${epicId}`, ...ids.map((id) => `ticket:${id}`)],
    });
    if (checkpoint.problem !== undefined) {
      return fail(`${checkpoint.problem}; not undoing`, { reverted: out.reverted, checkpoints: out.checkpoints });
    }
    for (const [path, text] of p.current) {
      if ((await p.dep.lander.read(path)) !== text) {
        return fail(`${path} changed while the undo was verified; try again`, { reverted: out.reverted, checkpoints: out.checkpoints });
      }
    }
    const newest = p.records.at(-1)!;
    const journal: RevertJournal = {
      version: 1,
      checkpointId: checkpoint.id,
      at: root.now(),
      ticketId: newest.ticketId,
      crId: newest.crId,
      files: [],
      cause: { kind: "epic", epicId, landings: p.records.map(({ crId, ticketId }) => ({ crId, ticketId })) },
    };
    writeRevertJournal(p.dep, journal, p.current, p.files);
    const written = await p.dep.lander.write(p.files);
    if (!written.ok) {
      const restored = await p.dep.lander.restore(checkpoint.id, [...p.files].map(([path, after]) => ({ path, before: p.current.get(path), after })));
      clearRevertJournal(p.dep);
      return fail(`could not write the undo (${written.message ?? "error"}); ${restored.ok ? `restored checkpoint ${checkpoint.id}` : `RESTORE FAILED: ${restored.message ?? ""}`}`, { reverted: out.reverted, checkpoints: out.checkpoints });
    }
    await recordEpicUndo(root, journal);
    clearRevertJournal(p.dep);
    out.reverted.push(...ids);
    out.checkpoints.push(checkpoint.id);
  }
  return out;
}

/**
 * The rows of an undo that is on the tree. Each is written once, so this also
 * completes a run that died part way. Oldest first: the newest landing's
 * incident is the last row, and `rowsStarted` looks for any of them.
 */
export async function recordEpicUndo(root: Department, journal: RevertJournal): Promise<void> {
  if (journal.cause.kind !== "epic") {
    return;
  }
  const { epicId, landings } = journal.cause;
  const sre = seatsWithRole(root.chart, "sre")[0] ?? seatsWithRole(root.chart, "release")[0];
  for (const { crId, ticketId } of landings) {
    let incident = (await root.store.list("incident")).rows.find((i) => i.revertCheckpointId === journal.checkpointId && i.culprit === ticketId);
    if (!incident) {
      const now = root.now();
      const row: Incident = {
        schemaVersion: ORG_SCHEMA_VERSIONS.incident as 1,
        id: await root.store.nextId("incident"),
        trigger: `the CEO undid ${epicId}`,
        severity: "SEV3",
        // A decision, not a failure: no postmortem session and no fix ticket.
        state: "resolved",
        postmortem: { rootCause: `The CEO chose to undo ${epicId}. No defect was reported.`, actionItems: [] },
        suspects: [ticketId],
        culprit: ticketId,
        revertCheckpointId: journal.checkpointId,
        timeline: [{ at: now, summary: `${ticketId} (${crId}) taken off the tree at checkpoint ${journal.checkpointId}` }],
        createdAt: now,
        updatedAt: now,
      };
      incident = await root.store.put("incident", row, { actor: CEO_SEAT_ID, reason: `${epicId} undone` });
    }
    await landingReverted(root, crId, `${epicId} was undone (${incident.id})`);
    if (sre) {
      await transitionTicket(root.store, root.env, { ticketId, to: "cancelled", actor: { seat: sre.seat.id, role: sre.charter.role }, reason: `reverted by ${incident.id}: ${epicId} was undone`, now: root.now() }).catch(() => undefined);
    }
  }
  const epic = await root.store.get("epic", epicId);
  if (epic && epic.state !== "cancelled") {
    await root.store.put("epic", { ...epic, state: "cancelled", updatedAt: Math.max(root.now(), epic.updatedAt) }, { actor: CEO_SEAT_ID, reason: "undone" });
  }
}
