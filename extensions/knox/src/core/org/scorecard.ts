/**
 * Scorecards (ORG-084): how each seat, and each role × model pair, has done.
 *
 * Pure score math over the record (ledger, change requests, reviews, ticket
 * events, incidents); no model judges anyone. Rates are Beta-smoothed
 * (posterior mean of Beta(k + α, n − k + β), default α = β = 1), so a seat
 * with two tickets is not "100%". The same posteriors feed Thompson
 * sampling for staffing (ORG-085, `brain/thompson.ts`).
 *
 * Attribution: an implementer (the change request author) owns the
 * ticket's outcome: first-pass approval, bounces, reopens, reverts, the
 * acceptance criteria hit, and its own sessions' cost. Every seat gets its
 * red-oracle rate and spend from its ledger rows.
 *
 * Definitions:
 *  - first-pass approval: the first review verdict on the ticket's change
 *    request was `approve`;
 *  - red oracle: a ledger session whose oracle was `fail` (of pass + fail);
 *  - reopen: the ticket went from landed / accepted / done back to work;
 *  - revert: an incident names the ticket as its culprit;
 *  - AC hit: met criteria of all criteria, on landed tickets;
 *  - success (the staffing reward): landed, never bounced by the queue,
 *    approved on the first pass, never reopened, never reverted.
 */

import type { OrgChart } from "./orgChart";
import type { OrgEvent } from "./store/events";
import type { OrgStore } from "./store/orgStore";
import type { ChangeRequest, Incident, LedgerEntry, OrgRole, Review, Ticket, TicketState } from "./types";

export interface Rate {
  /** Successes. */
  k: number;
  /** Trials. */
  n: number;
  /** Posterior mean (k + α) / (n + α + β). */
  mean: number;
}

export interface Scorecard {
  key: string;
  seat?: string;
  role: OrgRole | "unknown";
  model?: string;
  /** Tickets this card implemented (change request author). */
  tickets: number;
  sessions: number;
  firstPassApproval: Rate;
  redOracle: Rate;
  reopen: Rate;
  reverts: number;
  bounces: number;
  acHit: Rate;
  success: Rate;
  tokens: number;
  costUsd: number;
  points: number;
  /** Undefined when no points were delivered. */
  tokensPerPoint?: number;
  costPerPoint?: number;
}

export interface ScorecardData {
  tickets: Ticket[];
  changeRequests: ChangeRequest[];
  reviews: Review[];
  ledger: LedgerEntry[];
  incidents: Incident[];
  /** Ticket events, oldest first. */
  ticketEvents: Map<string, OrgEvent[]>;
}

export interface ScorecardOptions {
  alpha?: number;
  beta?: number;
}

const LANDED: ReadonlySet<TicketState> = new Set(["landed", "accepted", "done"]);
const REWORK: ReadonlySet<TicketState> = new Set(["in_progress", "changes_requested", "in_review", "ready"]);

export function rate(k: number, n: number, options: ScorecardOptions = {}): Rate {
  const a = options.alpha ?? 1;
  const b = options.beta ?? 1;
  return { k, n, mean: Math.round(((k + a) / (n + a + b)) * 10_000) / 10_000 };
}

export async function loadScorecardData(store: OrgStore): Promise<ScorecardData> {
  const [tickets, changeRequests, reviews, ledger, incidents] = await Promise.all([
    store.list("ticket"),
    store.list("changeRequest"),
    store.list("review"),
    store.list("ledger"),
    store.list("incident"),
  ]);
  const ticketEvents = new Map<string, OrgEvent[]>();
  // `events` returns one page; walk the whole ticket log.
  for (let after = 0; ; ) {
    const page = await store.events({ kind: "ticket", afterSeq: after });
    for (const e of page) {
      const list = ticketEvents.get(e.id) ?? [];
      list.push(e);
      ticketEvents.set(e.id, list);
    }
    if (!page.length) {
      break;
    }
    after = page[page.length - 1].seq;
  }
  return {
    tickets: tickets.rows,
    changeRequests: changeRequests.rows,
    reviews: reviews.rows,
    ledger: ledger.rows,
    incidents: incidents.rows,
    ticketEvents,
  };
}

/** Per-ticket facts the cards are built from. */
export interface TicketOutcome {
  ticketId: string;
  author?: string;
  /** Most used model in the author's sessions on the ticket. */
  model?: string;
  landed: boolean;
  firstPassApproved?: boolean;
  bounced: number;
  reopened: boolean;
  reverted: boolean;
  acMet: number;
  acTotal: number;
  points: number;
  success: boolean;
}

function stateOf(e: OrgEvent): TicketState | undefined {
  return (e.row as { state?: TicketState } | null)?.state;
}

