/**
 * Typed seat results (ORG-020).
 *
 * Every seat session ends with one JSON object that matches the schema its
 * ritual asks for (the charter's `outputSchema` by default). The object is a
 * *proposal*: code turns it into artifacts, and guards decide whether any
 * state changes (contract I-2). A model's claim that tests passed, a review
 * is bound to a diff, or a criterion is met is never taken at face value;
 * the code that consumes each shape says what it re-checks.
 *
 * Parsing is lenient about framing (a ```json fence, prose around the
 * object) and strict about content (zod).
 */

import { z } from "zod";

import type { CharterOutputSchema } from "./roles/charter";
import {
  ESTIMATE_POINTS,
  PRIORITIES,
  scopePathSchema,
  seatIdSchema,
  TICKET_TYPES,
} from "./types";

const line = (max = 200) => z.string().trim().min(1).max(max);
const text = (max: number) => z.string().max(max);
const lines = (maxItems: number, maxLen = 500) => z.array(line(maxLen)).max(maxItems).default([]);

export const summaryOutputSchema = z.object({
  summary: text(8_000).min(1),
});

/** Head of Engineering at intake: name the epic. */
export const intakeOutputSchema = z.object({
  title: line(),
  successMetric: text(1_000).optional(),
  notes: text(4_000).optional(),
});

/** One proposed ticket. `deps` are indexes into the same plan (0-based). */
export const planTicketSchema = z.object({
  title: line(),
  type: z.enum(TICKET_TYPES).default("feature"),
  description: text(8_000).default(""),
  acceptance: z.array(line(500)).min(1, "every ticket needs an acceptance criterion").max(20),
  scope: z.array(scopePathSchema).min(1, "every ticket needs scope paths").max(50),
  estimate: z.literal(ESTIMATE_POINTS).optional(),
  priority: z.enum(PRIORITIES).optional(),
  deps: z.array(z.number().int().min(0).max(49)).max(20).default([]),
  /** ORG-141: which repo the scope is in (multi-repo orgs). */
  repo: z.string().max(48).optional(),
  /** ORG-141: indexes of tickets in other repos this one must land together with. */
  landWith: z.array(z.number().int().min(0).max(49)).max(10).optional(),
});
export type PlanTicket = z.infer<typeof planTicketSchema>;

export const planOutputSchema = z.object({
  tickets: z.array(planTicketSchema).min(1).max(30),
  notes: text(4_000).optional(),
});
export type PlanOutput = z.infer<typeof planOutputSchema>;

/** Engineering Manager after the PM plan: estimates, seats, extra deps. */
export const staffingOutputSchema = z.object({
  tickets: z
    .array(
      z.object({
        index: z.number().int().min(0).max(49),
        estimate: z.literal(ESTIMATE_POINTS),
        assignee: seatIdSchema.optional(),
        deps: z.array(z.number().int().min(0).max(49)).max(20).optional(),
      }),
    )
    .min(1)
    .max(30),
});
export type StaffingOutput = z.infer<typeof staffingOutputSchema>;

/** Engineer: what was done. The diff and oracle come from code, not this. */
export const changeRequestOutputSchema = z.object({
  summary: text(8_000).min(1),
  notes: lines(20),
  /** Paths the engineer needs outside the ticket scope (scope-change request). */
  scopeRequests: z.array(scopePathSchema).max(20).default([]),
});
export type ChangeRequestOutput = z.infer<typeof changeRequestOutputSchema>;

export const reviewFindingOutputSchema = z.object({
  file: scopePathSchema,
  line: z.number().int().positive().optional(),
  severity: z.enum(["blocker", "major", "minor", "nit"]),
  message: line(4_000),
});

export const reviewOutputSchema = z
  .object({
    verdict: z.enum(["approve", "request_changes", "comment"]),
    summary: text(4_000).default(""),
    findings: z.array(reviewFindingOutputSchema).max(200).default([]),
  })
  .superRefine((r, ctx) => {
    if (r.verdict === "request_changes" && r.findings.length === 0) {
      ctx.addIssue({ code: "custom", path: ["findings"], message: "request_changes needs a finding" });
    }
    if (r.verdict === "approve" && r.findings.some((f) => f.severity === "blocker" || f.severity === "major")) {
      ctx.addIssue({
        code: "custom",
        path: ["verdict"],
        message: "approve only when no blocker or major finding remains",
      });
    }
  });
export type ReviewOutput = z.infer<typeof reviewOutputSchema>;

/** QA: what it tested. Runs and pass/fail are re-run by code. */
export const testReportOutputSchema = z.object({
  summary: text(4_000).default(""),
  /** Test names the SDET added or extended (informational). */
  newTests: lines(200),
  /** Bugs found that are out of scope for this change. */
  bugs: lines(20),
  verdict: z.enum(["pass", "reject"]).default("pass"),
  reasons: lines(20),
});
export type TestReportOutput = z.infer<typeof testReportOutputSchema>;

