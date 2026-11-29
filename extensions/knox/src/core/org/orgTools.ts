/**
 * Department tool implementations (ORG-022).
 *
 * `builtin_org_ticket | _memo | _handoff | _decision | _board`. A call runs
 * as the session's seat (`OrgToolContext`), never as whoever the arguments
 * name. Each action is checked against the caller's charter authority
 * (`assertOrgAction`) and, for state changes, the workflow guards
 * (`transitionTicket`). The store records the seat as the event actor.
 *
 * What a tool can never do, whatever the arguments say:
 *  - set a ticket's risk level (rules in `risk.ts` do), or lower one;
 *  - tick an acceptance criterion (only the acceptance step, with evidence);
 *  - write reviews, test reports, or change requests (the pipeline does,
 *    from real diffs and oracle runs);
 *  - land, or move a ticket into `landing` / `landed` (Release code only).
 */

import type { ContextItem, Tool, ToolExtras } from "..";
import { BuiltInToolNames } from "../tools/builtIn";
import { orgTools } from "../tools/definitions/org";
import { assertOrgAction, OrgPolicyError } from "./policy";
import { assessRisk, maxRisk } from "./risk";
import { charterCan, type Charter } from "./roles/charter";
import { sanitizeArtifactText } from "./sanitize";
import { fileScopeChange } from "./scopeChanges";
import type { OrgStore } from "./store/orgStore";
import {
  artifactKindOf,
  HANDOFF_REASONS,
  ORG_SCHEMA_VERSIONS,
  PRIORITIES,
  scopePathSchema,
  TICKET_STATES,
  TICKET_TYPES,
  type AcceptanceCriterion,
  type DecisionRequest,
  type Handoff,
  type Memo,
  type Seat,
  type Ticket,
  type TicketState,
} from "./types";
import { OrgWorkflowError, transitionTicket, type WorkflowEnv } from "./workflow";

export interface OrgToolContext {
  store: OrgStore;
  /** The calling seat and its charter. */
  seat: Seat;
  charter: Charter;
  env: WorkflowEnv;
  /** Team ids in the chart (memo recipients). */
  teams: readonly string[];
  /** `OrgChart.riskyPaths`, for ticket risk at create / scope change. */
  riskyPaths: readonly string[];
  /** The ticket this session works on, if any. */
  ticketId?: string;
  now?: () => number;
}

export const ORG_TOOL_NAMES: ReadonlySet<string> = new Set<string>([
  BuiltInToolNames.OrgTicket,
  BuiltInToolNames.OrgMemo,
  BuiltInToolNames.OrgHandoff,
  BuiltInToolNames.OrgDecision,
  BuiltInToolNames.OrgBoard,
]);

/** States a tool may request. Landing is code-only (Release, ORG-029). */
const TOOL_TARGET_STATES: ReadonlySet<TicketState> = new Set(
  TICKET_STATES.filter((s) => s !== "intake" && s !== "landing" && s !== "landed"),
);

/** Tickets past this point are frozen for edits. */
const FROZEN: ReadonlySet<TicketState> = new Set<TicketState>(["landing", "landed", "accepted", "done", "cancelled"]);

/** The org tools a charter is offered. Authority is still checked per call. */
export function orgToolNamesForCharter(charter: Charter): string[] {
  const names: string[] = [BuiltInToolNames.OrgBoard, BuiltInToolNames.OrgMemo, BuiltInToolNames.OrgTicket];
  if (!charter.readonly || charterCan(charter, "scope.request")) {
    names.push(BuiltInToolNames.OrgHandoff);
  }
  if (charterCan(charter, "decision.open")) {
    names.push(BuiltInToolNames.OrgDecision);
  }
  return names;
}

export class OrgToolError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "OrgToolError";
  }
}

/** Org tool results carry other seats' text (titles, memos): sanitised like the data block (ORG-103). */
function item(description: string, content: string): ContextItem[] {
  return [{ name: "Org", description, content: sanitizeArtifactText(content) }];
}

function str(args: Record<string, unknown>, key: string): string | undefined {
  const v = args[key];
  return typeof v === "string" && v.trim() ? v.trim() : undefined;
}

