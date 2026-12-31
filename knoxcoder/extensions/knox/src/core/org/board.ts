/**
 * The Department view's read model and the CEO's actions (ORG-040).
 *
 * Reads are projections over the store and the chart: no model call, no
 * write. Actions run as the `ceo` actor through the same guards a seat goes
 * through (`transitionTicket`, schema validation on `put`). The GUI never
 * decides whether a transition is allowed; it only asks (contract I-2), and
 * the list of moves it offers comes from `checkTransition`.
 */

import fs from "node:fs";
import path from "node:path";

import { redactSecrets } from "../util/redactSecrets";
import {
  ORG_BOARD_COLUMNS,
  orgColumnOf,
  type OrgTicketHistory,
  type OrgActionResult,
  type OrgArtifactDetail,
  type OrgBoardCard,
  type OrgBoardEpic,
  type OrgBoardSeat,
  type OrgBoardSnapshot,
  type OrgBudgetBar,
  type OrgCeoAction,
  type OrgEventsResult,
  type OrgInboxItem,
  type OrgLedgerGroup,
  type OrgLedgerRow,
  type OrgLedgerSummary,
  type OrgOracleBadge,
  type OrgTicketDetail,
  type OrgTimelineEntry,
} from "../protocol/org";
import { fileContractTicket } from "./contracts";
import { applyDecisionEffect } from "./decisionEffects";
import { pendingHumanReviews, slaHoursOf, submitHumanReview } from "./humanSeats";
import type { OrgChart } from "./orgChart";
import type { OwnershipMap } from "./ownership";
import { listLandingRecords } from "./landings";
import { readRounds } from "./rounds";
import { readPatch } from "./stages/common";
import type { OrgEvent } from "./store/events";
import type { OrgStore } from "./store/orgStore";
import {
  artifactKindOf,
  CEO_SEAT_ID,
  ORG_ROW_SCHEMAS,
  ORG_SCHEMA_VERSIONS,
  PRIORITIES,
  TICKET_STATES,
  type ChangeRequest,
  type DecisionRequest,
  type Epic,
  type Evidence,
  type LedgerEntry,
  type OrgRowKind,
  type Rfc,
  type Ticket,
  type TicketState,
} from "./types";
import {
  CEO_ACTOR,
  checkTransition,
  currentChangeRequest,
  loadWorkflowFacts,
  successors,
  transitionTicket,
  type WorkflowEnv,
} from "./workflow";

/** Patch bytes the detail view carries; the rest is "open in editor". */
export const ORG_DETAIL_PATCH_CAP = 200_000;
const TIMELINE_CAP = 200;
const RECENT_LEDGER = 50;
/** States in which an assignee counts as busy on that ticket. */
const ACTIVE: ReadonlySet<TicketState> = new Set<TicketState>([
  "in_progress",
  "changes_requested",
  "in_review",
  "qa",
  "security_review",
  "landing",
]);

export interface BoardContext {
  store: OrgStore;
  chart: OrgChart;
  ownership?: OwnershipMap;
  env: WorkflowEnv;
  warnings?: string[];
  now?: () => number;
}

// ---------------------------------------------------------------------------
// Reads

function budgetOf(rows: readonly LedgerEntry[], allowanceTokens?: number, cap?: number): OrgBudgetBar {
  const priced = rows.filter((l) => l.costUsd !== undefined);
  const bar: OrgBudgetBar = { usedTokens: rows.reduce((n, l) => n + l.tokensIn + l.tokensOut, 0) };
  const allowance = allowanceTokens ?? cap;
  if (allowance !== undefined) {
    bar.allowanceTokens = allowance;
  }
  if (priced.length) {
    bar.costUsd = priced.reduce((n, l) => n + (l.costUsd ?? 0), 0);
  }
  return bar;
}

function oracleBadge(cr: ChangeRequest | undefined): OrgOracleBadge {
  if (!cr) {
    return "none";
  }
  if (!cr.oracles.length) {
    return "unverified";
  }
  return cr.oracles.every((o) => o.passed) ? "pass" : "fail";
}

/** Tokens a ticket may spend: the assignee seat budget, else none. */
function ticketAllowance(chart: OrgChart, ticket: Ticket): number | undefined {
  return chart.seats.find((s) => s.seat.id === ticket.assignee)?.seat.budgetTokens;
}