/** PM acceptance: one verdict per criterion, citing an offered evidence id. */
export const acceptanceOutputSchema = z.object({
  criteria: z
    .array(
      z.object({
        id: z.string().regex(/^ac-[1-9]\d{0,3}$/),
        met: z.boolean(),
        /** Id of one evidence candidate the session was shown (`ev-<n>`). */
        evidence: z.string().regex(/^ev-[1-9]\d{0,3}$/).optional(),
        note: text(1_000).optional(),
      }),
    )
    .max(50),
});
export type AcceptanceOutput = z.infer<typeof acceptanceOutputSchema>;

export const statusReportOutputSchema = z.object({
  summary: text(4_000).min(1),
  risks: lines(20),
  asks: lines(10),
});
export type StatusReportOutput = z.infer<typeof statusReportOutputSchema>;

export const findingsOutputSchema = z.object({
  summary: text(8_000).min(1),
  findings: lines(50, 2_000),
});

const rfcOutputSchema = z.object({
  title: line(),
  problem: text(16_000).min(1),
  options: z.array(z.object({ title: line(), summary: text(4_000) })).min(1).max(8),
  recommendation: text(8_000).optional(),
  interfaces: z.array(text(2_000)).max(50).default([]),
});

/** Security severities (charter scale) onto the review scale: critical → blocker, high → major, … */
export const SECURITY_SEVERITY = { critical: "blocker", high: "major", medium: "minor", low: "nit" } as const;

const securityFindingOutputSchema = reviewFindingOutputSchema.extend({
  severity: z.enum(["critical", "high", "medium", "low", "blocker", "major", "minor", "nit"]),
});

/** ORG-100: the Security Officer's verdict; code forces `block` on any critical / high finding. */
export const securityReviewOutputSchema = z.object({
  verdict: z.enum(["approve", "block"]),
  summary: text(4_000).default(""),
  findings: z.array(securityFindingOutputSchema).max(200).default([]),
  /** Fixes outside this change (pre-existing issues it exposed); each cites a finding index. */
  fixTickets: z
    .array(
      z.object({
        title: line(),
        description: text(8_000).default(""),
        acceptance: lines(10, 500),
        scope: z.array(scopePathSchema).max(20).default([]),
        finding: z.number().int().min(0).max(199),
      }),
    )
    .max(5)
    .default([]),
});
export type SecurityReviewOutput = z.infer<typeof securityReviewOutputSchema>;

const landReportOutputSchema = z.object({ summary: text(4_000).min(1) });

const incidentOutputSchema = z.object({
  summary: text(4_000).min(1),
  suspects: lines(20),
  rootCause: text(8_000).optional(),
});

const docsChangeOutputSchema = z.object({ summary: text(4_000).min(1), files: lines(50) });

const memoryEntriesOutputSchema = z.object({
  entries: z
    .array(
      z.object({
        scope: line(256),
        text: line(4_000),
        cites: lines(10, 64),
        /** ORG-185: about the code as it is now, or true without it. Code decides in doubt. */
        kind: z.enum(["state", "lesson"]).optional(),
        /** An earlier fact this one replaces ([mem:semantic:<id>], from the offered list). */
        supersedes: z.string().max(64).optional(),
      }),
    )
    .max(50),
});

/** A manager seat's answer to open scope-change requests (ORG-065). */
export const scopeDecisionOutputSchema = z.object({
  decisions: z
    .array(
      z.object({
        id: z.string().regex(/^SC-[1-9]\d{0,8}$/),
        decision: z.enum(["approve", "split", "deny"]),
        note: text(2_000).optional(),
      }),
    )
    .max(20),
});
export type ScopeDecisionOutput = z.infer<typeof scopeDecisionOutputSchema>;

/** Release notes (ORG-110): the Release seat's narrative; the changelog itself is built by code. */
export const releaseNotesOutputSchema = z.object({
  summary: text(4_000).min(1),
  highlights: lines(8, 300),
});

/** Retro (ORG-086): action items and charter rules, each citing the facts code listed. */
export const retroOutputSchema = z.object({
  summary: text(4_000).min(1),
  actionItems: z
    .array(
      z.object({
        title: line(),
        description: text(4_000).default(""),
        acceptance: z.array(line(500)).min(1).max(10),
        scope: z.array(scopePathSchema).min(1).max(20),
        cites: lines(10, 64),
      }),
    )
    .max(10)
    .default([]),
  charterRules: z
    .array(z.object({ charter: line(48), rule: line(300), cites: lines(10, 64) }))
    .max(5)
    .default([]),
});
export type RetroOutput = z.infer<typeof retroOutputSchema>;

