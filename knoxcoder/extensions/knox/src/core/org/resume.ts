/**
 * Which open epics a CEO action lets the Department pick up again
 * (`continueEpic`, ORG-140 groundwork). Pure over the store; the host
 * starts the run.
 *
 *  - `approveRfc` that completes the approval (`rfcApproved`) → the RFC's epic;
 *  - `resume` → the epics it reopened;
 *  - `answerDecision` → the epics of the tickets that decision was blocking;
 *  - `transition` (ORG-160) → the moved ticket's epic;
 *  - `submitReview` (ORG-145) → the epic of the reviewed ticket.
 *
 * Only `open` epics with a ticket that can move are returned.
 */

import type { BoardContext } from "./board";
import type { OrgActionResult, OrgCeoAction } from "../protocol/org";
import { rfcApproved } from "./workflow";

const WAITING: ReadonlySet<string> = new Set(["done", "cancelled", "intake", "triaged", "blocked", "escalated", "accepted"]);

export async function epicsToContinue(ctx: Pick<BoardContext, "store" | "env">, action: OrgCeoAction, result: OrgActionResult): Promise<string[]> {
  if (!result.ok || !result.changed.length) {
    return [];
  }
  const candidates = new Set<string>();
  switch (action.action) {
    case "approveRfc": {
      const rfc = await ctx.store.get("rfc", action.id);
      if (rfc?.epicId && rfcApproved(rfc, rfc.risk, ctx.env.roleOf)) {
        candidates.add(rfc.epicId);
      }
      break;
    }
    case "resume":
      for (const id of result.changed) {
        if (id.startsWith("EP-")) {
          candidates.add(id);
        }
      }
      break;
    case "answerDecision": {
      const d = await ctx.store.get("decision", action.id);
      for (const id of d?.blocking ?? []) {
        const t = await ctx.store.get("ticket", id).catch(() => undefined);
        if (t?.epicId) {
          candidates.add(t.epicId);
        }
      }
      break;
    }
    case "transition": {
      // ORG-160: the CEO put an escalated or parked ticket back to work.
      const t = await ctx.store.get("ticket", action.ticketId).catch(() => undefined);
      if (t?.epicId) {
        candidates.add(t.epicId);
      }
      break;
    }
    case "submitReview": {
      // ORG-145: a person's review lets the lane pick the ticket up.
      const cr = await ctx.store.get("changeRequest", action.changeRequestId).catch(() => undefined);
      const t = cr ? await ctx.store.get("ticket", cr.ticketId).catch(() => undefined) : undefined;
      if (t?.epicId) {
        candidates.add(t.epicId);
      }
      break;
    }
    default:
      return [];
  }
  if (!candidates.size) {
    return [];
  }
  return movableEpics(ctx, [...candidates]);
}

/** Of these epics (default: all), the open ones with a ticket that can move now. */
export async function movableEpics(ctx: Pick<BoardContext, "store">, ids?: readonly string[]): Promise<string[]> {
  const tickets = (await ctx.store.list("ticket")).rows;
  const wanted = ids ?? (await ctx.store.list("epic", { states: ["open"] })).rows.map((e) => e.id);
  const out: string[] = [];
  for (const id of [...new Set(wanted)].sort((a, b) => a.localeCompare(b, undefined, { numeric: true }))) {
    const epic = await ctx.store.get("epic", id);
    if (epic?.state === "open" && tickets.some((t) => t.epicId === id && !WAITING.has(t.state))) {
      out.push(id);
    }
  }
  return out;
}

/** Ready tickets that belong to no epic (the Writer's docs tickets, fix tickets): nobody's run picks them up. */
export async function backlogTickets(ctx: Pick<BoardContext, "store">): Promise<string[]> {
  return (await ctx.store.list("ticket", { states: ["ready"] })).rows
    .filter((t) => !t.epicId)
    .sort((a, b) => a.createdAt - b.createdAt)
    .map((t) => t.id);
}
