/**
 * Shared pieces of the ticket stages (ORG-026 … ORG-030).
 */

import fs from "node:fs";
import path from "node:path";

import type { SoulOracle } from "../../context/soul/oracleVerdict";
import type { Department } from "../department";
import { staffedSeat } from "../department";
import { currentChangeRequest } from "../workflow";
import { diffHash, type CapturedChange, type TicketWorktree } from "../worktrees";
import {
  ORG_SCHEMA_VERSIONS,
  type ChangeRequest,
  type Handoff,
  type Review,
  type Rfc,
  type Ticket,
  type TicketState,
} from "../types";

export interface StageOutcome {
  ok: boolean;
  ticket: Ticket;
  /** Why the stage did not advance the ticket (shown to the next seat or the CEO). */
  reason?: string;
}

/** Patches live next to org.sqlite: `<org dir>/patches/CR-n-<hash12>.patch`. */
export function patchFilePath(dep: Department, crId: string, hash: string): string {
  return path.join(path.dirname(dep.store.info.path), "patches", `${crId}-${hash.slice(0, 12)}.patch`);
}

/** Read a CR's patch and prove it is the reviewed head (sha-256 = headDiffHash). */
export function readPatch(cr: ChangeRequest): string | undefined {
  if (!cr.patchPath) {
    return undefined;
  }
  try {
    const patch = fs.readFileSync(cr.patchPath, "utf8");
    return diffHash(patch) === cr.headDiffHash ? patch : undefined;
  } catch {
    return undefined;
  }
}

function writePatch(file: string, patch: string): void {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, patch, { mode: 0o600 });
}

function diffstatFor(change: CapturedChange): ChangeRequest["diffstat"] {
  const out: ChangeRequest["diffstat"] = {};
  for (const f of change.files) {
    out[f] = change.diffstat[f] ?? { added: 0, removed: 0 };
  }
  return out;
}

/**
 * Record a new head for the ticket's change request (or open one). The
 * oracle list restarts when the head changes, so an old green run never
 * covers new code.
 */
export async function upsertChangeRequest(
  dep: Department,
  input: {
    ticket: Ticket;
    author: string;
    worktree: TicketWorktree;
    change: CapturedChange;
    oracle?: SoulOracle;
    actor: string;
    /** ORG-187: the change is a replay of this recipe. */
    recipeId?: string;
    /** ORG-196. */
    attempt?: number;
  },
): Promise<ChangeRequest> {
  const now = dep.now();
  const existing = await currentChangeRequest(dep.store, input.ticket.id);
  const reusable = existing && existing.state !== "landed" && existing.author === input.author;
  const id = reusable ? existing.id : await dep.store.nextId("changeRequest");
  const hash = input.change.diffHash;
  const sameHead = reusable && existing.headDiffHash === hash;
  const patchPath = patchFilePath(dep, id, hash);
  writePatch(patchPath, input.change.patch);
  const oracles = [...(sameHead ? existing.oracles : []), ...(input.oracle ? [input.oracle] : [])].slice(-20);
  const attempt = input.attempt ?? (reusable ? existing.attempt : undefined);
  const round = await saveRound(dep, { ...input, crId: id, attempt });
  const cr: ChangeRequest = {
    schemaVersion: ORG_SCHEMA_VERSIONS.changeRequest as 1,
    id,
    ticketId: input.ticket.id,
    author: input.author,
    branch: input.worktree.branch,
    worktree: input.worktree.path,
    baseCommit: input.worktree.baseCommit,
    ...(input.worktree.source === "checkpoint" ? { source: "checkpoint" as const } : {}),
    headDiffHash: hash,
    diffstat: diffstatFor(input.change),
    patchPath,
    oracles,
    // A later head is the engineer's own work, not the recipe's.
    ...((input.recipeId ?? (sameHead ? existing.recipeId : undefined)) ? { recipeId: input.recipeId ?? existing?.recipeId } : {}),
    ...(round ? { round } : {}),
    ...(attempt ? { attempt } : {}),
    state: "open",
    createdAt: reusable ? existing.createdAt : now,
    updatedAt: now,
  };
  return dep.store.put("changeRequest", cr, {
    actor: input.actor,
    reason: sameHead ? "re-verified head" : `new head ${hash.slice(0, 12)}`,
  });
}

