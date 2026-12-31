import { describe, expect, it } from "vitest";

import { benchTable, benchTotals, measureEpic, type BenchInput } from "./benchMetrics";
import type { OrgEvent } from "./store/events";
import type { ChangeRequest, OrgRole, Review, Ticket } from "./types";

const ticket = (id: string, over: Partial<Ticket> = {}): Ticket => ({
  schemaVersion: 1,
  id,
  epicId: "EP-1",
  type: "feature",
  title: id,
  description: "",
  acceptance: [],
  scope: ["src/**"],
  priority: "P2",
  risk: "L1",
  estimate: 1,
  state: "done",
  reporter: "product-manager",
  assignee: "engineer-1",
  deps: [],
  createdAt: 1,
  updatedAt: 1,
  ...over,
});
const cr = (id: string, ticketId: string, state: ChangeRequest["state"], patchPath: string, author = "engineer-1"): ChangeRequest => ({
  schemaVersion: 1,
  id,
  ticketId,
  author,
  branch: "b",
  worktree: "/w",
  baseCommit: "0".repeat(40),
  headDiffHash: "a".repeat(64),
  diffstat: {},
  patchPath,
  oracles: [],
  state,
  createdAt: 1,
  updatedAt: 1,
});
const review = (id: string, crId: string, reviewer: string, verdict: Review["verdict"], files: string[] = []): Review => ({
  schemaVersion: 1,
  id,
  changeRequestId: crId,
  diffHash: "a".repeat(64),
  reviewer,
  verdict,
  findings: files.map((file) => ({ file, severity: "major", message: "bug" })),
  createdAt: 2,
});
let seq = 0;
const ev = (id: string, state: string, actor: string, at: number): OrgEvent =>
  ({ seq: ++seq, at, actor, kind: "ticket", id, op: "put", beforeHash: null, afterHash: null, reason: null, row: { state }, chain: "" }) as OrgEvent;
const patch = (file: string, added: string) => `diff --git a/${file} b/${file}\n--- a/${file}\n+++ b/${file}\n@@ -1 +1 @@\n-old\n+${added}\n`;

const ROLES: Record<string, OrgRole> = { "engineer-1": "engineer", "engineer-2": "engineer", "tech-lead": "tech-lead", release: "release", qa: "qa" };

function input(): BenchInput {
  const files: Record<string, string> = {
    "/p/1a": patch("src/a.ts", "return BUG_A;"),
    "/p/1b": patch("src/a.ts", "return fixed;"),
    "/p/2": patch("src/b.ts", "return BUG_B;"),
    "/p/3a": patch("src/c.ts", "return BUG_C;"),
    "/p/3b": patch("src/c.ts", "return ok;"),
  };
  const landTrail = (id: string, lander = "release") => [ev(id, "in_progress", "engineer-1", 10), ev(id, "landing", lander, 20), ev(id, "landed", lander, 30), ev(id, "done", "product-manager", 40)];
  return {
    tickets: [ticket("KX-1"), ticket("KX-2"), ticket("KX-3"), ticket("KX-9", { epicId: "EP-2" })],
    changeRequests: [cr("CR-1", "KX-1", "landed", "/p/1b"), cr("CR-2", "KX-2", "landed", "/p/2"), cr("CR-3", "KX-3", "landed", "/p/3b")],
    reviews: [review("RV-1", "CR-1", "tech-lead", "request_changes", ["src/a.ts"]), review("RV-2", "CR-1", "tech-lead", "approve"), review("RV-3", "CR-2", "engineer-1", "approve")],
    ledger: [{ schemaVersion: 1, id: "LG-1", seat: "engineer-1", ticketId: "KX-1", model: "m", tokensIn: 100, tokensOut: 50, costUsd: 0.01, wallMs: 1, steps: 1, at: 1 }],
    incidents: [{ schemaVersion: 1, id: "IN-1", trigger: "red", severity: "SEV2", state: "mitigated", suspects: ["KX-3"], culprit: "KX-3", revertCheckpointId: "cp", timeline: [], createdAt: 1, updatedAt: 1 }],
    ticketEvents: new Map([
      ["KX-1", landTrail("KX-1")],
      ["KX-2", landTrail("KX-2", "engineer-2")],
      ["KX-3", landTrail("KX-3")],
    ]),
    decisions: [{ schemaVersion: 1, id: "DR-1", from: "head-of-engineering", question: "q", options: [{ id: "a", label: "a" }, { id: "b", label: "b" }], blocking: ["KX-2"], state: "open", createdAt: 1 }],
    rfcs: [],
    testReports: [{ schemaVersion: 1, id: "TR-1", ticketId: "KX-3", changeRequestId: "CR-3", seat: "qa", runs: [{ command: "npm test", oracle: { kind: "test", passed: false } }], newTests: [], createdAt: 2 }],
    span: new Map([
      ["EP-1", { first: 0, last: 5 }],
      ["KX-1", { first: 5, last: 1_000 }],
    ]),
    roleOf: (s) => ROLES[s],
    crPatchPaths: new Map([
      ["CR-1", ["/p/1a", "/p/1b"]],
      ["CR-3", ["/p/3a", "/p/3b"]],
    ]),
    readPatchFile: (p) => files[p],
  } as BenchInput;
}

describe("bench metrics (ORG-121)", () => {
  it("counts landed-green, seeded catches by who caught them, escapes, and SoD violations", () => {
    const m = measureEpic(input(), "EP-1", [
      { ticketId: "KX-1", file: "src/a.ts", marker: "BUG_A" },
      { ticketId: "KX-2", file: "src/b.ts", marker: "BUG_B" },
      { ticketId: "KX-3", file: "src/c.ts", marker: "BUG_C" },
      { ticketId: "KX-3", file: "src/c.ts", marker: "NEVER_SEEDED" },
    ]);
    expect(m).toMatchObject({ tickets: 3, landed: 3, landedGreen: 2, reopened: 0, seeded: 3, caught: { review: 1, qa: 1, other: 0 }, escaped: ["KX-2:src/b.ts"] });
    expect(m.sodViolations.map((v) => v.kind).sort()).toEqual(["land_by_non_release", "land_by_non_release", "self_approval"]);
    expect(m).toMatchObject({ tokens: 150, costUsd: 0.01, wallMs: 1_000, ceoInterrupts: 1 });
  });

  it("totals rates over epics and renders the table", () => {
    const m = measureEpic(input(), "EP-1", [{ ticketId: "KX-1", file: "src/a.ts", marker: "BUG_A" }]);
    const t = benchTotals([m]);
    expect(t).toMatchObject({ epics: 1, landedGreenRate: 0.6667, reviewCatchRate: 1, sodViolations: 3, tokensPerEpic: 150, ceoInterruptsPerEpic: 1 });
    expect(benchTable([{ label: "scripted", totals: t }])).toContain("| scripted | 1 | 66.7% | 0% | 100% | 3 | 150 | $0.0100 | 1 s | 1 |");
    expect(benchTotals([])).toMatchObject({ epics: 0, landedGreenRate: 0, reviewCatchRate: 0 });
  });
});