/** Postmortem (ORG-112): blameless, every claim and action item citing a timeline fact. */
export const postmortemOutputSchema = z.object({
  summary: text(4_000).min(1),
  rootCause: text(8_000).min(1),
  contributingFactors: z
    .array(z.object({ text: line(1_000), cites: lines(10, 64) }))
    .max(10)
    .default([]),
  actionItems: z
    .array(
      z.object({
        title: line(),
        description: text(4_000).default(""),
        acceptance: z.array(line(500)).min(1).max(10),
        scope: z.array(scopePathSchema).min(1).max(20),
        cites: lines(10, 64),
      }),
    )
    .max(5)
    .default([]),
});
export type PostmortemOutput = z.infer<typeof postmortemOutputSchema>;

/**
 * Head of Engineering turning a CEO goal into a roadmap (ORG-140). Item
 * `deps` are 0-based indexes into the flattened item list (milestones in
 * order); code checks them, numbers everything, and keeps the goal quoted.
 */
export const roadmapPlanOutputSchema = z.object({
  title: line(),
  milestones: z
    .array(
      z.object({
        title: line(),
        /** Days from the period start. */
        dueInDays: z.number().int().min(1).max(400).optional(),
        items: z
          .array(z.object({ title: line(), intent: line(4_000), deps: z.array(z.number().int().min(0).max(59)).max(20).default([]) }))
          .min(1)
          .max(20),
      }),
    )
    .min(1)
    .max(20),
  notes: text(4_000).optional(),
});
export type RoadmapPlanOutput = z.infer<typeof roadmapPlanOutputSchema>;

/** Charter output names plus ritual-only shapes. */
export const SEAT_OUTPUT_SCHEMAS = {
  summary: summaryOutputSchema,
  status_report: statusReportOutputSchema,
  plan: planOutputSchema,
  rfc: rfcOutputSchema,
  change_request: changeRequestOutputSchema,
  review: reviewOutputSchema,
  test_report: testReportOutputSchema,
  security_review: securityReviewOutputSchema,
  land_report: landReportOutputSchema,
  incident: incidentOutputSchema,
  docs_change: docsChangeOutputSchema,
  memory_entries: memoryEntriesOutputSchema,
  findings: findingsOutputSchema,
  intake: intakeOutputSchema,
  staffing: staffingOutputSchema,
  acceptance: acceptanceOutputSchema,
  scope_decision: scopeDecisionOutputSchema,
  retro: retroOutputSchema,
  release_notes: releaseNotesOutputSchema,
  postmortem: postmortemOutputSchema,
  roadmap_plan: roadmapPlanOutputSchema,
} as const satisfies Record<CharterOutputSchema, z.ZodType> & Record<string, z.ZodType>;

export type SeatOutputName = keyof typeof SEAT_OUTPUT_SCHEMAS;
export type SeatOutput<N extends SeatOutputName> = z.infer<(typeof SEAT_OUTPUT_SCHEMAS)[N]>;

/** One-line shape hints for the prompt. Kept short; zod errors do the rest on repair. */
export const SEAT_OUTPUT_HINTS: Record<SeatOutputName, string> = {
  summary: `{"summary": string}`,
  status_report: `{"summary": string, "risks": string[], "asks": string[]}`,
  plan: `{"tickets": [{"title": string, "type": "feature"|"bug"|"chore"|"spike"|"test"|"docs"|"contract", "description": string, "acceptance": string[] (≥1, each checkable), "scope": string[] (workspace-relative globs, include test paths), "estimate"?: 1|2|3|5|8|13, "deps"?: number[] (indexes of earlier tickets), "repo"?: string (multi-repo only), "landWith"?: number[] (indexes of tickets in other repos that must land together)}], "notes"?: string}`,
  rfc: `{"title": string, "problem": string, "options": [{"title": string, "summary": string}], "recommendation"?: string, "interfaces"?: string[]}`,
  change_request: `{"summary": string, "notes"?: string[], "scopeRequests"?: string[]}`,
  review: `{"verdict": "approve"|"request_changes"|"comment", "summary": string, "findings": [{"file": string, "line"?: number, "severity": "blocker"|"major"|"minor"|"nit", "message": string}]}`,
  test_report: `{"verdict": "pass"|"reject", "summary": string, "newTests"?: string[], "bugs"?: string[], "reasons"?: string[]}`,
  security_review: `{"verdict": "approve"|"block", "summary": string, "findings": [{"file": string, "line"?: number, "severity": "critical"|"high"|"medium"|"low", "message": string (exploit sketch + fix)}], "fixTickets"?: [{"title": string, "description": string, "acceptance": string[], "scope": string[], "finding": number (index into findings)}]}`,
  land_report: `{"summary": string}`,
  incident: `{"summary": string, "suspects"?: string[], "rootCause"?: string}`,
  docs_change: `{"summary": string, "files"?: string[]}`,
  memory_entries: `{"entries": [{"scope": string, "text": string, "cites": string[], "kind"?: "state"|"lesson", "supersedes"?: string (a listed [mem:semantic:<id>])}]}`,
  findings: `{"summary": string, "findings": string[]}`,
  intake: `{"title": string, "successMetric"?: string, "notes"?: string}`,
  staffing: `{"tickets": [{"index": number, "estimate": 1|2|3|5|8|13, "assignee"?: string, "deps"?: number[]}]}`,
  acceptance: `{"criteria": [{"id": "ac-<n>", "met": boolean, "evidence"?: "ev-<n>", "note"?: string}]}`,
  scope_decision: `{"decisions": [{"id": "SC-<n>", "decision": "approve"|"split"|"deny", "note"?: string}]}`,
  retro: `{"summary": string, "actionItems": [{"title": string, "description": string, "acceptance": string[], "scope": string[], "cites": string[] (fact or ticket ids)}], "charterRules": [{"charter": string, "rule": string (one line), "cites": string[]}]}`,
  release_notes: `{"summary": string (two or three sentences for users), "highlights": string[] (≤ 8, one line each)}`,
  roadmap_plan: `{"title": string, "milestones": [{"title": string, "dueInDays"?: number, "items": [{"title": string, "intent": string (the request one epic starts from; name the paths), "deps"?: number[] (indexes into all items, milestones in order)}]}], "notes"?: string}`,
  postmortem: `{"summary": string, "rootCause": string (what in the system let it through, never who), "contributingFactors": [{"text": string, "cites": string[] (fact ids)}], "actionItems": [{"title": string, "description": string, "acceptance": string[], "scope": string[], "cites": string[] (fact ids)}]}`,
};