function strList(args: Record<string, unknown>, key: string): string[] | undefined {
  const v = args[key];
  if (v === undefined || v === null) {
    return undefined;
  }
  if (typeof v === "string") {
    return v
      .split(/\n|,/)
      .map((s) => s.replace(/^\s*(?:[-*]|\d+[.)])\s*/, "").trim())
      .filter(Boolean);
  }
  if (Array.isArray(v)) {
    return v.map((x) => (typeof x === "string" ? x.trim() : "")).filter(Boolean);
  }
  throw new OrgToolError(`${key} must be a list of strings`);
}

/** `killed` is written by the dispatcher only, never claimed by a seat. */
const SEAT_HANDOFF_REASONS = HANDOFF_REASONS.filter((r) => r !== "killed");

function oneOf<T extends string>(value: string | undefined, allowed: readonly T[], key: string): T | undefined {
  if (value === undefined) {
    return undefined;
  }
  if (!(allowed as readonly string[]).includes(value)) {
    throw new OrgToolError(`${key} must be one of: ${allowed.join(", ")}`);
  }
  return value as T;
}

function actor(ctx: OrgToolContext) {
  return { seat: ctx.seat.id, role: ctx.charter.role };
}

function criteria(texts: string[], start = 1): AcceptanceCriterion[] {
  return texts.map((text, i) => ({ id: `ac-${start + i}`, text: text.slice(0, 500), met: false }));
}

function formatTicketLine(t: Ticket): string {
  return `${t.id} [${t.state}] ${t.priority} ${t.risk}${t.assignee ? ` @${t.assignee}` : ""} ${t.title}`;
}

function formatTicketDetail(t: Ticket): string {
  return [
    formatTicketLine(t),
    t.description ? `\n${t.description}` : "",
    `\nAcceptance:\n${t.acceptance.map((a) => `- [${a.met ? "x" : " "}] ${a.id} ${a.text}`).join("\n") || "- (none)"}`,
    `\nScope: ${t.scope.join(", ") || "(none)"}`,
    t.deps.length ? `\nDeps: ${t.deps.join(", ")}` : "",
    t.blockedBy?.length ? `\nBlocked by: ${t.blockedBy.join(", ")}` : "",
  ].join("");
}

async function loadTicket(ctx: OrgToolContext, args: Record<string, unknown>): Promise<Ticket> {
  const id = str(args, "ticket_id") ?? ctx.ticketId;
  if (!id) {
    throw new OrgToolError("ticket_id is required (this session has no ticket)");
  }
  const ticket = await ctx.store.get("ticket", id);
  if (!ticket) {
    throw new OrgToolError(`no ticket ${id}`);
  }
  return ticket;
}

function ticketRisk(ctx: OrgToolContext, title: string, description: string, scope: readonly string[]) {
  return assessRisk({ text: `${title}\n${description}`, paths: scope, riskyPaths: ctx.riskyPaths });
}

// ---------------------------------------------------------------------------
// builtin_org_ticket

async function ticketCreate(ctx: OrgToolContext, args: Record<string, unknown>): Promise<ContextItem[]> {
  if (!charterCan(ctx.charter, "ticket.create")) {
    if (charterCan(ctx.charter, "scope.request")) {
      throw new OrgToolError("Engineers do not file tickets; use action scope_request to ask your tech lead");
    }
    assertOrgAction(ctx.seat.id, ctx.charter, "ticket.create");
  }
  const title = str(args, "title");
  if (!title) {
    throw new OrgToolError("title is required");
  }
  const description = str(args, "description") ?? "";
  const acceptance = strList(args, "acceptance") ?? [];
  const scope = strList(args, "scope") ?? [];
  const priority = oneOf(str(args, "priority"), PRIORITIES, "priority") ?? "P2";
  if ((priority === "P0" || priority === "P1") && !charterCan(ctx.charter, "ticket.priority.high")) {
    throw new OrgToolError("only the Head of Engineering or the CEO sets P0 / P1");
  }
  const deps = strList(args, "deps") ?? [];
  for (const dep of deps) {
    if (!(await ctx.store.get("ticket", dep))) {
      throw new OrgToolError(`unknown dependency ${dep}`);
    }
  }
  const now = (ctx.now ?? Date.now)();
  const id = await ctx.store.nextId("ticket");
  const ticket: Ticket = {
    schemaVersion: ORG_SCHEMA_VERSIONS.ticket as 1,
    id,
    epicId: str(args, "epic_id"),
    type: oneOf(str(args, "type"), TICKET_TYPES, "type") ?? "feature",
    title: title.slice(0, 200),
    description: description.slice(0, 16_000),
    acceptance: criteria(acceptance.slice(0, 50)),
    scope: scope.slice(0, 100),
    priority,
    risk: ticketRisk(ctx, title, description, scope).level,
    state: "intake",
    reporter: ctx.seat.id,
    deps,
    createdAt: now,
    updatedAt: now,
  };
  const saved = await ctx.store.put("ticket", ticket, { actor: ctx.seat.id, reason: "ticket created" });
  return item(`Created ${saved.id}`, `Created ${formatTicketLine(saved)}`);
}

