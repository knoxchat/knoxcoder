import { describe, expect, it } from "vitest";

import {
  artifactKindOf,
  evidencePasses,
  formatOrgId,
  ORG_ROW_SCHEMAS,
  ORG_SCHEMA_VERSIONS,
  parseOrgRow,
  scopePathSchema,
  testReportPassed,
  TICKET_STATES,
  type OrgRow,
  type OrgRowKind,
} from "./types";

const T = 1_764_000_000_000;
const HASH = "a".repeat(64);

const oraclePass = { kind: "test" as const, passed: true, command: "npm test" };

const FIXTURES: { [K in OrgRowKind]: OrgRow<K> } = {
  epic: {
    schemaVersion: 1,
    id: "EP-1",
    title: "Add --json to the CLI",
    intent: "I want machine-readable output from `knox status`.",
    successMetric: "scripts can parse status",
    budget: { tokens: 200_000, costUsd: 5 },
    state: "open",
    createdAt: T,
    updatedAt: T,
  },
  ticket: {
    schemaVersion: 1,
    id: "KX-12",
    epicId: "EP-1",
    type: "feature",
    title: "Add --json flag",
    description: "Print status as JSON when --json is set.",
    acceptance: [
      {
        id: "ac-1",
        text: "`knox status --json` prints valid JSON",
        met: true,
        evidence: { kind: "oracle", oracle: oraclePass },
      },
      { id: "ac-2", text: "Docs mention the flag", met: false },
    ],
    scope: ["src/cli/**", "docs/cli.md"],
    priority: "P2",
    risk: "L1",
    estimate: 3,
    state: "in_progress",
    reporter: "product-manager-1",
    assignee: "engineer-1",
    deps: ["KX-11"],
    createdAt: T,
    updatedAt: T,
  },
  rfc: {
    schemaVersion: 1,
    id: "RFC-2",
    epicId: "EP-1",
    title: "Output format",
    author: "architect-1",
    risk: "L2",
    problem: "Status output is not machine readable.",
    options: [
      { title: "JSON", summary: "One object per run" },
      { title: "NDJSON", summary: "One line per item" },
    ],
    decision: "JSON",
    consequences: "Schema becomes a public contract.",
    interfaces: ["interface StatusJson { ok: boolean }"],
    state: "approved",
    approvals: [{ seat: "head-of-engineering", at: T }],
    adrNumber: 7,
    createdAt: T,
    updatedAt: T,
  },
  changeRequest: {
    schemaVersion: 1,
    id: "CR-3",
    ticketId: "KX-12",
    author: "engineer-1",
    branch: "knox/kx-12-json-flag",
    worktree: "/home/u/.knoxcoder/org/p/wt/KX-12",
    baseCommit: "a3493f99",
    headDiffHash: HASH,
    diffstat: { "src/cli/status.ts": { added: 20, removed: 2 } },
    patchPath: "/home/u/.knoxcoder/org/p/patches/CR-3.patch",
    oracles: [oraclePass],
    state: "open",
    createdAt: T,
    updatedAt: T,
  },
  review: {
    schemaVersion: 1,
    id: "RV-4",
    changeRequestId: "CR-3",
    diffHash: HASH,
    reviewer: "tech-lead-1",
    verdict: "request_changes",
    findings: [
      { file: "src/cli/status.ts", line: 14, severity: "major", message: "Exit code is lost" },
    ],
    createdAt: T,
  },
  testReport: {
    schemaVersion: 1,
    id: "TR-5",
    ticketId: "KX-12",
    changeRequestId: "CR-3",
    seat: "qa-1",
    runs: [{ command: "npm test", oracle: oraclePass, durationMs: 1200 }],
    newTests: ["status --json prints an object"],
    coverageDelta: 0.4,
    createdAt: T,
  },
  memo: {
    schemaVersion: 1,
    id: "MM-6",
    from: "tech-lead-1",
    to: { kind: "team", team: "cli" },
    subject: "Exit codes",
    body: "Keep non-zero exit codes when printing JSON.",
    links: ["KX-12", "RV-4"],
    createdAt: T,
  },
  decision: {
    schemaVersion: 1,
    id: "DR-7",
    from: "head-of-engineering",
    question: "Ship JSON as a stable contract now?",
    options: [
      { id: "stable", label: "Stable now", consequence: "Semver applies" },
      { id: "experimental", label: "Experimental first" },
    ],
    recommendation: "experimental",
    blocking: ["KX-12"],
    state: "answered",
    answer: { optionId: "experimental", at: T },
    createdAt: T,
  },
  handoff: {
    schemaVersion: 1,
    id: "HO-8",
    ticketId: "KX-12",
    from: "engineer-1",
    to: "engineer-2",
    reason: "budget",
    stateOfWork: "Flag parsed; printer half done.",
    nextStep: "Finish printer in src/cli/status.ts",
    gotchas: ["status.ts swallows errors in one branch"],
    workspaceCheckpointId: "cp-123",
    createdAt: T,
  },
  incident: {
    schemaVersion: 1,
    id: "IN-9",
    trigger: "npm test red after landing KX-12",
    severity: "SEV2",
    state: "resolved",
    suspects: ["KX-12"],
    culprit: "KX-12",
    revertCheckpointId: "cp-124",
    timeline: [{ at: T, summary: "build:fail", soulKind: "build:fail" }],
    postmortem: { rootCause: "Missing await", actionItems: ["KX-13"] },
    createdAt: T,
    updatedAt: T,
  },
  standup: {
    schemaVersion: 1,
    id: "SU-10",
    seat: "engineer-1",
    at: T,
    done: ["KX-12 flag parsing"],
    next: ["KX-12 printer"],
    blockers: [],
  },
  ledger: {
    schemaVersion: 1,
    id: "LG-11",
    seat: "engineer-1",
    ticketId: "KX-12",
    epicId: "EP-1",
    model: "claude-sonnet-5-5",
    tokensIn: 12_000,
    tokensOut: 800,
    costUsd: 0.05,
    wallMs: 9_000,
    steps: 4,
    oracle: "pass",
    at: T,
  },
  scopeChange: {
    schemaVersion: 1,
    id: "SC-1",
    ticketId: "KX-12",
    from: "engineer-1",
    paths: ["src/server/flags.ts"],
    reason: "the flag is parsed in the server too",
    state: "split",
    decidedBy: "tech-lead",
    splitTicketId: "KX-13",
    createdAt: T,
    updatedAt: T,
  },
  roadmap: {
    schemaVersion: 1,
    id: "RM-1",
    title: "Q1: faster CLI",
    goal: "Make the CLI start in under 100 ms",
    period: { start: T, end: T + 90 * 86_400_000 },
    milestones: [{ id: "ms-1", title: "Measure" }],
    items: [
      { id: "it-1", milestone: "ms-1", title: "Startup bench", intent: "Add a startup benchmark to src/cli", deps: [] },
      { id: "it-2", milestone: "ms-1", title: "Lazy imports", intent: "Lazy-load commands in src/cli/main.ts", deps: ["it-1"], epicId: "EP-1" },
    ],
    state: "active",
    author: "head-of-engineering",
    createdAt: T,
    updatedAt: T,
  },
  seat: {
    schemaVersion: 1,
    id: "engineer-1",
    role: "engineer",
    team: "cli",
    tier: "mid",
    holder: "agent",
    budgetTokens: 100_000,
    memoryScope: ["project", "team:cli", "role:engineer"],
    status: "working",
  },
  team: {
    schemaVersion: 1,
    id: "cli",
    name: "CLI",
    lead: "tech-lead-1",
    ownedPaths: ["src/cli/**"],
    seats: ["tech-lead-1", "engineer-1", "engineer-2"],
  },
};

