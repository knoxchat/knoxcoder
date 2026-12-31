/**
 * Retro (ORG-086): when an epic closes, look at what went wrong, file the
 * fixes, and propose charter tweaks the CEO may approve.
 *
 * What went wrong is computed from the record, not asked of a model:
 * merge-queue bounces, red oracle sessions, review rounds, escalations,
 * shift handoffs (doom loops, max steps, budget, compaction), and the token
 * budget. Each fact gets an id (`F1`, `F2`, …).
 *
 * The Engineering Manager seat then proposes `retro`: action items and
 * charter rules, each citing facts or tickets. Code keeps only what cites a
 * real fact, files action items as backlog tickets (`triaged`, for the EM
 * to staff), and turns each charter rule into a DecisionRequest whose
 * `charter.change` effect carries the full diff. Nothing is self-applied:
 * the CEO approves it, and the handler refuses any change that is not to
 * the charter's text (authority, tools, write scope, and output never
 * change through a retro). The Librarian files the lessons (ORG-081).
 */

import fs from "node:fs";

import { unifiedDiff } from "../../context/memory/recipes/merge3";
import { seatsWithRole, type Department } from "../department";
import { registerDecisionEffect } from "../decisionEffects";
import { parseCharter, type Charter } from "../roles/charter";
import { ORG_SCHEMA_VERSIONS, scopePathSchema, type DecisionRequest, type Memo, type Ticket, type TicketState } from "../types";
import { runLibrarian } from "./librarian";

export interface RetroFact {
  id: string;
  kind: "bounce" | "red_oracle" | "review_rounds" | "escalation" | "handoff" | "budget";
  text: string;
  tickets: string[];
  seats: string[];
}

export interface RetroResult {
  facts: RetroFact[];
  summary?: string;
  actionItems: Ticket[];
  charterProposals: DecisionRequest[];
  dropped: { what: string; reason: string }[];
  memoId?: string;
  skipped?: string;
}

function stateOf(row: unknown): TicketState | undefined {
  return (row as { state?: TicketState } | null)?.state;
}

/** What went wrong in an epic, from events, ledger, handoffs, and budget. */
export async function retroFacts(dep: Pick<Department, "store">, epicId: string): Promise<RetroFact[]> {
  const tickets = (await dep.store.list("ticket")).rows.filter((t) => t.epicId === epicId);
  const ids = new Set(tickets.map((t) => t.id));
  const facts: Omit<RetroFact, "id">[] = [];
  for (const t of tickets) {
    const history = await dep.store.history("ticket", t.id);
    let prev: TicketState | undefined;
    let rounds = 0;
    for (const e of history) {
      const s = stateOf(e.row);
      if (!s || s === prev) {
        continue;
      }
      if ((prev === "queued" || prev === "landing") && s === "in_progress") {
        facts.push({ kind: "bounce", text: `${t.id} bounced by the merge queue: ${e.reason ?? "no reason"}`, tickets: [t.id], seats: t.assignee ? [t.assignee] : [] });
      }
      if (s === "changes_requested") {
        rounds++;
      }
      if (s === "escalated") {
        facts.push({ kind: "escalation", text: `${t.id} escalated by ${e.actor}: ${e.reason ?? "no reason"}`, tickets: [t.id], seats: [e.actor] });
      }
      prev = s;
    }
    if (rounds >= 2) {
      facts.push({ kind: "review_rounds", text: `${t.id} needed ${rounds} rounds of review changes`, tickets: [t.id], seats: t.assignee ? [t.assignee] : [] });
    }
  }
  const ledger = (await dep.store.list("ledger")).rows.filter((l) => l.epicId === epicId || (l.ticketId && ids.has(l.ticketId)));
  const reds = new Map<string, { n: number; tickets: Set<string> }>();
  for (const l of ledger.filter((x) => x.oracle === "fail")) {
    const r = reds.get(l.seat) ?? { n: 0, tickets: new Set<string>() };
    r.n++;
    if (l.ticketId) {
      r.tickets.add(l.ticketId);
    }
    reds.set(l.seat, r);
  }
  for (const [seat, r] of [...reds.entries()].sort()) {
    facts.push({ kind: "red_oracle", text: `${seat} had ${r.n} red verify run(s) on ${[...r.tickets].join(", ") || "the epic"}`, tickets: [...r.tickets], seats: [seat] });
  }
  for (const h of (await dep.store.list("handoff")).rows.filter((x) => ids.has(x.ticketId) && x.reason !== "reassign" && x.reason !== "end_of_shift")) {
    facts.push({ kind: "handoff", text: `${h.from} handed off ${h.ticketId} (${h.reason})${h.gotchas.length ? `: ${h.gotchas[0]}` : ""}`, tickets: [h.ticketId], seats: [h.from] });
  }
  const epic = await dep.store.get("epic", epicId).catch(() => undefined);
  const spent = ledger.reduce((s, l) => s + l.tokensIn + l.tokensOut, 0);
  if (epic?.budget?.tokens && spent > epic.budget.tokens) {
    facts.push({ kind: "budget", text: `${epicId} spent ${spent} tokens of a ${epic.budget.tokens} budget`, tickets: [], seats: [] });
  }
  return facts.slice(0, 60).map((f, i) => ({ ...f, id: `F${i + 1}` }));
}

