/**
 * One epic, end to end:
 *
 *   CEO sentence → intake → (L0: fast path) → planning →
 *   dispatcher (ORG-060): every ticket in its own lane, in parallel within
 *   headcount, dependency order enforced:
 *     engineer ⇄ review (bounded rounds) → QA → land → PM acceptance
 *   → status report
 */

import fs from "node:fs";
import path from "node:path";

import type { Department } from "./department";
import { WORKSPACE_ORG_YAML } from "./orgChart";
import { runHiringReview, type HiringReviewResult } from "./hiring";
import { runReorgReview, type ReorgReviewResult } from "./reorg";
import { dispatchTickets, type DispatcherOptions, type DispatchResult } from "./dispatcher";
import { gcDepartment } from "./gc";
import { proposePrMirrors } from "./gitHosted";
import { recoverLandings } from "./landingJournal";
import { recoverReverts } from "./revertRecovery";
import { reconcileWork } from "./workReconcile";
import { type DriveTicketOptions, type TicketRun } from "./driveTicket";
import { runDesignReviews, type DesignReviewResult } from "./rituals/designReview";
import { runIntake, type IntakeHintSource, type IntakeResult } from "./rituals/intake";
import { runPlanning, type PlanningResult } from "./rituals/planning";
import { resolveIncidents, runPostmortem, type PostmortemResult } from "./rituals/postmortem";
import { runReleaseRitual, type ReleaseResult } from "./rituals/release";
import { runRetro, type RetroResult } from "./rituals/retro";
import { runStatusReport, type StatusReportResult } from "./rituals/statusReport";
import type { Ticket } from "./types";
import type { TaskPlan } from "../tools/planStore";

export { driveTicket, KILLED, type DriveTicketOptions, type TicketRun } from "./driveTicket";

export interface RunEpicOptions extends DriveTicketOptions {
  message: string;
  hint?: IntakeHintSource;
  plan?: TaskPlan;
  /** Dispatcher knobs (headcount override, events, pool). */
  dispatch?: Omit<DispatcherOptions, "signal" | "maxReviewRounds" | "maxStagesPerTicket">;
  /** Called once intake opened the epic, before planning (ORG-140 records it on the roadmap item). */
  onEpic?: (epicId: string) => Promise<void>;
}

export type RunEpicResult =
  | { kind: "fast_path"; intake: Extract<IntakeResult, { kind: "fast_path" }> }
  | {
      kind: "epic";
      intake: Extract<IntakeResult, { kind: "epic" }>;
      planning: PlanningResult;
      /** Design review of the L3 / needs_design tickets before the dispatch. */
      design?: DesignReviewResult[];
      tickets: TicketRun[];
      /** Tickets the dispatcher did not start, Handoffs it wrote, and its stats. */
      dispatch?: Omit<DispatchResult, "runs">;
      report?: StatusReportResult;
      retro?: RetroResult;
      release?: ReleaseResult;
      /** ORG-143: a reorg proposal filed after a closed epic, when the record supports one. */
      reorg?: ReorgReviewResult;
      /** ORG-142: specialist hires proposed after a closed epic. */
      hiring?: HiringReviewResult;
      /**
       * Follow-up tickets filed in this epic during the run and then run
       * (incident fixes ORG-111, docs ORG-114), plus the postmortems written (ORG-112).
       */
      incidents?: { fixRuns: TicketRun[]; postmortems: PostmortemResult[]; resolved: string[] };
    };

/** Tickets in an order that respects deps (creation order breaks ties). */
export function dependencyOrder(tickets: readonly Ticket[]): Ticket[] {
  const byId = new Map(tickets.map((t) => [t.id, t]));
  const seen = new Set<string>();
  const out: Ticket[] = [];
  const visit = (t: Ticket, stack: Set<string>) => {
    if (seen.has(t.id) || stack.has(t.id)) {
      return;
    }
    stack.add(t.id);
    for (const d of t.deps) {
      const dep = byId.get(d);
      if (dep) {
        visit(dep, stack);
      }
    }
    stack.delete(t.id);
    seen.add(t.id);
    out.push(t);
  };
  for (const t of [...tickets].sort((a, b) => a.createdAt - b.createdAt || a.id.localeCompare(b.id, undefined, { numeric: true }))) {
    visit(t, new Set());
  }
  return out;
}

/** What every run does before it drives anything: settle an interrupted land or revert, then prove the tree can be verified. */
export async function beforeRun(dep: Department): Promise<void> {
  await recoverLandings(dep);
  await recoverReverts(dep);
  // ORG-185: the Brain follows the tree (the user may have restored a checkpoint).
  await reconcileWork(dep, { librarian: true });
  await dep.preflight?.();
}

