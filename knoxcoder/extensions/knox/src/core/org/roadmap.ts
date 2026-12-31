/**
 * Roadmap mode (ORG-140): the CEO writes a goal for a period; the Head of
 * Engineering keeps a rolling roadmap (milestones → items, one epic each);
 * the department works it across sessions and restarts, and writes a
 * weekly report.
 *
 *  - `draftRoadmap`: the HoE seat proposes milestones and items for the
 *    goal. Code numbers them, keeps only dependencies on earlier items (so
 *    the graph is acyclic by construction), quotes the goal, stores a
 *    `draft`, and files one `roadmap.adopt` decision. Nothing runs until the
 *    CEO approves it in the inbox (contract I-8: interrupted only through
 *    decisions; the CEO consents to the spend once, for the whole roadmap).
 *  - `planRoadmapTick`: pure. What one scheduler tick may do: write the
 *    weekly report, stop on the budget cap, continue started epics that can
 *    move, or start the next item whose dependencies are done. One item at a
 *    time; never after the period ends; never while paused.
 *  - `runRoadmapTick`: does it. A started item is recorded on the roadmap
 *    before planning (`onEpic`), so a crash never starts it twice.
 *
 * Code decides what runs; seats only propose the plan and the narrative
 * (contract I-2). The host calls the tick on a timer while the editor is
 * open, only when no other run is active.
 */

import { seatsWithRole, type Department } from "./department";
import { continueEpic, NOT_RESUMED, runEpic, type RunEpicOptions } from "./runEpic";
import {
  ORG_SCHEMA_VERSIONS,
  parseOrgRow,
  type DecisionRequest,
  type Epic,
  type LedgerEntry,
  type Memo,
  type Roadmap,
  type RoadmapItem,
  type Ticket,
} from "./types";

export const DAY_MS = 86_400_000;
export const WEEK_MS = 7 * DAY_MS;
/** A started epic with no change since it was last driven is retried at most this often. */
export const ROADMAP_RETRY_MS = DAY_MS;
const DEFAULT_WEEKS = 13;

const DONE_EPIC: ReadonlySet<string> = new Set(["done", "cancelled"]);

// ---------------------------------------------------------------------------
// Draft

export interface DraftRoadmapInput {
  goal: string;
  /** Length of the period in weeks (default 13, a quarter). */
  weeks?: number;
  /** Token cap over every epic the roadmap starts. */
  budgetTokens?: number;
}

export type DraftRoadmapResult = { ok: true; roadmap: Roadmap; decision: DecisionRequest } | { ok: false; error: string };

