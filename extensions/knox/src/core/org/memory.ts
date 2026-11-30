/**
 * Institutional memory for seats (ORG-080).
 *
 * A seat's session gets the memories of its scopes first: the ticket, the
 * files the ticket names, the seat's team and role, then the project. The
 * scopes are provenance tags on ordinary Memory Brain rows (`brain_tags`,
 * `scope:` namespace), so there is no second store, retrieval stays lexical
 * (fusion as today, contract I-8), and erasure covers them.
 *
 * `OrgMemoryPort` keeps the Brain behind an interface: the host uses the
 * real Brain (`createBrainMemoryPort`), the scripted eval an in-memory one.
 * Memory is a hint, never a gate: a failing port means no memory section.
 */

import { createHash } from "node:crypto";

import type { StaffedSeat } from "./orgChart";
import type { Memo, Ticket } from "./types";

export interface OrgMemoryHit {
  id: string;
  title: string;
  text: string;
  /** Carries one of the asked scopes. */
  scopeMatch: boolean;
}

export interface OrgMemoryWrite {
  title: string;
  content: string;
  scopes: string[];
  /** Brain semantic category (`error_fix`, `code_pattern`, `decision`, …). Default `insight`. */
  category?: string;
}

/** A row a landing's undo closed. `closedAt` identifies that closure. */
export interface ClosedMemory {
  id: string;
  closedAt: string;
}

export interface OrgMemoryPort {
  recall(input: { query: string; scopes: string[]; limit: number }): Promise<OrgMemoryHit[]>;
  /** ORG-081 (Librarian). Returns the memory id, or undefined when not stored. */
  write?(input: OrgMemoryWrite): Promise<string | undefined>;
  /** ORG-183: make the landing's checkpoint findable by ticket title. One leaf per checkpoint. */
  indexLanding?(input: { checkpointId: string; label: string; files: readonly string[] }): Promise<void>;
  /** ORG-184: what a landed change was shown and what it cited. Idempotent per change request. */
  credit?(input: { crId: string; injected: readonly string[]; cited: readonly string[] }): Promise<void>;
  /** ORG-184: the landing was undone; its credit no longer stands. Idempotent. */
  withdrawCredit?(crId: string): Promise<void>;
  /** ORG-184: a postmortem names these memories as misleading. Idempotent per change request. */
  markHarmful?(crId: string, ids: readonly string[]): Promise<void>;
  titles?(ids: readonly string[]): Promise<Map<string, string>>;
  /** ORG-185: close rows whose landings are undone. Returns the ones this call closed. */
  closeState?(input: { ids: readonly string[]; deadTickets: readonly string[]; reason: string }): Promise<ClosedMemory[]>;
  /** ORG-185: reopen exactly these closures. Returns the ids reopened. */
  reopenState?(rows: readonly ClosedMemory[], reason: string): Promise<string[]>;
  /** ORG-185: a newer fact replaces an older one, if the trust order allows it. */
  supersede?(oldId: string, newId: string, reason: string): Promise<boolean>;
  /** ORG-185: the replacement was undone; the older fact stands again. */
  unsupersede?(oldId: string, newId: string, reason: string): Promise<boolean>;
}

/** How a seat sees, and cites, a memory. */
export function memoryToken(id: string): string {
  return `[mem:semantic:${id}]`;
}

/** Ids a seat cited, limited to those it was shown. */
export function citedMemories(text: string, shown: readonly string[]): string[] {
  const cited = new Set([...text.matchAll(/\[mem:semantic:([A-Za-z0-9_-]+)\]/gi)].map((m) => m[1]));
  return [...new Set(shown)].filter((id) => cited.has(id));
}

const MAX_FILE_SCOPES = 12;

/** Literal file paths in a ticket scope (globs name no single file). */
export function literalScopeFiles(scope: readonly string[]): string[] {
  return scope.filter((g) => !/[*?[\]{}]/.test(g) && /\.[A-Za-z0-9]+$/.test(g)).slice(0, MAX_FILE_SCOPES);
}

/** Scopes a seat retrieves, most specific first. */
export function seatMemoryScopes(staffed: Pick<StaffedSeat, "seat" | "charter">, ticket?: Pick<Ticket, "id" | "scope">): string[] {
  const out: string[] = [];
  if (ticket) {
    out.push(`ticket:${ticket.id}`, ...literalScopeFiles(ticket.scope).map((f) => `file:${f}`));
  }
  if (staffed.seat.team) {
    out.push(`team:${staffed.seat.team}`);
  }
  // The charter's own memory scopes (same syntax), then role and project.
  out.push(...staffed.seat.memoryScope, `role:${staffed.charter.role}`, "project");
  return [...new Set(out)];
}

/** Lexical query from the ticket text (title, criteria, start of the description). */
export function ticketMemoryQuery(ticket: Pick<Ticket, "title" | "description" | "acceptance">): string {
  return [ticket.title, ...ticket.acceptance.map((a) => a.text), ticket.description.slice(0, 400)].join(" ").slice(0, 1_000);
}

export interface SeatMemory {
  text: string;
  ids: string[];
}

