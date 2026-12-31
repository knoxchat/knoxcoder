/**
 * Human teammates as seats (ORG-145).
 *
 * A person can hold a seat in org.yaml (`holder: human`, e.g. the tech lead
 * owning `src/auth/**`). Staffing rules are unchanged: the review rule
 * (`chooseReviewer`) still picks the owner. When the pick is a person:
 *
 *  - the review stage runs no model; the lane stops and the ticket waits in
 *    `in_review` like it would for any busy seat. A `Review requested:` memo
 *    goes to the seat (the `ReviewRequested` hook can route it elsewhere);
 *  - the person reviews from the GUI (`submitReview`). The same rules hold
 *    as for an agent reviewer: only the seat the rule picked, never the
 *    author, bound to the change request head they read (a new head voids
 *    it), `request_changes` needs a finding, approval cannot carry a
 *    blocker, and the ticket moves through `transitionTicket` guards;
 *  - past the seat's `slaHours` (default 24) a `Review overdue:` memo
 *    reminds them, at most once per SLA period.
 *
 * Nothing here gives a person more authority than the seat's charter: the
 * seat's role is what the guards see. On this machine the GUI user acts as
 * the seat (local mode has one person); git-hosted mode (ORG-146) is where
 * an outside identity would come from.
 */

import type { OrgActionResult } from "../protocol/org";
import type { BoardContext } from "./board";
import { seatsWithRole, type Department } from "./department";
import { HUMAN_REVIEW_SUBJECT } from "./hooks";
import type { StaffedSeat } from "./orgChart";
import { chooseReviewer } from "./stages/review";
import { ORG_SCHEMA_VERSIONS, type ChangeRequest, type Memo, type Review, type Ticket } from "./types";
import { currentChangeRequest, transitionTicket } from "./workflow";

export const DEFAULT_SLA_HOURS = 24;
const HOUR_MS = 3_600_000;

type Ctx = Pick<BoardContext, "store" | "chart" | "env"> & { now?: () => number };

export function isHumanSeat(seat: StaffedSeat | undefined): boolean {
  return seat?.seat.holder === "human";
}

export function slaHoursOf(seat: StaffedSeat): number {
  return seat.slaHours ?? DEFAULT_SLA_HOURS;
}

export interface PendingHumanReview {
  ticket: Ticket;
  changeRequest: ChangeRequest;
  seat: StaffedSeat;
  /** When the ticket went into review on this head (ms). */
  since: number;
}

/** Tickets in review whose rule-picked reviewer is a person. */
export async function pendingHumanReviews(ctx: Ctx): Promise<PendingHumanReview[]> {
  if (!ctx.chart.seats.some(isHumanSeat)) {
    return [];
  }
  const out: PendingHumanReview[] = [];
  for (const ticket of (await ctx.store.list("ticket", { states: ["in_review"] })).rows) {
    const cr = await currentChangeRequest(ctx.store, ticket.id);
    if (!cr) {
      continue;
    }
    const reviewer = await chooseReviewer(ctx, ticket, cr).catch(() => undefined);
    if (isHumanSeat(reviewer)) {
      out.push({ ticket, changeRequest: cr, seat: reviewer!, since: Math.max(ticket.updatedAt, cr.updatedAt) });
    }
  }
  return out.sort((a, b) => a.since - b.since);
}

function memoFrom(chart: Ctx["chart"]): string {
  return (seatsWithRole(chart, "engineering-manager")[0] ?? seatsWithRole(chart, "head-of-engineering")[0])?.seat.id ?? "engineering-manager";
}

/** The `Review requested:` memo for a person, once per change request head. */
export async function requestHumanReview(dep: Pick<Department, "store" | "chart" | "now">, pending: Omit<PendingHumanReview, "since">): Promise<Memo | undefined> {
  const { ticket, changeRequest: cr, seat } = pending;
  const head = cr.headDiffHash.slice(0, 12);
  const subject = `Review requested: ${ticket.id} ${cr.id} (${head})`;
  const exists = (await dep.store.list("memo")).rows.some((m) => m.subject === subject && m.to.kind === "seat" && m.to.seat === seat.seat.id);
  if (exists) {
    return undefined;
  }
  const memo: Memo = {
    schemaVersion: ORG_SCHEMA_VERSIONS.memo as 1,
    id: await dep.store.nextId("memo"),
    from: memoFrom(dep.chart),
    to: { kind: "seat", seat: seat.seat.id },
    subject: subject.slice(0, 200),
    body: `${cr.author} changed ${Object.keys(cr.diffstat).length} file(s) for ${ticket.id} "${ticket.title}". You own these paths, so the review is yours. Review it in the Department inbox; the ticket waits for you (SLA ${slaHoursOf(seat)} h).`,
    links: [ticket.id, cr.id],
    createdAt: dep.now(),
  };
  return dep.store.put("memo", memo, { actor: memo.from, reason: "human review requested" });
}

