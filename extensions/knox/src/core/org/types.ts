/**
 * Knox Department artifacts (ORG-002).
 *
 * Zod schemas for every row the org store keeps: Epic, Ticket, RFC (ADR when
 * approved), ChangeRequest, Review, TestReport, Memo, DecisionRequest,
 * Handoff, Incident, StandupEntry, LedgerEntry, Seat, Team.
 *
 * Rules (docs/org/contract.md):
 *  - Each row type carries its own `schemaVersion` (`ORG_SCHEMA_VERSIONS`).
 *    A row with an unknown version is rejected here; migration is the
 *    store's job (ORG-003), not the parser's.
 *  - States and enums are closed sets. An unknown state never parses.
 *  - Only single-row invariants live here (an acceptance criterion marked
 *    met needs evidence, an RFC author cannot approve it, scope paths stay
 *    inside the workspace). Cross-row guards (review diff hash vs change
 *    request head, author ≠ reviewer) are workflow guards (ORG-023).
 *  - Absent evidence means "not verified", never "passed" (contract I-2).
 *
 * Ids are `<PREFIX>-<n>` (`KX-12`, `CR-3`). The store hands out `n` per
 * project; the prefix names the kind, so a bare id is a typed reference.
 */

import { z } from "zod";

import type { SoulOracle } from "../context/soul/oracleVerdict.js";

// ---------------------------------------------------------------------------
// Ids and references

export const ORG_ID_PREFIXES = {
  epic: "EP",
  ticket: "KX",
  rfc: "RFC",
  changeRequest: "CR",
  review: "RV",
  testReport: "TR",
  memo: "MM",
  decision: "DR",
  handoff: "HO",
  incident: "IN",
  standup: "SU",
  ledger: "LG",
  scopeChange: "SC",
  roadmap: "RM",
} as const;

export type OrgArtifactKind = keyof typeof ORG_ID_PREFIXES;

const PREFIX_TO_KIND = new Map<string, OrgArtifactKind>(
  (Object.entries(ORG_ID_PREFIXES) as [OrgArtifactKind, string][]).map(
    ([kind, prefix]) => [prefix, kind],
  ),
);

const ARTIFACT_ID_RE = /^([A-Z]{2,3})-([1-9]\d{0,8})$/;

export function formatOrgId(kind: OrgArtifactKind, n: number): string {
  if (!Number.isSafeInteger(n) || n < 1 || n > 999_999_999) {
    throw new RangeError(`org id number out of range: ${n}`);
  }
  return `${ORG_ID_PREFIXES[kind]}-${n}`;
}

/** Kind named by an artifact id, or undefined for anything else. */
export function artifactKindOf(id: string): OrgArtifactKind | undefined {
  const match = ARTIFACT_ID_RE.exec(id);
  return match ? PREFIX_TO_KIND.get(match[1]) : undefined;
}

function idOf(kind: OrgArtifactKind) {
  const prefix = ORG_ID_PREFIXES[kind];
  return z
    .string()
    .regex(new RegExp(`^${prefix}-[1-9]\\d{0,8}$`), `expected ${prefix}-<n>`);
}

export const epicIdSchema = idOf("epic");
export const ticketIdSchema = idOf("ticket");
export const rfcIdSchema = idOf("rfc");
export const changeRequestIdSchema = idOf("changeRequest");
export const reviewIdSchema = idOf("review");
export const testReportIdSchema = idOf("testReport");
export const memoIdSchema = idOf("memo");
export const decisionIdSchema = idOf("decision");
export const handoffIdSchema = idOf("handoff");
export const incidentIdSchema = idOf("incident");
export const standupIdSchema = idOf("standup");
export const ledgerIdSchema = idOf("ledger");
export const scopeChangeIdSchema = idOf("scopeChange");
export const roadmapIdSchema = idOf("roadmap");

/** Any artifact id (typed by its prefix). */
export const artifactRefSchema = z
  .string()
  .refine((id) => artifactKindOf(id) !== undefined, "unknown artifact id");

/** The human product owner. Never a staffed agent seat. */
export const CEO_SEAT_ID = "ceo";

