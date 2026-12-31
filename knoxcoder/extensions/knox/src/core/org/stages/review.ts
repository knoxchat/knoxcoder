/**
 * Review stage (ORG-027): a different seat reviews the change, read-only,
 * and its verdict binds to the diff hash it read.
 *
 * Reviewer choice is code: L0 → a scout; owned paths → the owning
 * tech lead; unowned paths → a second engineer. The author and the assignee
 * are never candidates. The seat runs its read-only charter on the ticket
 * worktree (writes are denied by policy before they reach the gate).
 *
 * The review row records the head hash at the *start* of the session. If
 * the head moved while the reviewer read, the review is discarded, not
 * stored against the new head. `request_changes` sends the ticket back to
 * the author with the findings as the next session's context.
 */

import { pickSeat, staffedSeat, type Department } from "../department";
import type { StaffedSeat } from "../orgChart";
import { ORG_SCHEMA_VERSIONS, type ChangeRequest, type Review, type Ticket } from "../types";
import { currentChangeRequest, transitionTicket } from "../workflow";
import { isHumanSeat, requestHumanReview } from "../humanSeats";
import { actorFor, linkedAdrs, mustTicket, readPatch, setChangeRequestState, type StageOutcome } from "./common";

export interface ReviewStageResult extends StageOutcome {
  reviewer?: string;
  verdict?: Review["verdict"];
  reviewId?: string;
  /** ORG-145: the reviewer is a person; the ticket waits in review for them. */
  waitingFor?: string;
}

const DIFF_SECTION_CHARS = 20_000;

/** The reviewer seat for a change, by the reviewer rule. Undefined = nobody eligible. */
export async function chooseReviewer(
  dep: Pick<Department, "env" | "chart" | "store">,
  ticket: Ticket,
  cr: ChangeRequest,
): Promise<StaffedSeat | undefined> {
  const exclude = [cr.author, ...(ticket.assignee ? [ticket.assignee] : [])];
  if (ticket.risk === "L0") {
    const scout = await pickSeat(dep, "scout", { exclude });
    if (scout) {
      return scout;
    }
  }
  const owners = (dep.env.ownersOf?.(Object.keys(cr.diffstat)) ?? []).filter((s) => !exclude.includes(s));
  if (owners.length) {
    return staffedSeat(dep.chart, owners[0]);
  }
  if ((dep.env.ownersOf?.(Object.keys(cr.diffstat)) ?? []).length) {
    return undefined; // owned, but the only owner wrote it: escalate rather than downgrade
  }
  return pickSeat(dep, "engineer", { exclude });
}

function ownershipNotes(dep: Department, cr: ChangeRequest): string {
  return Object.keys(cr.diffstat)
    .map((p) => {
      const o = dep.ownership.ownerOf(p);
      return `${p}: ${o.seat ? `${o.seat} (${o.source}${o.matched ? `, ${o.matched}` : ""})` : "unowned"}`;
    })
    .join("\n");
}

/** ORG-193: what changed since the last head anyone reviewed on this change request. */
async function sinceLastReview(dep: Department, ticketId: string, cr: ChangeRequest): Promise<{ title: string; body: string }[]> {
  if (!dep.rounds || !cr.round) {
    return [];
  }
  const reviewed = new Set((await dep.store.list("review")).rows.filter((r) => r.changeRequestId === cr.id).map((r) => r.diffHash));
  const before = dep.rounds.list(ticketId).filter((r) => r.n < cr.round! && reviewed.has(r.diffHash)).at(-1);
  const diff = before ? await dep.rounds.diff(ticketId, before.n, cr.round).catch(() => undefined) : undefined;
  return before && diff !== undefined
    ? [{ title: `Since the last review (round ${before.n} to ${cr.round})`, body: diff === "" ? "(no difference)" : diff.length > DIFF_SECTION_CHARS ? `${diff.slice(0, DIFF_SECTION_CHARS)}\n… [cut]` : diff }]
    : [];
}

