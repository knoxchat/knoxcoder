/**
 * Scope-change requests (ORG-065).
 *
 * An implementer that needs a path outside its ticket's scope cannot write
 * it: the seat policy denies every write outside scope (ORG-009). It files a
 * request instead (`builtin_org_ticket action=scope_request`, or
 * `scopeRequests` in its final result), and keeps working inside scope.
 *
 * After the session, code routes open requests to a deciding seat: the tech
 * lead that owns the requested paths, else the Engineering Manager; never
 * the requester. That seat answers approve / split / deny per request, and
 * code applies it, with rules a model cannot override:
 *
 *  - approve → the ticket's scope gains the paths, and its risk is
 *    recomputed (never lowered). An approval that would lift the ticket to
 *    L3, or touch paths another ticket in flight holds, becomes a split.
 *  - split → a new ticket for those paths (same epic, `ready` when the
 *    guards allow), and the author finishes without them.
 *  - deny, or no answer → the scope stays as it is (fail closed).
 */

import { pickSeat, seatsWithRole, type Department } from "./department";
import { assessRisk, maxRisk } from "./risk";
import { scopeOverlap } from "./scopeOverlap";
import { pathMatchesGlob } from "./ownership";
import { charterCan } from "./roles/charter";
import { ORG_SCHEMA_VERSIONS, type ScopeChange, type Ticket, type TicketState } from "./types";
import { transitionTicket } from "./workflow";

/** States in which a ticket's worktree is being worked on. */
const IN_FLIGHT: ReadonlySet<TicketState> = new Set(["in_progress", "in_review", "changes_requested", "approved", "qa", "queued", "landing"]);

export type ScopeDepartment = Pick<Department, "store" | "chart" | "env" | "now" | "log"> & Partial<Pick<Department, "runSeat">>;

/** File a request. Paths already in scope are dropped; nothing to ask → undefined. */
export async function fileScopeChange(
  dep: Pick<Department, "store" | "now">,
  input: { ticket: Ticket; from: string; paths: readonly string[]; reason: string },
): Promise<ScopeChange | undefined> {
  const outside = [...new Set(input.paths)].filter((p) => !input.ticket.scope.some((g) => pathMatchesGlob(p, g))).slice(0, 20);
  if (!outside.length) {
    return undefined;
  }
  // One open request per path per ticket.
  const open = (await dep.store.list("scopeChange", { states: ["open"] })).rows.filter((r) => r.ticketId === input.ticket.id);
  const fresh = outside.filter((p) => !open.some((r) => r.paths.includes(p)));
  if (!fresh.length) {
    return undefined;
  }
  const now = dep.now();
  const row: ScopeChange = {
    schemaVersion: ORG_SCHEMA_VERSIONS.scopeChange as 1,
    id: await dep.store.nextId("scopeChange"),
    ticketId: input.ticket.id,
    from: input.from,
    paths: fresh,
    reason: input.reason.slice(0, 4_000),
    state: "open",
    createdAt: now,
    updatedAt: now,
  };
  return dep.store.put("scopeChange", row, { actor: input.from, reason: "scope change requested" });
}

/** The seat that decides: owning tech lead of the paths, else the EM. Never the requester. */
export function scopeDecider(dep: Pick<Department, "chart" | "env">, request: Pick<ScopeChange, "paths" | "from">): string | undefined {
  const canDecide = (seat: string) => {
    const staffed = dep.chart.seats.find((s) => s.seat.id === seat);
    return Boolean(staffed && staffed.seat.holder === "agent" && charterCan(staffed.charter, "scope.approve")) && seat !== request.from;
  };
  const owner = (dep.env.ownersOf?.(request.paths) ?? []).find(canDecide);
  if (owner) {
    return owner;
  }
  return seatsWithRole(dep.chart, "engineering-manager").map((s) => s.seat.id).find(canDecide);
}

