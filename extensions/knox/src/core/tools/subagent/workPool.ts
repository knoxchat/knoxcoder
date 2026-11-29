/**
 * One global work budget for agent sessions in this process (ORG-060).
 *
 * Before the Department there were three independent caps: task fan-out
 * concurrency, parallel explores, and background jobs. They now draw from
 * one pool: a `PriorityGate` of `MAX_SUBAGENT_CONCURRENCY` (8) permits for
 * every agent session in the process, with a sub-cap for background work
 * (2, same as `MAX_CONCURRENT_BG_JOBS`). Per-call fan-out concurrency
 * (default 3) and the Department's `headcount.seatsInFlight` are shares
 * inside it, so chat children and seats together never exceed 8.
 *
 * Order is deterministic: rank (lower first), then a tie-break key, then
 * arrival. Starvation guard: every `agingGrants` grants that pass a waiter
 * improve its rank by one, so a low-priority request is never parked
 * forever behind a stream of high-priority ones. Aging counts grants, not
 * wall time, so tests and the bench replay exactly.
 *
 * Deadlock rule: only leaf sessions hold a permit (task children, explores,
 * seat sessions). A holder never waits for another permit, because children
 * cannot spawn (`CHILD_BLOCKED_TOOLS`) and seats cannot call `builtin_task`.
 *
 * The CLI `knox bg` jobs run in their own processes; their file-count cap in
 * `cli/background.ts` still applies there.
 */

import { MAX_SUBAGENT_CONCURRENCY } from "./scheduler";

export type WorkKind = "seat" | "task" | "explore" | "background";

export interface WorkRequest {
  kind: WorkKind;
  /** Lower runs first. Interactive chat work uses `WORK_RANK_INTERACTIVE`. */
  rank: number;
  /** Tie-break inside a rank (e.g. critical path, ticket age). Lower first. */
  key?: readonly number[];
  label?: string;
  signal?: AbortSignal;
}

/** The user is waiting on a chat turn: ahead of every department ticket. */
export const WORK_RANK_INTERACTIVE = -1;
export const MAX_BACKGROUND_PERMITS = 2;
const DEFAULT_AGING_GRANTS = 4;

interface Waiter {
  req: WorkRequest;
  seq: number;
  passed: number;
  resolve: (release: () => void) => void;
  reject: (error: Error) => void;
  onAbort?: () => void;
}

export interface PriorityGateStats {
  capacity: number;
  inFlight: number;
  waiting: number;
  byKind: Record<WorkKind, number>;
  granted: number;
}

function abortError(label?: string): Error {
  const error = new Error(label ? `${label}: stopped before it started` : "stopped before it started");
  error.name = "AbortError";
  return error;
}

function compareKey(a: readonly number[] = [], b: readonly number[] = []): number {
  for (let i = 0; i < Math.max(a.length, b.length); i++) {
    const d = (a[i] ?? 0) - (b[i] ?? 0);
    if (d !== 0) {
      return d;
    }
  }
  return 0;
}

export class PriorityGate {
  private capacity: number;
  private readonly backgroundCap: number;
  private readonly agingGrants: number;
  private readonly waiters: Waiter[] = [];
  private readonly inFlightByKind: Record<WorkKind, number> = { seat: 0, task: 0, explore: 0, background: 0 };
  private inFlight = 0;
  private seq = 0;
  private granted = 0;

  constructor(options: { capacity: number; backgroundCap?: number; agingGrants?: number }) {
    this.capacity = Math.max(1, Math.floor(options.capacity));
    this.backgroundCap = Math.max(0, Math.floor(options.backgroundCap ?? MAX_BACKGROUND_PERMITS));
    this.agingGrants = Math.max(1, Math.floor(options.agingGrants ?? DEFAULT_AGING_GRANTS));
  }

  setCapacity(capacity: number): void {
    this.capacity = Math.max(1, Math.floor(capacity));
    this.pump();
  }

  stats(): PriorityGateStats {
    return {
      capacity: this.capacity,
      inFlight: this.inFlight,
      waiting: this.waiters.length,
      byKind: { ...this.inFlightByKind },
      granted: this.granted,
    };
  }

  /** Wait for a permit. The returned release is idempotent. */
  acquire(req: WorkRequest): Promise<() => void> {
    if (req.signal?.aborted) {
      return Promise.reject(abortError(req.label));
    }
    return new Promise((resolve, reject) => {
      const waiter: Waiter = { req, seq: ++this.seq, passed: 0, resolve, reject };
      if (req.signal) {
        waiter.onAbort = () => {
          const i = this.waiters.indexOf(waiter);
          if (i >= 0) {
            this.waiters.splice(i, 1);
            reject(abortError(req.label));
          }
        };
        req.signal.addEventListener("abort", waiter.onAbort, { once: true });
      }
      this.waiters.push(waiter);
      this.pump();
    });
  }

  async run<T>(req: WorkRequest, fn: () => Promise<T>): Promise<T> {
    const release = await this.acquire(req);
    try {
      return await fn();
    } finally {
      release();
    }
  }

  private effectiveRank(w: Waiter): number {
    return w.req.rank - Math.floor(w.passed / this.agingGrants);
  }

  private eligible(w: Waiter): boolean {
    return w.req.kind !== "background" || this.inFlightByKind.background < this.backgroundCap;
  }

  private pick(): Waiter | undefined {
    let best: Waiter | undefined;
    for (const w of this.waiters) {
      if (!this.eligible(w)) {
        continue;
      }
      if (
        !best ||
        this.effectiveRank(w) - this.effectiveRank(best) < 0 ||
        (this.effectiveRank(w) === this.effectiveRank(best) &&
          (compareKey(w.req.key, best.req.key) < 0 || (compareKey(w.req.key, best.req.key) === 0 && w.seq < best.seq)))
      ) {
        best = w;
      }
    }
    return best;
  }

  private pump(): void {
    while (this.inFlight < this.capacity) {
      const next = this.pick();
      if (!next) {
        return;
      }
      this.waiters.splice(this.waiters.indexOf(next), 1);
      for (const w of this.waiters) {
        w.passed++;
      }
      if (next.onAbort) {
        next.req.signal?.removeEventListener("abort", next.onAbort);
      }
      this.inFlight++;
      this.inFlightByKind[next.req.kind]++;
      this.granted++;
      let released = false;
      const kind = next.req.kind;
      next.resolve(() => {
        if (released) {
          return;
        }
        released = true;
        this.inFlight--;
        this.inFlightByKind[kind]--;
        this.pump();
      });
    }
  }
}

let pool: PriorityGate | undefined;

/** The process-wide pool every agent session draws from. */
export function globalWorkPool(): PriorityGate {
  pool ??= new PriorityGate({ capacity: MAX_SUBAGENT_CONCURRENCY });
  return pool;
}

/** @internal Tests. */
export function resetGlobalWorkPool(): void {
  pool = undefined;
}
