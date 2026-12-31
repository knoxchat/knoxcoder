/**
 * Design review ritual: a ticket in `needs_design` gets an RFC, an
 * Architect's verdict, and (at L3) the CEO's approval before any code.
 *
 *  1. Author: the Tech Lead who owns the ticket's scope, else any Tech Lead,
 *     else an Architect. The seat writes an `rfc`; code files it
 *     (`in_review`) and moves the ticket `needs_design → design_review`.
 *  2. Reviewer: an Architect who is not the author (contract I-4) answers a
 *     `review`. Code decides: `approve` without a blocker adds the
 *     Architect's approval and marks the RFC `approved` (an ADR number is
 *     assigned); `request_changes` rejects it, moves the ticket back to
 *     `needs_design`, and the findings go to the author's next round
 *     (bounded). `comment` or a failed session decides nothing.
 *  3. `design_review → ready` only when `rfcApproved` holds: the Architect,
 *     plus the CEO at L3 (board `approveRfc`). Until then the ticket stays
 *     parked and the RFC sits in the CEO inbox.
 *
 * Re-entrant: a ticket already in `design_review` resumes at step 2 or 3,
 * so the host can re-run this after the CEO approves (ORG-140 resume).
 */

import { pickSeat, staffedSeat, type Department } from "../department";
import type { StaffedSeat } from "../orgChart";
import type { ReviewOutput } from "../outputs";
import { ORG_SCHEMA_VERSIONS, type Rfc, type Ticket, type TicketState } from "../types";
import { rfcApproved, transitionTicket } from "../workflow";
import { actorFor, mustTicket } from "../stages/common";

export interface DesignReviewResult {
  ticketId: string;
  state: TicketState;
  rfc?: Rfc;
  /** The Architect approved; the ticket waits on the CEO (L3). */
  awaitingCeo: boolean;
  /** Why the ticket did not reach `ready`. */
  reason?: string;
  /** RFC rounds written in this call. */
  rounds: number;
}

/** RFC drafts per call before the ticket waits for a person. */
export const MAX_DESIGN_ROUNDS = 2;

export function rfcBody(rfc: Rfc): string {
  return [
    `# ${rfc.id} ${rfc.title} (${rfc.risk})`,
    "",
    "## Problem",
    rfc.problem,
    "",
    "## Options",
    ...rfc.options.map((o, i) => `${i + 1}. ${o.title}: ${o.summary}`),
    "",
    ...(rfc.decision ? ["## Recommendation", rfc.decision, ""] : []),
    ...(rfc.interfaces?.length ? ["## Interfaces", ...rfc.interfaces.map((i) => `- ${i}`)] : []),
  ].join("\n");
}

async function chooseAuthor(dep: Department, ticket: Ticket): Promise<StaffedSeat | undefined> {
  const owners = (dep.env.ownersOf?.(ticket.scope) ?? []).filter((s) => dep.env.roleOf(s) === "tech-lead");
  if (owners.length) {
    return staffedSeat(dep.chart, owners[0]);
  }
  return (await pickSeat(dep, "tech-lead")) ?? (await pickSeat(dep, "architect"));
}

async function ticketRfcs(dep: Department, ticketId: string): Promise<Rfc[]> {
  return (await dep.store.list("rfc")).rows
    .filter((r) => r.ticketId === ticketId)
    .sort((a, b) => a.createdAt - b.createdAt || a.id.localeCompare(b.id, undefined, { numeric: true }));
}

async function nextAdrNumber(dep: Department): Promise<number> {
  const rows = (await dep.store.list("rfc")).rows;
  return rows.reduce((m, r) => Math.max(m, r.adrNumber ?? 0), 0) + 1;
}

