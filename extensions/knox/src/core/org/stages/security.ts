/**
 * Security review stage (ORG-100): the Security Officer signs off, or
 * blocks, a change that a security rule flagged (`org/security.ts`).
 *
 * The seat runs read-only on the ticket worktree with the diff, the ticket,
 * and the rules that fired. Code, not the model, decides what the verdict
 * means:
 *  - any critical / high finding is a block, whatever the model said;
 *  - a block with no finding is not a verdict (the stage does not advance);
 *  - the review binds to the head hash read at the start; a head that moved
 *    during the session discards it.
 *
 * Dependency changes (ORG-101) add code findings first: a denied license or
 * a critical / high advisory is a blocker, an unverified license is minor.
 *
 * Approve → `queued`. Block → `changes_requested`, with the findings as the
 * author's next context; the merge queue cannot land the change while the
 * block stands on its head (`securityValid`). Fix tickets the seat asks for
 * (issues outside this change) are filed only when they cite a finding:
 * backlog bugs (`triaged`, P2, L3, outside the epic, so it can still close).
 */

import { DEFAULT_DEPENDENCY_POLICY, dependencyFindings, formatDependencyEvidence, gatherDependencyEvidence } from "../dependencies";
import { pickSeat, type Department } from "../department";
import { SECURITY_SEVERITY, type SecurityReviewOutput } from "../outputs";
import { changeSecurityTriggers } from "../security";
import { ORG_SCHEMA_VERSIONS, scopePathSchema, type Review, type Ticket } from "../types";
import { currentChangeRequest, transitionTicket } from "../workflow";
import { actorFor, linkedAdrs, mustTicket, readPatch, setChangeRequestState, type StageOutcome } from "./common";

export interface SecurityStageResult extends StageOutcome {
  reviewer?: string;
  verdict?: "approve" | "block";
  reviewId?: string;
  fixTickets?: string[];
  /** Findings for the author's next session. */
  output?: string;
}

const DIFF_SECTION_CHARS = 24_000;

type Finding = Review["findings"][number];

export function normaliseSecurityFindings(out: SecurityReviewOutput): Finding[] {
  return out.findings.map((f) => ({
    file: f.file,
    ...(f.line !== undefined ? { line: f.line } : {}),
    severity: f.severity in SECURITY_SEVERITY ? SECURITY_SEVERITY[f.severity as keyof typeof SECURITY_SEVERITY] : (f.severity as Finding["severity"]),
    message: f.message,
  }));
}

/** The verdict code applies: any blocker / major finding blocks. */
export function securityVerdict(out: SecurityReviewOutput, findings: Finding[]): "approve" | "block" {
  return out.verdict === "block" || findings.some((f) => f.severity === "blocker" || f.severity === "major") ? "block" : "approve";
}