async function ticketUpdate(ctx: OrgToolContext, args: Record<string, unknown>): Promise<ContextItem[]> {
  const ticket = await loadTicket(ctx, args);
  if (FROZEN.has(ticket.state)) {
    throw new OrgToolError(`${ticket.id} is ${ticket.state}; file a follow-up ticket instead`);
  }
  const next: Ticket = { ...ticket };
  const changed: string[] = [];
  const wantsEdit = ["title", "description", "acceptance", "scope", "priority", "estimate", "deps"].some(
    (k) => args[k] !== undefined,
  );
  if (wantsEdit) {
    assertOrgAction(ctx.seat.id, ctx.charter, "ticket.edit");
  }
  const title = str(args, "title");
  if (title) {
    next.title = title.slice(0, 200);
    changed.push("title");
  }
  if (typeof args.description === "string") {
    next.description = args.description.slice(0, 16_000);
    changed.push("description");
  }
  const added = strList(args, "acceptance");
  if (added?.length) {
    // Add only; ids stay stable and nothing is ticked here.
    const known = new Set(next.acceptance.map((a) => a.text));
    const fresh = added.filter((t) => !known.has(t));
    next.acceptance = [...next.acceptance, ...criteria(fresh, next.acceptance.length + 1)].slice(0, 50);
    changed.push("acceptance");
  }
  const scope = strList(args, "scope");
  if (scope) {
    next.scope = scope.slice(0, 100);
    changed.push("scope");
  }
  const priority = oneOf(str(args, "priority"), PRIORITIES, "priority");
  if (priority) {
    if ((priority === "P0" || priority === "P1") && !charterCan(ctx.charter, "ticket.priority.high")) {
      throw new OrgToolError("only the Head of Engineering or the CEO sets P0 / P1");
    }
    next.priority = priority;
    changed.push("priority");
  }
  if (args.estimate !== undefined) {
    const estimate = Number(args.estimate);
    if (![1, 2, 3, 5, 8, 13].includes(estimate)) {
      throw new OrgToolError("estimate must be 1, 2, 3, 5, 8, or 13");
    }
    next.estimate = estimate as Ticket["estimate"];
    changed.push("estimate");
  }
  const deps = strList(args, "deps");
  if (deps) {
    if (deps.includes(ticket.id)) {
      throw new OrgToolError("a ticket cannot depend on itself");
    }
    next.deps = deps.slice(0, 50);
    changed.push("deps");
  }
  const assignee = str(args, "assignee");
  if (assignee) {
    assertOrgAction(ctx.seat.id, ctx.charter, "ticket.assign");
    const role = ctx.env.roleOf(assignee);
    if (!role) {
      throw new OrgToolError(`unknown seat ${assignee}`);
    }
    if (role !== "engineer" && role !== "sre" && role !== "writer" && role !== "qa") {
      throw new OrgToolError(`seat ${assignee} (${role}) does not implement tickets`);
    }
    next.assignee = assignee;
    changed.push("assignee");
  }
  if (!changed.length) {
    throw new OrgToolError("nothing to update");
  }
  // Risk is recomputed by rule and never lowered by an edit.
  next.risk = maxRisk(ticket.risk, ticketRisk(ctx, next.title, next.description, next.scope).level);
  next.updatedAt = Math.max((ctx.now ?? Date.now)(), ticket.updatedAt);
  const saved = await ctx.store.put("ticket", next, { actor: ctx.seat.id, reason: `update ${changed.join(", ")}` });
  return item(`Updated ${saved.id}`, `Updated ${changed.join(", ")}: ${formatTicketLine(saved)}`);
}

