/**
 * Merge queue (ORG-061): approved, tested change requests land one at a
 * time, in order, and the user's tree is green after every land.
 *
 * Order: priority (P0 first), then the time the ticket entered the queue.
 * One queue per org store (one per workspace), so parallel lanes from the
 * dispatcher cannot race each other onto the tree.
 *
 * For each change request:
 *  1. Prove the ticket worktree still holds the approved head (hash).
 *  2. Rebase: per file, 3-way merge (`recipes/merge3.ts`) of the worktree
 *     baseline (base), the user's tree now (current), and the approved
 *     head (result). Binary files are never merged as text: they land only
 *     when the tree has not moved under them.
 *  3. Integrate: put the rebased files on a fresh queue tree (a copy of the
 *     user's tree) and run the verify command there. The user's tree is not
 *     touched yet, so red costs nothing to undo.
 *  4. Land: checkpoint, `queued → landing`, write exactly the verified
 *     contents, `landing → landed`. A write failure restores the checkpoint.
 *
 * Batches (ORG-062): when several tickets wait, up to `batchSize` that
 * rebase cleanly on top of each other are integrated together and verified
 * once. Green lands them all under one checkpoint. Red bisects the batch by
 * prefix (each probe is one more verify, at most ⌈log2 n⌉) to find the first
 * change that turns the tree red: the green prefix lands, the culprit
 * bounces, the rest go back to the queue. A ticket that has been sent back
 * `maxBatchRetries` times is landed alone. A batch is only a speed-up: a
 * ticket lands with the same checks it would get alone, on a tree verified
 * with it and everything before it.
 *
 * Bounce (back to the author, `in_progress`): a conflict (with the
 * conflicting hunks: the author's change and what landed under it), or a
 * red / unverified integration (with the verify output). In both cases the
 * ticket worktree is re-baselined on the current tree first, carrying the
 * rebased (or, for conflicting files, the landed) contents, so the author
 * reworks against what is really there. Nothing is ever half-applied.
 */

import { merge3, unifiedDiff } from "../context/memory/recipes/merge3";
import type { SoulOracle } from "../context/soul/oracleVerdict";
import { seatsWithRole, type Department } from "./department";
import { preLandHook } from "./hooks";
import { isSeatProtectedPath } from "./policy";
import { clearJournal, readJournal, recoverRepo, writeJournal } from "./landingJournal";
import { hasRevertJournal } from "./revertJournal";
import { listLandingRecords, writeLandingRecord, updateLandingPostLand, type LandingRecord } from "./landings";
import { runOnCallLocked, type OnCallResult } from "./oncall";
import { binaryToken } from "./checkpointTrees";
import type { VerifyResult, WrittenFile } from "./ports";
import { withTreeLock } from "./treeLock";
import { actorFor, mustTicket, readPatch, setChangeRequestState, type StageOutcome } from "./stages/common";
import { PRIORITIES, type ChangeRequest, type Ticket } from "./types";
import { buildWork, settleLanding } from "./work";
import { checkTransition, currentChangeRequest, loadWorkflowFacts, transitionTicket } from "./workflow";
import type { FileVersions, TicketWorktree } from "./worktrees";

// ---------------------------------------------------------------------------
// Rebase (pure)

export interface RebaseInput extends FileVersions {
  path: string;
  /** The user's tree now (undefined = absent). */
  current?: string;
}

export interface RebaseConflict {
  path: string;
  reason: string;
  /** The author's change to this file (base → result). */
  ours: string;
  /** What landed under it (base → current). */
  theirs: string;
}

export type RebaseOutcome =
  | {
      ok: true;
      files: Map<string, string | undefined>;
      /** Paths where the tree had moved and the change was merged onto it. */
      moved: string[];
    }
  | {
      ok: false;
      conflicts: RebaseConflict[];
      /** Best rebase for the author: merged files, and the tree's version of conflicting ones. */
      partial: Map<string, string | undefined>;
    };

const HUNK_LINES = 60;

function conflict(f: RebaseInput, reason: string): RebaseConflict {
  return {
    path: f.path,
    reason,
    ours: unifiedDiff(f.path, f.base, f.result, HUNK_LINES),
    theirs: unifiedDiff(f.path, f.base, f.current, HUNK_LINES),
  };
}