const SLUG_RE = /^[a-z][a-z0-9-]{0,47}$/;
export const seatIdSchema = z.string().regex(SLUG_RE, "expected a seat slug");
export const teamIdSchema = z.string().regex(SLUG_RE, "expected a team slug");
/** ORG-141: a workspace root the org spans (the first root is the primary repo). */
export const repoIdSchema = z.string().regex(SLUG_RE, "expected a repo slug");

/** Epoch milliseconds. */
const timestampSchema = z.number().int().nonnegative();

const text = (max: number) => z.string().max(max);
const line = (max = 200) => z.string().trim().min(1).max(max);

/** Lowercase hex digest (sha-256 = 64). */
const diffHashSchema = z.string().regex(/^[0-9a-f]{64}$/, "expected sha-256 hex");
const commitSchema = z.string().regex(/^[0-9a-f]{7,64}$/, "expected a commit id");

/**
 * Workspace-relative path or glob. Rejects absolute paths, drive letters,
 * `~`, backslashes, and `..` segments so a ticket scope can never name a
 * path outside the workspace (contract I-4; policy re-checks at write time).
 */
export const scopePathSchema = z
  .string()
  .min(1)
  .max(512)
  .refine(
    (p) =>
      !p.startsWith("/") &&
      !p.startsWith("~") &&
      !/^[a-zA-Z]:/.test(p) &&
      !p.includes("\\") &&
      !p.includes("\0") &&
      !p.split("/").includes(".."),
    "scope must be a workspace-relative path without ..",
  );

// ---------------------------------------------------------------------------
// Shared enums

export const ORG_ROLES = [
  "head-of-engineering",
  "product-manager",
  "architect",
  "engineering-manager",
  "tech-lead",
  "engineer",
  "qa",
  "security",
  "release",
  "sre",
  "writer",
  "librarian",
  "scout",
] as const;
export const orgRoleSchema = z.enum(ORG_ROLES);
export type OrgRole = z.infer<typeof orgRoleSchema>;

/** Model tier: follows TaskRouter easy / medium / hard. */
export const SEAT_TIERS = ["low", "mid", "top"] as const;
export const seatTierSchema = z.enum(SEAT_TIERS);
export type SeatTier = z.infer<typeof seatTierSchema>;

export const RISK_LEVELS = ["L0", "L1", "L2", "L3"] as const;
export const riskLevelSchema = z.enum(RISK_LEVELS);
export type RiskLevel = z.infer<typeof riskLevelSchema>;

export const PRIORITIES = ["P0", "P1", "P2", "P3"] as const;
export const prioritySchema = z.enum(PRIORITIES);

export const TICKET_TYPES = [
  "feature",
  "bug",
  "chore",
  "spike",
  "test",
  "docs",
  "incident",
  "contract",
] as const;
export const ticketTypeSchema = z.enum(TICKET_TYPES);

/** Ticket lifecycle. Transitions are guarded in workflow.ts (ORG-023). */
export const TICKET_STATES = [
  "intake",
  "triaged",
  "needs_design",
  "design_review",
  "ready",
  "in_progress",
  "in_review",
  "changes_requested",
  "approved",
  "qa",
  "security_review",
  "queued",
  "landing",
  "landed",
  "accepted",
  "done",
  "blocked",
  "cancelled",
  "escalated",
] as const;
export const ticketStateSchema = z.enum(TICKET_STATES);
export type TicketState = z.infer<typeof ticketStateSchema>;

/** Fibonacci story points. */
export const ESTIMATE_POINTS = [1, 2, 3, 5, 8, 13] as const;
const estimateSchema = z.literal(ESTIMATE_POINTS);

// ---------------------------------------------------------------------------
// Evidence

/** Mirror of `SoulOracle`; the annotation keeps the two in sync at compile time. */
export const soulOracleSchema: z.ZodType<SoulOracle> = z.object({
  kind: z.enum(["build", "test", "lsp", "user"]),
  passed: z.boolean(),
  command: z.string().max(2_000).optional(),
  signature: z.string().max(2_000).optional(),
});

export const evidenceSchema = z.discriminatedUnion("kind", [
  z.object({ kind: z.literal("oracle"), oracle: soulOracleSchema }),
  z.object({ kind: z.literal("test"), name: line(500), passed: z.boolean() }),
  z.object({ kind: z.literal("ceo"), at: timestampSchema }),
]);
export type Evidence = z.infer<typeof evidenceSchema>;