function teamOf(chart: OrgChart, ownership: OwnershipMap | undefined, ticket: Ticket): string | undefined {
  const seatTeam = chart.seats.find((s) => s.seat.id === ticket.assignee)?.seat.team;
  if (seatTeam) {
    return seatTeam;
  }
  if (!ownership) {
    return undefined;
  }
  const owners = [...ownership.ownersOf(ticket.scope).owners.values()];
  return owners.find((o) => o.team)?.team;
}

function evidenceLabel(e: Evidence | undefined): string | undefined {
  if (!e) {
    return undefined;
  }
  switch (e.kind) {
    case "oracle":
      return `${e.oracle.kind}${e.oracle.command ? ` ${e.oracle.command}` : ""}: ${e.oracle.passed ? "pass" : "fail"}`;
    case "test":
      return `test ${e.name}: ${e.passed ? "pass" : "fail"}`;
    case "ceo":
      return "CEO accept";
  }
}

async function crByTicket(store: OrgStore): Promise<Map<string, ChangeRequest>> {
  const out = new Map<string, ChangeRequest>();
  const { rows } = await store.list("changeRequest");
  for (const cr of rows) {
    if (cr.state === "abandoned") {
      continue;
    }
    const prev = out.get(cr.ticketId);
    if (!prev || cr.createdAt > prev.createdAt || (cr.createdAt === prev.createdAt && cr.id.localeCompare(prev.id, undefined, { numeric: true }) > 0)) {
      out.set(cr.ticketId, cr);
    }
  }
  return out;
}

function inboxFromDecision(d: DecisionRequest): OrgInboxItem {
  return {
    id: d.id,
    kind: /budget/i.test(d.question) ? "budget" : "decision",
    title: d.question,
    from: d.from,
    options: d.options.map((o) => ({ id: o.id, label: o.label, consequence: o.consequence })),
    recommendation: d.recommendation,
    blocking: d.blocking,
    deadline: d.deadline,
    createdAt: d.createdAt,
  };
}