/** Rebase one change onto the current tree. Pure; same inputs, same answer. */
export function rebaseChange(files: readonly RebaseInput[]): RebaseOutcome {
  const merged = new Map<string, string | undefined>();
  const moved: string[] = [];
  const conflicts: RebaseConflict[] = [];
  for (const f of [...files].sort((a, b) => a.path.localeCompare(b.path))) {
    const { base, result, current } = f;
    if (current === base) {
      merged.set(f.path, result);
      continue;
    }
    // The tree moved under this file.
    if (current === result) {
      merged.set(f.path, result);
      moved.push(f.path);
      continue;
    }
    if (result === base) {
      merged.set(f.path, current);
      continue;
    }
    if (f.binary) {
      conflicts.push(conflict(f, "binary file changed on the tree since the change was made"));
      continue;
    }
    if (base === undefined) {
      conflicts.push(conflict(f, "added here, and added differently on the tree"));
      continue;
    }
    if (result === undefined) {
      conflicts.push(conflict(f, "deleted here, changed on the tree"));
      continue;
    }
    if (current === undefined) {
      conflicts.push(conflict(f, "changed here, deleted on the tree"));
      continue;
    }
    const m = merge3(base, current, result);
    if (m.ok) {
      merged.set(f.path, m.text);
      moved.push(f.path);
    } else {
      conflicts.push(conflict(f, m.reason));
    }
  }
  if (!conflicts.length) {
    return { ok: true, files: merged, moved };
  }
  const partial = new Map(merged);
  for (const c of conflicts) {
    partial.set(c.path, files.find((f) => f.path === c.path)?.current);
  }
  return { ok: false, conflicts, partial };
}

export function formatConflicts(conflicts: readonly RebaseConflict[]): string {
  return conflicts
    .map(
      (c) =>
        `### ${c.path}: ${c.reason}\nYour change (re-apply it on the current file):\n${c.ours}\nWhat landed meanwhile (now in your worktree):\n${c.theirs}`,
    )
    .join("\n\n");
}

// ---------------------------------------------------------------------------
// The queue

export interface LandStageResult extends StageOutcome {
  checkpointId?: string;
  /** What happened on the user's tree. */
  outcome: "landed" | "bounced" | "not_started";
  output?: string;
  /** Files merged onto a tree that had moved. */
  rebased?: string[];
  conflicts?: RebaseConflict[];
  /** Tickets landed in the same batch (including this one). */
  batch?: string[];
  /** Every oracle run for this land: integration verify, L3 full tests, user-tree verify. */
  oracles?: SoulOracle[];
  /** On-call ran because the user's tree was red after this land. */
  incident?: OnCallResult;
}

export interface MergeQueueOptions {
  /** Most changes integrated in one verify. Default 4; 1 = no batching. */
  batchSize?: number;
  /** Times a ticket can be sent back behind a culprit before it lands alone. Default 2. */
  maxBatchRetries?: number;
  /**
   * Verify the user's tree right after a land (ORG-111 / ORG-113). `risky`
   * (default): L3 changes only. A red result opens an incident and runs on-call.
   */
  postLandVerify?: "risky" | "always" | "never";
}

interface QueueEntry {
  dep: Department;
  ticketId: string;
  rank: number;
  seq: number;
  retries: number;
  /** L3 lands alone, with the canary (ORG-113). */
  risky: boolean;
  resolve: (r: LandStageResult) => void;
  reject: (e: unknown) => void;
}

export interface MergeQueueStats {
  /** Ticket ids in the order they landed or bounced. */
  history: string[];
  /** Integration verifies run, and how many were bisect probes. */
  verifies: number;
  bisectProbes: number;
  /** Sizes of the batches that landed. */
  landedBatches: number[];
  /** L3 full-test canaries run on an integration tree, and user-tree verifies after a land (ORG-113). */
  canaries: number;
  postLandVerifies: number;
}

interface Queue {
  entries: QueueEntry[];
  /** `enqueueLand` calls between their first await and the push. */
  arriving: number;
  running: boolean;
  seq: number;
  stats: MergeQueueStats;
}

const queues = new Map<string, Queue>();

function queueFor(dep: Department): Queue {
  // ORG-141: one queue per repo the org spans.
  const key = `${dep.store.info.path}#${dep.repo ?? ""}`;
  let q = queues.get(key);
  if (!q) {
    q = { entries: [], arriving: 0, running: false, seq: 0, stats: { history: [], verifies: 0, bisectProbes: 0, landedBatches: [], canaries: 0, postLandVerifies: 0 } };
    queues.set(key, q);
  }
  return q;
}

