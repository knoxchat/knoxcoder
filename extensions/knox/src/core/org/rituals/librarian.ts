/**
 * Librarian (ORG-081): after a ticket lands, and after a retro, the
 * Librarian seat distils what the department learned into scoped memories
 * with citations.
 *
 * Code builds everything the seat may read (review findings, bounces,
 * handoff gotchas, scope decisions, the files that changed) and the list of
 * citations it may use. The seat proposes `memory_entries`; code keeps an
 * entry only when:
 *
 *  - its scope is one this ticket can speak for: the ticket, a file it
 *    changed or named, the team that owns those files, a role, or the
 *    project;
 *  - it cites at least one offered artifact (ticket, change request,
 *    checkpoint, review, incident) and nothing else;
 *  - its text is a real sentence (not too short, not too long).
 *
 * Kept entries go through the Brain's normal write path (`OrgMemoryPort`
 * → `BrainManager.store`: sanitiser, secret redaction, dedupe, filler gate),
 * tagged with their scope and the ticket. A memo to the EM records what was
 * filed. Memory is never a gate: a missing seat, port, or a failed session
 * files nothing and stops nothing.
 */

import { seatsWithRole, type Department } from "../department";
import { findRecord, recordMade } from "../work";
import { listLandingRecords, type LandingMemoryKind } from "../landings";
import { literalScopeFiles, memoryToken } from "../memory";
import { ORG_ROLES, ORG_SCHEMA_VERSIONS, type Memo, type Ticket } from "../types";
import { currentChangeRequest } from "../workflow";

export interface LibrarianInput {
  ticketId: string;
  trigger: "landed" | "retro" | "postmortem";
  /** Workspace checkpoint of the land, when known. */
  checkpointId?: string;
  /** Extra data for a retro (ORG-086): what went wrong, action items. */
  notes?: { title: string; body: string }[];
  /** Extra citable ids (retro tickets, incidents). */
  cites?: string[];
}

export interface LibrarianResult {
  stored: { id: string; scope: string; text: string; cites: string[]; kind: LandingMemoryKind; replaces?: string }[];
  dropped: { text: string; reason: string }[];
  skipped?: string;
}

const MIN_TEXT = 20;
const MAX_TEXT = 1_000;
const MAX_ENTRIES = 8;

