/**
 * Ticket state machine (ORG-023).
 *
 *  intake → triaged → (needs_design → design_review →) ready → in_progress → in_review
 *    → changes_requested ↺ in_progress
 *    → approved → qa → (security_review →) queued → landing → landed → accepted → done
 *  most states → blocked (names its blocker) | cancelled | escalated
 *
 * Every edge has owner roles and a guard: a pure function over the ticket's
 * artifacts. Code calls `checkTransition`; a model can only *ask* for a
 * transition through an org tool, and the same guard decides (contract I-2).
 *
 * Separation of duties (I-5) lives in the guards:
 *  - an approval counts only when its `diffHash` equals the change request
 *    head, its reviewer is not the author, and the reviewer's role may
 *    approve that change (owning tech lead; a second engineer for unowned
 *    paths; a scout only at L0);
 *  - QA and land guards re-check the approval, so a new head voids it at
 *    every later step, including the final `landing → landed`;
 *  - a test report counts only for the head it ran on.
 *  Absent evidence is never a pass.
 */

import type { OrgStore } from "./store/orgStore";
import {
  CEO_SEAT_ID,
  evidencePasses,
  testReportPassed,
  type ChangeRequest,
  type OrgRole,
  type Review,
  type Rfc,
  type TestReport,
  type Ticket,
  type TicketState,
} from "./types";

export type ActorRole = OrgRole | typeof CEO_SEAT_ID;

export interface OrgActor {
  seat: string;
  role: ActorRole;
}

export const CEO_ACTOR: OrgActor = { seat: CEO_SEAT_ID, role: CEO_SEAT_ID };

export interface WorkflowFacts {
  ticket: Ticket;
  /** The ticket's current change request (newest that is not abandoned). */
  changeRequest?: ChangeRequest;
  /** Reviews of that change request, any head. */
  reviews: readonly Review[];
  /** Test reports of that change request, any head. */
  testReports: readonly TestReport[];
  /** RFCs linked to the ticket. */
  rfcs: readonly Rfc[];
  /** The tickets in `ticket.deps`. Missing ones count as not done. */
  deps: readonly Ticket[];
  /** Role of a seat from the org chart; undefined = not a staffed seat. */
  roleOf: (seat: string) => OrgRole | undefined;
  /** Tech-lead seats that own the change's paths (ownership map). Empty = unowned. */
  ownerSeats: readonly string[];
  /** A risk rule asked for security sign-off (ORG-100). */
  securityRequired: boolean;
  /** Incidents whose SRE reverted this ticket's landing (ORG-111). */
  revertedBy?: readonly string[];
}

export type GuardResult = { ok: true } | { ok: false; reason: string };

export interface TransitionRequest {
  to: TicketState;
  actor: OrgActor;
  /** Required for `blocked`. */
  blockedBy?: string[];
}

const ok: GuardResult = { ok: true };
const no = (reason: string): GuardResult => ({ ok: false, reason });

type Guard = (facts: WorkflowFacts, req: TransitionRequest) => GuardResult;

interface Edge {
  from: TicketState | "*";
  to: TicketState;
  owners: readonly ActorRole[];
  guard: Guard;
}

/** States a wildcard edge does not leave: terminal, or mid-land. */
const WILDCARD_EXCLUDED: ReadonlySet<TicketState> = new Set<TicketState>([
  "done",
  "cancelled",
  "landing",
  "landed",
  "accepted",
]);

const DONE_STATES: ReadonlySet<TicketState> = new Set<TicketState>(["landed", "accepted", "done"]);

// ---------------------------------------------------------------------------
// Evidence helpers (exported for the pipeline and the property test)

/** The CR's newest oracle passed. No oracle = not verified. */
export function changeRequestOraclePassed(cr: ChangeRequest | undefined): boolean {
  const last = cr?.oracles.at(-1);
  return last?.passed === true;
}