/**
 * Candidate JSON objects in a reply, best first: fenced ```json blocks from
 * the end, then the last balanced `{...}` span. Never throws.
 */
export function extractJsonCandidates(reply: string): unknown[] {
  const out: unknown[] = [];
  const tryParse = (s: string) => {
    try {
      const value = JSON.parse(s);
      if (value && typeof value === "object" && !Array.isArray(value)) {
        out.push(value);
      }
    } catch {
      // not JSON
    }
  };
  const fences = [...reply.matchAll(/```(?:json)?\s*\n([\s\S]*?)```/g)].map((m) => m[1]);
  for (const body of fences.reverse()) {
    tryParse(body.trim());
  }
  // Last balanced object (string-aware brace scan from each `{`).
  const starts: number[] = [];
  for (let i = 0; i < reply.length; i++) {
    if (reply[i] === "{") {
      starts.push(i);
    }
  }
  for (let s = starts.length - 1; s >= 0 && out.length < 8; s--) {
    const end = balancedEnd(reply, starts[s]);
    if (end > 0) {
      tryParse(reply.slice(starts[s], end + 1));
    }
  }
  // Outermost spans parse last above; prefer the widest object that parses.
  return out;
}

function balancedEnd(text: string, start: number): number {
  let depth = 0;
  let inString = false;
  for (let i = start; i < text.length; i++) {
    const c = text[i];
    if (inString) {
      if (c === "\\") {
        i++;
      } else if (c === '"') {
        inString = false;
      }
      continue;
    }
    if (c === '"') {
      inString = true;
    } else if (c === "{") {
      depth++;
    } else if (c === "}") {
      depth--;
      if (depth === 0) {
        return i;
      }
    }
  }
  return -1;
}

export type SeatOutputParse<N extends SeatOutputName> =
  | { ok: true; value: SeatOutput<N> }
  | { ok: false; error: string };

/** Validate a seat's final reply against `name`. Never throws. */
export function parseSeatOutput<N extends SeatOutputName>(name: N, reply: string): SeatOutputParse<N> {
  const schema = SEAT_OUTPUT_SCHEMAS[name] as unknown as z.ZodType<SeatOutput<N>>;
  const candidates = extractJsonCandidates(reply);
  if (!candidates.length) {
    return { ok: false, error: "no JSON object found in the final message" };
  }
  let firstError = "";
  // Fences first, then the widest balanced span.
  const ordered = [...candidates].sort((a, b) => JSON.stringify(b).length - JSON.stringify(a).length);
  const fenced = candidates.slice(0, (reply.match(/```/g)?.length ?? 0) / 2);
  for (const candidate of [...fenced, ...ordered]) {
    const parsed = schema.safeParse(candidate);
    if (parsed.success) {
      return { ok: true, value: parsed.data };
    }
    if (!firstError) {
      firstError = parsed.error.issues
        .slice(0, 5)
        .map((issue) => `${issue.path.join(".") || "(root)"}: ${issue.message}`)
        .join("; ");
    }
  }
  return { ok: false, error: firstError };
}