/** The charter text with one more rule line, under its `Rules:` list (added when missing). */
export function charterWithRule(text: string, rule: string): string {
  const line = `- ${rule.replace(/\s+/g, " ").trim()}`;
  const body = text.replace(/\s+$/, "");
  const m = /\n(Rules:)\n/i.exec(body);
  if (!m) {
    return `${body}\n\nRules:\n${line}\n`;
  }
  // Append at the end of the Rules list (the run of "- " lines after the heading).
  const start = m.index + m[0].length;
  const rest = body.slice(start).split("\n");
  let n = 0;
  while (n < rest.length && /^\s*- /.test(rest[n])) {
    n++;
  }
  rest.splice(n, 0, line);
  return `${body.slice(0, start)}${rest.join("\n")}\n`;
}

/** Everything but the prompt body must stay as it is. Returns the first difference, if any. */
export function charterChangeOutsideText(before: Charter, after: Charter): string | undefined {
  const fields: (keyof Charter)[] = ["name", "role", "tier", "readonly", "model", "outputSchema", "escalatesTo"];
  for (const f of fields) {
    if (JSON.stringify(before[f]) !== JSON.stringify(after[f])) {
      return String(f);
    }
  }
  const lists: (keyof Charter)[] = ["tools", "authority", "forbids", "writeScope", "memoryScope"];
  for (const f of lists) {
    if (JSON.stringify(before[f] ?? null) !== JSON.stringify(after[f] ?? null)) {
      return String(f);
    }
  }
  if (JSON.stringify(before.budgetDefault) !== JSON.stringify(after.budgetDefault)) {
    return "budgetDefault";
  }
  return undefined;
}

/** The charter's own file (built-in, global, or workspace). */
async function readCharterSource(charter: Charter): Promise<string | undefined> {
  try {
    return fs.readFileSync(charter.source, "utf8");
  } catch {
    return undefined;
  }
}

export interface RetroOptions {
  /** Current charter file text by charter name (the host reads `charter.source`). */
  charterText?: (charter: Charter) => Promise<string | undefined>;
}

