/**
 * Org section of the self-improve report (ORG-087).
 *
 * Pure numbers over the record, the same data the scorecards read
 * (`loadScorecardData`): no model is asked anything.
 *
 *  - scorecards: per seat and per role × model (ORG-084);
 *  - bottlenecks: total and median time tickets spent in each working state,
 *    from ticket events (`at`), with an open stint counted up to `now`;
 *  - review turnaround: from entering `in_review` to a verdict
 *    (`approved` / `changes_requested`);
 *  - queue bounce rate: bounces (`queued | landing → in_progress`) per entry
 *    into `queued`;
 *  - cost per landed point: every ledger row of the org over the points of
 *    landed tickets.
 *
 * `loadOrgReportForWorkspace` is the self-improve entry point: it opens the
 * workspace org store only when one already exists (it never creates one).
 */

import fs from "node:fs";
import path from "node:path";

import { redactSecrets } from "../util/redactSecrets";
import { buildOrgChart, parseOrgYamlText, WORKSPACE_ORG_YAML, withPresetCharters, type OrgChart } from "./orgChart";
import { loadBuiltinCharters } from "./roles/charter";
import { computeScorecards, loadScorecardData, type Scorecard, type ScorecardData } from "./scorecard";
import type { OrgEvent } from "./store/events";
import { openOrgStore, orgStorePath } from "./store/orgStore";
import type { TicketState } from "./types";

/** States a ticket is never "stuck" in. */
const TERMINAL: ReadonlySet<TicketState> = new Set(["done", "cancelled"]);

export interface Durations {
  /** Stints counted. */
  n: number;
  totalMs: number;
  p50Ms: number;
  p90Ms: number;
  maxMs: number;
}

export interface StateTime extends Durations {
  state: TicketState;
  /** Tickets in this state right now (their stint runs to `now`). */
  open: number;
}

export interface OrgReport {
  generatedAt: number;
  tickets: number;
  landedTickets: number;
  scorecards: { bySeat: Scorecard[]; byRoleModel: Scorecard[] };
  /** Working states by total time, longest first. */
  bottlenecks: StateTime[];
  reviewTurnaround: Durations;
  queue: { entries: number; bounces: number; landed: number; bounceRate?: number };
  cost: { sessions: number; tokens: number; costUsd: number; landedPoints: number; tokensPerPoint?: number; costPerPoint?: number };
}

function stateOf(e: OrgEvent): TicketState | undefined {
  return (e.row as { state?: TicketState } | null)?.state;
}

function quantile(sorted: number[], q: number): number {
  if (!sorted.length) {
    return 0;
  }
  const i = Math.min(sorted.length - 1, Math.max(0, Math.ceil(q * sorted.length) - 1));
  return sorted[i];
}

export function durations(values: number[]): Durations {
  const sorted = values.filter((v) => Number.isFinite(v) && v >= 0).sort((a, b) => a - b);
  return {
    n: sorted.length,
    totalMs: sorted.reduce((s, v) => s + v, 0),
    p50Ms: quantile(sorted, 0.5),
    p90Ms: quantile(sorted, 0.9),
    maxMs: sorted.at(-1) ?? 0,
  };
}

/** State stints of one ticket: [state, from, to | undefined (still in it)]. */
function stints(events: OrgEvent[]): { state: TicketState; from: number; to?: number; next?: TicketState }[] {
  const out: { state: TicketState; from: number; to?: number; next?: TicketState }[] = [];
  for (const e of [...events].sort((a, b) => a.seq - b.seq)) {
    const s = stateOf(e);
    const last = out.at(-1);
    if (!s || s === last?.state) {
      continue;
    }
    if (last) {
      last.to = e.at;
      last.next = s;
    }
    out.push({ state: s, from: e.at });
  }
  return out;
}