export async function draftRoadmap(dep: Department, input: DraftRoadmapInput): Promise<DraftRoadmapResult> {
  const goal = input.goal.trim().slice(0, 8_000);
  if (!goal) {
    return { ok: false, error: "Write the goal first." };
  }
  const hoe = seatsWithRole(dep.chart, "head-of-engineering")[0];
  if (!hoe) {
    return { ok: false, error: "The org chart has no Head of Engineering seat." };
  }
  const weeks = Math.min(Math.max(Math.round(input.weeks ?? DEFAULT_WEEKS), 1), 52);
  const now = dep.now();
  const open = (await dep.store.list("epic", { states: ["open", "paused"] })).rows;
  const session = await dep.runSeat({
    seatId: hoe.seat.id,
    output: "roadmap_plan",
    sections: [
      { title: "CEO goal", body: goal },
      { title: "Period", body: `${weeks} weeks from today` },
      { title: "Open epics", body: open.length ? open.map((e) => `- ${e.id} ${e.title} (${e.state})`).join("\n") : "- none" },
    ],
    task:
      "Turn the CEO's goal into a roadmap: a few milestones in order, each with the items (one epic each) that deliver it. " +
      "Each item's intent is the request the department starts that epic from: concrete, checkable, naming the paths. " +
      "Use deps for items that need an earlier one. Do not repeat the open epics.",
  });
  if (!session.ok) {
    return { ok: false, error: `The Head of Engineering did not produce a roadmap: ${session.error}` };
  }
  const plan = session.output;
  const milestones: Roadmap["milestones"] = [];
  const items: RoadmapItem[] = [];
  for (const m of plan.milestones.slice(0, 20)) {
    const ms = `ms-${milestones.length + 1}`;
    milestones.push({ id: ms, title: m.title, ...(m.dueInDays ? { due: now + Math.min(m.dueInDays, weeks * 7) * DAY_MS } : {}) });
    for (const it of m.items) {
      if (items.length >= 60) {
        break;
      }
      const index = items.length;
      const deps = [...new Set(it.deps.filter((d) => d < index))].map((d) => `it-${d + 1}`);
      items.push({ id: `it-${index + 1}`, milestone: ms, title: it.title, intent: it.intent, deps });
    }
  }
  const row: Roadmap = {
    schemaVersion: ORG_SCHEMA_VERSIONS.roadmap as 1,
    id: await dep.store.nextId("roadmap"),
    title: plan.title,
    goal,
    period: { start: now, end: now + weeks * WEEK_MS },
    ...(input.budgetTokens && input.budgetTokens > 0 ? { budget: { tokens: Math.floor(input.budgetTokens) } } : {}),
    milestones,
    items,
    state: "draft",
    author: hoe.seat.id,
    createdAt: now,
    updatedAt: now,
  };
  const parsed = parseOrgRow("roadmap", row);
  if (!parsed.ok) {
    return { ok: false, error: parsed.error };
  }
  const roadmap = await dep.store.put("roadmap", parsed.value, { actor: hoe.seat.id, reason: "roadmap draft" });
  const decision: DecisionRequest = {
    schemaVersion: ORG_SCHEMA_VERSIONS.decision as 1,
    id: await dep.store.nextId("decision"),
    from: hoe.seat.id,
    question: `Adopt roadmap ${roadmap.id} "${roadmap.title}" (${milestones.length} milestones, ${items.length} epics over ${weeks} weeks)? The department then starts the items in order in the background, within ${
      roadmap.budget?.tokens ? `${roadmap.budget.tokens} tokens` : "no token cap"
    }.`.slice(0, 2_000),
    options: [
      { id: "approve", label: "Adopt and start", consequence: "Replaces any active roadmap. Pause the Department to stop it." },
      { id: "decline", label: "Keep it as a draft" },
    ],
    recommendation: "approve",
    blocking: [],
    effect: { kind: "roadmap.adopt", ref: roadmap.id, data: { roadmap: renderRoadmap(roadmap).slice(0, 16_000) } },
    state: "open",
    createdAt: dep.now(),
  };
  await dep.store.put("decision", decision, { actor: hoe.seat.id, reason: "roadmap proposal" });
  return { ok: true, roadmap, decision };
}

export function renderRoadmap(r: Roadmap, epics: ReadonlyMap<string, Epic> = new Map()): string {
  const out = [`# ${r.id} ${r.title}`, "", `Goal: ${r.goal}`, ""];
  for (const m of r.milestones) {
    out.push(`## ${m.title}${m.due ? ` (due ${new Date(m.due).toISOString().slice(0, 10)})` : ""}`);
    for (const i of r.items.filter((x) => x.milestone === m.id)) {
      const epic = i.epicId ? epics.get(i.epicId) : undefined;
      const status = i.skipped ? i.skipped.replace("_", " ") : i.epicId ? `${i.epicId}${epic ? ` ${epic.state}` : ""}` : "not started";
      out.push(`- ${i.id} ${i.title} — ${status}${i.deps.length ? ` (after ${i.deps.join(", ")})` : ""}`);
    }
    out.push("");
  }
  return out.join("\n").trimEnd();
}

/**
 * `roadmap.adopt` (built in, no disk): the draft becomes `active`; any other
 * active or paused roadmap is cancelled (its started epics stay as they are).
 */