/** One recalled memory as a seat sees it. */
export function memoryLine(h: Pick<OrgMemoryHit, "id" | "title" | "text" | "scopeMatch">): string {
  return `- ${memoryToken(h.id)} ${h.scopeMatch ? "[scoped] " : ""}${h.title}: ${h.text.replace(/\s+/g, " ").slice(0, 600)}`;
}

/**
 * The memory section for a seat session, or undefined (no port, nothing found,
 * or the port failed). Without a ticket (planning), `query` is the request text.
 */
export async function seatMemoryBlock(
  port: OrgMemoryPort | undefined,
  staffed: Pick<StaffedSeat, "seat" | "charter">,
  ticket: Ticket | undefined,
  options: { query?: string; limit?: number } = {},
): Promise<SeatMemory | undefined> {
  const query = ticket ? ticketMemoryQuery(ticket) : options.query?.trim().slice(0, 1_000);
  if (!port || !query) {
    return undefined;
  }
  const limit = options.limit ?? 6;
  try {
    const hits = (await port.recall({ query, scopes: seatMemoryScopes(staffed, ticket), limit })).slice(0, limit);
    return hits.length ? { text: hits.map(memoryLine).join("\n"), ids: hits.map((h) => h.id) } : undefined;
  } catch {
    return undefined;
  }
}

/** The Department's own Brain session for a project (ORG-182). Never the active chat session. */
export function orgBrainSessionId(workspaceDir: string): string {
  return `org:${createHash("sha256").update(workspaceDir).digest("hex").slice(0, 32)}`;
}

export interface FiledMemory {
  id: number;
  ticketId: string;
}