/** What the queue did for this store (tests, bench). */
export function mergeQueueStats(dep: Department): Readonly<MergeQueueStats> {
  return queueFor(dep).stats;
}

/** @internal Tests. */
export function resetMergeQueues(): void {
  queues.clear();
}

/** Put a `queued` ticket in the merge queue and wait for its land or bounce. */
export async function enqueueLand(dep: Department, ticketId: string): Promise<LandStageResult> {
  const q = queueFor(dep);
  // Arrival order is the call order, not the order the reads below finish in.
  const seq = ++q.seq;
  q.arriving++;
  let ticket: Ticket;
  try {
    ticket = await mustTicket(dep, ticketId, ["queued"]);
  } finally {
    q.arriving--;
  }
  return new Promise((resolve, reject) => {
    q.entries.push({
      dep,
      ticketId,
      rank: Math.max(0, PRIORITIES.indexOf(ticket.priority)),
      seq,
      retries: 0,
      risky: ticket.risk === "L3",
      resolve,
      reject,
    });
    void drain(q);
  });
}

/** Land stage entry point (driveTicket): through the queue. */
export function runMergeQueueStage(dep: Department, ticketId: string): Promise<LandStageResult> {
  return enqueueLand(dep, ticketId);
}

/** Let lanes that reach the queue in the same moment enqueue before a pick. */
async function settle(q: Queue): Promise<void> {
  do {
    await new Promise((r) => setImmediate(r));
  } while (q.arriving > 0);
}

async function drain(q: Queue): Promise<void> {
  if (q.running) {
    return;
  }
  q.running = true;
  try {
    await settle(q);
    while (q.entries.length) {
      q.entries.sort((a, b) => a.rank - b.rank || a.seq - b.seq);
      const dep = q.entries[0].dep;
      const options = dep.queue ?? {};
      const size =
        q.entries[0].risky || q.entries[0].retries >= (options.maxBatchRetries ?? 2) ? 1 : Math.max(1, Math.min(options.batchSize ?? 4, 16));
      const picked = q.entries.filter((e) => e.dep === dep && (e === q.entries[0] || !e.risky)).slice(0, size);
      q.entries = q.entries.filter((e) => !picked.includes(e));
      let settled: Map<QueueEntry, LandStageResult>;
      try {
        // One writer on the user's tree: lands and on-call reverts never interleave.
        settled = await withTreeLock(dep, () => landBatch(dep, picked, q.stats));
      } catch (error) {
        for (const e of picked) {
          q.stats.history.push(e.ticketId);
          e.reject(error);
        }
        continue;
      }
      for (const e of picked) {
        const result = settled.get(e);
        if (result) {
          q.stats.history.push(e.ticketId);
          e.resolve(result);
        } else {
          // Behind a culprit or left out of the batch: back in line, same place.
          e.retries++;
          q.entries.push(e);
        }
      }
      await settle(q);
    }
  } finally {
    q.running = false;
  }
}

/** One change, checked and ready to integrate. */
interface Prepared {
  entry: QueueEntry;
  ticket: Ticket;
  cr: ChangeRequest;
  patch: string;
  worktree: TicketWorktree;
  paths: string[];
  versions: Map<string, FileVersions>;
  binary: boolean;
}

interface Integrated extends Prepared {
  /** Rebase onto the tree plus every change ahead of it in the batch. */
  inputs: RebaseInput[];
  files: Map<string, string | undefined>;
  moved: string[];
}

function releaseActor(dep: Department) {
  const release = seatsWithRole(dep.chart, "release")[0];
  return release ? actorFor(dep, release.seat.id) : undefined;
}

async function bounceTicket(
  dep: Department,
  cr: ChangeRequest,
  ticketId: string,
  reason: string,
  extra: Partial<LandStageResult> = {},
): Promise<LandStageResult> {
  const actor = releaseActor(dep)!;
  await setChangeRequestState(dep, cr, "bounced", actor.seat);
  const back = await transitionTicket(dep.store, dep.env, { ticketId, to: "in_progress", actor, reason, now: dep.now() });
  dep.log(`${ticketId}: bounced (${reason})`);
  return { ok: false, ticket: back, outcome: "bounced", reason, ...extra };
}

