/**
 * Crash-safe landing (ORG-158).
 *
 * A land writes several files and then several rows. Before the first file is
 * written the merge queue records the intent, with every file's text before
 * and after, in `<org dir>/landing-journal[-<repo>].json` (0600). The journal
 * goes away when the rows are written. A journal found at the start of a run
 * means a process died in between; `recoverLandings` settles it from the bytes
 * on the tree, never from a guess:
 *
 *  - every file is as the land wanted it → the land finished; write the rows.
 *  - every file is before or after → half written; put the `before` text back
 *    (only over files still exactly as the land wrote them) and bounce.
 *  - any file is something else (edited since), or was not recorded → touch
 *    nothing; bounce, and tell the CEO which files and which checkpoint.
 */

import fs from "node:fs";
import path from "node:path";

import type { SoulOracle } from "../context/soul/oracleVerdict";
import { forRepo, repoIds, seatsWithRole, type Department } from "./department";
import { writeLandingRecord, listLandingRecords } from "./landings";
import { actorFor, setChangeRequestState } from "./stages/common";
import { withTreeLock } from "./treeLock";
import { CEO_SEAT_ID, ORG_SCHEMA_VERSIONS, type Memo } from "./types";
import { transitionTicket } from "./workflow";

export interface JournalFile {
  path: string;
  before?: string;
  after?: string;
  binary?: boolean;
}

export interface LandingJournal {
  version: 1;
  checkpointId: string;
  at: number;
  changes: { crId: string; ticketId: string; files: JournalFile[] }[];
  runs: SoulOracle[];
}

type JournalDep = Pick<Department, "store"> & { repo?: string };

export function journalPath(dep: JournalDep): string {
  return path.join(path.dirname(dep.store.info.path), dep.repo ? `landing-journal-${dep.repo}.json` : "landing-journal.json");
}

/** Durable before the first write. */
export function writeJournal(dep: JournalDep, journal: LandingJournal): void {
  writeJsonDurable(journalPath(dep), journal);
}

/** fsynced, then renamed into place (0600). */
export function writeJsonDurable(file: string, value: unknown): void {
  const tmp = `${file}.tmp`;
  const fd = fs.openSync(tmp, "w", 0o600);
  try {
    fs.writeSync(fd, JSON.stringify(value));
    fs.fsyncSync(fd);
  } finally {
    fs.closeSync(fd);
  }
  fs.renameSync(tmp, file);
}

export function clearJournal(dep: JournalDep): void {
  fs.rmSync(journalPath(dep), { force: true });
}

export function readJournal(dep: JournalDep): LandingJournal | undefined {
  try {
    const j = JSON.parse(fs.readFileSync(journalPath(dep), "utf8")) as LandingJournal;
    return j.version === 1 && Array.isArray(j.changes) ? j : undefined;
  } catch {
    return undefined;
  }
}

export interface LandingRecovery {
  repo?: string;
  outcome: "finished" | "undone" | "left";
  tickets: string[];
  reason: string;
}

/** Settle every land a crash interrupted, in every repo. Called before a run drives anything. */
export async function recoverLandings(root: Department): Promise<LandingRecovery[]> {
  const out: LandingRecovery[] = [];
  for (const repo of [undefined, ...repoIds(root)]) {
    const dep = forRepo(root, repo);
    const r = await withTreeLock(dep, () => recoverRepo(dep));
    if (r) {
      out.push(r);
    }
  }
  // `landing` with no journal at all (an older version, a deleted file): nothing to prove either way.
  const stuck = (await root.store.list("ticket", { states: ["landing"] })).rows;
  for (const t of stuck) {
    await bounce(forRepo(root, t.repo), t.id, "the land was interrupted and left no record; check the tree against the workspace checkpoints");
    out.push({ repo: t.repo, outcome: "left", tickets: [t.id], reason: "no landing journal" });
  }
  for (const r of out) {
    root.log(`interrupted land of ${r.tickets.join(", ")}: ${r.outcome} (${r.reason})`);
    if (r.outcome === "left") {
      await tellCeo(root, r);
    }
  }
  return out;
}