/** One board snapshot. Pure read. */
export async function buildBoardSnapshot(ctx: BoardContext): Promise<OrgBoardSnapshot> {
  const { store, chart } = ctx;
  const [tickets, epics, ledger, decisions, rfcs, crs, seq] = await Promise.all([
    store.list("ticket"),
    store.list("epic"),
    store.list("ledger"),
    store.list("decision", { states: ["open"] }),
    store.list("rfc", { states: ["in_review", "approved"] }),
    crByTicket(store),
    store.latestSeq(),
  ]);
  const ledgerByTicket = new Map<string, LedgerEntry[]>();
  const ledgerByEpic = new Map<string, LedgerEntry[]>();
  const epicOfTicket = new Map(tickets.rows.map((t) => [t.id, t.epicId] as const));
  for (const l of ledger.rows) {
    if (l.ticketId) {
      (ledgerByTicket.get(l.ticketId) ?? ledgerByTicket.set(l.ticketId, []).get(l.ticketId)!).push(l);
    }
    const epic = l.epicId ?? (l.ticketId ? epicOfTicket.get(l.ticketId) : undefined);
    if (epic) {
      (ledgerByEpic.get(epic) ?? ledgerByEpic.set(epic, []).get(epic)!).push(l);
    }
  }

  const cards: OrgBoardCard[] = [];
  for (const t of tickets.rows) {
    const column = orgColumnOf(t.state);
    if (!column) {
      continue;
    }
    const card: OrgBoardCard = {
      id: t.id,
      title: t.title,
      type: t.type,
      state: t.state,
      column,
      priority: t.priority,
      risk: t.risk,
      estimate: t.estimate,
      assignee: t.assignee,
      team: teamOf(chart, ctx.ownership, t),
      epicId: t.epicId,
      budget: budgetOf(ledgerByTicket.get(t.id) ?? [], ticketAllowance(chart, t)),
      oracle: oracleBadge(crs.get(t.id)),
      acMet: t.acceptance.filter((a) => a.met).length,
      acTotal: t.acceptance.length,
      updatedAt: t.updatedAt,
    };
    if (t.state === "blocked" || t.state === "escalated" || t.state === "changes_requested") {
      card.flag = t.state;
    }
    cards.push(card);
  }
  // P0 first, then most recently updated: the order inside a column.
  cards.sort((a, b) => a.priority.localeCompare(b.priority) || b.updatedAt - a.updatedAt || a.id.localeCompare(b.id, undefined, { numeric: true }));

  const busy = new Map<string, Ticket>();
  for (const t of tickets.rows) {
    if (t.assignee && ACTIVE.has(t.state) && !busy.has(t.assignee)) {
      busy.set(t.assignee, t);
    }
  }
  const seats: OrgBoardSeat[] = chart.seats.map((s) => {
    const ticket = busy.get(s.seat.id);
    const parked = tickets.rows.some((t) => t.assignee === s.seat.id && (t.state === "blocked" || t.state === "escalated"));
    const status: OrgBoardSeat["status"] = ticket ? "working" : parked ? "parked" : s.seat.status === "idle" ? "idle" : s.seat.status;
    return {
      id: s.seat.id,
      role: s.charter.role,
      team: s.seat.team,
      tier: s.seat.tier,
      holder: s.seat.holder,
      status,
      ticketId: ticket?.id,
      model: s.seat.model,
      onDemand: s.onDemand,
      background: s.background,
    };
  });

  const boardEpics: OrgBoardEpic[] = epics.rows
    .filter((e) => e.state !== "cancelled")
    .map((e) => {
      const own = tickets.rows.filter((t) => t.epicId === e.id && t.state !== "cancelled");
      return {
        id: e.id,
        title: e.title,
        state: e.state,
        budget: budgetOf(ledgerByEpic.get(e.id) ?? [], e.budget?.tokens),
        tickets: own.length,
        done: own.filter((t) => t.state === "done").length,
      };
    });

  const inbox: OrgInboxItem[] = decisions.rows.map(inboxFromDecision);
  for (const r of rfcs.rows) {
    if (r.risk === "L3" && !r.approvals.some((a) => a.seat === CEO_SEAT_ID)) {
      inbox.push({
        id: r.id,
        kind: "rfc",
        title: r.title,
        from: r.author,
        blocking: r.ticketId ? [r.ticketId] : [],
        createdAt: r.createdAt,
      });
    }
  }
  for (const t of tickets.rows) {
    if (t.state === "landed" && t.acceptance.some((a) => !a.met)) {
      inbox.push({ id: t.id, kind: "acceptance", title: t.title, from: t.reporter, blocking: [t.id], createdAt: t.updatedAt });
    }
  }
  // ORG-145: reviews waiting on a person who holds a seat; the deadline is the seat's SLA.
  for (const p of await pendingHumanReviews(ctx).catch(() => [])) {
    inbox.push({
      id: p.changeRequest.id,
      kind: "review",
      title: `Review ${p.changeRequest.id} for ${p.ticket.id} ${p.ticket.title}`.slice(0, 300),
      from: p.changeRequest.author,
      blocking: [p.ticket.id],
      deadline: p.since + slaHoursOf(p.seat) * 3_600_000,
      createdAt: p.since,
      seat: p.seat.seat.id,
      changeRequestId: p.changeRequest.id,
      diffHash: p.changeRequest.headDiffHash,
    });
  }
  inbox.sort((a, b) => (a.deadline ?? Infinity) - (b.deadline ?? Infinity) || a.createdAt - b.createdAt);

  const live = epics.rows.filter((e) => e.state === "open" || e.state === "paused");
  return {
    enabled: true,
    ok: true,
    preset: chart.preset,
    warnings: ctx.warnings ?? [],
    paused: live.length > 0 && live.every((e) => e.state === "paused"),
    columns: ORG_BOARD_COLUMNS,
    teams: chart.teams.map((t) => ({ id: t.id, name: t.name, lead: t.lead })),
    cards,
    seats,
    epics: boardEpics,
    inbox,
    seq,
  };
}

function timelineOf(events: readonly OrgEvent[]): OrgTimelineEntry[] {
  return events.slice(-TIMELINE_CAP).map((e) => ({
    seq: e.seq,
    at: e.at,
    actor: e.actor,
    kind: e.kind,
    id: e.id,
    op: e.op,
    reason: e.reason ? redactSecrets(e.reason) : undefined,
  }));
}

