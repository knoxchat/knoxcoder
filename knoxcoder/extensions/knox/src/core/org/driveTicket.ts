/**
 * One ticket's lane: pick the next stage from the ticket's state and run it,
 * until the ticket is done, parked, escalated, or the run is killed.
 *
 * Every step is a stage function whose guards decide; this driver only
 * picks the next stage from the ticket's state. It never skips a state and
 * never retries without bound: a ticket that runs out of rounds is moved to
 * `escalated` by the Engineering Manager seat, with the reason on the event.
 * The dispatcher (ORG-060) runs many lanes in parallel.
 */

import { enforceEpicBudget } from "./budget";
import type { Department } from "./department";
import { forRepo, seatsWithRole } from "./department";
import { crossRepoContractSections, landLinked } from "./multiRepo";
import { fileDocsFollowUp } from "./docsFollow";
import { runAcceptance } from "./rituals/acceptance";
import { runLibrarian } from "./rituals/librarian";
import { runEngineerStage } from "./stages/engineer";
import { runLandStage } from "./stages/land";
import { runQaStage } from "./stages/qa";
import { runReviewStage } from "./stages/review";
import { runSecurityStage } from "./stages/security";
import type { Ticket, TicketState } from "./types";
import { transitionTicket } from "./workflow";

export interface DriveTicketOptions {
  /** Request-changes rounds per ticket before escalation. Default 3. */
  maxReviewRounds?: number;
  /** Stage invocations per ticket before escalation. Default 24. */
  /** Merge-queue bounces before the ticket escalates (ORG-159). Default 3. */
  maxBounces?: number;
  maxStagesPerTicket?: number;
  /** Kill: stop between stages; an aborted stage is handed off, never escalated. */
  signal?: AbortSignal;
}

export interface TicketRun {
  id: string;
  state: TicketState;
  stages: string[];
  stopped?: string;
}

/** `TicketRun.stopped` when the run was killed. */
export const KILLED = "killed";

const TERMINAL: ReadonlySet<TicketState> = new Set(["done", "cancelled"]);
/** States the lane does not drive (design review is the CEO / Architect's; the rest wait on a person). */
const PARKED: ReadonlySet<TicketState> = new Set([
  "intake",
  "triaged",
  "needs_design",
  "design_review",
  "blocked",
  "escalated",
  "accepted",
]);

async function escalate(dep: Department, ticket: Ticket, reason: string): Promise<Ticket> {
  const em = seatsWithRole(dep.chart, "engineering-manager")[0] ?? seatsWithRole(dep.chart, "head-of-engineering")[0];
  if (!em) {
    return ticket;
  }
  try {
    return await transitionTicket(dep.store, dep.env, {
      ticketId: ticket.id,
      to: "escalated",
      actor: { seat: em.seat.id, role: em.charter.role },
      reason,
      now: dep.now(),
    });
  } catch {
    return ticket;
  }
}