export async function runReviewStage(dep: Department, ticketId: string): Promise<ReviewStageResult> {
  const ticket = await mustTicket(dep, ticketId, ["in_review"]);
  const cr = await currentChangeRequest(dep.store, ticketId);
  if (!cr) {
    return { ok: false, ticket, reason: "no change request to review" };
  }
  const reviewer = await chooseReviewer(dep, ticket, cr);
  if (!reviewer) {
    return { ok: false, ticket, reason: "no eligible reviewer (owner is the author); escalate" };
  }
  if (isHumanSeat(reviewer)) {
    // ORG-145: no model reviews for a person; ask them once per head and wait.
    await requestHumanReview(dep, { ticket, changeRequest: cr, seat: reviewer });
    return { ok: true, ticket, reviewer: reviewer.seat.id, waitingFor: reviewer.seat.id };
  }
  const head = cr.headDiffHash;
  const patch = readPatch(cr);
  if (patch === undefined) {
    return { ok: false, ticket, reason: `${cr.id} patch is missing or does not match its hash` };
  }
  const worktree = await dep.worktrees.open(ticket);
  const session = await dep.runSeat({
    seatId: reviewer.seat.id,
    output: "review",
    ticket,
    worktree,
    adrs: await linkedAdrs(dep, ticket),
    sections: [
      {
        title: `Change request ${cr.id} by ${cr.author} (diff ${head.slice(0, 12)})`,
        body: patch.length > DIFF_SECTION_CHARS ? `${patch.slice(0, DIFF_SECTION_CHARS)}\n… [diff cut; read the files]` : patch,
      },
      ...(await sinceLastReview(dep, ticket.id, cr)),
      { title: "Ownership", body: ownershipNotes(dep, cr) },
      {
        title: "Oracle on the worktree",
        body: cr.oracles.map((o) => `${o.kind} ${o.passed ? "pass" : "fail"}${o.command ? `: ${o.command}` : ""}`).join("\n") || "(none)",
      },
    ],
    task: `Review ${cr.id} for ${ticket.id}. The worktree holds the change; read the files you need. Approve only if no blocker or major finding remains.`,
  });
  if (!session.ok) {
    return { ok: false, ticket, reviewer: reviewer.seat.id, reason: `review session failed: ${session.error}` };
  }
  const now = (await currentChangeRequest(dep.store, ticketId)) ?? cr;
  if (now.headDiffHash !== head) {
    return { ok: false, ticket, reviewer: reviewer.seat.id, reason: "the diff changed during review; review discarded" };
  }
  const out = session.output;
  const review: Review = {
    schemaVersion: ORG_SCHEMA_VERSIONS.review as 1,
    id: await dep.store.nextId("review"),
    changeRequestId: cr.id,
    diffHash: head,
    reviewer: reviewer.seat.id,
    verdict: out.verdict,
    findings: out.findings,
    createdAt: dep.now(),
  };
  const saved = await dep.store.put("review", review, { actor: reviewer.seat.id, reason: `review ${out.verdict}` });
  const actor = actorFor(dep, reviewer.seat.id);
  if (out.verdict === "approve") {
    await setChangeRequestState(dep, cr, "approved", reviewer.seat.id);
    const next = await transitionTicket(dep.store, dep.env, { ticketId, to: "approved", actor, now: dep.now() });
    return { ok: true, ticket: next, reviewer: reviewer.seat.id, verdict: "approve", reviewId: saved.id };
  }
  if (out.verdict === "request_changes") {
    await setChangeRequestState(dep, cr, "changes_requested", reviewer.seat.id);
    const next = await transitionTicket(dep.store, dep.env, { ticketId, to: "changes_requested", actor, now: dep.now() });
    return { ok: true, ticket: next, reviewer: reviewer.seat.id, verdict: "request_changes", reviewId: saved.id };
  }
  return {
    ok: false,
    ticket,
    reviewer: reviewer.seat.id,
    verdict: "comment",
    reviewId: saved.id,
    reason: "the reviewer commented without a verdict",
  };
}
