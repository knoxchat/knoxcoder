/**
 * Performance-driven staffing (ORG-085).
 *
 * Which model a seat session runs on is decided by code, in this order:
 *
 *  1. the seat's own `model:` in org.yaml (the user pinned that seat);
 *  2. `models.pins.<role>` (the user pinned the role);
 *  3. Thompson sampling over `models.<tier>` using each role × model
 *     scorecard's success posterior (ORG-084), so better models are chosen
 *     more often and new ones still get tried;
 *  4. nothing configured: the chat model.
 *
 * The tier is the seat's, then: a hard ticket (L3, or 8+ points) is promoted
 * to `top`; a ticket that went red twice moves one tier up, and the model it
 * went red on is demoted for that ticket (left out while another exists).
 * With the epic past 80% of its token budget nothing is promoted.
 */

import { sampleBeta, type Rng } from "../context/memory/brain/thompson";
import type { Department } from "./department";
import type { OrgChart, StaffedSeat } from "./orgChart";
import { computeScorecards, loadScorecardData, type Scorecard } from "./scorecard";
import { SEAT_TIERS, type LedgerEntry, type SeatTier, type Ticket } from "./types";

/** Red sessions on one ticket before it moves up a tier. */
export const DEMOTE_AFTER_RED = 2;
/** Points from which a ticket is "hard". */
export const HARD_TICKET_POINTS = 8;
/** Share of an epic budget after which nothing is promoted. */
export const BUDGET_TIGHT = 0.8;

function tierUp(t: SeatTier): SeatTier {
  return SEAT_TIERS[Math.min(SEAT_TIERS.length - 1, SEAT_TIERS.indexOf(t) + 1)];
}

function maxTier(a: SeatTier, b: SeatTier): SeatTier {
  return SEAT_TIERS.indexOf(a) >= SEAT_TIERS.indexOf(b) ? a : b;
}

export interface TierDecision {
  tier: SeatTier;
  reasons: string[];
}

export function staffingTier(input: {
  seatTier: SeatTier;
  ticket?: Pick<Ticket, "risk" | "estimate">;
  /** Red-oracle sessions on this ticket so far. */
  redSessions: number;
  budgetTight: boolean;
}): TierDecision {
  let tier = input.seatTier;
  const reasons: string[] = [];
  if (input.budgetTight) {
    return { tier, reasons: ["epic budget past 80%: no promotion"] };
  }
  if (input.ticket && (input.ticket.risk === "L3" || (input.ticket.estimate ?? 0) >= HARD_TICKET_POINTS)) {
    const next = maxTier(tier, "top");
    if (next !== tier) {
      reasons.push(input.ticket.risk === "L3" ? "L3 ticket: senior tier" : `${input.ticket.estimate} points: senior tier`);
    }
    tier = next;
  }
  if (input.redSessions >= DEMOTE_AFTER_RED) {
    const next = tierUp(tier);
    if (next !== tier) {
      reasons.push(`${input.redSessions} red sessions on this ticket: one tier up`);
    }
    tier = next;
  }
  return { tier, reasons };
}

export interface ModelDecision {
  /** Undefined = the chat model. */
  model?: string;
  tier: SeatTier;
  reason: string;
}