export async function runEpic(dep: Department, options: RunEpicOptions): Promise<RunEpicResult> {
  await beforeRun(dep);
  const intake = await runIntake(dep, { message: options.message, hint: options.hint });
  if (intake.kind === "fast_path") {
    return { kind: "fast_path", intake };
  }
  await options.onEpic?.(intake.epic.id);
  const planning = await runPlanning(dep, { epic: intake.epic, risk: intake.classification.level, plan: options.plan });
  const ids = planning.ok ? dependencyOrder(planning.tickets).map((t) => t.id) : [];
  const finished = await driveEpicTickets(dep, intake.epic.id, ids, options);
  return { kind: "epic", intake, planning, ...finished };
}

export interface ContinueEpicResult {
  epicId: string;
  /** Tickets this call drove (not terminal at the start). */
  resumed: string[];
  design: DesignReviewResult[];
  tickets: TicketRun[];
  dispatch?: Omit<DispatchResult, "runs">;
  report?: StatusReportResult;
  retro?: RetroResult;
  release?: ReleaseResult;
  reorg?: ReorgReviewResult;
  hiring?: HiringReviewResult;
  incidents?: { fixRuns: TicketRun[]; postmortems: PostmortemResult[]; resolved: string[] };
}

/** States `continueEpic` leaves alone: finished, or waiting on a person. */
export const NOT_RESUMED: ReadonlySet<string> = new Set(["done", "cancelled", "intake", "triaged", "blocked", "escalated", "accepted"]);

/**
 * Pick an open epic up where it stopped (after a restart, a CEO decision,
 * or an approved RFC): design review for the tickets waiting on one, then
 * the dispatcher over every ticket that can move, then the same closing
 * rituals as `runEpic`. Tickets waiting on a person stay where they are.
 */
export async function continueEpic(dep: Department, epicId: string, options: Omit<RunEpicOptions, "message" | "hint" | "plan"> = {}): Promise<ContinueEpicResult> {
  const epic = await dep.store.get("epic", epicId);
  if (!epic) {
    throw new Error(`no epic ${epicId}`);
  }
  const tickets = (await dep.store.list("ticket")).rows.filter((t) => t.epicId === epicId && !NOT_RESUMED.has(t.state));
  const ids = dependencyOrder(tickets).map((t) => t.id);
  if (epic.state !== "open") {
    return { epicId, resumed: [], design: [], tickets: [] };
  }
  if (ids.length) {
    await beforeRun(dep);
  }
  const finished = await driveEpicTickets(dep, epicId, ids, options);
  return { epicId, resumed: ids, design: finished.design ?? [], ...finished };
}