/** Drive one ticket until it is done, parked, or escalated. */
export async function driveTicket(
  root: Department,
  ticketId: string,
  options: DriveTicketOptions = {},
): Promise<TicketRun> {
  const run: TicketRun = { id: ticketId, state: "intake", stages: [] };
  // ORG-141: the ticket's repo decides the worktree, verifier, lander, and merge queue.
  let dep: Department;
  try {
    dep = forRepo(root, (await root.store.get("ticket", ticketId))?.repo);
  } catch (error) {
    run.stopped = error instanceof Error ? error.message : String(error);
    return run;
  }
  const maxRounds = options.maxReviewRounds ?? 3;
  const maxStages = options.maxStagesPerTicket ?? 24;
  let rounds = 0;
  const maxBounces = options.maxBounces ?? 3;
  let bounces = 0;
  let undecided = 0;
  let carry: { title: string; body: string }[] = [];
  let librarianRan = false;

  for (let i = 0; i < maxStages; i++) {
    try {
      const stop = await step();
      if (stop) {
        return run;
      }
    } catch (error) {
      const reason = error instanceof Error ? error.message : String(error);
      if (options.signal?.aborted) {
        // Killed mid-stage: the dispatcher writes the Handoff; nothing escalates.
        run.state = (await dep.store.get("ticket", ticketId))?.state ?? run.state;
        run.stopped = KILLED;
        return run;
      }
      // A guard refusal or a port failure stops this ticket, not the epic.
      const current = await dep.store.get("ticket", ticketId);
      run.state = current ? (await escalate(dep, current, reason)).state : run.state;
      run.stopped = reason;
      return run;
    }
  }
  const last = await dep.store.get("ticket", ticketId);
  if (last && !TERMINAL.has(last.state)) {
    run.state = (await escalate(dep, last, `${maxStages} stages without finishing`)).state;
    run.stopped = "stage budget exhausted";
  }
  return run;

  /** ORG-159: a change the queue keeps sending back is a person's problem, not another full pipeline. */
  async function bounced(ticket: Ticket, reason: string): Promise<boolean> {
    bounces++;
    if (bounces < maxBounces) {
      return false;
    }
    run.state = (await escalate(dep, ticket, `bounced from the merge queue ${bounces} times; last: ${reason}`.slice(0, 1_000))).state;
    run.stopped = "bounces exhausted";
    return true;
  }

  /** One stage. Returns true when the ticket should stop here. */
  async function step(): Promise<boolean> {
    const ticket = await dep.store.get("ticket", ticketId);
    if (!ticket) {
      run.stopped = "ticket vanished";
      return true;
    }
    run.state = ticket.state;
    if (TERMINAL.has(ticket.state) || PARKED.has(ticket.state)) {
      return true;
    }
    if (options.signal?.aborted) {
      run.stopped = KILLED;
      return true;
    }
    // The CEO paused the epic (ORG-040): stop between stages, keep the worktree.
    if (ticket.epicId) {
      const epic = await dep.store.get("epic", ticket.epicId).catch(() => undefined);
      if (epic && epic.state !== "open") {
        run.stopped = `epic ${epic.id} is ${epic.state}`;
        return true;
      }
      // At 100% of the epic budget the ticket parks on a CEO decision.
      const budget = await enforceEpicBudget(dep, ticket);
      if (budget.parked) {
        run.state = (await dep.store.get("ticket", ticketId))?.state ?? run.state;
        run.stopped = budget.reason ?? "epic budget exhausted";
        return true;
      }
    }
    switch (ticket.state) {
      case "ready":
      case "in_progress":
      case "changes_requested": {
        if (ticket.state === "changes_requested") {
          rounds++;
          if (rounds > maxRounds) {
            run.state = (await escalate(dep, ticket, `${maxRounds} review rounds without approval`)).state;
            run.stopped = "review rounds exhausted";
            return true;
          }
        }
        run.stages.push("engineer");
        const contracts = await crossRepoContractSections(root, ticket).catch(() => []);
        const r = await runEngineerStage(dep, ticketId, { extraSections: [...contracts, ...carry] });
        carry = [];
        if (!r.ok) {
          run.state = (await escalate(dep, r.ticket, r.reason ?? "engineer stage failed")).state;
          run.stopped = r.reason;
          return true;
        }
        return false;
      }
      case "in_review": {
        run.stages.push("review");
        const r = await runReviewStage(dep, ticketId);
        if (r.waitingFor) {
          // ORG-145: a person holds the reviewing seat; the lane resumes after their review.
          run.state = r.ticket.state;
          run.stopped = `waiting for ${r.waitingFor} (a person) to review`;
          return true;
        }
        if (!r.ok) {
          undecided++;
          if (undecided > 1) {
            run.state = (await escalate(dep, r.ticket, r.reason ?? "review did not decide")).state;
            run.stopped = r.reason;
            return true;
          }
        }
        return false;
      }
      case "approved":
      case "qa": {
        run.stages.push("qa");
        const r = await runQaStage(dep, ticketId);
        if (!r.ok) {
          run.state = (await escalate(dep, r.ticket, r.reason ?? "QA stage failed")).state;
          run.stopped = r.reason;
          return true;
        }
        if (r.ticket.state === "changes_requested") {
          carry = [{ title: "QA rejected the change", body: `${r.reason ?? ""}\n${r.output ?? ""}`.trim() }];
        }
        return false;
      }
      case "security_review": {
        // ORG-100: a block returns to the author with the findings; no verdict twice → escalate.
        run.stages.push("security");
        const r = await runSecurityStage(dep, ticketId);
        if (!r.ok) {
          undecided++;
          if (undecided > 1) {
            run.state = (await escalate(dep, r.ticket, r.reason ?? "security review did not decide")).state;
            run.stopped = r.reason;
            return true;
          }
          return false;
        }
        if (r.verdict === "block") {
          carry = [{ title: "Security blocked the change", body: r.output ?? r.reason ?? "" }];
        }
        return false;
      }
      case "queued": {
        run.stages.push("land");
        if (ticket.linked?.length) {
          // ORG-141: linked tickets land together, or not at all.
          const g = await landLinked(root, ticketId);
          if (g.kind === "waiting") {
            run.stopped = g.on.length ? `waiting for linked ${g.on.join(", ")} to be ready to land` : "the linked group is landing from another lane";
            return true;
          }
          if (g.kind === "landed") {
            // The partners' lanes stopped while waiting; take their landed tickets through acceptance here.
            for (const id of g.members.filter((m) => m !== ticketId)) {
              if ((await root.store.get("ticket", id))?.state === "landed") {
                run.stages.push(`accept ${id}`);
                await driveTicket(root, id, { ...options, maxStagesPerTicket: Math.min(options.maxStagesPerTicket ?? 24, 6) });
              }
            }
          }
          if (g.kind === "bounced") {
            carry = [{ title: "The linked landing did not go through", body: `${g.culprit}: ${g.reason}${g.reverted.length ? `\nReverted: ${g.reverted.join(", ")} (${g.incidentId})` : ""}` }];
            const back = await dep.store.get("ticket", ticketId);
            if (back?.state === "in_progress" && (await bounced(back, g.reason))) {
              return true;
            }
          }
          if (g.kind !== "not_linked") {
            return false;
          }
        }
        const r = await runLandStage(dep, ticketId);
        if (r.outcome === "not_started") {
          run.stopped = r.reason;
          return true;
        }
        if (r.outcome === "bounced") {
          carry = [{ title: "Release bounced the change", body: `${r.reason ?? ""}\n${r.output ?? ""}`.trim() }];
          return bounced(r.ticket, r.reason ?? "bounced");
        }
        return false;
      }
      case "landed": {
        run.stages.push("accept");
        const r = await runAcceptance(dep, ticketId);
        run.state = r.ticket.state;
        // ORG-081: the Librarian files what was learned, once; it never stops the lane.
        if (!librarianRan) {
          librarianRan = true;
          const filed = await runLibrarian(dep, { ticketId, trigger: "landed" }).catch(() => undefined);
          if (filed?.stored.length) {
            run.stages.push("librarian");
          }
          // ORG-114: docs follow code; the Writer's ticket is filed by rule, never blocks the lane.
          const docs = await fileDocsFollowUp(dep, ticketId).catch(() => undefined);
          if (docs?.ticket && !docs.skipped) {
            run.stages.push("docs");
          }
        }
        if (!r.accepted) {
          run.stopped = r.reason;
          return true;
        }
        return false;
      }
      default:
        run.stopped = `no stage for ${ticket.state}`;
        return true;
    }
  }
}