async function ticketTransition(ctx: OrgToolContext, args: Record<string, unknown>): Promise<ContextItem[]> {
  const ticket = await loadTicket(ctx, args);
  const to = oneOf(str(args, "to"), TICKET_STATES, "to");
  if (!to) {
    throw new OrgToolError("to is required");
  }
  if (!TOOL_TARGET_STATES.has(to)) {
    throw new OrgToolError(`${to} is set by the department runtime, not by a tool`);
  }
  const blockedBy = strList(args, "blocked_by");
  for (const ref of blockedBy ?? []) {
    if (!artifactKindOf(ref)) {
      throw new OrgToolError(`blocked_by: ${ref} is not an artifact id`);
    }
  }
  try {
    const saved = await transitionTicket(ctx.store, ctx.env, {
      ticketId: ticket.id,
      to,
      actor: actor(ctx),
      blockedBy,
      reason: str(args, "text"),
      now: (ctx.now ?? Date.now)(),
    });
    return item(`${saved.id} → ${saved.state}`, `${ticket.id}: ${ticket.state} → ${saved.state}`);
  } catch (error) {
    if (error instanceof OrgWorkflowError) {
      throw new OrgToolError(error.message);
    }
    throw error;
  }
}

async function writeMemo(
  ctx: OrgToolContext,
  to: Memo["to"],
  subject: string,
  body: string,
  links: string[],
): Promise<Memo> {
  const memo: Memo = {
    schemaVersion: ORG_SCHEMA_VERSIONS.memo as 1,
    id: await ctx.store.nextId("memo"),
    from: ctx.seat.id,
    to,
    subject: subject.slice(0, 200),
    body: body.slice(0, 16_000),
    links: links.slice(0, 20),
    createdAt: (ctx.now ?? Date.now)(),
  };
  return ctx.store.put("memo", memo, { actor: ctx.seat.id, reason: "memo" });
}

async function ticketComment(ctx: OrgToolContext, args: Record<string, unknown>): Promise<ContextItem[]> {
  const ticket = await loadTicket(ctx, args);
  const text = str(args, "text");
  if (!text) {
    throw new OrgToolError("text is required");
  }
  const to: Memo["to"] = ticket.assignee
    ? { kind: "seat", seat: ticket.assignee }
    : { kind: "seat", seat: ticket.reporter };
  const memo = await writeMemo(ctx, to, `Comment on ${ticket.id}`, text, [ticket.id]);
  return item(`Commented on ${ticket.id}`, `${memo.id} to ${to.seat}`);
}

async function ticketScopeRequest(ctx: OrgToolContext, args: Record<string, unknown>): Promise<ContextItem[]> {
  assertOrgAction(ctx.seat.id, ctx.charter, "scope.request");
  const ticket = await loadTicket(ctx, args);
  const paths = strList(args, "paths") ?? [];
  if (!paths.length) {
    throw new OrgToolError("paths is required");
  }
  const bad = paths.find((p) => !scopePathSchema.safeParse(p).success);
  if (bad) {
    throw new OrgToolError(`not a workspace-relative path: ${bad}`);
  }
  if (ticket.assignee && ticket.assignee !== ctx.seat.id) {
    throw new OrgToolError(`only the assignee (${ticket.assignee}) asks to extend ${ticket.id}`);
  }
  const reason = str(args, "text") ?? "(none given)";
  const request = await fileScopeChange(
    { store: ctx.store, now: ctx.now ?? Date.now },
    { ticket, from: ctx.seat.id, paths, reason },
  );
  if (!request) {
    return item(`Scope of ${ticket.id}`, "Those paths are already in scope, or already requested.");
  }
  const owners = ctx.env.ownersOf?.(paths) ?? [];
  const reviewer = owners.find((s) => ctx.env.roleOf(s) === "tech-lead") ?? ticket.reporter;
  const memo = await writeMemo(
    ctx,
    { kind: "seat", seat: reviewer },
    `Scope change request ${request.id} on ${ticket.id}`,
    `Paths: ${request.paths.join(", ")}\nReason: ${reason}`,
    [ticket.id, request.id],
  );
  return item(
    `Scope change requested on ${ticket.id}`,
    `${request.id} filed (${memo.id} to ${reviewer}). It is decided when this session ends. Do not edit those paths until the scope is extended; keep working inside scope.`,
  );
}

// ---------------------------------------------------------------------------
// builtin_org_memo / _handoff / _decision / _board

