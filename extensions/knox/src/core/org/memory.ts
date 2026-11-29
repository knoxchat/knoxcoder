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

import type { StaffedSeat } from "./orgChart";
import type { Ticket } from "./types";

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

export interface OrgMemoryPort {
  recall(input: { query: string; scopes: string[]; limit: number }): Promise<OrgMemoryHit[]>;
  /** ORG-081 (Librarian). Returns the memory id, or undefined when not stored. */
  write?(input: OrgMemoryWrite): Promise<string | undefined>;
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

/** The memory section for a seat session, or undefined (no port, nothing found, or the port failed). */
export async function seatMemoryBlock(
  port: OrgMemoryPort | undefined,
  staffed: Pick<StaffedSeat, "seat" | "charter">,
  ticket: Ticket | undefined,
  limit = 6,
): Promise<string | undefined> {
  if (!port || !ticket) {
    return undefined;
  }
  try {
    const hits = await port.recall({ query: ticketMemoryQuery(ticket), scopes: seatMemoryScopes(staffed, ticket), limit });
    if (!hits.length) {
      return undefined;
    }
    return hits
      .slice(0, limit)
      .map((h) => `- ${h.scopeMatch ? "[scoped] " : ""}${h.title}: ${h.text.replace(/\s+/g, " ").slice(0, 600)} (memory ${h.id})`)
      .join("\n");
  } catch {
    return undefined;
  }
}

/** The Memory Brain as the port. Loaded lazily so the org code never pulls the Brain in tests. */
export function createBrainMemoryPort(options: { sessionId?: string } = {}): OrgMemoryPort {
  return {
    async recall({ query, scopes, limit }) {
      const { BrainManager } = await import("../context/memory/brain/BrainManager.js");
      const r = await BrainManager.recall({ query, scopes, limit, include_episodic: false, session_id: options.sessionId });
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
        session_id: options.sessionId,
        src: "assistant",
      });
      return id > 0 ? String(id) : undefined;
    },
  };
}