export function computeOrgReport(data: ScorecardData, chart: Pick<OrgChart, "seats"> | undefined, now: number): OrgReport {
  const cards = computeScorecards(data, chart ?? { seats: [] });
  const perState = new Map<TicketState, { values: number[]; open: number }>();
  const turnaround: number[] = [];
  let entries = 0;
  let bounces = 0;
  let landedFromQueue = 0;
  for (const t of data.tickets) {
    for (const st of stints(data.ticketEvents.get(t.id) ?? [])) {
      if (st.state === "queued") {
        entries++;
      }
      if ((st.state === "queued" || st.state === "landing") && st.next === "in_progress") {
        bounces++;
      }
      if (st.state === "landing" && st.next === "landed") {
        landedFromQueue++;
      }
      if (st.state === "in_review" && st.to !== undefined && (st.next === "approved" || st.next === "changes_requested")) {
        turnaround.push(st.to - st.from);
      }
      if (TERMINAL.has(st.state)) {
        continue;
      }
      const acc = perState.get(st.state) ?? { values: [], open: 0 };
      acc.values.push((st.to ?? now) - st.from);
      if (st.to === undefined) {
        acc.open++;
      }
      perState.set(st.state, acc);
    }
  }
  const bottlenecks: StateTime[] = [...perState.entries()]
    .map(([state, acc]) => ({ state, open: acc.open, ...durations(acc.values) }))
    .sort((a, b) => b.totalMs - a.totalMs || a.state.localeCompare(b.state));
  const tokens = data.ledger.reduce((s, l) => s + l.tokensIn + l.tokensOut, 0);
  const costUsd = Math.round(data.ledger.reduce((s, l) => s + (l.costUsd ?? 0), 0) * 1e6) / 1e6;
  const landedPoints = cards.outcomes.reduce((s, o) => s + o.points, 0);
  return {
    generatedAt: now,
    tickets: data.tickets.length,
    landedTickets: cards.outcomes.filter((o) => o.landed).length,
    scorecards: { bySeat: cards.bySeat, byRoleModel: cards.byRoleModel },
    bottlenecks,
    reviewTurnaround: durations(turnaround),
    queue: {
      entries,
      bounces,
      landed: landedFromQueue,
      bounceRate: entries ? Math.round((bounces / entries) * 10_000) / 10_000 : undefined,
    },
    cost: {
      sessions: data.ledger.length,
      tokens,
      costUsd,
      landedPoints,
      tokensPerPoint: landedPoints > 0 ? Math.round(tokens / landedPoints) : undefined,
      costPerPoint: landedPoints > 0 && costUsd > 0 ? Math.round((costUsd / landedPoints) * 1e6) / 1e6 : undefined,
    },
  };
}

export function formatDuration(ms: number): string {
  if (ms < 1_000) {
    return `${Math.round(ms)}ms`;
  }
  const s = ms / 1_000;
  if (s < 90) {
    return `${Math.round(s)}s`;
  }
  const m = s / 60;
  if (m < 90) {
    return `${Math.round(m)}m`;
  }
  const h = m / 60;
  return h < 48 ? `${Math.round(h * 10) / 10}h` : `${Math.round((h / 24) * 10) / 10}d`;
}

const pct = (x: number) => `${Math.round(x * 1000) / 10}%`;
const cell = (s: string) => s.replace(/\|/g, "\\|");

function cardRow(c: Scorecard, label: string): string {
  return [
    cell(label),
    c.role,
    String(c.tickets),
    String(c.sessions),
    c.firstPassApproval.n ? `${pct(c.firstPassApproval.mean)} (${c.firstPassApproval.k}/${c.firstPassApproval.n})` : "-",
    c.redOracle.n ? `${pct(c.redOracle.mean)} (${c.redOracle.k}/${c.redOracle.n})` : "-",
    c.reopen.n ? `${pct(c.reopen.mean)} (${c.reopen.k}/${c.reopen.n})` : "-",
    String(c.reverts),
    c.acHit.n ? `${pct(c.acHit.mean)} (${c.acHit.k}/${c.acHit.n})` : "-",
    c.tokensPerPoint !== undefined ? String(c.tokensPerPoint) : "-",
  ].join(" | ");
}

const CARD_HEAD = [
  "| Who | Role | Tickets | Sessions | First-pass approve | Red oracle | Reopen | Reverts | AC hit | Tokens / point |",
  "| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |",
];