export async function runRetro(dep: Department, epicId: string, options: RetroOptions = {}): Promise<RetroResult> {
  const result: RetroResult = { facts: [], actionItems: [], charterProposals: [], dropped: [] };
  const em = seatsWithRole(dep.chart, "engineering-manager")[0] ?? seatsWithRole(dep.chart, "head-of-engineering")[0];
  if (!em) {
    return { ...result, skipped: "no Engineering Manager seat" };
  }
  result.facts = await retroFacts(dep, epicId);
  if (!result.facts.length) {
    return { ...result, skipped: "nothing went wrong" };
  }
  const epicTickets = (await dep.store.list("ticket")).rows.filter((t) => t.epicId === epicId);
  const citable = new Set([...result.facts.map((f) => f.id), ...epicTickets.map((t) => t.id)]);
  const charters = new Map(dep.chart.seats.map((s) => [s.charter.name, s.charter]));
  const session = await dep
    .runSeat({
      seatId: em.seat.id,
      output: "retro",
      epicId,
      sections: [
        { title: `What went wrong in ${epicId}`, body: result.facts.map((f) => `${f.id}: ${f.text}`).join("\n") },
        { title: "Charters you may propose a rule for", body: [...charters.keys()].sort().join(", ") },
      ],
      task: `Run the retro for ${epicId}. For each real problem above, propose at most one concrete action item (a ticket with checkable acceptance and scope paths) or one charter rule (a single line added to a role's rules). Cite the fact ids. Skip anything that was a one-off.`,
      maxSteps: 6,
    })
    .catch((error) => ({ ok: false as const, error: error instanceof Error ? error.message : String(error) }));
  if (!session.ok) {
    return { ...result, skipped: `retro session failed: ${session.error}` };
  }
  result.summary = session.output.summary;
  for (const item of session.output.actionItems.slice(0, 5)) {
    const cites = item.cites.filter((c) => citable.has(c));
    if (!cites.length) {
      result.dropped.push({ what: item.title, reason: "cites no fact from this retro" });
      continue;
    }
    if (!item.scope.every((p) => scopePathSchema.safeParse(p).success)) {
      result.dropped.push({ what: item.title, reason: "scope is not workspace-relative" });
      continue;
    }
    const now = dep.now();
    const ticket: Ticket = {
      schemaVersion: ORG_SCHEMA_VERSIONS.ticket as 1,
      id: await dep.store.nextId("ticket"),
      type: "chore",
      title: item.title.slice(0, 200),
      description: `Retro action item for ${epicId} (${cites.join(", ")}).\n\n${item.description}`.slice(0, 16_000),
      acceptance: item.acceptance.slice(0, 10).map((text, i) => ({ id: `ac-${i + 1}`, text: text.slice(0, 500), met: false })),
      scope: item.scope.slice(0, 20),
      priority: "P2",
      risk: "L1",
      state: "triaged",
      reporter: em.seat.id,
      deps: [],
      createdAt: now,
      updatedAt: now,
    };
    result.actionItems.push(await dep.store.put("ticket", ticket, { actor: em.seat.id, reason: `retro ${epicId}` }));
  }

  for (const proposal of session.output.charterRules.slice(0, 3)) {
    const cites = proposal.cites.filter((c) => citable.has(c));
    const charter = charters.get(proposal.charter);
    if (!cites.length) {
      result.dropped.push({ what: `${proposal.charter}: ${proposal.rule}`, reason: "cites no fact from this retro" });
      continue;
    }
    if (!charter) {
      result.dropped.push({ what: `${proposal.charter}: ${proposal.rule}`, reason: "no such charter in this org" });
      continue;
    }
    if (/^---|^\s*[a-zA-Z]+:\s/.test(proposal.rule) || proposal.rule.includes("\n")) {
      result.dropped.push({ what: `${proposal.charter}: ${proposal.rule}`, reason: "a rule is one line of prose" });
      continue;
    }
    const before = await (options.charterText ?? readCharterSource)(charter);
    if (before === undefined) {
      result.dropped.push({ what: `${proposal.charter}: ${proposal.rule}`, reason: "the charter text could not be read" });
      continue;
    }
    const after = charterWithRule(before, proposal.rule);
    const parsed = parseCharter(after, charter.source, "workspace");
    const outside = parsed.ok ? charterChangeOutsideText(charter, parsed.charter) : "parse";
    if (outside) {
      result.dropped.push({ what: `${proposal.charter}: ${proposal.rule}`, reason: `would change ${outside}` });
      continue;
    }
    const diff = unifiedDiff(`${charter.name}.md`, before, after, 80);
    const decision: DecisionRequest = {
      schemaVersion: ORG_SCHEMA_VERSIONS.decision as 1,
      id: await dep.store.nextId("decision"),
      from: em.seat.id,
      question: `Retro ${epicId}: add a rule to the ${charter.name} charter? "${proposal.rule}" (${cites.join(", ")})`.slice(0, 2_000),
      options: [
        { id: "approve", label: "Add the rule", consequence: `Writes .knoxcoder/org/roles/${charter.name}.md (workspace override).\n${diff}`.slice(0, 2_000) },
        { id: "decline", label: "Leave the charter as it is" },
      ],
      blocking: [],
      effect: { kind: "charter.change", ref: charter.name, data: { content: after, before: before.slice(0, 16_000) } },
      state: "open",
      createdAt: dep.now(),
    };
    result.charterProposals.push(await dep.store.put("decision", decision, { actor: em.seat.id, reason: `retro ${epicId}` }));
  }

  // Lessons go to the Librarian, for the tickets the facts are about (at most two).
  const lessonTickets = [...new Set(result.facts.flatMap((f) => f.tickets))].slice(0, 2);
  for (const id of lessonTickets) {
    await runLibrarian(dep, {
      ticketId: id,
      trigger: "retro",
      notes: [{ title: `Retro ${epicId}`, body: result.facts.filter((f) => f.tickets.includes(id)).map((f) => `${f.id}: ${f.text}`).join("\n") }],
      cites: result.facts.map((f) => f.id),
    }).catch(() => undefined);
  }

  const memo: Memo = {
    schemaVersion: ORG_SCHEMA_VERSIONS.memo as 1,
    id: await dep.store.nextId("memo"),
    from: em.seat.id,
    to: { kind: "seat", seat: "ceo" },
    subject: `Retro ${epicId}`,
    body: [
      result.summary ?? "",
      "",
      "What went wrong:",
      ...result.facts.map((f) => `- ${f.id} ${f.text}`),
      ...(result.actionItems.length ? ["", "Action items:", ...result.actionItems.map((t) => `- ${t.id} ${t.title}`)] : []),
      ...(result.charterProposals.length ? ["", "Charter changes waiting for you:", ...result.charterProposals.map((d) => `- ${d.id} ${d.question}`)] : []),
    ]
      .join("\n")
      .slice(0, 16_000),
    links: [epicId],
    createdAt: dep.now(),
  };
  result.memoId = (await dep.store.put("memo", memo, { actor: em.seat.id, reason: `retro ${epicId}` })).id;
  return result;
}