export async function runSecurityStage(dep: Department, ticketId: string): Promise<SecurityStageResult> {
  const ticket = await mustTicket(dep, ticketId, ["security_review"]);
  const cr = await currentChangeRequest(dep.store, ticketId);
  if (!cr) {
    return { ok: false, ticket, reason: "no change request to review" };
  }
  const exclude = [cr.author, ...(ticket.assignee ? [ticket.assignee] : [])];
  const officer = await pickSeat(dep, "security", { exclude });
  if (!officer) {
    return { ok: false, ticket, reason: "no Security Officer seat can review this change; escalate" };
  }
  const head = cr.headDiffHash;
  const patch = readPatch(cr);
  if (patch === undefined) {
    return { ok: false, ticket, reason: `${cr.id} patch is missing or does not match its hash` };
  }
  const triggers = changeSecurityTriggers(ticket, cr, dep.chart.riskyPaths);
  const worktree = await dep.worktrees.open(ticket);
  // ORG-101: new or upgraded dependencies carry license and audit evidence; code adds its findings.
  const deps = await gatherDependencyEvidence({
    root: worktree.path,
    patch,
    policy: dep.chart.dependencies ?? DEFAULT_DEPENDENCY_POLICY,
    auditor: dep.dependencyAuditor,
  });
  const session = await dep.runSeat({
    seatId: officer.seat.id,
    output: "security_review",
    ticket,
    worktree,
    adrs: await linkedAdrs(dep, ticket),
    sections: [
      { title: "Why this change needs security sign-off", body: triggers.reasons.join("\n") || "a risk rule asked for it" },
      ...(deps ? [{ title: "Dependency evidence (from code, not the author)", body: formatDependencyEvidence(deps) }] : []),
      {
        title: `Change request ${cr.id} by ${cr.author} (diff ${head.slice(0, 12)})`,
        body: patch.length > DIFF_SECTION_CHARS ? `${patch.slice(0, DIFF_SECTION_CHARS)}\n… [diff cut; read the files]` : patch,
      },
    ],
    task: `Security review of ${cr.id} for ${ticket.id}. Report every finding with a severity. Any critical or high finding blocks the merge. Ask for a fix ticket only for an issue outside this change.`,
  });
  if (!session.ok) {
    return { ok: false, ticket, reviewer: officer.seat.id, reason: `security session failed: ${session.error}` };
  }
  const now = (await currentChangeRequest(dep.store, ticketId)) ?? cr;
  if (now.headDiffHash !== head) {
    return { ok: false, ticket, reviewer: officer.seat.id, reason: "the diff changed during the security review; review discarded" };
  }
  const out = session.output;
  const own = normaliseSecurityFindings(out);
  const findings = [...(deps ? dependencyFindings(deps) : []), ...own].slice(0, 200);
  const verdict = securityVerdict(out, findings);
  if (verdict === "block" && findings.length === 0) {
    return { ok: false, ticket, reviewer: officer.seat.id, reason: "security blocked without a finding; not a verdict" };
  }
  const review: Review = {
    schemaVersion: ORG_SCHEMA_VERSIONS.review as 1,
    id: await dep.store.nextId("review"),
    changeRequestId: cr.id,
    diffHash: head,
    reviewer: officer.seat.id,
    verdict: verdict === "approve" ? "approve" : "request_changes",
    findings,
    createdAt: dep.now(),
  };
  const saved = await dep.store.put("review", review, { actor: officer.seat.id, reason: `security ${verdict}` });
  // `fixTickets[].finding` indexes the seat's own findings, not the code-added ones.
  const fixTickets = await fileFixTickets(dep, ticket, officer.seat.id, out, own);
  const actor = actorFor(dep, officer.seat.id);
  if (verdict === "approve") {
    const next = await transitionTicket(dep.store, dep.env, { ticketId, to: "queued", actor, reason: `security sign-off ${saved.id}`, now: dep.now() });
    return { ok: true, ticket: next, reviewer: officer.seat.id, verdict, reviewId: saved.id, fixTickets };
  }
  await setChangeRequestState(dep, cr, "changes_requested", officer.seat.id);
  const next = await transitionTicket(dep.store, dep.env, { ticketId, to: "changes_requested", actor, reason: `security blocked ${saved.id}`, now: dep.now() });
  const output = [
    out.summary,
    ...findings.map((f) => `- [${f.severity}] ${f.file}${f.line ? `:${f.line}` : ""} ${f.message}`),
  ]
    .filter(Boolean)
    .join("\n");
  return { ok: true, ticket: next, reviewer: officer.seat.id, verdict, reviewId: saved.id, fixTickets, output, reason: "security blocked the change" };
}

async function fileFixTickets(dep: Department, ticket: Ticket, seat: string, out: SecurityReviewOutput, findings: Finding[]): Promise<string[]> {
  const ids: string[] = [];
  for (const fix of out.fixTickets.slice(0, 5)) {
    const finding = findings[fix.finding];
    if (!finding || !fix.scope.length || !fix.scope.every((p) => scopePathSchema.safeParse(p).success)) {
      continue;
    }
    const now = dep.now();
    const acceptance = (fix.acceptance.length ? fix.acceptance : [`The ${finding.severity} finding in ${finding.file} no longer reproduces`]).slice(0, 10);
    const row: Ticket = {
      schemaVersion: ORG_SCHEMA_VERSIONS.ticket as 1,
      id: await dep.store.nextId("ticket"),
      type: "bug",
      title: `Security: ${fix.title}`.slice(0, 200),
      description: `Found during the security review of ${ticket.id}.\n\nFinding: [${finding.severity}] ${finding.file}${finding.line ? `:${finding.line}` : ""} ${finding.message}\n\n${fix.description}`.slice(0, 16_000),
      acceptance: acceptance.map((text, i) => ({ id: `ac-${i + 1}`, text, met: false })),
      scope: fix.scope,
      // P0 / P1 are the HoE's and the CEO's to set; the backlog triage raises it.
      priority: "P2",
      risk: "L3",
      state: "triaged",
      reporter: seat,
      deps: [],
      createdAt: now,
      updatedAt: now,
    };
    ids.push((await dep.store.put("ticket", row, { actor: seat, reason: `security fix from ${ticket.id}` })).id);
  }
  return ids;
}