/** @internal The merge queue calls this with the tree lock held. */
export async function recoverRepo(dep: Department): Promise<LandingRecovery | undefined> {
  const journal = readJournal(dep);
  if (!journal) {
    return undefined;
  }
  const tickets = journal.changes.map((c) => c.ticketId);
  // Final text per path over the batch, and the text under the first change to it.
  const want = new Map<string, { before?: string; after?: string; binary: boolean }>();
  for (const c of journal.changes) {
    for (const f of c.files) {
      const first = want.get(f.path);
      want.set(f.path, { before: first ? first.before : f.before, after: f.after, binary: Boolean(f.binary || first?.binary) });
    }
  }
  const done: string[] = [];
  const undone: string[] = [];
  const foreign: string[] = [];
  for (const [p, w] of want) {
    const now = await dep.lander.read(p);
    if (w.binary) {
      foreign.push(`${p} (binary)`);
    } else if (now === w.after) {
      done.push(p);
    } else if (now === w.before) {
      undone.push(p);
    } else {
      foreign.push(p);
    }
  }
  let result: LandingRecovery;
  const states = await Promise.all(tickets.map(async (id) => (await dep.store.get("ticket", id))?.state));
  const rowsStarted = states.some((s) => s !== undefined && LANDED.has(s));
  // Already sent back (a failed write whose restore failed too): the land is not wanted any more.
  const voided = states.every((s) => s !== undefined && s !== "landing" && s !== "queued" && !LANDED.has(s));
  if (voided && !foreign.length && !done.length) {
    clearJournal(dep);
    return undefined;
  }
  if (!voided && ((!foreign.length && !undone.length) || (rowsStarted && !undone.length))) {
    await finish(dep, journal);
    result = { repo: dep.repo, outcome: "finished", tickets, reason: "every file was written before the interruption" };
  } else if (foreign.length) {
    for (const t of tickets) {
      await bounce(dep, t, `the land was interrupted, and ${foreign.join(", ")} is neither the text before it nor the text it wrote; nothing was touched (checkpoint ${journal.checkpointId})`);
    }
    result = { repo: dep.repo, outcome: "left", tickets, reason: `${foreign.join(", ")} changed since; workspace checkpoint ${journal.checkpointId} is the tree before the land${done.length ? `; written by the land: ${done.join(", ")}` : ""}` };
  } else {
    const written = done.length ? await dep.lander.write(new Map(done.map((p) => [p, want.get(p)!.before]))) : { ok: true };
    if (!written.ok) {
      // Keep the journal: the next run tries again.
      return { repo: dep.repo, outcome: "left", tickets, reason: `could not undo the half-written land: ${written.message ?? "write failed"}` };
    }
    for (const t of tickets) {
      await bounce(dep, t, done.length ? `the land was interrupted half way; ${done.length} file(s) were put back` : "the land was interrupted before it wrote anything");
    }
    result = { repo: dep.repo, outcome: "undone", tickets, reason: done.length ? `put back ${done.join(", ")}` : "nothing had been written" };
  }
  clearJournal(dep);
  return result;
}

const LANDED: ReadonlySet<string> = new Set(["landed", "accepted", "done"]);

/** The rows `landVerified` writes after the files; skips the ones already there. */
async function finish(dep: Department, journal: LandingJournal): Promise<void> {
  const release = seatsWithRole(dep.chart, "release")[0];
  if (!release) {
    throw new Error("no Release seat to finish the interrupted land");
  }
  const actor = actorFor(dep, release.seat.id);
  const recorded = new Set(listLandingRecords(dep).filter((r) => r.checkpointId === journal.checkpointId).map((r) => r.crId));
  for (const c of journal.changes) {
    const ticket = await dep.store.get("ticket", c.ticketId);
    const cr = await dep.store.get("changeRequest", c.crId);
    if (!ticket || !cr) {
      continue;
    }
    if (!recorded.has(c.crId)) {
      writeLandingRecord(dep, { crId: c.crId, ticketId: c.ticketId, checkpointId: journal.checkpointId, at: journal.at, batch: journal.changes.map((x) => x.ticketId), files: c.files });
    }
    if (cr.state !== "landed") {
      await setChangeRequestState(dep, cr, "landed", actor.seat, { oracles: [...cr.oracles, ...journal.runs].slice(-20) });
    }
    let state = ticket.state;
    if (state === "queued") {
      state = (await transitionTicket(dep.store, dep.env, { ticketId: c.ticketId, to: "landing", actor, reason: `checkpoint ${journal.checkpointId}`, now: dep.now() })).state;
    }
    if (state === "landing") {
      await transitionTicket(dep.store, dep.env, { ticketId: c.ticketId, to: "landed", actor, reason: `${c.crId} landed at checkpoint ${journal.checkpointId} (finished after an interruption)`, now: dep.now() });
    }
  }
}

async function bounce(dep: Department, ticketId: string, reason: string): Promise<void> {
  const release = seatsWithRole(dep.chart, "release")[0];
  const ticket = await dep.store.get("ticket", ticketId);
  // A ticket still `queued` lost nothing: its approval holds, and the queue lands it again.
  if (!release || !ticket || ticket.state !== "landing") {
    return;
  }
  const cr = (await dep.store.list("changeRequest")).rows.filter((c) => c.ticketId === ticketId && c.state !== "landed" && c.state !== "abandoned").sort((x, y) => y.updatedAt - x.updatedAt)[0];
  if (cr) {
    await setChangeRequestState(dep, cr, "bounced", release.seat.id);
  }
  await transitionTicket(dep.store, dep.env, { ticketId, to: "in_progress", actor: actorFor(dep, release.seat.id), reason: reason.slice(0, 1_000), now: dep.now() });
}

async function tellCeo(dep: Department, r: LandingRecovery): Promise<void> {
  const release = seatsWithRole(dep.chart, "release")[0];
  const memo: Memo = {
    schemaVersion: ORG_SCHEMA_VERSIONS.memo as 1,
    id: await dep.store.nextId("memo"),
    from: release?.seat.id ?? "head-of-engineering",
    to: { kind: "seat", seat: CEO_SEAT_ID },
    subject: `Interrupted land: ${r.tickets.join(", ")}`.slice(0, 200),
    body: `Knox stopped while landing ${r.tickets.join(", ")}${r.repo ? ` in ${r.repo}` : ""}, and the result could not be settled from the files: ${r.reason}.\n\nNo file was changed by the recovery. Check these files before continuing the epic.`,
    links: r.tickets.slice(0, 50),
    createdAt: dep.now(),
  };
  await dep.store.put("memo", memo, { actor: memo.from, reason: "interrupted land" }).catch(() => undefined);
}