function reviewsOnHead(facts: WorkflowFacts): Review[] {
  const cr = facts.changeRequest;
  if (!cr) {
    return [];
  }
  // Newest verdict per reviewer on the current head.
  const latest = new Map<string, Review>();
  for (const r of [...facts.reviews].sort((a, b) => a.createdAt - b.createdAt || a.id.localeCompare(b.id))) {
    if (r.changeRequestId === cr.id && r.diffHash === cr.headDiffHash) {
      latest.set(r.reviewer, r);
    }
  }
  return [...latest.values()];
}

/** May this seat approve this change? Encodes the reviewer rule. */
export function eligibleApprover(facts: WorkflowFacts, reviewer: string): GuardResult {
  const cr = facts.changeRequest;
  if (!cr) {
    return no("no change request");
  }
  if (reviewer === cr.author) {
    return no("the author cannot approve their own change");
  }
  if (reviewer === facts.ticket.assignee) {
    return no("the assignee cannot approve their own ticket");
  }
  const role = facts.roleOf(reviewer);
  if (role === "tech-lead") {
    return facts.ownerSeats.length === 0 || facts.ownerSeats.includes(reviewer)
      ? ok
      : no(`${reviewer} does not own these paths (owners: ${facts.ownerSeats.join(", ")})`);
  }
  if (role === "engineer") {
    return facts.ownerSeats.length === 0 ? ok : no("owned paths need their tech lead's approval");
  }
  if (role === "scout") {
    return facts.ticket.risk === "L0" ? ok : no("a scout may only approve L0 changes");
  }
  return no(`role ${role ?? "(none)"} cannot approve a change`);
}

/** An eligible approval on the current head and no outstanding request for changes. */
export function approvalValid(facts: WorkflowFacts): GuardResult {
  const cr = facts.changeRequest;
  if (!cr) {
    return no("no change request");
  }
  if (cr.state === "abandoned" || cr.state === "bounced") {
    return no(`change request ${cr.id} is ${cr.state}`);
  }
  const onHead = reviewsOnHead(facts);
  const blocking = onHead.find((r) => r.verdict === "request_changes" && facts.roleOf(r.reviewer) !== "security");
  if (blocking) {
    return no(`${blocking.reviewer} requested changes on the current diff`);
  }
  const approvals = onHead.filter((r) => r.verdict === "approve" && eligibleApprover(facts, r.reviewer).ok);
  if (!approvals.length) {
    const stale = facts.reviews.some((r) => r.verdict === "approve" && r.diffHash !== cr.headDiffHash);
    return no(stale ? "the approval is for an older diff" : "no eligible approval on the current diff");
  }
  return ok;
}

/** Newest test report on the current head passed (and a bug ticket gained a test). */
export function testsValid(facts: WorkflowFacts): GuardResult {
  const cr = facts.changeRequest;
  if (!cr) {
    return no("no change request");
  }
  const onHead = facts.testReports
    .filter((r) => r.changeRequestId === cr.id && r.diffHash === cr.headDiffHash)
    .sort((a, b) => a.createdAt - b.createdAt || a.id.localeCompare(b.id));
  const latest = onHead.at(-1);
  if (!latest) {
    return no("no test report on the current diff");
  }
  if (!testReportPassed(latest)) {
    return no(`test report ${latest.id} is red or has no runs`);
  }
  if (latest.rejected?.length) {
    return no(`QA rejected the change: ${latest.rejected.join("; ")}`.slice(0, 500));
  }
  if (facts.ticket.type === "bug" && latest.newTests.length === 0) {
    return no("a bug fix needs a new test");
  }
  return ok;
}

/** Security sign-off on the current head (only when a rule asked for it). */
export function securityValid(facts: WorkflowFacts): GuardResult {
  if (!facts.securityRequired) {
    return ok;
  }
  const onHead = reviewsOnHead(facts).filter((r) => facts.roleOf(r.reviewer) === "security");
  if (onHead.some((r) => r.verdict === "request_changes")) {
    return no("security blocked the current diff");
  }
  return onHead.some((r) => r.verdict === "approve") ? ok : no("security sign-off missing on the current diff");
}

function all(...results: GuardResult[]): GuardResult {
  return results.find((r) => !r.ok) ?? ok;
}