function ledgerRow(l: LedgerEntry): OrgLedgerRow {
  return {
    id: l.id,
    seat: l.seat,
    ticketId: l.ticketId,
    epicId: l.epicId,
    model: l.model,
    tokensIn: l.tokensIn,
    tokensOut: l.tokensOut,
    costUsd: l.costUsd,
    wallMs: l.wallMs,
    steps: l.steps,
    oracle: l.oracle,
    at: l.at,
  };
}

/** States the CEO may move a ticket to now. Guards decide, not the GUI. */
export async function ceoTransitions(ctx: BoardContext, ticket: Ticket): Promise<TicketState[]> {
  const facts = await loadWorkflowFacts(ctx.store, ticket, ctx.env);
  // `blocked` needs an artifact blocker; the CEO blocks by opening a decision.
  return successors(ticket.state).filter((to) => to !== "blocked" && checkTransition(facts, { to, actor: CEO_ACTOR }).ok);
}

async function ticketDetail(ctx: BoardContext, ticket: Ticket): Promise<OrgTicketDetail> {
  const { store } = ctx;
  const cr = await currentChangeRequest(store, ticket.id);
  const [reviews, reports, ledger, handoffs, memos, events, crEvents] = await Promise.all([
    cr ? store.list("review").then((r) => r.rows.filter((x) => x.changeRequestId === cr.id)) : Promise.resolve([]),
    store.list("testReport").then((r) => r.rows.filter((x) => x.ticketId === ticket.id)),
    store.list("ledger").then((r) => r.rows.filter((x) => x.ticketId === ticket.id)),
    store.list("handoff").then((r) => r.rows.filter((x) => x.ticketId === ticket.id)),
    store.list("memo").then((r) => r.rows.filter((x) => x.links.includes(ticket.id))),
    store.history("ticket", ticket.id),
    cr ? store.history("changeRequest", cr.id) : Promise.resolve([] as OrgEvent[]),
  ]);
  let patch: string | undefined;
  let patchTruncated = false;
  if (cr) {
    const raw = readPatch(cr);
    if (raw !== undefined) {
      patchTruncated = raw.length > ORG_DETAIL_PATCH_CAP;
      patch = redactSecrets(patchTruncated ? raw.slice(0, ORG_DETAIL_PATCH_CAP) : raw);
    }
  }
  const timeline = timelineOf([...events, ...crEvents].sort((a, b) => a.seq - b.seq));
  return {
    kind: "ticket",
    ticket: {
      id: ticket.id,
      title: ticket.title,
      type: ticket.type,
      state: ticket.state,
      priority: ticket.priority,
      risk: ticket.risk,
      estimate: ticket.estimate,
      assignee: ticket.assignee,
      reporter: ticket.reporter,
      epicId: ticket.epicId,
      description: redactSecrets(ticket.description),
      scope: ticket.scope,
      deps: ticket.deps,
      blockedBy: ticket.blockedBy,
      acceptance: ticket.acceptance.map((a) => ({ id: a.id, text: a.text, met: a.met, evidence: evidenceLabel(a.evidence) })),
      createdAt: ticket.createdAt,
      updatedAt: ticket.updatedAt,
    },
    ceoTransitions: await ceoTransitions(ctx, ticket),
    timeline,
    changeRequest: cr
      ? {
          id: cr.id,
          author: cr.author,
          branch: cr.branch,
          state: cr.state,
          headDiffHash: cr.headDiffHash,
          diffstat: cr.diffstat,
          oracles: cr.oracles.map((o) => ({ kind: o.kind, passed: o.passed, command: o.command })),
          patch,
          patchTruncated: patchTruncated || undefined,
        }
      : undefined,
    reviews: reviews
      .sort((a, b) => a.createdAt - b.createdAt)
      .map((r) => ({
        id: r.id,
        reviewer: r.reviewer,
        verdict: r.verdict,
        current: r.diffHash === cr?.headDiffHash,
        findings: r.findings.map((f) => ({ file: f.file, line: f.line, severity: f.severity, message: redactSecrets(f.message) })),
        createdAt: r.createdAt,
      })),
    testReports: reports
      .sort((a, b) => a.createdAt - b.createdAt)
      .map((r) => ({
        id: r.id,
        seat: r.seat,
        current: Boolean(cr && r.diffHash === cr.headDiffHash),
        runs: r.runs.map((run) => ({ command: run.command, passed: run.oracle.passed, durationMs: run.durationMs })),
        newTests: r.newTests,
        createdAt: r.createdAt,
      })),
    ledger: ledger.sort((a, b) => a.at - b.at).map(ledgerRow),
    handoffs: handoffs
      .sort((a, b) => a.createdAt - b.createdAt)
      .map((h) => ({ id: h.id, from: h.from, to: h.to, reason: h.reason, nextStep: redactSecrets(h.nextStep), createdAt: h.createdAt })),
    history: ticketHistory(ctx, ticket.id, reviews),
    memos: memos
      .sort((a, b) => a.createdAt - b.createdAt)
      .map((m) => ({ id: m.id, from: m.from, subject: redactSecrets(m.subject), body: redactSecrets(m.body), createdAt: m.createdAt })),
  };
}