/** Evidence that actually shows a pass. A failing oracle is evidence, not a pass. */
export function evidencePasses(evidence: Evidence): boolean {
  switch (evidence.kind) {
    case "oracle":
      return evidence.oracle.passed;
    case "test":
      return evidence.passed;
    case "ceo":
      return true;
  }
}

export const acceptanceCriterionSchema = z
  .object({
    id: z.string().regex(/^ac-[1-9]\d{0,3}$/),
    text: line(500),
    met: z.boolean(),
    evidence: evidenceSchema.optional(),
  })
  .superRefine((ac, ctx) => {
    if (ac.met && (!ac.evidence || !evidencePasses(ac.evidence))) {
      ctx.addIssue({
        code: "custom",
        path: ["evidence"],
        message: "a met criterion needs passing evidence",
      });
    }
  });
export type AcceptanceCriterion = z.infer<typeof acceptanceCriterionSchema>;

const budgetSchema = z.object({
  tokens: z.number().int().positive().optional(),
  costUsd: z.number().positive().optional(),
});

// ---------------------------------------------------------------------------
// Artifacts

export const epicSchema = z.object({
  schemaVersion: z.literal(1),
  id: epicIdSchema,
  title: line(),
  /** The CEO's request, quoted. */
  intent: text(8_000).min(1),
  successMetric: text(1_000).optional(),
  budget: budgetSchema.optional(),
  state: z.enum(["open", "paused", "done", "cancelled"]),
  createdAt: timestampSchema,
  updatedAt: timestampSchema,
});
export type Epic = z.infer<typeof epicSchema>;

export const ticketSchema = z
  .object({
    schemaVersion: z.literal(1),
    id: ticketIdSchema,
    epicId: epicIdSchema.optional(),
    type: ticketTypeSchema,
    title: line(),
    description: text(16_000),
    acceptance: z.array(acceptanceCriterionSchema).max(50),
    scope: z.array(scopePathSchema).max(100),
    priority: prioritySchema,
    risk: riskLevelSchema,
    estimate: estimateSchema.optional(),
    state: ticketStateSchema,
    reporter: seatIdSchema,
    assignee: seatIdSchema.optional(),
    deps: z.array(ticketIdSchema).max(50),
    blockedBy: z.array(artifactRefSchema).max(20).optional(),
    /** ORG-141: the repo the scope is relative to. Absent = the primary repo. */
    repo: repoIdSchema.optional(),
    /** ORG-141: tickets in other repos that land together with this one (linked landing). */
    linked: z.array(ticketIdSchema).max(10).optional(),
    createdAt: timestampSchema,
    updatedAt: timestampSchema,
  })
  .superRefine((t, ctx) => {
    if (t.state === "blocked" && !t.blockedBy?.length) {
      ctx.addIssue({
        code: "custom",
        path: ["blockedBy"],
        message: "a blocked ticket names its blocker",
      });
    }
    if (t.linked?.includes(t.id)) {
      ctx.addIssue({ code: "custom", path: ["linked"], message: "a ticket cannot be linked to itself" });
    }
    if (t.deps.includes(t.id)) {
      ctx.addIssue({
        code: "custom",
        path: ["deps"],
        message: "a ticket cannot depend on itself",
      });
    }
    const ids = t.acceptance.map((ac) => ac.id);
    if (new Set(ids).size !== ids.length) {
      ctx.addIssue({
        code: "custom",
        path: ["acceptance"],
        message: "acceptance criterion ids must be unique",
      });
    }
  });
export type Ticket = z.infer<typeof ticketSchema>;

const approvalSchema = z.object({ seat: seatIdSchema, at: timestampSchema });