function readyGuard(facts: WorkflowFacts): GuardResult {
  const t = facts.ticket;
  if (!t.acceptance.length) {
    return no("a ready ticket needs at least one acceptance criterion");
  }
  if (!t.scope.length) {
    return no("a ready ticket needs scope paths");
  }
  if (t.estimate === undefined) {
    return no("a ready ticket needs an estimate");
  }
  if (t.risk === "L3" && !facts.rfcs.some((r) => rfcApproved(r, t.risk, facts.roleOf))) {
    return no("an L3 ticket needs an approved RFC first");
  }
  return ok;
}

/** Approved by an architect seat, and by the CEO at L3. */
export function rfcApproved(rfc: Rfc, risk: Ticket["risk"], roleOf: (seat: string) => OrgRole | undefined): boolean {
  if (rfc.state !== "approved") {
    return false;
  }
  const byArchitect = rfc.approvals.some((a) => roleOf(a.seat) === "architect");
  const byCeo = rfc.approvals.some((a) => a.seat === CEO_SEAT_ID);
  return byArchitect && (risk !== "L3" || byCeo);
}

function isAssignee(facts: WorkflowFacts, req: TransitionRequest): GuardResult {
  const { assignee } = facts.ticket;
  if (!assignee) {
    return no("the ticket has no assignee");
  }
  // Engineers, SREs, the Architect, and the Writer act only on their own ticket; managers act for them.
  if (
    (req.actor.role === "engineer" || req.actor.role === "sre" || req.actor.role === "architect" || req.actor.role === "writer") &&
    req.actor.seat !== assignee
  ) {
    return no(`${req.actor.seat} is not the assignee (${assignee})`);
  }
  // The Writer implements only docs tickets (ORG-114).
  if (req.actor.role === "writer" && facts.ticket.type !== "docs") {
    return no("the writer only implements docs tickets");
  }
  // The Architect implements only interface stubs (ORG-064).
  if (req.actor.role === "architect" && facts.ticket.type !== "contract") {
    return no("the architect only implements contract tickets");
  }
  return ok;
}

function depsDone(facts: WorkflowFacts): GuardResult {
  const done = new Map(facts.deps.map((d) => [d.id, d]));
  const open = facts.ticket.deps.filter((id) => !DONE_STATES.has(done.get(id)?.state ?? "intake"));
  return open.length ? no(`waiting on ${open.join(", ")}`) : ok;
}

// ---------------------------------------------------------------------------
// Transition table

const MANAGERS: readonly ActorRole[] = ["head-of-engineering", "engineering-manager", CEO_SEAT_ID];
const TICKET_EDITORS: readonly ActorRole[] = [
  "head-of-engineering",
  "product-manager",
  "engineering-manager",
  "tech-lead",
  CEO_SEAT_ID,
];
const REVIEWERS: readonly ActorRole[] = ["tech-lead", "engineer", "scout"];

