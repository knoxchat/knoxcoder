/**
 * The work record's life (ORG-183 … ORG-186): what a landing owes the Brain
 * and the recipe store, and what undoing it takes back
 * (`docs/org/memory-checkpoint.md`, sections 1, 4, and 6).
 *
 * Every step is idempotent per landing and recorded on the landing itself,
 * so a crash in between is finished by the next run (`workReconcile.ts`).
 * None of it is a gate (contract I-14): a failing Brain leaves steps open,
 * never a ticket stopped.
 */

import type { SoulOracle } from "../context/soul/oracleVerdict";
import { forRepo, repoIds, type Department } from "./department";
import { listLandingRecords, updateLandingRecord, type LandingMemory, type LandingRecord, type LandingWork } from "./landings";
import { ticketMemoryQuery } from "./memory";
import type { Review } from "./types";

/** Built before the record is written: what the org store knows about this landing. */
export async function buildWork(dep: Pick<Department, "store">, input: { crId: string; ticketId: string; runs: readonly SoulOracle[]; at: number }): Promise<LandingWork | undefined> {
  const cr = await dep.store.get("changeRequest", input.crId);
  const ticket = await dep.store.get("ticket", input.ticketId);
  if (!cr || !ticket) {
    return undefined;
  }
  const reviews: Review[] = (await dep.store.list("review")).rows;
  const ledger = (await dep.store.list("ledger")).rows.filter((l) => l.ticketId === ticket.id && l.memory);
  const oracle = input.runs.at(-1);
  const union = (key: "injected" | "cited") => [...new Set(ledger.flatMap((l) => l.memory![key]))];
  return {
    ...(ticket.epicId ? { epicId: ticket.epicId } : {}),
    author: cr.author,
    reviewers: [...new Set(reviews.filter((r) => r.changeRequestId === cr.id && r.verdict === "approve" && r.diffHash === cr.headDiffHash).map((r) => r.reviewer))],
    base: cr.baseCommit,
    ...(oracle ? { oracle: { kind: oracle.kind, ...(oracle.command ? { command: oracle.command } : {}), at: input.at } } : {}),
    memoriesUsed: { injected: union("injected"), cited: union("cited") },
    memoriesMade: [],
    ...(cr.recipeId ? { recipe: { id: cr.recipeId, how: "replayed" as const } } : {}),
    status: "live",
    steps: {},
  };
}

function patchWork(dep: Department, record: LandingRecord, change: (w: LandingWork) => LandingWork): LandingRecord {
  return updateLandingRecord(dep, record, (r) => (r.work ? { ...r, work: change(r.work) } : r)) ?? record;
}

function done(dep: Department, record: LandingRecord, steps: LandingWork["steps"], extra: Partial<LandingWork> = {}): LandingRecord {
  return patchWork(dep, record, (w) => ({ ...w, ...extra, steps: { ...w.steps, ...steps } }));
}

/** The record of one change request, in whichever repo it landed. */
export function findRecord(dep: Department, match: (r: LandingRecord) => boolean): { dep: Department; record: LandingRecord } | undefined {
  for (const repo of [undefined, ...repoIds(forRepo(dep, undefined))]) {
    const scoped = forRepo(dep, repo);
    const record = listLandingRecords(scoped).filter(match).at(-1);
    if (record) {
      return { dep: scoped, record };
    }
  }
  return undefined;
}

/** Tickets with no landing left on the tree: their `state` rows no longer stand. */
export function deadTickets(dep: Department): string[] {
  const live = new Map<string, boolean>();
  for (const repo of [undefined, ...repoIds(forRepo(dep, undefined))]) {
    for (const r of listLandingRecords(forRepo(dep, repo))) {
      const here = !r.work || r.work.status === "live";
      live.set(r.ticketId, here || live.get(r.ticketId) === true);
    }
  }
  return [...live].filter(([, here]) => !here).map(([id]) => id);
}