async function memoImpl(ctx: OrgToolContext, args: Record<string, unknown>): Promise<ContextItem[]> {
  const subject = str(args, "subject");
  const body = typeof args.body === "string" ? args.body : undefined;
  if (!subject || body === undefined) {
    throw new OrgToolError("subject and body are required");
  }
  const toSeat = str(args, "to_seat");
  const toTeam = str(args, "to_team");
  let to: Memo["to"];
  if (toSeat && !toTeam) {
    if (!ctx.env.roleOf(toSeat) && toSeat !== "ceo") {
      throw new OrgToolError(`unknown seat ${toSeat}`);
    }
    if (toSeat === "ceo") {
      throw new OrgToolError("seats reach the CEO only through a decision request");
    }
    to = { kind: "seat", seat: toSeat };
  } else if (toTeam && !toSeat) {
    if (!ctx.teams.includes(toTeam)) {
      throw new OrgToolError(`unknown team ${toTeam}`);
    }
    to = { kind: "team", team: toTeam };
  } else {
    throw new OrgToolError("give exactly one of to_seat or to_team");
  }
  const links = (strList(args, "links") ?? []).filter((l) => artifactKindOf(l));
  const memo = await writeMemo(ctx, to, subject, body, links);
  return item(`Memo ${memo.id}`, `${memo.id} sent.`);
}

async function handoffImpl(ctx: OrgToolContext, args: Record<string, unknown>): Promise<ContextItem[]> {
  const ticket = await loadTicket(ctx, args);
  if (ticket.assignee !== ctx.seat.id && ctx.ticketId !== ticket.id) {
    throw new OrgToolError(`only a seat working ${ticket.id} can hand it off`);
  }
  const stateOfWork = str(args, "state_of_work");
  const nextStep = str(args, "next_step");
  if (!stateOfWork || !nextStep) {
    throw new OrgToolError("state_of_work and next_step are required");
  }
  const toSeat = str(args, "to_seat");
  if (toSeat && !ctx.env.roleOf(toSeat)) {
    throw new OrgToolError(`unknown seat ${toSeat}`);
  }
  const handoff: Handoff = {
    schemaVersion: ORG_SCHEMA_VERSIONS.handoff as 1,
    id: await ctx.store.nextId("handoff"),
    ticketId: ticket.id,
    from: ctx.seat.id,
    to: toSeat,
    reason: oneOf(str(args, "reason"), SEAT_HANDOFF_REASONS, "reason") ?? "end_of_shift",
    stateOfWork: stateOfWork.slice(0, 8_000),
    nextStep: nextStep.slice(0, 2_000),
    gotchas: (strList(args, "gotchas") ?? []).map((g) => g.slice(0, 1_000)).slice(0, 20),
    createdAt: (ctx.now ?? Date.now)(),
  };
  const saved = await ctx.store.put("handoff", handoff, { actor: ctx.seat.id, reason: "handoff" });
  return item(`Handoff ${saved.id}`, `${saved.id} written for ${ticket.id}.`);
}

async function decisionImpl(ctx: OrgToolContext, args: Record<string, unknown>): Promise<ContextItem[]> {
  assertOrgAction(ctx.seat.id, ctx.charter, "decision.open");
  const question = str(args, "question");
  if (!question) {
    throw new OrgToolError("question is required");
  }
  const rawOptions = Array.isArray(args.options) ? args.options : [];
  const options = rawOptions.map((o, i) => {
    const rec = (o && typeof o === "object" ? o : { label: String(o) }) as Record<string, unknown>;
    const label = typeof rec.label === "string" ? rec.label.trim() : "";
    const id =
      typeof rec.id === "string" && /^[a-z0-9][a-z0-9-]{0,31}$/.test(rec.id) ? rec.id : `option-${i + 1}`;
    return {
      id,
      label: label.slice(0, 200) || id,
      consequence: typeof rec.consequence === "string" ? rec.consequence.slice(0, 2_000) : undefined,
    };
  });
  const blocking = (strList(args, "blocking") ?? []).filter((id) => artifactKindOf(id) === "ticket");
  const decision: DecisionRequest = {
    schemaVersion: ORG_SCHEMA_VERSIONS.decision as 1,
    id: await ctx.store.nextId("decision"),
    from: ctx.seat.id,
    question: question.slice(0, 2_000),
    options,
    recommendation: str(args, "recommendation"),
    blocking,
    state: "open",
    createdAt: (ctx.now ?? Date.now)(),
  };
  const saved = await ctx.store.put("decision", decision, { actor: ctx.seat.id, reason: "decision requested" });
  return item(`Decision ${saved.id}`, `${saved.id} is in the CEO inbox.`);
}