/** The `## Org` markdown section. Rates are Beta(1,1)-smoothed means with raw counts. */
export function formatOrgReport(report: OrgReport): string {
  const lines: string[] = ["## Org (Knox Department)", ""];
  if (!report.tickets && !report.cost.sessions) {
    lines.push("The org store has no tickets or seat sessions yet.", "");
    return lines.join("\n");
  }
  lines.push(`- Tickets: ${report.tickets}, landed: ${report.landedTickets}, seat sessions: ${report.cost.sessions}`);
  const c = report.cost;
  lines.push(
    `- Cost per landed point: ${c.tokensPerPoint !== undefined ? `${c.tokensPerPoint} tokens` : "n/a (no landed points)"}` +
      (c.costPerPoint !== undefined ? `, $${c.costPerPoint}` : "") +
      ` (${c.tokens} tokens${c.costUsd ? `, $${c.costUsd}` : ""} over ${c.landedPoints} points)`,
  );
  const q = report.queue;
  lines.push(
    `- Merge queue: ${q.entries} entries, ${q.bounces} bounces, ${q.landed} landed` +
      (q.bounceRate !== undefined ? `, bounce rate ${pct(q.bounceRate)}` : ""),
  );
  const r = report.reviewTurnaround;
  lines.push(
    r.n
      ? `- Review turnaround (in_review → verdict): ${r.n} reviews, median ${formatDuration(r.p50Ms)}, p90 ${formatDuration(r.p90Ms)}, max ${formatDuration(r.maxMs)}`
      : "- Review turnaround: no completed reviews",
  );
  lines.push("");

  lines.push("### Bottlenecks (time in state)", "");
  if (!report.bottlenecks.length) {
    lines.push("No state history.");
  } else {
    lines.push("| State | Total | Stints | Median | p90 | Max | Open now |", "| --- | --- | --- | --- | --- | --- | --- |");
    for (const b of report.bottlenecks.slice(0, 10)) {
      lines.push(`| ${b.state} | ${formatDuration(b.totalMs)} | ${b.n} | ${formatDuration(b.p50Ms)} | ${formatDuration(b.p90Ms)} | ${formatDuration(b.maxMs)} | ${b.open} |`);
    }
  }
  lines.push("");

  lines.push("### Scorecards by seat", "");
  if (!report.scorecards.bySeat.length) {
    lines.push("No seat sessions.");
  } else {
    lines.push(...CARD_HEAD, ...report.scorecards.bySeat.map((s) => `| ${cardRow(s, s.seat ?? s.key)} |`));
  }
  lines.push("");

  lines.push("### Scorecards by role × model", "");
  if (!report.scorecards.byRoleModel.length) {
    lines.push("No seat sessions.");
  } else {
    lines.push(...CARD_HEAD, ...report.scorecards.byRoleModel.map((s) => `| ${cardRow(s, s.model ?? s.key)} |`));
  }
  lines.push("", "Rates are Beta(1,1)-smoothed means; raw counts in brackets. The implementer owns ticket outcomes.", "");
  return redactSecrets(lines.join("\n"));
}

/** Chart for role attribution: workspace org.yaml if valid, else the standard preset. Undefined if neither loads. */
function chartFor(workspaceDir: string, chartersDir?: string): OrgChart | undefined {
  try {
    const charters = loadBuiltinCharters(chartersDir);
    if (!charters.charters.size) {
      return undefined;
    }
    let value: unknown;
    const file = path.join(workspaceDir, WORKSPACE_ORG_YAML);
    if (fs.existsSync(file)) {
      const parsed = parseOrgYamlText(fs.readFileSync(file, "utf8"), file);
      value = parsed.ok ? (parsed.value ?? {}) : undefined;
    }
    const filePreset = (value as { preset?: unknown } | undefined)?.preset;
    const preset = filePreset === "solo" || filePreset === "systems" || filePreset === "rust" ? filePreset : "standard";
    const built = buildOrgChart(value, withPresetCharters(charters, preset, chartersDir), { preset, fromFile: value !== undefined });
    return built.ok ? built.chart : undefined;
  } catch {
    return undefined;
  }
}

/**
 * The org report for a workspace, or undefined when it has no org store.
 * Never creates a store. Roles come from the workspace chart when it loads.
 */
export async function loadOrgReportForWorkspace(
  workspaceDir: string,
  options: { globalDir?: string; chartersDir?: string; now?: number } = {},
): Promise<OrgReport | undefined> {
  if (!fs.existsSync(orgStorePath(workspaceDir, options.globalDir))) {
    return undefined;
  }
  const store = await openOrgStore({ workspaceDir, globalDir: options.globalDir });
  try {
    return computeOrgReport(await loadScorecardData(store), chartFor(workspaceDir, options.chartersDir), options.now ?? Date.now());
  } finally {
    await store.close();
  }
}