/** Ids of the facts filed by landings that are on the tree. */
function liveMemories(dep: Department): string[] {
  return [undefined, ...repoIds(forRepo(dep, undefined))].flatMap((repo) =>
    listLandingRecords(forRepo(dep, repo)).flatMap((r) => (r.work?.status === "live" ? r.work.memoriesMade.filter((m) => !m.closed).map((m) => m.id) : [])),
  );
}

/** Steps a landing owes: pointer leaf, attribution, recipe candidate. */
export async function settleLanding(dep: Department, record: LandingRecord): Promise<LandingRecord> {
  let r = record;
  const work = r.work;
  if (!work || work.status !== "live") {
    return r;
  }
  const memory = dep.memory;
  if (!work.steps.indexed && memory?.indexLanding) {
    try {
      // One leaf per checkpoint, so a batch shares it.
      const batch = listLandingRecords(dep).filter((x) => x.checkpointId === r.checkpointId);
      const titles: string[] = [];
      for (const id of [...new Set(batch.map((x) => x.ticketId))]) {
        titles.push(`${id} ${(await dep.store.get("ticket", id))?.title ?? ""}`.trim());
      }
      await memory.indexLanding({ checkpointId: r.checkpointId, label: titles.join("; "), files: [...new Set(batch.flatMap((x) => Object.keys(x.files)))] });
      r = done(dep, r, { indexed: true });
    } catch {
      // open: the next run tries again
    }
  }
  if (!work.steps.credited && memory?.credit) {
    try {
      await memory.credit({ crId: r.crId, ...work.memoriesUsed });
      r = done(dep, r, { credited: true });
    } catch {
      // open
    }
  }
  // Captured at most once: a step that started and did not finish is dropped,
  // because counting one pass twice could promote a recipe on one success.
  if (!work.steps.recipe && !dep.repo && dep.recipes?.capture) {
    const files = Object.entries(r.files);
    if (work.recipe || !work.oracle || files.some(([, f]) => f.omitted)) {
      return done(dep, r, { recipe: "done" });
    }
    const ticket = await dep.store.get("ticket", r.ticketId);
    if (!ticket) {
      return r;
    }
    r = done(dep, r, { recipe: "started" });
    try {
      const captured = await dep.recipes.capture({
        intent: ticketMemoryQuery(ticket),
        checkpointId: r.checkpointId,
        files: files.map(([path, f]) => ({ path, before: f.before, after: f.after })),
        oracle: { kind: work.oracle.kind as SoulOracle["kind"], passed: true, ...(work.oracle.command ? { command: work.oracle.command } : {}) },
      });
      r = done(dep, r, { recipe: "done" }, "id" in captured ? { recipe: captured } : {});
      dep.log(`${r.crId}: ${"id" in captured ? `recipe ${captured.how} (${captured.id.slice(0, 12)})` : `no recipe (${captured.skipped})`}`);
    } catch (error) {
      dep.log(`${r.crId}: no recipe (${error instanceof Error ? error.message : String(error)})`);
    }
  }
  return r;
}

async function closeStates(dep: Department, record: LandingRecord, by: "reverted" | "off_tree", reason: string): Promise<boolean> {
  const made = record.work?.memoriesMade.filter((m) => m.kind === "state") ?? [];
  if (!made.length) {
    return true;
  }
  if (!dep.memory?.closeState) {
    return false;
  }
  const closed = new Map((await dep.memory.closeState({ ids: made.map((m) => m.id), deadTickets: deadTickets(dep), reason })).map((c) => [c.id, c.closedAt]));
  if (closed.size) {
    // A fact the undone landing replaced is true again, unless its own landing is gone too.
    const standing = new Set(liveMemories(dep));
    for (const m of made) {
      if (m.replaces && closed.has(m.id) && standing.has(m.replaces)) {
        await dep.memory.unsupersede?.(m.replaces, m.id, reason).catch(() => false);
      }
    }
    patchWork(dep, record, (w) => ({ ...w, memoriesMade: w.memoriesMade.map((m) => (closed.has(m.id) && m.kind === "state" ? { ...m, closed: { at: closed.get(m.id)!, by } } : m)) }));
  }
  return true;
}

