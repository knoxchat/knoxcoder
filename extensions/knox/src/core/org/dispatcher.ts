/**
 * Global dispatcher (ORG-060).
 *
 * Replaces the one-ticket-at-a-time loop of the P1 slice. Code decides
 * everything here; no model is asked what to run next.
 *
 *  - **Lanes.** Each admitted ticket runs `driveTicket` in its own lane. At
 *    most `headcount.worktrees` lanes are open (one worktree each).
 *  - **Admission order.** A ticket is admissible when every dependency in
 *    the run has landed. Order: priority (P0 first), then critical path
 *    (longest chain of dependents first), then age, then id. A ticket whose
 *    dependency stopped (escalated, cancelled, blocked) is not run.
 *  - **Seats.** A seat runs one session at a time (a seat is one staffed
 *    instance). Sessions waiting for the same seat queue by the same order.
 *  - **Headcount.** Seat sessions in flight are capped by
 *    `headcount.seatsInFlight` (the department's share) and by the
 *    process-wide work pool shared with chat `task` children
 *    (`tools/subagent/workPool.ts`); background seats also count against
 *    `headcount.background`.
 *  - **No overlapping scopes in flight (ORG-063).** A ticket whose scope may
 *    touch a file of a ticket already in a lane waits for that lane to end
 *    (`scopeOverlap.ts`, conservative glob intersection). Two tickets ordered
 *    by a dependency never run together anyway. This is the EM's refusal,
 *    in code: overlapping work is serialised, so it cannot conflict.
 *  - **Starvation guard.** Both gates age waiters by grants passed, so a P3
 *    ticket still gets a seat behind a stream of P0 work.
 *  - **Abort.** Kill stops every lane between stages; a stage that was
 *    running is not escalated. Each unfinished ticket gets a Handoff written
 *    from the record (`writeCodeHandoff`), so the next run starts from it.
 *
 * Acquire order is always seat → department share → global pool. Holders
 * never wait on a gate earlier in that order, so the gates cannot deadlock.
 */

import { globalWorkPool, PriorityGate, type WorkKind } from "../tools/subagent/workPool";
import type { Department, SeatRunRequest } from "./department";
import { staffedSeat } from "./department";
import { writeCodeHandoff } from "./handoff";
import { driveTicket, KILLED, type DriveTicketOptions, type TicketRun } from "./driveTicket";
import type { SeatOutputName } from "./outputs";
import { scopeOverlap } from "./scopeOverlap";
import { PRIORITIES, type Handoff, type Ticket, type TicketState } from "./types";

/** States in which a dependency counts as delivered (its code is on the user's tree). */
const DELIVERED: ReadonlySet<TicketState> = new Set(["landed", "accepted", "done"]);
/** States a lane can never make progress from in this run. */
const STUCK: ReadonlySet<TicketState> = new Set(["cancelled", "escalated", "blocked"]);

export interface DispatcherOptions extends DriveTicketOptions {
  /** Override org.yaml headcount (tests, bench). */
  headcount?: Partial<Department["chart"]["headcount"]>;
  /** Shared pool. Default: the process-wide one. */
  pool?: PriorityGate;
  /** Lane lifecycle, for the jobs panel and logs. */
  onEvent?: (event: DispatcherEvent) => void;
  /** @internal Tests and the bench: replace the per-ticket driver. */
  drive?: typeof driveTicket;
}

export type DispatcherEvent =
  | { kind: "admitted"; ticketId: string; lane: number }
  | { kind: "finished"; ticketId: string; run: TicketRun }
  | { kind: "skipped"; ticketId: string; reason: string }
  /** Admissible but waiting: its scope may overlap a ticket in flight (once per ticket and blocker). */
  | { kind: "deferred"; ticketId: string; behind: string; globs: [string, string] }
  | { kind: "handoff"; ticketId: string; handoff: Handoff };

export interface DispatchResult {
  runs: TicketRun[];
  /** Tickets never started, with the reason (dependency stopped, killed). */
  skipped: { id: string; reason: string }[];
  handoffs: Handoff[];
  stats: DispatcherStats;
}