/**
 * The `charter.change` handler: re-parse the approved text, refuse anything
 * that is not a text change against the charter as it is now, then write the
 * workspace override.
 */
export function registerCharterChange(options: {
  load: (name: string) => Promise<{ charter: Charter; text: string } | undefined>;
  write: (name: string, text: string) => Promise<string>;
}): () => void {
  return registerDecisionEffect("charter.change", async (_ctx, effect) => {
    const content = effect.data?.content;
    if (!content) {
      return { ok: false, message: "the proposal carries no charter text" };
    }
    const current = await options.load(effect.ref);
    if (!current) {
      return { ok: false, message: `no charter ${effect.ref}` };
    }
    if (effect.data?.before !== undefined && effect.data.before !== current.text.slice(0, 16_000)) {
      return { ok: false, message: `${effect.ref} changed since the retro; propose it again` };
    }
    const parsed = parseCharter(content, current.charter.source, "workspace");
    if (!parsed.ok) {
      return { ok: false, message: `the new charter does not parse: ${parsed.error}` };
    }
    const outside = charterChangeOutsideText(current.charter, parsed.charter);
    if (outside) {
      return { ok: false, message: `refused: the change would alter ${outside}, not only the text` };
    }
    const file = await options.write(effect.ref, content);
    return { ok: true, message: `Charter ${effect.ref} updated: ${file}` };
  });
}