export function pickModel(input: {
  staffed: Pick<StaffedSeat, "seat" | "charter">;
  models: OrgChart["models"];
  tier: TierDecision;
  /** Role × model scorecards. */
  cards: readonly Scorecard[];
  /** Models that went red on this ticket (demoted for it), as ledger model ids. */
  demoted?: readonly string[];
  /** Config title → the model id the ledger records for it. Default: the title. */
  modelKey?: (title: string) => string;
  rng: Rng;
}): ModelDecision {
  const { staffed, models, tier } = input;
  if (staffed.seat.model) {
    return { model: staffed.seat.model, tier: tier.tier, reason: `seat ${staffed.seat.id} pins ${staffed.seat.model}` };
  }
  const pin = models.pins[staffed.charter.role];
  if (pin) {
    return { model: pin, tier: tier.tier, reason: `role ${staffed.charter.role} pins ${pin}` };
  }
  // The tier's list, or the nearest lower tier that has one.
  let candidates: string[] = [];
  for (let i = SEAT_TIERS.indexOf(tier.tier); i >= 0 && !candidates.length; i--) {
    candidates = models.tiers[SEAT_TIERS[i]];
  }
  if (!candidates.length) {
    return { tier: tier.tier, reason: "no models configured for the tier: chat model" };
  }
  const key = input.modelKey ?? ((t: string) => t);
  const demoted = new Set(input.demoted ?? []);
  const kept = candidates.filter((m) => !demoted.has(key(m)));
  const pool = kept.length ? kept : candidates;
  const why = [...tier.reasons, ...(kept.length < candidates.length && kept.length ? [`demoted ${candidates.filter((m) => demoted.has(key(m))).join(", ")} for this ticket`] : [])];
  if (pool.length === 1) {
    return { model: pool[0], tier: tier.tier, reason: [`${tier.tier} tier`, ...why].join("; ") };
  }
  const byKey = new Map(input.cards.map((c) => [c.key, c]));
  let best: { model: string; draw: number } | undefined;
  for (const model of pool) {
    const s = byKey.get(`${staffed.charter.role}×${key(model)}`)?.success ?? { k: 0, n: 0 };
    const draw = sampleBeta(s.k + 1, s.n - s.k + 1, input.rng);
    if (!best || draw > best.draw) {
      best = { model, draw };
    }
  }
  return {
    model: best!.model,
    tier: tier.tier,
    reason: [`${tier.tier} tier, Thompson draw ${best!.draw.toFixed(3)} over ${pool.join(", ")}`, ...why].join("; "),
  };
}

/** Red sessions and the models they ran on, for one ticket. */
export function redHistory(ledger: readonly LedgerEntry[], ticketId: string): { red: number; models: string[] } {
  const rows = ledger.filter((l) => l.ticketId === ticketId && l.oracle === "fail");
  const counts = new Map<string, number>();
  for (const l of rows) {
    counts.set(l.model, (counts.get(l.model) ?? 0) + 1);
  }
  return { red: rows.length, models: [...counts.entries()].filter(([, n]) => n >= DEMOTE_AFTER_RED).map(([m]) => m) };
}

/** True when the chart names any staffing model (tiers or pins). */
export function hasStaffingModels(models: OrgChart["models"]): boolean {
  return Object.values(models.tiers).some((t) => t.length > 0) || Object.keys(models.pins).length > 0;
}

/**
 * Staffing decisions for a running department: scorecards and the ledger
 * are re-read at most every `refreshMs`, so a long run learns as it goes
 * without re-scanning the store on every session.
 */
export function createStaffing(options: {
  store: Department["store"];
  chart: OrgChart;
  rng: Rng;
  now?: () => number;
  refreshMs?: number;
}): { decide(staffed: StaffedSeat, ticket?: Ticket): Promise<ModelDecision> } {
  const now = options.now ?? Date.now;
  const refreshMs = options.refreshMs ?? 30_000;
  let cached: { at: number; cards: Scorecard[]; ledger: LedgerEntry[] } | undefined;
  const load = async () => {
    if (!cached || now() - cached.at > refreshMs) {
      const data = await loadScorecardData(options.store);
      cached = { at: now(), cards: computeScorecards(data, options.chart).byRoleModel, ledger: data.ledger };
    }
    return cached;
  };
  return {
    async decide(staffed, ticket) {
      if (staffed.seat.model || !hasStaffingModels(options.chart.models)) {
        return pickModel({
          staffed,
          models: options.chart.models,
          tier: { tier: staffed.seat.tier, reasons: [] },
          cards: [],
          rng: options.rng,
        });
      }
      const { cards, ledger } = await load();
      const red = ticket ? redHistory(ledger, ticket.id) : { red: 0, models: [] };
      let budgetTight = false;
      if (ticket?.epicId) {
        const epic = await options.store.get("epic", ticket.epicId).catch(() => undefined);
        const budget = epic?.budget?.tokens;
        if (budget) {
          const spent = ledger.filter((l) => l.epicId === ticket.epicId).reduce((s, l) => s + l.tokensIn + l.tokensOut, 0);
          budgetTight = spent >= BUDGET_TIGHT * budget;
        }
      }
      const tier = staffingTier({ seatTier: staffed.seat.tier, ticket, redSessions: red.red, budgetTight });
      return pickModel({ staffed, models: options.chart.models, tier, cards, demoted: red.models, rng: options.rng });
    },
  };
}