const FILED_LINE = /^- memory (\d+) \[/gm;

/** Memories the Librarian filed, from its memos (`Knowledge filed from KX-12 …`). */
export function filedMemories(memos: readonly Pick<Memo, "subject" | "body" | "links">[]): FiledMemory[] {
  const out: FiledMemory[] = [];
  for (const m of memos) {
    const ticketId = /^Knowledge filed from (KX-\d+) /.exec(m.subject)?.[1];
    if (ticketId && m.links.includes(ticketId)) {
      out.push(...[...m.body.matchAll(FILED_LINE)].map((x) => ({ id: Number(x[1]), ticketId })));
    }
  }
  return out;
}

export interface BrainMemoryPortOptions {
  /**
   * The workspace folder exactly as chat turns name it to the Brain
   * (`ide.getWorkspaceDirs()[0]`): the project id is a hash of that string.
   */
  workspaceDir: string;
  /** Rows filed before ORG-182, which were stored without a project. */
  filed?: () => Promise<readonly FiledMemory[]>;
}

/** The Memory Brain as the port. Loaded lazily so the org code never pulls the Brain in tests. */
export function createBrainMemoryPort(options: BrainMemoryPortOptions): OrgMemoryPort {
  const sessionId = orgBrainSessionId(options.workspaceDir);
  let adopted: Promise<unknown> | undefined;
  // Every read and write names this session, so default project scoping keeps
  // them in the project. `trackSession` is not used: it would make this the
  // user's active chat session. Checked each time: a privacy wipe drops it.
  const session = async () => {
    const { BrainStore } = await import("../context/memory/brain/BrainStore.js");
    if (!(await BrainStore.getSession(sessionId))) {
      await BrainStore.createSession(sessionId, "Knox Department", options.workspaceDir);
      await BrainStore.updateSession(sessionId, { is_active: false });
    }
    adopted ??= (async () => {
      const filed = (await options.filed?.()) ?? [];
      const { adoptScopedMemories } = await import("../context/memory/brain/store/scopeTags.js");
      if (await adoptScopedMemories(sessionId, filed.map((f) => ({ id: f.id, scope: `ticket:${f.ticketId}` })))) {
        const { invalidateMemoryCaches } = await import("../context/memory/brain/manager/helpers.js");
        invalidateMemoryCaches();
      }
    })().catch(() => undefined);
    await adopted;
    return sessionId;
  };
  // Change request ids repeat across projects; the session id does not.
  const turnId = (crId: string) => `${sessionId}:${crId}`;
  const numericId = (id: string) => /^[1-9]\d*$/.test(id);
  const changed = async (action: string, ids: readonly number[], reason: string) => {
    if (!ids.length) {
      return;
    }
    const [{ BrainStore }, { invalidateMemoryCaches }, { MemorySnapshot }] = await Promise.all([
      import("../context/memory/brain/BrainStore.js"),
      import("../context/memory/brain/manager/helpers.js"),
      import("../context/memory/brain/MemorySnapshot.js"),
    ]);
    invalidateMemoryCaches();
    MemorySnapshot.invalidateAll();
    for (const id of ids) {
      await BrainStore.auditLog(`org_${action}`, "semantic", id, { reason });
    }
  };
  return {
    async recall({ query, scopes, limit }) {
      const { BrainManager } = await import("../context/memory/brain/BrainManager.js");
      const r = await BrainManager.recall({ query, scopes, limit, include_episodic: false, session_id: await session() });
      return (r.semantic as { id: number; title: string; content: string; scope_match?: boolean }[]).map((m) => ({
        id: String(m.id),
        title: m.title,
        text: m.content,
        scopeMatch: Boolean(m.scope_match),
      }));
    },
    async write({ title, content, scopes, category }) {
      const { BrainManager } = await import("../context/memory/brain/BrainManager.js");
      const { isSemanticCategory } = await import("../context/memory/brain/types.js");
      const { AutoMemory } = await import("../context/memory/brain/AutoMemory.js");
      // Same gates as the post-turn writer: filler is never stored; `store`
      // sanitises, redacts secrets, and dedupes by content hash.
      if (AutoMemory.isFillerOnly(content)) {
        return undefined;
      }
      const id = await BrainManager.store({
        category: (category && isSemanticCategory(category) ? category : "insight") as never,
        title,
        content,
        scopes,
        session_id: await session(),
        src: "assistant",
      });
      return id > 0 ? String(id) : undefined;
    },
    async indexLanding({ checkpointId, label, files }) {
      const { indexWorkspaceCheckpointMetadata } = await import("../context/soul/recordSoulEvent.js");
      const { adoptCheckpointLeaf } = await import("../context/memory/brain/store/orgKnowledge.js");
      const session_id = await session();
      const leaf = await indexWorkspaceCheckpointMetadata({ workspaceCheckpointId: checkpointId, label, sessionId: session_id, files: [...files] });
      if (leaf > 0) {
        await adoptCheckpointLeaf(leaf, session_id);
      }
    },
    async credit({ crId, injected, cited }) {
      const { applyUncitedInjection, memoryCiteToken, persistAttributionDecision } = await import("../context/memory/brain/attribution.js");
      const { BrainStore } = await import("../context/memory/brain/BrainStore.js");
      const session_id = await session();
      const turn_id = turnId(crId);
      const known = new Set((await BrainStore.listAttributionsForTurn(turn_id)).map((r) => r.mem_id));
      for (const id of new Set(injected)) {
        if (!numericId(id) || known.has(id)) {
          continue;
        }
        const cite = { type: "semantic" as const, mem_id: id, token: memoryCiteToken("semantic", id) };
        const used = cited.includes(id);
        await persistAttributionDecision({ turn_id, session_id, cite, injected: true, cited: used, helpful: used ? true : null });
        if (!used) {
          await applyUncitedInjection(cite);
        }
      }
    },
    async withdrawCredit(crId) {
      const { withdrawHelpfulCredit } = await import("../context/memory/brain/store/orgKnowledge.js");
      await withdrawHelpfulCredit(turnId(crId));
    },
    async markHarmful(crId, ids) {
      const { memoryCiteToken, persistAttributionDecision } = await import("../context/memory/brain/attribution.js");
      const session_id = await session();
      for (const id of new Set(ids)) {
        if (numericId(id)) {
          await persistAttributionDecision({ turn_id: `${turnId(crId)}:postmortem`, session_id, cite: { type: "semantic", mem_id: id, token: memoryCiteToken("semantic", id) }, injected: true, cited: true, helpful: false });
        }
      }
    },
    async titles(ids) {
      const { semanticTitles } = await import("../context/memory/brain/store/orgKnowledge.js");
      const found = await semanticTitles(ids.map(Number).filter((n) => n > 0));
      return new Map([...found].map(([id, title]) => [String(id), title]));
    },
    async closeState({ ids, deadTickets, reason }) {
      const { closeOrgRows } = await import("../context/memory/brain/store/orgKnowledge.js");
      const closed = await closeOrgRows({ sessionId: await session(), ids: ids.map(Number), deadTickets });
      await changed("close", closed.map((c) => c.id), reason);
      return closed.map((c) => ({ id: String(c.id), closedAt: c.closedAt }));
    },
    async reopenState(rows, reason) {
      const { reopenOrgRows } = await import("../context/memory/brain/store/orgKnowledge.js");
      const ids = await reopenOrgRows({ sessionId: await session(), rows: rows.map((r) => ({ id: Number(r.id), closedAt: r.closedAt })) });
      await changed("reopen", ids, reason);
      return ids.map(String);
    },
    async supersede(oldId, newId, reason) {
      const { canSupersedeOrgRow } = await import("../context/memory/brain/store/orgKnowledge.js");
      if (!(await canSupersedeOrgRow({ sessionId: await session(), oldId: Number(oldId), newId: Number(newId) }))) {
        return false;
      }
      const { BrainStore } = await import("../context/memory/brain/BrainStore.js");
      const { markSuperseded } = await import("../context/memory/brain/memoryOutcomes.js");
      await markSuperseded(await BrainStore.get(), Number(oldId), Number(newId), reason);
      await changed("supersede", [Number(oldId)], reason);
      return true;
    },
    async unsupersede(oldId, newId, reason) {
      const { unsupersedeOrgRow } = await import("../context/memory/brain/store/orgKnowledge.js");
      const ok = await unsupersedeOrgRow({ sessionId: await session(), oldId: Number(oldId), newId: Number(newId) });
      await changed("unsupersede", ok ? [Number(oldId)] : [], reason);
      return ok;
    },
  };
}