/** Design review, dispatch, follow-ups, and the closing rituals for these tickets (ORG-147 reuses it). */
export async function driveEpicTickets(
  dep: Department,
  epicId: string,
  ids: readonly string[],
  options: Omit<RunEpicOptions, "message" | "hint" | "plan">,
): Promise<Omit<Extract<RunEpicResult, { kind: "epic" }>, "kind" | "intake" | "planning">> {
  // Tickets that need a design get their RFC and verdict before any code.
  const design = ids.length ? await runDesignReviews(dep, ids) : [];
  let runs: TicketRun[] = [];
  let dispatch: Omit<DispatchResult, "runs"> | undefined;
  if (ids.length && !options.signal?.aborted) {
    const result = await dispatchTickets(dep, [...ids], {
      ...options.dispatch,
      signal: options.signal,
      maxReviewRounds: options.maxReviewRounds,
      maxStagesPerTicket: options.maxStagesPerTicket,
    });
    ({ runs, ...dispatch } = result);
  }
  const designOut = design.length ? design : undefined;
  const incidents = options.signal?.aborted ? undefined : await followIncidents(dep, epicId, options, [...runs.map((r) => r.id), ...ids]);
  if (options.signal?.aborted) {
    // Killed: no status report; the Handoffs are the record.
    return { design: designOut, tickets: runs, dispatch };
  }
  const report = await runStatusReport(dep, epicId).catch((error) => {
    dep.log(`status report failed: ${error instanceof Error ? error.message : String(error)}`);
    return undefined;
  });
  // ORG-086: a closed epic gets a retro (never blocks the result).
  let retro: RetroResult | undefined;
  if ((await dep.store.get("epic", epicId).catch(() => undefined))?.state === "done") {
    retro = await runRetro(dep, epicId).catch((error) => {
      dep.log(`retro failed: ${error instanceof Error ? error.message : String(error)}`);
      return undefined;
    });
  }
  // ORG-143: after a closed epic, propose org.yaml changes the record supports (never blocks the result).
  let reorg: ReorgReviewResult | undefined;
  if (retro && dep.workspaceDir) {
    const file = path.join(dep.workspaceDir, WORKSPACE_ORG_YAML);
    reorg = await runReorgReview(dep, {
      readOrgYaml: async () => {
        try {
          return fs.readFileSync(file, "utf8");
        } catch {
          return undefined;
        }
      },
    }).catch((error) => {
      dep.log(`reorg review failed: ${error instanceof Error ? error.message : String(error)}`);
      return undefined;
    });
  }
  // ORG-142: a recurring failure class becomes a specialist proposal (never blocks the result).
  const hiring = retro
    ? await runHiringReview(dep).catch((error) => {
        dep.log(`hiring review failed: ${error instanceof Error ? error.message : String(error)}`);
        return undefined;
      })
    : undefined;
  // ORG-110: what landed waits in one release proposal for the CEO (never blocks the result).
  let release: ReleaseResult | undefined;
  if (dep.workspaceDir) {
    release = await runReleaseRitual(dep, { workspaceDir: dep.workspaceDir }).catch((error) => {
      dep.log(`release ritual failed: ${error instanceof Error ? error.message : String(error)}`);
      return undefined;
    });
  }
  // ORG-146: in git-hosted mode, each reviewed change head waits in one push decision (never blocks the result).
  if (dep.gitHosted) {
    await proposePrMirrors(dep, dep.gitHosted).catch((error) => dep.log(`pull request proposals failed: ${error instanceof Error ? error.message : String(error)}`));
  }
  // ORG-123: finished worktrees, superseded patches, free pages (never blocks the result).
  await gcDepartment(dep).catch((error) => dep.log(`gc failed: ${error instanceof Error ? error.message : String(error)}`));
  return { design: designOut, tickets: runs, dispatch, report, retro, release, incidents, reorg, hiring };
}

/** Rounds of follow-up tickets per epic run (a fix that causes its own incident gets one more). */
const MAX_FIX_ROUNDS = 2;

/**
 * After the dispatch: code filed follow-up tickets in this epic while it ran
 * (an incident's fix ticket, a Writer's docs ticket) and readied them. Run
 * them (bounded rounds), write each mitigated incident's postmortem, and
 * resolve the ones whose fix landed. Never throws; a failure is logged and
 * the epic result stands.
 */
async function followIncidents(
  dep: Department,
  epicId: string,
  options: Omit<RunEpicOptions, "message" | "hint" | "plan">,
  /** Planned or already run: never a follow-up. */
  known: readonly string[],
): Promise<{ fixRuns: TicketRun[]; postmortems: PostmortemResult[]; resolved: string[] } | undefined> {
  try {
    const fixRuns: TicketRun[] = [];
    const ran = new Set(known);
    for (let round = 0; round < MAX_FIX_ROUNDS && !options.signal?.aborted; round++) {
      const fixes = (await dep.store.list("ticket", { states: ["ready"] })).rows
        .filter((t) => t.epicId === epicId && !ran.has(t.id))
        .sort((a, b) => a.createdAt - b.createdAt)
        .map((t) => t.id);
      if (!fixes.length) {
        break;
      }
      fixes.forEach((id) => ran.add(id));
      const result = await dispatchTickets(dep, fixes, {
        ...options.dispatch,
        signal: options.signal,
        maxReviewRounds: options.maxReviewRounds,
        maxStagesPerTicket: options.maxStagesPerTicket,
      });
      fixRuns.push(...result.runs);
    }
    const postmortems: PostmortemResult[] = [];
    for (const i of (await dep.store.list("incident")).rows) {
      if (i.state === "mitigated" && !i.postmortem) {
        postmortems.push(await runPostmortem(dep, i.id));
      }
    }
    const resolved = await resolveIncidents(dep);
    if (!fixRuns.length && !postmortems.length && !resolved.length) {
      return undefined;
    }
    return { fixRuns, postmortems, resolved: [...new Set([...postmortems.filter((p) => p.resolved).map((p) => p.incident!.id), ...resolved])] };
  } catch (error) {
    dep.log(`incident follow-up failed: ${error instanceof Error ? error.message : String(error)}`);
    return undefined;
  }
}
