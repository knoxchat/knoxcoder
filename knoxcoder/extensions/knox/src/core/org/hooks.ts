/**
 * Department hook events (ORG-104), on the same protocol as `hooks/hooks.ts`:
 * one JSON object on stdin, exit 0 = fine, exit 2 = deny, anything else is
 * logged and never blocks.
 *
 *  TicketTransition  a ticket changed state          match: the new state
 *  PreLand           before the queue integrates it  match: risk (L0–L3); exit 2 bounces the change
 *  PostLand          a ticket reached `landed`       match: risk
 *  DecisionRequested a decision opened for the CEO   match: effect kind, else "decision"
 *  ReviewSubmitted   a review or security review     match: verdict
 *  ReviewRequested   a person in a seat is asked for a review, or reminded
 *                    past its SLA (ORG-145)            match: the seat id
 *
 * The four notifications come from the store's put observer, so every path
 * that writes a row (stages, rituals, org tools, the CEO's board actions)
 * fires them; they run detached and never delay or fail the write. PreLand
 * is awaited by the merge queue (`preLandHook`) before any verify or write,
 * so a team's own CI script or policy can stop a land.
 *
 * Text fields (reasons, questions) are redacted before they leave the
 * process; only ids, states, paths, and hashes are sent otherwise.
 */

import type { HookEvent, HookOutcome, HookPayload } from "../hooks/hooks";
import { redactSecrets } from "../util/redactSecrets";
import type { OrgPutEvent, OrgStore } from "./store/orgStore";
import type { ChangeRequest, DecisionRequest, Memo, Review, Ticket } from "./types";

export interface OrgHookRunner {
  has(event: HookEvent): boolean;
  run(event: HookEvent, payload: HookPayload): Promise<HookOutcome>;
}

/** Subjects of the memos that ask a person in a seat for a review (ORG-145, `humanSeats.ts`). */
export const HUMAN_REVIEW_SUBJECT = /^Review (requested|overdue): /;

const clip = (text: string | undefined, max = 1_000) => (text ? redactSecrets(text).slice(0, max) : undefined);

/** The notification hooks a store put should fire (pure). */
export function orgHookEventsFor(e: OrgPutEvent): { event: HookEvent; payload: HookPayload }[] {
  const out: { event: HookEvent; payload: HookPayload }[] = [];
  if (e.kind === "ticket") {
    const t = e.row as Ticket;
    const from = (e.before as Ticket | undefined)?.state;
    if (from === t.state) {
      return out;
    }
    const org = { ticketId: t.id, epicId: t.epicId, from, to: t.state, risk: t.risk, actor: e.actor, reason: clip(e.reason), scope: t.scope };
    out.push({ event: "TicketTransition", payload: { match: t.state, org } });
    if (t.state === "landed") {
      out.push({ event: "PostLand", payload: { match: t.risk, org: { ticketId: t.id, epicId: t.epicId, risk: t.risk, actor: e.actor } } });
    }
  } else if (e.kind === "decision" && !e.before) {
    const d = e.row as DecisionRequest;
    out.push({
      event: "DecisionRequested",
      payload: {
        match: d.effect?.kind ?? "decision",
        org: { decisionId: d.id, from: d.from, question: clip(d.question, 2_000), options: d.options.map((o) => o.id), blocking: d.blocking, effect: d.effect?.kind },
      },
    });
  } else if (e.kind === "review" && !e.before) {
    const r = e.row as Review;
    out.push({
      event: "ReviewSubmitted",
      payload: {
        match: r.verdict,
        org: { reviewId: r.id, changeRequestId: r.changeRequestId, diffHash: r.diffHash, reviewer: r.reviewer, verdict: r.verdict, findings: r.findings.length, blockers: r.findings.filter((f) => f.severity === "blocker").length },
      },
    });
  } else if (e.kind === "memo" && !e.before) {
    const m = e.row as Memo;
    const kind = HUMAN_REVIEW_SUBJECT.exec(m.subject)?.[1];
    if (kind && m.to.kind === "seat") {
      out.push({
        event: "ReviewRequested",
        payload: { match: m.to.seat, org: { seat: m.to.seat, overdue: kind === "overdue", links: m.links, subject: clip(m.subject, 200) } },
      });
    }
  }
  return out;
}

/** Fire notification hooks for every committed put. Returns the detach function. */
export function attachOrgHooks(store: OrgStore, runner: OrgHookRunner, log: (line: string) => void = () => {}): () => void {
  return store.observe((e) => {
    for (const { event, payload } of orgHookEventsFor(e)) {
      if (!runner.has(event)) {
        continue;
      }
      void runner.run(event, payload).catch((error) => log(`[org hooks] ${event} failed: ${error instanceof Error ? error.message : String(error)}`));
    }
  });
}

/** Run PreLand for one change. `denied` = a hook said no (exit 2 or `{"decision":"deny"}`). */
export async function preLandHook(
  runner: OrgHookRunner | undefined,
  ticket: Ticket,
  cr: ChangeRequest,
  files: readonly string[],
): Promise<{ denied?: string }> {
  if (!runner?.has("PreLand")) {
    return {};
  }
  const outcome = await runner.run("PreLand", {
    match: ticket.risk,
    org: {
      ticketId: ticket.id,
      epicId: ticket.epicId,
      risk: ticket.risk,
      type: ticket.type,
      changeRequestId: cr.id,
      author: cr.author,
      headDiffHash: cr.headDiffHash,
      patchPath: cr.patchPath,
      files: [...files].sort(),
    },
  });
  return outcome.denied ? { denied: `${outcome.denied.reason} (${outcome.denied.command})` } : {};
}