export function ticketOutcomes(data: ScorecardData): TicketOutcome[] {
  const reverted = new Set(data.incidents.map((i) => i.culprit).filter((c): c is string => Boolean(c)));
  const out: TicketOutcome[] = [];
  for (const t of data.tickets) {
    const crs = data.changeRequests.filter((c) => c.ticketId === t.id).sort((a, b) => a.createdAt - b.createdAt);
    const author = crs.at(-1)?.author ?? t.assignee;
    const crIds = new Set(crs.map((c) => c.id));
    const reviews = data.reviews
      .filter((r) => crIds.has(r.changeRequestId) && r.verdict !== "comment")
      .sort((a, b) => a.createdAt - b.createdAt || a.id.localeCompare(b.id, undefined, { numeric: true }));
    const events = data.ticketEvents.get(t.id) ?? [];
    let bounced = 0;
    let reopened = false;
    let wasLanded = false;
    let prev: TicketState | undefined;
    for (const e of events) {
      const s = stateOf(e);
      if (!s || s === prev) {
        continue;
      }
      if ((prev === "queued" || prev === "landing") && s === "in_progress") {
        bounced++;
      }
      if (wasLanded && REWORK.has(s)) {
        reopened = true;
      }
      if (LANDED.has(s)) {
        wasLanded = true;
      }
      prev = s;
    }
    const landed = LANDED.has(t.state) || wasLanded;
    const sessions = data.ledger.filter((l) => l.ticketId === t.id && l.seat === author);
    const models = new Map<string, number>();
    for (const l of sessions) {
      models.set(l.model, (models.get(l.model) ?? 0) + 1);
    }
    const model = [...models.entries()].sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]))[0]?.[0];
    const firstPassApproved = reviews.length ? reviews[0].verdict === "approve" : undefined;
    const isReverted = reverted.has(t.id);
    out.push({
      ticketId: t.id,
      author,
      model,
      landed,
      firstPassApproved,
      bounced,
      reopened,
      reverted: isReverted,
      acMet: t.acceptance.filter((a) => a.met).length,
      acTotal: t.acceptance.length,
      points: landed ? (t.estimate ?? 0) : 0,
      success: landed && bounced === 0 && firstPassApproved === true && !reopened && !isReverted,
    });
  }
  return out;
}

interface Acc {
  seat?: string;
  role: OrgRole | "unknown";
  model?: string;
  outcomes: TicketOutcome[];
  sessions: LedgerEntry[];
}

function card(key: string, acc: Acc, options: ScorecardOptions): Scorecard {
  const o = acc.outcomes;
  const reviewed = o.filter((x) => x.firstPassApproved !== undefined);
  const landed = o.filter((x) => x.landed);
  const graded = acc.sessions.filter((l) => l.oracle === "pass" || l.oracle === "fail");
  const tokens = acc.sessions.reduce((s, l) => s + l.tokensIn + l.tokensOut, 0);
  const costUsd = Math.round(acc.sessions.reduce((s, l) => s + (l.costUsd ?? 0), 0) * 1e6) / 1e6;
  const points = landed.reduce((s, x) => s + x.points, 0);
  return {
    key,
    seat: acc.seat,
    role: acc.role,
    model: acc.model,
    tickets: o.length,
    sessions: acc.sessions.length,
    firstPassApproval: rate(reviewed.filter((x) => x.firstPassApproved).length, reviewed.length, options),
    redOracle: rate(graded.filter((l) => l.oracle === "fail").length, graded.length, options),
    reopen: rate(landed.filter((x) => x.reopened).length, landed.length, options),
    reverts: o.filter((x) => x.reverted).length,
    bounces: o.reduce((s, x) => s + x.bounced, 0),
    acHit: rate(
      landed.reduce((s, x) => s + x.acMet, 0),
      landed.reduce((s, x) => s + x.acTotal, 0),
      options,
    ),
    success: rate(o.filter((x) => x.success).length, o.filter((x) => x.landed || x.firstPassApproved !== undefined).length, options),
    tokens,
    costUsd,
    points,
    tokensPerPoint: points > 0 ? Math.round(tokens / points) : undefined,
    costPerPoint: points > 0 && costUsd > 0 ? Math.round((costUsd / points) * 1e6) / 1e6 : undefined,
  };
}

/** Cards per seat and per role × model. Deterministic order (key). */
export function computeScorecards(
  data: ScorecardData,
  chart: Pick<OrgChart, "seats">,
  options: ScorecardOptions = {},
): { bySeat: Scorecard[]; byRoleModel: Scorecard[]; outcomes: TicketOutcome[] } {
  const roleOf = (seat: string): OrgRole | "unknown" => chart.seats.find((s) => s.seat.id === seat)?.charter.role ?? "unknown";
  const outcomes = ticketOutcomes(data);
  const seats = new Map<string, Acc>();
  const pairs = new Map<string, Acc>();
  const seatAcc = (seat: string) => {
    let a = seats.get(seat);
    if (!a) {
      a = { seat, role: roleOf(seat), outcomes: [], sessions: [] };
      seats.set(seat, a);
    }
    return a;
  };
  const pairAcc = (role: OrgRole | "unknown", model: string) => {
    const key = `${role}×${model}`;
    let a = pairs.get(key);
    if (!a) {
      a = { role, model, outcomes: [], sessions: [] };
      pairs.set(key, a);
    }
    return a;
  };
  for (const l of data.ledger) {
    seatAcc(l.seat).sessions.push(l);
    pairAcc(roleOf(l.seat), l.model).sessions.push(l);
  }
  for (const o of outcomes) {
    if (!o.author) {
      continue;
    }
    seatAcc(o.author).outcomes.push(o);
    if (o.model) {
      pairAcc(roleOf(o.author), o.model).outcomes.push(o);
    }
  }
  const sorted = (m: Map<string, Acc>) => [...m.entries()].sort((a, b) => a[0].localeCompare(b[0])).map(([k, a]) => card(k, a, options));
  return { bySeat: sorted(seats), byRoleModel: sorted(pairs), outcomes };
}