export interface ScopeResolution {
  approved: ScopeChange[];
  split: ScopeChange[];
  denied: ScopeChange[];
  /** The ticket after any scope extension. */
  ticket: Ticket;
  /** For the author's next session. */
  section?: { title: string; body: string };
}

async function decide(
  dep: ScopeDepartment,
  request: ScopeChange,
  state: ScopeChange["state"],
  decidedBy: string,
  note: string | undefined,
  splitTicketId?: string,
): Promise<ScopeChange> {
  return dep.store.put(
    "scopeChange",
    { ...request, state, decidedBy, note: note?.slice(0, 4_000), splitTicketId, updatedAt: Math.max(dep.now(), request.updatedAt) },
    { actor: decidedBy, reason: `scope change ${state}` },
  );
}

async function splitTicket(dep: ScopeDepartment, ticket: Ticket, request: ScopeChange, decider: string): Promise<Ticket> {
  const now = dep.now();
  const assignee = (await pickSeat(dep, "engineer", { exclude: ticket.assignee ? [ticket.assignee] : [] }))?.seat.id ?? ticket.assignee;
  const row: Ticket = {
    schemaVersion: ORG_SCHEMA_VERSIONS.ticket as 1,
    id: await dep.store.nextId("ticket"),
    epicId: ticket.epicId,
    type: ticket.type === "bug" ? "bug" : "chore",
    title: `${request.paths.join(", ")} (split from ${ticket.id})`.slice(0, 200),
    description: `Split from ${ticket.id} by scope change ${request.id}.\n\nWhy the paths are needed:\n${request.reason}`.slice(0, 16_000),
    acceptance: [{ id: "ac-1", text: `the change ${ticket.id} needed in ${request.paths.join(", ")} is made and tested`.slice(0, 500), met: false }],
    scope: [...request.paths],
    priority: ticket.priority,
    risk: assessRisk({ text: request.reason, paths: request.paths, riskyPaths: dep.chart.riskyPaths }).level,
    estimate: 2,
    state: "intake",
    reporter: decider,
    assignee,
    deps: [],
    createdAt: now,
    updatedAt: now,
  };
  await dep.store.put("ticket", row, { actor: decider, reason: `split from ${ticket.id} (${request.id})` });
  const manager = seatsWithRole(dep.chart, "engineering-manager")[0] ?? seatsWithRole(dep.chart, "product-manager")[0];
  if (!manager) {
    return row;
  }
  const actor = { seat: manager.seat.id, role: manager.charter.role };
  let filed = await transitionTicket(dep.store, dep.env, { ticketId: row.id, to: "triaged", actor, now: dep.now() });
  try {
    filed = await transitionTicket(dep.store, dep.env, {
      ticketId: row.id,
      to: filed.risk === "L3" ? "needs_design" : "ready",
      actor,
      now: dep.now(),
    });
  } catch (error) {
    dep.log(`${row.id}: split ticket stays triaged (${error instanceof Error ? error.message : String(error)})`);
  }
  return filed;
}

/**
 * Decide and apply every open request on a ticket. With no `runSeat`, or no
 * deciding seat, requests are denied (fail closed) so the author is never
 * left waiting on nobody.
 */