/** Scopes this ticket can speak for. */
export function allowedLibrarianScopes(dep: Pick<Department, "ownership">, ticket: Ticket, changedFiles: readonly string[]) {
  const files = new Set([...changedFiles, ...literalScopeFiles(ticket.scope)].map((f) => f.toLowerCase()));
  const teams = new Set(
    [...dep.ownership.ownersOf([...changedFiles, ...ticket.scope]).owners.values()].map((o) => o.team).filter((t): t is string => Boolean(t)),
  );
  return {
    files,
    teams,
    check(scope: string): string | undefined {
      const raw = scope.trim();
      const lower = raw.toLowerCase();
      if (lower === "project") {
        return "project";
      }
      const [kind, ...rest] = raw.split(":");
      const value = rest.join(":").trim();
      switch (kind.toLowerCase()) {
        case "ticket":
          return value.toUpperCase() === ticket.id ? `ticket:${ticket.id}` : undefined;
        case "file":
          return files.has(value.replace(/^\.\//, "").toLowerCase()) ? `file:${value.replace(/^\.\//, "")}` : undefined;
        case "team":
          return teams.has(value) ? `team:${value}` : undefined;
        case "role":
          return (ORG_ROLES as readonly string[]).includes(value) ? `role:${value}` : undefined;
        default:
          return undefined;
      }
    },
  };
}

/** Code-built facts about the ticket's life, for the Librarian to read. */
async function lessons(dep: Department, ticket: Ticket): Promise<{ sections: { title: string; body: string }[]; cites: Set<string>; evidence: Set<string>; files: string[] }> {
  const cites = new Set<string>([ticket.id]);
  // Artifacts that show something happened, beyond the change itself.
  const evidence = new Set<string>();
  const sections: { title: string; body: string }[] = [];
  const cr = await currentChangeRequest(dep.store, ticket.id);
  const files = cr ? Object.keys(cr.diffstat).sort() : [];
  if (cr) {
    cites.add(cr.id);
    sections.push({ title: `Change ${cr.id}`, body: `Files: ${files.join(", ") || "(none)"}` });
  }
  const reviews = (await dep.store.list("review")).rows.filter((r) => cr && r.changeRequestId === cr.id && r.findings.length);
  for (const r of reviews) {
    cites.add(r.id);
    evidence.add(r.id);
    sections.push({
      title: `Review ${r.id} (${r.verdict}) by ${r.reviewer}`,
      body: r.findings.map((f) => `- [${f.severity}] ${f.file}${f.line ? `:${f.line}` : ""} ${f.message}`).join("\n"),
    });
  }
  const history = await dep.store.history("ticket", ticket.id);
  const bounces = history.filter((e) => e.actor && (e.row as { state?: string } | null)?.state === "in_progress" && e.reason && /bounce|red|conflict|changed on the tree/i.test(e.reason));
  if (bounces.length) {
    evidence.add(ticket.id);
    sections.push({ title: "Bounced by the merge queue", body: bounces.map((e) => `- ${e.reason}`).join("\n") });
  }
  for (const e of history) {
    const m = /checkpoint (\S+)/.exec(e.reason ?? "");
    if (m && (e.row as { state?: string } | null)?.state === "landed") {
      cites.add(m[1]);
    }
  }
  const handoffs = (await dep.store.list("handoff")).rows.filter((h) => h.ticketId === ticket.id && h.gotchas.length);
  if (handoffs.length) {
    for (const h of handoffs) {
      cites.add(h.id);
      evidence.add(h.id);
    }
    sections.push({ title: "Handoff gotchas", body: handoffs.flatMap((h) => h.gotchas.map((g) => `- ${h.id} ${g}`)).join("\n") });
  }
  const scopes = (await dep.store.list("scopeChange")).rows.filter((r) => r.ticketId === ticket.id && r.state !== "open");
  if (scopes.length) {
    for (const r of scopes) {
      cites.add(r.id);
      evidence.add(r.id);
    }
    sections.push({ title: "Scope decisions", body: scopes.map((r) => `- ${r.id} ${r.state}: ${r.paths.join(", ")}${r.note ? ` (${r.note})` : ""}`).join("\n") });
  }
  return { sections, cites, evidence, files };
}

/**
 * ORG-185: undoing the landing closes `state` rows and keeps lessons, so
 * doubt goes to `state`. A lesson from a landing must cite something that
 * happened besides the change; retros and postmortems only teach lessons.
 */
export function entryKind(trigger: LibrarianInput["trigger"], asked: LandingMemoryKind | undefined, cites: readonly string[], evidence: ReadonlySet<string>): LandingMemoryKind {
  if (trigger !== "landed") {
    return "lesson";
  }
  return asked === "lesson" && cites.some((c) => evidence.has(c)) ? "lesson" : "state";
}

/** Open `state` rows earlier landings filed about the files this one changed. */
async function earlierFacts(dep: Department, ticketId: string, files: readonly string[]): Promise<Map<string, string>> {
  const scopes = new Set(files.map((f) => `file:${f}`.toLowerCase()));
  const here = findRecord(dep, (r) => r.ticketId === ticketId);
  if (!here || !dep.memory?.titles) {
    return new Map();
  }
  const ids = listLandingRecords(here.dep)
    .filter((r) => r.seq < here.record.seq && r.work?.status === "live")
    .flatMap((r) => r.work!.memoriesMade.filter((m) => m.kind === "state" && !m.closed && scopes.has(m.scope.toLowerCase())).map((m) => m.id));
  return ids.length ? dep.memory.titles([...new Set(ids)].slice(-20)).catch(() => new Map()) : new Map();
}

export async function runLibrarian(dep: Department, input: LibrarianInput): Promise<LibrarianResult> {
  const result: LibrarianResult = { stored: [], dropped: [] };
  const librarian = seatsWithRole(dep.chart, "librarian")[0];
  if (!librarian) {
    return { ...result, skipped: "no Librarian seat" };
  }
  if (!dep.memory?.write) {
    return { ...result, skipped: "no memory to write to" };
  }
  const ticket = await dep.store.get("ticket", input.ticketId);
  if (!ticket) {
    return { ...result, skipped: `no ticket ${input.ticketId}` };
  }
  const facts = await lessons(dep, ticket);
  if (input.checkpointId) {
    facts.cites.add(input.checkpointId);
  }
  for (const c of input.cites ?? []) {
    facts.cites.add(c);
    facts.evidence.add(c);
  }
  const earlier = input.trigger === "landed" ? await earlierFacts(dep, ticket.id, facts.files) : new Map<string, string>();
  const allowed = allowedLibrarianScopes(dep, ticket, facts.files);
  const scopeHint = [
    `ticket:${ticket.id}`,
    ...[...allowed.files].map((f) => `file:${f}`),
    ...[...allowed.teams].map((t) => `team:${t}`),
    "role:<role>",
    "project",
  ];
  const session = await dep
    .runSeat({
      seatId: librarian.seat.id,
      output: "memory_entries",
      ticket,
      epicId: ticket.epicId,
      sections: [
        ...facts.sections,
        ...(input.notes ?? []),
        ...(earlier.size ? [{ title: "Earlier facts about these files", body: [...earlier].map(([id, title]) => `- ${memoryToken(id)} ${title}`).join("\n") }] : []),
        { title: "Scopes you may use", body: scopeHint.join("\n") },
        { title: "Citations you may use", body: [...facts.cites].join("\n") },
      ],
      task:
        input.trigger === "postmortem"
          ? `Record what the department must remember from this postmortem on ${ticket.id}: the failure mode, the check that would have caught it, and where it bites. Prefer the owning team's scope (team:<id>) or the files involved. One fact per entry, each with a scope and at least one citation.`
          : input.trigger === "retro"
          ? `Record what the department should remember from this retro on ${ticket.id}: gotchas, decisions, and patterns that will matter again. One fact per entry, each with a scope and at least one citation. Skip anything obvious.`
          : `Record what the department should remember from ${ticket.id}: gotchas, decisions, and patterns that will matter again. One fact per entry, each with a scope and at least one citation. Skip anything obvious. Mark each entry "state" (how the code is now; wrong once this change is undone) or "lesson" (true even then; cite the review, handoff, or scope decision that showed it). If an entry makes one of the earlier facts untrue, name it in "supersedes".`,
      maxSteps: 6,
    })
    .catch((error) => ({ ok: false as const, error: error instanceof Error ? error.message : String(error) }));
  if (!session.ok) {
    return { ...result, skipped: `librarian session failed: ${session.error}` };
  }
  for (const entry of session.output.entries.slice(0, MAX_ENTRIES * 2)) {
    const text = entry.text.replace(/\s+/g, " ").trim();
    if (result.stored.length >= MAX_ENTRIES) {
      result.dropped.push({ text, reason: "too many entries" });
      continue;
    }
    const scope = allowed.check(entry.scope);
    if (!scope) {
      result.dropped.push({ text, reason: `scope ${entry.scope} is not one ${ticket.id} can speak for` });
      continue;
    }
    const cites = [...new Set(entry.cites.filter((c) => facts.cites.has(c)))];
    if (!cites.length) {
      result.dropped.push({ text, reason: "no citation from the offered list" });
      continue;
    }
    if (text.length < MIN_TEXT || text.length > MAX_TEXT) {
      result.dropped.push({ text, reason: "not a single fact of a useful length" });
      continue;
    }
    const kind = entryKind(input.trigger, entry.kind, cites, facts.evidence);
    const id = await dep.memory
      .write({
        title: text.slice(0, 80),
        content: `${text}\n\nSources: ${cites.join(", ")}`,
        scopes: [...new Set([scope, `ticket:${ticket.id}`])],
        category: input.trigger === "retro" ? "insight" : "error_fix",
      })
      .catch(() => undefined);
    if (id) {
      result.stored.push({ id, scope, text, cites, kind });
      const old = [...earlier.keys()].find((x) => entry.supersedes === memoryToken(x) || entry.supersedes === x);
      if (old && (await dep.memory.supersede?.(old, id, `${ticket.id}: ${text.slice(0, 120)}`).catch(() => false))) {
        result.stored.at(-1)!.replaces = old;
        earlier.delete(old);
      }
    } else {
      result.dropped.push({ text, reason: "the memory gate did not admit it" });
    }
  }
  if (input.trigger === "landed") {
    await recordMade(dep, ticket.id, result.stored.map(({ id, kind, scope, replaces }) => ({ id, kind, scope, ...(replaces ? { replaces } : {}) })));
  }
  const em = seatsWithRole(dep.chart, "engineering-manager")[0];
  if (result.stored.length && em) {
    const memo: Memo = {
      schemaVersion: ORG_SCHEMA_VERSIONS.memo as 1,
      id: await dep.store.nextId("memo"),
      from: librarian.seat.id,
      to: { kind: "seat", seat: em.seat.id },
      subject: `Knowledge filed from ${ticket.id} (${input.trigger})`.slice(0, 200),
      body: result.stored.map((s) => `- memory ${s.id} [${s.scope}] ${s.text} (${s.cites.join(", ")})`).join("\n").slice(0, 16_000),
      links: [ticket.id],
      createdAt: dep.now(),
    };
    await dep.store.put("memo", memo, { actor: librarian.seat.id, reason: "knowledge filed" });
  }
  return result;
}