/** Checks that need no tree: seat, CR, approved patch, worktree at the approved head. */
async function prepare(dep: Department, entry: QueueEntry): Promise<Prepared | LandStageResult> {
  const ticket = await mustTicket(dep, entry.ticketId, ["queued"]);
  if (!releaseActor(dep)) {
    return { ok: false, ticket, outcome: "not_started", reason: "no Release seat" };
  }
  const cr = await currentChangeRequest(dep.store, ticket.id);
  if (!cr) {
    return { ok: false, ticket, outcome: "not_started", reason: "no change request" };
  }
  const patch = readPatch(cr);
  if (patch === undefined) {
    return { ok: false, ticket, outcome: "not_started", reason: `${cr.id} patch is missing or does not match the approved hash` };
  }
  const worktree = await dep.worktrees.open(ticket);
  const head = await dep.worktrees.capture(worktree);
  if (head.diffHash !== cr.headDiffHash) {
    return bounceTicket(dep, cr, ticket.id, `the ticket worktree no longer matches the approved head of ${cr.id}; re-submit it for review`);
  }
  // ORG-102: control-plane files never land, even if a shell write slipped past the lexical scope check.
  const protectedPath = [...new Set([...head.files, ...Object.keys(cr.diffstat)])].find(isSeatProtectedPath);
  if (protectedPath) {
    return bounceTicket(dep, cr, ticket.id, `${cr.id} changes ${protectedPath}, which only the CEO may change; remove it from the change`);
  }
  // ORG-104: a team's PreLand hook (exit 2) stops the land before anything is integrated.
  const hook = await preLandHook(dep.hooks, ticket, cr, head.files);
  if (hook.denied) {
    return bounceTicket(dep, cr, ticket.id, `PreLand hook denied the land: ${hook.denied}`);
  }
  const paths = Object.keys(cr.diffstat).sort();
  const versions = await dep.worktrees.versions(worktree, paths);
  const binary = [...versions.values()].some((v) => v.binary);
  return { entry, ticket, cr, patch, worktree, paths, versions, binary };
}

/** A path on the user's tree now, as the change's versions name it (a hash token for exact binary files). */
async function readCurrent(dep: Department, f: { path: string; binary: boolean; bytes?: true }): Promise<string | undefined> {
  return f.binary && f.bytes && dep.lander.hash ? binaryToken(await dep.lander.hash(f.path)) : dep.lander.read(f.path);
}

/** Every file of the change is known byte for byte (a checkpoint tree). */
const isExact = (c: Prepared) => [...c.versions.values()].every((v) => v.bytes);

/** ORG-189: what an integrated change puts on a tree: text, bytes, and executable bits. */
export function changeWrites(c: { versions: ReadonlyMap<string, FileVersions>; files: ReadonlyMap<string, string | undefined> }) {
  const text = new Map<string, string | undefined>();
  const bytes = new Map<string, Uint8Array | undefined>();
  const modes = new Map<string, boolean>();
  for (const [p, value] of c.files) {
    const v = c.versions.get(p);
    if (!v?.binary) {
      text.set(p, value);
    } else if (value === v.result) {
      bytes.set(p, v.resultBytes);
    }
    if (v?.exec !== undefined && value !== undefined) {
      modes.set(p, v.exec);
    }
  }
  return { text, bytes, modes };
}

/** Executable bits of a prefix of the batch, later changes on top. */
function combinedModes(batch: readonly Integrated[]): Map<string, boolean> {
  return new Map(batch.flatMap((c) => [...changeWrites(c).modes]));
}

async function rebaseOnto(dep: Department, p: Prepared, overlay: ReadonlyMap<string, string | undefined>): Promise<{ inputs: RebaseInput[]; outcome: RebaseOutcome }> {
  const inputs: RebaseInput[] = [];
  for (const path of p.paths) {
    const v = p.versions.get(path) ?? { binary: false };
    inputs.push({ path, ...v, current: overlay.has(path) ? overlay.get(path) : await readCurrent(dep, { path, ...v }) });
  }
  return { inputs, outcome: rebaseChange(inputs) };
}

/** Files of a prefix of the batch, later changes on top. */
function combined(batch: readonly Integrated[]): Map<string, string | undefined> {
  const out = new Map<string, string | undefined>();
  for (const c of batch) {
    for (const [k, v] of c.files) {
      out.set(k, v);
    }
  }
  return out;
}