/** One `Review overdue:` memo per SLA period for every person past it. Pure code; no model call. */
export async function remindHumanSeats(ctx: Ctx): Promise<Memo[]> {
  const now = ctx.now?.() ?? Date.now();
  const pending = await pendingHumanReviews(ctx);
  if (!pending.length) {
    return [];
  }
  const memos = (await ctx.store.list("memo")).rows;
  const out: Memo[] = [];
  for (const p of pending) {
    const sla = slaHoursOf(p.seat) * HOUR_MS;
    if (now - p.since < sla) {
      continue;
    }
    const prefix = `Review overdue: ${p.ticket.id} `;
    const last = memos.filter((m) => m.subject.startsWith(prefix) && m.to.kind === "seat" && m.to.seat === p.seat.seat.id).reduce((t, m) => Math.max(t, m.createdAt), 0);
    if (last && now - last < sla && last >= p.since) {
      continue;
    }
    const hours = Math.floor((now - p.since) / HOUR_MS);
    const memo: Memo = {
      schemaVersion: ORG_SCHEMA_VERSIONS.memo as 1,
      id: await ctx.store.nextId("memo"),
      from: memoFrom(ctx.chart),
      to: { kind: "seat", seat: p.seat.seat.id },
      subject: `${prefix}${p.changeRequest.id} waiting ${hours} h`.slice(0, 200),
      body: `${p.ticket.id} "${p.ticket.title}" has waited ${hours} h for your review (SLA ${slaHoursOf(p.seat)} h). Review it in the Department inbox.`,
      links: [p.ticket.id, p.changeRequest.id],
      createdAt: now,
    };
    out.push(await ctx.store.put("memo", memo, { actor: memo.from, reason: "review SLA reminder" }));
  }
  return out;
}

export interface HumanReviewInput {
  seat: string;
  changeRequestId: string;
  /** The head the person read. */
  diffHash: string;
  verdict: "approve" | "request_changes" | "comment";
  findings?: Review["findings"];
  /** Free text; a `request_changes` without findings gets it as one major finding. */
  summary?: string;
}

const fail = (error: string): OrgActionResult => ({ ok: false, error, changed: [] });

/** A person's review from the GUI, under the same rules as a seat's review stage. */
export async function submitHumanReview(ctx: Ctx, input: HumanReviewInput): Promise<OrgActionResult> {
  const seat = ctx.chart.seats.find((s) => s.seat.id === input.seat);
  if (!isHumanSeat(seat)) {
    return fail(`${input.seat} is not a seat a person holds`);
  }
  const cr = await ctx.store.get("changeRequest", input.changeRequestId).catch(() => undefined);
  if (!cr) {
    return fail(`no change request ${input.changeRequestId}`);
  }
  const ticket = await ctx.store.get("ticket", cr.ticketId);
  if (!ticket || ticket.state !== "in_review") {
    return fail(`${cr.ticketId} is not in review`);
  }
  const current = await currentChangeRequest(ctx.store, ticket.id);
  if (current?.id !== cr.id || cr.headDiffHash !== input.diffHash) {
    return fail("the change moved since you read it; reload and review the new head");
  }
  if (cr.author === input.seat) {
    return fail("the author cannot review their own change");
  }
  const picked = await chooseReviewer(ctx, ticket, cr);
  if (picked?.seat.id !== input.seat) {
    return fail(`the review rule picks ${picked?.seat.id ?? "nobody"} for ${cr.id}, not ${input.seat}`);
  }
  const summary = input.summary?.trim();
  let findings = (input.findings ?? []).slice(0, 200);
  if (input.verdict === "request_changes" && !findings.length) {
    if (!summary) {
      return fail("say what needs to change");
    }
    findings = [{ file: Object.keys(cr.diffstat)[0] ?? ticket.scope[0], severity: "major", message: summary.slice(0, 4_000) }];
  }
  const now = ctx.now?.() ?? Date.now();
  const review: Review = {
    schemaVersion: ORG_SCHEMA_VERSIONS.review as 1,
    id: await ctx.store.nextId("review"),
    changeRequestId: cr.id,
    diffHash: cr.headDiffHash,
    reviewer: input.seat,
    verdict: input.verdict,
    findings,
    createdAt: now,
  };
  const saved = await ctx.store.put("review", review, { actor: input.seat, reason: `review ${input.verdict} (person)` });
  const changed = [saved.id];
  if (input.verdict === "comment") {
    return { ok: true, changed };
  }
  const actor = { seat: input.seat, role: seat!.charter.role };
  const crState = input.verdict === "approve" ? "approved" : "changes_requested";
  await ctx.store.put("changeRequest", { ...cr, state: crState, updatedAt: Math.max(now, cr.updatedAt) }, { actor: input.seat, reason: `change request ${crState}` });
  await transitionTicket(ctx.store, ctx.env, { ticketId: ticket.id, to: crState, actor, now });
  return { ok: true, changed: [...changed, cr.id, ticket.id] };
}
