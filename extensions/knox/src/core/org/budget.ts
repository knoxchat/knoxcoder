/**
 * Epic budgets (ORG-102 budget exhaustion): no silent overspend.
 *
 * Before each stage, a lane checks its epic's token budget against the
 * ledger. At 100% the ticket is parked (`blocked` on a DecisionRequest) and
 * the CEO is asked once per epic: approve raises the budget by half the
 * original (`budget.extend` effect), which unparks every ticket that
 * decision blocked; decline leaves them parked. A hostile ticket or memo
 * cannot spend past this: the check is code over the ledger, run between
 * stages, and per-session step caps bound what one stage can spend.
 */

import { seatsWithRole, type Department } from "./department";
import { ORG_SCHEMA_VERSIONS, type DecisionRequest, type Ticket } from "./types";
import { transitionTicket } from "./workflow";

export interface EpicSpend {
  tokens: number;
  budget?: number;
}

/** Tokens the ledger shows for an epic (its rows, and its tickets' rows). */
export async function epicSpend(dep: Pick<Department, "store">, epicId: string): Promise<EpicSpend> {
  const epic = await dep.store.get("epic", epicId).catch(() => undefined);
  const ids = new Set((await dep.store.list("ticket")).rows.filter((t) => t.epicId === epicId).map((t) => t.id));
  const tokens = (await dep.store.list("ledger")).rows
    .filter((l) => l.epicId === epicId || (l.ticketId !== undefined && ids.has(l.ticketId)))
    .reduce((s, l) => s + l.tokensIn + l.tokensOut, 0);
  return { tokens, budget: epic?.budget?.tokens };
}

export interface BudgetCheck {
  parked: boolean;
  decisionId?: string;
  reason?: string;
}

const isBudgetDecision = (d: DecisionRequest, epicId: string) => d.effect?.kind === "budget.extend" && d.effect.ref === epicId;

/** Park `ticket` when its epic is at or over budget. Never throws for a guard refusal. */
export async function enforceEpicBudget(dep: Department, ticket: Ticket): Promise<BudgetCheck> {
  if (!ticket.epicId) {
    return { parked: false };
  }
  const spend = await epicSpend(dep, ticket.epicId);
  if (!spend.budget || spend.tokens < spend.budget) {
    return { parked: false };
  }
  const reason = `${ticket.epicId} spent ${spend.tokens} of its ${spend.budget}-token budget`;
  const em = seatsWithRole(dep.chart, "engineering-manager")[0] ?? seatsWithRole(dep.chart, "head-of-engineering")[0];
  if (!em) {
    return { parked: true, reason };
  }
  const open = (await dep.store.list("decision", { states: ["open"] })).rows.find((d) => isBudgetDecision(d, ticket.epicId!));
  let decision: DecisionRequest;
  if (open) {
    decision = open.blocking.includes(ticket.id)
      ? open
      : await dep.store.put("decision", { ...open, blocking: [...open.blocking, ticket.id].slice(0, 50) }, { actor: em.seat.id, reason: `budget parks ${ticket.id}` });
  } else {
    const extra = Math.max(1, Math.ceil(spend.budget * 0.5));
    decision = await dep.store.put(
      "decision",
      {
        schemaVersion: ORG_SCHEMA_VERSIONS.decision as 1,
        id: await dep.store.nextId("decision"),
        from: em.seat.id,
        question: `Budget: ${reason}. Raise it by ${extra} tokens and continue?`,
        options: [
          { id: "approve", label: `Raise by ${extra} tokens`, consequence: "Parked tickets go back to ready." },
          { id: "decline", label: "Keep the budget", consequence: "Tickets stay parked; cancel or re-scope them from the board." },
        ],
        blocking: [ticket.id],
        effect: { kind: "budget.extend", ref: ticket.epicId, data: { tokens: String(extra) } },
        state: "open",
        createdAt: dep.now(),
      } satisfies DecisionRequest,
      { actor: em.seat.id, reason },
    );
  }
  if (ticket.state !== "blocked") {
    await transitionTicket(dep.store, dep.env, {
      ticketId: ticket.id,
      to: "blocked",
      blockedBy: [decision.id],
      actor: { seat: em.seat.id, role: em.charter.role },
      reason,
      now: dep.now(),
    }).catch(() => undefined);
  }
  return { parked: true, decisionId: decision.id, reason };
}