export const TRANSITIONS: readonly Edge[] = [
  { from: "intake", to: "triaged", owners: ["head-of-engineering", "product-manager", "engineering-manager"], guard: () => ok },
  {
    from: "triaged",
    to: "needs_design",
    owners: ["head-of-engineering", "product-manager", "engineering-manager", "architect", "tech-lead"],
    guard: () => ok,
  },
  { from: "triaged", to: "ready", owners: ["product-manager", "engineering-manager"], guard: readyGuard },
  {
    from: "needs_design",
    to: "design_review",
    owners: ["architect", "tech-lead"],
    guard: (f) =>
      f.rfcs.some((r) => r.state === "in_review" || r.state === "approved") ? ok : no("no RFC in review for this ticket"),
  },
  {
    from: "design_review",
    to: "ready",
    owners: ["architect", "head-of-engineering"],
    guard: (f) =>
      f.rfcs.some((r) => rfcApproved(r, f.ticket.risk, f.roleOf))
        ? readyGuard({ ...f, rfcs: f.rfcs.filter((r) => rfcApproved(r, f.ticket.risk, f.roleOf)) })
        : no(f.ticket.risk === "L3" ? "the RFC needs architect and CEO approval" : "the RFC needs architect approval"),
  },
  { from: "design_review", to: "needs_design", owners: ["architect"], guard: () => ok },
  {
    from: "ready",
    to: "in_progress",
    owners: ["engineering-manager", "engineer", "sre", "architect", "writer"],
    guard: (f, r) => all(isAssignee(f, r), depsDone(f)),
  },
  {
    from: "in_progress",
    to: "in_review",
    owners: ["engineer", "sre", "engineering-manager", "architect", "writer"],
    guard: (f, r) => {
      const cr = f.changeRequest;
      if (!cr) {
        return no("open a change request first");
      }
      if (cr.author !== f.ticket.assignee) {
        return no(`change request ${cr.id} is not by the assignee`);
      }
      if (Object.keys(cr.diffstat).length === 0) {
        return no("the change request has an empty diff");
      }
      if (!changeRequestOraclePassed(cr)) {
        return no(cr.oracles.length ? "the oracle on the worktree is red" : "the worktree is not verified");
      }
      return isAssignee(f, r);
    },
  },
  {
    from: "in_review",
    to: "approved",
    owners: REVIEWERS,
    guard: (f, r) => all(eligibleApprover(f, r.actor.seat), approvalValid(f)),
  },
  {
    from: "in_review",
    to: "changes_requested",
    owners: REVIEWERS,
    guard: (f) =>
      reviewsOnHead(f).some((r) => r.verdict === "request_changes" && r.reviewer !== f.changeRequest?.author)
        ? ok
        : no("no request for changes on the current diff"),
  },
  {
    from: "changes_requested",
    to: "in_progress",
    owners: ["engineer", "sre", "engineering-manager", "architect", "writer"],
    guard: isAssignee,
  },
  { from: "approved", to: "qa", owners: ["qa", "release", "engineering-manager"], guard: approvalValid },
  {
    from: "qa",
    to: "in_review",
    owners: ["qa", "engineering-manager"],
    // QA extended the tests: the new head needs a new review.
    guard: (f) => (approvalValid(f).ok ? no("the approval still covers the current diff") : ok),
  },
  {
    from: "qa",
    to: "changes_requested",
    owners: ["qa"],
    guard: (f) => (testsValid(f).ok ? no("the tests on the current diff are green") : ok),
  },
  {
    from: "qa",
    to: "security_review",
    owners: ["qa", "release"],
    guard: (f) => (f.securityRequired ? all(approvalValid(f), testsValid(f)) : no("no risk rule asked for security")),
  },
  {
    from: "qa",
    to: "queued",
    owners: ["qa", "release"],
    guard: (f) =>
      f.securityRequired ? no("security sign-off is required first") : all(approvalValid(f), testsValid(f)),
  },
  {
    from: "security_review",
    to: "queued",
    owners: ["security"],
    guard: (f) => all(approvalValid(f), testsValid(f), securityValid(f)),
  },
  {
    from: "security_review",
    to: "changes_requested",
    owners: ["security"],
    guard: (f) => (securityValid(f).ok ? no("security has not blocked the current diff") : ok),
  },
  {
    from: "queued",
    to: "landing",
    owners: ["release"],
    guard: (f) => all(approvalValid(f), testsValid(f), securityValid(f)),
  },
  // Bounce: conflict or red integrated tree; the author reworks.
  { from: "queued", to: "in_progress", owners: ["release"], guard: () => ok },
  { from: "landing", to: "in_progress", owners: ["release"], guard: () => ok },
  {
    from: "landing",
    to: "landed",
    owners: ["release"],
    guard: (f) => {
      const cr = f.changeRequest;
      if (!cr || cr.state !== "landed") {
        return no("the change request has not landed");
      }
      if (!changeRequestOraclePassed(cr)) {
        return no("the integrated tree did not re-verify green");
      }
      return all(approvalValid(f), testsValid(f), securityValid(f));
    },
  },
  {
    from: "landed",
    to: "accepted",
    owners: ["product-manager", CEO_SEAT_ID],
    guard: (f) => {
      const open = f.ticket.acceptance.filter((ac) => !ac.met || !ac.evidence || !evidencePasses(ac.evidence));
      return open.length ? no(`criteria without passing evidence: ${open.map((a) => a.id).join(", ")}`) : ok;
    },
  },
  // ORG-111: a landing the SRE reverted is closed; its fix ticket carries the work.
  ...(["landed", "accepted", "done"] as const).map(
    (from): Edge => ({
      from,
      to: "cancelled",
      owners: ["sre"],
      guard: (f) => (f.revertedBy?.length ? ok : no("only a reverted landing is cancelled after it landed")),
    }),
  ),
  {
    from: "accepted",
    to: "done",
    owners: ["product-manager", "head-of-engineering", "release", CEO_SEAT_ID],
    guard: () => ok,
  },
  {
    from: "*",
    to: "blocked",
    owners: [...TICKET_EDITORS, "engineer", "sre", "qa", "security"],
    guard: (f, r) => (r.blockedBy?.length ? (r.actor.role === "engineer" ? isAssignee(f, r) : ok) : no("name the blocker")),
  },
  { from: "blocked", to: "ready", owners: MANAGERS, guard: readyGuard },
  {
    from: "blocked",
    to: "in_progress",
    owners: [...MANAGERS, "engineer", "sre"],
    guard: (f, r) => all(isAssignee(f, r), depsDone(f)),
  },
  {
    from: "*",
    to: "cancelled",
    owners: ["head-of-engineering", "product-manager", "engineering-manager", CEO_SEAT_ID],
    guard: () => ok,
  },
  {
    from: "*",
    to: "escalated",
    owners: [
      "head-of-engineering",
      "product-manager",
      "engineering-manager",
      "tech-lead",
      "engineer",
      "qa",
      "security",
      "release",
      "sre",
      "architect",
    ],
    guard: () => ok,
  },
  { from: "escalated", to: "ready", owners: MANAGERS, guard: readyGuard },
];

