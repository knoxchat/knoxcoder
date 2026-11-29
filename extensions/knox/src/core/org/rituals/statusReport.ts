/**
 * Status report ritual (ORG-031): one page for the CEO at the end of an
 * epic (or on request).
 *
 * The facts are code: tickets by state, spend from the ledger (tokens, cost
 * when priced, wall time, steps, red oracles), open decision requests. The
 * Head of Engineering seat adds a short narrative, risks, and asks; a failed
 * session still yields the factual report. The page is stored as a memo
 * to the CEO, and an epic whose tickets are all done or cancelled closes.
 */

import { seatsWithRole, type Department } from "../department";
import { ORG_SCHEMA_VERSIONS, type Epic, type LedgerEntry, type Memo, type Ticket } from "../types";

export interface StatusFacts {
  epic: Epic;
  tickets: Ticket[];
  byState: Record<string, string[]>;
  spend: { tokensIn: number; tokensOut: number; costUsd?: number; wallMs: number; steps: number; sessions: number; redOracles: number };
  openDecisions: string[];
}

export async function statusFacts(dep: Department, epicId: string): Promise<StatusFacts> {
  const epic = await dep.store.get("epic", epicId);
  if (!epic) {
    throw new Error(`no epic ${epicId}`);
  }
  const tickets = (await dep.store.list("ticket")).rows
    .filter((t) => t.epicId === epicId)
    .sort((a, b) => a.createdAt - b.createdAt || a.id.localeCompare(b.id, undefined, { numeric: true }));
  const byState: Record<string, string[]> = {};
  for (const t of tickets) {
    (byState[t.state] ??= []).push(t.id);
  }
  const ticketIds = new Set(tickets.map((t) => t.id));
  const ledger: LedgerEntry[] = (await dep.store.list("ledger")).rows.filter(
    (l) => l.epicId === epicId || (l.ticketId !== undefined && ticketIds.has(l.ticketId)),
  );
  const priced = ledger.filter((l) => l.costUsd !== undefined);
  const spend = {
    tokensIn: ledger.reduce((n, l) => n + l.tokensIn, 0),
    tokensOut: ledger.reduce((n, l) => n + l.tokensOut, 0),
    costUsd: priced.length ? priced.reduce((n, l) => n + (l.costUsd ?? 0), 0) : undefined,
    wallMs: ledger.reduce((n, l) => n + l.wallMs, 0),
    steps: ledger.reduce((n, l) => n + l.steps, 0),
    sessions: ledger.length,
    redOracles: ledger.filter((l) => l.oracle === "fail").length,
  };
  const openDecisions = (await dep.store.list("decision", { states: ["open"] })).rows
    .filter((d) => d.blocking.some((id) => ticketIds.has(id)) || d.blocking.length === 0)
    .map((d) => `${d.id}: ${d.question}`);
  return { epic, tickets, byState, spend, openDecisions };
}

const DONE = new Set(["done", "accepted", "landed"]);

export function renderStatusReport(
  facts: StatusFacts,
  narrative?: { summary: string; risks: string[]; asks: string[] },
): string {
  const { epic, tickets, spend } = facts;
  const line = (t: Ticket) => `- ${t.id} ${t.title} — ${t.state}${t.assignee ? ` (@${t.assignee})` : ""}`;
  const done = tickets.filter((t) => DONE.has(t.state));
  const inFlight = tickets.filter((t) => !DONE.has(t.state) && t.state !== "cancelled");
  const cancelled = tickets.filter((t) => t.state === "cancelled");
  const k = (n: number) => (n >= 10_000 ? `${Math.round(n / 1000)}k` : String(n));
  return [
    `# Status: ${epic.id} ${epic.title}`,
    "",
    narrative?.summary ?? "(No narrative: the Head of Engineering session did not report. Facts below are from the board and ledger.)",
    "",
    `## Done (${done.length})`,
    ...(done.length ? done.map(line) : ["- none"]),
    "",
    `## In flight (${inFlight.length})`,
    ...(inFlight.length ? inFlight.map(line) : ["- none"]),
    ...(cancelled.length ? ["", `## Cancelled (${cancelled.length})`, ...cancelled.map(line)] : []),
    "",
    "## Risks",
    ...(narrative?.risks.length ? narrative.risks.map((r) => `- ${r}`) : ["- none reported"]),
    "",
    "## Spend",
    `- ${spend.sessions} seat sessions, ${spend.steps} steps, ${k(spend.tokensIn)} tokens in / ${k(spend.tokensOut)} out${
      spend.costUsd !== undefined ? `, $${spend.costUsd.toFixed(2)}` : ""
    }, ${Math.round(spend.wallMs / 1000)} s`,
    `- red oracles: ${spend.redOracles}`,
    "",
    "## Decisions needed",
    ...(facts.openDecisions.length || narrative?.asks.length
      ? [...facts.openDecisions.map((d) => `- ${d}`), ...(narrative?.asks ?? []).map((a) => `- ${a}`)]
      : ["- none"]),
  ].join("\n");
}

export interface StatusReportResult {
  memoId: string;
  markdown: string;
  epicClosed: boolean;
  narrated: boolean;
}

export async function runStatusReport(dep: Department, epicId: string): Promise<StatusReportResult> {
  const facts = await statusFacts(dep, epicId);
  const hoe = seatsWithRole(dep.chart, "head-of-engineering")[0];
  if (!hoe) {
    throw new Error("no Head of Engineering seat");
  }
  const draft = renderStatusReport(facts);
  const session = await dep.runSeat({
    seatId: hoe.seat.id,
    output: "status_report",
    epicId,
    sections: [{ title: "Board and ledger", body: draft }],
    task: `Write the status report for ${epicId} for the CEO: a short summary of what was delivered, the real risks, and any decisions you need. Use only the facts given.`,
  });
  const markdown = renderStatusReport(facts, session.ok ? session.output : undefined);
  const memo: Memo = {
    schemaVersion: ORG_SCHEMA_VERSIONS.memo as 1,
    id: await dep.store.nextId("memo"),
    from: hoe.seat.id,
    to: { kind: "seat", seat: "ceo" },
    subject: `Status: ${facts.epic.title}`.slice(0, 200),
    body: markdown.slice(0, 16_000),
    links: [epicId, ...facts.tickets.map((t) => t.id)].slice(0, 20),
    createdAt: dep.now(),
  };
  await dep.store.put("memo", memo, { actor: hoe.seat.id, reason: "status report" });
  const finished = facts.tickets.length > 0 && facts.tickets.every((t) => t.state === "done" || t.state === "cancelled");
  if (finished && facts.epic.state === "open") {
    await dep.store.put(
      "epic",
      { ...facts.epic, state: "done", updatedAt: Math.max(dep.now(), facts.epic.updatedAt) },
      { actor: hoe.seat.id, reason: "all tickets done" },
    );
  }
  return { memoId: memo.id, markdown, epicClosed: finished, narrated: session.ok };
}