/** Design record. An approved RFC is mirrored as an ADR (`adrNumber`). */
export const rfcSchema = z
  .object({
    schemaVersion: z.literal(1),
    id: rfcIdSchema,
    epicId: epicIdSchema.optional(),
    ticketId: ticketIdSchema.optional(),
    title: line(),
    author: seatIdSchema,
    risk: riskLevelSchema,
    problem: text(16_000).min(1),
    options: z
      .array(z.object({ title: line(), summary: text(4_000) }))
      .min(1)
      .max(8),
    decision: text(8_000).optional(),
    consequences: text(8_000).optional(),
    /** Interface signatures or file paths of contract stubs. */
    interfaces: z.array(text(2_000)).max(50).optional(),
    state: z.enum(["draft", "in_review", "approved", "rejected", "superseded"]),
    approvals: z.array(approvalSchema).max(10),
    adrNumber: z.number().int().positive().optional(),
    supersededBy: rfcIdSchema.optional(),
    createdAt: timestampSchema,
    updatedAt: timestampSchema,
  })
  .superRefine((r, ctx) => {
    if (r.approvals.some((a) => a.seat === r.author)) {
      ctx.addIssue({
        code: "custom",
        path: ["approvals"],
        message: "the author cannot approve their own RFC",
      });
    }
    if (r.state === "approved" && (!r.decision || r.approvals.length === 0)) {
      ctx.addIssue({
        code: "custom",
        path: ["state"],
        message: "an approved RFC needs a decision and an approval",
      });
    }
    if (r.state === "superseded" && !r.supersededBy) {
      ctx.addIssue({
        code: "custom",
        path: ["supersededBy"],
        message: "a superseded RFC names its successor",
      });
    }
  });
export type Rfc = z.infer<typeof rfcSchema>;

const diffstatEntrySchema = z.object({
  added: z.number().int().nonnegative(),
  removed: z.number().int().nonnegative(),
});

/** Local pull request: a ticket's patch from its worktree. */
export const changeRequestSchema = z.object({
  schemaVersion: z.literal(1),
  id: changeRequestIdSchema,
  ticketId: ticketIdSchema,
  author: seatIdSchema,
  branch: line(255),
  worktree: line(4_096),
  baseCommit: commitSchema,
  /** ORG-190: `baseCommit` is a tree manifest. Absent = a git commit. */
  source: z.enum(["git", "checkpoint"]).optional(),
  /** sha-256 of the current patch. Reviews bind to this (contract I-5). */
  headDiffHash: diffHashSchema,
  diffstat: z.record(scopePathSchema, diffstatEntrySchema),
  patchPath: text(4_096).optional(),
  oracles: z.array(soulOracleSchema).max(20),
  /** ORG-187: the verified recipe replayed into the worktree, when the change came from one. */
  recipeId: z.string().max(128).optional(),
  /** ORG-193: the round this head is. */
  round: z.number().int().positive().optional(),
  /** ORG-196: 2 after the ticket was started over. */
  attempt: z.number().int().positive().max(2).optional(),
  state: z.enum([
    "open",
    "changes_requested",
    "approved",
    "queued",
    "landed",
    "bounced",
    "abandoned",
  ]),
  createdAt: timestampSchema,
  updatedAt: timestampSchema,
});
export type ChangeRequest = z.infer<typeof changeRequestSchema>;

export const findingSchema = z.object({
  file: scopePathSchema,
  line: z.number().int().positive().optional(),
  severity: z.enum(["blocker", "major", "minor", "nit"]),
  message: line(4_000),
});

export const reviewSchema = z
  .object({
    schemaVersion: z.literal(1),
    id: reviewIdSchema,
    changeRequestId: changeRequestIdSchema,
    /** The CR head this review read. A new head voids the verdict. */
    diffHash: diffHashSchema,
    reviewer: seatIdSchema,
    verdict: z.enum(["approve", "request_changes", "comment"]),
    findings: z.array(findingSchema).max(200),
    createdAt: timestampSchema,
  })
  .superRefine((r, ctx) => {
    if (r.verdict === "request_changes" && r.findings.length === 0) {
      ctx.addIssue({
        code: "custom",
        path: ["findings"],
        message: "request_changes needs at least one finding",
      });
    }
    if (r.verdict === "approve" && r.findings.some((f) => f.severity === "blocker")) {
      ctx.addIssue({
        code: "custom",
        path: ["verdict"],
        message: "cannot approve with a blocker finding",
      });
    }
  });
export type Review = z.infer<typeof reviewSchema>;