export interface DispatcherStats {
  /** Most lanes open at once. */
  peakLanes: number;
  /** Most seat sessions in flight at once (department share). */
  peakSeats: number;
  /** Scheduling decisions and their cost (ms), for the soak gate (ORG-123). */
  ticks: number;
  tickMs: number[];
}

/** Longest chain of dependents (inside the run) below each ticket, counting itself. */
export function criticalPathLengths(tickets: readonly Ticket[]): Map<string, number> {
  const ids = new Set(tickets.map((t) => t.id));
  const dependents = new Map<string, string[]>();
  for (const t of tickets) {
    for (const d of t.deps) {
      if (ids.has(d)) {
        dependents.set(d, [...(dependents.get(d) ?? []), t.id]);
      }
    }
  }
  const memo = new Map<string, number>();
  const visit = (id: string, stack: Set<string>): number => {
    const hit = memo.get(id);
    if (hit !== undefined) {
      return hit;
    }
    if (stack.has(id)) {
      return 0; // a cycle: planning drops these, but never loop on one
    }
    stack.add(id);
    let best = 0;
    for (const child of dependents.get(id) ?? []) {
      best = Math.max(best, visit(child, stack));
    }
    stack.delete(id);
    memo.set(id, best + 1);
    return best + 1;
  };
  for (const t of tickets) {
    visit(t.id, new Set());
  }
  return memo;
}

function ticketNumber(id: string): number {
  return Number(/^KX-(\d+)$/.exec(id)?.[1] ?? Number.MAX_SAFE_INTEGER);
}

/** Rank + tie-break key for a ticket: priority, then critical path (desc), age, id. */
export function ticketOrder(ticket: Ticket, critical: ReadonlyMap<string, number>): { rank: number; key: number[] } {
  const rank = Math.max(0, PRIORITIES.indexOf(ticket.priority));
  return { rank, key: [-(critical.get(ticket.id) ?? 1), ticket.createdAt, ticketNumber(ticket.id)] };
}

export function compareOrder(a: { rank: number; key: number[] }, b: { rank: number; key: number[] }): number {
  if (a.rank !== b.rank) {
    return a.rank - b.rank;
  }
  for (let i = 0; i < Math.max(a.key.length, b.key.length); i++) {
    const d = (a.key[i] ?? 0) - (b.key[i] ?? 0);
    if (d !== 0) {
      return d;
    }
  }
  return 0;
}

/**
 * A Department whose `runSeat` waits for the seat, the department share, and
 * the global pool, in that order. Requests with no ticket (rituals) rank as P0.
 */
export function gatedDepartment(
  dep: Department,
  gates: {
    seats: Map<string, PriorityGate>;
    share: PriorityGate;
    background: PriorityGate;
    pool: PriorityGate;
    order: (ticket: Ticket | undefined) => { rank: number; key: number[] };
    signal?: AbortSignal;
    onSeatStart?: (seatId: string, ticketId: string | undefined) => void;
    onSeatEnd?: (seatId: string, ticketId: string | undefined) => void;
  },
): Department {
  const runSeat = async <N extends SeatOutputName>(req: SeatRunRequest<N>) => {
    const staffed = staffedSeat(dep.chart, req.seatId);
    const kind: WorkKind = staffed.background ? "background" : "seat";
    const { rank, key } = gates.order(req.ticket);
    const ask = { kind, rank, key, label: `${req.seatId} ${req.ticket?.id ?? req.output}`, signal: gates.signal };
    let seatGate = gates.seats.get(req.seatId);
    if (!seatGate) {
      seatGate = new PriorityGate({ capacity: 1 });
      gates.seats.set(req.seatId, seatGate);
    }
    const releases: (() => void)[] = [];
    try {
      releases.push(await seatGate.acquire(ask));
      if (kind === "background") {
        releases.push(await gates.background.acquire(ask));
      }
      releases.push(await gates.share.acquire(ask));
      releases.push(await gates.pool.acquire(ask));
      gates.onSeatStart?.(req.seatId, req.ticket?.id);
      try {
        return await dep.runSeat(req);
      } finally {
        gates.onSeatEnd?.(req.seatId, req.ticket?.id);
      }
    } finally {
      for (const release of releases.reverse()) {
        release();
      }
    }
  };
  return { ...dep, runSeat: runSeat as Department["runSeat"] };
}

