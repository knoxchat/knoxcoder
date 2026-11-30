/**
 * Code-written Handoffs (ORG-060, ORG-066).
 *
 * When a seat session stops for a reason the seat did not choose (the run
 * was killed, the budget ran out, max steps, a doom loop, compaction
 * pressure), the department writes the Handoff itself from what is on
 * record: ticket state, the change request head, the last oracle, the
 * stages run, and the seat's last progress line. Nothing in it is invented
 * by a model, so the next session can trust it as the starting point
 * instead of a transcript.
 */

import type { Department } from "./department";
import { seatsWithRole } from "./department";
import { ORG_SCHEMA_VERSIONS, type Handoff, type Ticket, type TicketState } from "./types";
import { currentChangeRequest } from "./workflow";

export interface CodeHandoffInput {
  ticketId: string;
  reason: Handoff["reason"];
  /** Seat whose session stopped. Default: the assignee, then the EM. */
  from?: string;
  to?: string;
  /** Stages this run drove, oldest first. */
  stages?: readonly string[];
  /** The seat's last progress line (tools called, or the error). */
  lastProgress?: string;
  /** Extra facts (bounce reasons, red verify) as gotchas. */
  gotchas?: readonly string[];
}

const NEXT_STEP: Partial<Record<TicketState, string>> = {
  ready: "Start implementing in the ticket worktree.",
  in_progress: "Continue in the ticket worktree: re-run the verify command, then open the change request for review.",
  changes_requested: "Address the open review findings, re-verify, and send the change back to review.",
  in_review: "Review the current change request head.",
  approved: "Run QA on the approved head.",
  qa: "Finish the QA test report on the current head.",
  security_review: "Finish the security review of the current head.",
  queued: "Land through the merge queue.",
  landing: "Check the user's tree against the land checkpoint before retrying the land.",
  landed: "Run PM acceptance against the criteria.",
};

function describe(ticket: Ticket, crLine: string | undefined, input: CodeHandoffInput): string {
  const open = ticket.acceptance.filter((a) => !a.met).map((a) => `${a.id} ${a.text}`);
  return [
    `${ticket.id} "${ticket.title}" is ${ticket.state} (stopped: ${input.reason}).`,
    crLine,
    input.stages?.length ? `Stages this run: ${input.stages.join(" → ")}.` : undefined,
    input.lastProgress ? `Last activity: ${input.lastProgress}` : undefined,
    open.length ? `Open criteria:\n${open.map((o) => `- ${o}`).join("\n")}` : "Every criterion is ticked.",
  ]
    .filter(Boolean)
    .join("\n");
}

/** Write a Handoff from the record. Returns undefined when the ticket is gone. */
export async function writeCodeHandoff(
  dep: Pick<Department, "store" | "chart" | "now">,
  input: CodeHandoffInput,
): Promise<Handoff | undefined> {
  const ticket = await dep.store.get("ticket", input.ticketId);
  if (!ticket) {
    return undefined;
  }
  const from =
    input.from ??
    ticket.assignee ??
    seatsWithRole(dep.chart, "engineering-manager")[0]?.seat.id ??
    seatsWithRole(dep.chart, "head-of-engineering")[0]?.seat.id;
  if (!from) {
    return undefined;
  }
  const cr = await currentChangeRequest(dep.store, ticket.id);
  const lastOracle = cr?.oracles.at(-1);
  const crLine = cr
    ? `Change request ${cr.id} (${cr.state}) head ${cr.headDiffHash.slice(0, 12)}${cr.round ? ` (round ${cr.round})` : ""} touches ${Object.keys(cr.diffstat).join(", ") || "no files"}; last oracle ${lastOracle ? (lastOracle.passed ? "green" : "red") : "none"}${lastOracle?.command ? ` (${lastOracle.command})` : ""}.`
    : "No change request yet.";
  const handoff: Handoff = {
    schemaVersion: ORG_SCHEMA_VERSIONS.handoff as 1,
    id: await dep.store.nextId("handoff"),
    ticketId: ticket.id,
    from,
    to: input.to,
    reason: input.reason,
    stateOfWork: describe(ticket, crLine, input).slice(0, 8_000),
    nextStep: (NEXT_STEP[ticket.state] ?? `Pick ${ticket.id} up from ${ticket.state}.`).slice(0, 2_000),
    gotchas: (input.gotchas ?? []).map((g) => g.slice(0, 1_000)).slice(0, 20),
    ...(cr?.round ? { round: cr.round } : {}),
    createdAt: dep.now(),
  };
  return dep.store.put("handoff", handoff, { actor: from, reason: `handoff (${input.reason})` });
}

/** Why a finished session should hand off (ORG-066), or undefined when it ended normally. */
export function sessionHandoffReason(
  result: { stoppedReason: string; usage: { tokensIn: number; tokensOut: number }; compactions?: number; ok: boolean },
  budgetTokens: number | undefined,
): Handoff["reason"] | undefined {
  if (result.stoppedReason === "doom_loop") {
    return "doom_loop";
  }
  if (result.stoppedReason === "max_steps") {
    return "max_steps";
  }
  // At 80% of the allowance the seat hands off instead of overspending.
  if (budgetTokens && result.usage.tokensIn + result.usage.tokensOut >= 0.8 * budgetTokens) {
    return "budget";
  }
  const compactions = result.compactions ?? 0;
  if (compactions >= 2 || (compactions >= 1 && !result.ok)) {
    return "compaction";
  }
  return undefined;
}

/**
 * The Handoff a seat's next session on a ticket starts from: the newest one
 * from or to this seat, written no earlier than the seat's last session on
 * the ticket (so it is that session's, not an old one).
 */
export async function carriedHandoff(
  store: Department["store"],
  ticketId: string,
  seatId: string,
): Promise<Handoff | undefined> {
  const handoffs = (await store.list("handoff")).rows
    .filter((h) => h.ticketId === ticketId && (h.from === seatId || h.to === seatId))
    .sort((a, b) => b.createdAt - a.createdAt || b.id.localeCompare(a.id, undefined, { numeric: true }));
  const newest = handoffs[0];
  if (!newest) {
    return undefined;
  }
  const lastSession = (await store.list("ledger")).rows
    .filter((l) => l.ticketId === ticketId && l.seat === seatId)
    .reduce((max, l) => Math.max(max, l.at), 0);
  return newest.createdAt >= lastSession ? newest : undefined;
}