export const testReportSchema = z.object({
  schemaVersion: z.literal(1),
  id: testReportIdSchema,
  ticketId: ticketIdSchema,
  changeRequestId: changeRequestIdSchema.optional(),
  /**
   * The change request head these runs tested. Like a review, a report on an
   * older head says nothing about the current one (ORG-023 guards compare it).
   * Optional so v1 rows written before ORG-028 still parse; such a report
   * never satisfies a guard.
   */
  diffHash: diffHashSchema.optional(),
  seat: seatIdSchema,
  runs: z
    .array(
      z.object({
        command: line(2_000),
        oracle: soulOracleSchema,
        durationMs: z.number().int().nonnegative().optional(),
      }),
    )
    .max(50),
  newTests: z.array(line(500)).max(200),
  /**
   * The QA seat's reasons when it rejected the change. A rejection can only
   * send the change back; it never makes a red run pass (contract I-2).
   */
  rejected: z.array(line(500)).min(1).max(20).optional(),
  coverageDelta: z.number().min(-100).max(100).optional(),
  createdAt: timestampSchema,
});
export type TestReport = z.infer<typeof testReportSchema>;

/** True only when at least one run happened and every run passed. */
export function testReportPassed(report: TestReport): boolean {
  return report.runs.length > 0 && report.runs.every((r) => r.oracle.passed);
}

export const memoSchema = z.object({
  schemaVersion: z.literal(1),
  id: memoIdSchema,
  from: seatIdSchema,
  to: z.discriminatedUnion("kind", [
    z.object({ kind: z.literal("seat"), seat: seatIdSchema }),
    z.object({ kind: z.literal("team"), team: teamIdSchema }),
  ]),
  subject: line(),
  body: text(16_000),
  links: z.array(artifactRefSchema).max(20),
  createdAt: timestampSchema,
});
export type Memo = z.infer<typeof memoSchema>;

/** Proposals a decision can carry (see `org/decisionEffects.ts`). */
export const DECISION_EFFECT_KINDS = ["skill.promote", "charter.change", "release.tag", "seat.hire", "org.change", "budget.extend", "roadmap.adopt", "pr.mirror"] as const;
export type DecisionEffectKind = (typeof DECISION_EFFECT_KINDS)[number];

export const decisionRequestSchema = z
  .object({
    schemaVersion: z.literal(1),
    id: decisionIdSchema,
    from: seatIdSchema,
    question: line(2_000),
    options: z
      .array(
        z.object({
          id: z.string().regex(/^[a-z0-9][a-z0-9-]{0,31}$/),
          label: line(),
          consequence: text(2_000).optional(),
        }),
      )
      .min(2)
      .max(6),
    recommendation: z.string().optional(),
    deadline: timestampSchema.optional(),
    blocking: z.array(ticketIdSchema).max(50),
    /**
     * A proposal the CEO can approve (ORG-083/086/110/142): code applies it
     * when the answer is the `approve` option, never otherwise. The kind
     * names a registered handler; `ref` and `data` are its input, shown to
     * the CEO as part of the question.
     */
    effect: z
      .object({
        kind: z.enum(DECISION_EFFECT_KINDS),
        ref: z.string().min(1).max(256),
        data: z.record(z.string().max(64), z.string().max(16_000)).optional(),
      })
      .optional(),
    state: z.enum(["open", "answered", "expired", "withdrawn"]),
    answer: z
      .object({
        optionId: z.string().optional(),
        text: text(4_000).optional(),
        at: timestampSchema,
      })
      .refine((a) => a.optionId !== undefined || !!a.text?.trim(), "an answer picks an option or says something")
      .optional(),
    createdAt: timestampSchema,
  })
  .superRefine((d, ctx) => {
    const ids = new Set(d.options.map((o) => o.id));
    if (ids.size !== d.options.length) {
      ctx.addIssue({ code: "custom", path: ["options"], message: "option ids must be unique" });
    }
    if (d.recommendation !== undefined && !ids.has(d.recommendation)) {
      ctx.addIssue({
        code: "custom",
        path: ["recommendation"],
        message: "recommendation must be one of the options",
      });
    }
    if (d.answer?.optionId !== undefined && !ids.has(d.answer.optionId)) {
      ctx.addIssue({
        code: "custom",
        path: ["answer", "optionId"],
        message: "answer must pick one of the options",
      });
    }
    if (d.effect && !ids.has("approve")) {
      ctx.addIssue({ code: "custom", path: ["options"], message: "a decision with an effect offers an approve option" });
    }
    if ((d.state === "answered") !== (d.answer !== undefined)) {
      ctx.addIssue({
        code: "custom",
        path: ["answer"],
        message: "only an answered decision has an answer",
      });
    }
  });