/** An integration verify plus, for an L3 change, the full test run on the same tree. */
interface QueueVerify extends VerifyResult {
  /** Oracles to record, in order. `oracle` is the verdict: every one passed. */
  runs: SoulOracle[];
}

async function verifyPrefix(dep: Department, batch: readonly Integrated[], stats: MergeQueueStats): Promise<QueueVerify> {
  stats.verifies++;
  const tree = await dep.lander.queueTree(batch.map((c) => c.cr.id).join("+"));
  try {
    if (batch.length === 1 && batch[0].binary && isExact(batch[0]) && tree.writeBytes) {
      const w = changeWrites(batch[0]);
      await tree.write(w.text, w.modes);
      await tree.writeBytes(w.bytes);
    } else if (batch.length === 1 && batch[0].binary) {
      const applied = await tree.apply(batch[0].patch, batch[0].paths);
      if (applied.status !== "applied") {
        return { runs: [], output: `could not apply ${batch[0].cr.id} to the integration tree: ${applied.message ?? applied.status}` };
      }
    } else {
      await tree.write(combined(batch), combinedModes(batch));
    }
    const verify = await dep.verifier.verify(tree.target);
    const runs = verify.oracle ? [verify.oracle] : [];
    // ORG-113 canary: an L3 change also runs the full test command on the integrated tree.
    if (verify.oracle?.passed && batch.some((c) => c.ticket.risk === "L3")) {
      const tests = await dep.verifier.verify({ ...tree.target, purpose: "tests" as const });
      stats.canaries++;
      if (!tests.oracle) {
        return { output: `${verify.output}\n\nCanary (full tests): not verified. ${tests.output}`, command: verify.command, runs };
      }
      runs.push(tests.oracle);
      return {
        oracle: tests.oracle.passed ? verify.oracle : tests.oracle,
        output: tests.oracle.passed ? verify.output : `Canary (full tests) red:\n${tests.output}`,
        command: verify.command,
        runs,
      };
    }
    return { ...verify, runs };
  } finally {
    await tree.dispose().catch(() => undefined);
  }
}

/**
 * Process one batch. Returns a result for every entry that is finished;
 * entries without a result go back to the queue.
 */
async function landBatch(dep: Department, entries: readonly QueueEntry[], stats: MergeQueueStats): Promise<Map<QueueEntry, LandStageResult>> {
  const done = new Map<QueueEntry, LandStageResult>();
  const batch: Integrated[] = [];
  let overlay = new Map<string, string | undefined>();
  for (const entry of entries) {
    const p = await prepare(dep, entry);
    if (!("entry" in p)) {
      done.set(entry, p);
      continue;
    }
    // A binary change is never stacked on others (it lands as its exact patch).
    if (p.binary && batch.length) {
      continue;
    }
    if (batch.length && batch[0].binary) {
      continue;
    }
    // ORG-113: an L3 change is never stacked with others.
    if (batch.length && (p.ticket.risk === "L3" || batch[0].ticket.risk === "L3")) {
      continue;
    }
    const { inputs, outcome } = await rebaseOnto(dep, p, overlay);
    if (!outcome.ok) {
      if (!batch.length) {
        // Conflict with the tree itself: bounce with the hunks.
        await dep.worktrees.rebase(p.worktree, outcome.partial);
        done.set(
          entry,
          await bounceTicket(dep, p.cr, p.ticket.id, `conflict with changes that landed on the tree: ${outcome.conflicts.map((c) => c.path).join(", ")}`, {
            output: formatConflicts(outcome.conflicts),
            conflicts: outcome.conflicts,
          }),
        );
      }
      // Conflicts only with a change ahead of it in this batch: next round, after that one lands.
      continue;
    }
    batch.push({ ...p, inputs, files: outcome.files, moved: outcome.moved });
    overlay = combined(batch);
  }
  if (!batch.length) {
    return done;
  }

  // One verify for the whole batch; bisect by prefix on red.
  const full = await verifyPrefix(dep, batch, stats);
  let green = full.oracle?.passed ? batch.length : 0;
  let greenVerify: QueueVerify | undefined = full.oracle?.passed ? full : undefined;
  let culprit: { index: number; verify: VerifyResult } | undefined;
  if (!green) {
    // Smallest red prefix: prefix(hi) is red, prefix(lo) is green (lo = 0 is the tree as it is).
    let lo = 0;
    let hi = batch.length;
    let redVerify = full;
    while (hi - lo > 1) {
      const mid = Math.floor((lo + hi) / 2);
      stats.bisectProbes++;
      const probe = await verifyPrefix(dep, batch.slice(0, mid), stats);
      if (probe.oracle?.passed) {
        lo = mid;
        greenVerify = probe;
      } else {
        hi = mid;
        redVerify = probe;
      }
    }
    green = lo;
    culprit = { index: hi - 1, verify: redVerify };
  }

  if (culprit) {
    const c = batch[culprit.index];
    const red = culprit.verify;
    // Always: the red may come from anywhere on the tree, not only from this
    // change's files. The author reworks against the integrated state.
    await dep.worktrees.rebase(c.worktree, combined(batch.slice(0, culprit.index + 1))).catch(() => undefined);
    const why = red.oracle ? "the integrated tree is red" : "the integrated tree could not be verified";
    const ahead = batch.slice(0, culprit.index).map((b) => b.ticket.id);
    done.set(
      c.entry,
      await bounceTicket(
        dep,
        c.cr,
        c.ticket.id,
        `${why}${ahead.length ? ` (on top of ${ahead.join(", ")})` : ""}${c.moved.length ? ` (after rebasing ${c.moved.join(", ")})` : ""}`,
        { output: red.output, rebased: c.moved },
      ),
    );
  }
  if (green > 0 && greenVerify?.oracle) {
    const landed = await landVerified(dep, batch.slice(0, green), greenVerify, stats);
    for (const [entry, result] of landed) {
      done.set(entry, result);
    }
  }
  return done;
}