export async function resolveScopeChanges(dep: ScopeDepartment, ticketId: string): Promise<ScopeResolution> {
  const open = (await dep.store.list("scopeChange", { states: ["open"] })).rows
    .filter((r) => r.ticketId === ticketId)
    .sort((a, b) => a.createdAt - b.createdAt || a.id.localeCompare(b.id, undefined, { numeric: true }));
  let ticket = (await dep.store.get("ticket", ticketId))!;
  const out: ScopeResolution = { approved: [], split: [], denied: [], ticket };
  if (!open.length) {
    return out;
  }

  // One session per deciding seat, over that seat's requests.
  const bySeat = new Map<string, ScopeChange[]>();
  const orphans: ScopeChange[] = [];
  for (const r of open) {
    const seat = scopeDecider(dep, r);
    if (seat) {
      bySeat.set(seat, [...(bySeat.get(seat) ?? []), r]);
    } else {
      orphans.push(r);
    }
  }
  for (const r of orphans) {
    out.denied.push(await decide(dep, r, "denied", seatsWithRole(dep.chart, "head-of-engineering")[0]?.seat.id ?? "ceo", "no seat can approve a scope change for these paths"));
  }

  const others = (await dep.store.list("ticket")).rows.filter((t) => t.id !== ticketId && IN_FLIGHT.has(t.state));
  for (const [seat, requests] of bySeat) {
    let answers = new Map<string, { decision: "approve" | "split" | "deny"; note?: string }>();
    if (dep.runSeat) {
      const session = await dep
        .runSeat({
          seatId: seat,
          output: "scope_decision",
          ticket,
          epicId: ticket.epicId,
          sections: requests.map((r) => ({
            title: `${r.id} from ${r.from}: ${r.paths.join(", ")}`,
            body: r.reason || "(no reason given)",
          })),
          task: `Decide each scope-change request on ${ticket.id}: approve (extend the ticket's scope), split (file the work as its own ticket), or deny. Approve only paths the ticket genuinely needs. Finish with your decisions.`,
          maxSteps: 8,
        })
        .catch((error) => ({ ok: false as const, error: error instanceof Error ? error.message : String(error) }));
      if (session.ok) {
        answers = new Map(session.output.decisions.map((d) => [d.id, d]));
      } else {
        dep.log(`${ticketId}: scope decision session failed (${session.error})`);
      }
    }
    for (const r of requests) {
      const answer = answers.get(r.id);
      if (!answer || answer.decision === "deny") {
        out.denied.push(await decide(dep, r, "denied", seat, answer?.note ?? "no decision was given; the scope stays as it is"));
        continue;
      }
      let decision = answer.decision;
      let note = answer.note;
      if (decision === "approve") {
        const scope = [...ticket.scope, ...r.paths];
        const risk = maxRisk(ticket.risk, assessRisk({ paths: scope, riskyPaths: dep.chart.riskyPaths }).level);
        const held = others.find((o) => scopeOverlap(r.paths, o.scope));
        if (risk === "L3" && ticket.risk !== "L3") {
          decision = "split";
          note = `${note ? `${note}; ` : ""}approving would make ${ticket.id} L3, so the paths get their own ticket`;
        } else if (held) {
          decision = "split";
          note = `${note ? `${note}; ` : ""}${held.id} is working on overlapping paths, so the paths get their own ticket`;
        } else {
          ticket = await dep.store.put(
            "ticket",
            { ...ticket, scope: scope.slice(0, 100), risk, updatedAt: Math.max(dep.now(), ticket.updatedAt) },
            { actor: seat, reason: `scope extended by ${r.id}: ${r.paths.join(", ")}` },
          );
          out.approved.push(await decide(dep, r, "approved", seat, note));
          continue;
        }
      }
      const split = await splitTicket(dep, ticket, r, seat);
      out.split.push(await decide(dep, r, "split", seat, note, split.id));
    }
  }
  out.ticket = ticket;
  const lines = [
    ...out.approved.map((r) => `- ${r.id} approved by ${r.decidedBy}: you may now edit ${r.paths.join(", ")}.${r.note ? ` ${r.note}` : ""}`),
    ...out.split.map((r) => `- ${r.id} split into ${r.splitTicketId} by ${r.decidedBy}: do not edit ${r.paths.join(", ")}; finish ${ticketId} without them.${r.note ? ` ${r.note}` : ""}`),
    ...out.denied.map((r) => `- ${r.id} denied by ${r.decidedBy}: stay inside the scope.${r.note ? ` ${r.note}` : ""}`),
  ];
  out.section = { title: "Scope-change decisions", body: lines.join("\n") };
  return out;
}