/** ORG-194: rounds and the landing, from the lane and the landing record. */
function ticketHistory(ctx: Pick<BoardContext, "store">, ticketId: string, reviews: readonly { id: string; diffHash: string; verdict: string }[]): OrgTicketHistory | undefined {
  const rounds = readRounds(path.join(path.dirname(ctx.store.info.path), "trees"), ticketId);
  const landing = landingDirs(ctx).flatMap((repo) => listLandingRecords({ store: ctx.store, repo })).filter((r) => r.ticketId === ticketId).at(-1);
  if (!rounds.length && !landing) {
    return undefined;
  }
  return {
    rounds: rounds.map((r) => ({
      n: r.n,
      at: r.at,
      seat: r.seat,
      files: Object.keys(r.files).length,
      passed: r.oracle?.passed,
      attempt: r.attempt,
      reviews: reviews.filter((v) => v.diffHash === r.diffHash).map((v) => `${v.id} ${v.verdict}`),
    })),
    ...(landing
      ? {
          landing: {
            changeRequestId: landing.crId,
            checkpointId: landing.checkpointId,
            at: landing.at,
            status: landing.work?.status ?? "live",
            reason: landing.work?.reason,
            cited: landing.work?.memoriesUsed.cited.length ?? 0,
            learned: landing.work?.memoriesMade.filter((m) => !m.closed).length ?? 0,
            recipe: landing.work?.recipe?.how,
          },
        }
      : {}),
  };
}

/** Every repo's landings live beside the store: `landings`, `landings-<repo>`. */
function landingDirs(ctx: Pick<BoardContext, "store">): (string | undefined)[] {
  try {
    return fs.readdirSync(path.dirname(ctx.store.info.path)).flatMap((n) => (n === "landings" ? [undefined] : n.startsWith("landings-") ? [n.slice("landings-".length)] : []));
  } catch {
    return [];
  }
}

function redactRow(value: unknown): unknown {
  if (typeof value === "string") {
    return redactSecrets(value);
  }
  if (Array.isArray(value)) {
    return value.map(redactRow);
  }
  if (value && typeof value === "object") {
    return Object.fromEntries(Object.entries(value).map(([k, v]) => [k, redactRow(v)]));
  }
  return value;
}

/** One artifact by id (`KX-3`, `MEMO-2`, …). Undefined when unknown. */
export async function artifactDetail(ctx: BoardContext, id: string): Promise<OrgArtifactDetail | undefined> {
  const kind = artifactKindOf(id);
  if (!kind || !(kind in ORG_ROW_SCHEMAS)) {
    return undefined;
  }
  const rowKind = kind as OrgRowKind;
  const row = await ctx.store.get(rowKind, id).catch(() => undefined);
  if (!row) {
    return undefined;
  }
  if (rowKind === "ticket") {
    return ticketDetail(ctx, row as Ticket);
  }
  return {
    kind: "artifact",
    artifactKind: rowKind,
    id,
    row: redactRow(row),
    timeline: timelineOf(await ctx.store.history(rowKind, id)),
  };
}

function group(key: string, rows: readonly LedgerEntry[]): OrgLedgerGroup {
  const priced = rows.filter((l) => l.costUsd !== undefined);
  return {
    key,
    tokensIn: rows.reduce((n, l) => n + l.tokensIn, 0),
    tokensOut: rows.reduce((n, l) => n + l.tokensOut, 0),
    costUsd: priced.length ? priced.reduce((n, l) => n + (l.costUsd ?? 0), 0) : undefined,
    wallMs: rows.reduce((n, l) => n + l.wallMs, 0),
    steps: rows.reduce((n, l) => n + l.steps, 0),
    sessions: rows.length,
    redOracles: rows.filter((l) => l.oracle === "fail").length,
  };
}