/** Re-integrations allowed when the tree moves under a verified batch. */
const MAX_TREE_MOVES = 3;

/** First path whose tree content differs from what the batch was rebased on. */
async function movedPath(dep: Department, batch: readonly Integrated[]): Promise<string | undefined> {
  const firstSeen = new Map<string, RebaseInput>();
  for (const c of batch) {
    for (const f of c.inputs) {
      if (!firstSeen.has(f.path)) {
        firstSeen.set(f.path, f);
      }
    }
  }
  for (const [path, seen] of firstSeen) {
    if ((await readCurrent(dep, seen)) !== seen.current) {
      return path;
    }
  }
  return undefined;
}

async function landText(dep: Department, batch: readonly Integrated[]): Promise<{ ok: boolean; message?: string }> {
  const written = await dep.lander.write(combined(batch));
  const modes = combinedModes(batch);
  return written.ok && modes.size && dep.lander.setModes ? dep.lander.setModes(modes) : written;
}

async function landExact(dep: Department, c: Integrated): Promise<{ ok: boolean; message?: string }> {
  const w = changeWrites(c);
  for (const step of [() => dep.lander.write(w.text), () => dep.lander.writeBytes!(w.bytes), () => (w.modes.size && dep.lander.setModes ? dep.lander.setModes(w.modes) : Promise.resolve({ ok: true }))]) {
    const r = await step();
    if (!r.ok) {
      return r;
    }
  }
  return { ok: true };
}

/** What a batch writes: per path, the text under the first change and the final text. */
function writtenFiles(batch: readonly Integrated[]): WrittenFile[] {
  const out = new Map<string, WrittenFile>();
  for (const c of batch) {
    for (const f of c.inputs) {
      const first = out.get(f.path);
      out.set(f.path, { path: f.path, before: first ? first.before : f.current, after: c.files.get(f.path), binary: Boolean(f.binary || first?.binary) });
    }
  }
  return [...out.values()];
}