async function boardImpl(ctx: OrgToolContext, args: Record<string, unknown>): Promise<ContextItem[]> {
  const limit = Math.min(Math.max(Number(args.limit) || 50, 1), 200);
  const query = str(args, "query");
  if (query) {
    const hits = await ctx.store.search(query, { kinds: ["ticket", "memo", "rfc", "handoff"], limit });
    return item("Board search", hits.length ? hits.map((h) => `${h.id} (${h.kind})`).join("\n") : "No matches.");
  }
  const states = strList(args, "states");
  for (const s of states ?? []) {
    oneOf(s, TICKET_STATES, "states");
  }
  const assignee = str(args, "assignee");
  const epic = str(args, "epic_id");
  const { rows } = await ctx.store.list("ticket", { states });
  const shown = rows
    .filter((t) => (!assignee || t.assignee === assignee) && (!epic || t.epicId === epic))
    .slice(0, limit);
  return item("Board", shown.length ? shown.map(formatTicketLine).join("\n") : "No tickets.");
}

// ---------------------------------------------------------------------------
// Entry

export function isOrgToolContext(value: unknown): value is OrgToolContext {
  const v = value as Partial<OrgToolContext> | undefined;
  return Boolean(v && v.store && v.seat && v.charter && v.env);
}

/** Run one org tool call as the context's seat. Throws on refusal. */
export async function runOrgTool(
  name: string,
  args: Record<string, unknown>,
  ctx: OrgToolContext,
): Promise<ContextItem[]> {
  if (!orgToolNamesForCharter(ctx.charter).includes(name)) {
    throw new OrgToolError(`${name} is not available to seat ${ctx.seat.id}`);
  }
  try {
    switch (name) {
      case BuiltInToolNames.OrgTicket: {
        const action = str(args, "action");
        switch (action) {
          case "create":
            return await ticketCreate(ctx, args);
          case "update":
            return await ticketUpdate(ctx, args);
          case "transition":
            return await ticketTransition(ctx, args);
          case "comment":
            return await ticketComment(ctx, args);
          case "scope_request":
            return await ticketScopeRequest(ctx, args);
          case "get":
            return item("Ticket", formatTicketDetail(await loadTicket(ctx, args)));
          default:
            throw new OrgToolError("action must be create, update, transition, comment, scope_request, or get");
        }
      }
      case BuiltInToolNames.OrgMemo:
        return await memoImpl(ctx, args);
      case BuiltInToolNames.OrgHandoff:
        return await handoffImpl(ctx, args);
      case BuiltInToolNames.OrgDecision:
        return await decisionImpl(ctx, args);
      case BuiltInToolNames.OrgBoard:
        return await boardImpl(ctx, args);
      default:
        throw new OrgToolError(`unknown org tool ${name}`);
    }
  } catch (error) {
    if (error instanceof OrgPolicyError) {
      throw new OrgToolError(error.message);
    }
    throw error;
  }
}

/** `callTool` route: needs `extras.org` (seat sessions set it). */
export async function orgToolImpl(
  name: string,
  args: Record<string, unknown>,
  extras: ToolExtras,
): Promise<ContextItem[]> {
  const ctx = (extras as ToolExtras & { org?: unknown }).org;
  if (!isOrgToolContext(ctx)) {
    throw new OrgToolError(`${name} is only available inside a Knox Department seat session`);
  }
  return runOrgTool(name, args, ctx);
}

/** Definitions this seat is offered, plus a direct executor (for `runSeatSession`). */
export function seatOrgTools(ctx: OrgToolContext): {
  tools: Tool[];
  execute: (tool: Tool, args: Record<string, unknown>) => Promise<ContextItem[]>;
} {
  const names = new Set(orgToolNamesForCharter(ctx.charter));
  return {
    tools: orgTools.filter((t) => names.has(t.function.name)),
    execute: (tool, args) => runOrgTool(tool.function.name, args, ctx),
  };
}