export async function adoptRoadmap(
  ctx: { store: Department["store"]; now?: () => number },
  id: string,
): Promise<{ ok: boolean; message: string; changed?: string[] }> {
  const r = await ctx.store.get("roadmap", id).catch(() => undefined);
  if (!r) {
    return { ok: false, message: `no roadmap ${id}` };
  }
  if (r.state !== "draft") {
    return { ok: false, message: `${id} is ${r.state}` };
  }
  const now = ctx.now?.() ?? Date.now();
  const changed: string[] = [];
  for (const old of (await ctx.store.list("roadmap", { states: ["active", "paused"] })).rows) {
    await ctx.store.put("roadmap", { ...old, state: "cancelled", updatedAt: Math.max(now, old.updatedAt) }, { actor: "ceo", reason: `replaced by ${id}` });
    changed.push(old.id);
  }
  // The period starts when the CEO adopts it, not when it was drafted.
  const length = r.period.end - r.period.start;
  await ctx.store.put("roadmap", { ...r, state: "active", period: { start: now, end: now + length }, updatedAt: Math.max(now, r.updatedAt) }, { actor: "ceo", reason: "roadmap adopted" });
  return { ok: true, message: `${id} adopted${changed.length ? `; ${changed.join(", ")} cancelled` : ""}`, changed: [id, ...changed] };
}

// ---------------------------------------------------------------------------
// Scheduler (pure)

export interface RoadmapTickInput {
  roadmap: Roadmap;
  epics: readonly Epic[];
  tickets: readonly Ticket[];
  ledger: readonly LedgerEntry[];
  now: number;
  /** When each started epic was last driven by a tick (host memory or the roadmap's events). */
  lastDriven?: ReadonlyMap<string, number>;
}

export interface RoadmapTickPlan {
  weeklyReportDue: boolean;
  /** Tokens spent by the roadmap's epics, and the cap when one is set. */
  spend: { tokens: number; budget?: number };
  overBudget: boolean;
  /** Started epics that have a ticket that can move. */
  continueEpics: string[];
  /** The next item to start, when nothing started is still moving. */
  startItem?: RoadmapItem;
  /** Every item is done, cancelled, or handed back. */
  finished: boolean;
  /** The period ended: nothing new starts. */
  expired: boolean;
}

/** Tokens the ledger shows for these epics (their rows and their tickets' rows). */
export function roadmapSpend(epicIds: ReadonlySet<string>, tickets: readonly Ticket[], ledger: readonly LedgerEntry[]): number {
  const ticketIds = new Set(tickets.filter((t) => t.epicId && epicIds.has(t.epicId)).map((t) => t.id));
  return ledger
    .filter((l) => (l.epicId !== undefined && epicIds.has(l.epicId)) || (l.ticketId !== undefined && ticketIds.has(l.ticketId)))
    .reduce((n, l) => n + l.tokensIn + l.tokensOut, 0);
}

export function planRoadmapTick(input: RoadmapTickInput): RoadmapTickPlan {
  const { roadmap: r, now } = input;
  const epicById = new Map(input.epics.map((e) => [e.id, e]));
  const started = new Set(r.items.flatMap((i) => (i.epicId ? [i.epicId] : [])));
  const spend = { tokens: roadmapSpend(started, input.tickets, input.ledger), budget: r.budget?.tokens };
  const settled = (i: RoadmapItem) => i.skipped !== undefined || (i.epicId !== undefined && DONE_EPIC.has(epicById.get(i.epicId)?.state ?? ""));
  const finished = r.items.every(settled);
  const expired = now >= r.period.end;
  const idle: RoadmapTickPlan = { weeklyReportDue: false, spend, overBudget: false, continueEpics: [], finished, expired };
  if (r.state !== "active") {
    return idle;
  }
  const weeklyReportDue = now - (r.lastWeeklyReportAt ?? r.period.start) >= WEEK_MS;
  const overBudget = spend.budget !== undefined && spend.tokens >= spend.budget;
  if (overBudget || finished) {
    return { ...idle, weeklyReportDue, overBudget };
  }
  const continueEpics: string[] = [];
  let moving = false;
  for (const item of r.items) {
    const epic = item.epicId ? epicById.get(item.epicId) : undefined;
    if (!epic || epic.state !== "open") {
      // A paused epic is the CEO's call; it also holds the next items back.
      moving ||= epic?.state === "paused";
      continue;
    }
    const tickets = input.tickets.filter((t) => t.epicId === epic.id);
    const movable = tickets.filter((t) => !NOT_RESUMED.has(t.state));
    if (!movable.length) {
      // Open with nothing to move: waiting on a person (decision, acceptance) or about to close.
      moving ||= tickets.some((t) => t.state !== "done" && t.state !== "cancelled");
      continue;
    }
    moving = true;
    const last = input.lastDriven?.get(epic.id);
    const changedSince = last === undefined || tickets.some((t) => t.updatedAt > last) || epic.updatedAt > last;
    if (changedSince || now - last >= ROADMAP_RETRY_MS) {
      continueEpics.push(epic.id);
    }
  }
  let startItem: RoadmapItem | undefined;
  if (!moving && !expired) {
    const byId = new Map(r.items.map((i) => [i.id, i]));
    startItem = r.items.find((i) => !i.epicId && !i.skipped && i.deps.every((d) => settled(byId.get(d)!)));
  }
  return { weeklyReportDue, spend, overBudget, continueEpics, startItem, finished, expired };
}

