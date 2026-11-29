import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { describe, expect, it } from "vitest";

import { buildSelfAnalysisReport } from "../context/memory/selfImprove/selfAnalysis";
import { buildOrgChart } from "./orgChart";
import { computeOrgReport, durations, formatDuration, formatOrgReport, loadOrgReportForWorkspace } from "./orgReport";
import { loadBuiltinCharters } from "./roles/charter";
import type { ScorecardData } from "./scorecard";
import type { OrgEvent } from "./store/events";
import { openOrgStore, orgStorePath } from "./store/orgStore";
import type { ChangeRequest, LedgerEntry, Review, Ticket, TicketState } from "./types";

const built = buildOrgChart(undefined, loadBuiltinCharters(), { preset: "standard" });
if (!built.ok) {
  throw new Error("chart");
}
const chart = built.chart;

const MIN = 60_000;
/** [state, minute it was entered] */
const trail = (id: string, steps: [TicketState, number][]): OrgEvent[] =>
  steps.map(([s, at], i) => ({ seq: i + 1, at: at * MIN, kind: "ticket", id, row: { state: s } }) as unknown as OrgEvent);
const ticket = (n: number, state: TicketState): Ticket =>
  ({ id: `KX-${n}`, state, estimate: 3, assignee: "engineer-1", acceptance: [{ id: "ac-1", text: "a", met: state === "done" }] }) as Ticket;
const session = (n: number, seat: string, ticketId: string, oracle?: LedgerEntry["oracle"]): LedgerEntry =>
  ({ id: `LG-${n}`, seat, ticketId, model: "m", tokensIn: 600, tokensOut: 0, costUsd: 0.02, wallMs: 1, steps: 1, oracle, at: n }) as LedgerEntry;

function data(): ScorecardData {
  return {
    tickets: [ticket(1, "done"), ticket(2, "done"), ticket(3, "in_review")],
    changeRequests: [1, 2, 3].map((n) => ({ id: `CR-${n}`, ticketId: `KX-${n}`, author: "engineer-1", createdAt: n }) as ChangeRequest),
    reviews: [
      { id: "RV-1", changeRequestId: "CR-1", verdict: "approve", createdAt: 1 } as Review,
      { id: "RV-2", changeRequestId: "CR-2", verdict: "request_changes", createdAt: 2 } as Review,
      { id: "RV-3", changeRequestId: "CR-2", verdict: "approve", createdAt: 3 } as Review,
    ],
    ledger: [session(1, "engineer-1", "KX-1", "pass"), session(2, "engineer-1", "KX-2", "fail"), session(3, "engineer-1", "KX-2", "pass"), session(4, "tech-lead", "KX-1")],
    incidents: [],
    ticketEvents: new Map([
      // in_review 10 min, queued 5, landed 1.
      ["KX-1", trail("KX-1", [["ready", 0], ["in_progress", 0], ["in_review", 10], ["approved", 20], ["queued", 21], ["landing", 26], ["landed", 27], ["done", 28]])],
      // Two review stints (4 and 2 min) and one queue bounce.
      [
        "KX-2",
        trail("KX-2", [
          ["ready", 0], ["in_progress", 1], ["in_review", 5], ["changes_requested", 9], ["in_progress", 9], ["in_review", 12],
          ["approved", 14], ["queued", 15], ["in_progress", 18], ["in_review", 20], ["approved", 22], ["queued", 23], ["landing", 24], ["landed", 25], ["done", 30],
        ]),
      ],
      // Still in review: an open stint counts up to now (minute 100).
      ["KX-3", trail("KX-3", [["ready", 0], ["in_progress", 50], ["in_review", 60]])],
    ]),
  };
}