function groupBy(rows: readonly LedgerEntry[], keyOf: (l: LedgerEntry) => string): OrgLedgerGroup[] {
  const buckets = new Map<string, LedgerEntry[]>();
  for (const l of rows) {
    const k = keyOf(l);
    (buckets.get(k) ?? buckets.set(k, []).get(k)!).push(l);
  }
  return [...buckets.entries()]
    .map(([k, v]) => group(k, v))
    .sort((a, b) => b.tokensIn + b.tokensOut - (a.tokensIn + a.tokensOut) || a.key.localeCompare(b.key));
}

/** Spend per epic / seat / model (ORG-047). Ledger rows only, no estimates. */
export async function ledgerSummary(ctx: Pick<BoardContext, "store">): Promise<OrgLedgerSummary> {
  const [ledger, tickets] = await Promise.all([ctx.store.list("ledger"), ctx.store.list("ticket")]);
  const epicOf = new Map(tickets.rows.map((t) => [t.id, t.epicId] as const));
  const rows = ledger.rows;
  return {
    total: group("total", rows),
    byEpic: groupBy(rows, (l) => l.epicId ?? (l.ticketId ? epicOf.get(l.ticketId) : undefined) ?? "(none)"),
    bySeat: groupBy(rows, (l) => l.seat),
    byModel: groupBy(rows, (l) => l.model),
    recent: [...rows].sort((a, b) => b.at - a.at).slice(0, RECENT_LEDGER).map(ledgerRow),
  };
}

export async function eventsSince(ctx: Pick<BoardContext, "store">, afterSeq: number, limit = 500): Promise<OrgEventsResult> {
  const events = await ctx.store.events({ afterSeq, limit });
  return { events: timelineOf(events), seq: events.at(-1)?.seq ?? Math.max(afterSeq, await ctx.store.latestSeq()) };
}

// ---------------------------------------------------------------------------
// CEO actions

const CEO_META = (reason: string) => ({ actor: CEO_SEAT_ID, reason });
const fail = (error: string): OrgActionResult => ({ ok: false, error, changed: [] });

async function answerDecision(ctx: BoardContext, a: Extract<OrgCeoAction, { action: "answerDecision" }>): Promise<OrgActionResult> {
  const d = await ctx.store.get("decision", a.id);
  if (!d) {
    return fail(`no decision ${a.id}`);
  }
  if (d.state !== "open") {
    return fail(`${a.id} is ${d.state}`);
  }
  const text = a.text?.trim() ? a.text.trim().slice(0, 4_000) : undefined;
  if (a.optionId === undefined && !text) {
    return fail("pick an option or write an answer");
  }
  const now = ctx.now?.() ?? Date.now();
  const answered = await ctx.store.put(
    "decision",
    { ...d, state: "answered", answer: { optionId: a.optionId, text, at: now } },
    CEO_META(`answered ${a.optionId ?? "(text)"}`),
  );
  const changed = [d.id];
  // A proposal runs only on an approve answer, through a handler in code.
  const effect = await applyDecisionEffect(ctx, answered);
  if (effect) {
    changed.push(...(effect.changed ?? []));
    if (!effect.ok) {
      return { ok: true, changed, error: `${d.id} was answered, but its effect was not applied: ${effect.message}` };
    }
  }
  // Unpark the tickets this decision alone was blocking. Guards still decide.
  for (const id of d.blocking) {
    const t = await ctx.store.get("ticket", id).catch(() => undefined);
    if (!t || t.state !== "blocked") {
      continue;
    }
    const others = (t.blockedBy ?? []).filter((b) => b !== d.id);
    let stillBlocked = false;
    for (const other of others) {
      const k = artifactKindOf(other);
      const row = k === "decision" ? await ctx.store.get("decision", other).catch(() => undefined) : undefined;
      if (!row || row.state === "open") {
        stillBlocked = true;
      }
    }
    if (stillBlocked) {
      continue;
    }
    try {
      await transitionTicket(ctx.store, ctx.env, { ticketId: id, to: "ready", actor: CEO_ACTOR, reason: `${d.id} answered`, now });
      changed.push(id);
    } catch {
      // The guard said no (deps, estimate): the ticket stays parked for the EM.
    }
  }
  return { ok: true, changed };
}