/** Put a verified prefix on the user's tree under one checkpoint. */
async function landVerified(
  dep: Department,
  batch: readonly Integrated[],
  verify: QueueVerify,
  stats: MergeQueueStats,
): Promise<Map<QueueEntry, LandStageResult>> {
  const out = new Map<QueueEntry, LandStageResult>();
  const actor = releaseActor(dep)!;
  const ids = batch.map((c) => c.ticket.id);
  // ORG-163: a half-done revert is settled at the start of the next run, never landed over.
  if (hasRevertJournal(dep)) {
    for (const c of batch) {
      out.set(c.entry, { ok: false, ticket: c.ticket, outcome: "not_started", reason: "an interrupted revert is not settled yet; not landing over it" });
    }
    return out;
  }
  // A land that failed between its files and its rows is settled before the next one.
  if (readJournal(dep)) {
    await recoverRepo(dep);
    if (readJournal(dep)) {
      for (const c of batch) {
        out.set(c.entry, { ok: false, ticket: c.ticket, outcome: "not_started", reason: "an interrupted land could not be settled; not landing over it" });
      }
      return out;
    }
  }
  // Every guard first, so a batch never half-lands on a refusal.
  for (const c of batch) {
    const facts = await loadWorkflowFacts(dep.store, (await dep.store.get("ticket", c.ticket.id))!, dep.env);
    const verdict = checkTransition(facts, { to: "landing", actor });
    if (!verdict.ok) {
      const ticket = (await dep.store.get("ticket", c.ticket.id))!;
      out.set(c.entry, { ok: false, ticket, outcome: "not_started", reason: verdict.reason });
    }
  }
  if (out.size) {
    // Land nothing this round; the refused ticket stops, the rest go again.
    return out;
  }
  // The tree moved since this batch was rebased (the user saved a file, or
  // a chat agent merged): integrate again instead of landing a stale result.
  // That is the queue's problem, not the author's: re-queue, bounded.
  const moved = await movedPath(dep, batch);
  if (moved) {
    for (const c of batch) {
      if (c.entry.retries >= MAX_TREE_MOVES) {
        out.set(c.entry, await bounceTicket(dep, c.cr, c.ticket.id, `${moved} kept changing on the tree while landing; re-queue after review`));
      }
    }
    return out;
  }
  const checkpoint = await dep.lander.checkpoint(`Knox Department: land ${batch.map((c) => c.cr.id).join(", ")} (${ids.join(", ")})`, {
    paths: batch.flatMap((c) => [...c.paths, ...c.inputs.map((f) => f.path)]),
    tags: batch.flatMap((c) => [`ticket:${c.ticket.id}`, `cr:${c.cr.id}`, ...(c.ticket.epicId ? [`epic:${c.ticket.epicId}`] : [])]),
  });
  if (checkpoint.problem !== undefined) {
    for (const c of batch) {
      out.set(c.entry, { ok: false, ticket: c.ticket, outcome: "not_started", reason: `${checkpoint.problem}; not landing` });
    }
    return out;
  }
  const checkpointId = checkpoint.id;
  // ORG-158: the intent is on disk before the first row or file changes.
  writeJournal(dep, {
    version: 1,
    checkpointId,
    at: dep.now(),
    changes: batch.map((c) => ({ crId: c.cr.id, ticketId: c.ticket.id, files: c.inputs.map((f) => ({ path: f.path, before: f.current, after: c.files.get(f.path), ...(f.binary ? { binary: true } : {}) })) })),
    runs: verify.runs,
  });
  for (const c of batch) {
    await transitionTicket(dep.store, dep.env, { ticketId: c.ticket.id, to: "landing", actor, reason: `checkpoint ${checkpointId}`, now: dep.now() });
  }
  // Final guard: the tree may not move between the integration and the write.
  const changed = await movedPath(dep, batch);
  const binary = batch.length === 1 && batch[0].binary;
  const written = changed
    ? { ok: false, message: `${changed} changed on the tree during the land` }
    : binary && isExact(batch[0]) && dep.lander.writeBytes
      ? await landExact(dep, batch[0])
    : binary
      ? await dep.lander.apply(batch[0].patch, batch[0].paths, `org-${batch[0].cr.id}`).then((m) => ({ ok: m.status === "applied", message: m.message ?? m.status }))
      : await landText(dep, batch);
  if (!written.ok) {
    const restored = changed ? { ok: true } : await dep.lander.restore(checkpointId, writtenFiles(batch));
    const reason = changed
      ? `${written.message}; re-queue after review`
      : `could not write the change to the tree (${written.message ?? "error"}); ${restored.ok ? `restored checkpoint ${checkpointId}` : `RESTORE FAILED: ${"message" in restored ? (restored.message ?? "") : ""}`}`;
    for (const c of batch) {
      out.set(c.entry, await bounceTicket(dep, c.cr, c.ticket.id, reason, { checkpointId }));
    }
    if (changed || ("ok" in restored && restored.ok)) {
      clearJournal(dep);
    }
    return out;
  }
  stats.landedBatches.push(batch.length);
  const records: LandingRecord[] = [];
  for (const c of batch) {
    // ORG-111: what this land put on the tree, so on-call can bisect and revert it.
    try {
      const work = await buildWork(dep, { crId: c.cr.id, ticketId: c.ticket.id, runs: verify.runs, at: dep.now() }).catch(() => undefined);
      records.push(
        writeLandingRecord(dep, {
          crId: c.cr.id,
          ticketId: c.ticket.id,
          checkpointId,
          at: dep.now(),
          batch: ids,
          files: c.inputs.map((f) => ({ path: f.path, before: f.current, after: c.files.get(f.path), binary: f.binary })),
          work,
        }),
      );
    } catch (error) {
      dep.log(`${c.cr.id}: landing record not written (${error instanceof Error ? error.message : String(error)}); on-call cannot revert it`);
    }
    const saved = await setChangeRequestState(dep, c.cr, "landed", actor.seat, { oracles: [...c.cr.oracles, ...verify.runs].slice(-20) });
    if (c.moved.length) {
      dep.log(`${c.cr.id}: rebased onto the current tree (${c.moved.join(", ")})`);
    }
    const ticket = await transitionTicket(dep.store, dep.env, {
      ticketId: c.ticket.id,
      to: "landed",
      actor,
      reason: `${saved.id} landed at checkpoint ${checkpointId}${batch.length > 1 ? ` in batch ${ids.join(", ")}` : ""}${c.moved.length ? ` (rebased ${c.moved.join(", ")})` : ""}`,
      now: dep.now(),
    });
    out.set(c.entry, {
      ok: true,
      ticket,
      checkpointId,
      outcome: "landed",
      output: verify.output,
      rebased: c.moved,
      batch: ids,
      oracles: verify.runs,
    });
  }
  clearJournal(dep);
  await postLand(dep, batch, records, out, stats);
  // ORG-183: after the post-land verify, so a landing it reverted earns nothing. Never a gate.
  const landedCrs = new Set(records.map((r) => r.crId));
  for (const r of listLandingRecords(dep).filter((x) => landedCrs.has(x.crId))) {
    await settleLanding(dep, r).catch(() => undefined);
  }
  return out;
}