describe("org report (ORG-087)", () => {
  it("computes bottlenecks, review turnaround, queue bounces, and cost per landed point", () => {
    const r = computeOrgReport(data(), chart, 100 * MIN);
    expect(r).toMatchObject({ tickets: 3, landedTickets: 2 });
    // in_review: 10 + 4 + 2 + 2 + 40 (open) = 58 min, the longest working state.
    expect(r.bottlenecks[0]).toMatchObject({ state: "in_review", n: 5, totalMs: 58 * MIN, open: 1, maxMs: 40 * MIN });
    expect(r.bottlenecks.find((b) => b.state === "done")).toBeUndefined();
    // Only closed stints that ended in a verdict.
    expect(r.reviewTurnaround).toMatchObject({ n: 4, totalMs: 18 * MIN, p50Ms: 2 * MIN, maxMs: 10 * MIN });
    expect(r.queue).toEqual({ entries: 3, bounces: 1, landed: 2, bounceRate: 0.3333 });
    expect(r.cost).toEqual({ sessions: 4, tokens: 2400, costUsd: 0.08, landedPoints: 6, tokensPerPoint: 400, costPerPoint: 0.013333 });
    expect(r.scorecards.bySeat.find((c) => c.seat === "engineer-1")).toMatchObject({ role: "engineer", firstPassApproval: { k: 1, n: 2 } });
  });

  it("formats a markdown section, and the self-improve report includes it", () => {
    const md = formatOrgReport(computeOrgReport(data(), chart, 100 * MIN));
    expect(md).toContain("## Org (Knox Department)");
    expect(md).toContain("bounce rate 33.3%");
    expect(md).toContain("| in_review | 58m | 5 |");
    expect(md).toContain("400 tokens");
    expect(md).toMatch(/\| engineer-1 \| engineer \| 3 \| 3 \|/);
    const health = { projectName: "p", generatedAt: "now", dependencies: { runtime: 0, dev: 0 }, testRuns: [], commitChurn: [], markers: [], scannedFiles: 0, scannedLines: 0, observedIssues: [] };
    const report = computeOrgReport(data(), chart, 100 * MIN);
    expect(buildSelfAnalysisReport(health, { org: report })).toContain("### Bottlenecks (time in state)");
    expect(buildSelfAnalysisReport(health, {})).toContain("No org store for this workspace");
    expect(formatOrgReport(computeOrgReport({ ...data(), tickets: [], ledger: [], ticketEvents: new Map() }, undefined, 0))).toContain("no tickets or seat sessions yet");
  });

  it("has stable duration helpers", () => {
    expect(durations([3, 1, 2, -1, Number.NaN])).toEqual({ n: 3, totalMs: 6, p50Ms: 2, p90Ms: 3, maxMs: 3 });
    expect(durations([])).toEqual({ n: 0, totalMs: 0, p50Ms: 0, p90Ms: 0, maxMs: 0 });
    expect([formatDuration(500), formatDuration(30_000), formatDuration(30 * MIN), formatDuration(3 * 60 * MIN), formatDuration(72 * 60 * MIN)]).toEqual(["500ms", "30s", "30m", "3h", "3d"]);
  });

  it("never creates a store, and reads an existing one", async () => {
    const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "knox-org-report-"));
    try {
      const ws = path.join(tmp, "ws");
      fs.mkdirSync(ws);
      expect(await loadOrgReportForWorkspace(ws, { globalDir: tmp })).toBeUndefined();
      expect(fs.existsSync(orgStorePath(ws, tmp))).toBe(false);
      const store = await openOrgStore({ workspaceDir: ws, globalDir: tmp, now: () => 1 });
      const t = { schemaVersion: 1, id: "KX-1", type: "feature", title: "t", description: "", acceptance: [], scope: ["a"], priority: "P2", risk: "L1", state: "ready", reporter: "product-manager", deps: [], createdAt: 1, updatedAt: 1 } as Ticket;
      await store.put("ticket", t, { actor: "engineering-manager" });
      await store.close();
      const report = await loadOrgReportForWorkspace(ws, { globalDir: tmp, now: 1 });
      expect(report).toMatchObject({ tickets: 1, bottlenecks: [{ state: "ready", open: 1 }] });
    } finally {
      fs.rmSync(tmp, { recursive: true, force: true });
    }
  });
});