function edgeFor(from: TicketState, to: TicketState): Edge | undefined {
  return (
    TRANSITIONS.find((e) => e.from === from && e.to === to) ??
    (from !== to && !WILDCARD_EXCLUDED.has(from)
      ? TRANSITIONS.find((e) => e.from === "*" && e.to === to)
      : undefined)
  );
}

/** Every state reachable in one step from `from` (ignoring guards). */
export function successors(from: TicketState): TicketState[] {
  const out = new Set<TicketState>();
  for (const e of TRANSITIONS) {
    if (e.from === from || (e.from === "*" && !WILDCARD_EXCLUDED.has(from) && e.to !== from)) {
      out.add(e.to);
    }
  }
  return [...out];
}

/** Decide one transition. Pure. */
export function checkTransition(facts: WorkflowFacts, req: TransitionRequest): GuardResult {
  const from = facts.ticket.state;
  const edge = edgeFor(from, req.to);
  if (!edge) {
    return no(`no transition ${from} → ${req.to}`);
  }
  if (!edge.owners.includes(req.actor.role)) {
    return no(`${req.actor.role} cannot move a ticket ${from} → ${req.to}`);
  }
  if (req.actor.seat !== CEO_SEAT_ID && facts.roleOf(req.actor.seat) !== req.actor.role) {
    return no(`seat ${req.actor.seat} does not hold role ${req.actor.role}`);
  }
  if (req.actor.seat === CEO_SEAT_ID && req.actor.role !== CEO_SEAT_ID) {
    return no("the ceo seat acts only as ceo");
  }
  return edge.guard(facts, req);
}

/** The ticket after an allowed transition (caller already checked). */
export function applyTransition(ticket: Ticket, req: TransitionRequest, now: number): Ticket {
  const next: Ticket = { ...ticket, state: req.to, updatedAt: Math.max(now, ticket.updatedAt) };
  if (req.to === "blocked") {
    next.blockedBy = [...new Set(req.blockedBy ?? [])].slice(0, 20);
  } else {
    delete next.blockedBy;
  }
  return next;
}

// ---------------------------------------------------------------------------
// Store binding

