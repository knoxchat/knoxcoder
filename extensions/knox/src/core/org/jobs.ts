/**
 * Seat rows for the jobs panel (ORG-046).
 *
 * The department runner is the only writer: one row per seat session, keyed
 * `seat:<runId>:<seatId>:<n>`. Every row of a run shares the run's abort
 * controller, so Kill on any seat row stops that epic run between steps.
 * The seat loop honours `extras.abortSignal` like any agent loop. Rows are
 * plain `AgentBackgroundJob`s (`kind: "seat"`), so the panel has one source
 * of truth for what is running.
 */

import type { AgentBackgroundJob, AgentJobEvent } from "../protocol/agentJobs";

const MAX_FINISHED = 30;

interface SeatJobRow {
  job: AgentBackgroundJob;
  runId: string;
}

const rows = new Map<string, SeatJobRow>();
const runs = new Map<string, AbortController>();
type Listener = (event: AgentJobEvent, job: AgentBackgroundJob) => void;
const listeners = new Set<Listener>();
let counter = 0;

function emit(event: AgentJobEvent, job: AgentBackgroundJob): void {
  for (const l of listeners) {
    try {
      l(event, { ...job });
    } catch {
      // a broken listener must not stop a seat
    }
  }
}

export function subscribeSeatJobs(listener: Listener): () => void {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

/** Register an epic run. Returns its abort signal. */
export function startSeatRun(runId: string, parent?: AbortSignal): AbortController {
  const controller = new AbortController();
  if (parent) {
    if (parent.aborted) {
      controller.abort();
    } else {
      parent.addEventListener("abort", () => controller.abort(), { once: true });
    }
  }
  runs.set(runId, controller);
  return controller;
}

export function endSeatRun(runId: string): void {
  runs.delete(runId);
}

export function seatRunSignal(runId: string): AbortSignal | undefined {
  return runs.get(runId)?.signal;
}

/** A seat session started. */
export function seatJobStarted(runId: string, seatId: string, title: string, now = Date.now()): string {
  const id = `seat:${runId}:${seatId}:${++counter}`;
  const job: AgentBackgroundJob = { id, kind: "seat", title: `${seatId}: ${title}`.slice(0, 200), status: "running", startedAt: now };
  rows.set(id, { job, runId });
  emit("started", job);
  return id;
}

/** Progress line (last step) on a running seat row. */
export function seatJobProgress(id: string, detail: string): void {
  const row = rows.get(id);
  if (!row || row.job.status !== "running") {
    return;
  }
  row.job.detail = detail.slice(0, 500);
  emit("updated", row.job);
}

export function seatJobFinished(id: string, ok: boolean, detail?: string, now = Date.now()): void {
  const row = rows.get(id);
  if (!row) {
    return;
  }
  const aborted = runs.get(row.runId)?.signal.aborted ?? false;
  // `exited` (not `done`): the GUI jobs panel knows exited / killed / failed.
  row.job.status = aborted ? "killed" : ok ? "exited" : "failed";
  row.job.endedAt = now;
  if (detail) {
    row.job.detail = detail.slice(0, 500);
  }
  emit("completed", row.job);
  prune();
}

function prune(): void {
  const finished = [...rows.values()].filter((r) => r.job.status !== "running").sort((a, b) => (a.job.endedAt ?? 0) - (b.job.endedAt ?? 0));
  for (const r of finished.slice(0, Math.max(0, finished.length - MAX_FINISHED))) {
    rows.delete(r.job.id);
  }
}

export function listSeatJobs(): AgentBackgroundJob[] {
  return [...rows.values()].map((r) => ({ ...r.job }));
}

/** Kill from the jobs panel: abort the whole epic run the seat belongs to. */
export function killSeatJob(id: string): boolean {
  const row = rows.get(id);
  if (!row) {
    return false;
  }
  const run = runs.get(row.runId);
  if (!run) {
    return row.job.status !== "running" ? false : (seatJobFinished(id, false, "run already ended"), true);
  }
  run.abort();
  return true;
}

export function killAllSeatJobs(): void {
  for (const run of runs.values()) {
    run.abort();
  }
}

export function dismissSeatJob(id: string): boolean {
  const row = rows.get(id);
  if (!row || row.job.status === "running") {
    return false;
  }
  rows.delete(id);
  return true;
}

export function dismissFinishedSeatJobs(): void {
  for (const [id, row] of rows) {
    if (row.job.status !== "running") {
      rows.delete(id);
    }
  }
}

/** @internal Tests. */
export function resetSeatJobs(): void {
  rows.clear();
  runs.clear();
  listeners.clear();
  counter = 0;
}