export type DecisionRequest = z.infer<typeof decisionRequestSchema>;

export const HANDOFF_REASONS = [
  "reassign",
  "budget",
  "max_steps",
  "doom_loop",
  "compaction",
  "end_of_shift",
  "paused",
  /** The run was killed (jobs panel, stand down). Written by the dispatcher, not a seat. */
  "killed",
] as const;

export const handoffSchema = z.object({
  schemaVersion: z.literal(1),
  id: handoffIdSchema,
  ticketId: ticketIdSchema,
  from: seatIdSchema,
  to: seatIdSchema.optional(),
  reason: z.enum(HANDOFF_REASONS),
  stateOfWork: text(8_000).min(1),
  nextStep: line(2_000),
  gotchas: z.array(line(1_000)).max(20),
  workspaceCheckpointId: z.string().max(128).optional(),
  /** ORG-193: the round the work stopped at. */
  round: z.number().int().positive().optional(),
  createdAt: timestampSchema,
});
export type Handoff = z.infer<typeof handoffSchema>;

/**
 * Scope-change request (ORG-065): an implementer needs paths outside its
 * ticket's scope. Policy keeps denying writes there until a manager seat
 * decides: `approved` extends the ticket's scope, `split` files the work as
 * a new ticket, `denied` keeps the scope. Decided once; code applies it.
 */
export const scopeChangeSchema = z
  .object({
    schemaVersion: z.literal(1),
    id: scopeChangeIdSchema,
    ticketId: ticketIdSchema,
    from: seatIdSchema,
    paths: z.array(scopePathSchema).min(1).max(20),
    reason: text(4_000),
    state: z.enum(["open", "approved", "split", "denied"]),
    decidedBy: seatIdSchema.optional(),
    note: text(4_000).optional(),
    /** The ticket a `split` filed. */
    splitTicketId: ticketIdSchema.optional(),
    createdAt: timestampSchema,
    updatedAt: timestampSchema,
  })
  .superRefine((r, ctx) => {
    if (r.state !== "open" && !r.decidedBy) {
      ctx.addIssue({ code: "custom", path: ["decidedBy"], message: "a decided request names who decided" });
    }
    if (r.state === "split" && !r.splitTicketId) {
      ctx.addIssue({ code: "custom", path: ["splitTicketId"], message: "a split names the new ticket" });
    }
    if (r.decidedBy && r.decidedBy === r.from) {
      ctx.addIssue({ code: "custom", path: ["decidedBy"], message: "the requester cannot decide its own scope change" });
    }
  });
export type ScopeChange = z.infer<typeof scopeChangeSchema>;

export const incidentSchema = z
  .object({
    schemaVersion: z.literal(1),
    id: incidentIdSchema,
    trigger: line(2_000),
    severity: z.enum(["SEV1", "SEV2", "SEV3"]),
    state: z.enum(["open", "mitigated", "resolved"]),
    suspects: z.array(ticketIdSchema).max(50),
    culprit: ticketIdSchema.optional(),
    revertCheckpointId: z.string().max(128).optional(),
    /** The ticket that re-does the reverted work (ORG-111). */
    fixTicket: ticketIdSchema.optional(),
    timeline: z
      .array(
        z.object({
          at: timestampSchema,
          summary: line(1_000),
          soulKind: z.string().max(64).optional(),
        }),
      )
      .max(500),
    postmortem: z
      .object({
        rootCause: text(8_000).min(1),
        actionItems: z.array(ticketIdSchema).max(50),
      })
      .optional(),
    createdAt: timestampSchema,
    updatedAt: timestampSchema,
  })
  .superRefine((i, ctx) => {
    if (i.state === "resolved" && !i.postmortem) {
      ctx.addIssue({
        code: "custom",
        path: ["postmortem"],
        message: "a resolved incident has a postmortem",
      });
    }
  });
export type Incident = z.infer<typeof incidentSchema>;