async function ceoAccept(ctx: BoardContext, ticketId: string): Promise<OrgActionResult> {
  const t = await ctx.store.get("ticket", ticketId);
  if (!t) {
    return fail(`no ticket ${ticketId}`);
  }
  if (t.state !== "landed") {
    return fail(`${ticketId} is ${t.state}; only a landed ticket can be accepted`);
  }
  const now = ctx.now?.() ?? Date.now();
  const ticked: Ticket = {
    ...t,
    acceptance: t.acceptance.map((ac) => (ac.met ? ac : { ...ac, met: true, evidence: { kind: "ceo", at: now } })),
    updatedAt: Math.max(now, t.updatedAt),
  };
  await ctx.store.put("ticket", ticked, CEO_META("CEO accepted the open criteria"));
  await transitionTicket(ctx.store, ctx.env, { ticketId, to: "accepted", actor: CEO_ACTOR, reason: "CEO accept", now });
  await transitionTicket(ctx.store, ctx.env, { ticketId, to: "done", actor: CEO_ACTOR, reason: "CEO accept", now });
  return { ok: true, changed: [ticketId] };
}

async function setEpicsState(ctx: BoardContext, epicId: string | undefined, from: Epic["state"], to: Epic["state"]): Promise<OrgActionResult> {
  const targets: Epic[] = [];
  if (epicId) {
    const e = await ctx.store.get("epic", epicId);
    if (!e) {
      return fail(`no epic ${epicId}`);
    }
    if (e.state !== from) {
      return fail(`${epicId} is ${e.state}`);
    }
    targets.push(e);
  } else {
    targets.push(...(await ctx.store.list("epic", { states: [from] })).rows);
  }
  const now = ctx.now?.() ?? Date.now();
  for (const e of targets) {
    await ctx.store.put("epic", { ...e, state: to, updatedAt: Math.max(now, e.updatedAt) }, CEO_META(to === "paused" ? "CEO paused" : "CEO resumed"));
  }
  // ORG-140: a department-wide pause also holds the roadmap, so no tick starts new work.
  const roadmaps = epicId ? [] : (await ctx.store.list("roadmap", { states: [from === "open" ? "active" : "paused"] })).rows;
  for (const r of roadmaps) {
    await ctx.store.put("roadmap", { ...r, state: to === "paused" ? "paused" : "active", updatedAt: Math.max(now, r.updatedAt) }, CEO_META(to === "paused" ? "CEO paused" : "CEO resumed"));
  }
  return { ok: true, changed: [...targets.map((e) => e.id), ...roadmaps.map((r) => r.id)] };
}

async function comment(ctx: BoardContext, id: string, body: string): Promise<OrgActionResult> {
  const text = body.trim();
  if (!text) {
    return fail("write a comment");
  }
  const kind = artifactKindOf(id);
  if (!kind || !(kind in ORG_ROW_SCHEMAS)) {
    return fail(`unknown artifact ${id}`);
  }
  const row = (await ctx.store.get(kind as OrgRowKind, id).catch(() => undefined)) as Record<string, unknown> | undefined;
  if (!row) {
    return fail(`no artifact ${id}`);
  }
  // A comment goes to whoever owns the artifact now; it is a memo, so seats
  // read it as data under their charter (contract I-6).
  const seat = [row.assignee, row.author, row.from, row.reporter, row.seat].find(
    (s): s is string => typeof s === "string" && s !== CEO_SEAT_ID && ctx.chart.seats.some((x) => x.seat.id === s),
  ) ?? ctx.chart.seats.find((s) => s.charter.role === "head-of-engineering")?.seat.id;
  if (!seat) {
    return fail("no seat to address the comment to");
  }
  const memoId = await ctx.store.nextId("memo");
  await ctx.store.put(
    "memo",
    {
      schemaVersion: ORG_SCHEMA_VERSIONS.memo,
      id: memoId,
      from: CEO_SEAT_ID,
      to: { kind: "seat", seat },
      subject: `CEO comment on ${id}`,
      body: text.slice(0, 16_000),
      links: [id],
      createdAt: ctx.now?.() ?? Date.now(),
    },
    CEO_META(`comment on ${id}`),
  );
  return { ok: true, changed: [memoId] };
}