export class OrgWorkflowError extends Error {
  constructor(
    readonly ticketId: string,
    readonly from: TicketState | undefined,
    readonly to: TicketState,
    message: string,
  ) {
    super(message);
    this.name = "OrgWorkflowError";
  }
}

export interface WorkflowEnv {
  roleOf: (seat: string) => OrgRole | undefined;
  /** Tech-lead owner seats for a set of paths (ownership map). */
  ownersOf?: (paths: readonly string[]) => readonly string[];
  /** Risk rule hook for security (ORG-100). Default: L3 tickets need sign-off. */
  securityRequired?: (ticket: Ticket, cr: ChangeRequest | undefined) => boolean;
}

/** Newest change request for a ticket that is not abandoned. */
export async function currentChangeRequest(store: OrgStore, ticketId: string): Promise<ChangeRequest | undefined> {
  const { rows } = await store.list("changeRequest");
  return rows
    .filter((cr) => cr.ticketId === ticketId && cr.state !== "abandoned")
    .sort((a, b) => b.createdAt - a.createdAt || b.id.localeCompare(a.id, undefined, { numeric: true }))[0];
}

/** Load every artifact a guard reads. */
export async function loadWorkflowFacts(store: OrgStore, ticket: Ticket, env: WorkflowEnv): Promise<WorkflowFacts> {
  const cr = await currentChangeRequest(store, ticket.id);
  const reviews = cr ? (await store.list("review")).rows.filter((r) => r.changeRequestId === cr.id) : [];
  const testReports = cr ? (await store.list("testReport")).rows.filter((r) => r.changeRequestId === cr.id) : [];
  // A contract ticket's design is its epic's ADR (ORG-064).
  const rfcs = (await store.list("rfc")).rows.filter(
    (r) => r.ticketId === ticket.id || (ticket.type === "contract" && !!ticket.epicId && r.epicId === ticket.epicId),
  );
  const deps: Ticket[] = [];
  for (const id of ticket.deps) {
    const dep = await store.get("ticket", id).catch(() => undefined);
    if (dep) {
      deps.push(dep);
    }
  }
  const paths = cr ? Object.keys(cr.diffstat) : ticket.scope;
  const revertedBy = DONE_STATES.has(ticket.state)
    ? (await store.list("incident")).rows.filter((i) => i.culprit === ticket.id && i.revertCheckpointId).map((i) => i.id)
    : [];
  return {
    revertedBy,
    ticket,
    changeRequest: cr,
    reviews,
    testReports,
    rfcs,
    deps,
    roleOf: env.roleOf,
    ownerSeats: [...new Set(env.ownersOf?.(paths) ?? [])].filter((s) => env.roleOf(s) === "tech-lead"),
    securityRequired: env.securityRequired ? env.securityRequired(ticket, cr) : ticket.risk === "L3",
  };
}

/**
 * Check and perform one transition against the store. Throws
 * `OrgWorkflowError` when the guard refuses. The write is one event whose
 * actor is the requesting seat.
 */
export async function transitionTicket(
  store: OrgStore,
  env: WorkflowEnv,
  input: { ticketId: string; to: TicketState; actor: OrgActor; blockedBy?: string[]; reason?: string; now?: number },
): Promise<Ticket> {
  const ticket = await store.get("ticket", input.ticketId);
  if (!ticket) {
    throw new OrgWorkflowError(input.ticketId, undefined, input.to, `no ticket ${input.ticketId}`);
  }
  const facts = await loadWorkflowFacts(store, ticket, env);
  const req: TransitionRequest = { to: input.to, actor: input.actor, blockedBy: input.blockedBy };
  const verdict = checkTransition(facts, req);
  if (!verdict.ok) {
    throw new OrgWorkflowError(
      ticket.id,
      ticket.state,
      input.to,
      `${ticket.id} ${ticket.state} → ${input.to} refused: ${verdict.reason}`,
    );
  }
  const next = applyTransition(ticket, req, input.now ?? Date.now());
  return store.put("ticket", next, {
    actor: input.actor.seat,
    reason: input.reason ?? `${ticket.state} → ${input.to}`,
  });
}