// ---------------------------------------------------------------------------
// Weekly report

export interface WeeklyFacts {
  roadmap: Roadmap;
  from: number;
  to: number;
  epics: Map<string, Epic>;
  /** Tickets of roadmap epics that reached done in the window. */
  shipped: Ticket[];
  spendWeek: number;
  spendTotal: number;
  openDecisions: string[];
}

export async function weeklyFacts(dep: Pick<Department, "store" | "now">, roadmap: Roadmap): Promise<WeeklyFacts> {
  const to = dep.now();
  const from = Math.max(roadmap.lastWeeklyReportAt ?? roadmap.period.start, to - WEEK_MS);
  const ids = new Set(roadmap.items.flatMap((i) => (i.epicId ? [i.epicId] : [])));
  const epics = new Map((await dep.store.list("epic")).rows.filter((e) => ids.has(e.id)).map((e) => [e.id, e]));
  const tickets = (await dep.store.list("ticket")).rows.filter((t) => t.epicId && ids.has(t.epicId));
  const ledger = (await dep.store.list("ledger")).rows;
  const ticketIds = new Set(tickets.map((t) => t.id));
  const openDecisions = (await dep.store.list("decision", { states: ["open"] })).rows
    .filter((d) => d.effect?.ref === roadmap.id || d.blocking.some((b) => ticketIds.has(b)) || (d.effect?.ref !== undefined && ids.has(d.effect.ref)))
    .map((d) => `${d.id}: ${d.question}`);
  return {
    roadmap,
    from,
    to,
    epics,
    shipped: tickets.filter((t) => t.state === "done" && t.updatedAt >= from && t.updatedAt <= to),
    spendWeek: roadmapSpend(ids, tickets, ledger.filter((l) => l.at >= from && l.at <= to)),
    spendTotal: roadmapSpend(ids, tickets, ledger),
    openDecisions,
  };
}