/** Run one CEO action. Guard refusals come back as `{ ok: false }`, never thrown. */
export async function applyCeoAction(ctx: BoardContext, action: OrgCeoAction): Promise<OrgActionResult> {
  const now = ctx.now?.() ?? Date.now();
  try {
    switch (action.action) {
      case "answerDecision":
        return await answerDecision(ctx, action);
      case "accept":
        return await ceoAccept(ctx, action.ticketId);
      case "reprioritise": {
        if (!(PRIORITIES as readonly string[]).includes(action.priority)) {
          return fail(`unknown priority ${String(action.priority)}`);
        }
        const t = await ctx.store.get("ticket", action.ticketId);
        if (!t) {
          return fail(`no ticket ${action.ticketId}`);
        }
        if (t.priority === action.priority) {
          return { ok: true, changed: [] };
        }
        await ctx.store.put("ticket", { ...t, priority: action.priority, updatedAt: Math.max(now, t.updatedAt) }, CEO_META(`${t.priority} → ${action.priority}`));
        return { ok: true, changed: [t.id] };
      }
      case "pause":
        return await setEpicsState(ctx, action.epicId, "open", "paused");
      case "resume":
        return await setEpicsState(ctx, action.epicId, "paused", "open");
      case "cancel":
        await transitionTicket(ctx.store, ctx.env, { ticketId: action.ticketId, to: "cancelled", actor: CEO_ACTOR, reason: action.reason?.slice(0, 500) || "CEO cancelled", now });
        return { ok: true, changed: [action.ticketId] };
      case "transition": {
        if (!(TICKET_STATES as readonly string[]).includes(action.to) || action.to === "blocked") {
          return fail(`the CEO cannot move a ticket to ${action.to}`);
        }
        await transitionTicket(ctx.store, ctx.env, {
          ticketId: action.ticketId,
          to: action.to as TicketState,
          actor: CEO_ACTOR,
          reason: action.reason?.slice(0, 500) || `CEO moved to ${action.to}`,
          now,
        });
        return { ok: true, changed: [action.ticketId] };
      }
      case "comment":
        return await comment(ctx, action.id, action.body);
      case "approveRfc":
      case "rejectRfc": {
        const r = await ctx.store.get("rfc", action.id);
        if (!r) {
          return fail(`no RFC ${action.id}`);
        }
        if (r.state !== "in_review" && r.state !== "approved") {
          return fail(`${action.id} is ${r.state}`);
        }
        const next =
          action.action === "rejectRfc"
            ? { ...r, state: "rejected" as const, updatedAt: Math.max(now, r.updatedAt) }
            : r.approvals.some((a) => a.seat === CEO_SEAT_ID)
              ? r
              : { ...r, approvals: [...r.approvals, { seat: CEO_SEAT_ID, at: now }], updatedAt: Math.max(now, r.updatedAt) };
        if (next === r) {
          return { ok: true, changed: [] };
        }
        await ctx.store.put("rfc", next, CEO_META(action.action === "rejectRfc" ? "CEO rejected" : "CEO approved"));
        // ORG-064: an approval that completes an ADR with interfaces files its contract ticket.
        if (action.action === "approveRfc") {
          const filed = await fileContractTicket({ ...ctx, now: () => now, log: () => {} }, next as Rfc).catch(() => undefined);
          if (filed?.ticket && !filed.existing) {
            return { ok: true, changed: [r.id, filed.ticket.id, ...filed.dependents] };
          }
        }
        return { ok: true, changed: [r.id] };
      }
      case "submitReview":
        return await submitHumanReview(ctx, action);
      case "undoEpic":
        return fail("an epic is undone by the running Department, not here");
      case "standDown":
        // Needs the host's worktrees and run control (org/killSwitch.ts via core/org.ts).
        return fail("stand down is run by the host, not the board");
      default:
        return fail(`unknown action ${(action as { action?: unknown }).action as string}`);
    }
  } catch (error) {
    return fail(error instanceof Error ? error.message : String(error));
  }
}