/** Generated from the ledger and events, not written free-hand. */
export const standupEntrySchema = z.object({
  schemaVersion: z.literal(1),
  id: standupIdSchema,
  seat: seatIdSchema,
  at: timestampSchema,
  done: z.array(line(500)).max(50),
  next: z.array(line(500)).max(50),
  blockers: z.array(line(500)).max(50),
});
export type StandupEntry = z.infer<typeof standupEntrySchema>;

/** One model call (contract I-8). */
export const ledgerEntrySchema = z.object({
  schemaVersion: z.literal(1),
  id: ledgerIdSchema,
  seat: seatIdSchema,
  ticketId: ticketIdSchema.optional(),
  epicId: epicIdSchema.optional(),
  model: line(256),
  tokensIn: z.number().int().nonnegative(),
  tokensOut: z.number().int().nonnegative(),
  costUsd: z.number().nonnegative().optional(),
  wallMs: z.number().int().nonnegative(),
  steps: z.number().int().nonnegative(),
  oracle: z.enum(["pass", "fail", "unverified"]).optional(),
  /** ORG-184: memories the session was shown, and those its result cited. */
  memory: z.object({ injected: z.array(z.string().max(32)).max(100), cited: z.array(z.string().max(32)).max(100) }).optional(),
  at: timestampSchema,
});
export type LedgerEntry = z.infer<typeof ledgerEntrySchema>;

export const seatSchema = z
  .object({
    schemaVersion: z.literal(1),
    id: seatIdSchema,
    role: orgRoleSchema,
    team: teamIdSchema.optional(),
    tier: seatTierSchema,
    /** Model title; unset = the tier default. */
    model: z.string().max(256).optional(),
    /** ORG-145: a person can hold a seat. */
    holder: z.enum(["agent", "human"]),
    budgetTokens: z.number().int().positive().optional(),
    memoryScope: z.array(z.string().regex(/^(project|team:|role:|file:|ticket:)/)).max(20),
    status: z.enum(["idle", "working", "waiting", "parked"]),
  })
  .superRefine((s, ctx) => {
    if (s.id === CEO_SEAT_ID) {
      ctx.addIssue({ code: "custom", path: ["id"], message: "ceo is reserved for the human" });
    }
  });
export type Seat = z.infer<typeof seatSchema>;

export const teamSchema = z.object({
  schemaVersion: z.literal(1),
  id: teamIdSchema,
  name: line(),
  lead: seatIdSchema.optional(),
  ownedPaths: z.array(scopePathSchema).max(200),
  seats: z.array(seatIdSchema).max(50),
});
export type Team = z.infer<typeof teamSchema>;

/**
 * Rolling roadmap (ORG-140): the CEO's goal for a period, turned by the Head
 * of Engineering into milestones and items. Each item is one future epic
 * (its intent is the request intake receives); `epicId` is set when the
 * scheduler starts it. Item deps are other items, acyclic. A roadmap runs
 * only once the CEO adopted it (`roadmap.adopt` decision → `active`).
 */
const roadmapItemIdSchema = z.string().regex(/^it-[1-9]\d{0,3}$/);
const milestoneIdSchema = z.string().regex(/^ms-[1-9]\d{0,3}$/);