export function renderWeeklyReport(facts: WeeklyFacts, narrative?: { summary: string; risks: string[]; asks: string[] }): string {
  const r = facts.roadmap;
  const day = (t: number) => new Date(t).toISOString().slice(0, 10);
  const k = (n: number) => (n >= 10_000 ? `${Math.round(n / 1000)}k` : String(n));
  const settled = r.items.filter((i) => i.skipped || (i.epicId && DONE_EPIC.has(facts.epics.get(i.epicId)?.state ?? ""))).length;
  return [
    `# Weekly: ${r.title} (${day(facts.from)} – ${day(facts.to)})`,
    "",
    narrative?.summary ?? "(No narrative: the Head of Engineering session did not report. Facts below are from the board and ledger.)",
    "",
    `Progress: ${settled}/${r.items.length} items; period ends ${day(r.period.end)}${facts.to >= r.period.end ? " (ended)" : ""}.`,
    "",
    `## Shipped this week (${facts.shipped.length})`,
    ...(facts.shipped.length ? facts.shipped.map((t) => `- ${t.id} ${t.title} (${t.epicId})`) : ["- none"]),
    "",
    "## Roadmap",
    renderRoadmap(r, facts.epics).split("\n").slice(4).join("\n") || "- none",
    "",
    "## Risks",
    ...(narrative?.risks.length ? narrative.risks.map((x) => `- ${x}`) : ["- none reported"]),
    "",
    "## Spend",
    `- this week ${k(facts.spendWeek)} tokens; total ${k(facts.spendTotal)}${r.budget?.tokens ? ` of ${k(r.budget.tokens)}` : ""}`,
    "",
    "## Decisions needed",
    ...(facts.openDecisions.length || narrative?.asks.length ? [...facts.openDecisions.map((d) => `- ${d}`), ...(narrative?.asks ?? []).map((a) => `- ${a}`)] : ["- none"]),
  ].join("\n");
}

export async function runWeeklyReport(dep: Department, roadmapId: string): Promise<{ memoId: string; markdown: string; narrated: boolean }> {
  const roadmap = await dep.store.get("roadmap", roadmapId);
  if (!roadmap) {
    throw new Error(`no roadmap ${roadmapId}`);
  }
  const facts = await weeklyFacts(dep, roadmap);
  const hoe = seatsWithRole(dep.chart, "head-of-engineering")[0];
  const session = hoe
    ? await dep.runSeat({
        seatId: hoe.seat.id,
        output: "status_report",
        sections: [{ title: "Board and ledger", body: renderWeeklyReport(facts) }],
        task: `Write this week's report on roadmap ${roadmapId} for the CEO: what shipped, whether the goal is on track, the real risks, and any decisions you need. Use only the facts given.`,
      })
    : undefined;
  const markdown = renderWeeklyReport(facts, session?.ok ? session.output : undefined);
  const author = hoe?.seat.id ?? roadmap.author;
  const memo: Memo = {
    schemaVersion: ORG_SCHEMA_VERSIONS.memo as 1,
    id: await dep.store.nextId("memo"),
    from: author,
    to: { kind: "seat", seat: "ceo" },
    subject: `Weekly: ${roadmap.title}`.slice(0, 200),
    body: markdown.slice(0, 16_000),
    links: [roadmapId, ...facts.epics.keys()].slice(0, 20),
    createdAt: dep.now(),
  };
  await dep.store.put("memo", memo, { actor: author, reason: "weekly report" });
  const latest = (await dep.store.get("roadmap", roadmapId)) ?? roadmap;
  await dep.store.put("roadmap", { ...latest, lastWeeklyReportAt: facts.to, updatedAt: Math.max(dep.now(), latest.updatedAt) }, { actor: author, reason: "weekly report" });
  return { memoId: memo.id, markdown, narrated: !!session?.ok };
}

// ---------------------------------------------------------------------------
// Tick

export interface RoadmapTickResult {
  roadmapId: string;
  plan: RoadmapTickPlan;
  report?: string;
  continued: string[];
  started?: { item: string; epicId?: string; fastPath?: boolean };
  budgetDecision?: string;
  closed?: boolean;
}

export interface RoadmapTickOptions extends Omit<RunEpicOptions, "message" | "onEpic"> {
  /** Epic → when a tick last drove it. The host keeps it across ticks. */
  lastDriven?: Map<string, number>;
}

/** The one active roadmap, if any (adoption cancels the rest). */
export async function activeRoadmap(store: Department["store"]): Promise<Roadmap | undefined> {
  return (await store.list("roadmap", { states: ["active"] })).rows[0];
}