/** Drive `ticketIds` to done (or a stop) in parallel. Resolves when every lane has ended. */
export async function dispatchTickets(
  dep: Department,
  ticketIds: readonly string[],
  options: DispatcherOptions = {},
): Promise<DispatchResult> {
  const headcount = { ...dep.chart.headcount, ...(options.headcount ?? {}) };
  const signal = options.signal;
  const emit = (event: DispatcherEvent) => {
    try {
      options.onEvent?.(event);
    } catch {
      // a broken listener must not stop the department
    }
  };

  const tickets = new Map<string, Ticket>();
  for (const id of new Set(ticketIds)) {
    const t = await dep.store.get("ticket", id);
    if (t) {
      tickets.set(id, t);
    }
  }
  const critical = criticalPathLengths([...tickets.values()]);
  const orderOf = (t: Ticket | undefined) => (t ? ticketOrder(t, critical) : { rank: 0, key: [] });

  const stats: DispatcherStats = { peakLanes: 0, peakSeats: 0, ticks: 0, tickMs: [] };
  let seatsNow = 0;
  /** Live seat sessions per ticket, for the kill Handoff. */
  const working = new Map<string, string>();
  const gated = gatedDepartment(dep, {
    seats: new Map(),
    share: new PriorityGate({ capacity: headcount.seatsInFlight }),
    background: new PriorityGate({ capacity: Math.max(1, headcount.background) }),
    pool: options.pool ?? globalWorkPool(),
    order: orderOf,
    signal,
    onSeatStart: (seat, ticketId) => {
      seatsNow++;
      stats.peakSeats = Math.max(stats.peakSeats, seatsNow);
      if (ticketId) {
        working.set(ticketId, seat);
      }
    },
    onSeatEnd: (_seat, ticketId) => {
      seatsNow--;
      if (ticketId) {
        working.delete(ticketId);
      }
    },
  });

  const pending = new Set(tickets.keys());
  const lanes = new Map<string, Promise<void>>();
  /** Scope of each ticket in a lane, as admitted. */
  const inFlight = new Map<string, readonly string[]>();
  const deferred = new Set<string>();
  const runs: TicketRun[] = [];
  const skipped: { id: string; reason: string }[] = [];
  const handoffs: Handoff[] = [];
  const maxLanes = Math.max(1, headcount.worktrees);

  /** Final state of each lane that ended (its `TicketRun`). */
  const finished = new Map<string, TicketState>();
  /**
   * A dependency's state without a store read for tickets of this run (ORG-123:
   * a tick must not queue behind the lanes' writes): not started = its row as
   * loaded, in a lane = not delivered yet, ended = the lane's final state.
   * Only dependencies outside the run are read.
   */
  const stateOf = async (id: string): Promise<TicketState | undefined> => {
    if (tickets.has(id)) {
      if (lanes.has(id)) {
        return undefined;
      }
      const ended = finished.get(id);
      if (ended) {
        return ended;
      }
      if (pending.has(id)) {
        return tickets.get(id)!.state;
      }
    }
    return (await dep.store.get("ticket", id))?.state;
  };

  const skippedIds = new Set<string>();

  /** Pending tickets whose deps have all landed. Skips (transitively) those behind a stopped dep. */
  const admissible = async (): Promise<Ticket[]> => {
    for (let changed = true; changed; ) {
      changed = false;
      const candidates: Ticket[] = [];
      for (const id of [...pending]) {
        const ticket = tickets.get(id);
        if (!ticket) {
          pending.delete(id);
          skipped.push({ id, reason: "ticket vanished" });
          continue;
        }
        let blocker: string | undefined;
        let waiting = false;
        for (const d of ticket.deps) {
          const state = await stateOf(d);
          if (state && DELIVERED.has(state)) {
            continue;
          }
          if (skippedIds.has(d)) {
            blocker = `dependency ${d} was not started`;
          } else if (state && STUCK.has(state) && !pending.has(d)) {
            blocker = `dependency ${d} is ${state}`;
          }
          waiting = true;
          break;
        }
        if (blocker) {
          pending.delete(id);
          skippedIds.add(id);
          skipped.push({ id, reason: blocker });
          emit({ kind: "skipped", ticketId: id, reason: blocker });
          changed = true; // its dependents are skipped on the next pass
        } else if (!waiting) {
          candidates.push(ticket);
        }
      }
      if (!changed) {
        return candidates;
      }
    }
    return [];
  };

  /** One scheduling decision: admit what fits. */
  const tick = async (): Promise<void> => {
    const started = performance.now();
    stats.ticks++;
    const candidates = await admissible();
    candidates.sort((a, b) => compareOrder(orderOf(a), orderOf(b)));
    for (const ticket of candidates) {
      if (lanes.size >= maxLanes || signal?.aborted) {
        break;
      }
      let blocked = false;
      for (const [other, scope] of inFlight) {
        const globs = scopeOverlap(ticket.scope, scope);
        if (globs) {
          blocked = true;
          const key = `${ticket.id}>${other}`;
          if (!deferred.has(key)) {
            deferred.add(key);
            emit({ kind: "deferred", ticketId: ticket.id, behind: other, globs });
          }
          break;
        }
      }
      if (blocked) {
        continue;
      }
      pending.delete(ticket.id);
      inFlight.set(ticket.id, ticket.scope);
      const lane = (async () => {
        const run = await (options.drive ?? driveTicket)(gated, ticket.id, {
          maxReviewRounds: options.maxReviewRounds,
          maxStagesPerTicket: options.maxStagesPerTicket,
          signal,
        }).catch((error): TicketRun => ({
          id: ticket.id,
          state: ticket.state,
          stages: [],
          stopped: error instanceof Error ? error.message : String(error),
        }));
        runs.push(run);
        finished.set(ticket.id, run.state);
        emit({ kind: "finished", ticketId: ticket.id, run });
        if (run.stopped === KILLED) {
          const handoff = await writeCodeHandoff(dep, {
            ticketId: ticket.id,
            reason: "killed",
            from: working.get(ticket.id),
            stages: run.stages,
            lastProgress: run.stages.length ? `was in the ${run.stages.at(-1)} stage when the run was killed` : undefined,
          }).catch(() => undefined);
          if (handoff) {
            handoffs.push(handoff);
            emit({ kind: "handoff", ticketId: ticket.id, handoff });
          }
        }
      })().finally(() => {
        lanes.delete(ticket.id);
        inFlight.delete(ticket.id);
      });
      lanes.set(ticket.id, lane);
      stats.peakLanes = Math.max(stats.peakLanes, lanes.size);
      emit({ kind: "admitted", ticketId: ticket.id, lane: lanes.size });
    }
    stats.tickMs.push(performance.now() - started);
  };

  await tick();
  while (lanes.size) {
    await Promise.race(lanes.values());
    // Let `finally` remove the finished lane before the next decision.
    await Promise.resolve();
    if (!signal?.aborted) {
      await tick();
    }
  }
  if (signal?.aborted) {
    for (const id of pending) {
      skipped.push({ id, reason: KILLED });
    }
  } else {
    for (const id of pending) {
      skipped.push({ id, reason: "dependencies never landed" });
    }
  }
  // Stable output: the order tickets were planned in.
  runs.sort((a, b) => ticketNumber(a.id) - ticketNumber(b.id));
  handoffs.sort((a, b) => ticketNumber(a.ticketId) - ticketNumber(b.ticketId));
  return { runs, skipped, handoffs, stats };
}