/** ORG-193: never a gate; a round that cannot be kept is only missing. */
async function saveRound(dep: Department, input: { ticket: Ticket; actor: string; worktree: TicketWorktree; change: CapturedChange; oracle?: SoulOracle; crId: string; attempt?: number }): Promise<number | undefined> {
  if (!dep.rounds) {
    return undefined;
  }
  try {
    const versions = await dep.worktrees.versions(input.worktree, input.change.files);
    return (await dep.rounds.save({ ticketId: input.ticket.id, crId: input.crId, seat: input.actor, worktree: input.worktree, change: input.change, versions, oracle: input.oracle, attempt: input.attempt, at: dep.now() }))?.n;
  } catch (error) {
    dep.log(`${input.ticket.id}: round not kept (${error instanceof Error ? error.message : String(error)})`);
    return undefined;
  }
}

export async function setChangeRequestState(
  dep: Department,
  cr: ChangeRequest,
  state: ChangeRequest["state"],
  actor: string,
  extra: Partial<Pick<ChangeRequest, "oracles">> = {},
): Promise<ChangeRequest> {
  return dep.store.put(
    "changeRequest",
    { ...cr, ...extra, state, updatedAt: Math.max(dep.now(), cr.updatedAt) },
    { actor, reason: `change request ${state}` },
  );
}

/** Review findings as a section for the author's next session. */
export function findingsSection(review: Review): { title: string; body: string } {
  return {
    title: `Review ${review.id} by ${review.reviewer}: ${review.verdict}`,
    body: review.findings
      .map((f) => `- [${f.severity}] ${f.file}${f.line ? `:${f.line}` : ""} ${f.message}`)
      .join("\n"),
  };
}

export async function latestHandoff(dep: Department, ticketId: string): Promise<Handoff | undefined> {
  const { rows } = await dep.store.list("handoff");
  return rows.filter((h) => h.ticketId === ticketId).sort((a, b) => b.createdAt - a.createdAt)[0];
}

export async function linkedAdrs(dep: Department, ticket: Ticket): Promise<Rfc[]> {
  const { rows } = await dep.store.list("rfc");
  return rows.filter(
    (r) => (r.ticketId === ticket.id || (ticket.epicId && r.epicId === ticket.epicId)) && r.state === "approved",
  );
}

/** Newest request-changes review on this ticket's CR (any head). */
export async function lastChangeRequestReview(dep: Department, cr: ChangeRequest | undefined): Promise<Review | undefined> {
  if (!cr) {
    return undefined;
  }
  const { rows } = await dep.store.list("review");
  return rows
    .filter((r) => r.changeRequestId === cr.id && r.verdict === "request_changes")
    .sort((a, b) => b.createdAt - a.createdAt || b.id.localeCompare(a.id, undefined, { numeric: true }))[0];
}

export function actorFor(dep: Department, seatId: string) {
  const staffed = staffedSeat(dep.chart, seatId);
  return { seat: seatId, role: staffed.charter.role };
}

export async function mustTicket(dep: Department, ticketId: string, states?: readonly TicketState[]): Promise<Ticket> {
  const ticket = await dep.store.get("ticket", ticketId);
  if (!ticket) {
    throw new Error(`no ticket ${ticketId}`);
  }
  if (states && !states.includes(ticket.state)) {
    throw new Error(`${ticketId} is ${ticket.state}, expected ${states.join(" | ")}`);
  }
  return ticket;
}

/** Record the session's oracle result on its ledger row. */
export async function markLedgerOracle(dep: Department, ledgerId: string | undefined, oracle: SoulOracle | undefined) {
  if (!ledgerId) {
    return;
  }
  const row = await dep.store.get("ledger", ledgerId).catch(() => undefined);
  if (row) {
    await dep.store.put(
      "ledger",
      { ...row, oracle: oracle ? (oracle.passed ? "pass" : "fail") : "unverified" },
      { actor: row.seat, reason: "oracle" },
    );
  }
}

/** Per-file sections of a unified git diff, keyed by the `b/` path. */
export function filePatchSections(patch: string): Map<string, string> {
  const out = new Map<string, string>();
  let current: string | undefined;
  let lines: string[] = [];
  const flush = () => {
    if (current !== undefined) {
      out.set(current, lines.join("\n"));
    }
  };
  for (const line of patch.split("\n")) {
    const header = /^diff --git a\/(.+?) b\/(.+)$/.exec(line);
    if (header) {
      flush();
      current = header[2];
      lines = [];
    }
    if (current !== undefined) {
      // `index abc..def` lines change with unrelated blob ids; compare content only.
      if (!/^index [0-9a-f]+\.\.[0-9a-f]+/.test(line)) {
        lines.push(line);
      }
    }
  }
  flush();
  return out;
}