export const roadmapSchema = z
  .object({
    schemaVersion: z.literal(1),
    id: roadmapIdSchema,
    title: line(),
    /** The CEO's goal, quoted. */
    goal: text(8_000).min(1),
    period: z.object({ start: timestampSchema, end: timestampSchema }),
    /** Cap over every epic the roadmap started. */
    budget: budgetSchema.optional(),
    milestones: z
      .array(z.object({ id: milestoneIdSchema, title: line(), due: timestampSchema.optional() }))
      .min(1)
      .max(20),
    items: z
      .array(
        z.object({
          id: roadmapItemIdSchema,
          milestone: milestoneIdSchema,
          title: line(),
          intent: text(4_000).min(1),
          deps: z.array(roadmapItemIdSchema).max(20),
          epicId: epicIdSchema.optional(),
          /** Intake sent it down the fast path (no epic): the CEO runs it as a chat turn. */
          skipped: z.enum(["fast_path", "cancelled"]).optional(),
        }),
      )
      .min(1)
      .max(60),
    state: z.enum(["draft", "active", "paused", "done", "cancelled"]),
    author: seatIdSchema,
    lastWeeklyReportAt: timestampSchema.optional(),
    createdAt: timestampSchema,
    updatedAt: timestampSchema,
  })
  .superRefine((r, ctx) => {
    if (r.period.end <= r.period.start) {
      ctx.addIssue({ code: "custom", path: ["period"], message: "the period ends after it starts" });
    }
    const milestones = new Set(r.milestones.map((m) => m.id));
    if (milestones.size !== r.milestones.length) {
      ctx.addIssue({ code: "custom", path: ["milestones"], message: "milestone ids must be unique" });
    }
    const items = new Map(r.items.map((i) => [i.id, i]));
    if (items.size !== r.items.length) {
      ctx.addIssue({ code: "custom", path: ["items"], message: "item ids must be unique" });
    }
    const epics = r.items.flatMap((i) => (i.epicId ? [i.epicId] : []));
    if (new Set(epics).size !== epics.length) {
      ctx.addIssue({ code: "custom", path: ["items"], message: "an epic belongs to one item" });
    }
    for (const i of r.items) {
      if (!milestones.has(i.milestone)) {
        ctx.addIssue({ code: "custom", path: ["items"], message: `${i.id} names an unknown milestone` });
      }
      if (i.deps.some((d) => d === i.id || !items.has(d))) {
        ctx.addIssue({ code: "custom", path: ["items"], message: `${i.id} depends on itself or an unknown item` });
      }
    }
    // Acyclic: repeatedly peel items whose deps are all peeled.
    const left = new Map(r.items.map((i) => [i.id, new Set(i.deps)]));
    for (let changed = true; changed; ) {
      changed = false;
      for (const [id, deps] of left) {
        if ([...deps].every((d) => !left.has(d))) {
          left.delete(id);
          changed = true;
        }
      }
    }
    if (left.size) {
      ctx.addIssue({ code: "custom", path: ["items"], message: "item dependencies form a cycle" });
    }
  });
export type Roadmap = z.infer<typeof roadmapSchema>;
export type RoadmapItem = Roadmap["items"][number];

// ---------------------------------------------------------------------------
// Registry

export const ORG_ROW_SCHEMAS = {
  epic: epicSchema,
  ticket: ticketSchema,
  rfc: rfcSchema,
  changeRequest: changeRequestSchema,
  review: reviewSchema,
  testReport: testReportSchema,
  memo: memoSchema,
  decision: decisionRequestSchema,
  handoff: handoffSchema,
  incident: incidentSchema,
  standup: standupEntrySchema,
  ledger: ledgerEntrySchema,
  scopeChange: scopeChangeSchema,
  roadmap: roadmapSchema,
  seat: seatSchema,
  team: teamSchema,
} as const;

export type OrgRowKind = keyof typeof ORG_ROW_SCHEMAS;
export type OrgRow<K extends OrgRowKind> = z.infer<(typeof ORG_ROW_SCHEMAS)[K]>;

/** Current schema version per row type. Bump one, add a store migration. */
export const ORG_SCHEMA_VERSIONS: Record<OrgRowKind, number> = {
  epic: 1,
  ticket: 1,
  rfc: 1,
  changeRequest: 1,
  review: 1,
  testReport: 1,
  memo: 1,
  decision: 1,
  handoff: 1,
  incident: 1,
  standup: 1,
  ledger: 1,
  scopeChange: 1,
  roadmap: 1,
  seat: 1,
  team: 1,
};

export type OrgParseResult<K extends OrgRowKind> =
  | { ok: true; value: OrgRow<K> }
  | { ok: false; error: string };

/** Validate one stored or model-produced row. Never throws. */
export function parseOrgRow<K extends OrgRowKind>(
  kind: K,
  raw: unknown,
): OrgParseResult<K> {
  const result = ORG_ROW_SCHEMAS[kind].safeParse(raw);
  if (result.success) {
    return { ok: true, value: result.data as OrgRow<K> };
  }
  const error = result.error.issues
    .slice(0, 5)
    .map((issue) => `${issue.path.join(".") || "(root)"}: ${issue.message}`)
    .join("; ");
  return { ok: false, error: `${kind}: ${error}` };
}