export async function runDesignReview(dep: Department, ticketId: string): Promise<DesignReviewResult> {
  let ticket = await mustTicket(dep, ticketId, ["needs_design", "design_review"]);
  let rounds = 0;
  let findings: { title: string; body: string } | undefined;
  const result = (extra: Partial<DesignReviewResult> = {}): DesignReviewResult => ({
    ticketId,
    state: ticket.state,
    awaitingCeo: false,
    rounds,
    ...extra,
  });

  for (;;) {
    const rfcs = await ticketRfcs(dep, ticketId);
    let rfc = [...rfcs].reverse().find((r) => r.state === "in_review" || r.state === "approved");

    // Step 3: approved → ready, or wait on the CEO.
    if (rfc?.state === "approved") {
      if (ticket.state === "needs_design") {
        ticket = await transitionTicket(dep.store, dep.env, { ticketId, to: "design_review", actor: actorFor(dep, rfc.author), now: dep.now() });
      }
      if (!rfcApproved(rfc, ticket.risk, dep.env.roleOf)) {
        return result({ rfc, awaitingCeo: true, reason: `${rfc.id} waits on the CEO's approval` });
      }
      const approver = rfc.approvals.map((a) => a.seat).find((s) => dep.env.roleOf(s) === "architect" || dep.env.roleOf(s) === "head-of-engineering");
      if (!approver) {
        return result({ rfc, reason: `${rfc.id} has no Architect approval on record` });
      }
      ticket = await transitionTicket(dep.store, dep.env, { ticketId, to: "ready", actor: actorFor(dep, approver), reason: `${rfc.id} approved`, now: dep.now() });
      return result({ rfc });
    }

    // Step 1: no RFC under review → the author drafts one.
    if (!rfc) {
      if (rounds >= MAX_DESIGN_ROUNDS) {
        return result({ rfc: rfcs.at(-1), reason: `${MAX_DESIGN_ROUNDS} RFC drafts without approval; waiting for the CEO` });
      }
      if (ticket.state === "design_review") {
        // An earlier rejection left the ticket in review with nothing to review.
        const architect = await pickSeat(dep, "architect");
        if (!architect) {
          return result({ reason: "no Architect seat" });
        }
        ticket = await transitionTicket(dep.store, dep.env, { ticketId, to: "needs_design", actor: actorFor(dep, architect.seat.id), now: dep.now() });
      }
      const author = await chooseAuthor(dep, ticket);
      if (!author) {
        return result({ reason: "no Tech Lead or Architect seat to write the RFC" });
      }
      rounds++;
      const session = await dep.runSeat({
        seatId: author.seat.id,
        output: "rfc",
        ticket,
        epicId: ticket.epicId,
        sections: [
          { title: "Why this ticket needs a design", body: `Risk ${ticket.risk}. Scope: ${ticket.scope.join(", ") || "(none)"}` },
          ...(rfcs.length ? [{ title: "Earlier drafts", body: rfcs.map((r) => `${r.id} [${r.state}] ${r.title}`).join("\n") }] : []),
          ...(findings ? [findings] : []),
        ],
        task: `Write the RFC for ${ticket.id}: the problem, two or three options with trade-offs, your recommendation, and the interfaces it adds or changes.`,
      });
      if (!session.ok) {
        return result({ reason: `RFC session failed: ${session.error}` });
      }
      const now = dep.now();
      const out = session.output;
      rfc = await dep.store.put(
        "rfc",
        {
          schemaVersion: ORG_SCHEMA_VERSIONS.rfc as 1,
          id: await dep.store.nextId("rfc"),
          epicId: ticket.epicId,
          ticketId,
          title: out.title,
          author: author.seat.id,
          risk: ticket.risk,
          problem: out.problem,
          options: out.options,
          decision: out.recommendation,
          interfaces: out.interfaces.length ? out.interfaces : undefined,
          state: "in_review",
          approvals: [],
          createdAt: now,
          updatedAt: now,
        },
        { actor: author.seat.id, reason: `RFC for ${ticketId}` },
      );
      ticket = await transitionTicket(dep.store, dep.env, { ticketId, to: "design_review", actor: actorFor(dep, author.seat.id), now: dep.now() });
    }

    // Step 2: an Architect who did not write it reviews.
    const reviewer = await pickSeat(dep, "architect", { exclude: [rfc.author] });
    if (!reviewer) {
      return result({ rfc, reason: `no Architect other than ${rfc.author} can review ${rfc.id}` });
    }
    if (ticket.state === "needs_design") {
      ticket = await transitionTicket(dep.store, dep.env, { ticketId, to: "design_review", actor: actorFor(dep, rfc.author), now: dep.now() });
    }
    const review = await dep.runSeat({
      seatId: reviewer.seat.id,
      output: "review",
      ticket,
      epicId: ticket.epicId,
      sections: [{ title: `RFC ${rfc.id} by ${rfc.author}`, body: rfcBody(rfc) }],
      task: `Review ${rfc.id}. Approve it, or request changes with one finding per problem (module boundaries, public contracts, a smaller design that fits).`,
    });
    if (!review.ok) {
      return result({ rfc, reason: `design review session failed: ${review.error}` });
    }
    const verdict = review.output.verdict;
    const blockers = review.output.findings.filter((f) => f.severity === "blocker");
    const now = dep.now();
    if (verdict === "approve" && !blockers.length) {
      await dep.store.put(
        "rfc",
        {
          ...rfc,
          state: "approved",
          decision: rfc.decision ?? rfc.options[0].title,
          approvals: [...rfc.approvals.filter((a) => a.seat !== reviewer.seat.id), { seat: reviewer.seat.id, at: now }],
          adrNumber: rfc.adrNumber ?? (await nextAdrNumber(dep)),
          updatedAt: Math.max(now, rfc.updatedAt),
        },
        { actor: reviewer.seat.id, reason: review.output.summary.slice(0, 500) || "approved" },
      );
      continue; // step 3
    }
    if (verdict === "comment") {
      return result({ rfc, reason: `${reviewer.seat.id} commented on ${rfc.id} without a verdict` });
    }
    // request_changes, or an approval with a blocker: rejected, back to the author.
    await dep.store.put("rfc", { ...rfc, state: "rejected", updatedAt: Math.max(now, rfc.updatedAt) }, { actor: reviewer.seat.id, reason: "changes requested" });
    ticket = await transitionTicket(dep.store, dep.env, { ticketId, to: "needs_design", actor: actorFor(dep, reviewer.seat.id), reason: `${rfc.id} rejected`, now: dep.now() });
    findings = designFindingsSection(rfc, reviewer.seat.id, review.output);
  }
}

function designFindingsSection(rfc: Rfc, reviewer: string, review: Pick<ReviewOutput, "summary" | "findings">): { title: string; body: string } {
  return {
    title: `${reviewer} rejected ${rfc.id}`,
    body: [review.summary, ...review.findings.map((f) => `- [${f.severity}] ${f.file}${f.line ? `:${f.line}` : ""} ${f.message}`)].filter(Boolean).join("\n"),
  };
}

/** Design review for every `needs_design` / `design_review` ticket in `ids`, in order. Never throws. */
export async function runDesignReviews(dep: Department, ids: readonly string[]): Promise<DesignReviewResult[]> {
  const out: DesignReviewResult[] = [];
  for (const id of ids) {
    const t = await dep.store.get("ticket", id);
    if (!t || (t.state !== "needs_design" && t.state !== "design_review")) {
      continue;
    }
    try {
      out.push(await runDesignReview(dep, id));
    } catch (error) {
      const reason = error instanceof Error ? error.message : String(error);
      dep.log(`design review of ${id} failed: ${reason}`);
      out.push({ ticketId: id, state: (await dep.store.get("ticket", id))?.state ?? t.state, awaitingCeo: false, reason, rounds: 0 });
    }
  }
  return out;
}