/**
 * ORG-111 / ORG-113: verify the user's tree after the land. Green is
 * recorded on the change requests and the landing records; red (or a tree
 * that cannot be verified after an L3 land) opens an incident and on-call
 * runs here, under the tree lock the queue already holds.
 */
async function postLand(
  dep: Department,
  batch: readonly Integrated[],
  records: LandingRecord[],
  out: Map<QueueEntry, LandStageResult>,
  stats: MergeQueueStats,
): Promise<void> {
  const mode = dep.queue?.postLandVerify ?? "risky";
  const risky = batch.some((c) => c.ticket.risk === "L3");
  if (mode === "never" || (mode === "risky" && !risky)) {
    return;
  }
  stats.postLandVerifies++;
  const verify = await dep.verifier.verify(await dep.lander.target());
  const at = dep.now();
  for (let i = 0; i < records.length; i++) {
    try {
      records[i] = updateLandingPostLand(dep, records[i], verify.oracle, at);
    } catch {
      // the record stays without a post-land result
    }
  }
  const actor = releaseActor(dep)!;
  for (const c of batch) {
    const result = out.get(c.entry);
    if (verify.oracle) {
      const cr = await dep.store.get("changeRequest", c.cr.id);
      if (cr) {
        await setChangeRequestState(dep, cr, cr.state, actor.seat, { oracles: [...cr.oracles, verify.oracle].slice(-20) });
      }
      if (result) {
        result.oracles = [...(result.oracles ?? []), verify.oracle];
      }
    }
  }
  if (!verify.oracle) {
    // Not verified is not red: nothing to bisect against (contract I-2).
    dep.log(`post-land verify after ${batch.map((c) => c.ticket.id).join(", ")}: not verified (${verify.output.slice(0, 200)})`);
    return;
  }
  if (verify.oracle.passed) {
    return;
  }
  const last = batch.at(-1)!;
  const incident = await runOnCallLocked(dep, {
    trigger: `the user's tree is red after landing ${batch.map((c) => c.ticket.id).join(", ")} (${verify.oracle.command ?? verify.command ?? "verify"})`,
    source: "post_land",
    output: verify.output,
    oracle: verify.oracle,
    afterTicket: last.ticket.id,
  }).catch((error) => {
    dep.log(`on-call failed: ${error instanceof Error ? error.message : String(error)}`);
    return undefined;
  });
  if (incident) {
    for (const c of batch) {
      const result = out.get(c.entry);
      if (result) {
        result.incident = incident;
      }
    }
  }
}