/** What an undone landing takes back. Safe to run again: the Brain may have been rewound since. */
export async function settleUndone(dep: Department, record: LandingRecord): Promise<void> {
  const work = record.work;
  if (!work || work.status === "live") {
    return;
  }
  const reason = work.reason ?? work.status;
  let ok = await closeStates(dep, record, work.status, reason).catch(() => false);
  if (work.status === "reverted" && !work.steps.undone) {
    try {
      await dep.memory?.withdrawCredit?.(record.crId);
      if (work.recipe) {
        await dep.recipes?.undo?.(work.recipe);
      }
    } catch {
      ok = false;
    }
    if (ok) {
      done(dep, record, { undone: true });
    }
  }
}

/** The Department reverted this landing (on-call, or a linked landing that came apart). Never throws. */
export async function landingReverted(dep: Department, crId: string, reason: string): Promise<void> {
  try {
    const found = findRecord(dep, (r) => r.crId === crId);
    if (!found?.record.work) {
      return;
    }
    const record = patchWork(found.dep, found.record, (w) => (w.status === "reverted" ? w : { ...w, status: "reverted", reason: reason.slice(0, 500) }));
    await settleUndone(found.dep, record);
  } catch (error) {
    dep.log(`${crId}: the memory of a reverted landing was not corrected yet (${error instanceof Error ? error.message : String(error)})`);
  }
}

/** What the Librarian filed from a landing. Rows filed after its undo close at once. */
export async function recordMade(dep: Department, ticketId: string, made: readonly LandingMemory[]): Promise<void> {
  const found = findRecord(dep, (r) => r.ticketId === ticketId);
  if (!found?.record.work) {
    return;
  }
  const record = patchWork(found.dep, found.record, (w) => ({
    ...w,
    memoriesMade: [...w.memoriesMade, ...made.filter((m) => !w.memoriesMade.some((x) => x.id === m.id))],
    steps: { ...w.steps, librarian: true },
  }));
  if (record.work!.status !== "live") {
    await settleUndone(found.dep, record).catch(() => undefined);
  }
}

// ---------------------------------------------------------------------------
// Where the tree stands (pure)

/**
 * For every path the records touched, its history is before₁, after₁,
 * before₂, after₂, … in landing order. Where the tree's hash sits in that
 * history says which landings it contains; a hash that is nowhere in it (the
 * user's own edits) says nothing. A state that occurs twice counts as its
 * latest occurrence, so doubt always keeps a landing live.
 *
 * `gone`: every path is at a state from before the landing.
 * `there`: no path is, and at least one is known to contain it.
 */
export function treeStanding(records: readonly LandingRecord[], hashOf: ReadonlyMap<string, string | undefined>): Map<string, "gone" | "there" | "unknown"> {
  const history = new Map<string, { crId: string; sha?: string }[]>();
  for (const r of [...records].sort((a, b) => a.seq - b.seq)) {
    for (const [p, f] of Object.entries(r.files)) {
      const states = history.get(p) ?? [];
      states.push({ crId: "", sha: f.beforeSha }, { crId: r.crId, sha: f.afterSha });
      history.set(p, states);
    }
  }
  const out = new Map<string, "gone" | "there" | "unknown">();
  for (const r of records) {
    let gone = 0;
    let there = 0;
    let changed = 0;
    for (const [p, f] of Object.entries(r.files)) {
      if (f.beforeSha === f.afterSha) {
        continue;
      }
      changed++;
      const states = history.get(p)!;
      const now = hashOf.get(p);
      const at = states.map((s) => s.sha).lastIndexOf(now);
      if (at >= 0) {
        if (at < states.findIndex((s) => s.crId === r.crId)) {
          gone++;
        } else {
          there++;
        }
      }
    }
    out.set(r.crId, changed > 0 && gone === changed ? "gone" : gone === 0 && there > 0 ? "there" : "unknown");
  }
  return out;
}