function expectReject(kind: OrgRowKind, raw: unknown, message?: RegExp) {
  const result = parseOrgRow(kind, raw);
  expect(result.ok).toBe(false);
  if (!result.ok && message) {
    expect(result.error).toMatch(message);
  }
}

describe("org artifact schemas (ORG-002)", () => {
  it("has a fixture and a version for every row kind", () => {
    expect(Object.keys(FIXTURES).sort()).toEqual(Object.keys(ORG_ROW_SCHEMAS).sort());
    expect(Object.keys(ORG_SCHEMA_VERSIONS).sort()).toEqual(Object.keys(ORG_ROW_SCHEMAS).sort());
  });

  for (const kind of Object.keys(FIXTURES) as OrgRowKind[]) {
    it(`round-trips ${kind} through JSON`, () => {
      const stored = JSON.parse(JSON.stringify(FIXTURES[kind]));
      const parsed = parseOrgRow(kind, stored);
      expect(parsed).toEqual({ ok: true, value: FIXTURES[kind] });
    });

    it(`rejects ${kind} with a different schemaVersion`, () => {
      expectReject(kind, { ...FIXTURES[kind], schemaVersion: ORG_SCHEMA_VERSIONS[kind] + 1 });
      expectReject(kind, { ...FIXTURES[kind], schemaVersion: undefined });
    });
  }

  it("parses every ticket state and rejects unknown ones", () => {
    for (const state of TICKET_STATES) {
      const raw = {
        ...FIXTURES.ticket,
        state,
        blockedBy: state === "blocked" ? ["DR-7"] : undefined,
      };
      expect(parseOrgRow("ticket", raw).ok).toBe(true);
    }
    expectReject("ticket", { ...FIXTURES.ticket, state: "merged" }, /state/);
    expectReject("ticket", { ...FIXTURES.ticket, state: "DONE" });
    expectReject("changeRequest", { ...FIXTURES.changeRequest, state: "merged" });
    expectReject("review", { ...FIXTURES.review, verdict: "lgtm" });
    expectReject("seat", { ...FIXTURES.seat, role: "intern" });
  });

  it("never treats a criterion as met without passing evidence (contract I-2)", () => {
    const [ac1] = FIXTURES.ticket.acceptance;
    const withAc = (ac: unknown) => ({ ...FIXTURES.ticket, acceptance: [ac] });
    expectReject("ticket", withAc({ ...ac1, evidence: undefined }), /passing evidence/);
    expectReject(
      "ticket",
      withAc({ ...ac1, evidence: { kind: "oracle", oracle: { kind: "build", passed: false } } }),
      /passing evidence/,
    );
    expectReject(
      "ticket",
      withAc({ ...ac1, evidence: { kind: "test", name: "x", passed: false } }),
    );
    expect(evidencePasses({ kind: "ceo", at: T })).toBe(true);
  });

  it("enforces ticket single-row invariants", () => {
    expectReject("ticket", { ...FIXTURES.ticket, state: "blocked" }, /blocker/);
    expectReject("ticket", { ...FIXTURES.ticket, deps: ["KX-12"] }, /itself/);
    const dup = FIXTURES.ticket.acceptance[1];
    expectReject("ticket", { ...FIXTURES.ticket, acceptance: [dup, dup] }, /unique/);
    expectReject("ticket", { ...FIXTURES.ticket, estimate: 4 });
    expectReject("ticket", { ...FIXTURES.ticket, deps: ["CR-3"] });
  });

  it("keeps ticket scope inside the workspace (contract I-4)", () => {
    for (const bad of [
      "/etc/passwd",
      "~/.ssh/id_rsa",
      "../outside",
      "src/../../x",
      "C:/Windows",
      "src\\cli",
      "",
    ]) {
      expect(scopePathSchema.safeParse(bad).success, bad).toBe(false);
    }
    for (const good of ["src/**", "README.md", "a/b..c/d", ".github/workflows/*.yml"]) {
      expect(scopePathSchema.safeParse(good).success, good).toBe(true);
    }
  });

  it("refuses RFC self-approval and incomplete approval (contract I-5)", () => {
    const rfc = FIXTURES.rfc;
    expectReject("rfc", { ...rfc, approvals: [{ seat: rfc.author, at: T }] }, /author/);
    expectReject("rfc", { ...rfc, decision: undefined }, /decision/);
    expectReject("rfc", { ...rfc, approvals: [] }, /approval/);
    expectReject("rfc", { ...rfc, state: "superseded" }, /successor/);
    expect(parseOrgRow("rfc", { ...rfc, state: "draft", approvals: [], decision: undefined }).ok).toBe(true);
  });

  it("checks review verdicts against findings", () => {
    expectReject("review", { ...FIXTURES.review, findings: [] }, /finding/);
    const blocker = { ...FIXTURES.review.findings[0], severity: "blocker" };
    expectReject("review", { ...FIXTURES.review, verdict: "approve", findings: [blocker] }, /blocker/);
    expect(parseOrgRow("review", { ...FIXTURES.review, verdict: "approve", findings: [] }).ok).toBe(true);
    expectReject("review", { ...FIXTURES.review, diffHash: "abc" });
  });

  it("keeps decision answers and recommendations inside the options", () => {
    const d = FIXTURES.decision;
    expectReject("decision", { ...d, recommendation: "maybe" }, /recommendation/);
    expectReject("decision", { ...d, answer: { optionId: "maybe", at: T } }, /answer/);
    expectReject("decision", { ...d, answer: undefined }, /answer/);
    expectReject("decision", { ...d, state: "open" }, /answer/);
    expectReject("decision", { ...d, answer: { at: T } });
    expectReject("decision", { ...d, options: [d.options[0]] });
    expect(parseOrgRow("decision", { ...d, state: "open", answer: undefined }).ok).toBe(true);
  });

  it("requires a postmortem to resolve an incident", () => {
    expectReject("incident", { ...FIXTURES.incident, postmortem: undefined }, /postmortem/);
    expect(
      parseOrgRow("incident", { ...FIXTURES.incident, state: "open", postmortem: undefined }).ok,
    ).toBe(true);
  });

  it("reserves the ceo seat for the human", () => {
    expectReject("seat", { ...FIXTURES.seat, id: "ceo" }, /reserved/);
    expectReject("seat", { ...FIXTURES.seat, memoryScope: ["anything"] });
  });

  it("counts a test report as passed only when every run passed", () => {
    expect(testReportPassed(FIXTURES.testReport)).toBe(true);
    expect(testReportPassed({ ...FIXTURES.testReport, runs: [] })).toBe(false);
    expect(
      testReportPassed({
        ...FIXTURES.testReport,
        runs: [...FIXTURES.testReport.runs, { command: "make", oracle: { kind: "build", passed: false } }],
      }),
    ).toBe(false);
  });

  it("formats and classifies typed ids", () => {
    expect(formatOrgId("ticket", 12)).toBe("KX-12");
    expect(artifactKindOf("KX-12")).toBe("ticket");
    expect(artifactKindOf("RFC-2")).toBe("rfc");
    expect(artifactKindOf("KX-0")).toBeUndefined();
    expect(artifactKindOf("ZZ-1")).toBeUndefined();
    expect(artifactKindOf("kx-1")).toBeUndefined();
    expect(() => formatOrgId("ticket", 0)).toThrow(RangeError);
    expect(() => formatOrgId("ticket", 1.5)).toThrow(RangeError);
  });

  it("returns errors instead of throwing on junk", () => {
    for (const junk of [null, undefined, 42, "x", [], {}]) {
      expect(parseOrgRow("ticket", junk).ok).toBe(false);
    }
  });
});