export async function runRoadmapTick(dep: Department, roadmapId: string, options: RoadmapTickOptions = {}): Promise<RoadmapTickResult> {
  const load = async () => {
    const r = await dep.store.get("roadmap", roadmapId);
    if (!r) {
      throw new Error(`no roadmap ${roadmapId}`);
    }
    return r;
  };
  const roadmap = await load();
  const [epics, tickets, ledger] = await Promise.all([dep.store.list("epic"), dep.store.list("ticket"), dep.store.list("ledger")]);
  const plan = planRoadmapTick({ roadmap, epics: epics.rows, tickets: tickets.rows, ledger: ledger.rows, now: dep.now(), lastDriven: options.lastDriven });
  const result: RoadmapTickResult = { roadmapId, plan, continued: [] };
  if (roadmap.state !== "active") {
    return result;
  }
  const actor = seatsWithRole(dep.chart, "head-of-engineering")[0]?.seat.id ?? roadmap.author;
  if (plan.weeklyReportDue) {
    result.report = (await runWeeklyReport(dep, roadmapId).catch((error) => {
      dep.log(`weekly report failed: ${error instanceof Error ? error.message : String(error)}`);
      return undefined;
    }))?.memoId;
  }
  if (plan.finished) {
    const r = await load();
    await dep.store.put("roadmap", { ...r, state: "done", updatedAt: Math.max(dep.now(), r.updatedAt) }, { actor, reason: "every item settled" });
    result.closed = true;
    return result;
  }
  if (plan.overBudget) {
    result.budgetDecision = (await askForRoadmapBudget(dep, roadmap, plan.spend.tokens, actor)).id;
    return result;
  }
  for (const epicId of plan.continueEpics) {
    if (options.signal?.aborted) {
      return result;
    }
    options.lastDriven?.set(epicId, dep.now());
    try {
      await continueEpic(dep, epicId, options);
    } catch (error) {
      // Not driven (preflight refused): do not hold the epic back for a day.
      options.lastDriven?.delete(epicId);
      throw error;
    }
    result.continued.push(epicId);
  }
  const item = plan.startItem;
  if (item && !options.signal?.aborted) {
    const setItem = async (patch: Partial<RoadmapItem>) => {
      const r = await load();
      await dep.store.put(
        "roadmap",
        { ...r, items: r.items.map((i) => (i.id === item.id ? { ...i, ...patch } : i)), updatedAt: Math.max(dep.now(), r.updatedAt) },
        { actor, reason: `${item.id} ${patch.epicId ? `started as ${patch.epicId}` : patch.skipped}` },
      );
    };
    let epicId: string | undefined;
    const run = await runEpic(dep, {
      ...options,
      message: item.intent,
      hint: { minLevel: "L1" },
      onEpic: async (id) => {
        epicId = id;
        options.lastDriven?.set(id, dep.now());
        await setItem({ epicId: id });
      },
    });
    if (run.kind === "fast_path") {
      await setItem({ skipped: "fast_path" });
    }
    result.started = { item: item.id, epicId, fastPath: run.kind === "fast_path" };
  }
  return result;
}

async function askForRoadmapBudget(dep: Department, roadmap: Roadmap, tokens: number, actor: string): Promise<DecisionRequest> {
  const open = (await dep.store.list("decision", { states: ["open"] })).rows.find((d) => d.effect?.kind === "budget.extend" && d.effect.ref === roadmap.id);
  if (open) {
    return open;
  }
  const raise = Math.max(Math.round((roadmap.budget?.tokens ?? 0) / 2), 1);
  return dep.store.put(
    "decision",
    {
      schemaVersion: ORG_SCHEMA_VERSIONS.decision as 1,
      id: await dep.store.nextId("decision"),
      from: actor,
      question: `Roadmap ${roadmap.id} "${roadmap.title}" spent ${tokens} of its ${roadmap.budget?.tokens}-token budget. Raise it by ${raise} tokens?`.slice(0, 2_000),
      options: [
        { id: "approve", label: `Raise by ${raise} tokens` },
        { id: "decline", label: "Stop the roadmap here", consequence: "Nothing new starts; started epics keep their own budgets." },
      ],
      recommendation: "decline",
      blocking: [],
      effect: { kind: "budget.extend", ref: roadmap.id, data: { tokens: String(raise) } },
      state: "open",
      createdAt: dep.now(),
    },
    { actor, reason: "roadmap budget cap" },
  );
}
